//! F8-P5.3: la luz incremental tiene que ser **byte a byte** la de la propagación completa.
//!
//! El oráculo es `block_light::propagate` sobre cada columna del mundo (la misma función que
//! ejecuta el worker al cargar). Cada prueba parte de la luz completa, aplica ediciones
//! aleatorias con semilla fija, actualiza el almacén solo con `relight` y compara **todas** las
//! secciones con el recálculo completo después de cada edición.

use std::collections::BTreeMap;
use std::sync::Arc;

use super::*;
use crate::block_light::{cell_light, propagate, EmissionTable};
use crate::boxels::{BoxelEdits, CellChange, Shape};
use crate::sky::SkyColumnSource;
use crate::{BlockId, AIR, DIRT, GOLD_ORE, LEAVES, ROCK, STONE, WATER, WOOD};

/// Secciones verticales por columna (dos bastan: el pozo de cielo y las cuevas ya cruzan secciones).
const HIGH: usize = 2;
/// Columnas por lado del mundo de prueba.
const COLS: i32 = 3;

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        // xorshift64*: determinista y sin dependencias.
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, n: u64) -> u64 {
        (self.next() >> 11) % n
    }

    fn range(&mut self, lo: i32, hi: i32) -> i32 {
        lo + self.below((hi - lo + 1) as u64) as i32
    }
}

fn hash(x: i32, y: i32, z: i32) -> u32 {
    let mut h = (x as u32).wrapping_mul(0x9E37_79B1)
        ^ (y as u32).wrapping_mul(0x85EB_CA77)
        ^ (z as u32).wrapping_mul(0xC2B2_AE3D);
    h ^= h >> 15;
    h = h.wrapping_mul(0x2C1B_3C6D);
    h ^= h >> 12;
    h
}

/// Terreno de prueba: suelo irregular, cuevas, hojas, agua, pilares y pozos al cielo.
fn terrain(x: i32, y: i32, z: i32) -> BlockId {
    let ground = 14 + (hash(x.div_euclid(5), 0, z.div_euclid(5)) % 9) as i32;
    if y > ground + 12 {
        return AIR;
    }
    if y > ground {
        // Pilares, hojas y agua flotante: casos de coste 0, 1 y opaco por encima del suelo.
        return match hash(x, y, z) % 97 {
            0..=2 if y < ground + 8 => STONE,
            3..=6 if y > ground + 4 => LEAVES,
            7 if y == ground + 1 => WATER,
            _ => AIR,
        };
    }
    // Cuevas y pozos de cielo.
    if hash(x.div_euclid(3), y.div_euclid(3), z.div_euclid(3)).is_multiple_of(7) && y > 4 {
        return AIR;
    }
    if (x.rem_euclid(11) == 3 && z.rem_euclid(13) == 4) && y > 10 {
        return AIR;
    }
    if y == ground {
        return DIRT;
    }
    if hash(x, y, z).is_multiple_of(41) {
        WATER
    } else {
        STONE
    }
}

struct World {
    columns: BTreeMap<[i32; 2], Vec<Arc<Section>>>,
    edits: BoxelEdits,
    /// Luz guardada: la que mantiene `relight`.
    light: BTreeMap<[i32; 3], Arc<LightSection>>,
    /// Luz del oráculo (propagación completa). La luz de una columna solo depende de la
    /// geometría de su 3×3, así que tras una edición solo se recalculan las columnas que la
    /// tienen en su 3×3; el resto conserva un resultado que no puede haber cambiado.
    truth: BTreeMap<[i32; 3], Arc<LightSection>>,
    table: Option<Arc<EmissionTable>>,
}

impl World {
    fn new(table: Option<EmissionTable>) -> Self {
        let mut columns = BTreeMap::new();
        for cx in 0..COLS {
            for cz in 0..COLS {
                let sections = (0..HIGH as i32)
                    .map(|sy| {
                        Arc::new(Section::from_fn(|x, y, z| {
                            terrain(cx * 32 + x as i32, sy * 32 + y as i32, cz * 32 + z as i32)
                        }))
                    })
                    .collect();
                columns.insert([cx, cz], sections);
            }
        }
        let mut world = Self {
            columns,
            edits: BoxelEdits::default(),
            light: BTreeMap::new(),
            truth: BTreeMap::new(),
            table: table.map(Arc::new),
        };
        world.truth = world.full_light(world.columns.keys().copied().collect());
        world.light = world.truth.clone();
        world
    }

