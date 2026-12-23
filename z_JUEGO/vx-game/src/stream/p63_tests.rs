//! F8-P6.3: la malla de cultivos en el streamer (aparte del terreno, con tope por frame).
use super::p5_0_measure::BackendMedida;
use super::*;
use std::collections::BTreeMap;
use vx_core::gen::WorldKind;
use vx_core::{Section, AIR, DIRT, STONE};
use vx_render::lit_vertex::LitVertex;
use vx_render::{BackendInfo, Camera, FrameStats, RenderError};

/// Backend de medida que además acepta y registra mallas de cultivo.
struct CropProbe {
    base: BackendMedida,
    crops: BTreeMap<Coord3, usize>,
    crop_uploads: usize,
    terrain_uploads: usize,
}

impl CropProbe {
    fn new() -> Self {
        Self {
            base: BackendMedida::nuevo(),
            crops: BTreeMap::new(),
            crop_uploads: 0,
            terrain_uploads: 0,
        }
    }
}

impl RenderBackend for CropProbe {
    fn info(&self) -> &BackendInfo {
        self.base.info()
    }
    fn size(&self) -> (u32, u32) {
        self.base.size()
    }
    fn resize(&mut self, width: u32, height: u32) {
        self.base.resize(width, height);
    }
    fn upload_section(
        &mut self,
        key: SectionKey,
        vertices: &[MeshVertex],
        indices: &[u32],
    ) -> Result<(), RenderError> {
        self.terrain_uploads += 1;
        self.base.upload_section(key, vertices, indices)
    }
    fn upload_section_lit(
        &mut self,
        key: SectionKey,
        vertices: &[LitVertex],
        indices: &[u32],
    ) -> Result<(), RenderError> {
        self.terrain_uploads += 1;
        self.base.upload_section_lit(key, vertices, indices)
    }
    fn remove_section(&mut self, key: SectionKey) {
        self.base.remove_section(key);
    }
    fn resident_sections(&self) -> usize {
        self.base.resident_sections()
    }
    fn set_camera(&mut self, camera: Camera) {
        self.base.set_camera(camera);
    }
    fn render(&mut self, t: f32) -> Result<FrameStats, RenderError> {
        self.base.render(t)
    }
    fn enable_crops(&mut self) -> Result<(), RenderError> {
        Ok(())
    }
    fn upload_crop_section(
        &mut self,
        key: SectionKey,
        vertices: &[LitVertex],
        indices: &[u32],
    ) -> Result<(), RenderError> {
        assert_eq!(vertices.len() / 4 * 6, indices.len(), "quads completos");
        self.crop_uploads += 1;
        self.crops.insert(key.0, vertices.len() / 16);
        Ok(())
    }
    fn remove_crop_section(&mut self, key: SectionKey) {
        self.crops.remove(&key.0);
    }
}

/// Streamer sin luz (cielo pleno) con la sección `[0, 2, 0]` de tierra cargada.
fn farm_streamer() -> Streamer {
    let mut s = Streamer::new(1, WorldKind::Plain, 42, 1);
    let section = Arc::new(Section::from_fn(|_, y, _| if y == 0 { DIRT } else { AIR }));
    s.loaded.insert([0, 2, 0], section);
    s.loaded_cols.insert([0, 0]);
    s.ensure_sim().expect("hilo de simulación");
    s
}

