//! Pruebas de PULIDO VISUAL del mundo de biomas (F13-P6a, rama feat/f13-p6a-pulido).
//!
//! Fichero NUEVO: no sustituye ni debilita ningun contrato. Los contratos existentes
//! (contrato_biomas, contrato_mundo_vertical, contrato_paleta, mesher y vertices) siguen
//! congelando lo suyo; esto fija las PROPIEDADES OBSERVABLES que el dueno pidio al rechazar
//! la evidencia anterior:
//!
//! 1. Las calvas de suelo desnudo son pequenas y coherentes (no mesetas de cientos de columnas).
//! 2. La nieve de la alta montana tiene borde irregular por altitud (lenguas por encima y por
//!    debajo de la linea de nieve), no una cota recta.
//! 3. Las laderas suaves no dibujan lineas de nivel continuas: junto a los escalones de un
//!    bloque el material de superficie varia (dithering determinista).
//! 4. La montana muestra roca variada (estratos y canchales), no un monolito de un material.
//! 5. Las transiciones de bioma mezclan materiales en una franja de columnas.
//! 6. Las cuevas calizas tienen estalactitas colgando (y huecos altos), no techos planos.
//! 7. Los arboles varian (altura y silueta) y no se salen del margen del plan.
//!
//! Son funciones puras del mundo (misma semilla -> mismo resultado): no hay reloj, ni hilos,
//! ni orden de iteracion inestable.
//!
//!     cargo test -p vx-core --test pulido_biomas -- --nocapture

use std::collections::{BTreeMap, BTreeSet};

use vx_core::gen::biome::{self, BiomeId, WorldBiome};
use vx_core::gen::biomes::trees::PartKind;
use vx_core::gen::biomes::ColumnPlan;
use vx_core::gen::WorldKind;
use vx_core::{
    material_id, AIR, CRYSTAL, DIRT, DIRT_RED, GRASS, GRASS_COLD, GRASS_DRY, GRASS_JUNGLE,
    GRASS_MEADOW, LIMESTONE, ROCK_RED, SAND, SANDSTONE, SAND_RED, SEC, SNOW, STONE,
};

const SEED: u32 = 20261027;

/// Mundo de prueba: planes 2D bajo demanda y lectura del bloque superior de una columna.
struct Plane {
    plans: BTreeMap<[i32; 2], ColumnPlan>,
}

impl Plane {
    fn new() -> Self {
        Self {
            plans: BTreeMap::new(),
        }
    }

    fn plan(&mut self, sx: i32, sz: i32) -> &ColumnPlan {
        self.plans
            .entry([sx, sz])
            .or_insert_with(|| ColumnPlan::build(sx, sz, SEED))
    }

    /// Altura del ultimo bloque solido de la columna global (x, z).
    fn ground(&mut self, x: i32, z: i32) -> i32 {
        let (sx, sz) = (x.div_euclid(SEC as i32), z.div_euclid(SEC as i32));
        let (lx, lz) = (x.rem_euclid(SEC as i32), z.rem_euclid(SEC as i32));
        self.plan(sx, sz).ground_at(lx, lz)
    }

    /// Bioma de superficie de la columna global (x, z).
    fn biome(&mut self, x: i32, z: i32) -> BiomeId {
        let (sx, sz) = (x.div_euclid(SEC as i32), z.div_euclid(SEC as i32));
        let (lx, lz) = (x.rem_euclid(SEC as i32), z.rem_euclid(SEC as i32));
        self.plan(sx, sz).biome_at(lx, lz)
    }

    /// Material del bloque superior de la columna global (x, z), en estado 0.
    fn top(&mut self, x: i32, z: i32) -> vx_core::BlockId {
        let (sx, sz) = (x.div_euclid(SEC as i32), z.div_euclid(SEC as i32));
        let (lx, lz) = (x.rem_euclid(SEC as i32), z.rem_euclid(SEC as i32));
        let (ground, sy) = {
            let plan = self.plan(sx, sz);
            let ground = plan.ground_at(lx, lz);
            (ground, ground.div_euclid(SEC as i32))
        };
        let section = self.plan(sx, sz).section(sy);
        material_id(section.get(
            lx as usize,
            ground.rem_euclid(SEC as i32) as usize,
            lz as usize,
        ))
    }
}

