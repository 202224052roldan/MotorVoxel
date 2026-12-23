//! CONTRATO DEL MUNDO VERTICAL (F13-P2) — **archivo nuevo**.
//!
//! Congela el rango, el fondo, los materiales mínimos, la superficie en todo el rango y los
//! hashes de generación del mundo \`WorldKind::Vertical\` para semillas y alturas fijas
//! (incluidas \`sy\` negativas). **No edita ningún contrato existente** (AGENTS §4.1): los
//! mundos Plain/Caves/City/Paisaje siguen congelados por \`contrato_paleta\` y sus goldens no
//! se han tocado.
//!
//! Los hashes se generan con el ejemplo oficial y **no se editan a mano**:
//!
//! \`\`\`text
//! cargo run --release -p vx-core --example golden_mundo_vertical
//! \`\`\`
//!
//! Si la generación cambia (relieve, fondo, nivel del mar, cuevas o semillas de capa), este
//! archivo falla: es el aviso de que el mundo cambió y hay que subir \`gen_version\` y
//! regenerar los goldens con el ejemplo, no "arreglar" el test.

use vx_core::boxels::{BoxelEdits, Shape};
use vx_core::gen::vertical::{
    ColumnPlan, BEDROCK_LAYERS, MAX_TERRAIN, MAX_Y, MIN_Y, SEA_LEVEL, SECTIONS_HIGH, SY_MAX, SY_MIN,
};
use vx_core::gen::{generate_section, WorldKind};
use vx_core::world::{WorldKey, WorldSpec, GEN_VERSION_LEGACY, GEN_VERSION_VERTICAL};
use vx_core::{material_of, Section, AIR, ROCK, SEC, STONE};

fn hash_bloques(s: &Section) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for y in 0..SEC {
        for z in 0..SEC {
            for x in 0..SEC {
                h ^= s.get(x, y, z) as u64;
                h = h.wrapping_mul(0x0000_0100_0000_01b3);
            }
        }
    }
    h
}

/// (semilla, sx, sz, sy) -> hash del id. Regenerado con \`golden_mundo_vertical\`.
const GOLDEN: &[(u32, i32, i32, i32, u64)] = &[
    (20261027, 0, 0, -8, 0xe364_8072_2bac_2325),
    (20261027, 0, 0, -1, 0x34b5_a2f1_cc6c_2325),
    (20261027, 0, 0, 7, 0xaf88_e2fe_52ed_df45),
    (20261027, 0, 0, 10, 0xb7c1_b17e_4769_13c5),
    (20261027, 0, 0, 12, 0x48f2_0bb4_9158_2325),
    (20261027, 0, 0, 24, 0x8f69_55bf_94ec_2325),
    (20261027, -15, 14, -8, 0xe364_8072_2bac_2325),
    (20261027, -15, 14, 2, 0x72f3_ffb9_c76c_2325),
    (20261027, -15, 14, 3, 0x8dac_8432_b0ac_2325),
    (20261027, -15, 14, 24, 0x8f69_55bf_94ec_2325),
    (20261027, -4, 24, 23, 0x5f22_e624_c9de_1725),
    (20261027, -4, 24, 24, 0x34ec_3a86_9535_68e5),
    (7, 0, 0, -8, 0xe364_8072_2bac_2325),
    (7, 0, 0, -1, 0x34b5_a2f1_cc6c_2325),
    (7, 0, 0, 7, 0xbd1f_63b7_3e8c_2325),
    (7, 0, 0, 10, 0xc4df_c66e_ad28_6005),
    (7, 0, 0, 12, 0x8cde_62b1_df3b_f7e5),
    (7, 0, 0, 24, 0x8f69_55bf_94ec_2325),
    (7, -15, 14, -8, 0xe364_8072_2bac_2325),
    (7, -15, 14, 2, 0x712c_4c26_fc3c_2325),
    (7, -15, 14, 3, 0x7a2a_18bd_3508_2325),
    (7, -15, 14, 24, 0x8f69_55bf_94ec_2325),
    (7, -4, 24, 23, 0x8f69_55bf_94ec_2325),
    (7, -4, 24, 24, 0x8f69_55bf_94ec_2325),
];

