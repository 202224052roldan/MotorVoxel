//! Rejilla hidrológica gruesa (nivel L0: DEM, priority-flood, D8 y acumulación).
//!
//! Horneada una sola vez por mundo sobre el DEM de [`super::super::surface_height`]:
//!
//! 1. **Sumideros (`OUTLET`):** toda celda del borde de la rejilla y toda celda con
//!    suelo sumergido en el bioma de océano.
//! 2. **Priority-flood (Barnes, Lehman y Mulla):** cola de prioridad mínima ordenada por
//!    `(altura_rellena, índice_de_celda)` para garantizar desempates deterministas.
//! 3. **Dirección de flujo D8:** pendiente máxima entera (recta ×7, diagonal ×5, menor
//!    índice D8 en empate) hacia vecinas con `filled` estrictamente menor; en llanos o
//!    lagos rellenados apunta hacia la celda `parent` que la descubrió en el flood.
//! 4. **Acumulación:** propagación topológica en orden descendente de `(filled, order)`.
//!
//! Determinismo (AGENTS §9): solo aritmética entera, sin `f32`/`f64` en ninguna decisión,
//! sin `HashMap`/`HashSet`, sin RNG sin semilla y sin `unsafe`.

use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::fmt;
use std::time::Instant;

use super::super::biome::{surface_biome_at, BiomeId, WorldBiome};
#[cfg(test)]
use super::super::surface_height;
use super::super::WorldKind;
use super::cache::{BakeCancelled, BakeObserver, BakeStage};
use super::network::BasinGrid;
use super::D8_NEIGHBORS;

/// Parámetros de la rejilla.
///
/// Valores por defecto: `cell = 64` bloques, `size = 1024` celdas por lado
/// (65 536 bloques de lado), centrada en el origen del mundo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GridParams {
    /// Lado de una celda en bloques (> 0).
    pub cell: i32,
    /// Número de celdas por lado de la rejilla (> 0).
    pub size: usize,
}

impl Default for GridParams {
    fn default() -> Self {
        Self {
            cell: 64,
            size: 1024,
        }
    }
}

/// La celda es un sumidero: océano o borde de la rejilla.
pub const OUTLET: u8 = 255;

/// Marca de celda no visitada en `order` (alcanzable solo si `total_cells < u32::MAX`).
const UNVISITED: u32 = u32::MAX;

/// Tiempos desglosados por fase de [`HydroGrid::bake_timed`], en milisegundos.
///
/// Son solo métricas de observación para el banco; no intervienen en ninguna decisión del
/// algoritmo.
#[derive(Clone, Copy, Debug, Default)]
pub struct BakeTimings {
    /// Muestreo del DEM (`surface_height`) en el centro de cada celda.
    pub sample_ms: f64,
    /// Relleno de depresiones mediante priority-flood.
    pub flood_ms: f64,
    /// Cálculo de direcciones D8 y acumulación de drenaje.
    pub flow_acc_ms: f64,
    /// Tiempo total de la operación completa.
    pub total_ms: f64,
}

/// Rejilla hidrológica gruesa horneada (DEM, relleno, flujo D8 y acumulación).
#[derive(Clone)]
pub struct HydroGrid {
    params: GridParams,
    sea_level: i32,
    heights: Vec<i16>,
    filled: Vec<i16>,
    direction: Vec<u8>,
    accumulation: Vec<u32>,
}

impl fmt::Debug for HydroGrid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HydroGrid")
            .field("params", &self.params)
            .field("sea_level", &self.sea_level)
            .field("cells", &self.heights.len())
            .field("byte_size", &self.byte_size())
            .finish()
    }
}

/// Comprueba sin pánico que los parámetros de rejilla sean válidos y devuelve
/// `(total_celdas, origen_bloque)`.
pub(crate) fn validate_params_checked(params: GridParams) -> Result<(usize, i32), &'static str> {
    if params.cell <= 0 {
        return Err("el tamaño de celda debe ser positivo");
    }
    if params.size == 0 {
        return Err("el lado de la rejilla debe ser mayor que 0");
    }
    let Some(total) = params.size.checked_mul(params.size) else {
        return Err("desbordamiento al calcular size*size");
    };
    if total >= UNVISITED as usize {
        return Err("la rejilla supera el máximo de índices u32");
    }
    let span = (params.size as i64) * i64::from(params.cell);
    let orig = -(span / 2);
    let max_center =
        orig + (params.size as i64 - 1) * i64::from(params.cell) + i64::from(params.cell / 2);
    if orig < i64::from(i32::MIN) || max_center > i64::from(i32::MAX) {
        return Err("las coordenadas de la rejilla desbordan i32");
    }
    Ok((total, orig as i32))
}

/// Comprueba que los parámetros sean válidos y devuelve `(total_celdas, origen_bloque)`.
pub(super) fn validate_params(params: GridParams) -> (usize, i32) {
    assert!(
        params.cell > 0,
        "el tamaño de celda debe ser positivo (cell={})",
        params.cell
    );
    assert!(
        params.size > 0,
        "el lado de la rejilla debe ser mayor que 0 (size={})",
        params.size
    );
    let Some(total) = params.size.checked_mul(params.size) else {
        panic!(
            "desbordamiento al calcular size*size (size={})",
            params.size
        );
    };
    assert!(
        total < UNVISITED as usize,
        "la rejilla supera el máximo de índices u32 ({total} celdas)"
    );
    let span = (params.size as i64) * i64::from(params.cell);
    let orig = -(span / 2);
    let max_center =
        orig + (params.size as i64 - 1) * i64::from(params.cell) + i64::from(params.cell / 2);
    assert!(
        orig >= i64::from(i32::MIN) && max_center <= i64::from(i32::MAX),
        "las coordenadas de la rejilla desbordan i32 (size={}, cell={})",
        params.size,
        params.cell
    );
    (total, orig as i32)
}

/// Convierte alturas `i32` a `i16` comprobando que ninguna desborde el rango compacto.
fn pack_heights(heights: &[i32], expected_len: usize) -> Vec<i16> {
    assert_eq!(
        heights.len(),
        expected_len,
        "la longitud de alturas ({}) no coincide con size*size ({expected_len})",
        heights.len()
    );
    let mut packed = Vec::with_capacity(expected_len);
    for (idx, &h) in heights.iter().enumerate() {
        let Ok(h16) = i16::try_from(h) else {
            panic!("altura fuera de rango i16 en celda {idx}: {h}");
        };
        packed.push(h16);
    }
    packed
}

