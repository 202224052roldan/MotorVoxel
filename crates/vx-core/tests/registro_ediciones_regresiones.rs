//! Regresiones de F8-P4: una carga rechazada no puede cambiar la capa del jugador.

use std::sync::Arc;

use vx_core::boxels::{BoxelEdits, CellParts, Shape, ShapeSectionBuilder};
use vx_core::gen::WorldKind;
use vx_core::save::{choose_body, EditLog, GeneratedCell, SaveError, SectionBody};
use vx_core::world::WorldSpec;
use vx_core::{AIR, SEC_VOLUME, STONE, WOOD};

fn mixed_log(last_column: [i32; 2]) -> EditLog {
    let world = WorldSpec::new(WorldKind::Plain, 42).key();
    let mut log = EditLog::new(world);
    log.push_section(
        [0, 0],
        0,
        7,
        SectionBody::delta([([1, 1, 1], CellParts::from_block(STONE))]).unwrap(),
    );
    log.push_section(
        last_column,
        1,
        7,
        SectionBody::full(&vec![STONE; SEC_VOLUME]).unwrap(),
    );
    EditLog::decode(&log.encode(), &world).unwrap()
}

fn populated_layer() -> BoxelEdits {
    let mut edits = BoxelEdits::with_floor(Some(0));
    let mut builder = ShapeSectionBuilder::default();
    builder
        .place([5, 5, 5], [0, 6, 6], [16, 4, 4], WOOD)
        .unwrap();
    edits.install_generated([0, 0, 0], Arc::new(builder.build().unwrap()));
    edits.install_cells([0, 0, 0], [([2, 2, 2], CellParts::from_block(WOOD))]);
    edits.install_cells([4, 0, 0], [([3, 3, 3], CellParts::from_block(STONE))]);
    edits
}

fn assert_unchanged(before: &BoxelEdits, after: &BoxelEdits) {
    assert_eq!(before.floor(), after.floor());
    let world = WorldSpec::new(WorldKind::Plain, 42).key();
    assert!(
        EditLog::from_edits(before, world, 0) == EditLog::from_edits(after, world, 0),
        "un error no debe sustituir ni añadir celdas del jugador"
    );
    for section in [[0, 0, 0], [4, 0, 0]] {
        assert!(
            Arc::ptr_eq(
                &before.snapshot(section).unwrap(),
                &after.snapshot(section).unwrap()
            ),
            "un error tampoco debe invalidar los snapshots usados por trabajos en vuelo"
        );
    }
}

#[test]
fn rechazar_una_seccion_completa_no_aplica_el_delta_anterior() {
    let log = mixed_log([0, 0]);
    let mut edits = populated_layer();
    let before = edits.clone();
    assert_eq!(
        log.apply_to(&mut edits),
        Err(SaveError::NeedsBase([0, 1, 0]))
    );
    assert_unchanged(&before, &edits);
}

#[test]
fn una_base_incompleta_no_deja_secciones_aplicadas_a_medias() {
    let mut log = mixed_log([0, 0]);
    log.push_section(
        [0, 0],
        2,
        7,
        SectionBody::full(&vec![WOOD; SEC_VOLUME]).unwrap(),
    );
    let mut edits = populated_layer();
    let before = edits.clone();
    assert_eq!(
        log.apply_to_with_base(&mut edits, |cell| { (cell != [10, 64, 0]).then_some(AIR) }),
        Err(SaveError::NeedsBase([0, 2, 0]))
    );
    assert_unchanged(&before, &edits);
    assert!(edits.snapshot([0, 1, 0]).is_none());
    // Reintentar con toda la base disponible aplica el registro completo.
    assert_eq!(
        log.apply_to_with_base(&mut edits, |_| Some(AIR)).unwrap(),
        1 + 2 * SEC_VOLUME
    );
    assert_eq!(edits.sample([1, 1, 1], [0; 3], AIR), STONE);
    assert_eq!(edits.sample([10, 64, 0], [0; 3], AIR), WOOD);
}