/// Es material de SUELO desnudo (calva) en un bioma herbaceo?
///
/// Solo tierra y arena: la roca y la grava de una ladera pronunciada son el material correcto
/// de una cara expuesta, no una calva (eso lo mide la prueba de la montana).
fn is_bare(material: vx_core::BlockId) -> bool {
    material == DIRT || material == DIRT_RED || material == SAND || material == SAND_RED
}

fn is_grass(material: vx_core::BlockId) -> bool {
    material == GRASS
        || material == GRASS_MEADOW
        || material == GRASS_COLD
        || material == GRASS_JUNGLE
        || material == GRASS_DRY
}

/// Busca una seccion cuyo centro sea del bioma pedido, con un barrido determinista.
fn find_plan(plane: &mut Plane, target: BiomeId, radius: i32) -> Option<[i32; 2]> {
    for sz in -radius..=radius {
        for sx in -radius..=radius {
            let (cx, cz) = (sx * SEC as i32 + 16, sz * SEC as i32 + 16);
            if biome::surface_biome_at(WorldKind::VerticalBiomes, SEED, [cx, cz])
                != Some(WorldBiome::Classic(target))
            {
                continue;
            }
            if plane.plan(sx, sz).biome_at(16, 16) == target {
                return Some([sx, sz]);
            }
        }
    }
    None
}

#[test]
fn las_calvas_son_pequenas_y_no_se_comen_el_bioma() {
    // En pradera, bosque y selva el suelo herbaceo debe dominar: las calvas de tierra tienen
    // que ser manchas de decenas de columnas, no mesetas de cientos (antes: 53 % del nucleo
    // de DIRT en pradera y 54 % en selva, con parcelas de 1522 columnas).
    let mut plane = Plane::new();
    for biome in [BiomeId::Meadow, BiomeId::DeciduousForest, BiomeId::Jungle] {
        let Some([sx, sz]) = find_plan(&mut plane, biome, 80) else {
            panic!("sin seccion de {biome} en el barrido de prueba");
        };
        let (x0, z0) = (sx * SEC as i32, sz * SEC as i32);
        // Solo columnas del bioma objetivo: el nucleo de 32x32 puede incluir otro bioma de la
        // frontera, y medir su suelo desnudo no dice nada de la calva de este.
        let mut bare = vec![false; SEC * SEC];
        let mut measured = 0usize;
        let mut counts: BTreeMap<vx_core::BlockId, usize> = BTreeMap::new();
        for lz in 0..SEC {
            for lx in 0..SEC {
                let (x, z) = (x0 + lx as i32, z0 + lz as i32);
                if plane.biome(x, z) != biome {
                    continue;
                }
                let top = plane.top(x, z);
                *counts.entry(top).or_default() += 1;
                bare[lz * SEC + lx] = is_bare(top);
                measured += 1;
            }
        }
        assert!(
            measured >= 300,
            "{biome}: solo {measured} columnas del bioma"
        );
        // Parcela mayor de suelo desnudo (inundacion 4-vecindad).
        let mut seen = vec![false; bare.len()];
        let mut largest = 0usize;
        for start in 0..bare.len() {
            if seen[start] || !bare[start] {
                continue;
            }
            let mut stack = vec![start];
            seen[start] = true;
            let mut size = 0usize;
            while let Some(at) = stack.pop() {
                size += 1;
                let (lx, lz) = (at % SEC, at / SEC);
                for (dx, dz) in [(1i32, 0i32), (-1, 0), (0, 1), (0, -1)] {
                    let (nx, nz) = (lx as i32 + dx, lz as i32 + dz);
                    if !(0..SEC as i32).contains(&nx) || !(0..SEC as i32).contains(&nz) {
                        continue;
                    }
                    let next = nz as usize * SEC + nx as usize;
                    if !seen[next] && bare[next] {
                        seen[next] = true;
                        stack.push(next);
                    }
                }
            }
            largest = largest.max(size);
        }
        let bare_count = bare.iter().filter(|v| **v).count();
        let bare_pct = 100.0 * bare_count as f64 / measured as f64;
        let grass_count: usize = counts
            .iter()
            .filter(|(m, _)| is_grass(**m))
            .map(|(_, n)| *n)
            .sum();
        println!(
            "[pulido] {biome}: calvas {bare_count}/{measured} ({bare_pct:.1} %) | mayor parcela {largest} columnas | hierba {grass_count} | materiales {counts:?}"
        );
        assert!(
            largest <= 300,
            "{biome}: la calva mayor mide {largest} columnas (meseta)"
        );
        assert!(
            bare_pct <= 30.0,
            "{biome}: el {bare_pct:.1} % del nucleo es suelo desnudo"
        );
        // La hierba del propio bioma tiene que estar presente y ser mayoritaria entre lo
        // "blando" (el resto puede ser roca de ladera y estratos de una cara expuesta).
        assert!(
            grass_count > bare_count,
            "{biome}: hay mas calva ({bare_count}) que hierba ({grass_count})"
        );
    }
}