fn wait(s: &mut Streamer, done: impl Fn(&Streamer) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done(s) {
        s.sim_update();
        assert!(Instant::now() < deadline, "vx-sim no publicó");
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn p63_sembrar_sube_la_malla_de_cultivos_y_no_la_del_terreno() {
    let mut s = farm_streamer();
    let mut backend = CropProbe::new();
    let cells: Vec<_> = (0..6).map(|x| [x + 2, 65, 4]).collect();
    for &cell in &cells {
        s.plant_crop(cell).expect("orden");
    }
    wait(&mut s, |s| s.crop_count() == cells.len());
    let terrain_before = backend.terrain_uploads;
    let revision = s.mesh_revision([0, 2, 0]);
    s.crops_update_meshes(&mut backend);
    assert_eq!(
        backend.crops.get(&[0, 2, 0]),
        Some(&cells.len()),
        "una planta, cuatro planos"
    );
    assert_eq!(
        backend.terrain_uploads, terrain_before,
        "0 re-mallas de terreno"
    );
    assert_eq!(s.mesh_revision([0, 2, 0]), revision);
    assert_eq!(s.crop_mesh_stats().resident, 1);

    // Cosechar todo retira la malla de cultivos de la sección.
    for &cell in &cells {
        s.harvest_crop(cell);
    }
    wait(&mut s, |s| s.crop_count() == 0);
    s.crops_update_meshes(&mut backend);
    assert!(backend.crops.is_empty());
    assert_eq!(s.crop_mesh_stats().resident, 0);
    assert_eq!(s.crop_mesh_stats().removed, 1);
}

/// P6 · A3: como mucho `CROP_MESHES_PER_FRAME` secciones de cultivo por frame, las más
/// cercanas primero; el resto espera al frame siguiente sin perderse.
#[test]
fn p63_el_tope_por_frame_reparte_las_secciones_sin_perder_ninguna() {
    let mut s = Streamer::new(1, WorldKind::Plain, 42, 1);
    let section = Arc::new(Section::from_fn(|_, y, _| if y == 0 { DIRT } else { AIR }));
    for x in 0..7 {
        s.loaded.insert([x, 2, 0], Arc::clone(&section));
        s.loaded_cols.insert([x, 0]);
    }
    s.ensure_sim().expect("hilo de simulación");
    for x in 0..7 {
        s.plant_crop([x * 32 + 5, 65, 5]).expect("orden");
    }
    wait(&mut s, |s| s.crop_count() == 7);
    let mut backend = CropProbe::new();
    s.crops_update_meshes(&mut backend);
    // El tope de secciones (y el de tiempo, que en debug puede cortar antes) por frame.
    let first = backend.crop_uploads;
    assert!(
        (1..=farm::CROP_MESHES_PER_FRAME).contains(&first),
        "{first}"
    );
    let order: Vec<_> = backend.crops.keys().map(|c| c[0]).collect();
    assert_eq!(
        order,
        (0..first as i32).collect::<Vec<_>>(),
        "las más cercanas al centro primero"
    );
    for _ in 0..10 {
        let before = backend.crop_uploads;
        s.crops_update_meshes(&mut backend);
        assert!(backend.crop_uploads - before <= farm::CROP_MESHES_PER_FRAME);
    }
    assert_eq!(
        backend.crops.len(),
        7,
        "ninguna se pierde: el resto, en frames siguientes"
    );
}

/// Una sección que se descarga retira su malla de cultivos; al volver a la ventana se vuelve
/// a mallar (los cultivos siguen en el espejo).
#[test]
fn p63_descargar_retira_la_malla_y_volver_la_rehace() {
    let mut s = farm_streamer();
    let mut backend = CropProbe::new();
    s.plant_crop([5, 65, 5]).expect("orden");
    wait(&mut s, |s| s.crop_count() == 1);
    s.crops_update_meshes(&mut backend);
    assert_eq!(backend.crops.len(), 1);
    s.crops_section_gone(&mut backend, [0, 2, 0]);
    assert!(backend.crops.is_empty());
    s.crops_section_entered([0, 2, 0]);
    s.crops_update_meshes(&mut backend);
    assert_eq!(backend.crops.len(), 1);
}

/// Banco de la decisión «hilo principal o pool» (P6.0, decisión 3): mallar una sección llena
/// de cultivos (1 024).
///
/// `cargo test --release -p vx-game --bin vx-game p63_coste -- --ignored --nocapture`
#[test]
#[ignore = "banco release de P6.3"]
fn p63_coste_de_mallar_una_seccion_llena() {
    use vx_core::sim::plants::{Crop, Species};
    let crops: Vec<_> = (0..32)
        .flat_map(|z| (0..32).map(move |x| [x, 65, z]))
        .map(|cell| {
            (
                cell,
                Crop::planted(Species::Wheat, 3, cell, 0).advance(3, cell, 5_000),
            )
        })
        .collect();
    let light = vx_core::light::LightSection::dark();
    let mut samples = Vec::with_capacity(300);
    for _ in 0..300 {
        let started = Instant::now();
        let mesh = vx_jobs::crops::mesh_section([0, 2, 0], crops.iter().copied(), Some(&light));
        samples.push(started.elapsed().as_secs_f64() * 1e3);
        std::hint::black_box(mesh);
    }
    samples.sort_by(f64::total_cmp);
    println!(
        "P63 mallar 1 024 cultivos (16 384 vértices): p50 {:.3} ms · p95 {:.3} ms · máx {:.3} ms",
        samples[150], samples[284], samples[299]
    );
}

#[test]
fn highest_crop_cell_respects_section_boundaries_and_player_edits() {
    use vx_core::boxels::CellParts;

    let mut streamer = Streamer::new(1, WorldKind::Plain, 42, 1);
    let lower = Section::from_fn(|_, y, _| match y {
        31 | 27 => DIRT,
        29 => STONE,
        _ => AIR,
    });
    streamer.loaded.insert([-1, 1, 0], Arc::new(lower));
    assert_eq!(streamer.highest_crop_cell(-1, 3), Some([-1, 60, 3]));
    let upper = Section::from_fn(|_, y, _| if y == 8 { STONE } else { AIR });
    streamer.loaded.insert([-1, 2, 0], Arc::new(upper));
    assert_eq!(streamer.highest_crop_cell(-1, 3), Some([-1, 64, 3]));

    streamer
        .edits
        .set_player_cell([-1, 64, 3], Some(CellParts::from_block(STONE)));
    assert_eq!(streamer.highest_crop_cell(-1, 3), Some([-1, 60, 3]));
    streamer
        .edits
        .set_player_cell([-1, 72, 3], Some(CellParts::from_block(DIRT)));
    assert_eq!(streamer.highest_crop_cell(-1, 3), Some([-1, 73, 3]));
    streamer
        .edits
        .set_player_cell([-1, 72, 3], Some(CellParts::default()));
    streamer
        .edits
        .set_player_cell([-1, 59, 3], Some(CellParts::default()));
    assert_eq!(streamer.highest_crop_cell(-1, 3), None);
    assert_eq!(streamer.highest_crop_cell(0, 3), None);
}