#[test]
fn una_coordenada_no_representable_no_aplica_el_delta_anterior() {
    let log = mixed_log([i32::MAX, 0]);
    let mut edits = populated_layer();
    let before = edits.clone();
    assert!(matches!(
        log.apply_to_with_base(&mut edits, |_| Some(AIR)),
        Err(SaveError::Corrupt(_))
    ));
    assert_unchanged(&before, &edits);
}

#[test]
fn una_seccion_completa_conserva_los_borrados_sobre_formas_generadas() {
    let world = WorldSpec::new(WorldKind::Plain, 42).key();
    let mut builder = ShapeSectionBuilder::default();
    let erased = [31, 31, 31];
    let replaced = [30, 31, 31];
    for local in [erased, replaced] {
        builder.place(local, [0, 6, 6], [16, 4, 4], WOOD).unwrap();
    }
    let generated = Arc::new(builder.build().unwrap());
    let mut source = BoxelEdits::default();
    source.install_generated([0, 0, 0], Arc::clone(&generated));
    let whole = Shape::rectangular([16; 3]).unwrap();
    for local in [erased, replaced] {
        source
            .erase(local.map(|v| i64::from(v) * 16), &whole, |_| Some(AIR))
            .unwrap();
    }
    source
        .place(replaced.map(|v| i64::from(v) * 16), &whole, STONE, |_| {
            Some(AIR)
        })
        .unwrap();
    // Suficientes ediciones reales para que el selector use la sección completa RLE.
    let mut raster = vec![AIR; SEC_VOLUME];
    for (pos, block) in raster.iter_mut().enumerate().take(2_000) {
        let local = [
            (pos & 31) as u8,
            ((pos >> 10) & 31) as u8,
            ((pos >> 5) & 31) as u8,
        ];
        source
            .place(local.map(|v| i64::from(v) * 16), &whole, STONE, |_| {
                Some(AIR)
            })
            .unwrap();
        *block = STONE;
    }
    raster[vx_core::idx(30, 31, 31)] = STONE;
    let player = source.edited_section([0, 0, 0]).unwrap();
    let body = choose_body(
        player.cells().map(|(cell, parts)| (*cell, parts.clone())),
        Some(&raster),
    )
    .unwrap();
    assert!(matches!(body, SectionBody::Full(_)));
    let mut log = EditLog::new(world);
    log.push_section([0, 0], 0, 7, body);
    let decoded = EditLog::decode(&log.encode(), &world).unwrap();
    let expected_log = EditLog::from_edits(&source, world, 7);

    for generate_first in [false, true] {
        let mut restored = BoxelEdits::default();
        if generate_first {
            restored.install_generated([0, 0, 0], Arc::clone(&generated));
        }
        assert_eq!(
            decoded
                .apply_to_with_base(&mut restored, |cell| {
                    let local = cell.map(|v| v as u8);
                    Some(match generated.get(local) {
                        Some(parts) => GeneratedCell::Parts(parts.clone()),
                        None => GeneratedCell::Block(AIR),
                    })
                })
                .unwrap(),
            2_002
        );
        if !generate_first {
            restored.install_generated([0, 0, 0], Arc::clone(&generated));
        }
        assert_eq!(
            restored.sample([31, 31, 31], [0, 3, 3], AIR),
            AIR,
            "la rama borrada no debe reaparecer"
        );
        assert_eq!(restored.sample([30, 31, 31], [0, 3, 3], AIR), STONE);
        assert_eq!(EditLog::from_edits(&restored, world, 7), expected_log);
        // También sobrevive a otra descarga y regeneración de las ramas.
        restored.remove_generated([0, 0, 0]);
        restored.install_generated([0, 0, 0], Arc::clone(&generated));
        assert_eq!(restored.snapshot([0, 0, 0]), source.snapshot([0, 0, 0]));
        assert_eq!(
            EditLog::from_edits(&restored, world, 7).content_hash(),
            expected_log.content_hash()
        );
    }
}
