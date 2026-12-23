use super::*;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use vx_core::gen::WorldKind;
use vx_core::save::store::RegionStore;
use vx_core::world::WorldSpec;
use vx_core::{Section, STONE};
use vx_render::{BackendInfo, Camera, FrameStats, MeshVertex, RenderError, SectionKey};

struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "water-save-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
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
    fn enable_water(&mut self) -> Result<(), RenderError> {
        Ok(())
    }
}

fn world() -> WorldKey {
    WorldSpec::new(WorldKind::Plain, 42).key()
}
fn opened(path: &Path) -> Streamer {
    let mut s = Streamer::new(1, WorldKind::Plain, 42, 1);
    s.enable_saving(path, world()).unwrap();
    s.enable_water(&mut Null).unwrap();
    s.versions.insert([0, 0], 1);
    let section = Arc::new(Section::from_fn(|x, y, z| {
        if [x, y, z] == [8, 1, 8] {
            AIR
        } else {
            STONE
        }
    }));
    s.apply_result(
        &mut Null,
        JobResult::ColumnGenerated {
            col: [0, 0],
            version: 1,
            sections: vec![
                section,
                Arc::new(Section::uniform(STONE)),
                Arc::new(Section::uniform(STONE)),
            ],
            elapsed_us: 0,
        },
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    while !s.loaded_cols.contains(&[0, 0]) {
        s.save_poll(&mut Null);
        s.sim_update();
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(1));
    }
    s
}

#[test]
fn dos_sesiones_con_hilos_reales_columna_solo_agua_y_cero_espera_en_frames() {
    let temp = Temp::new();
    let mut first = opened(&temp.0);
    assert!(first.pour_water([8, 1, 8]));
    first.checkpoint_save(13);
    for _ in 0..100 {
        first.save_pump();
    }
    assert!(
        first.save.as_ref().unwrap().water_pending,
        "sin drenar frames no hay acuse"
    );
    assert_eq!(first.save.as_ref().unwrap().frame_wait_ns, 0);
    // Cierra sin necesidad de que llegue otro frame del renderizador.
    first.finish_saving().unwrap();
    drop(first);
    let store = RegionStore::open(&temp.0, world()).unwrap();
    let log = store.read_region([0, 0]).unwrap().0;
    assert!(log.has_water());
    assert_eq!(log.cell_count(), 0);
    assert_eq!(log.effective_version(), 3);
    let saved = log.column([0, 0]).unwrap().water()[&0].clone();
    assert_eq!(saved.cells(), &[(vx_core::idx(8, 1, 8) as u16, 23)]);
    let remainder = store.water_remainder().unwrap();
    drop(store);

    let mut second = opened(&temp.0);
    // El espejo tiene la capa de disco ya al cargar, antes de recibir un frame de vx-sim.
    assert_eq!(second.water_at([8, 1, 8]), 23);
    assert_eq!(second.save.as_ref().unwrap().water_clock, Some(remainder));
    second.finish_saving().unwrap();
    let store = RegionStore::open(&temp.0, world()).unwrap();
    assert_eq!(
        store
            .read_region([0, 0])
            .unwrap()
            .0
            .column([0, 0])
            .unwrap()
            .water()[&0]
            .cells(),
        saved.cells()
    );
}

#[test]
fn abrir_sin_water_preserva_agua_guardada_y_reloj() {
    let temp = Temp::new();
    let store = RegionStore::open(&temp.0, world()).unwrap();
    let mut log = EditLog::new(world());
    log.set_column_water(
        [0, 0],
        7,
        BTreeMap::from([(0, WaterSection::new(vec![(8, 23)], vec![8]).unwrap())]),
    )
    .unwrap();
    store
        .update_region(
            [0, 0],
            vec![ColumnUpdate {
                column: [0, 0],
                edits: log.column([0, 0]).cloned(),
            }],
        )
        .unwrap();
    store.checkpoint_water(7, 3).unwrap();
    drop(store);
    let mut s = Streamer::new(1, WorldKind::Plain, 42, 1);
    s.enable_saving(&temp.0, world()).unwrap();
    s.versions.insert([0, 0], 1);
    s.apply_result(
        &mut Null,
        JobResult::ColumnGenerated {
            col: [0, 0],
            version: 1,
            sections: (0..3).map(|_| Arc::new(Section::uniform(AIR))).collect(),
            elapsed_us: 0,
        },
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    while !s.loaded_cols.contains(&[0, 0]) {
        s.save_poll(&mut Null);
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(1));
    }
    s.save.as_mut().unwrap().dirty.insert([0, 0], 1);
    s.checkpoint_save(8);
    s.finish_saving().unwrap();
    let store = RegionStore::open(&temp.0, world()).unwrap();
    assert_eq!(store.water_remainder(), Some(3));
    assert_eq!(
        store
            .read_region([0, 0])
            .unwrap()
            .0
            .column([0, 0])
            .unwrap()
            .water(),
        log.column([0, 0]).unwrap().water()
    );
}

#[test]
fn un_acuse_anterior_no_borra_una_importacion_posterior() {
    let temp = Temp::new();
    let mut s = opened(&temp.0);
    let section = WaterSection::new(vec![(7, 23)], vec![7]).unwrap();
    s.save
        .as_mut()
        .unwrap()
        .water
        .insert([1, 0, 0], section.clone());
    s.save.as_mut().unwrap().imported.insert([1, 0]);
    s.save_accept_water(WaterSnapshot {
        owned: BTreeSet::from([[0, 0, 0]]),
        sections: BTreeMap::new(),
        remainder: 0,
        tick: 0,
    });
    assert_eq!(s.save.as_ref().unwrap().water[&[1, 0, 0]], section);
    s.finish_saving().unwrap();
}
