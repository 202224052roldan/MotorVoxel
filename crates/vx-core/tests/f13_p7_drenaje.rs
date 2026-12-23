//! F13-P7 — gancho de drenaje (D8 de ADR-001): capa de hidrografía opcional.
//!
//! Fichero NUEVO: no toca ningún contrato (AGENTS §4.1). Comprueba las propiedades que la
//! spec §9 y §11 exigen para P7:
//!
//! 1. **Sin capa** la generación es byte a byte la de P6, por la ruta de columna y por la de
//!    sección suelta.
//! 2. **Con la capa stub** el mundo es determinista: dos corridas y varios hilos en órdenes
//!    distintos dan los mismos hashes.
//! 3. El tallado **se ve**: a lo largo del canal hay agua, el terreno baja hasta el fondo de
//!    la capa, el fondo es sólido y no queda agua colgando sobre aire. Fuera de la huella
//!    del canal (y de lo que puede arrastrar la pendiente y las copas) la columna no cambia.
//! 4. `surface_height` cumple la precisión documentada por mundo.
//! 5. `gen_version`: sin capa `VerticalBiomes` sigue en 3; con capa, cambia y la clave de
//!    mundo deja de coincidir.
//! 6. La capa se **ignora** (documentado) en los mundos que no son `VerticalBiomes`.
//!
//! Todos los órdenes son estables (BTree, rebanadas) y no hay RNG: si algo dependiera de un
//! `HashMap`, del orden de los hilos o de la hora, estas pruebas fallarían.

use std::collections::BTreeSet;

use vx_core::gen::biomes::ColumnPlan;
use vx_core::gen::hydro::{axis_x, ChannelStub, HydroId, HydroLayer, HALF_WIDTH, STUB_ID};
use vx_core::gen::{self, WorldKind};
use vx_core::world::{
    gen_version_of, gen_version_with_hydro, WorldSpec, GEN_VERSION_BIOMES, GEN_VERSION_HYDRO_BASE,
};
use vx_core::{material_id, BlockId, Section, AIR, ICE, SEC, WATER};

const SEED: u32 = 20261027;
/// Todos los mundos del catálogo (el orden es el de `WorldKind`).
const KINDS: [WorldKind; 6] = [
    WorldKind::Plain,
    WorldKind::Caves,
    WorldKind::City,
    WorldKind::Scenic,
    WorldKind::Vertical,
    WorldKind::VerticalBiomes,
];
/// Columnas de muestreo, con coordenadas negativas incluidas.
const COLUMNS: [(i32, i32); 3] = [(0, 0), (3, -5), (-7, 2)];

fn hash_section(section: &Section) -> u64 {
    let mut h: u64 = 0xCBF2_9CE4_8422_2325;
    for y in 0..SEC {
        for z in 0..SEC {
            for x in 0..SEC {
                h ^= u64::from(section.get(x, y, z));
                h = h.wrapping_mul(0x0000_0100_0000_01b3);
            }
        }
    }
    h
}