    fn base(&self, cell: [i32; 3]) -> Option<BlockId> {
        let section = self
            .columns
            .get(&[cell[0].div_euclid(32), cell[2].div_euclid(32)])?
            .get(usize::try_from(cell[1].div_euclid(32)).ok()?)?;
        Some(section.get(
            cell[0].rem_euclid(32) as usize,
            cell[1].rem_euclid(32) as usize,
            cell[2].rem_euclid(32) as usize,
        ))
    }

    fn table_ref(&self) -> EmissionTable {
        self.table.as_deref().cloned().unwrap_or_default()
    }

    /// Luz de las columnas dadas con la propagación completa (el oráculo), en paralelo.
    fn full_light(&self, wanted: Vec<[i32; 2]>) -> BTreeMap<[i32; 3], Arc<LightSection>> {
        let table = self.table_ref();
        let mut jobs = Vec::new();
        for col in wanted {
            let mut source = SkyColumnSource::new(HIGH * SEC).expect("altura");
            for dz in -1..=1i32 {
                for dx in -1..=1i32 {
                    let Some(sections) = self.columns.get(&[col[0] + dx, col[1] + dz]) else {
                        continue;
                    };
                    let shapes = (0..HIGH as i32)
                        .map(|sy| self.edits.snapshot([col[0] + dx, sy, col[1] + dz]))
                        .collect();
                    source
                        .set_column([dx as i8, dz as i8], sections.clone(), shapes)
                        .expect("columna");
                }
            }
            jobs.push((col, source));
        }
        let mut out = BTreeMap::new();
        std::thread::scope(|scope| {
            let handles: Vec<_> = jobs
                .into_iter()
                .map(|(col, source)| {
                    let table = &table;
                    scope.spawn(move || (col, propagate(&source, table).expect("propagación")))
                })
                .collect();
            for handle in handles {
                let (col, light) = handle.join().expect("hilo del oráculo");
                for (sy, section) in light.sections.into_iter().enumerate() {
                    out.insert([col[0], sy as i32, col[1]], Arc::new(section));
                }
            }
        });
        out
    }

    /// Recalcula el oráculo de las columnas que una edición en `cells` puede haber cambiado.
    ///
    /// La luz de una columna se calcula con las celdas de su núcleo y 15 de halo, y la luz no
    /// viaja más de 15 celdas: una columna cuyo núcleo queda a más de 15 celdas (en horizontal)
    /// de la celda editada tiene la misma entrada que antes, así que su resultado no puede
    /// haber cambiado.
    fn refresh_truth(&mut self, cells: &[[i32; 3]]) {
        let mut wanted = std::collections::BTreeSet::new();
        for cell in cells {
            for cx in (cell[0] - 15).div_euclid(32)..=(cell[0] + 15).div_euclid(32) {
                for cz in (cell[2] - 15).div_euclid(32)..=(cell[2] + 15).div_euclid(32) {
                    if self.columns.contains_key(&[cx, cz]) {
                        wanted.insert([cx, cz]);
                    }
                }
            }
        }
        let fresh = self.full_light(wanted.into_iter().collect());
        self.truth.extend(fresh);
    }

    /// Entrada de `relight` con una caja de secciones. `unknown` marca secciones de la caja
    /// que no se ofrecen (como una banda de luz más corta).
    fn input(
        &self,
        lo: [i32; 3],
        hi: [i32; 3],
        unknown: &[[i32; 3]],
        sky_cells: Vec<[i32; 3]>,
        block_cells: Vec<[i32; 3]>,
    ) -> RelightInput {
        let dims = [
            (hi[0] - lo[0] + 1) as usize,
            (hi[1] - lo[1] + 1) as usize,
            (hi[2] - lo[2] + 1) as usize,
        ];
        let mut slots = Vec::new();
        for sy in lo[1]..=hi[1] {
            for sz in lo[2]..=hi[2] {
                for sx in lo[0]..=hi[0] {
                    let coord = [sx, sy, sz];
                    let slot = if unknown.contains(&coord) {
                        RelightSlot::Unknown
                    } else if let Some(sections) = self.columns.get(&[sx, sz]) {
                        match (sections.get(sy as usize), self.light.get(&coord)) {
                            (Some(section), Some(light)) => RelightSlot::Lit {
                                section: section.clone(),
                                shapes: self.edits.snapshot(coord),
                                light: light.clone(),
                            },
                            _ => RelightSlot::Unknown,
                        }
                    } else {
                        RelightSlot::Absent
                    };
                    slots.push(slot);
                }
            }
        }
        RelightInput {
            origin: lo,
            dims,
            slots,
            sy_min: 0,
            sy_max: HIGH as i32 - 1,
            sky_cells,
            block_cells,
            emissions: self.table.clone(),
        }
    }
}

