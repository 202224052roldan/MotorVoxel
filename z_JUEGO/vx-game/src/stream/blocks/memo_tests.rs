//! El memo de secciones lee lo mismo que la autoridad, y los contadores de bytes que publica
//! la autoridad coinciden con la suma recorrida.
use super::*;
use vx_core::boxels::ShapeSectionBuilder;
use vx_core::gen::WorldKind;
use vx_core::{AIR, SAND, STONE, WOOD};

fn world() -> WorldKey {
    vx_core::world::WorldSpec::new(WorldKind::Plain, 7).key()
}

/// Piedra abajo, arena en una franja y aire encima: paleta de tres entradas.
fn ground() -> Arc<Section> {
    Arc::new(Section::from_fn(|x, y, _| {
        if y < 4 {
            STONE
        } else if y < 6 && x % 3 == 0 {
            SAND
        } else {
            AIR
        }
    }))
}

/// Una rama fina generada (pieza parcial) en mitad de la sección.
fn branch() -> Arc<ShapeSection> {
    let mut builder = ShapeSectionBuilder::default();
    builder
        .place([8, 8, 8], [0; 3], [4, 16, 4], WOOD)
        .expect("rama");
    Arc::new(builder.build().expect("sección con rama"))
}

fn load(coord: Coord3, generated: Option<Arc<ShapeSection>>) -> BlockCommand {
    BlockCommand::Load {
        coord,
        base: ground(),
        generated,
        player: None,
    }
}

/// Autoridad con cuatro secciones cargadas: lisa, con rama generada, lisa en negativo y
/// una segunda lisa que comparte entrada del memo con la primera (misma paridad).
fn authority() -> BlockAuthority {
    let tiles = TileMap::new();
    let mut authority = BlockAuthority::default();
    authority.apply(
        &BlockCommand::Bootstrap {
            edits: BoxelEdits::default(),
            world: world(),
        },
        &tiles,
    );
    for command in [
        load([0, 0, 0], None),
        load([1, 0, 0], Some(branch())),
        load([-1, 0, -1], None),
        load([2, 0, 0], None),
    ] {
        authority.apply(&command, &tiles);
    }
    authority
}

/// Celdas que cruzan todas las secciones (cargadas y no), saltando entre ellas para forzar
/// reemplazos en el memo.
fn probes() -> Vec<Cell> {
    let mut cells = Vec::new();
    for sx in -2..=3i32 {
        for sz in -2..=1i32 {
            for sy in -1..=1i32 {
                for (lx, ly, lz) in [(0, 0, 0), (31, 5, 31), (9, 8, 9), (8, 8, 8), (3, 4, 17)] {
                    cells.push([sx * 32 + lx, sy * 32 + ly, sz * 32 + lz]);
                }
            }
        }
    }
    // Segundo pase entrelazado: secciones de la misma paridad una detrás de otra.
    let mut interleaved = Vec::new();
    for pair in cells.chunks(2) {
        interleaved.extend(pair.iter().rev().copied());
    }
    cells.extend(interleaved);
    cells
}

fn assert_memo_matches(authority: &BlockAuthority, memo: &SectionMemo, label: &str) {
    for cell in probes() {
        assert_eq!(
            memo.block_at(authority, cell),
            authority.block_at(cell),
            "{label}: bloque de {cell:?}"
        );
        assert_eq!(
            memo.is_loaded(authority, cell),
            authority.is_loaded(cell),
            "{label}: carga de {cell:?}"
        );
        assert_eq!(
            memo.is_partial(authority, cell),
            authority.is_partial(cell),
            "{label}: parcial de {cell:?}"
        );
    }
}

#[test]
fn el_memo_lee_lo_mismo_que_la_autoridad_en_secciones_lisas_con_formas_y_sin_cargar() {
    let authority = authority();
    let memo = SectionMemo::default();
    assert_memo_matches(&authority, &memo, "recién cargado");
    // La rama generada es una celda parcial y su sección no es lisa.
    assert!(authority.is_partial([32 + 8, 8, 8]));
    assert!(memo.is_partial(&authority, [32 + 8, 8, 8]));
    assert_eq!(memo.block_at(&authority, [5 * 32, 0, 0]), None);
}