#[test]
fn la_nieve_de_montana_tiene_borde_irregular() {
    // La nieve de la alta montana no puede ser una cota recta: tiene que haber lenguas de
    // nieve por debajo de SNOW_LINE y roca limpia por encima (borde con ruido).
    let mut plane = Plane::new();
    let mut samples: Vec<(i32, bool, vx_core::BlockId)> = Vec::new();
    let mut found = 0usize;
    'outer: for sz in -40..40 {
        for sx in -40..40 {
            if plane.plan(sx, sz).biome_at(16, 16) != BiomeId::Alpine {
                continue;
            }
            found += 1;
            for lz in (4..SEC).step_by(8) {
                for lx in (4..SEC).step_by(8) {
                    let (x, z) = (sx * SEC as i32 + lx as i32, sz * SEC as i32 + lz as i32);
                    let ground = plane.ground(x, z);
                    let top = plane.top(x, z);
                    if ground < biome::SNOW_LINE - 90 {
                        continue;
                    }
                    samples.push((ground, top == SNOW, top));
                }
            }
            if samples.len() >= 400 {
                break 'outer;
            }
        }
    }
    assert!(found > 0, "el barrido no encontro alta montana");
    let snow: Vec<i32> = samples
        .iter()
        .filter(|(_, snow, _)| *snow)
        .map(|(ground, _, _)| *ground)
        .collect();
    let bare: Vec<i32> = samples
        .iter()
        .filter(|(_, snow, _)| !*snow)
        .map(|(ground, _, _)| *ground)
        .collect();
    let snow_low = snow.iter().min().copied().unwrap_or(i32::MAX);
    let snow_high = snow.iter().max().copied().unwrap_or(0);
    let bare_low = bare.iter().min().copied().unwrap_or(0);
    let bare_high = bare.iter().max().copied().unwrap_or(i32::MIN);
    println!(
        "[pulido] montana: {} muestras ({} con nieve, {} sin nieve) | nieve y {snow_low}..{snow_high} | roca y {bare_low}..{bare_high}",
        samples.len(),
        snow.len(),
        bare.len()
    );
    assert!(
        !snow.is_empty() && !bare.is_empty(),
        "no hay borde de nieve"
    );
    // Lenguas: hay nieve claramente por debajo de la linea y roca claramente por encima.
    assert!(
        snow_low <= biome::SNOW_LINE - 12,
        "la nieve no baja de la cota ({snow_low} vs linea {})",
        biome::SNOW_LINE
    );
    assert!(
        bare_high >= biome::SNOW_LINE + 6,
        "la roca no sube por encima de la cota ({bare_high} vs linea {})",
        biome::SNOW_LINE
    );
    // Y no es un tablero de ajedrez por columna: los materiales dominan en sus altitudes.
    let materials: BTreeSet<_> = samples.iter().map(|(_, _, top)| *top).collect();
    println!("[pulido] montana: materiales de superficie {materials:?}");
    assert!(
        materials.len() >= 2,
        "la montana solo muestra un material de superficie: {materials:?}"
    );
}

