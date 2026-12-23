use super::*;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use vx_core::boxels::{Shape, ShapeSectionBuilder};
use vx_core::gen::WorldKind;
use vx_core::save::store::RegionStore;
use vx_core::world::WorldSpec;
use vx_core::{Section, STONE, WOOD};
use vx_render::{BackendInfo, Camera, FrameStats, MeshVertex, RenderError, SectionKey};

struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/tmp");
        fs::create_dir_all(&root).unwrap();
        loop {
            let path = root.join(format!(
                "p4-stream-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("directorio temporal: {e}"),
            }
        }
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Null;
impl RenderBackend for Null {
    fn info(&self) -> &BackendInfo {
        panic!("sin GPU")
    }
    fn size(&self) -> (u32, u32) {
        (1, 1)
    }
    fn resize(&mut self, _: u32, _: u32) {}
    fn upload_section(
        &mut self,
        _: SectionKey,
        _: &[MeshVertex],
        _: &[u32],
    ) -> Result<(), RenderError> {
        Ok(())
    }
    fn remove_section(&mut self, _: SectionKey) {}
    fn resident_sections(&self) -> usize {
        0
    }
    fn set_camera(&mut self, _: Camera) {}
    fn render(&mut self, _: f32) -> Result<FrameStats, RenderError> {
        Ok(FrameStats::default())
    }
}

fn world() -> WorldKey {
    WorldSpec::new(WorldKind::Plain, 42).key()
}
fn result(version: u64) -> JobResult {
    let mut builder = ShapeSectionBuilder::default();
    for x in [5, 6] {
        builder
            .place([x, 5, 5], [0, 6, 6], [16, 4, 4], WOOD)
            .unwrap();
    }
    JobResult::ColumnGeneratedShaped {
        col: [0, 0],
        version,
        sections: (0..3).map(|_| Arc::new(Section::uniform(AIR))).collect(),
        shapes: vec![None, Some(Arc::new(builder.build().unwrap())), None],
        elapsed_us: 0,
    }
}
fn wait_loaded(streamer: &mut Streamer) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !streamer.loaded_cols.contains(&[0, 0]) {
        streamer.save_poll(&mut Null);
        assert!(
            streamer.save_error().is_none(),
            "{:?}",
            streamer.save_error()
        );
        assert!(Instant::now() < deadline, "la carga no progresó");
        std::thread::sleep(Duration::from_millis(1));
    }
}
fn opened(path: &Path) -> Streamer {
    let mut streamer = Streamer::new(1, WorldKind::Plain, 42, 1);
    streamer.enable_saving(path, world()).unwrap();
    streamer.versions.insert([0, 0], 1);
    assert!(streamer.apply_result(&mut Null, result(1)));
    assert!(
        !streamer.loaded_cols.contains(&[0, 0]),
        "el resultado espera al disco antes de instalar formas"
    );
    wait_loaded(&mut streamer);
    streamer
}
fn erase_branch(streamer: &mut Streamer, x: i64) {
    streamer
        .erase_shape(
            [x * 16, 37 * 16, 5 * 16],
            &Shape::rectangular([16; 3]).unwrap(),
        )
        .unwrap();
}

#[test]
fn descargar_cerrar_y_reabrir_conserva_ediciones_y_la_rama_borrada() {
    let temp = Temp::new();
    let mut source = opened(&temp.0);
    source
        .place_shape(
            [0, 40 * 16, 0],
            &Shape::rectangular([16; 3]).unwrap(),
            STONE,
        )
        .unwrap();
    erase_branch(&mut source, 5);
    let expected = source.export_edit_log(world(), 123);
    source.checkpoint_save(123);
    source.save_pump();
    // Una edición posterior al envío no puede perderse cuando llega el acuse viejo.
    source
        .place_shape(
            [16, 40 * 16, 0],
            &Shape::rectangular([16; 3]).unwrap(),
            WOOD,
        )
        .unwrap();
    source.checkpoint_save(124);
    let expected_final = source.export_edit_log(world(), 124);
    assert_ne!(expected, expected_final);
    source.update(&mut Null, [100_000.0, 40.0, 100_000.0], 0, 0);
    assert!(!source.loaded_cols.contains(&[0, 0]));
    source.finish_saving().unwrap();
    drop(source);

    let store = RegionStore::open(&temp.0, world()).unwrap();
    let path = store.region_path([0, 0]);
    let before = fs::read(&path).unwrap();
    assert_eq!(
        store.read_region([0, 0]).unwrap().0.last_tick([0, 0]),
        Some(124)
    );
    let mut restored = opened(&temp.0);
    assert_eq!(restored.export_edit_log(world(), 124), expected_final);
    assert_eq!(restored.edits.sample([5, 37, 5], [0, 3, 3], AIR), AIR);
    assert_eq!(restored.edits.sample([6, 37, 5], [0, 3, 3], AIR), WOOD);
    restored.set_save_elapsed_ticks(10_000);
    restored.finish_saving().unwrap();
    assert_eq!(
        fs::read(&path).unwrap(),
        before,
        "una columna sin cambios conserva su last_tick y sus bytes"
    );
}

#[test]
fn la_antorcha_colocada_sobrevive_al_guardado_y_la_recarga() {
    let temp = Temp::new();
    let mut source = opened(&temp.0);
    let origin = [0, 40 * 16, 0];
    let shape = Shape::rectangular([4, 14, 4]).expect("antorcha fina");
    source
        .place_shape(origin, &shape, vx_core::TORCH)
        .expect("colocar antorcha");
    source.checkpoint_save(123);
    source.finish_saving().unwrap();
    drop(source);

    let restored = opened(&temp.0);
    assert_eq!(
        restored.edits.sample([0, 40, 0], [0, 0, 0], AIR),
        vx_core::TORCH,
        "la antorcha editada debe volver del registro de ediciones"
    );
}