/// Una edición de prueba: una forma de un tamaño dado, en una celda, colocada o borrada.
#[derive(Clone, Debug)]
struct Op {
    cell: [i32; 3],
    offset: [i64; 3],
    size: [u8; 3],
    block: Option<BlockId>,
}

fn apply(world: &mut World, op: &Op) -> Vec<CellChange> {
    let shape = Shape::rectangular(op.size).expect("forma");
    let origin: [i64; 3] = std::array::from_fn(|i| i64::from(op.cell[i]) * 16 + op.offset[i]);
    let columns = world.columns.clone();
    let base = move |cell: [i32; 3]| {
        let section = columns
            .get(&[cell[0].div_euclid(32), cell[2].div_euclid(32)])?
            .get(usize::try_from(cell[1].div_euclid(32)).ok()?)?;
        Some(section.get(
            cell[0].rem_euclid(32) as usize,
            cell[1].rem_euclid(32) as usize,
            cell[2].rem_euclid(32) as usize,
        ))
    };
    // Las celdas de origen por 16: el origen está en 1/16 de bloque.
    let result = match op.block {
        Some(block) => world.edits.place_cells(origin, &shape, block, base),
        None => world.edits.erase_cells(origin, &shape, base),
    };
    result.unwrap_or_default()
}

/// Celdas cuya luz hay que actualizar tras un lote de cambios, comparando lo que lee la luz
/// antes y después. `before` conserva la primera foto de cada celda.
fn light_cells(
    world: &World,
    before: &BTreeMap<[i32; 3], crate::block_light::CellLight>,
) -> (Vec<[i32; 3]>, Vec<[i32; 3]>) {
    let table = world.table_ref();
    let mut sky = Vec::new();
    let mut block = Vec::new();
    for (&cell, old) in before {
        let base = world.base(cell).expect("celda cargada");
        let new = cell_light(base, world.edits.cell(cell), &table);
        if new.cost != old.cost {
            sky.push(cell);
        }
        if new != *old {
            block.push(cell);
        }
    }
    (sky, block)
}

fn record_before(
    world: &World,
    before: &mut BTreeMap<[i32; 3], crate::block_light::CellLight>,
    changes: &[CellChange],
) {
    let table = world.table_ref();
    for change in changes {
        let base = world.base(change.cell).expect("celda cargada");
        before
            .entry(change.cell)
            .or_insert_with(|| cell_light(base, change.before.as_ref(), &table));
    }
}

/// Compara el almacén con el oráculo; devuelve la primera diferencia.
fn first_difference(world: &World) -> Option<String> {
    for (coord, expected) in &world.truth {
        let Some(actual) = world.light.get(coord) else {
            return Some(format!("falta la sección {coord:?}"));
        };
        if actual.as_bytes() != expected.as_bytes() {
            let idx = actual
                .as_bytes()
                .iter()
                .zip(expected.as_bytes())
                .position(|(a, b)| a != b)
                .unwrap_or(0);
            return Some(format!(
                "sección {coord:?}, celda ({}, {}, {}): incremental {:#04x}, completa {:#04x}",
                idx & 31,
                idx >> 10,
                (idx >> 5) & 31,
                actual.as_bytes()[idx],
                expected.as_bytes()[idx]
            ));
        }
    }
    None
}

fn random_op(rng: &mut Rng, with_emitters: bool) -> Op {
    let cell = [
        rng.range(-2, COLS * 32 + 1),
        rng.range(2, 44),
        rng.range(-2, COLS * 32 + 1),
    ];
    // Se mantienen las ediciones dentro del mundo cargado.
    let cell = [
        cell[0].clamp(0, COLS * 32 - 1),
        cell[1],
        cell[2].clamp(0, COLS * 32 - 1),
    ];
    let kind = rng.below(10);
    let (offset, size, block) = match kind {
        // Bloque entero sólido.
        0..=2 => ([0; 3], [16; 3], Some(STONE)),
        // Quitar un bloque entero.
        3..=5 => ([0; 3], [16; 3], None),
        // Pieza fina (filtra como las hojas) o un trozo.
        6 => ([4, 4, 4], [4, 8, 4], Some(WOOD)),
        // Tallar un trozo (puede dejar la celda opaca o abrirla).
        7 => ([0, 0, 0], [8, 8, 8], None),
        // Emisor entero o pieza emisora.
        8 if with_emitters => ([0; 3], [16; 3], Some(GOLD_ORE)),
        8 => ([0; 3], [16, 4, 16], Some(ROCK)),
        _ if with_emitters => ([6, 6, 6], [4, 4, 4], Some(GOLD_ORE)),
        _ => ([0; 3], [16, 16, 4], Some(STONE)),
    };
    Op {
        cell,
        offset,
        size,
        block,
    }
}