#[test]
fn tras_escribir_y_vaciar_el_memo_ve_las_ediciones() {
    let mut authority = authority();
    let memo = SectionMemo::default();
    // Deja resueltas las secciones como lisas.
    assert_memo_matches(&authority, &memo, "antes de editar");
    // Una losa (pieza parcial) y un hueco explícito del jugador en la sección lisa [0,0,0],
    // y un movimiento de la simulación en [2,0,0].
    let mut slab = ShapeSectionBuilder::default();
    slab.place([4, 10, 4], [0; 3], [16, 8, 16], WOOD)
        .expect("losa");
    let slab = slab.build().expect("sección con losa");
    let parts = slab.get([4, 10, 4]).expect("celda de la losa").clone();
    authority.set([4, 10, 4], Some(parts));
    authority.set([1, 1, 1], Some(CellParts::default()));
    assert!(authority.set_block_from_simulation([64, 5, 0], AIR));
    memo.clear();
    assert_memo_matches(&authority, &memo, "después de editar");
    assert!(memo.is_partial(&authority, [4, 10, 4]));
    assert_eq!(memo.block_at(&authority, [1, 1, 1]), Some(AIR));
    assert_eq!(memo.block_at(&authority, [64, 5, 0]), Some(AIR));
}

/// Suma recorrida de `byte_size`, que es lo que `publish` calculaba en cada tick sucio.
fn walked(authority: &BlockAuthority) -> (usize, usize) {
    (
        authority.base.values().map(|s| s.byte_size()).sum(),
        authority.raster.values().map(|s| s.byte_size()).sum(),
    )
}

#[test]
fn los_contadores_de_bytes_coinciden_con_la_suma_recorrida() {
    let tiles = TileMap::new();
    let mut authority = authority();
    let check = |authority: &mut BlockAuthority, label: &str| {
        let (base, raster) = walked(authority);
        assert_eq!(authority.base_bytes, base, "{label}: base");
        assert_eq!(authority.raster_bytes, raster, "{label}: raster");
        let stats = authority.publish(0).stats;
        assert_eq!(stats.shared_base_bytes, base, "{label}: base publicada");
        assert_eq!(stats.raster_bytes, raster, "{label}: raster publicado");
        assert_eq!(stats.base_sections, authority.base.len(), "{label}");
    };
    check(&mut authority, "cuatro secciones cargadas");

    // Una edición crea el raster de su sección al pedir el terreno; otra lo parchea y una
    // tercera (bloque fuera de la paleta) lo invalida.
    authority.set([1, 1, 1], Some(CellParts::default()));
    assert!(authority.terrain([0, 0, 0]).is_some());
    assert!(authority.raster_bytes > 0);
    check(&mut authority, "raster creado");
    authority.set([2, 1, 1], Some(CellParts::default()));
    check(&mut authority, "raster parcheado");
    authority.set([3, 1, 1], Some(CellParts::from_block(WOOD)));
    check(&mut authority, "raster invalidado");
    assert!(authority.terrain([0, 0, 0]).is_some());
    check(&mut authority, "raster reconstruido");

    // Recargar una sección residente sustituye su base sin contarla dos veces.
    authority.apply(&load([0, 0, 0], None), &tiles);
    check(&mut authority, "recarga");
    // Descargar quita la base y el raster.
    authority.apply(&BlockCommand::Unload([0, 0, 0]), &tiles);
    authority.apply(&BlockCommand::Unload([1, 0, 0]), &tiles);
    check(&mut authority, "dos descargas");
    for coord in [[-1, 0, -1], [2, 0, 0]] {
        authority.apply(&BlockCommand::Unload(coord), &tiles);
    }
    check(&mut authority, "todo descargado");
    assert_eq!((authority.base_bytes, authority.raster_bytes), (0, 0));
}