#[test]
fn las_laderas_suaves_no_dibujan_lineas_de_nivel_continuas() {
    // En un bioma suave, junto a un escalon de 1 bloque el material cambia (dithering): si no,
    // la pendiente larga se lee como una linea de nivel continua.
    let mut plane = Plane::new();
    let Some([sx, sz]) = find_plan(&mut plane, BiomeId::Meadow, 80) else {
        panic!("sin pradera en el barrido");
    };
    let (x0, z0) = (sx * SEC as i32, sz * SEC as i32);
    let mut steps = 0usize;
    let mut different = 0usize;
    let mut step_materials: BTreeMap<vx_core::BlockId, usize> = BTreeMap::new();
    for lz in 0..SEC {
        for lx in 0..(SEC - 1) {
            let (x, z) = (x0 + lx as i32, z0 + lz as i32);
            let delta = (plane.ground(x, z) - plane.ground(x + 1, z)).abs();
            if delta != 1 {
                continue;
            }
            steps += 1;
            let a = plane.top(x, z);
            let b = plane.top(x + 1, z);
            *step_materials.entry(a).or_default() += 1;
            if a != b {
                different += 1;
            }
        }
    }
    println!(
        "[pulido] pradera: {steps} escalones de 1 bloque, {different} con material distinto | materiales en el borde {step_materials:?}"
    );
    assert!(steps >= 40, "muy pocos escalones para medir ({steps})");
    let pct = 100.0 * different as f64 / steps as f64;
    assert!(
        pct >= 15.0,
        "solo el {pct:.1} % de los bordes de escalon cambian de material: se ven lineas de nivel"
    );
}

#[test]
fn la_montana_muestra_estratos_y_roca_variada() {
    // Bajo la superficie de la alta montana hay varios materiales (bandas/estratos/canchales),
    // no un solo bloque repetido: es lo que hace que la pared se lea como geologia.
    let mut plane = Plane::new();
    let Some([sx, sz]) = find_plan(&mut plane, BiomeId::Alpine, 24) else {
        panic!("sin alta montana en el barrido");
    };
    let (x0, z0) = (sx * SEC as i32, sz * SEC as i32);
    let mut materials: BTreeSet<vx_core::BlockId> = BTreeSet::new();
    let mut columns = 0usize;
    for lz in (0..SEC).step_by(4) {
        for lx in (0..SEC).step_by(4) {
            let (x, z) = (x0 + lx as i32, z0 + lz as i32);
            let ground = plane.ground(x, z);
            let sy = (ground - 24).div_euclid(SEC as i32);
            let section = plane.plan(sx, sz).section(sy);
            columns += 1;
            for depth in 0..30 {
                let y = ground - depth;
                if y.div_euclid(SEC as i32) != sy {
                    continue;
                }
                let block = section.get(lx, y.rem_euclid(SEC as i32) as usize, lz);
                let material = material_id(block);
                if material != AIR {
                    materials.insert(material);
                }
            }
        }
    }
    println!("[pulido] montana: {columns} columnas, materiales bajo la superficie {materials:?}");
    assert!(
        materials.len() >= 3,
        "la roca de la montana es monotona ({} materiales)",
        materials.len()
    );
}

/// Materiales "blandos" que pueden viajar en una mezcla de transicion.
const SOFT_SET: [vx_core::BlockId; 8] = [
    GRASS,
    GRASS_MEADOW,
    GRASS_COLD,
    GRASS_DRY,
    GRASS_JUNGLE,
    SAND,
    SAND_RED,
    SNOW,
];

/// Biomas de clima con superficie herbacea propia (para medir la mezcla de frontera).
fn is_grassy_climate(biome: BiomeId) -> bool {
    matches!(
        biome,
        BiomeId::Meadow
            | BiomeId::DeciduousForest
            | BiomeId::Jungle
            | BiomeId::Savanna
            | BiomeId::Taiga
    )
}