fn table() -> EmissionTable {
    EmissionTable::new([(GOLD_ORE, 14), (WOOD, 7)]).expect("tabla")
}

/// Aplica un lote de ediciones y actualiza la luz con una ventana que cubre todo el mundo.
fn step_full_window(world: &mut World, ops: &[Op]) -> Result<RelightStats, RelightError> {
    let mut before = BTreeMap::new();
    for op in ops {
        let changes = apply(world, op);
        record_before(world, &mut before, &changes);
    }
    let touched: Vec<[i32; 3]> = before.keys().copied().collect();
    world.refresh_truth(&touched);
    let (sky, block) = light_cells(world, &before);
    let input = world.input([-1, 0, -1], [COLS, HIGH as i32 - 1, COLS], &[], sky, block);
    let output = relight(&input)?;
    for change in output.changes {
        world.light.insert(change.coord, Arc::new(change.light));
    }
    Ok(output.stats)
}

fn run_random(table: Option<EmissionTable>, seed: u64, edits: usize, batch_max: u64) {
    let with_emitters = table.is_some();
    let mut world = World::new(table);
    assert_eq!(first_difference(&world), None, "punto de partida");
    let mut rng = Rng(seed);
    let mut total = RelightStats::default();
    let mut changed_edits = 0usize;
    for edit in 0..edits {
        let batch = 1 + rng.below(batch_max) as usize;
        let ops: Vec<Op> = (0..batch)
            .map(|_| random_op(&mut rng, with_emitters))
            .collect();
        let stats = step_full_window(&mut world, &ops)
            .unwrap_or_else(|error| panic!("edición {edit} {ops:?}: {error}"));
        if stats.removed > 0 {
            changed_edits += 1;
        }
        total.removed += stats.removed;
        total.raised += stats.raised;
        if let Some(difference) = first_difference(&world) {
            panic!("edición {edit} {ops:?}: {difference}");
        }
    }
    // Control final: el oráculo de todo el mundo recalculado de cero, sin la caché.
    let todas = world.full_light(world.columns.keys().copied().collect());
    assert!(
        todas
            .iter()
            .all(|(coord, light)| world.light[coord].as_bytes() == light.as_bytes()),
        "al final, toda la luz guardada coincide con el recálculo completo"
    );
    assert!(
        changed_edits >= edits / 3,
        "la prueba debe ejercitar cambios de luz reales: {changed_edits}/{edits}"
    );
    assert!(total.raised > 0, "alguna edición debe iluminar celdas");
}

#[test]
fn cielo_incremental_igual_a_la_propagacion_completa() {
    run_random(None, 0x5EED_0001, 60, 1);
}

#[test]
fn cielo_y_bloque_incrementales_iguales_a_la_propagacion_completa() {
    run_random(Some(table()), 0x5EED_0002, 60, 1);
}

#[test]
fn lotes_de_ediciones_son_iguales_a_la_propagacion_completa() {
    run_random(Some(table()), 0x5EED_0003, 30, 6);
}

