//! Regresiones independientes de la revisión: el cast saturado no es una posición mundial.
use super::*;
use vx_core::STONE;

#[test]
fn origen_fuera_de_i32_no_se_proyecta_sobre_una_seccion_cargada() {
    let mut streamer = Streamer::new(1, WorldKind::Plain, 42, 1);
    for (origin, section) in [
        ([f32::MAX, 0.5, 0.5], [i32::MAX >> 5, 0, 0]),
        ([-f32::MAX, 0.5, 0.5], [i32::MIN >> 5, 0, 0]),
        ([i32::MAX as f32, 0.5, 0.5], [i32::MAX >> 5, 0, 0]),
    ] {
        streamer.loaded.clear();
        streamer
            .loaded
            .insert(section, Arc::new(Section::uniform(STONE)));
        // El eje X no avanza: checked_add(Y) no detectaría una X saturada.
        assert_eq!(
            streamer.select_block_within(origin, [0.0, 1.0, 0.0], 2.0),
            None
        );
    }
}

#[test]
fn origen_lejano_representable_sigue_siendo_valido() {
    let mut streamer = Streamer::new(1, WorldKind::Plain, 42, 1);
    for x in [i32::MIN, i32::MAX - 255] {
        streamer.loaded.clear();
        streamer
            .loaded
            .insert([x >> 5, 0, 0], Arc::new(Section::uniform(STONE)));
        let hit = streamer
            .select_block_within([x as f32, 0.5, 0.5], [0.0, 1.0, 0.0], 2.0)
            .unwrap();
        assert_eq!(hit.voxel, [x, 1, 0]);
    }
}

#[test]
fn radio_extremo_no_desborda_al_calcular_alcance_del_selector() {
    let streamer = Streamer::new(1, WorldKind::Plain, 42, i32::MAX);
    assert_eq!(streamer.select_block([0.5; 3], [1.0, 0.0, 0.0]), None);
}