/// Materiales propios de un bioma de clima (superficie blanda y tierra): los que NO cuentan
/// como "material del vecino".
fn own_surfaces(biome: BiomeId) -> Vec<vx_core::BlockId> {
    let mut own = vec![soft_surface(biome)];
    match biome {
        BiomeId::Meadow | BiomeId::DeciduousForest | BiomeId::Jungle => own.push(DIRT),
        BiomeId::Savanna => {
            own.push(DIRT);
            own.push(DIRT_RED);
        }
        BiomeId::Taiga => {
            own.push(DIRT);
            own.push(SNOW);
        }
        BiomeId::Tundra => {
            own.push(DIRT);
            own.push(SNOW);
        }
        BiomeId::Desert => {
            own.push(SAND_RED);
            own.push(SANDSTONE);
        }
        BiomeId::Badlands => {
            own.push(DIRT_RED);
            own.push(ROCK_RED);
        }
        BiomeId::Swamp => {
            own.push(DIRT);
            own.push(SAND);
        }
        _ => {}
    }
    own
}

/// Bioma de clima distinto mas cercano en las cuatro direcciones (espejo de la regla del
/// generador: sondas a 2, 4 y 6 columnas, solo biomas de clima).
fn transition_neighbour(plane: &mut Plane, x: i32, z: i32, own: BiomeId) -> Option<BiomeId> {
    for distance in [2i32, 4, 6] {
        for (dx, dz) in [(1i32, 0i32), (-1, 0), (0, 1), (0, -1)] {
            let other = plane.biome(x + dx * distance, z + dz * distance);
            if other != own && other.as_u8() < BiomeId::Coast.as_u8() {
                return Some(other);
            }
        }
    }
    None
}

/// Hay algun bioma de clima distinto a 8, 10 o 12 columnas? (para definir el INTERIOR real)
fn near_climate_border_far(plane: &mut Plane, x: i32, z: i32, own: BiomeId) -> bool {
    for distance in [8i32, 10, 12] {
        for (dx, dz) in [(1i32, 0i32), (-1, 0), (0, 1), (0, -1)] {
            let other = plane.biome(x + dx * distance, z + dz * distance);
            if other != own && other.as_u8() < BiomeId::Coast.as_u8() {
                return true;
            }
        }
    }
    false
}

#[test]
fn las_transiciones_mezclan_materiales_de_los_dos_biomas() {
    // Cerca de una frontera entre biomas de clima una parte de las columnas lleva el material
    // blando del bioma vecino; en el interior del bioma eso no pasa. Es la prueba directa de
    // que la frontera esta mezclada y no es una linea recta.
    let mut plane = Plane::new();
    let mut border = (0usize, 0usize);
    let mut interior = (0usize, 0usize);
    let mut foreign_materials: BTreeMap<vx_core::BlockId, usize> = BTreeMap::new();
    let mut plans = 0usize;
    'plans: for sz in -30..30 {
        for sx in -30..30 {
            let mixed = {
                let plan = plane.plan(sx, sz);
                let mut set = BTreeSet::new();
                for lz in (0..SEC).step_by(8) {
                    for lx in (0..SEC).step_by(8) {
                        let biome = plan.biome_at(lx as i32, lz as i32);
                        if is_grassy_climate(biome) {
                            set.insert(biome.as_u8());
                        }
                    }
                }
                set.len() >= 2
            };
            if !mixed {
                continue;
            }
            plans += 1;
            if plans > 12 {
                break 'plans;
            }
            for lz in 1..(SEC - 1) {
                for lx in 1..(SEC - 1) {
                    let (x, z) = (sx * SEC as i32 + lx as i32, sz * SEC as i32 + lz as i32);
                    let own = plane.biome(x, z);
                    if !is_grassy_climate(own) {
                        continue;
                    }
                    let g = plane.ground(x, z);
                    let slope = [(1i32, 0i32), (-1, 0), (0, 1), (0, -1)]
                        .iter()
                        .map(|(dx, dz)| (g - plane.ground(x + dx, z + dz)).abs())
                        .max()
                        .unwrap_or(0);
                    if slope > 2 {
                        continue;
                    }
                    let top = plane.top(x, z);
                    let own_set = own_surfaces(own);
                    let foreign = SOFT_SET.contains(&top) && !own_set.contains(&top);
                    if transition_neighbour(&mut plane, x, z, own).is_some() {
                        border.0 += 1;
                        if foreign {
                            border.1 += 1;
                            *foreign_materials.entry(top).or_default() += 1;
                        }
                    } else if !near_climate_border_far(&mut plane, x, z, own) {
                        interior.0 += 1;
                        if foreign {
                            interior.1 += 1;
                        }
                    }
                }
            }
        }
    }
    let border_pct = 100.0 * border.1 as f64 / border.0.max(1) as f64;
    let interior_pct = 100.0 * interior.1 as f64 / interior.0.max(1) as f64;
    println!(
        "[pulido] transiciones: borde {}/{} ({border_pct:.1} % con material foraneo) vs interior {}/{} ({interior_pct:.1} %) en {plans} planes | foraneos {foreign_materials:?}",
        border.1, border.0, interior.1, interior.0
    );
    assert!(
        border.0 >= 150,
        "muy pocas columnas de borde ({})",
        border.0
    );
    assert!(
        interior.0 >= 150,
        "muy pocas columnas de interior ({})",
        interior.0
    );
    assert!(
        border_pct >= 10.0,
        "la frontera casi no mezcla material (borde {border_pct:.1} %)"
    );
    assert!(
        border_pct >= interior_pct + 6.0,
        "la frontera no se distingue del interior (borde {border_pct:.1} % vs interior {interior_pct:.1} %)"
    );
}