fn hash_column(column: &[Section]) -> u64 {
    let mut h: u64 = 0xCBF2_9CE4_8422_2325;
    for section in column {
        h ^= hash_section(section);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

fn hash_column_with(kind: WorldKind, sx: i32, sz: i32, hydro: Option<&dyn HydroLayer>) -> u64 {
    hash_column(&gen::generate_column_with(kind, sx, sz, SEED, hydro))
}

/// Bloque en coordenadas globales dentro de una columna ya generada.
fn block_at(column: &[Section], kind: WorldKind, lx: i32, y: i32, lz: i32) -> BlockId {
    let index = y.div_euclid(SEC as i32) - kind.sy_min();
    match usize::try_from(index) {
        Ok(index) if index < column.len() => {
            column[index].get(lx as usize, y.rem_euclid(SEC as i32) as usize, lz as usize)
        }
        _ => AIR,
    }
}

/// Último bloque sólido de la columna (agua y aire no son sólidos).
fn top_solid(column: &[Section], kind: WorldKind, lx: i32, lz: i32) -> i32 {
    for y in (kind.min_y()..=kind.max_y()).rev() {
        let material = material_id(block_at(column, kind, lx, y, lz));
        if material != AIR && material != WATER {
            return y;
        }
    }
    i32::MIN
}

fn assert_same_column(left: &[Section], right: &[Section], context: &str) {
    assert_eq!(left.len(), right.len(), "{context}: secciones distintas");
    for (index, (a, b)) in left.iter().zip(right.iter()).enumerate() {
        assert_eq!(a.palette(), b.palette(), "{context}: paleta sy#{index}");
        assert_eq!(
            hash_section(a),
            hash_section(b),
            "{context}: bloques sy#{index}"
        );
    }
}

#[test]
fn sin_capa_la_generacion_es_byte_a_byte_la_misma() {
    for kind in KINDS {
        for &(sx, sz) in &COLUMNS {
            let base = gen::generate_column(kind, sx, sz, SEED);
            let explicit = gen::generate_column_with(kind, sx, sz, SEED, None);
            assert_same_column(&base, &explicit, &format!("{kind:?} ({sx},{sz})"));
            // La ruta de sección suelta llama a las mismas funciones.
            for sy in [kind.sy_min(), kind.sy_max()] {
                let sola = gen::generate_section(kind, sx, sy, sz, SEED);
                let sola_con = gen::generate_section_with(kind, sx, sy, sz, SEED, None);
                assert_eq!(sola.palette(), sola_con.palette());
                assert_eq!(hash_section(&sola), hash_section(&sola_con), "sy={sy}");
            }
        }
    }
}

#[test]
fn con_capa_dos_corridas_dan_el_mismo_mundo() {
    let stub = ChannelStub::new(SEED);
    // Una columna dentro del cauce, una en su orilla y una lejos.
    let columns = [(0i32, 0i32), (1, 0), (4, 0)];
    let first: Vec<u64> = columns
        .iter()
        .map(|&(sx, sz)| hash_column_with(WorldKind::VerticalBiomes, sx, sz, Some(&stub)))
        .collect();
    let second: Vec<u64> = columns
        .iter()
        .map(|&(sx, sz)| hash_column_with(WorldKind::VerticalBiomes, sx, sz, Some(&stub)))
        .collect();
    assert_eq!(first, second, "la capa no es determinista");
    // El cauce cambia el mundo: si no, la prueba no estaría mirando el tallado.
    let sin_capa: Vec<u64> = columns
        .iter()
        .map(|&(sx, sz)| hash_column_with(WorldKind::VerticalBiomes, sx, sz, None))
        .collect();
    assert_ne!(first, sin_capa, "la capa no talló nada");
    // Y la semilla de la capa también interviene (el DEM del canal la usa).
    let otra = ChannelStub::new(SEED ^ 1);
    let otro: Vec<u64> = columns
        .iter()
        .map(|&(sx, sz)| hash_column_with(WorldKind::VerticalBiomes, sx, sz, Some(&otra)))
        .collect();
    assert_ne!(first, otro, "dos capas distintas dieron el mismo mundo");
}

#[test]
fn con_capa_varios_hilos_y_ordenes_dan_el_mismo_mundo() {
    fn assert_send_sync<T: ?Sized + Send + Sync>() {}
    assert_send_sync::<dyn HydroLayer>();

    let stub = ChannelStub::new(SEED);
    let columns = [(0i32, 0i32), (1, 0), (-2, -4), (4, 0), (0, 3), (-7, 2)];
    let sequential: Vec<u64> = columns
        .iter()
        .map(|&(sx, sz)| hash_column_with(WorldKind::VerticalBiomes, sx, sz, Some(&stub)))
        .collect();
    // Seis hilos con el orden invertido y cada uno con su propia referencia a la capa: el
    // resultado tiene que ser el mismo que en serie (la capa es pura y Send + Sync).
    let parallel: Vec<u64> = std::thread::scope(|scope| {
        let handles: Vec<_> = columns
            .iter()
            .rev()
            .map(|&(sx, sz)| {
                let layer: &dyn HydroLayer = &stub;
                scope.spawn(move || {
                    hash_column(&gen::generate_column_with(
                        WorldKind::VerticalBiomes,
                        sx,
                        sz,
                        SEED,
                        Some(layer),
                    ))
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|handle| handle.join().expect("hilo sin pánico"))
            .collect()
    });
    assert_eq!(
        sequential,
        parallel.into_iter().rev().collect::<Vec<_>>(),
        "el orden de carga o el número de hilos cambió el mundo con capa"
    );
}

#[test]
fn el_cauce_baja_el_terreno_y_el_agua_se_apoya_en_fondo_solido() {
    let stub = ChannelStub::new(SEED);
    let (mut rebajadas, mut con_agua) = (0usize, 0usize);
    for &(sx, sz) in &[(0i32, 0i32), (-2, -4)] {
        let con = ColumnPlan::build_with(sx, sz, SEED, Some(&stub));
        let sin = ColumnPlan::build(sx, sz, SEED);
        let column =
            gen::generate_column_with(WorldKind::VerticalBiomes, sx, sz, SEED, Some(&stub));
        for lz in 0..SEC as i32 {
            for lx in 0..SEC as i32 {
                let (x, z) = (sx * SEC as i32 + lx, sz * SEC as i32 + lz);
                let Some(sample) = stub.river_at(x, z) else {
                    continue;
                };
                let natural = sin.ground_at(lx, lz);
                let ground = con.ground_at(lx, lz);
                // El cauce nunca sube el terreno: como mucho lo baja hasta el fondo pedido.
                assert!(ground <= natural, "el cauce subió el terreno en ({x},{z})");
                assert_eq!(
                    ground,
                    natural.min(sample.bed),
                    "fondo distinto del pedido en ({x},{z})"
                );
                if ground < natural {
                    rebajadas += 1;
                }
                // El fondo es sólido (nunca aire ni agua)...
                let bed_material =
                    material_id(block_at(&column, WorldKind::VerticalBiomes, lx, ground, lz));
                assert!(
                    bed_material != AIR && bed_material != WATER,
                    "fondo no sólido en ({x},{z},{ground})"
                );
                // ...y encima hay agua **contigua** hasta al menos la cota de la capa.
                let mut y = ground + 1;
                let mut celdas = 0i32;
                while y <= WorldKind::VerticalBiomes.max_y() {
                    let material =
                        material_id(block_at(&column, WorldKind::VerticalBiomes, lx, y, lz));
                    if material != WATER && material != ICE {
                        break;
                    }
                    celdas += 1;
                    y += 1;
                }
                assert!(
                    celdas >= sample.water - ground,
                    "el agua no llega a la cota de la capa en ({x},{z}): {celdas} celdas"
                );
                if celdas > 0 {
                    con_agua += 1;
                }
                // Y no hay agua colgando por encima del cauce declarado.
                let above = material_id(block_at(&column, WorldKind::VerticalBiomes, lx, y, lz));
                assert!(
                    above != WATER,
                    "agua suelta sobre el cauce en ({x},{z},y={y})"
                );
            }
        }
    }
    assert!(
        rebajadas > 64,
        "el canal apenas talló: {rebajadas} columnas rebajadas"
    );
    assert!(
        con_agua > 64,
        "el canal apenas tiene agua: {con_agua} columnas"
    );
}

#[test]
fn fuera_de_la_huella_del_canal_la_columna_no_cambia() {
    let stub = ChannelStub::new(SEED);
    // Sección atravesada por el meandro: el cauce entra por z=8 y x≈4..=15.
    let (sx, sz) = (0i32, 0i32);
    let con = ColumnPlan::build_with(sx, sz, SEED, Some(&stub));
    let sin = ColumnPlan::build(sx, sz, SEED);
    let mut distintas: BTreeSet<(i32, i32)> = BTreeSet::new();
    for sy in WorldKind::VerticalBiomes.sy_min()..=WorldKind::VerticalBiomes.sy_max() {
        let a = con.section(sy);
        let b = sin.section(sy);
        if a.palette() == b.palette() && hash_section(&a) == hash_section(&b) {
            continue;
        }
        for lz in 0..SEC as i32 {
            for lx in 0..SEC as i32 {
                let mut differs = false;
                for ly in 0..SEC {
                    if a.get(lx as usize, ly, lz as usize) != b.get(lx as usize, ly, lz as usize) {
                        differs = true;
                        break;
                    }
                }
                if differs {
                    distintas.insert((lx, lz));
                }
            }
        }
    }
    assert!(
        !distintas.is_empty(),
        "el tallado no cambió nada en la sección"
    );
    // La influencia del cauce llega a la columna del cauce, a la pendiente de su banco
    // (1 columna) y a las copas de los árboles anclados junto a él (hasta 6): 8 de margen.
    let mut radio = 0i32;
    for &(lx, lz) in &distintas {
        let (x, z) = (sx * SEC as i32 + lx, sz * SEC as i32 + lz);
        let mut cerca = false;
        let mut d = 1i32;
        while d <= 8 && !cerca {
            for dz in -d..=d {
                for dx in -d..=d {
                    if dx.abs().max(dz.abs()) != d {
                        continue;
                    }
                    if stub.river_at(x + dx, z + dz).is_some() {
                        cerca = true;
                    }
                }
            }
            radio = radio.max(d);
            d += 1;
        }
        assert!(
            cerca,
            "la columna ({x},{z}) cambió a más de 8 bloques del cauce"
        );
    }
    assert!(distintas.len() < (SEC * SEC) / 2, "cambió media sección");
    // Y una sección que el meandro no alcanza queda **idéntica**, byte a byte.
    for &(far_x, far_z) in &[(4i32, 0i32), (-6, 0), (0, 6)] {
        let con = ColumnPlan::build_with(far_x, far_z, SEED, Some(&stub));
        let sin = ColumnPlan::build(far_x, far_z, SEED);
        for sy in WorldKind::VerticalBiomes.sy_min()..=WorldKind::VerticalBiomes.sy_max() {
            let a = con.section(sy);
            let b = sin.section(sy);
            assert_eq!(a.palette(), b.palette(), "({far_x},{far_z}) sy={sy}");
            assert_eq!(
                hash_section(&a),
                hash_section(&b),
                "({far_x},{far_z}) sy={sy}"
            );
        }
    }
}

#[test]
fn surface_height_es_el_dem_con_la_precision_documentada() {
    // 1) Es la función de altura que ya usaba la generación, con nombre propio.
    for kind in KINDS {
        for &(x, z) in &[(0i32, 0i32), (37, -91), (-512, 128)] {
            assert_eq!(
                gen::surface_height(kind, x, z, SEED),
                gen::height_at(kind, x, z, SEED),
                "{kind:?} ({x},{z})"
            );
        }
    }
    // 2) Donde es **exacta** (Plain, Caves): coincide con el último bloque sólido.
    for kind in [WorldKind::Plain, WorldKind::Caves] {
        for &(x, z) in &[(0i32, 0i32), (37, -91), (-100, 250), (511, 511)] {
            let (sx, sz) = (x.div_euclid(SEC as i32), z.div_euclid(SEC as i32));
            let (lx, lz) = (x.rem_euclid(SEC as i32), z.rem_euclid(SEC as i32));
            let column = gen::generate_column(kind, sx, sz, SEED);
            assert_eq!(
                top_solid(&column, kind, lx, lz),
                gen::surface_height(kind, x, z, SEED),
                "{kind:?} ({x},{z}): el DEM no es la superficie"
            );
        }
    }
    // 3) City: aproximada, cota de calle (44). Los edificios no entran en el DEM.
    for &(x, z) in &[(0i32, 0i32), (37, -91)] {
        assert_eq!(gen::surface_height(WorldKind::City, x, z, SEED), 44);
    }
    // 4) Los demás son aproximados, pero acotados por el rango documentado.
    for &(x, z) in &[(0i32, 0i32), (37, -91), (-512, 128), (2048, -2048)] {
        let scenic = gen::surface_height(WorldKind::Scenic, x, z, SEED);
        assert!(
            (32..=255).contains(&scenic),
            "Paisaje fuera de cota: {scenic}"
        );
        for kind in [WorldKind::Vertical, WorldKind::VerticalBiomes] {
            let h = gen::surface_height(kind, x, z, SEED);
            assert!((32..=780).contains(&h), "{kind:?} fuera de cota: {h}");
        }
    }
    // 5) VerticalBiomes: el DEM se separa del suelo generado como mucho 32 bloques (lagos,
    //    relajación de pendiente y cuevas no están en la función de altura).
    for &(sx, sz) in &[(0i32, 0i32), (1, 0), (-2, -4), (5, 3)] {
        let plan = ColumnPlan::build(sx, sz, SEED);
        for lz in (0..SEC as i32).step_by(7) {
            for lx in (0..SEC as i32).step_by(7) {
                let (x, z) = (sx * SEC as i32 + lx, sz * SEC as i32 + lz);
                let delta = (plan.ground_at(lx, lz)
                    - gen::surface_height(WorldKind::VerticalBiomes, x, z, SEED))
                .abs();
                assert!(delta <= 32, "DEM a {delta} bloques del suelo en ({x},{z})");
            }
        }
    }
}

#[test]
fn gen_version_sube_solo_cuando_hay_capa() {
    let stub = ChannelStub::new(SEED);
    assert_eq!(GEN_VERSION_BIOMES, 9);
    assert_eq!(gen_version_of(WorldKind::VerticalBiomes), 9);

    let sin = WorldSpec::new(WorldKind::VerticalBiomes, SEED);
    assert_eq!(sin.gen_version(), 9);
    assert_eq!(sin.hydro(), None);

    let con = WorldSpec::with_hydro(WorldKind::VerticalBiomes, SEED, Some(&stub));
    assert_eq!(
        con.gen_version(),
        GEN_VERSION_HYDRO_BASE + u16::from(STUB_ID.value())
    );
    assert_ne!(con.gen_version(), 9, "la capa no subió gen_version");
    assert_eq!(con.hydro(), Some(STUB_ID));
    // La clave de mundo deja de coincidir: un guardado no puede abrir otro mundo en silencio.
    assert!(!con.key().same_world(&sin.key()));
    // Sin capa la clave es **exactamente** la de siempre (no se rompe ninguna existente).
    let explicito = WorldSpec::with_hydro(WorldKind::VerticalBiomes, SEED, None);
    assert!(explicito.key().same_world(&sin.key()));
    assert_eq!(explicito.gen_version(), GEN_VERSION_BIOMES);

    // Dos capas distintas no comparten versión, y los mundos que ignoran la capa no cambian.
    assert_ne!(
        gen_version_with_hydro(WorldKind::VerticalBiomes, Some(HydroId::new(1))),
        gen_version_with_hydro(WorldKind::VerticalBiomes, Some(HydroId::new(2)))
    );
    for kind in [
        WorldKind::Plain,
        WorldKind::Caves,
        WorldKind::City,
        WorldKind::Scenic,
        WorldKind::Vertical,
    ] {
        assert_eq!(
            gen_version_with_hydro(kind, Some(STUB_ID)),
            gen_version_of(kind),
            "{kind:?} no acepta capa y no debe subir de versión"
        );
        assert_eq!(WorldSpec::with_hydro(kind, SEED, Some(&stub)).hydro(), None);
    }
}

#[test]
fn los_demas_mundos_ignoran_la_capa() {
    let stub = ChannelStub::new(SEED);
    for kind in [
        WorldKind::Plain,
        WorldKind::Caves,
        WorldKind::City,
        WorldKind::Scenic,
        WorldKind::Vertical,
    ] {
        for &(sx, sz) in &COLUMNS {
            assert_eq!(
                hash_column_with(kind, sx, sz, Some(&stub)),
                hash_column_with(kind, sx, sz, None),
                "{kind:?} ({sx},{sz}): la capa no debe aplicarse"
            );
        }
    }
}

#[test]
fn el_canal_de_prueba_es_continuo_entre_secciones() {
    // La curva del eje es la misma para el vector que para la sección: dos planes vecinos
    // tallan el mismo cauce en su borde (si no, habría costura).
    let stub = ChannelStub::new(SEED);
    for &(sx, sz) in &[(0i32, 0i32), (-2, -4), (3, 5)] {
        let con = ColumnPlan::build_with(sx + 1, sz, SEED, Some(&stub));
        let sin = ColumnPlan::build(sx + 1, sz, SEED);
        for lz in 0..SEC as i32 {
            // Borde compartido: última columna de A = primera de B.
            let xb = (sx + 1) * SEC as i32;
            let z = sz * SEC as i32 + lz;
            let Some(sample) = stub.river_at(xb, z) else {
                continue;
            };
            assert_eq!(
                con.ground_at(0, lz),
                sin.ground_at(0, lz).min(sample.bed),
                "costura en x={xb} z={z}"
            );
        }
    }
    // El canal es simétrico respecto a su eje: mismo fondo a la misma distancia.
    let stub = ChannelStub::new(SEED);
    for z in [-100i32, -7, 0, 41, 300] {
        let axis = axis_x(z);
        for d in 0..=HALF_WIDTH {
            let left = stub.river_at(axis - d, z).map(|s| (s.bed, s.water));
            let right = stub.river_at(axis + d, z).map(|s| (s.bed, s.water));
            assert_eq!(left, right, "canal asimétrico en z={z} d={d}");
        }
    }
}