/// Número de hilos por defecto para el horneado en paralelo.
pub(crate) fn default_bake_threads() -> usize {
    std::thread::available_parallelism()
        .map(std::num::NonZeroUsize::get)
        .unwrap_or(1)
        .max(1)
}

/// Perfil del DEM para drenaje, con los lagos existentes nivelados a su lámina.
fn drainage_cell(kind: WorldKind, seed: u32, x: i32, z: i32, basins: &BasinGrid) -> (i32, bool) {
    let height = basins.drainage_height(kind, seed, x, z);
    let is_sea = height <= kind.sea_level() - 2
        && (!kind.is_biomes()
            || surface_biome_at(kind, seed, [x, z]) == Some(WorldBiome::Classic(BiomeId::Ocean)));
    (height, is_sea)
}

/// Muestrea `surface_height` en el centro de cada celda en orden fila-mayor (`cz * size + cx`).
/// Reparte filas contiguas entre `threads` hilos manteniendo orden e idéntica salida que 1 hilo.
fn sample_dem(
    kind: WorldKind,
    seed: u32,
    params: GridParams,
    orig: i32,
    threads: usize,
    basins: &BasinGrid,
) -> Vec<(i32, bool)> {
    let total = params.size * params.size;
    let half = i64::from(params.cell / 2);
    let cell = i64::from(params.cell);
    let orig64 = i64::from(orig);
    let workers = if total < 4096 {
        1
    } else {
        threads.max(1).min(params.size.max(1))
    };
    if workers <= 1 {
        let mut heights = Vec::with_capacity(total);
        for cz in 0..params.size {
            let z = (orig64 + (cz as i64) * cell + half) as i32;
            for cx in 0..params.size {
                let x = (orig64 + (cx as i64) * cell + half) as i32;
                heights.push(drainage_cell(kind, seed, x, z, basins));
            }
        }
        return heights;
    }

    let mut heights = vec![(0, false); total];
    let rows_per_chunk = params.size.div_ceil(workers).max(1);
    let stride = rows_per_chunk * params.size;
    std::thread::scope(|s| {
        for (chunk_idx, slice) in heights.chunks_mut(stride).enumerate() {
            let cz_start = chunk_idx * rows_per_chunk;
            s.spawn(move || {
                for (local_cz, row) in slice.chunks_mut(params.size).enumerate() {
                    let cz = cz_start + local_cz;
                    let z = (orig64 + (cz as i64) * cell + half) as i32;
                    for (cx, slot) in row.iter_mut().enumerate() {
                        let x = (orig64 + (cx as i64) * cell + half) as i32;
                        *slot = drainage_cell(kind, seed, x, z, basins);
                    }
                }
            });
        }
    });
    heights
}

/// Resultado interno del priority-flood: alturas rellenas, dirección hacia `parent` (o `OUTLET`)
/// y orden de inserción en la cola.
struct FloodState {
    filled: Vec<i16>,
    parent_dir: Vec<u8>,
    order: Vec<u32>,
}

/// Priority-flood de Barnes, Lehman y Mulla con cola mínima determinista `(filled, índice)`.
///
/// Siembra todos los sumideros (borde de la rejilla y océano) en orden
/// fila-mayor. Cada celda no sumidero queda conectada al frente por `parent_dir` (índice D8
/// hacia la celda `parent` que la descubrió al salir de la cola).
fn run_priority_flood(
    heights: &[i16],
    size: usize,
    is_marine: impl Fn(usize) -> bool,
) -> FloodState {
    let total = heights.len();
    let mut filled = heights.to_vec();
    let mut parent_dir = vec![0u8; total];
    let mut order = vec![UNVISITED; total];
    let mut heap: BinaryHeap<Reverse<(i16, u32)>> = BinaryHeap::new();
    let mut next_order = 0u32;

    // 1) Sembrar todos los sumideros (mar y borde) en orden estable de índice.
    for cz in 0..size {
        let is_border_z = cz == 0 || cz + 1 == size;
        for cx in 0..size {
            let idx = cz * size + cx;
            let is_border = is_border_z || cx == 0 || cx + 1 == size;
            if is_border || is_marine(idx) {
                parent_dir[idx] = OUTLET;
                order[idx] = next_order;
                next_order += 1;
                heap.push(Reverse((filled[idx], idx as u32)));
            }
        }
    }

    // 2) Propagación hacia el interior en orden creciente de (altura_rellena, índice_de_celda).
    while let Some(Reverse((c_filled, c_u32))) = heap.pop() {
        let c = c_u32 as usize;
        let cx = c % size;
        let cz = c / size;
        for (dir_idx, &(dx, dz)) in D8_NEIGHBORS.iter().enumerate() {
            let Some(nx) = cx.checked_add_signed(dx as isize) else {
                continue;
            };
            let Some(nz) = cz.checked_add_signed(dz as isize) else {
                continue;
            };
            if nx >= size || nz >= size {
                continue;
            }
            let n = nz * size + nx;
            if order[n] != UNVISITED {
                continue;
            }
            let fn_val = heights[n].max(c_filled);
            filled[n] = fn_val;
            // En D8_NEIGHBORS las 8 direcciones giran en pasos de 45°, así que el vector
            // inverso (desde `n` hacia su padre `c`) es exactamente `(dir_idx + 4) % 8`.
            parent_dir[n] = ((dir_idx + 4) & 7) as u8;
            order[n] = next_order;
            next_order += 1;
            heap.push(Reverse((fn_val, n as u32)));
        }
    }

    FloodState {
        filled,
        parent_dir,
        order,
    }
}