/// Material de superficie blando de un bioma (el que puede invadir la frontera).
fn soft_surface(biome: BiomeId) -> vx_core::BlockId {
    material_id(match biome {
        BiomeId::Meadow => GRASS_MEADOW,
        BiomeId::DeciduousForest => GRASS,
        BiomeId::Taiga | BiomeId::Tundra | BiomeId::Alpine => GRASS_COLD,
        BiomeId::Jungle | BiomeId::Swamp => GRASS_JUNGLE,
        BiomeId::Savanna => GRASS_DRY,
        BiomeId::Desert => SAND,
        BiomeId::Badlands => SAND_RED,
        BiomeId::Coast => SAND,
        BiomeId::Ocean => SAND,
        BiomeId::CaveLimestone => LIMESTONE,
        BiomeId::DeepCavern => STONE,
    })
}

#[test]
fn las_cuevas_calizas_tienen_estalactitas_colgando() {
    // Criterio (el mismo que usa la evidencia para contar el encuadre): bloque de caliza o
    // cristal con aire debajo, roca encima y al menos 3 de sus 4 vecinos horizontales en aire.
    // Asi no cuenta el techo plano y cada colgante cuenta una vez.
    let mut best = (0usize, 0usize, 0usize, [0i32; 3]);
    for sy in [6, 7, 8] {
        for sz in -2..6 {
            for sx in -2..6 {
                let plan = ColumnPlan::build(sx, sz, SEED);
                let section = plan.section(sy);
                let mut tips = 0usize;
                let mut chain = 0i32;
                let mut max_void = 0i32;
                for lz in 0..SEC {
                    for lx in 0..SEC {
                        for ly in 1..(SEC - 1) {
                            let material = material_id(section.get(lx, ly, lz));
                            if material != LIMESTONE && material != CRYSTAL {
                                continue;
                            }
                            let below = material_id(section.get(lx, ly - 1, lz));
                            let above = material_id(section.get(lx, ly + 1, lz));
                            if below != AIR || above == AIR {
                                continue;
                            }
                            let open = [(-1i32, 0i32), (1, 0), (0, -1), (0, 1)]
                                .iter()
                                .filter(|(ox, oz)| {
                                    let (nx, nz) = (lx as i32 + ox, lz as i32 + oz);
                                    (0..SEC as i32).contains(&nx)
                                        && (0..SEC as i32).contains(&nz)
                                        && section.get(nx as usize, ly, nz as usize) == AIR
                                })
                                .count();
                            if open < 3 {
                                continue;
                            }
                            tips += 1;
                            // Cadena colgante: cuantos bloques seguidos hay hacia arriba.
                            let mut length = 1i32;
                            let mut up = ly + 1;
                            while up < SEC {
                                let next = material_id(section.get(lx, up, lz));
                                if next != LIMESTONE && next != CRYSTAL {
                                    break;
                                }
                                length += 1;
                                up += 1;
                            }
                            chain = chain.max(length);
                            // Hueco vertical por debajo de la punta.
                            let mut height = 0i32;
                            let mut down = ly;
                            while down > 0 && material_id(section.get(lx, down - 1, lz)) == AIR {
                                height += 1;
                                down -= 1;
                            }
                            max_void = max_void.max(height);
                        }
                    }
                }
                if tips > best.0 {
                    best = (tips, chain as usize, max_void as usize, [sx, sy, sz]);
                }
            }
        }
    }
    let (tips, chain, max_void, cell) = best;
    println!(
        "[pulido] cueva caliza: mejor seccion {cell:?} con {tips} estalactitas, cadena max {chain}, hueco max {max_void}"
    );
    assert!(
        tips >= 60,
        "las cuevas calizas casi no tienen estalactitas ({tips})"
    );
    assert!(
        chain >= 2,
        "las estalactitas no pasan de un bloque ({chain})"
    );
    assert!(
        max_void >= 6,
        "el hueco de cueva es demasiado bajo ({max_void})"
    );
}

