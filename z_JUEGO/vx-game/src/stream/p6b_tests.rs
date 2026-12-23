//! P6b: formas generadas (ramas finas) en el streamer. Se instalan en `edits` al llegar la
//! columna, se retiran al descargarla si nadie las editó y se conservan si se editaron.

use std::sync::Arc;

use vx_core::boxels::{Shape, ShapeSection, ShapeSectionBuilder};
use vx_core::gen::WorldKind;
use vx_core::{Section, AIR, STONE, WOOD};
use vx_jobs::JobResult;
use vx_render::{
    BackendInfo, Camera, FrameStats, MeshVertex, RenderBackend, RenderError, SectionKey,
};

use super::Streamer;

#[derive(Default)]
struct Null;

impl RenderBackend for Null {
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
    fn render(&mut self, _: f32) -> Result<FrameStats, RenderError> {
        Ok(FrameStats::default())
    }
}

/// Rama fina en la celda (5, 5, 5) de la sección, como las del generador.
fn branch() -> Arc<ShapeSection> {
    let mut builder = ShapeSectionBuilder::default();
    builder
        .place([5, 5, 5], [0, 6, 6], [16, 4, 4], WOOD)
        .unwrap();
    Arc::new(builder.build().unwrap())
}

fn shaped_result(version: u64) -> JobResult {
    JobResult::ColumnGeneratedShaped {
        col: [0, 0],
        version,
        sections: (0..3).map(|_| Arc::new(Section::uniform(AIR))).collect(),
        shapes: vec![None, Some(branch()), None],
        elapsed_us: 0,
    }
}

#[test]
fn la_columna_con_formas_las_instala_y_carga_sus_bloques() {
    let mut s = Streamer::new(1, WorldKind::Plain, 42, 1);
    s.versions.insert([0, 0], 1);
    assert!(s.apply_result(&mut Null, shaped_result(1)));
    assert!(
        s.loaded.contains_key(&[0, 1, 0]),
        "los bloques llegan como siempre"
    );
    assert_eq!(s.edits.snapshot([0, 1, 0]), Some(branch()));
    assert!(s.edits.snapshot([0, 0, 0]).is_none());
    assert!(s.generated_shapes.contains(&[0, 1, 0]));
}

#[test]
fn un_resultado_viejo_no_instala_formas() {
    let mut s = Streamer::new(1, WorldKind::Plain, 42, 1);
    s.versions.insert([0, 0], 2);
    assert!(!s.apply_result(&mut Null, shaped_result(1)));
    assert!(s.edits.snapshot([0, 1, 0]).is_none());
    assert!(s.generated_shapes.is_empty());
}

#[test]
fn una_seccion_editada_conserva_su_version_y_deja_de_ser_generada() {
    let mut s = Streamer::new(1, WorldKind::Plain, 42, 1);
    s.versions.insert([0, 0], 1);
    assert!(s.apply_result(&mut Null, shaped_result(1)));
    // El jugador pone una losa en otra celda de la misma sección (y = 32..63).
    s.place_shape(
        [0, 40 * 16, 0],
        &Shape::rectangular([16, 8, 16]).unwrap(),
        STONE,
    )
    .unwrap();
    assert!(!s.generated_shapes.contains(&[0, 1, 0]));
    let shapes = s.edits.snapshot([0, 1, 0]).unwrap();
    assert!(shapes.get([5, 5, 5]).is_some(), "la rama generada sigue");
    assert!(
        shapes.get([0, 8, 0]).is_some(),
        "y la losa del jugador también"
    );
    // Una columna regenerada no pisa la versión del jugador.
    assert!(!s.edits.install_generated([0, 1, 0], branch()));
}

#[test]
fn descargar_retira_las_formas_generadas_pero_no_las_editadas() {
    let mut s = Streamer::new(1, WorldKind::Plain, 42, 1);
    s.versions.insert([0, 0], 1);
    assert!(s.apply_result(&mut Null, shaped_result(1)));
    // Otra columna, editada por el jugador.
    s.versions.insert([1, 0], 1);
    assert!(s.apply_result(
        &mut Null,
        JobResult::ColumnGeneratedShaped {
            col: [1, 0],
            version: 1,
            sections: (0..3).map(|_| Arc::new(Section::uniform(AIR))).collect(),
            shapes: vec![None, Some(branch()), None],
            elapsed_us: 0,
        }
    ));
    s.place_shape(
        [32 * 16, 40 * 16, 0],
        &Shape::rectangular([16, 8, 16]).unwrap(),
        STONE,
    )
    .unwrap();
    // La cámara se va lejos: las dos columnas se descargan.
    s.update(&mut Null, [100_000.0, 40.0, 100_000.0], 0, 0);
    assert!(
        s.edits.snapshot([0, 1, 0]).is_none(),
        "la generada se retira"
    );
    assert!(
        s.edits.snapshot([1, 1, 0]).is_some(),
        "la editada se conserva"
    );
    assert!(s.generated_shapes.is_empty());
}