#[test]
fn una_seccion_completa_en_disco_importa_antes_de_regenerar_las_ramas() {
    let temp = Temp::new();
    let mut source = opened(&temp.0);
    erase_branch(&mut source, 5);
    erase_branch(&mut source, 6);
    let whole = Shape::rectangular([16; 3]).unwrap();
    source
        .place_shape([6 * 16, 37 * 16, 5 * 16], &whole, STONE)
        .unwrap();
    for pos in 0..2_000i64 {
        let local = [pos & 31, (pos >> 10) & 31, (pos >> 5) & 31];
        source
            .place_shape(
                [local[0] * 16, (local[1] + 32) * 16, local[2] * 16],
                &whole,
                STONE,
            )
            .unwrap();
    }
    let expected = EditLog::decode(&source.export_edit_log(world(), 77), &world())
        .unwrap()
        .content_hash();
    source.checkpoint_save(77);
    source.finish_saving().unwrap();
    let store = RegionStore::open(&temp.0, world()).unwrap();
    assert!(matches!(
        store.read_region([0, 0]).unwrap().0.section([0, 1, 0]),
        Some(SectionBody::Full(_))
    ));
    let mut restored = opened(&temp.0);
    assert_eq!(restored.edits.sample([5, 37, 5], [0, 3, 3], AIR), AIR);
    assert_eq!(restored.edits.sample([6, 37, 5], [0, 3, 3], AIR), STONE);
    assert_eq!(
        EditLog::decode(&restored.export_edit_log(world(), 77), &world())
            .unwrap()
            .content_hash(),
        expected
    );
    restored.finish_saving().unwrap();
}

#[test]
fn checkpoint_periodico_solo_escribe_lo_sucio_y_rechaza_otro_mundo() {
    let temp = Temp::new();
    let mut streamer = opened(&temp.0);
    streamer
        .place_shape(
            [0, 40 * 16, 0],
            &Shape::rectangular([16, 8, 16]).unwrap(),
            STONE,
        )
        .unwrap();
    streamer.save.as_mut().unwrap().last_checkpoint -= CHECKPOINT;
    let deadline = Instant::now() + Duration::from_secs(10);
    while !streamer.save.as_ref().unwrap().dirty.is_empty() {
        streamer.save_poll(&mut Null);
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(streamer.save.as_ref().unwrap().regions_written, 1);
    assert_eq!(streamer.save.as_ref().unwrap().frame_wait_ns, 0);
    streamer.save.as_mut().unwrap().last_checkpoint -= CHECKPOINT;
    streamer.save_poll(&mut Null);
    assert_eq!(streamer.save.as_ref().unwrap().regions_written, 1);
    streamer.finish_saving().unwrap();
    let before = fs::read(temp.0.join("r.0.0.vxrg")).unwrap();
    let mut other = Streamer::new(1, WorldKind::Plain, 999, 1);
    let error = other
        .enable_saving(&temp.0, WorldSpec::new(WorldKind::Plain, 999).key())
        .err()
        .unwrap();
    assert!(error.to_string().contains("otro mundo"));
    assert_eq!(fs::read(temp.0.join("r.0.0.vxrg")).unwrap(), before);
}

#[cfg(windows)]
struct BlockFile(std::fs::File);
#[cfg(windows)]
impl BlockFile {
    fn new(path: &Path) -> Self {
        use std::os::windows::fs::OpenOptionsExt;
        Self(
            fs::OpenOptions::new()
                .read(true)
                .share_mode(0)
                .open(path)
                .unwrap(),
        )
    }
}
#[cfg(windows)]
impl Drop for BlockFile {
    fn drop(&mut self) {
        let _ = self.0.metadata();
    }
}
#[cfg(not(windows))]
struct BlockFile(PathBuf);
#[cfg(not(windows))]
impl BlockFile {
    fn new(path: &Path) -> Self {
        let mut temporary = path.as_os_str().to_os_string();
        temporary.push(".tmp");
        let temporary = PathBuf::from(temporary);
        fs::create_dir(&temporary).unwrap();
        Self(temporary)
    }
}
#[cfg(not(windows))]
impl Drop for BlockFile {
    fn drop(&mut self) {
        fs::remove_dir(&self.0).unwrap();
    }
}

fn wait_until(streamer: &mut Streamer, condition: impl Fn(&SaveState) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        streamer.save_poll(&mut Null);
        if condition(streamer.save.as_ref().unwrap()) {
            break;
        }
        assert!(Instant::now() < deadline, "no progresó el guardado");
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn saved_source(path: &Path) -> Streamer {
    let mut source = opened(path);
    source
        .place_shape(
            [0, 40 * 16, 0],
            &Shape::rectangular([16; 3]).unwrap(),
            STONE,
        )
        .unwrap();
    source.checkpoint_save(10);
    wait_until(&mut source, |save| {
        save.dirty.is_empty() && !save.clock_writing
    });
    source
}

#[test]
fn un_rename_bloqueado_no_para_streaming_y_se_reintenta_al_liberarlo() {
    let temp = Temp::new();
    let mut source = saved_source(&temp.0);
    let lock = BlockFile::new(&temp.0.join("r.0.0.vxrg"));
    source
        .place_shape(
            [16, 40 * 16, 0],
            &Shape::rectangular([16; 3]).unwrap(),
            WOOD,
        )
        .unwrap();
    source.checkpoint_save(20);
    wait_until(&mut source, |save| !save.retry.is_empty());
    assert!(
        source.save.as_ref().unwrap().unavailable.is_empty(),
        "no debe releer la región bloqueada: hay caché"
    );
    assert_eq!(source.save.as_ref().unwrap().dirty.len(), 1);
    let delay = source.save.as_ref().unwrap().retry[&[0, 0]]
        .next
        .saturating_duration_since(Instant::now());
    assert!(delay > Duration::from_millis(800));
    let mut generated = result(2);
    if let JobResult::ColumnGeneratedShaped { col, .. } = &mut generated {
        *col = [16, 0];
    }
    source.versions.insert([16, 0], 2);
    source.apply_result(&mut Null, generated);
    wait_until(&mut source, |save| save.imported.contains(&[16, 0]));
    assert!(source.loaded_cols.contains(&[16, 0]));
    assert!(
        source.save_error().is_some(),
        "aviso disponible para el HUD"
    );
    drop(lock);
    wait_until(&mut source, |save| {
        save.dirty.is_empty() && save.retry.is_empty()
    });
    assert!(source.save_error().is_none());
    assert_eq!(source.save.as_ref().unwrap().frame_wait_ns, 0);
    source.finish_saving().unwrap();
    let mut restored = opened(&temp.0);
    assert_eq!(restored.edits.sample([1, 40, 0], [0; 3], AIR), WOOD);
    restored.finish_saving().unwrap();
}

#[test]
fn cerrar_reintenta_un_bloqueo_transitorio_y_conserva_la_edicion() {
    let temp = Temp::new();
    let mut source = saved_source(&temp.0);
    let lock = BlockFile::new(&temp.0.join("r.0.0.vxrg"));
    source
        .place_shape(
            [16, 40 * 16, 0],
            &Shape::rectangular([16; 3]).unwrap(),
            WOOD,
        )
        .unwrap();
    source.checkpoint_save(20);
    wait_until(&mut source, |save| !save.retry.is_empty());
    let release = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(200));
        drop(lock);
    });
    source.finish_saving().unwrap();
    release.join().unwrap();
    let mut restored = opened(&temp.0);
    assert_eq!(restored.edits.sample([1, 40, 0], [0; 3], AIR), WOOD);
    restored.finish_saving().unwrap();
}