/// Calcula las direcciones D8 y la acumulación de flujo a partir del resultado del flood.
fn compute_flow_and_accumulation(
    filled: &[i16],
    parent_dir: &[u8],
    order: &[u32],
    size: usize,
) -> (Vec<u8>, Vec<u32>) {
    let total = filled.len();
    let mut direction = vec![OUTLET; total];

    // 1) Dirección D8 por celda no sumidero.
    //
    // Garantía de ausencia de ciclos:
    // Para toda celda no sumidero `c` con celda aguas abajo `d`:
    // - Si existe alguna vecina con `filled` estrictamente menor, `d` es la de mayor
    //   pendiente ponderada (recta ×7, diagonal ×5; menor índice D8 en empate), por lo que
    //   `filled[d] < filled[c]` y el par `(filled, order)` decrece estrictamente.
    // - Si ninguna vecina tiene `filled` estrictamente menor (llano o lago rellenado),
    //   `d = parent[c]`. Durante el priority-flood `parent[c]` ya había salido de la cola
    //   antes de insertar a `c`, por lo que `filled[c] = max(height[c], filled[d]) >= filled[d]`,
    //   y como ninguna vecina baja estrictamente se cumple `filled[d] == filled[c]`, mientras
    //   que `order[d] < order[c]` porque `d` entró en la cola antes que `c`.
    // En ambos casos `(filled[d], order[d]) < (filled[c], order[c])` estrictamente, así que
    // el grafo dirigido de flujo es acíclico y toda celda alcanza un `OUTLET`.
    for cz in 0..size {
        for cx in 0..size {
            let i = cz * size + cx;
            let fallback_dir = parent_dir[i];
            if fallback_dir == OUTLET {
                continue;
            }
            // Toda celda del borde es OUTLET; por tanto toda celda no sumidero es interior
            // (`1 <= cx < size - 1` y `1 <= cz < size - 1`) y tiene sus 8 vecinas dentro.
            debug_assert!(cx > 0 && cx + 1 < size && cz > 0 && cz + 1 < size);
            // Imposible por construcción: la rejilla es conexa por D8 desde el borde sembrado,
            // de modo que toda celda interior fue visitada en el priority-flood.
            debug_assert_ne!(order[i], UNVISITED);
            debug_assert!(fallback_dir < 8);

            let fi = i32::from(filled[i]);
            let mut best_dir = fallback_dir;
            let mut best_score = 0i32;

            for (dir_idx, &(dx, dz)) in D8_NEIGHBORS.iter().enumerate() {
                let nx = (cx as isize + dx as isize) as usize;
                let nz = (cz as isize + dz as isize) as usize;
                let drop = fi - i32::from(filled[nz * size + nx]);
                if drop > 0 {
                    let weight = if dx != 0 && dz != 0 { 5 } else { 7 };
                    let score = drop * weight;
                    if score > best_score {
                        best_score = score;
                        best_dir = dir_idx as u8;
                    }
                }
            }

            direction[i] = best_dir;
        }
    }

    // 2) Acumulación en orden descendente explícito de `(filled, order)`.
    // Como `order` es único para cada celda, el orden es estricto y totalmente determinista;
    // cada celda se procesa antes que su celda aguas abajo y le suma su acumulación.
    let mut cells_by_flow: Vec<u32> = (0..total as u32).collect();
    cells_by_flow.sort_unstable_by(|&a, &b| {
        let ia = a as usize;
        let ib = b as usize;
        (filled[ib], order[ib]).cmp(&(filled[ia], order[ia]))
    });

    let mut accumulation = vec![1u32; total];
    let stride = size as isize;
    for &cell_u32 in &cells_by_flow {
        let i = cell_u32 as usize;
        let dir = direction[i];
        if dir == OUTLET {
            continue;
        }
        let (dx, dz) = D8_NEIGHBORS[dir as usize];
        let down = (i as isize + dz as isize * stride + dx as isize) as usize;
        accumulation[down] += accumulation[i];
    }

    (direction, accumulation)
}

impl HydroGrid {
    /// Hornea la rejilla de un mundo: muestrea `gen::surface_height(kind, x, z, seed)` en el
    /// CENTRO de cada celda y llama a `from_heights`.
    pub fn bake(kind: WorldKind, seed: u32, params: GridParams) -> Self {
        Self::bake_with_threads(kind, seed, params, default_bake_threads())
    }

    /// Hornea la rejilla repartiendo el muestreo del DEM entre `threads` hilos.
    pub(crate) fn bake_with_threads(
        kind: WorldKind,
        seed: u32,
        params: GridParams,
        threads: usize,
    ) -> Self {
        Self::bake_timed_with_threads(kind, seed, params, threads).0
    }

    /// Hornea la rejilla informando el progreso por etapas y permitiendo cancelación cooperativa.
    pub(super) fn bake_with_threads_observed(
        kind: WorldKind,
        seed: u32,
        params: GridParams,
        threads: usize,
        observer: &mut dyn BakeObserver,
        basins: &BasinGrid,
    ) -> Result<Self, BakeCancelled> {
        let (total, orig) = validate_params(params);
        let sea_level = kind.sea_level();
        if observer.is_cancelled() {
            return Err(BakeCancelled);
        }

        let raw_heights = if observer.wants_batches() && params.size >= 8 {
            let mut heights = vec![(0, false); total];
            let half = i64::from(params.cell / 2);
            let cell = i64::from(params.cell);
            let orig64 = i64::from(orig);
            let rows_per_batch = params.size.div_ceil(8).max(1);
            observer.report(BakeStage::DemSample, 0, params.size as u32);
            for (batch_idx, batch_slice) in
                heights.chunks_mut(rows_per_batch * params.size).enumerate()
            {
                if observer.is_cancelled() {
                    return Err(BakeCancelled);
                }
                let cz_base = batch_idx * rows_per_batch;
                let batch_rows = batch_slice.len() / params.size;
                let workers = if batch_slice.len() < 1024 {
                    1
                } else {
                    threads.max(1).min(batch_rows.max(1))
                };
                if workers <= 1 {
                    for (local_cz, row) in batch_slice.chunks_mut(params.size).enumerate() {
                        let cz = cz_base + local_cz;
                        let z = (orig64 + (cz as i64) * cell + half) as i32;
                        for (cx, slot) in row.iter_mut().enumerate() {
                            let x = (orig64 + (cx as i64) * cell + half) as i32;
                            *slot = drainage_cell(kind, seed, x, z, basins);
                        }
                    }
                } else {
                    let rows_per_worker = batch_rows.div_ceil(workers).max(1);
                    let stride = rows_per_worker * params.size;
                    std::thread::scope(|s| {
                        for (w_idx, w_slice) in batch_slice.chunks_mut(stride).enumerate() {
                            let w_cz_base = cz_base + w_idx * rows_per_worker;
                            s.spawn(move || {
                                for (local_cz, row) in w_slice.chunks_mut(params.size).enumerate() {
                                    let cz = w_cz_base + local_cz;
                                    let z = (orig64 + (cz as i64) * cell + half) as i32;
                                    for (cx, slot) in row.iter_mut().enumerate() {
                                        let x = (orig64 + (cx as i64) * cell + half) as i32;
                                        *slot = drainage_cell(kind, seed, x, z, basins);
                                    }
                                }
                            });
                        }
                    });
                }
                let done_rows = (cz_base + batch_rows).min(params.size);
                observer.report(BakeStage::DemSample, done_rows as u32, params.size as u32);
            }
            heights
        } else {
            observer.report(BakeStage::DemSample, 0, params.size as u32);
            let heights = sample_dem(kind, seed, params, orig, threads, basins);
            observer.report(BakeStage::DemSample, params.size as u32, params.size as u32);
            heights
        };

        if observer.is_cancelled() {
            return Err(BakeCancelled);
        }
        observer.report(BakeStage::PriorityFlood, 0, 1);
        let (raw, marine): (Vec<_>, Vec<_>) = raw_heights.into_iter().unzip();
        let heights = pack_heights(&raw, total);
        let flood = run_priority_flood(&heights, params.size, |i| marine[i]);
        observer.report(BakeStage::PriorityFlood, 1, 1);

        if observer.is_cancelled() {
            return Err(BakeCancelled);
        }
        observer.report(BakeStage::FlowAccumulation, 0, 1);
        let (direction, accumulation) = compute_flow_and_accumulation(
            &flood.filled,
            &flood.parent_dir,
            &flood.order,
            params.size,
        );
        observer.report(BakeStage::FlowAccumulation, 1, 1);

        Ok(Self {
            params,
            sea_level,
            heights,
            filled: flood.filled,
            direction,
            accumulation,
        })
    }