/// Con ventanas estrechas y secciones desconocidas dentro de la caja, o bien el resultado es
/// exacto o bien se pide el recálculo completo: **nunca** una luz distinta.
#[test]
fn ventanas_estrechas_o_son_exactas_o_piden_recalculo() {
    let mut world = World::new(Some(table()));
    let mut rng = Rng(0x5EED_0004);
    let (mut exactas, mut pedidas) = (0usize, 0usize);
    for edit in 0..60 {
        let op = random_op(&mut rng, true);
        let mut before = BTreeMap::new();
        let changes = apply(&mut world, &op);
        record_before(&world, &mut before, &changes);
        world.refresh_truth(&[op.cell]);
        let (sky, block) = light_cells(&world, &before);
        let section = op.cell.map(|v| v.div_euclid(32));
        // Caja de ±1 sección alrededor de la edición, y a veces con huecos desconocidos.
        let mut lo = [section[0] - 1, (section[1] - 1).max(0), section[2] - 1];
        let mut hi = [
            section[0] + 1,
            (section[1] + 1).min(HIGH as i32 - 1),
            section[2] + 1,
        ];
        // La mitad de las veces la caja es de una sola sección en vertical: una banda de luz
        // corta, donde un pozo de cielo se sale de la ventana.
        if rng.below(2) == 0 {
            lo[1] = section[1];
            hi[1] = section[1];
        }
        let mut unknown = Vec::new();
        if rng.below(3) == 0 {
            unknown.push([
                rng.range(lo[0], hi[0]),
                rng.range(lo[1], hi[1]),
                rng.range(lo[2], hi[2]),
            ]);
        }
        let input = world.input(lo, hi, &unknown, sky, block);
        match relight(&input) {
            Ok(output) => {
                exactas += 1;
                for change in output.changes {
                    world.light.insert(change.coord, Arc::new(change.light));
                }
            }
            Err(_) => {
                pedidas += 1;
                world.light = world.truth.clone();
            }
        }
        if let Some(difference) = first_difference(&world) {
            panic!("edición {edit} {op:?} (caja {lo:?}..{hi:?}, desconocidas {unknown:?}): {difference}");
        }
    }
    assert!(exactas > 15, "la mayoría de las ediciones caben: {exactas}");
    assert!(pedidas > 0, "alguna debe pedir el recálculo: {pedidas}");
}

/// Tapar y abrir un pozo de cielo: la sombra baja y sube por toda la columna.
#[test]
fn tapar_y_abrir_un_pozo_de_cielo_es_exacto() {
    let mut world = World::new(None);
    // Pozo de la terrain: x%11==3, z%13==4, y>20.
    let (x, z) = (3, 4);
    let cap = Op {
        cell: [x, 36, z],
        offset: [0; 3],
        size: [16; 3],
        block: Some(STONE),
    };
    // Se abre el pozo a lo largo de toda su altura (de arriba abajo) y se cubre al final.
    let mut ops = Vec::new();
    for y in (11..36).rev() {
        ops.push(Op {
            cell: [x, y, z],
            offset: [0; 3],
            size: [16; 3],
            block: None,
        });
    }
    step_full_window(&mut world, &ops).expect("abrir");
    assert_eq!(first_difference(&world), None, "pozo abierto");
    step_full_window(&mut world, std::slice::from_ref(&cap)).expect("tapar");
    assert_eq!(first_difference(&world), None, "pozo tapado");
    let mut open = cap;
    open.block = None;
    step_full_window(&mut world, &[open]).expect("destapar");
    assert_eq!(first_difference(&world), None, "pozo destapado");
}

/// Una edición que no cambia ni el coste ni la emisión no toca la luz.
#[test]
fn una_edicion_sin_cambio_de_coste_no_aporta_celdas() {
    let mut world = World::new(Some(table()));
    // Tallar una esquina de un bloque de piedra del suelo: sigue siendo opaco.
    let cell = [10, 20, 10];
    assert_eq!(world.base(cell), Some(STONE));
    let mut before = BTreeMap::new();
    let op = Op {
        cell,
        offset: [0; 3],
        size: [4, 4, 4],
        block: None,
    };
    let changes = apply(&mut world, &op);
    assert_eq!(changes.len(), 1);
    record_before(&world, &mut before, &changes);
    let (sky, block) = light_cells(&world, &before);
    assert!(sky.is_empty() && block.is_empty(), "{sky:?} {block:?}");
}

#[test]
fn la_mascara_de_lectores_solo_incluye_vecinas_en_la_capa_de_borde() {
    let centro = (16 << 10) | (16 << 5) | 16;
    assert_eq!(border_readers(centro), reader_bit([0, 0, 0]));
    let cara = 16 << 10 | 16 << 5;
    assert_eq!(
        border_readers(cara),
        reader_bit([0, 0, 0]) | reader_bit([-1, 0, 0])
    );
    let esquina = 31 << 10 | 31 << 5 | 31;
    assert_eq!(border_readers(esquina).count_ones(), 8);
    let arista = 31 << 10 | 16 << 5;
    assert_eq!(border_readers(arista).count_ones(), 4);
}