#[test]
fn cierre_con_fallo_permanente_informa_columnas_sin_guardar() {
    let temp = Temp::new();
    let mut source = saved_source(&temp.0);
    let path = temp.0.join("r.0.0.vxrg");
    let before = fs::read(&path).unwrap();
    let lock = BlockFile::new(&path);
    source
        .place_shape(
            [16, 40 * 16, 0],
            &Shape::rectangular([16; 3]).unwrap(),
            WOOD,
        )
        .unwrap();
    let error = source.finish_saving().unwrap_err();
    assert!(error.to_string().contains("1 columnas sin guardar"));
    drop(lock);
    assert_eq!(fs::read(&path).unwrap(), before);
}

#[test]
fn region_corrupta_solo_bloquea_sus_columnas_y_nunca_se_sobrescribe() {
    let temp = Temp::new();
    let store = RegionStore::open(&temp.0, world()).unwrap();
    let path = store.region_path([0, 0]);
    fs::write(&path, b"VXRG-corrupta").unwrap();
    let mut source = Streamer::new(1, WorldKind::Plain, 42, 1);
    source.enable_saving(&temp.0, world()).unwrap();
    source.versions.insert([0, 0], 1);
    source.apply_result(&mut Null, result(1));
    wait_until(&mut source, |save| save.unavailable.contains_key(&[0, 0]));
    assert!(!source.loaded_cols.contains(&[0, 0]));
    assert!(source.save_error().unwrap().contains("r.0.0.vxrg"));
    let mut generated = result(2);
    if let JobResult::ColumnGeneratedShaped { col, .. } = &mut generated {
        *col = [16, 0];
    }
    source.versions.insert([16, 0], 2);
    source.apply_result(&mut Null, generated);
    wait_until(&mut source, |save| save.imported.contains(&[16, 0]));
    assert!(source.loaded_cols.contains(&[16, 0]));
    source
        .place_shape(
            [16 * 32 * 16, 40 * 16, 0],
            &Shape::rectangular([16; 3]).unwrap(),
            WOOD,
        )
        .unwrap();
    source.finish_saving().unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"VXRG-corrupta");
    assert!(temp.0.join("r.1.0.vxrg").exists());
}

#[test]
fn cache_del_streamer_suelta_regiones_lejanas_y_tiene_tope() {
    let temp = Temp::new();
    let mut source = opened(&temp.0);
    for i in 0..1000 {
        let save = source.save.as_mut().unwrap();
        save.accept(IoResponse::Read {
            region: [i, 0],
            log: EditLog::new(world()),
            sample: IoSample::default(),
        });
        if i % 2 == 1 {
            save.trim_regions([0, 0]);
        }
        assert!(save.regions.len() <= MAIN_CACHE_REGIONS + 2);
    }
    let save = source.save.as_ref().unwrap();
    assert_eq!(save.regions.len(), 16);
    assert_eq!(save.peak_regions, 18);
    assert!(save.regions.contains_key(&[0, 0]));
    source.finish_saving().unwrap();
}

// --- F8-P4.4: materialización al cargar ---