    /// Igual que [`HydroGrid::bake`], devolviendo también los milisegundos de cada fase.
    pub fn bake_timed(kind: WorldKind, seed: u32, params: GridParams) -> (Self, BakeTimings) {
        Self::bake_timed_with_threads(kind, seed, params, default_bake_threads())
    }

    /// Igual que [`HydroGrid::bake_timed`] fijando explícitamente el número de hilos.
    pub(crate) fn bake_timed_with_threads(
        kind: WorldKind,
        seed: u32,
        params: GridParams,
        threads: usize,
    ) -> (Self, BakeTimings) {
        let t_total = Instant::now();
        let (total, orig) = validate_params(params);
        let sea_level = kind.sea_level();

        let t_sample = Instant::now();
        let basins = BasinGrid::for_grid(kind, params, orig, seed, threads);
        let raw_heights = sample_dem(kind, seed, params, orig, threads, &basins);
        let sample_ms = t_sample.elapsed().as_secs_f64() * 1e3;

        let (raw, marine): (Vec<_>, Vec<_>) = raw_heights.into_iter().unzip();
        let heights = pack_heights(&raw, total);

        let t_flood = Instant::now();
        let flood = run_priority_flood(&heights, params.size, |i| marine[i]);
        let flood_ms = t_flood.elapsed().as_secs_f64() * 1e3;

        let t_flow = Instant::now();
        let (direction, accumulation) = compute_flow_and_accumulation(
            &flood.filled,
            &flood.parent_dir,
            &flood.order,
            params.size,
        );
        let flow_acc_ms = t_flow.elapsed().as_secs_f64() * 1e3;

        let grid = Self {
            params,
            sea_level,
            heights,
            filled: flood.filled,
            direction,
            accumulation,
        };
        let total_ms = t_total.elapsed().as_secs_f64() * 1e3;

        (
            grid,
            BakeTimings {
                sample_ms,
                flood_ms,
                flow_acc_ms,
                total_ms,
            },
        )
    }

    /// Hornea a partir de alturas ya dadas (fila mayor: `index = z * size + x`).
    ///
    /// Es la entrada principal de los tests con relieves sintéticos.
    pub fn from_heights(heights: Vec<i32>, params: GridParams, sea_level: i32) -> Self {
        let (total, _) = validate_params(params);
        let heights = pack_heights(&heights, total);
        let flood = run_priority_flood(&heights, params.size, |i| {
            i32::from(heights[i]) <= sea_level.saturating_sub(2)
        });
        let (direction, accumulation) = compute_flow_and_accumulation(
            &flood.filled,
            &flood.parent_dir,
            &flood.order,
            params.size,
        );
        Self {
            params,
            sea_level,
            heights,
            filled: flood.filled,
            direction,
            accumulation,
        }
    }

    /// Parámetros con los que se horneó la rejilla.
    pub fn params(&self) -> GridParams {
        self.params
    }

    /// Cota del nivel del mar usada para marcar sumideros.
    pub fn sea_level(&self) -> i32 {
        self.sea_level
    }

    pub(crate) fn heights_raw(&self) -> &[i16] {
        &self.heights
    }

    pub(crate) fn filled_raw(&self) -> &[i16] {
        &self.filled
    }

    pub(crate) fn direction_raw(&self) -> &[u8] {
        &self.direction
    }

    pub(crate) fn accumulation_raw(&self) -> &[u32] {
        &self.accumulation
    }