#[test]
fn el_rango_del_mundo_vertical_es_el_que_fija_la_spec() {
    assert_eq!(WorldKind::Vertical.sections_high(), 33);
    assert_eq!((SY_MIN, SY_MAX), (-8, 24));
    assert_eq!((MIN_Y, MAX_Y), (-256, 799));
    assert_eq!(SECTIONS_HIGH, 33);
    assert_eq!(SEA_LEVEL, 384);
    assert_eq!(BEDROCK_LAYERS, 2);
    assert_eq!(MAX_TERRAIN, 780);
    assert_eq!(WorldKind::Vertical.sy_min(), SY_MIN);
    assert_eq!(WorldKind::Vertical.sy_max(), SY_MAX);
    assert_eq!(WorldKind::Vertical.min_y(), MIN_Y);
    assert_eq!(WorldKind::Vertical.max_y(), MAX_Y);
    assert_eq!(WorldKind::Vertical.unbreakable_floor(), Some(MIN_Y + 1));

    // Los mundos existentes conservan su rango: el modo vertical es opt-in.
    assert_eq!(WorldKind::Plain.sections_high(), 3);
    assert_eq!(WorldKind::Scenic.sections_high(), 8);
    assert_eq!(WorldKind::Plain.min_y(), 0);
    assert_eq!(WorldKind::Scenic.max_y(), 255);
    assert_eq!(WorldKind::Plain.unbreakable_floor(), None);
}

#[test]
fn la_clave_de_mundo_lleva_rango_y_version_de_generacion() {
    let spec = WorldSpec::vertical(20261027);
    assert_eq!(spec.kind(), WorldKind::Vertical);
    assert_eq!(spec.gen_version(), GEN_VERSION_VERTICAL);
    assert_ne!(GEN_VERSION_VERTICAL, GEN_VERSION_LEGACY);
    assert_eq!(spec.sections_high(), 33);
    assert_eq!((spec.min_y(), spec.max_y()), (MIN_Y, MAX_Y));
    let key = spec.key();
    assert_eq!(key, WorldKey::of(&spec));
    assert_eq!(key.seed(), 20261027);
    assert_eq!(key.gen_version(), GEN_VERSION_VERTICAL);
    assert_eq!(key.sections_high(), 33);
    assert_eq!((key.vertical_min(), key.vertical_max()), (MIN_Y, MAX_Y));
    // Otra semilla o el mundo legacy son otra identidad: nada de discos mezclados.
    assert!(!WorldSpec::vertical(7).key().same_world(&key));
    assert!(!WorldSpec::new(WorldKind::Scenic, 20261027)
        .key()
        .same_world(&key));
}

#[test]
fn el_fondo_es_solido_y_no_minable_en_las_dos_ultimas_capas() {
    // Generación: las dos primeras capas de la sección más baja son roca continua.
    let bottom = generate_section(WorldKind::Vertical, 0, SY_MIN, 0, 20261027);
    for z in 0..SEC {
        for x in 0..SEC {
            assert_eq!(bottom.get(x, 0, z), ROCK, "y = {MIN_Y} debe ser fondo");
            assert_eq!(
                bottom.get(x, 1, z),
                ROCK,
                "y = {} debe ser fondo",
                MIN_Y + 1
            );
        }
    }

    // Edición F6: el fondo no se mina ni se reemplaza, la capa siguiente sí.
    let full = Shape::rectangular([16; 3]).expect("forma válida");
    let floor = WorldKind::Vertical.unbreakable_floor();
    let mut edits = BoxelEdits::with_floor(floor);
    assert_eq!(edits.floor(), floor);
    assert!(edits.is_bedrock(MIN_Y) && edits.is_bedrock(MIN_Y + 1));
    assert!(!edits.is_bedrock(MIN_Y + 2));
    let erased = edits
        .erase([0, i64::from(MIN_Y) * 16, 0], &full, |_| Some(ROCK))
        .expect("borrado válido");
    assert!(erased.is_empty(), "el fondo no debe poder minarse");
    assert!(edits.is_empty());
    let placed = edits
        .place([0, i64::from(MIN_Y + 1) * 16, 0], &full, STONE, |_| {
            Some(ROCK)
        })
        .expect("colocación válida");
    assert!(placed.is_empty(), "el fondo no debe poder cambiarse");
    // Una capa por encima del fondo sí es editable.
    // `edit` devuelve las **secciones** tocadas: -254 está en la sección -8.
    let erased = edits
        .erase([0, i64::from(MIN_Y + 2) * 16, 0], &full, |_| Some(ROCK))
        .expect("borrado válido");
    assert_eq!(erased, vec![[0, -8, 0]]);
    // Sin fondo (mundos existentes) la misma operación sí borra.
    let mut libre = BoxelEdits::default();
    let erased = libre
        .erase([0, i64::from(MIN_Y) * 16, 0], &full, |_| Some(ROCK))
        .expect("borrado válido");
    assert_eq!(erased, vec![[0, -8, 0]]);
}

