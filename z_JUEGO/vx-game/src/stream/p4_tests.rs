//! F8-P4.2: separar lo generado de lo editado en el streamer.
//!
//! El registro guarda solo las celdas del jugador: una sección con ramas finas (P6b) y una
//! sola edición exporta esa edición, no las ramas. Al recargar, las ramas se regeneran y la
//! edición queda encima; una rama borrada se registra como hueco explícito y sigue borrada.

use std::sync::Arc;

use vx_core::boxels::{Shape, ShapeSection, ShapeSectionBuilder};
use vx_core::gen::WorldKind;
use vx_core::save::{EditLog, SaveError, SectionBody};
use vx_core::world::{WorldKey, WorldSpec};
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

/// Forma del generador: ramas finas en dos celdas de la sección, como las de P6b.
fn branch() -> Arc<ShapeSection> {
    let mut builder = ShapeSectionBuilder::default();
    for cell in [[5u8, 5, 5], [6, 5, 5]] {
        builder.place(cell, [0, 6, 6], [16, 4, 4], WOOD).unwrap();
    }
    Arc::new(builder.build().unwrap())
}

fn shaped_result(col: [i32; 2], version: u64) -> JobResult {
    JobResult::ColumnGeneratedShaped {
        col,
        version,
        sections: (0..3).map(|_| Arc::new(Section::uniform(AIR))).collect(),
        shapes: vec![None, Some(branch()), None],
        elapsed_us: 0,
    }
}

fn world() -> WorldKey {
    WorldSpec::new(WorldKind::Plain, 42).key()
}

/// Streamer con la columna (0, 0) cargada y las ramas del generador instaladas.
fn loaded() -> Streamer {
    let mut streamer = Streamer::new(1, WorldKind::Plain, 42, 1);
    streamer.versions.insert([0, 0], 1);
    assert!(streamer.apply_result(&mut Null, shaped_result([0, 0], 1)));
    streamer
}

/// Celdas de la sección [0, 1, 0] que usan las pruebas (locales de la sección).
const BRANCH_A: [u8; 3] = [5, 5, 5];
const BRANCH_B: [u8; 3] = [6, 5, 5];

/// Losa del jugador en la celda de mundo (0, 40, 0) de la sección [0, 1, 0].
fn place_slab(streamer: &mut Streamer) {
    streamer
        .place_shape(
            [0, 40 * 16, 0],
            &Shape::rectangular([16, 8, 16]).unwrap(),
            STONE,
        )
        .unwrap();
}

/// Borra la rama de la celda de mundo (5, 37, 5) de la sección [0, 1, 0].
fn erase_branch(streamer: &mut Streamer) {
    streamer
        .erase_shape(
            [5 * 16, 37 * 16, 5 * 16],
            &Shape::rectangular([16, 16, 16]).unwrap(),
        )
        .unwrap();
}

#[test]
fn exportar_descargar_recargar_conserva_ramas_y_edicion() {
    let mut streamer = loaded();
    place_slab(&mut streamer);
    erase_branch(&mut streamer);
    let section = streamer
        .edits
        .snapshot([0, 1, 0])
        .expect("sección con formas");
    assert!(section.get(BRANCH_B).is_some(), "la rama intacta está");
    assert_eq!(
        section.get(BRANCH_A).map(|parts| parts.pieces().len()),
        Some(0),
        "la rama borrada es un hueco explícito"
    );

    let bytes = streamer.export_edit_log(world(), 12);

    // Descarga: se van los bloques y la capa generada, pero no las celdas del jugador.
    streamer.update(&mut Null, [100_000.0, 40.0, 100_000.0], 0, 0);
    let saved = streamer
        .edits
        .snapshot([0, 1, 0])
        .expect("la capa del jugador se conserva");
    assert!(
        saved.get(BRANCH_B).is_none(),
        "las ramas generadas se retiran"
    );
    assert!(saved.get([0, 8, 0]).is_some(), "la losa del jugador sigue");

    // Recarga de la misma columna: las formas generadas vuelven a llegar.
    streamer.versions.insert([0, 0], 2);
    assert!(streamer.apply_result(&mut Null, shaped_result([0, 0], 2)));
    let reloaded = streamer
        .edits
        .snapshot([0, 1, 0])
        .expect("sección recargada");
    assert!(reloaded.get(BRANCH_B).is_some(), "la rama se regenera");
    assert_eq!(
        reloaded.get(BRANCH_A).map(|parts| parts.pieces().len()),
        Some(0),
        "la rama borrada sigue borrada"
    );
    assert!(reloaded.get([0, 8, 0]).is_some(), "la losa sobrevive");

    // Y el registro guardado, importado en un streamer nuevo, da el mismo estado.
    let expected = streamer.edits.snapshot([0, 1, 0]).unwrap();
    let mut restored = Streamer::new(1, WorldKind::Plain, 42, 1);
    assert_eq!(restored.import_edit_log(&bytes, &world()).unwrap(), 2);
    restored.versions.insert([0, 0], 1);
    assert!(restored.apply_result(&mut Null, shaped_result([0, 0], 1)));
    assert_eq!(restored.edits.snapshot([0, 1, 0]), Some(expected));
}