    /// Reconstruye y valida una [`HydroGrid`] a partir de sus arreglos sin re-ejecutar el flood.
    pub(crate) fn from_raw_parts(
        params: GridParams,
        sea_level: i32,
        heights: Vec<i16>,
        filled: Vec<i16>,
        direction: Vec<u8>,
        accumulation: Vec<u32>,
    ) -> Result<Self, &'static str> {
        let (total, _) = validate_params_checked(params)?;
        if heights.len() != total
            || filled.len() != total
            || direction.len() != total
            || accumulation.len() != total
        {
            return Err("longitud de arreglos inválida en HydroGrid");
        }
        let size = params.size;
        for cz in 0..size {
            let is_border_z = cz == 0 || cz + 1 == size;
            for cx in 0..size {
                let i = cz * size + cx;
                if filled[i] < heights[i] {
                    return Err("altura rellena menor que el terreno en HydroGrid");
                }
                if accumulation[i] == 0 {
                    return Err("acumulación nula en HydroGrid");
                }
                let dir = direction[i];
                let is_border = is_border_z || cx == 0 || cx + 1 == size;
                let submerged = i32::from(heights[i]) <= sea_level.saturating_sub(2);
                let valid = if dir == OUTLET {
                    is_border || submerged
                } else {
                    dir < 8 && !is_border
                };
                if !valid {
                    return Err("dirección D8 inválida en HydroGrid");
                }
            }
        }
        Ok(Self {
            params,
            sea_level,
            heights,
            filled,
            direction,
            accumulation,
        })
    }

    /// Coordenada de bloque `(x, z)` de la esquina mínima de la celda `(0, 0)`: `-(size * cell) / 2`.
    pub fn origin(&self) -> [i32; 2] {
        let span = (self.params.size as i64) * i64::from(self.params.cell);
        let orig = -(span / 2) as i32;
        [orig, orig]
    }

    /// Celda `(cx, cz)` que contiene el bloque `(x, z)`, o `None` si cae fuera de la rejilla.
    pub fn cell_of(&self, x: i32, z: i32) -> Option<[usize; 2]> {
        let span = (self.params.size as i64) * i64::from(self.params.cell);
        let orig = -(span / 2);
        let dx = i64::from(x) - orig;
        let dz = i64::from(z) - orig;
        if dx < 0 || dz < 0 || dx >= span || dz >= span {
            return None;
        }
        let cell = i64::from(self.params.cell);
        Some([(dx / cell) as usize, (dz / cell) as usize])
    }

    /// Bloque `(x, z)` del centro de una celda.
    pub fn center_of(&self, cx: usize, cz: usize) -> [i32; 2] {
        assert!(
            cx < self.params.size && cz < self.params.size,
            "celda ({cx}, {cz}) fuera de rejilla {}x{}",
            self.params.size,
            self.params.size
        );
        let span = (self.params.size as i64) * i64::from(self.params.cell);
        let orig = -(span / 2);
        let cell = i64::from(self.params.cell);
        let half = i64::from(self.params.cell / 2);
        let x = orig + (cx as i64) * cell + half;
        let z = orig + (cz as i64) * cell + half;
        [x as i32, z as i32]
    }

    #[inline]
    fn idx(&self, cx: usize, cz: usize) -> usize {
        assert!(
            cx < self.params.size && cz < self.params.size,
            "celda ({cx}, {cz}) fuera de rejilla {}x{}",
            self.params.size,
            self.params.size
        );
        cz * self.params.size + cx
    }

    /// Altura original del DEM en la celda `(cx, cz)`.
    pub fn height(&self, cx: usize, cz: usize) -> i32 {
        i32::from(self.heights[self.idx(cx, cz)])
    }

    /// Altura con depresiones rellenas (`>= height`) en la celda `(cx, cz)`.
    pub fn filled(&self, cx: usize, cz: usize) -> i32 {
        i32::from(self.filled[self.idx(cx, cz)])
    }

    /// Índice de flujo D8 (`0..=7`, orden de [`D8_NEIGHBORS`]) o [`OUTLET`].
    pub fn direction(&self, cx: usize, cz: usize) -> u8 {
        self.direction[self.idx(cx, cz)]
    }

    /// Celda aguas abajo de `(cx, cz)`, o `None` si es un `OUTLET`.
    pub fn downstream(&self, cx: usize, cz: usize) -> Option<[usize; 2]> {
        let dir = self.direction(cx, cz);
        if dir == OUTLET {
            return None;
        }
        let (dx, dz) = D8_NEIGHBORS[dir as usize];
        // Toda celda no sumidero es interior (`1..size-1`), por lo que la vecina cae dentro.
        let nx = (cx as isize + dx as isize) as usize;
        let nz = (cz as isize + dz as isize) as usize;
        Some([nx, nz])
    }

    /// Número de celdas que drenan por `(cx, cz)`, incluida ella misma (`>= 1`).
    pub fn accumulation(&self, cx: usize, cz: usize) -> u32 {
        self.accumulation[self.idx(cx, cz)]
    }

    /// Indica si el suelo está al menos dos bloques bajo el nivel del mar.
    pub fn is_sea(&self, cx: usize, cz: usize) -> bool {
        self.height(cx, cz) <= self.sea_level.saturating_sub(2)
    }

    /// Memoria aproximada en bytes de la rejilla (estructura + arreglos internos).
    pub fn byte_size(&self) -> usize {
        std::mem::size_of::<Self>()
            + self.heights.capacity() * std::mem::size_of::<i16>()
            + self.filled.capacity() * std::mem::size_of::<i16>()
            + self.direction.capacity() * std::mem::size_of::<u8>()
            + self.accumulation.capacity() * std::mem::size_of::<u32>()
    }

    /// Huella estable de todo el contenido (parámetros, nivel del mar, alturas, relleno,
    /// direcciones y acumulación), independiente de plataforma y endianness.
    pub fn hash(&self) -> u64 {
        const FNV_OFFSET: u64 = 0xCBF2_9CE4_8422_2325;
        const FNV_PRIME: u64 = 0x0000_0100_0000_01B3;

        #[inline(always)]
        fn mix_word(h: u64, word: u64) -> u64 {
            (h ^ word).wrapping_mul(FNV_PRIME)
        }

        let mut h = FNV_OFFSET;
        h = mix_word(h, u64::from(self.params.cell as u32));
        h = mix_word(h, self.params.size as u64);
        h = mix_word(h, u64::from(self.sea_level as u32));
        h = mix_word(h, self.heights.len() as u64);

        for chunk in self.heights.chunks(4) {
            let mut word = 0u64;
            for (k, &v) in chunk.iter().enumerate() {
                word |= u64::from(v as u16) << (k * 16);
            }
            h = mix_word(h, word);
        }
        for chunk in self.filled.chunks(4) {
            let mut word = 0u64;
            for (k, &v) in chunk.iter().enumerate() {
                word |= u64::from(v as u16) << (k * 16);
            }
            h = mix_word(h, word);
        }
        for chunk in self.direction.chunks(8) {
            let mut word = 0u64;
            for (k, &v) in chunk.iter().enumerate() {
                word |= u64::from(v) << (k * 8);
            }
            h = mix_word(h, word);
        }
        for chunk in self.accumulation.chunks(2) {
            let mut word = 0u64;
            for (k, &v) in chunk.iter().enumerate() {
                word |= u64::from(v) << (k * 32);
            }
            h = mix_word(h, word);
        }

        // Mezcla final SplitMix64 para asegurar avalancha uniforme en todos los bits.
        h ^= h >> 30;
        h = h.wrapping_mul(0xBF58_476D_1CE4_E5B9);
        h ^= h >> 27;
        h = h.wrapping_mul(0x94D0_49BB_1331_11EB);
        h ^ (h >> 31)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    /// LCG determinista de semilla fija para generar relieves sintéticos en pruebas.
    struct Lcg(u64);

    impl Lcg {
        fn new(seed: u64) -> Self {
            Self(seed ^ 0x9E37_79B9_7F4A_7C15)
        }

        fn next_u32(&mut self) -> u32 {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (self.0 >> 32) as u32
        }

        fn next_range(&mut self, low: i32, high_inclusive: i32) -> i32 {
            let span = (high_inclusive - low + 1) as u32;
            low + (self.next_u32() % span) as i32
        }
    }

    /// Comprueba las invariantes fundamentales (i)–(v) en toda la rejilla:
    /// (i) `filled >= height` y coherencia de sumideros;
    /// (ii) toda celda alcanza un `OUTLET` siguiendo `downstream` en `< size*size` pasos;
    /// (iii) `filled` nunca sube aguas abajo;
    /// (iv) la suma de acumulación de todos los `OUTLET` es exactamente `size*size`;
    /// (v) la acumulación coincide con un recálculo topológico independiente (Kahn por grado de entrada).
    fn assert_invariants(grid: &HydroGrid, check_independent_acc: bool) {
        assert_invariants_for(grid, check_independent_acc, |cx, cz| grid.is_sea(cx, cz));
    }

    fn assert_invariants_for(
        grid: &HydroGrid,
        check_independent_acc: bool,
        ocean: impl Fn(usize, usize) -> bool,
    ) {
        let size = grid.params().size;
        let total = size * size;
        let mut outlet_acc_sum: u64 = 0;

        for cz in 0..size {
            for cx in 0..size {
                let h = grid.height(cx, cz);
                let f = grid.filled(cx, cz);
                let dir = grid.direction(cx, cz);
                let is_border = cx == 0 || cz == 0 || cx + 1 == size || cz + 1 == size;

                // (i) filled >= height y todo borde o mar es OUTLET con filled == height.
                assert!(f >= h, "celda ({cx},{cz}) tiene filled={f} < height={h}");
                if is_border || ocean(cx, cz) {
                    assert_eq!(dir, OUTLET, "sumidero esperado en ({cx},{cz})");
                    assert_eq!(grid.downstream(cx, cz), None);
                    assert_eq!(f, h, "sumidero ({cx},{cz}) no debe rellenarse");
                    outlet_acc_sum += u64::from(grid.accumulation(cx, cz));
                } else {
                    assert!(
                        dir < 8,
                        "celda interior ({cx},{cz}) sin salida válida: dir={dir}"
                    );
                    assert!(grid.downstream(cx, cz).is_some());
                }

                // (ii) y (iii) Camino completo aguas abajo hasta OUTLET en < total pasos,
                // sin subidas de `filled`.
                let mut cur = [cx, cz];
                let mut steps = 0usize;
                while let Some(next) = grid.downstream(cur[0], cur[1]) {
                    assert!(
                        grid.filled(next[0], next[1]) <= grid.filled(cur[0], cur[1]),
                        "filled subió de ({},{})={} a ({},{})={}",
                        cur[0],
                        cur[1],
                        grid.filled(cur[0], cur[1]),
                        next[0],
                        next[1],
                        grid.filled(next[0], next[1])
                    );
                    assert!(
                        grid.accumulation(next[0], next[1]) > grid.accumulation(cur[0], cur[1]),
                        "la acumulación no creció aguas abajo en ({},{}) -> ({},{})",
                        cur[0],
                        cur[1],
                        next[0],
                        next[1]
                    );
                    cur = next;
                    steps += 1;
                    assert!(
                        steps < total,
                        "posible ciclo: desde ({cx},{cz}) no llegó a OUTLET en {total} pasos"
                    );
                }
                assert_eq!(grid.direction(cur[0], cur[1]), OUTLET);
            }
        }

        // (iv) Conservación de área en los sumideros.
        assert_eq!(
            outlet_acc_sum, total as u64,
            "suma de acumulación en OUTLET ({outlet_acc_sum}) != total ({total})"
        );

        // (v) Recálculo independiente mediante orden topológico de Kahn.
        if check_independent_acc {
            let mut indegree = vec![0u32; total];
            for cz in 0..size {
                for cx in 0..size {
                    if let Some([nx, nz]) = grid.downstream(cx, cz) {
                        indegree[nz * size + nx] += 1;
                    }
                }
            }
            let mut queue = VecDeque::new();
            for (idx, &deg) in indegree.iter().enumerate() {
                if deg == 0 {
                    queue.push_back(idx);
                }
            }
            let mut expected = vec![1u32; total];
            let mut visited = 0usize;
            while let Some(idx) = queue.pop_front() {
                visited += 1;
                let cx = idx % size;
                let cz = idx / size;
                if let Some([nx, nz]) = grid.downstream(cx, cz) {
                    let down = nz * size + nx;
                    expected[down] += expected[idx];
                    indegree[down] -= 1;
                    if indegree[down] == 0 {
                        queue.push_back(down);
                    }
                }
            }
            assert_eq!(visited, total, "Kahn detectó un ciclo en el grafo");
            for cz in 0..size {
                for cx in 0..size {
                    let idx = cz * size + cx;
                    assert_eq!(
                        grid.accumulation(cx, cz),
                        expected[idx],
                        "acumulación incorrecta en ({cx},{cz})"
                    );
                }
            }
        }
    }

    #[test]
    fn a_cono_o_isla_drena_hacia_fuera() {
        let size = 32;
        let params = GridParams { cell: 16, size };
        let mut heights = Vec::with_capacity(size * size);
        for cz in 0..size {
            for cx in 0..size {
                let dx = cx as i32 - 16;
                let dz = cz as i32 - 16;
                heights.push(80 - (dx * dx + dz * dz) / 2);
            }
        }
        let grid = HydroGrid::from_heights(heights, params, 10);
        assert_invariants(&grid, true);

        let mut interior_land = 0usize;
        for cz in 1..size - 1 {
            for cx in 1..size - 1 {
                if !grid.is_sea(cx, cz) {
                    interior_land += 1;
                    assert_ne!(
                        grid.direction(cx, cz),
                        OUTLET,
                        "tierra interior ({cx},{cz}) no debe ser OUTLET"
                    );
                    assert_eq!(
                        grid.filled(cx, cz),
                        grid.height(cx, cz),
                        "un cono no debe rellenar depresiones en ({cx},{cz})"
                    );
                }
            }
        }
        assert!(interior_land > 100);

        // Desde la cima (16, 16) debe llegar al mar.
        let mut cur = [16, 16];
        while let Some(next) = grid.downstream(cur[0], cur[1]) {
            cur = next;
        }
        assert!(grid.is_sea(cur[0], cur[1]));

        // También sin mar (solo sumideros en el borde): ninguna celda interior es OUTLET.
        let dry_grid = HydroGrid::from_heights(
            (0..size * size)
                .map(|i| {
                    let cx = (i % size) as i32 - 16;
                    let cz = (i / size) as i32 - 16;
                    100 - (cx * cx + cz * cz)
                })
                .collect(),
            params,
            -1000,
        );
        assert_invariants(&dry_grid, true);
        for cz in 1..size - 1 {
            for cx in 1..size - 1 {
                assert_ne!(dry_grid.direction(cx, cz), OUTLET);
            }
        }
    }

    #[test]
    fn b_plano_inclinado_es_monotono_y_desempata_bien() {
        let size = 32;
        let params = GridParams { cell: 32, size };

        // 1) Pendiente cardinal hacia el este (+X, índice D8 = 0).
        let mut east_heights = Vec::with_capacity(size * size);
        for _cz in 0..size {
            for cx in 0..size {
                east_heights.push(200 - cx as i32 * 2);
            }
        }
        let east_grid = HydroGrid::from_heights(east_heights, params, -100);
        assert_invariants(&east_grid, true);
        for cz in 1..size - 1 {
            for cx in 1..size - 1 {
                assert_eq!(
                    east_grid.direction(cx, cz),
                    0,
                    "({cx},{cz}) debe ir al este"
                );
                assert_eq!(east_grid.accumulation(cx, cz), cx as u32);
            }
        }

        // 2) Pendiente diagonal hacia el sureste (+X,+Z, índice D8 = 1):
        // caída recta = 3*7 = 21, caída diagonal = 6*5 = 30 -> gana SE.
        let mut se_heights = Vec::with_capacity(size * size);
        for cz in 0..size {
            for cx in 0..size {
                se_heights.push(400 - cx as i32 * 3 - cz as i32 * 3);
            }
        }
        let se_grid = HydroGrid::from_heights(se_heights, params, -100);
        assert_invariants(&se_grid, true);
        for cz in 1..size - 1 {
            for cx in 1..size - 1 {
                assert_eq!(
                    se_grid.direction(cx, cz),
                    1,
                    "({cx},{cz}) debe ir al sureste"
                );
            }
        }

        // 3) Empate exacto entre recta (5*7 = 35) y diagonal ((5+2)*5 = 35):
        // debe ganar el menor índice D8 (este = 0 frente a sureste = 1).
        let mut tie_heights = Vec::with_capacity(size * size);
        for cz in 0..size {
            for cx in 0..size {
                tie_heights.push(500 - cx as i32 * 5 - cz as i32 * 2);
            }
        }
        let tie_grid = HydroGrid::from_heights(tie_heights, params, -100);
        assert_invariants(&tie_grid, true);
        for cz in 1..size - 1 {
            for cx in 1..size - 1 {
                assert_eq!(
                    tie_grid.direction(cx, cz),
                    0,
                    "empate 35 vs 35 debe elegir índice 0"
                );
            }
        }
    }

    #[test]
    fn c_hoya_cerrada_rellena_hasta_cota_de_desborde_exacta() {
        let size = 32;
        let params = GridParams { cell: 64, size };
        let mut heights = vec![20i32; size * size];
        for cz in 0..size {
            for cx in 0..size {
                let dx = (cx as i32 - 16).abs();
                let dz = (cz as i32 - 16).abs();
                let chebyshev = dx.max(dz);
                if chebyshev == 6 {
                    // Muralla cerrada a 100 salvo dos collados: (16, 10) a 65 y (22, 16) a 80.
                    heights[cz * size + cx] = if cx == 16 && cz == 10 {
                        65
                    } else if cx == 22 && cz == 16 {
                        80
                    } else {
                        100
                    };
                } else if chebyshev <= 5 {
                    // Cuenco con fondo en (16, 16) = 30 y paredes hasta 50 (< 65).
                    heights[cz * size + cx] = 30 + (dx + dz) * 2;
                }
            }
        }

        let grid = HydroGrid::from_heights(heights, params, 0);
        assert_invariants(&grid, true);

        // Toda celda interior del cuenco debe quedar rellenada exactamente a la cota 65.
        for cz in 11..=21 {
            for cx in 11..=21 {
                assert_eq!(
                    grid.filled(cx, cz),
                    65,
                    "la hoya en ({cx},{cz}) debe rellenarse hasta 65"
                );
            }
        }
        // La muralla y el collado alto conservan su cota original.
        assert_eq!(grid.filled(16, 10), 65);
        assert_eq!(grid.filled(22, 16), 80);
        assert_eq!(grid.filled(10, 10), 100);

        // Desde el fondo (16, 16), siguiendo downstream, debe cruzar por el collado (16, 10)
        // hasta salir a un OUTLET.
        let mut cur = [16, 16];
        let mut crossed_spillway = false;
        while let Some(next) = grid.downstream(cur[0], cur[1]) {
            if next == [16, 10] {
                crossed_spillway = true;
            }
            cur = next;
        }
        assert!(
            crossed_spillway,
            "el desagüe del fondo no salió por el collado más bajo (16,10)"
        );
        assert_eq!(grid.direction(cur[0], cur[1]), OUTLET);
    }

    #[test]
    fn d_meseta_totalmente_plana_drena_sin_ciclos() {
        let size = 32;
        let params = GridParams { cell: 64, size };
        let heights = vec![100i32; size * size];
        let grid = HydroGrid::from_heights(heights, params, 0);
        assert_invariants(&grid, true);

        for cz in 1..size - 1 {
            for cx in 1..size - 1 {
                assert_eq!(grid.filled(cx, cz), 100);
                assert!(grid.direction(cx, cz) < 8);
            }
        }

        // Meseta plana rodeada de muralla salvo una única brecha al norte.
        let mut walled = vec![10i32; size * size];
        for cz in 1..size - 1 {
            for cx in 1..size - 1 {
                let d = (cx as i32 - 16).abs().max((cz as i32 - 16).abs());
                if d == 7 {
                    walled[cz * size + cx] = if cx == 16 && cz == 9 { 100 } else { 150 };
                } else if d < 7 {
                    walled[cz * size + cx] = 100;
                }
            }
        }
        let walled_grid = HydroGrid::from_heights(walled, params, 0);
        assert_invariants(&walled_grid, true);
        // Todas las 13x13 = 169 celdas del interior deben salir por la brecha (16, 9).
        assert!(walled_grid.accumulation(16, 9) >= 169);
    }

    #[test]
    fn e_propiedades_sobre_relieves_pseudoaleatorios() {
        let configs = [
            (0xA11C_E001u64, 48usize, 30i32, 0i32, 200i32, 64i32),
            (0xBEEF_0002u64, 48usize, -20i32, -50i32, 150i32, 32i32),
            (0xCAFE_0003u64, 32usize, i32::MIN, 10i32, 90i32, 64i32),
            (0xD00D_0004u64, 32usize, 150i32, 0i32, 220i32, 15i32),
        ];
        for &(seed, size, sea_level, low, high, cell) in &configs {
            let mut rng = Lcg::new(seed);
            let mut heights = Vec::with_capacity(size * size);
            for cz in 0..size {
                for cx in 0..size {
                    // Combina hoyas profundas locales con ruido puro para forzar lagos y empates.
                    let noise = rng.next_range(low, high);
                    let basin = if (cx / 6 + cz / 6) % 2 == 0 { -25 } else { 0 };
                    heights.push(noise + basin);
                }
            }
            let grid = HydroGrid::from_heights(heights, GridParams { cell, size }, sea_level);
            assert_invariants(&grid, true);
        }
    }

    #[test]
    fn f_determinismo_entre_corridas_y_entre_hilos() {
        let params = GridParams { cell: 64, size: 64 };
        let g1 = HydroGrid::bake(WorldKind::VerticalBiomes, 20261027, params);
        let g2 = HydroGrid::bake(WorldKind::VerticalBiomes, 20261027, params);
        assert_eq!(g1.hash(), g2.hash());

        let handle = std::thread::spawn(move || {
            HydroGrid::bake(WorldKind::VerticalBiomes, 20261027, params)
        });
        let g3 = handle.join().expect("el hilo auxiliar terminó con pánico");
        assert_eq!(g1.hash(), g3.hash());

        // Cualquier cambio de altura, nivel del mar o parámetros cambia la huella.
        let h_a = vec![50i32; 16 * 16];
        let mut h_b = h_a.clone();
        h_b[5 * 16 + 7] = 51;
        let ga = HydroGrid::from_heights(h_a.clone(), GridParams { cell: 64, size: 16 }, 0);
        let gb = HydroGrid::from_heights(h_b, GridParams { cell: 64, size: 16 }, 0);
        let gc = HydroGrid::from_heights(h_a.clone(), GridParams { cell: 64, size: 16 }, 1);
        let gd = HydroGrid::from_heights(h_a, GridParams { cell: 32, size: 16 }, 0);
        assert_ne!(ga.hash(), gb.hash());
        assert_ne!(ga.hash(), gc.hash());
        assert_ne!(ga.hash(), gd.hash());

        // Rejillas mínimas (1x1, 2x2 y 3x3) mantienen todas las invariantes sin desbordar.
        for size in [1usize, 2, 3] {
            let mut h = vec![20i32; size * size];
            if size == 3 {
                h[4] = 50;
            }
            let tiny = HydroGrid::from_heights(h, GridParams { cell: 64, size }, 0);
            assert_invariants(&tiny, true);
        }
    }

    #[test]
    fn g_mundo_real_vertical_biomes_forma_red_de_drenaje() {
        let params = GridParams {
            cell: 64,
            size: 128,
        };
        let grid = HydroGrid::bake(WorldKind::VerticalBiomes, 20261027, params);
        assert_invariants_for(&grid, true, |cx, cz| {
            grid.is_sea(cx, cz)
                && surface_biome_at(WorldKind::VerticalBiomes, 20261027, grid.center_of(cx, cz))
                    == Some(WorldBiome::Classic(BiomeId::Ocean))
        });

        let mut max_acc = 0u32;
        for cz in 0..params.size {
            for cx in 0..params.size {
                max_acc = max_acc.max(grid.accumulation(cx, cz));
            }
        }
        assert!(
            max_acc >= 64,
            "se esperaba una red de drenaje con acumulación >= 64, max_acc={max_acc}"
        );
    }

    #[test]
    fn h_coordenadas_origen_centro_y_celda_son_coherentes() {
        let grid = HydroGrid::from_heights(vec![50i32; 8 * 8], GridParams { cell: 64, size: 8 }, 0);
        assert_eq!(grid.origin(), [-256, -256]);
        assert_eq!(grid.center_of(0, 0), [-224, -224]);
        assert_eq!(grid.center_of(4, 4), [32, 32]);
        assert_eq!(grid.cell_of(-256, -256), Some([0, 0]));
        assert_eq!(grid.cell_of(-193, -256), Some([0, 0]));
        assert_eq!(grid.cell_of(-192, -256), Some([1, 0]));
        assert_eq!(grid.cell_of(-1, -1), Some([3, 3]));
        assert_eq!(grid.cell_of(0, 0), Some([4, 4]));
        assert_eq!(grid.cell_of(255, 255), Some([7, 7]));
        assert_eq!(grid.cell_of(-257, 0), None);
        assert_eq!(grid.cell_of(0, -257), None);
        assert_eq!(grid.cell_of(256, 0), None);
        assert_eq!(grid.cell_of(0, 256), None);
        assert_eq!(grid.cell_of(i32::MIN, i32::MIN), None);
        assert_eq!(grid.cell_of(i32::MAX, i32::MAX), None);

        // Coherencia con tamaño de celda impar y size impar.
        let odd_grid =
            HydroGrid::from_heights(vec![10i32; 5 * 5], GridParams { cell: 15, size: 5 }, 0);
        for cz in 0..5 {
            for cx in 0..5 {
                let c = odd_grid.center_of(cx, cz);
                assert_eq!(odd_grid.cell_of(c[0], c[1]), Some([cx, cz]));
            }
        }

        // `bake` muestrea exactamente `surface_height` en `center_of(cx, cz)`.
        let world_grid = HydroGrid::bake(
            WorldKind::VerticalBiomes,
            20261027,
            GridParams { cell: 64, size: 16 },
        );
        for cz in [0usize, 5, 8, 15] {
            for cx in [0usize, 3, 11, 15] {
                let [x, z] = world_grid.center_of(cx, cz);
                assert_eq!(
                    world_grid.height(cx, cz),
                    surface_height(WorldKind::VerticalBiomes, x, z, 20261027)
                );
            }
        }
    }

    #[test]
    fn i_muestreo_paralelo_coincide_con_monohilo() {
        let params = GridParams { cell: 64, size: 64 };
        let g1 = HydroGrid::bake_with_threads(WorldKind::VerticalBiomes, 20261027, params, 1);
        let g4 = HydroGrid::bake_with_threads(WorldKind::VerticalBiomes, 20261027, params, 4);
        let g7 = HydroGrid::bake_with_threads(WorldKind::VerticalBiomes, 20261027, params, 7);
        assert_eq!(g1.hash(), g4.hash());
        assert_eq!(g1.hash(), g7.hash());
        assert_eq!(g1.heights, g4.heights);
    }
}
