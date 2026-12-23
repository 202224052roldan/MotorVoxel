//! El mundo `VerticalBiomes` (`--vertical-classic`) no cambió **entre `c9ce34a` y el relieve v2**:
//! sus secciones salían byte a byte iguales a las de `c9ce34a`, antes de la corrección de contención
//! de Paisaje. Biomas v2 (G2 de ADR-011, `gen_version` 9) cambió el relieve costero y el clima a
//! propósito; los hashes de abajo se regeneraron con el generador nuevo.

use vx_core::gen::hydro::grid::GridParams;
use vx_core::gen::hydro::network::{NetworkParams, RIVER_THRESHOLD};
use vx_core::gen::{self, RiverNetwork, WorldKind};
use vx_core::{material_id, Section};

const SEED: u32 = 20261027;
const KIND: WorldKind = WorldKind::VerticalBiomes;

fn network() -> RiverNetwork {
    RiverNetwork::bake(
        KIND,
        SEED,
        NetworkParams {
            grid: GridParams {
                cell: 64,
                size: 256,
            },
            threshold: RIVER_THRESHOLD,
            ..NetworkParams::default()
        },
    )
}

/// FNV-1a de 64 bits sobre el id de material de cada celda, en orden y-z-x.
fn hash_column(sections: &[Section]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for s in sections {
        for y in 0..32 {
            for z in 0..32 {
                for x in 0..32 {
                    h ^= material_id(s.get(x, y, z)) as u64;
                    h = h.wrapping_mul(0x0000_0100_0000_01b3);
                }
            }
        }
    }
    h
}

/// Columnas sin red de ríos y su hash, regenerado para biomas v2 (G2 de ADR-011).
const PLAIN: [(i32, i32, u64); 14] = [
    (0, 0, 0xf454f73de3380b25),
    (5, -3, 0x9b703fe6c5ac84a5),
    (-40, 12, 0xc1f32b7a8d6453c5),
    (100, 100, 0xa0ddca2670e96d05),
    (-130, 77, 0x23b2d364462e0305),
    (60, -200, 0x2d4cf054c379b905),
    (250, 30, 0x9b2fc2618954c825),
    (-260, -120, 0x785d36c414dc4f05),
    (51, -114, 0x6e997d4b1cac2325),
    (36, -112, 0x68699051a7039005),
    (57, -117, 0x6e997d4b1cac2325),
    (-169, 50, 0x3e89529b96f781e5),
    (-170, 51, 0xb5fb4c2fbfc75ea5),
    (-173, 49, 0x22df6c8e1e20d3a5),
];

/// Columnas atravesadas por la red de ríos y su hash, regenerado para biomas v2 (G2 de ADR-011).
const RIVER: [(i32, i32, u64); 12] = [
    (-175, 46, 0x6d7012881fd65a25),
    (-88, -168, 0xd0f6f9b4ddc0da85),
    (-106, -253, 0x681dcc9afb1a7185),
    (-54, -180, 0x14f530958c8f5185),
    (-7, 25, 0x1efe32d12eb75725),
    (28, 208, 0xa01fb817eb9c9b65),
    (193, 22, 0x8a4bb37940ac2325),
    (-175, 187, 0xeb7cb7681cd537c5),
    (137, -136, 0xad5b019d4bd10385),
    (209, -54, 0x956cb07872f948a5),
    (-169, -139, 0xf12fc6c76d9df285),
    (180, -52, 0x51e98f3469ef9725),
];

#[test]
fn vertical_biomes_sin_rios_no_cambio_byte_a_byte() {
    for (sx, sz, expected) in PLAIN {
        let h = hash_column(&gen::generate_column_with(KIND, sx, sz, SEED, None));
        assert_eq!(
            h, expected,
            "columna ({sx}, {sz}) sin ríos cambió: {h:#018x}"
        );
    }
}

#[test]
fn vertical_biomes_con_rios_no_cambio_byte_a_byte() {
    let net = network();
    for (sx, sz, expected) in RIVER {
        let h = hash_column(&gen::generate_column_with(KIND, sx, sz, SEED, Some(&net)));
        assert_eq!(
            h, expected,
            "columna ({sx}, {sz}) con ríos cambió: {h:#018x}"
        );
    }
}