#[test]
fn los_arboles_varian_y_caben_en_el_margen() {
    let mut by_species: BTreeMap<u8, Vec<i32>> = BTreeMap::new();
    let mut checked = 0usize;
    let mut max_reach = 0i32;
    // Barrido amplio (secciones cada 4) para cubrir todas las especies: los biomas con muchos
    // arboles (selva) llenan el cupo si se recorren en orden consecutivo.
    'outer: for sz in (-40..40).step_by(4) {
        for sx in (-40..40).step_by(4) {
            let plan = ColumnPlan::build(sx, sz, SEED);
            for tree in plan.trees() {
                checked += 1;
                // Ancla = esquina minima del primer tronco.
                let Some(trunk) = tree.parts.iter().find(|part| part.kind == PartKind::Trunk)
                else {
                    continue;
                };
                for part in &tree.parts {
                    max_reach = max_reach.max((part.x - trunk.x).abs());
                    max_reach = max_reach.max((part.z - trunk.z).abs());
                }
                let base = tree.parts.iter().map(|part| part.y).min().unwrap_or(0);
                let top = tree
                    .parts
                    .iter()
                    .map(|part| part.y + i32::from(part.size[1]) - 1)
                    .max()
                    .unwrap_or(base);
                by_species
                    .entry(tree.species as u8)
                    .or_default()
                    .push(top - base);
            }
            if checked > 2000 {
                break 'outer;
            }
        }
    }
    println!("[pulido] arboles: {checked} revisados, alcance horizontal maximo {max_reach}");
    for (species, heights) in &by_species {
        let name = match *species {
            0 => "roble",
            1 => "abedul",
            2 => "pino",
            3 => "selva",
            4 => "acacia",
            5 => "palmera",
            6 => "cactus",
            7 => "muerto",
            8 => "pantano",
            _ => "matorral",
        };
        let distinct: BTreeSet<i32> = heights.iter().copied().collect();
        let min = heights.iter().min().copied().unwrap_or(0);
        let max = heights.iter().max().copied().unwrap_or(0);
        println!(
            "[pulido]   {name:<10} {} arboles, {} alturas distintas, {min}..{max}",
            heights.len(),
            distinct.len()
        );
        if heights.len() >= 12 {
            assert!(
                distinct.len() >= 3,
                "{name}: solo {} alturas distintas en {} arboles",
                distinct.len(),
                heights.len()
            );
        }
    }
    assert!(
        checked >= 400,
        "muy pocos arboles en el barrido ({checked})"
    );
    assert!(
        max_reach <= 6,
        "una parte de arbol se aleja {max_reach} bloques del tronco (margen del plan = 7)"
    );
}