/// Backend que apunta las subidas por sección: cuántos vértices llevaba cada una.
///
/// Es la pieza que permite comprobar el invariante «nunca el mundo viejo» sin GPU: una
/// sección editada que se sube sin sus ediciones llega aquí con la geometría de antes.
#[derive(Default)]
struct Recording {
    uploads: std::collections::BTreeMap<[i32; 3], Vec<usize>>,
}

impl RenderBackend for Recording {
    fn info(&self) -> &BackendInfo {
        panic!("esta prueba no consulta información de GPU")
    }
    fn size(&self) -> (u32, u32) {
        (1, 1)
    }
    fn resize(&mut self, _: u32, _: u32) {}
    fn upload_section(
        &mut self,
        key: SectionKey,
        vertices: &[MeshVertex],
        _: &[u32],
    ) -> Result<(), RenderError> {
        self.uploads.entry(key.0).or_default().push(vertices.len());
        Ok(())
    }
    fn remove_section(&mut self, _: SectionKey) {}
    fn resident_sections(&self) -> usize {
        0
    }
    fn set_camera(&mut self, _: Camera) {}
    fn render(&mut self, _: f32) -> Result<FrameStats, RenderError> {
        Ok(FrameStats::default())
    }
}

/// Columna generada sin formas: todas sus secciones son aire uniforme.
fn plain_result(col: [i32; 2], version: u64) -> JobResult {
    JobResult::ColumnGenerated {
        col,
        version,
        sections: (0..3).map(|_| Arc::new(Section::uniform(AIR))).collect(),
        elapsed_us: 0,
    }
}