#[test]
fn el_mundo_vertical_usa_al_menos_ocho_materiales() {
    let mut materials: Vec<u8> = Vec::new();
    for &(sx, sz) in &[
        (0i32, 0i32),
        (3, -5),
        (-9, 14),
        (17, 2),
        (-21, -13),
        (-15, 14),
        (-4, 24),
    ] {
        for i in 0..SECTIONS_HIGH {
            let sy = SY_MIN + i;
            let s = generate_section(WorldKind::Vertical, sx, sy, sz, 20261027);
            for &id in s.palette() {
                let m = material_of(id);
                if !materials.contains(&m) {
                    materials.push(m);
                }
            }
        }
    }
    assert!(
        materials.len() >= 8,
        "el mundo vertical solo usa {} materiales: {materials:?}",
        materials.len()
    );
    // Los ingredientes del relieve no pueden desaparecer sin que el contrato lo diga.
    for m in [0u8, 1, 2, 3, 4, 5, 9, 10, 15] {
        assert!(materials.contains(&m), "falta el material {m}");
    }
}

#[test]
fn los_hashes_del_mundo_vertical_son_estables() {
    for &(seed, sx, sz, sy, esperado) in GOLDEN {
        let s = generate_section(WorldKind::Vertical, sx, sy, sz, seed);
        assert_eq!(
            hash_bloques(&s),
            esperado,
            "Vertical seed={seed} sección=({sx},{sy},{sz}): el mundo cambió"
        );
        // El mundo generado no lleva estado en el id: el modo vertical no adelanta F9.
        for &id in s.palette() {
            assert_eq!(id & vx_core::STATE_MASK, 0);
        }
    }
}

#[test]
fn hay_superficie_en_todo_el_rango_y_aire_por_encima_de_799() {
    // Columnas elegidas por el relieve: la más baja (~106) y la más alta (~777) del muestreo
    // del ejemplo oficial, más un par de control.
    let columns = [
        (0i32, 0i32),
        (3, -5),
        (-9, 14),
        (17, 2),
        (-21, -13),
        (-15, 14),
        (-4, 24),
    ];
    let mut min_ground = i32::MAX;
    let mut max_ground = i32::MIN;
    for &(sx, sz) in &columns {
        let plan = ColumnPlan::build(sx, sz, 20261027);
        for &(lx, lz) in &[(0i32, 0i32), (8, 8), (16, 16), (24, 24), (31, 31)] {
            let g = plan.ground_at(lx, lz);
            assert!(
                (MIN_Y..=MAX_TERRAIN).contains(&g),
                "suelo fuera de rango: {g}"
            );
            min_ground = min_ground.min(g);
            max_ground = max_ground.max(g);
        }
    }
    assert!(min_ground < 128, "no hay superficie baja: {min_ground}");
    assert!(max_ground > 700, "no hay superficie alta: {max_ground}");
    assert!(max_ground <= MAX_TERRAIN);

    // Aire por encima del relieve hasta +799: la sección 24 (768..799) solo tiene terreno
    // en las columnas que llegan al techo del relieve.
    for &(sx, sz) in &columns {
        let plan = ColumnPlan::build(sx, sz, 20261027);
        let top = plan.section(SY_MAX);
        let first_air = (MAX_TERRAIN + 1 - SY_MAX * SEC as i32) as usize;
        for z in (0..SEC).step_by(7) {
            for x in (0..SEC).step_by(7) {
                for ly in first_air..SEC {
                    assert_eq!(top.get(x, ly, z), AIR, "no hay aire sobre {MAX_TERRAIN}");
                }
            }
        }
    }
}

#[test]
fn la_seccion_de_aire_por_encima_del_relieve_es_uniforme() {
    // Propiedad de coste: por encima del contenido no se recorre la sección.
    let plan = ColumnPlan::build(0, 0, 20261027);
    let top = plan.section(SY_MAX);
    assert_eq!(top.palette(), &[AIR]);
    assert_eq!(plan.section(SY_MAX + 1).palette(), &[AIR]);
    assert_eq!(plan.section(SY_MIN - 1).palette(), &[AIR]);
}