#[test]
fn importar_antes_de_instalar_las_formas_reproduce_el_estado() {
    let mut source = loaded();
    place_slab(&mut source);
    erase_branch(&mut source);
    let expected = source.edits.snapshot([0, 1, 0]).unwrap();
    let bytes = source.export_edit_log(world(), 7);

    let mut restored = Streamer::new(1, WorldKind::Plain, 42, 1);
    let installed = restored.import_edit_log(&bytes, &world()).unwrap();
    assert_eq!(installed, 2, "la losa y el hueco, nada más");
    let imported = restored
        .edits
        .snapshot([0, 1, 0])
        .expect("registro importado");
    assert!(
        imported.get(BRANCH_B).is_none(),
        "importar no inventa ramas: se regeneran"
    );
    // Al llegar la generación, las ramas se suman **debajo** y el hueco del jugador manda.
    restored.versions.insert([0, 0], 1);
    assert!(restored.apply_result(&mut Null, shaped_result([0, 0], 1)));
    assert_eq!(restored.edits.snapshot([0, 1, 0]), Some(expected));
}

#[test]
fn el_registro_exportado_solo_lleva_celdas_del_jugador() {
    let mut streamer = loaded();
    place_slab(&mut streamer);
    erase_branch(&mut streamer);

    let bytes = streamer.export_edit_log(world(), 3);
    let log = EditLog::decode(&bytes, &world()).expect("el registro exportado decodifica");
    assert_eq!(log.cell_count(), 2, "las dos celdas del jugador");
    assert_eq!(log.last_tick([0, 0]), Some(3));
    let body = log.section([0, 1, 0]).expect("la sección editada está");
    assert!(
        body.encoded_len() <= 16,
        "una sección con ramas y las celdas del jugador: {} B",
        body.encoded_len()
    );
    let SectionBody::Delta(cells) = body else {
        panic!("el registro de una sección editada es un delta");
    };
    assert!(
        !cells.contains_key(&(vx_core::idx(6, 5, 5) as u32)),
        "la rama intacta no viaja"
    );
    assert!(
        cells.contains_key(&(vx_core::idx(0, 8, 0) as u32)),
        "la losa sí"
    );
    assert!(
        cells.contains_key(&(vx_core::idx(5, 5, 5) as u32)),
        "el hueco explícito también"
    );
}

#[test]
fn descargar_retira_las_ramas_de_la_seccion_mixta_y_conserva_su_edicion() {
    let mut streamer = loaded();
    // Segunda columna, con ramas y sin tocar por el jugador.
    streamer.versions.insert([1, 0], 1);
    assert!(streamer.apply_result(&mut Null, shaped_result([1, 0], 1)));
    place_slab(&mut streamer);
    // La sección mixta no pierde su identidad al editarla: los trabajos en vuelo comparan
    // el `Arc` del snapshot con `Arc::ptr_eq`.
    let before = streamer.edits.snapshot([0, 1, 0]).unwrap();
    let again = streamer.edits.snapshot([0, 1, 0]).unwrap();
    assert!(
        Arc::ptr_eq(&before, &again),
        "el snapshot conserva su identidad"
    );

    streamer.update(&mut Null, [100_000.0, 40.0, 100_000.0], 0, 0);
    assert!(streamer.generated_shapes.is_empty());
    let kept = streamer
        .edits
        .snapshot([0, 1, 0])
        .expect("la sección editada se queda");
    assert!(kept.get(BRANCH_B).is_none(), "sin ramas al descargar");
    assert!(kept.get([0, 8, 0]).is_some(), "con la celda del jugador");
    assert!(
        streamer.edits.snapshot([1, 1, 0]).is_none(),
        "la columna que solo tenía ramas no deja nada"
    );
}

#[test]
fn un_mundo_ajeno_o_una_version_de_generador_distinta_no_se_importan() {
    let mut source = loaded();
    place_slab(&mut source);
    let bytes = source.export_edit_log(world(), 1);

    let mut target = Streamer::new(1, WorldKind::Plain, 42, 1);
    // Otra semilla.
    let other_seed = WorldSpec::new(WorldKind::Plain, 7).key();
    assert!(matches!(
        target.import_edit_log(&bytes, &other_seed),
        Err(SaveError::ForeignWorld { .. })
    ));
    // Misma semilla y rango, otra versión del generador (D-9).
    let key = world();
    let newer = WorldKey::from_parts(
        key.seed(),
        key.kind(),
        key.gen_version() + 1,
        key.vertical_min(),
        key.vertical_max(),
        key.sections_high(),
    );
    assert!(matches!(
        target.import_edit_log(&bytes, &newer),
        Err(SaveError::ForeignWorld { .. })
    ));
    // Bytes truncados: error, nunca pánico ni media carga.
    assert!(target
        .import_edit_log(&bytes[..bytes.len() - 1], &key)
        .is_err());
    assert!(
        target.edits.is_empty(),
        "un registro rechazado no toca la capa"
    );
    // El registro bueno sí entra.
    assert_eq!(target.import_edit_log(&bytes, &key).unwrap(), 1);
}

#[test]
fn un_registro_mixto_rechazado_no_modifica_el_streamer() {
    let mut target = loaded();
    place_slab(&mut target);
    let before = target.edits.snapshot([0, 1, 0]).unwrap();
    let before_bytes = target.export_edit_log(world(), 7);
    let mut log = EditLog::new(world());
    log.push_section(
        [0, 0],
        0,
        7,
        SectionBody::delta([([1, 1, 1], vx_core::boxels::CellParts::from_block(STONE))]).unwrap(),
    );
    log.push_section(
        [0, 0],
        1,
        7,
        SectionBody::full(&vec![AIR; vx_core::SEC_VOLUME]).unwrap(),
    );

    assert_eq!(
        target.import_edit_log(&log.encode(), &world()),
        Err(SaveError::NeedsBase([0, 1, 0]))
    );
    assert_eq!(target.export_edit_log(world(), 7), before_bytes);
    assert!(target.edits.snapshot([0, 0, 0]).is_none());
    assert!(Arc::ptr_eq(
        &before,
        &target.edits.snapshot([0, 1, 0]).unwrap()
    ));
}
