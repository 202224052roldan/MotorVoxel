//! Pruebas del volumen de oclusión mantenido por el streamer (ADR-007, O2). No necesitan GPU:
//! un backend espía guarda una copia del volumen que se le sube.

use std::sync::Arc;

use vx_core::boxels::Shape;
use vx_core::gen::WorldKind;
use vx_core::{Section, AIR, LEAVES, STONE};
use vx_render::occlusion::{OcclusionVolume, OPAQUE};
use vx_render::{
    BackendInfo, Camera, FrameStats, MeshVertex, RenderBackend, RenderError, SectionKey,
};

use super::super::Streamer;

/// Backend que acepta la oclusión y conserva lo último subido.
#[derive(Default)]
struct Spy {
    uploads: usize,
    bytes: u64,
    last: Option<OcclusionVolume>,
}

impl RenderBackend for Spy {
    fn info(&self) -> &BackendInfo {
        panic!("esta prueba no consulta información de GPU")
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
    fn upload_light_occlusion(&mut self, volume: &mut OcclusionVolume) -> Result<u64, RenderError> {
        let dirty = volume.take_dirty();
        let bytes: u64 = dirty
            .iter()
            .map(|b| b.size.iter().map(|&v| u64::from(v)).product::<u64>())
            .sum();
        self.uploads += 1;
        self.bytes += bytes;
        self.last = Some(volume.clone());
        Ok(bytes)
    }
    fn render(&mut self, _: f32) -> Result<FrameStats, RenderError> {
        Ok(FrameStats::default())
    }
}

/// Streamer con la sección (0,0,0) de piedra con un hueco de aire en (5,5,5), hojas en
/// (6,5,5) y el resto de su columna de aire.
fn fixture() -> Streamer {
    let mut s = Streamer::new(1, WorldKind::Plain, 42, 1);
    s.loaded.clear();
    let rock = Section::from_fn(|x, y, z| match (x, y, z) {
        (5, 5, 5) => AIR,
        (6, 5, 5) => LEAVES,
        _ => STONE,
    });
    s.loaded.insert([0, 0, 0], Arc::new(rock));
    s.loaded.insert([0, 1, 0], Arc::new(Section::uniform(AIR)));
    s.versions.insert([0, 0], 1);
    s
}

#[test]
fn sin_oclusion_no_se_toca_el_backend() {
    let mut s = fixture();
    let mut spy = Spy::default();
    s.sync_light_occlusion(&mut spy, [16.0, 20.0, 16.0])
        .unwrap();
    assert_eq!(spy.uploads, 0);
    assert_eq!(s.occlusion_stats(), Default::default());
}

#[test]
fn el_primer_sync_rellena_el_volumen_con_lo_cargado_y_lo_sube_entero() {
    let mut s = fixture();
    s.enable_light_occlusion();
    let mut spy = Spy::default();
    s.sync_light_occlusion(&mut spy, [16.0, 20.0, 16.0])
        .unwrap();
    let volume = spy.last.as_ref().expect("se subió el volumen");
    assert_eq!(volume.cost_at([0, 0, 0]), OPAQUE);
    assert_eq!(volume.cost_at([5, 5, 5]), 0, "el hueco es aire");
    assert_eq!(volume.cost_at([6, 5, 5]), 1, "las hojas filtran");
    assert_eq!(volume.cost_at([0, 40, 0]), 0);
    assert_eq!(
        spy.bytes,
        128 * 64 * 128,
        "la primera subida es el volumen entero"
    );
    assert_eq!(s.occlusion_stats().sections_written, 2);
    // Sin cambios, el frame siguiente no sube nada.
    s.sync_light_occlusion(&mut spy, [16.0, 20.0, 16.0])
        .unwrap();
    assert_eq!(spy.bytes, 128 * 64 * 128);
}

#[test]
fn una_edicion_de_forma_llega_al_volumen() {
    let mut s = fixture();
    s.enable_light_occlusion();
    let mut spy = Spy::default();
    s.sync_light_occlusion(&mut spy, [16.0, 20.0, 16.0])
        .unwrap();
    // Losa en la celda de aire (0, 33, 0) de la sección de encima: tapa la cara de arriba.
    s.place_shape(
        [0, 33 * 16, 0],
        &Shape::rectangular([16, 8, 16]).unwrap(),
        STONE,
    )
    .unwrap();
    // Una rama fina en (2, 33, 0) deja pasar la luz con filtro.
    s.place_shape(
        [2 * 16, 33 * 16 + 6, 6],
        &Shape::rectangular([16, 4, 4]).unwrap(),
        STONE,
    )
    .unwrap();
    s.sync_light_occlusion(&mut spy, [16.0, 20.0, 16.0])
        .unwrap();
    let volume = spy.last.as_ref().unwrap();
    assert_eq!(volume.cost_at([0, 33, 0]), OPAQUE, "losa");
    assert_eq!(volume.cost_at([2, 33, 0]), 1, "rama fina");
    assert_eq!(volume.cost_at([1, 33, 0]), 0, "aire sin tocar");
    // Borrar la piedra de (0,0,0) abre esa celda.
    s.erase_shape([0, 0, 0], &Shape::rectangular([16, 16, 16]).unwrap())
        .unwrap();
    s.sync_light_occlusion(&mut spy, [16.0, 20.0, 16.0])
        .unwrap();
    assert_eq!(spy.last.as_ref().unwrap().cost_at([0, 0, 0]), 0);
}

#[test]
fn descargar_una_seccion_la_borra_del_volumen() {
    let mut s = fixture();
    s.enable_light_occlusion();
    let mut spy = Spy::default();
    s.sync_light_occlusion(&mut spy, [16.0, 20.0, 16.0])
        .unwrap();
    s.loaded.remove(&[0, 0, 0]);
    s.occlusion_section_unloaded([0, 0, 0]);
    s.sync_light_occlusion(&mut spy, [16.0, 20.0, 16.0])
        .unwrap();
    assert_eq!(
        spy.last.as_ref().unwrap().cost_at([0, 0, 0]),
        0,
        "sin datos no ocluye"
    );
}

#[test]
fn moverse_recentra_y_rellena_lo_que_entra() {
    let mut s = fixture();
    // Sección lejana en x=3 (x 96..128), fuera del primer volumen (x -48..80).
    s.loaded
        .insert([3, 0, 0], Arc::new(Section::uniform(STONE)));
    s.enable_light_occlusion();
    let mut spy = Spy::default();
    s.sync_light_occlusion(&mut spy, [16.0, 20.0, 16.0])
        .unwrap();
    assert_eq!(
        spy.last.as_ref().unwrap().cost_at([100, 0, 0]),
        0,
        "aún fuera"
    );
    s.sync_light_occlusion(&mut spy, [80.0, 20.0, 16.0])
        .unwrap();
    let volume = spy.last.as_ref().unwrap();
    assert!(volume.contains([100, 0, 0]));
    assert_eq!(
        volume.cost_at([100, 0, 0]),
        OPAQUE,
        "la sección que entra se escribe"
    );
}

#[test]
fn un_backend_sin_oclusion_devuelve_el_error() {
    struct Legacy;
    impl RenderBackend for Legacy {
        fn info(&self) -> &BackendInfo {
            panic!()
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
    let mut s = fixture();
    s.enable_light_occlusion();
    assert!(s
        .sync_light_occlusion(&mut Legacy, [16.0, 20.0, 16.0])
        .is_err());
}