/// Espera a que una columna inyectada termine de cargar (su región se lee en `save_poll`).
fn wait_column(streamer: &mut Streamer, col: [i32; 2]) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !streamer.loaded_cols.contains(&col) {
        streamer.save_poll(&mut Null);
        assert!(
            streamer.save_error().is_none(),
            "{:?}",
            streamer.save_error()
        );
        assert!(Instant::now() < deadline, "la columna {col:?} no cargó");
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// ¿Está todo el objetivo cargado y, en la parte que debe mallarse, sin huecos?
fn target_ready(streamer: &Streamer, backend: &Recording) -> bool {
    let center = streamer.center_col;
    let (lo, hi) = streamer.resident_span();
    streamer.target.iter().all(|col| {
        if !streamer.loaded_cols.contains(col) {
            return false;
        }
        // El anillo exterior del objetivo no se malla: le faltan las vecinas de fuera.
        if Streamer::column_distance(*col, center) > 4 {
            return true;
        }
        (lo..=hi).all(|sy| backend.uploads.contains_key(&[col[0], sy, col[1]]))
    })
}

/// Diagnóstico para el mensaje del test: columnas atascadas y secciones con hueco.
fn describe_pending(streamer: &Streamer, backend: &Recording) -> String {
    let center = streamer.center_col;
    let (lo, hi) = streamer.resident_span();
    let mut stuck = Vec::new();
    let mut holes = Vec::new();
    for col in &streamer.target {
        if !streamer.loaded_cols.contains(col) {
            stuck.push(*col);
        } else if Streamer::column_distance(*col, center) <= 4 {
            for sy in lo..=hi {
                if !backend.uploads.contains_key(&[col[0], sy, col[1]]) {
                    holes.push([col[0], sy, col[1]]);
                }
            }
        }
    }
    stuck.sort_unstable();
    holes.sort_unstable();
    format!("atascadas={stuck:?} huecos={holes:?}")
}

#[test]
fn una_seccion_editada_nunca_se_sube_sin_sus_ediciones() {
    let temp = Temp::new();
    // Fuente: columna [0,0] con una edición (un bloque entero) en la sección [0,1,0].
    let mut source = opened(&temp.0);
    source
        .place_shape(
            [0, 40 * 16, 0],
            &Shape::rectangular([16; 3]).unwrap(),
            STONE,
        )
        .unwrap();
    source.checkpoint_save(7);
    source.finish_saving().unwrap();

    // Destino: la generación inyectada es aire uniforme y sin formas. Sin la edición la
    // sección sería trivial (subida vacía); con ella tiene geometría. Si el streamer
    // mallara antes de importar el registro, la subida llegaría vacía y el test fallaría.
    let mut streamer = Streamer::new(1, WorldKind::Plain, 42, 1);
    streamer.enable_saving(&temp.0, world()).unwrap();
    streamer.versions.insert([0, 0], 1);
    // La petición la haría el bucle de generación; aquí la columna se inyecta ya pedida.
    streamer.mat_dispatched([0, 0]);
    assert!(streamer.apply_result(&mut Null, plain_result([0, 0], 1)));
    assert!(
        !streamer.loaded_cols.contains(&[0, 0]),
        "el resultado espera al disco antes de instalar nada"
    );
    let mut backend = Recording::default();
    let deadline = Instant::now() + Duration::from_secs(10);
    while streamer.mat_report().saved.count == 0 {
        streamer.update(&mut backend, [16.0, 40.0, 16.0], 8, 8);
        assert!(
            Instant::now() < deadline,
            "la columna editada no se materializó: {:?}",
            streamer.mat_report()
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    let uploads = backend
        .uploads
        .get(&[0, 1, 0])
        .expect("la sección editada se subió");
    assert!(!uploads.is_empty());
    assert!(
        uploads.iter().all(|&vertices| vertices > 0),
        "una subida de la sección editada llevaba la versión sin editar: {uploads:?}"
    );
    assert_eq!(streamer.edits.sample([0, 40, 0], [0, 0, 0], AIR), STONE);
    assert_eq!(streamer.mat_report().old_world_uploads, 0);
    streamer.finish_saving().unwrap();
}

#[test]
fn el_hash_del_registro_tras_cargar_es_el_mismo_que_antes_de_guardar() {
    let temp = Temp::new();
    let mut source = opened(&temp.0);
    source
        .place_shape(
            [0, 40 * 16, 0],
            &Shape::rectangular([16; 3]).unwrap(),
            STONE,
        )
        .unwrap();
    erase_branch(&mut source, 5);
    let before = EditLog::decode(&source.export_edit_log(world(), 123), &world())
        .unwrap()
        .content_hash();
    source.checkpoint_save(123);
    source.finish_saving().unwrap();

    let mut restored = opened(&temp.0);
    let after = EditLog::decode(&restored.export_edit_log(world(), 123), &world())
        .unwrap()
        .content_hash();
    assert_eq!(before, after, "el registro cargado no es el guardado");
    // F8-P4.4: el `last_tick` guardado queda disponible y los ticks dormidos salen del
    // reloj de juego, no de un reloj de pared.
    assert_eq!(restored.column_last_tick([0, 0]), Some(123));
    restored.set_save_elapsed_ticks(10);
    assert_eq!(restored.column_sleep_ticks([0, 0]), Some(10));
    restored.finish_saving().unwrap();
}

#[test]
fn cruzar_entre_dos_regiones_guardadas_no_deja_huecos_ni_columnas_atascadas() {
    let temp = Temp::new();
    // Fuente: dos regiones guardadas contiguas, con una edición a cada lado de la frontera
    // (columnas 15 y 16, regiones [0,0] y [1,0]).
    let mut source = Streamer::new(1, WorldKind::Plain, 42, 1);
    source.enable_saving(&temp.0, world()).unwrap();
    for col in [[15, 0], [16, 0]] {
        source.versions.insert(col, 1);
        assert!(source.apply_result(&mut Null, plain_result(col, 1)));
        wait_column(&mut source, col);
    }
    source
        .place_shape(
            [15 * 32 * 16, 40 * 16, 0],
            &Shape::rectangular([16; 3]).unwrap(),
            STONE,
        )
        .unwrap();
    source
        .place_shape(
            [16 * 32 * 16, 40 * 16, 0],
            &Shape::rectangular([16; 3]).unwrap(),
            WOOD,
        )
        .unwrap();
    source.checkpoint_save(5);
    source.finish_saving().unwrap();

    // Destino: la cámara en la frontera. El objetivo cubre columnas de las dos regiones.
    let mut streamer = Streamer::new(1, WorldKind::Plain, 42, 1);
    streamer.enable_saving(&temp.0, world()).unwrap();
    let mut backend = Recording::default();
    let center = [16.0 * 32.0 + 16.0, 40.0, 16.0];
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        streamer.update(&mut backend, center, 8, 8);
        if target_ready(&streamer, &backend) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "columnas atascadas o huecos al cruzar regiones: {}",
            describe_pending(&streamer, &backend)
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    // Las ediciones de los dos lados están aplicadas.
    assert_eq!(
        streamer.edits.sample([15 * 32, 40, 0], [0, 0, 0], AIR),
        STONE
    );
    assert_eq!(
        streamer.edits.sample([16 * 32, 40, 0], [0, 0, 0], AIR),
        WOOD
    );
    streamer.finish_saving().unwrap();
}

#[test]
fn una_zona_solo_datos_con_ediciones_guardadas_no_se_malla_hasta_que_la_camara_llega() {
    let temp = Temp::new();
    // Fuente: columna [40,0] (región [2,0]) con una edición en la sección [40,1,0].
    let mut source = Streamer::new(1, WorldKind::Plain, 42, 1);
    source.enable_saving(&temp.0, world()).unwrap();
    source.versions.insert([40, 0], 1);
    assert!(source.apply_result(&mut Null, plain_result([40, 0], 1)));
    wait_column(&mut source, [40, 0]);
    source
        .place_shape(
            [40 * 32 * 16, 40 * 16, 0],
            &Shape::rectangular([16; 3]).unwrap(),
            STONE,
        )
        .unwrap();
    source.checkpoint_save(9);
    source.finish_saving().unwrap();

    // Destino: cámara en [0,0] y un ancla de máquina en [40,0]. La zona del ancla se carga
    // en modo solo datos: sin malla ni GPU.
    let mut streamer = Streamer::new(1, WorldKind::Plain, 42, 1);
    streamer.enable_saving(&temp.0, world()).unwrap();
    let anchor = vx_core::sim::schedule::Anchor::new(
        1,
        vx_core::sim::schedule::AnchorKind::Machine,
        [
            vx_core::sim::schedule::fixed_of_column(40),
            0,
            vx_core::sim::schedule::fixed_of_column(0),
        ],
        2,
    );
    assert!(streamer.add_anchor(anchor));
    let mut backend = Recording::default();
    let deadline = Instant::now() + Duration::from_secs(20);
    while !streamer.loaded_cols.contains(&[40, 0]) {
        streamer.update(&mut backend, [16.0, 40.0, 16.0], 8, 8);
        assert!(Instant::now() < deadline, "la zona del ancla no cargó");
        std::thread::sleep(Duration::from_millis(1));
    }
    // La columna está cargada (con su edición importada) pero no se ha mallado.
    assert_eq!(
        streamer.edits.sample([40 * 32, 40, 0], [0, 0, 0], AIR),
        STONE
    );
    assert!(
        !backend.uploads.contains_key(&[40, 1, 0]),
        "una columna de solo datos no debe subir malla"
    );
    // La cámara se acerca: la columna entra en su radio de malla y se sube con la edición.
    let deadline = Instant::now() + Duration::from_secs(20);
    while !backend.uploads.contains_key(&[40, 1, 0]) {
        streamer.update(&mut backend, [40.0 * 32.0 + 16.0, 40.0, 16.0], 8, 8);
        assert!(
            Instant::now() < deadline,
            "la columna no se malló al acercarse"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    let uploads = &backend.uploads[&[40, 1, 0]];
    assert!(
        uploads.iter().all(|&vertices| vertices > 0),
        "la malla subida no llevaba la edición: {uploads:?}"
    );
    streamer.finish_saving().unwrap();
}

#[test]
fn la_prioridad_de_malla_no_cambia_mientras_la_columna_esta_cargada() {
    let temp = Temp::new();
    // 1) Streamer con guardado y las 3x3 columnas alrededor de [0,0] cargadas, para que la
    //    sección central sea despachable (sus cuatro vecinas están cargadas).
    let mut streamer = Streamer::new(1, WorldKind::Plain, 42, 1);
    streamer.enable_saving(&temp.0, world()).unwrap();
    for cz in -1..=1 {
        for cx in -1..=1 {
            let col = [cx, cz];
            streamer.versions.insert(col, 1);
            assert!(streamer.apply_result(&mut Null, plain_result(col, 1)));
            wait_column(&mut streamer, col);
        }
    }
    // 2) Edición en [0,0]: su sección [0,1,0] queda en la cola de malla con la prioridad de
    //    una columna sin ediciones guardadas (la columna se importó sin registro).
    streamer
        .place_shape(
            [0, 40 * 16, 0],
            &Shape::rectangular([16; 3]).unwrap(),
            STONE,
        )
        .unwrap();
    let coord = [0, 1, 0];
    assert!(streamer.pending_mesh.contains(&coord));
    assert!(streamer.mesh_ready.contains(&streamer.mesh_key(coord)));
    // 3) Se guarda la edición y se fuerza una relectura de la región: el registro ya tiene
    //    la columna, pero la prioridad de una columna **cargada** no puede cambiar.
    streamer.checkpoint_save(1);
    wait_until(&mut streamer, |save| save.dirty.is_empty());
    {
        let save = streamer.save.as_mut().unwrap();
        save.regions.remove(&[0, 0]);
        save.wanted.insert([0, 0]);
    }
    wait_until(&mut streamer, |save| save.regions.contains_key(&[0, 0]));
    assert!(
        streamer.mesh_ready.contains(&streamer.mesh_key(coord)),
        "la clave de la cola cambió con la relectura de la región"
    );
    // 4) Al sacarla de la cola, el índice queda cuadrado con `pending_mesh`: ni una entrada
    //    huérfana ni una sección perdida.
    streamer.dequeue_mesh(coord);
    assert!(!streamer.pending_mesh.contains(&coord));
    assert_eq!(
        streamer.mesh_ready.len() + streamer.mesh_waiting.len(),
        streamer.pending_mesh.len(),
        "el índice de malla quedó descuadrado tras la relectura"
    );
    streamer.finish_saving().unwrap();
}

#[test]
fn materializar_columna_dormida_avanza_entidades_sinteticas_y_acumula_recorte_en_mat() {
    use vx_core::sim::dormant::{advance, FurnaceSystem, MAX_DORMANT_TICKS};

    let temp = Temp::new();
    let mut source = opened(&temp.0);
    source
        .place_shape(
            [0, 40 * 16, 0],
            &Shape::rectangular([16; 3]).unwrap(),
            STONE,
        )
        .unwrap();
    source.checkpoint_save(100);
    source.finish_saving().unwrap();

    // Destino: la columna [0, 0] se guardó en tick=100 y se materializa tras 80 000 ticks
    // adicionales de juego (8 000 por encima de MAX_DORMANT_TICKS = 72 000).
    let mut streamer = Streamer::new(1, WorldKind::Plain, 42, 1);
    streamer.enable_saving(&temp.0, world()).unwrap();
    streamer.set_save_elapsed_ticks(80_000);
    streamer.set_column_dormant([0, 0], FurnaceSystem::spawn(2026_1105, 32, 100));

    streamer.versions.insert([0, 0], 1);
    streamer.mat_dispatched([0, 0]);
    assert!(streamer.apply_result(&mut Null, plain_result([0, 0], 1)));
    wait_column(&mut streamer, [0, 0]);

    let mut reference = FurnaceSystem::spawn(2026_1105, 32, 100);
    let expected = advance(&mut reference, 100, 100 + 80_000);
    assert_eq!(expected.advanced_ticks, MAX_DORMANT_TICKS);
    assert_eq!(expected.clipped_ticks, 8_000);

    let report = streamer.mat_report();
    assert_eq!(report.advanced_columns, 1);
    assert_eq!(report.dormant_advanced_ticks, MAX_DORMANT_TICKS);
    assert_eq!(report.dormant_clipped_ticks, 8_000);
    assert_eq!(report.dormant_events_fired, expected.events_fired);

    let col_system = streamer
        .column_dormant([0, 0])
        .expect("sistema dormido en [0, 0]");
    assert_eq!(col_system.checksum(), reference.checksum());
    assert_eq!(col_system.events(), reference.events());

    streamer.finish_saving().unwrap();
}

#[test]
fn recargar_columna_en_la_misma_sesion_solo_avanza_el_tramo_nuevo_y_no_repite_recorte() {
    use vx_core::sim::dormant::{advance, FurnaceSystem, MAX_DORMANT_TICKS};

    let temp = Temp::new();
    let mut source = opened(&temp.0);
    source
        .place_shape(
            [0, 40 * 16, 0],
            &Shape::rectangular([16; 3]).unwrap(),
            STONE,
        )
        .unwrap();
    source.checkpoint_save(100);
    source.finish_saving().unwrap();

    // 1.ª materialización en tick = 100 + 80_000 = 80_100 (avanza 72_000, recorta 8_000).
    let mut streamer = Streamer::new(1, WorldKind::Plain, 42, 1);
    streamer.enable_saving(&temp.0, world()).unwrap();
    streamer.set_save_elapsed_ticks(80_000);
    streamer.set_column_dormant([0, 0], FurnaceSystem::spawn(2026_1105, 32, 100));

    streamer.versions.insert([0, 0], 1);
    streamer.mat_dispatched([0, 0]);
    assert!(streamer.apply_result(&mut Null, plain_result([0, 0], 1)));
    wait_column(&mut streamer, [0, 0]);

    let mut reference = FurnaceSystem::spawn(2026_1105, 32, 100);
    let first = advance(&mut reference, 100, 80_100);
    assert_eq!(first.advanced_ticks, MAX_DORMANT_TICKS);
    assert_eq!(first.clipped_ticks, 8_000);

    // 2.ª llamada a mat_loaded 500 ticks después (tick = 100 + 80_500 = 80_600):
    // `save.loaded_ticks` sigue valiendo 100, pero `dormant_synced` recuerda 80_100.
    streamer.set_save_elapsed_ticks(80_500);
    streamer.mat_loaded([0, 0]);

    let second = advance(&mut reference, 80_100, 80_600);
    assert_eq!(second.advanced_ticks, 500);
    assert_eq!(second.clipped_ticks, 0);

    let report = streamer.mat_report();
    assert_eq!(report.advanced_columns, 2);
    assert_eq!(report.dormant_advanced_ticks, MAX_DORMANT_TICKS + 500);
    assert_eq!(
        report.dormant_clipped_ticks, 8_000,
        "el recorte de la primera carga no debe contarse dos veces"
    );
    assert_eq!(
        report.dormant_events_fired,
        first.events_fired + second.events_fired
    );
    assert_eq!(
        streamer.column_last_tick([0, 0]),
        Some(100),
        "loaded_ticks en save no debe alterarse"
    );

    let col_system = streamer
        .column_dormant([0, 0])
        .expect("sistema dormido en [0, 0]");
    assert_eq!(col_system.checksum(), reference.checksum());
    assert_eq!(col_system.events(), reference.events());

    streamer.finish_saving().unwrap();
}

#[test]
fn cero_eventos_perdidos_guardar_mitad_de_ciclo_descargar_dormir_y_recargar_bajo_y_sobre_el_tope() {
    use vx_core::sim::dormant::{advance, FurnaceSystem, MAX_DORMANT_TICKS};

    let seed = u64::from(world().seed());
    // Se prueba tanto N < MAX_DORMANT_TICKS (15 000 ticks) como N > MAX_DORMANT_TICKS
    // (85 000 ticks, con recorte de 13 000 ticks vía shift_deadlines), guardando a mitad
    // de ciclo en tick = 6 500 (donde algunas entidades ya completaron un ciclo y otras
    // están a mitad del primero).
    for sleep_ticks in [15_000_u64, MAX_DORMANT_TICKS + 13_000] {
        let temp = Temp::new();
        let start_tick = 100_u64;
        let mid_tick = 6_500_u64;

        let mut source = opened(&temp.0);
        let mut sys = FurnaceSystem::spawn(seed, 48, start_tick);
        let pre = advance(&mut sys, start_tick, mid_tick);
        assert!(pre.events_fired > 0);
        source.set_save_elapsed_ticks(mid_tick);
        source.set_column_dormant([0, 0], sys);
        source.checkpoint_save(mid_tick);
        source.update(&mut Null, [100_000.0, 40.0, 100_000.0], 0, 0);
        assert!(!source.loaded_cols.contains(&[0, 0]));
        source.finish_saving().unwrap();

        // El sistema de referencia nunca se guardó ni descargó.
        let mut reference = FurnaceSystem::spawn(seed, 48, start_tick);
        let _ = advance(&mut reference, start_tick, mid_tick);
        let expected = advance(&mut reference, mid_tick, mid_tick + sleep_ticks);

        // Se recarga desde disco tras dormir `sleep_ticks` ticks de juego.
        let mut reloaded = Streamer::new(1, WorldKind::Plain, 42, 1);
        reloaded.enable_saving(&temp.0, world()).unwrap();
        reloaded.set_save_elapsed_ticks(sleep_ticks);
        reloaded.versions.insert([0, 0], 1);
        reloaded.mat_dispatched([0, 0]);
        assert!(reloaded.apply_result(&mut Null, plain_result([0, 0], 1)));
        wait_column(&mut reloaded, [0, 0]);

        let report = reloaded.mat_report();
        assert_eq!(report.advanced_columns, 1);
        assert_eq!(report.dormant_advanced_ticks, expected.advanced_ticks);
        assert_eq!(report.dormant_clipped_ticks, expected.clipped_ticks);
        assert_eq!(report.dormant_events_fired, expected.events_fired);

        let col_system = reloaded
            .column_dormant([0, 0])
            .expect("sistema reconstruido desde el registro v2");
        assert_eq!(col_system.checksum(), reference.checksum());
        assert_eq!(col_system.events(), reference.events());

        reloaded.finish_saving().unwrap();
    }
}

#[test]
fn una_columna_solo_con_eventos_sin_ediciones_sobrevive_a_guardar_y_recargar() {
    use vx_core::sim::dormant::{advance, FurnaceSystem};

    let temp = Temp::new();
    let col = [3, -2];
    let seed = u64::from(world().seed());

    // La columna [3, -2] no tiene ninguna edición de bloques: solo un sistema con eventos.
    let mut source = Streamer::new(1, WorldKind::Plain, 42, 1);
    source.enable_saving(&temp.0, world()).unwrap();
    source.versions.insert(col, 1);
    assert!(source.apply_result(&mut Null, plain_result(col, 1)));
    wait_column(&mut source, col);

    for sy in 0..4 {
        assert!(
            source.edits.edited_section([col[0], sy, col[1]]).is_none(),
            "no debe haber ediciones de bloques en la columna"
        );
    }

    source.set_column_dormant(col, FurnaceSystem::spawn(seed, 24, 150));
    source.checkpoint_save(150);
    source.finish_saving().unwrap();

    // Al abrir de nuevo, la columna sin ediciones de bloques se reconstruye desde v2 y avanza.
    let mut restored = Streamer::new(1, WorldKind::Plain, 42, 1);
    restored.enable_saving(&temp.0, world()).unwrap();
    restored.set_save_elapsed_ticks(12_000);
    restored.versions.insert(col, 1);
    restored.mat_dispatched(col);
    assert!(restored.apply_result(&mut Null, plain_result(col, 1)));
    wait_column(&mut restored, col);

    assert_eq!(restored.column_last_tick(col), Some(150));
    for sy in 0..4 {
        assert!(restored
            .edits
            .edited_section([col[0], sy, col[1]])
            .is_none());
    }

    let mut reference = FurnaceSystem::spawn(seed, 24, 150);
    let expected = advance(&mut reference, 150, 150 + 12_000);
    assert!(expected.events_fired > 0);

    let col_system = restored
        .column_dormant(col)
        .expect("la columna solo con eventos debe reconstruir su sistema");
    assert_eq!(col_system.checksum(), reference.checksum());
    assert_eq!(col_system.events(), reference.events());

    restored.finish_saving().unwrap();
}

#[test]
fn dos_sesiones_reales_seguidas_los_eventos_siguen_entre_sesiones() {
    use vx_core::sim::dormant::{advance, FurnaceSystem, MAX_DORMANT_TICKS};

    let temp = Temp::new();
    let seed = u64::from(world().seed());

    // Sesión 1: la columna [0, 0] nace en tick = 100, avanza a 6 000 y se cierra la sesión.
    let mut session1 = opened(&temp.0);
    let mut initial = FurnaceSystem::spawn(seed, 32, 100);
    let step1 = advance(&mut initial, 100, 6_000);
    assert!(step1.events_fired > 0);
    session1.set_column_dormant([0, 0], initial);
    session1.checkpoint_save(6_000);
    session1.finish_saving().unwrap();

    // Sesión 2: abre el directorio guardado, duerme 10 000 ticks (hasta 16 000), materializa
    // [0, 0] (avanzando en bloque y disparando nuevos eventos) y cierra sin tocar bloques.
    let mut session2 = Streamer::new(1, WorldKind::Plain, 42, 1);
    session2.enable_saving(&temp.0, world()).unwrap();
    session2.set_save_elapsed_ticks(10_000);
    session2.versions.insert([0, 0], 1);
    session2.mat_dispatched([0, 0]);
    assert!(session2.apply_result(&mut Null, plain_result([0, 0], 1)));
    wait_column(&mut session2, [0, 0]);

    let mut reference = FurnaceSystem::spawn(seed, 32, 100);
    let _ = advance(&mut reference, 100, 6_000);
    let step2 = advance(&mut reference, 6_000, 16_000);
    assert!(step2.events_fired > 0);

    let s2_system = session2
        .column_dormant([0, 0])
        .expect("sistema en sesión 2");
    assert_eq!(s2_system.checksum(), reference.checksum());
    assert_eq!(s2_system.events(), reference.events());
    session2.finish_saving().unwrap();

    // Sesión 3: vuelve a abrir tras dormir 80 000 ticks más (con recorte sobre MAX_DORMANT_TICKS)
    // y comprueba que la sesión 2 persistió el estado actualizado en tick = 16 000.
    let mut session3 = Streamer::new(1, WorldKind::Plain, 42, 1);
    session3.enable_saving(&temp.0, world()).unwrap();
    session3.set_save_elapsed_ticks(80_000);
    session3.versions.insert([0, 0], 1);
    session3.mat_dispatched([0, 0]);
    assert!(session3.apply_result(&mut Null, plain_result([0, 0], 1)));
    wait_column(&mut session3, [0, 0]);

    assert_eq!(session3.column_last_tick([0, 0]), Some(16_000));
    let step3 = advance(&mut reference, 16_000, 16_000 + 80_000);
    assert_eq!(step3.advanced_ticks, MAX_DORMANT_TICKS);
    assert_eq!(step3.clipped_ticks, 8_000);

    let s3_system = session3
        .column_dormant([0, 0])
        .expect("sistema en sesión 3");
    assert_eq!(s3_system.checksum(), reference.checksum());
    assert_eq!(s3_system.events(), reference.events());
    session3.finish_saving().unwrap();
}
