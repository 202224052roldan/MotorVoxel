//! Simulación local del agua (F9 adelantada, autómata celular sobre frente activo).
//!
//! El estado volátil del agua **no** va en el id de bloque ([ADR-001] §4-bis): vive en una capa
//! `u8` por sección que solo existe donde algo tocó el agua. El agua generada (`WATER` en el
//! terreno) se interpreta como **fuente** sin copiarla, así que un océano en reposo cuesta
//! 0 bytes y 0 ms por paso.
//!
//! Byte de celda: bits 0-2 nivel (0 = sin agua, 7 = lleno), bit 3 cayendo, bit 4 fuente.
//!
//! El paso es **Jacobi**: todas las celdas activas se evalúan contra el estado anterior y luego
//! se aplican los cambios, así que el resultado no depende del orden de evaluación. Aun así el
//! frente activo se ordena por `(y, z, x)` para que el recorte por presupuesto sea determinista.
//!
//! [ADR-001]: ../../../docs/decisiones.md

use crate::fasthash::FastMap as HashMap;
use crate::save::{SaveError, WaterSection};
use std::collections::{BTreeMap, BTreeSet};

use crate::boxels::is_solid;
use crate::cell_key::{pack, unpack};
use crate::{BlockId, SEC, SEC_VOLUME, WATER};

/// Máscara del nivel (0..=7).
pub const LEVEL_MASK: u8 = 0b0000_0111;
/// Bit de agua que cae.
pub const FALLING: u8 = 0b0000_1000;
/// Bit de fuente (no se agota).
pub const SOURCE: u8 = 0b0001_0000;
/// Nivel máximo.
pub const MAX_LEVEL: u8 = 7;
/// Periodo de flujo de los guardados anteriores (5 ticks): sus restos del reloj llegan hasta 4.
/// También es el periodo máximo que admite [`FluidProps`], para que el resto guardado quepa
/// siempre en el rango que valida el almacén de partidas.
pub const LEGACY_FLOW_PERIOD_TICKS: u32 = 5;

/// Propiedades físicas de un líquido que simula [`WaterSim`].
///
/// Hoy solo lleva la viscosidad (`flow_period_ticks`); el nombre deja sitio para más
/// propiedades de un líquido (lava, etc.) sin cambiar la API.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FluidProps {
    flow_period_ticks: u32,
}

impl FluidProps {
    /// Agua: avanza un bloque por tick (20 bloques/s a 20 Hz).
    ///
    /// Criterio 3 de ADR-001 §4: romper la orilla de un río debe estabilizarse en menos de 40
    /// ticks. En el peor caso medido (río 10 del test `t02`, con varias terrazas) la cadena de
    /// dependencias son 33-37 pasos Jacobi seguidos, así que solo un paso por tick cabe en el
    /// límite; con periodo 2 ese caso tarda 66 ticks y con 3, 99. Con el periodo antiguo (5)
    /// eran 210.
    pub const WATER: Self = Self {
        flow_period_ticks: 1,
    };

    /// Líquido que avanza un bloque cada `flow_period_ticks` ticks de 20 Hz. Se acota a
    /// `1..=`[`LEGACY_FLOW_PERIOD_TICKS`].
    pub const fn new(flow_period_ticks: u32) -> Self {
        let period = if flow_period_ticks < 1 {
            1
        } else if flow_period_ticks > LEGACY_FLOW_PERIOD_TICKS {
            LEGACY_FLOW_PERIOD_TICKS
        } else {
            flow_period_ticks
        };
        Self {
            flow_period_ticks: period,
        }
    }

    /// Cada cuántos ticks avanza el líquido un bloque: 1 es lo más rápido (viscosidad mínima);
    /// valores mayores lo hacen más lento y espeso.
    pub const fn flow_period_ticks(self) -> u32 {
        self.flow_period_ticks
    }
}

/// Presupuesto por defecto de celdas evaluadas por paso (spec-agua §7).
pub const DEFAULT_STEP_CAP: usize = 32_768;
/// Tope por paso que usa el juego: el despertar masivo de un río se reparte en tandas de este
/// tamaño en vez de evaluarse en un solo tick (spec-agua §7; rios-plan §C.3, Bloque 1).
///
/// Una rotura de orilla activa 22–181 celdas, muy por debajo, así que no añade latencia; el
/// frente se recorta en orden `(y, z, x)` y Jacobi converge al mismo punto fijo con cualquier
/// tope (`el_tope_recorta_de_forma_determinista_y_termina_convergiendo`).
pub const FRAME_STEP_CAP: usize = 4_096;
/// Alcance en bloques de la búsqueda de pendiente.
const SLOPE_RANGE: u8 = 4;

/// Lectura del terreno que necesita la simulación. Las celdas fuera de los datos cargados
/// deben devolver un bloque sólido para que el agua no se escape del mundo.
pub trait WaterTerrain {
    fn block(&self, x: i32, y: i32, z: i32) -> BlockId;
}

/// El agua generada es el material `WATER` con cualquier estado (el estado del id no cambia
/// que sea agua; el nivel vive en la capa de la simulación).
#[inline]
fn is_water(block: BlockId) -> bool {
    crate::material_of(block) == crate::material_of(WATER)
}

#[inline]
fn level_of(cell: u8) -> u8 {
    cell & LEVEL_MASK
}

#[inline]
fn has_water(cell: u8) -> bool {
    level_of(cell) > 0 || cell & SOURCE != 0
}

/// Nivel de la celda que cae bajo `above`: una fuente la alimenta a tope; el agua que fluye
/// transmite el suyo, así que no recupera energía al bajar un escalón.
#[inline]
fn falling_level(above: u8) -> u8 {
    if above & SOURCE != 0 {
        MAX_LEVEL
    } else {
        level_of(above)
    }
}

#[inline]
fn is_free(block: BlockId) -> bool {
    !is_solid(block)
}

#[inline]
fn section_key(x: i32, y: i32, z: i32) -> [i32; 3] {
    [
        x.div_euclid(SEC as i32),
        y.div_euclid(SEC as i32),
        z.div_euclid(SEC as i32),
    ]
}

#[inline]
fn cell_index(x: i32, y: i32, z: i32) -> usize {
    let m = SEC as i32 - 1;
    crate::idx((x & m) as usize, (y & m) as usize, (z & m) as usize)
}

mod capture;
pub use capture::WaterSaveCache;

const HORIZONTAL: [(i32, i32); 4] = [(1, 0), (-1, 0), (0, 1), (0, -1)];

struct Layer {
    cells: Box<[u8; SEC_VOLUME]>,
    count: u32,
}

/// Contadores del último paso, para métricas y pruebas.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WaterStats {
    /// Celdas evaluadas.
    pub evaluated: u32,
    /// Celdas que cambiaron de valor.
    pub changed: u32,
    /// Celdas activas que quedaron para el paso siguiente (incluye las recortadas por el tope).
    pub pending: u32,
}

/// Buffers de trabajo de `WaterSim::step_in`: se vacían con `clear()` y conservan su
/// capacidad entre pasos para no realocar en cada uno. No son estado de la simulación.
#[derive(Default)]
struct StepScratch {
    /// Celdas del frente que pertenecen a secciones no residentes (siguen dormidas).
    sleeping: Vec<u64>,
    /// Cambios calculados contra el estado anterior (Jacobi), aplicados al final.
    changes: Vec<(u64, u8)>,
    /// Frente del paso siguiente.
    next: Vec<u64>,
    /// Caché de máscaras de pendiente, válida solo dentro de un paso.
    slope_cache: HashMap<u64, u8>,
}

/// Simulación de agua con capa dispersa por sección.
pub struct WaterSim {
    layers: HashMap<[i32; 3], Layer>,
    /// Frente activo del próximo paso, sin ordenar ni deduplicar hasta usarlo.
    active: Vec<u64>,
    dirty: BTreeSet<[i32; 3]>,
    /// Guardado y malla se drenan a ritmos distintos.
    save_dirty: BTreeSet<[i32; 3]>,
    captured_active: BTreeMap<[i32; 3], Vec<u16>>,
    ticks: u64,
    tick_remainder: u32,
    fluid: FluidProps,
    cap: usize,
    stats: WaterStats,
    scratch: StepScratch,
    /// F9 criterio 4: registro opt-in de celdas cuya presencia de agua cambió (`0 <-> >0`).
    /// Apagado por defecto para no acumular memoria en usos aislados sin consumidor.
    track_presence: bool,
    presence_changes: Vec<[i32; 3]>,
}

impl Default for WaterSim {
    fn default() -> Self {
        Self::new()
    }
}

impl WaterSim {
    pub fn new() -> Self {
        Self::with_cap(DEFAULT_STEP_CAP)
    }

    pub fn with_cap(cap: usize) -> Self {
        Self::with_fluid(cap, FluidProps::WATER)
    }

    /// Simulación de un líquido con propiedades propias (viscosidad) y tope por paso.
    pub fn with_fluid(cap: usize, fluid: FluidProps) -> Self {
        Self {
            layers: HashMap::default(),
            active: Vec::new(),
            dirty: BTreeSet::new(),
            save_dirty: BTreeSet::new(),
            captured_active: BTreeMap::new(),
            ticks: 0,
            tick_remainder: 0,
            fluid,
            cap: cap.max(1),
            stats: WaterStats::default(),
            scratch: StepScratch::default(),
            track_presence: false,
            presence_changes: Vec::new(),
        }
    }

    /// Activa el registro local de celdas cuya presencia de agua cambia (`0 <-> >0`).
    ///
    /// El consumidor debe drenar periódicamente con [`Self::take_presence_changes`].
    pub fn enable_presence_tracking(&mut self) {
        self.track_presence = true;
    }

    /// Drena las celdas cuya presencia de agua cambió desde la última llamada, ordenadas y sin
    /// duplicados. Vacío si no hubo cambios o el seguimiento no está activo.
    pub fn take_presence_changes(&mut self) -> Vec<[i32; 3]> {
        if self.presence_changes.is_empty() {
            return Vec::new();
        }
        let mut out = std::mem::take(&mut self.presence_changes);
        out.sort_unstable();
        out.dedup();
        out
    }

    /// Ticks de 20 Hz consumidos por [`advance`](Self::advance).
    pub fn ticks(&self) -> u64 {
        self.ticks
    }

    pub fn stats(&self) -> WaterStats {
        self.stats
    }

    /// ¿Hay celdas por evaluar? Con `false` el coste de la simulación es cero.
    pub fn is_active(&self) -> bool {
        !self.active.is_empty()
    }

    /// Secciones con capa materializada.
    pub fn layer_count(&self) -> usize {
        self.layers.len()
    }

    /// Bytes lógicos de las capas materializadas (no es VRAM ni memoria del proceso).
    pub fn layer_bytes(&self) -> usize {
        self.layers.len() * SEC_VOLUME
    }

    /// Bytes de la capa materializada de una sección, si existe (0 = sin override).
    pub fn layer(&self, key: [i32; 3]) -> Option<&[u8]> {
        self.layers.get(&key).map(|layer| &layer.cells[..])
    }

    /// Resto global del reloj del agua, congelado cuando no hay trabajo cargado.
    pub fn tick_remainder(&self) -> u32 {
        self.tick_remainder
    }

    /// Valida el resto contra el periodo del líquido y acepta también los restos de guardados
    /// con el periodo antiguo ([`LEGACY_FLOW_PERIOD_TICKS`]), que se reducen módulo el periodo
    /// actual.
    pub fn set_tick_remainder(&mut self, remainder: u32) -> Result<(), SaveError> {
        let period = self.fluid.flow_period_ticks;
        if remainder >= period.max(LEGACY_FLOW_PERIOD_TICKS) {
            return Err(SaveError::Corrupt("resto del agua inválido"));
        }
        self.tick_remainder = remainder.checked_rem(period).unwrap_or(0);
        Ok(())
    }

    /// Exporta capas y frente canónicos. El agua generada quieta no crea entradas.
    pub fn export_sections(&self) -> BTreeMap<[i32; 3], WaterSection> {
        let mut cells = BTreeMap::<[i32; 3], Vec<(u16, u8)>>::new();
        let mut layer_keys: Vec<_> = self.layers.keys().copied().collect();
        layer_keys.sort_unstable();
        for key in layer_keys {
            let layer = &self.layers[&key];
            cells.insert(
                key,
                layer
                    .cells
                    .iter()
                    .enumerate()
                    .filter_map(|(i, &byte)| (byte != 0).then_some((i as u16, byte)))
                    .collect(),
            );
        }
        let mut active = BTreeMap::<[i32; 3], BTreeSet<u16>>::new();
        for &key in &self.active {
            let (x, y, z) = unpack(key);
            active
                .entry(section_key(x, y, z))
                .or_default()
                .insert(cell_index(x, y, z) as u16);
        }
        let keys: BTreeSet<_> = cells.keys().chain(active.keys()).copied().collect();
        keys.into_iter()
            .map(|key| {
                // Son índices de la rejilla y bytes producidos por write: válidos por construcción.
                let section = WaterSection::new(
                    cells.remove(&key).unwrap_or_default(),
                    active
                        .remove(&key)
                        .unwrap_or_default()
                        .into_iter()
                        .collect(),
                )
                .expect("agua interna válida");
                (key, section)
            })
            .collect()
    }

    /// Captura solo las secciones que cambiaron desde la última llamada. Una sección
    /// vacía es una baja explícita. El llamante conserva el lote hasta recibir su acuse.
    pub fn take_save_sections(&mut self) -> BTreeMap<[i32; 3], WaterSection> {
        // El frente se indexa solo al guardar: ningún árbol se actualiza dentro del paso.
        let mut active = BTreeMap::<[i32; 3], Vec<u16>>::new();
        for &key in &self.active {
            let (x, y, z) = unpack(key);
            active
                .entry(section_key(x, y, z))
                .or_default()
                .push(cell_index(x, y, z) as u16);
        }
        for indices in active.values_mut() {
            indices.sort_unstable();
            indices.dedup();
        }
        for (key, indices) in &active {
            if self.captured_active.get(key) != Some(indices) {
                self.save_dirty.insert(*key);
            }
        }
        for key in self.captured_active.keys() {
            if !active.contains_key(key) {
                self.save_dirty.insert(*key);
            }
        }
        self.captured_active = active;
        std::mem::take(&mut self.save_dirty)
            .into_iter()
            .map(|key| {
                let cells = self
                    .layers
                    .get(&key)
                    .map(|layer| {
                        layer
                            .cells
                            .iter()
                            .enumerate()
                            .filter_map(|(index, &byte)| {
                                (byte != 0).then_some((index as u16, byte))
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let active = self.captured_active.get(&key).cloned().unwrap_or_default();
                // Solo índices y bytes internos ya validados, como en la captura completa.
                (
                    key,
                    WaterSection::new(cells, active).expect("agua interna válida"),
                )
            })
            .collect()
    }

    /// Reintenta un lote rechazado o perdido leyendo el estado actual, nunca el viejo.
    pub fn retry_save_sections(&mut self, keys: impl IntoIterator<Item = [i32; 3]>) {
        self.save_dirty.extend(keys);
    }

    /// Sustituye la capa y añade el frente, conservando activaciones de vecinas.
    /// Valida coordenadas antes de modificar nada.
    pub fn import_section(
        &mut self,
        key: [i32; 3],
        section: &WaterSection,
    ) -> Result<(), SaveError> {
        // pack usa 21 bits por eje: no se admiten coordenadas que sufran alias.
        if key.iter().any(|&v| !(-32768..32768).contains(&v)) {
            return Err(SaveError::Corrupt("sección fuera del rango del agua"));
        }
        if let Some(old) = self.layers.remove(&key) {
            if self.track_presence {
                for (index, &byte) in old.cells.iter().enumerate() {
                    if has_water(byte) {
                        let (x, y, z) = water_position(key, index as u16);
                        self.presence_changes.push([x, y, z]);
                    }
                }
            }
        }
        for &(index, byte) in section.cells() {
            let (x, y, z) = water_position(key, index);
            self.write(x, y, z, byte);
        }
        for &index in section.active() {
            let (x, y, z) = water_position(key, index);
            self.active.push(pack(x, y, z));
        }
        self.dirty.insert(key);
        self.save_dirty.insert(key);
        Ok(())
    }

    /// Hay trabajo en alguna sección residente; el frente descargado queda congelado.
    pub fn is_active_in(&self, resident: impl Fn([i32; 3]) -> bool) -> bool {
        self.active.iter().any(|&key| {
            let (x, y, z) = unpack(key);
            resident(section_key(x, y, z))
        })
    }

    /// Valor efectivo de una celda: capa si existe, fuente si el terreno generó agua, o 0.
    pub fn cell<T: WaterTerrain>(&self, terrain: &T, x: i32, y: i32, z: i32) -> u8 {
        if let Some(layer) = self.layers.get(&section_key(x, y, z)) {
            let byte = layer.cells[cell_index(x, y, z)];
            if byte != 0 {
                return byte;
            }
        }
        if is_water(terrain.block(x, y, z)) {
            SOURCE | MAX_LEVEL
        } else {
            0
        }
    }

    /// Vierte una fuente (cubo de agua) y activa el frente.
    pub fn place_source<T: WaterTerrain>(&mut self, terrain: &T, x: i32, y: i32, z: i32) {
        if !is_free(terrain.block(x, y, z)) {
            return;
        }
        self.write(x, y, z, SOURCE | MAX_LEVEL);
        self.touch(x, y, z);
    }

    /// Avisa de que el terreno cambió en una celda (bloque puesto o roto): reactiva el entorno.
    pub fn terrain_changed<T: WaterTerrain>(&mut self, terrain: &T, x: i32, y: i32, z: i32) {
        // Un bloque sólido ahoga el agua de su celda.
        if !is_free(terrain.block(x, y, z)) {
            self.write(x, y, z, 0);
        }
        self.touch(x, y, z);
    }

    /// Reactiva una celda y sus seis vecinas.
    pub fn touch(&mut self, x: i32, y: i32, z: i32) {
        self.active.push(pack(x, y, z));
        for (dx, dy, dz) in [
            (1, 0, 0),
            (-1, 0, 0),
            (0, 1, 0),
            (0, -1, 0),
            (0, 0, 1),
            (0, 0, -1),
        ] {
            self.active.push(pack(x + dx, y + dy, z + dz));
        }
    }

    /// Secciones cuya agua cambió desde la última llamada, en orden estable. Incluye la sección
    /// vecina cuando el cambio cae en un borde (la malla de agua lee un halo de una celda).
    pub fn take_dirty_sections(&mut self) -> Vec<[i32; 3]> {
        std::mem::take(&mut self.dirty).into_iter().collect()
    }

    /// Avanza `ticks` ticks de 20 Hz; cada `flow_period_ticks` del líquido ejecuta un paso de flujo.
    /// Devuelve cuántos pasos de flujo se ejecutaron.
    pub fn advance<T: WaterTerrain>(&mut self, terrain: &T, ticks: u32) -> u32 {
        self.advance_in(terrain, ticks, |_| true)
    }

    /// Avanza únicamente el frente residente, conservando el dormido sin evaluarlo.
    pub fn advance_in<T: WaterTerrain>(
        &mut self,
        terrain: &T,
        ticks: u32,
        resident: impl Fn([i32; 3]) -> bool,
    ) -> u32 {
        self.advance_with_banks_in(terrain, ticks, resident, None)
    }

    /// En Clásico con ríos, `opened` consulta las roturas completas confirmadas
    /// por la autoridad. No hay que guardar un segundo registro de orillas.
    pub fn advance_with_banks_in<T: WaterTerrain>(
        &mut self,
        terrain: &T,
        ticks: u32,
        resident: impl Fn([i32; 3]) -> bool,
        opened: Option<&dyn Fn([i32; 3]) -> bool>,
    ) -> u32 {
        let mut steps = 0;
        for _ in 0..ticks {
            self.ticks += 1;
            self.tick_remainder += 1;
            if self.tick_remainder >= self.fluid.flow_period_ticks {
                self.tick_remainder = 0;
                self.step_in(terrain, &resident, self.cap, opened);
                steps += 1;
                // Una caída de 65 bloques ya tarda más de dos segundos con un
                // solo paso por tick. Solo mientras crece la caída se admite un
                // segundo paso Jacobi, con el presupuesto sobrante del mismo tick.
                let first = self.stats;
                let remaining = self.cap - first.evaluated as usize;
                if opened.is_some()
                    && remaining > 0
                    && self.scratch.changes.iter().any(|&(_, v)| v & FALLING != 0)
                {
                    self.step_in(terrain, &resident, remaining, opened);
                    self.stats.evaluated += first.evaluated;
                    self.stats.changed += first.changed;
                    steps += 1;
                }
            }
        }
        steps
    }

    /// Un paso de flujo: evalúa el frente activo contra el estado anterior y aplica los cambios.
    pub fn step<T: WaterTerrain>(&mut self, terrain: &T) {
        self.step_in(terrain, &|_| true, self.cap, None);
    }

    fn step_in<T: WaterTerrain>(
        &mut self,
        terrain: &T,
        resident: &impl Fn([i32; 3]) -> bool,
        budget: usize,
        opened: Option<&dyn Fn([i32; 3]) -> bool>,
    ) {
        // Los buffers salen de `self` durante el paso (para poder leer `self` mientras se
        // rellenan) y vuelven al final con su capacidad intacta.
        let mut scratch = std::mem::take(&mut self.scratch);
        scratch.sleeping.clear();
        scratch.changes.clear();
        scratch.next.clear();
        scratch.slope_cache.clear();

        // Deduplica también lo dormido: los bordes residentes pueden tocarlo muchas veces.
        self.active.sort_unstable();
        self.active.dedup();
        let sleeping = &mut scratch.sleeping;
        self.active.retain(|&key| {
            let (x, y, z) = unpack(key);
            if resident(section_key(x, y, z)) {
                true
            } else {
                sleeping.push(key);
                false
            }
        });

        // `active[..take]` es el lote; `active[take..]` queda para el paso siguiente.
        let take = self.active.len().min(budget);
        let mut stats = WaterStats {
            evaluated: take as u32,
            ..WaterStats::default()
        };

        for &key in &self.active[..take] {
            let (x, y, z) = unpack(key);
            let old = self.cell(terrain, x, y, z);
            let new = self.next_value(terrain, [x, y, z], old, &mut scratch.slope_cache, opened);
            if new != old {
                scratch.changes.push((key, new));
            }
        }

        // Mismo orden que antes: primero lo recortado, luego lo dormido, luego los vecinos
        // de cada cambio (el paso siguiente ordena y deduplica de todos modos).
        scratch.next.extend_from_slice(&self.active[take..]);
        scratch.next.extend_from_slice(&scratch.sleeping);
        for &(key, value) in &scratch.changes {
            let (x, y, z) = unpack(key);
            self.write(x, y, z, value);
            stats.changed += 1;
            Self::touch_into(&mut scratch.next, x, y, z);
        }
        stats.pending = scratch.next.len() as u32;
        // El frente nuevo pasa a `active`; el viejo queda como `next` y se vacía al próximo paso.
        std::mem::swap(&mut self.active, &mut scratch.next);
        self.stats = stats;
        self.scratch = scratch;
    }

    fn touch_into(out: &mut Vec<u64>, x: i32, y: i32, z: i32) {
        out.push(pack(x, y, z));
        for (dx, dy, dz) in [
            (1, 0, 0),
            (-1, 0, 0),
            (0, 1, 0),
            (0, -1, 0),
            (0, 0, 1),
            (0, 0, -1),
        ] {
            out.push(pack(x + dx, y + dy, z + dz));
        }
    }

    /// Valor siguiente de una celda según el flujo local: caer, extenderse, buscar pendiente,
    /// drenar y rellenar fuentes infinitas (dos o más fuentes laterales sobre apoyo sólido).
    fn next_value<T: WaterTerrain>(
        &self,
        terrain: &T,
        [x, y, z]: [i32; 3],
        old: u8,
        slope_cache: &mut HashMap<u64, u8>,
        opened: Option<&dyn Fn([i32; 3]) -> bool>,
    ) -> u8 {
        let block = terrain.block(x, y, z);
        if !is_free(block) {
            return 0;
        }
        // Las fuentes no se agotan (también las generadas por el terreno).
        if old & SOURCE != 0 || is_water(block) {
            return SOURCE | MAX_LEVEL;
        }

        // 1. Agua encima: esta celda es agua que cae.
        let above = self.cell(terrain, x, y + 1, z);
        if has_water(above) {
            return FALLING | falling_level(above);
        }

        // 2. Extensión lateral desde vecinas que no pueden caer.
        let mut supported = 0u8;
        let mut lateral_sources = 0u8;
        for (index, (dx, dz)) in HORIZONTAL.into_iter().enumerate() {
            let (nx, nz) = (x + dx, z + dz);
            let neighbor = self.cell(terrain, nx, y, nz);
            if neighbor & SOURCE != 0 {
                lateral_sources += 1;
            }
            // Solo una fuente da nivel completo; el agua que cae lleva el nivel que heredó.
            let level = if neighbor & SOURCE != 0 {
                MAX_LEVEL
            } else {
                level_of(neighbor)
            };
            if level < 2 {
                continue;
            }
            if !self.rests_on_floor(terrain, nx, y, nz) {
                continue;
            }
            // La dirección n -> c es la opuesta a (dx, dz) vista desde c.
            let toward_c = opposite_index(index);
            // Un río puede alimentar la brecha lateral aunque su caída interna
            // esté más cerca. Se conserva la pendiente para el resto del frente,
            // las fuentes colocadas y los huecos naturales sin editar.
            if self.slope_mask(terrain, nx, y, nz, slope_cache) & (1 << toward_c) == 0
                && !opened.is_some_and(|is_open| {
                    neighbor & SOURCE != 0
                        && is_water(terrain.block(nx, y, nz))
                        && is_solid(terrain.block(x, y - 1, z))
                        && is_open([x, y, z])
                })
            {
                continue;
            }
            supported = supported.max(level - 1);
        }

        // 3. Fuente nueva: dos fuentes laterales y apoyo firme debajo.
        if lateral_sources >= 2 && self.rests_on_floor(terrain, x, y, z) {
            return SOURCE | MAX_LEVEL;
        }

        // 4. Drenaje gradual: sin soporte, un nivel por paso.
        let old_level = level_of(old);
        let level = supported.max(old_level.saturating_sub(1));
        if level == 0 {
            0
        } else {
            level
        }
    }

    /// ¿Debajo hay suelo (sólido) o agua quieta llena? Entonces el agua de esta celda no cae.
    fn rests_on_floor<T: WaterTerrain>(&self, terrain: &T, x: i32, y: i32, z: i32) -> bool {
        let below = terrain.block(x, y - 1, z);
        if !is_free(below) {
            return true;
        }
        let cell = self.cell(terrain, x, y - 1, z);
        // El agua que cae no sirve de suelo: si no, la columna se abriría en abanico a cada altura.
        cell & SOURCE != 0 || (level_of(cell) == MAX_LEVEL && cell & FALLING == 0)
    }

    /// Máscara de direcciones preferidas (bit i = `HORIZONTAL[i]`) para extenderse desde una celda
    /// apoyada: las de camino mínimo (≤ [`SLOPE_RANGE`]) hacia una celda con caída; si ninguna
    /// llega, las cuatro.
    fn slope_mask<T: WaterTerrain>(
        &self,
        terrain: &T,
        x: i32,
        y: i32,
        z: i32,
        cache: &mut HashMap<u64, u8>,
    ) -> u8 {
        let key = pack(x, y, z);
        if let Some(mask) = cache.get(&key) {
            return *mask;
        }
        // Las cuatro direcciones comparten ventana: cada celda del diamante se clasifica una vez.
        let mut window = SlopeWindow::new();
        let mut dist = [u8::MAX; 4];
        for (index, d) in dist.iter_mut().enumerate() {
            *d = self.drop_distance_in(&mut window, terrain, (x, y, z), index);
        }
        let mask = mask_from_distances(dist);
        cache.insert(key, mask);
        mask
    }

    /// Pasos hasta una celda cuyo suelo está libre, saliendo de `origin` hacia `HORIZONTAL[dir]`
    /// y siguiendo celdas libres con suelo; `u8::MAX` si no hay en [`SLOPE_RANGE`] pasos.
    #[cfg(test)]
    fn drop_distance<T: WaterTerrain>(
        &self,
        terrain: &T,
        origin: (i32, i32, i32),
        dir: usize,
    ) -> u8 {
        self.drop_distance_in(&mut SlopeWindow::new(), terrain, origin, dir)
    }

    /// Búsqueda en anchura sobre los estados `(celda, dirección de llegada)` dentro del diamante
    /// de radio [`SLOPE_RANGE`], sin volver atrás en el acto (igual que la versión recursiva
    /// original, que no llevaba conjunto de visitados). Un estado se visita como mucho una vez y
    /// la primera vez es siempre la de menor profundidad, así que la distancia devuelta es
    /// exactamente el mínimo del recorrido en profundidad. Todo vive en la pila.
    fn drop_distance_in<T: WaterTerrain>(
        &self,
        window: &mut SlopeWindow,
        terrain: &T,
        origin: (i32, i32, i32),
        dir: usize,
    ) -> u8 {
        let mut visited = [false; WINDOW_CELLS * 4];
        let mut queue = [(0i8, 0i8, 0u8); WINDOW_CELLS * 4];
        let (dx, dz) = HORIZONTAL[dir];
        let (start_x, start_z) = (dx as i8, dz as i8);
        visited[state_index(start_x, start_z, dir)] = true;
        queue[0] = (start_x, start_z, dir as u8);
        let (mut head, mut tail) = (0usize, 1usize);
        let mut level_end = 1usize;
        let mut depth = 1u8;
        while head < tail {
            if head == level_end {
                depth += 1;
                level_end = tail;
            }
            let (cx, cz, came) = queue[head];
            head += 1;
            match window.class(self, terrain, origin, cx, cz) {
                CellClass::Blocked => continue,
                CellClass::Drop => return depth,
                CellClass::Floor => {}
            }
            if depth >= SLOPE_RANGE {
                continue;
            }
            for (index, (dx, dz)) in HORIZONTAL.into_iter().enumerate() {
                if index == opposite_index(came as usize) {
                    continue;
                }
                let (nx, nz) = (cx + dx as i8, cz + dz as i8);
                let slot = state_index(nx, nz, index);
                if !visited[slot] {
                    visited[slot] = true;
                    queue[tail] = (nx, nz, index as u8);
                    tail += 1;
                }
            }
        }
        u8::MAX
    }

    fn write(&mut self, x: i32, y: i32, z: i32, value: u8) {
        let key = section_key(x, y, z);
        let index = cell_index(x, y, z);
        if value == 0 {
            if let Some(layer) = self.layers.get_mut(&key) {
                let previous = layer.cells[index];
                if previous != 0 {
                    layer.cells[index] = 0;
                    layer.count -= 1;
                    if layer.count == 0 {
                        self.layers.remove(&key);
                    }
                    self.mark_dirty(x, y, z);
                    if self.track_presence && has_water(previous) {
                        self.presence_changes.push([x, y, z]);
                    }
                }
            }
            return;
        }
        let layer = self.layers.entry(key).or_insert_with(|| Layer {
            cells: vec![0u8; SEC_VOLUME]
                .into_boxed_slice()
                .try_into()
                .expect("la capa tiene SEC_VOLUME bytes"),
            count: 0,
        });
        let previous = layer.cells[index];
        if previous != value {
            if previous == 0 {
                layer.count += 1;
            }
            layer.cells[index] = value;
            self.mark_dirty(x, y, z);
            if self.track_presence && has_water(previous) != has_water(value) {
                self.presence_changes.push([x, y, z]);
            }
        }
    }

    fn mark_dirty(&mut self, x: i32, y: i32, z: i32) {
        self.save_dirty.insert(section_key(x, y, z));
        self.dirty.insert(section_key(x, y, z));
        let m = SEC as i32 - 1;
        let (lx, ly, lz) = (x & m, y & m, z & m);
        for (axis, local) in [lx, ly, lz].into_iter().enumerate() {
            if local == 0 || local == m {
                let mut neighbor = [x, y, z];
                neighbor[axis] += if local == 0 { -1 } else { 1 };
                self.dirty
                    .insert(section_key(neighbor[0], neighbor[1], neighbor[2]));
            }
        }
    }

    /// Hash FNV-1a 64 de todas las capas materializadas en orden de sección estable.
    pub fn hash(&self) -> u64 {
        let mut keys: Vec<&[i32; 3]> = self.layers.keys().collect();
        keys.sort_unstable();
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        let mut eat = |byte: u8| {
            h ^= byte as u64;
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        };
        for key in keys {
            for component in key {
                for byte in component.to_le_bytes() {
                    eat(byte);
                }
            }
            for byte in self.layers[key].cells.iter() {
                eat(*byte);
            }
        }
        h
    }
}

/// Máscara de las direcciones de distancia mínima; las cuatro si ninguna llega a una caída.
fn mask_from_distances(dist: [u8; 4]) -> u8 {
    let best = dist.into_iter().min().unwrap_or(u8::MAX);
    if best == u8::MAX {
        return 0b1111;
    }
    let mut mask = 0u8;
    for (index, d) in dist.into_iter().enumerate() {
        if d == best {
            mask |= 1 << index;
        }
    }
    mask
}

/// Lado de la ventana cuadrada que contiene el diamante de radio [`SLOPE_RANGE`].
const WINDOW_SIDE: usize = 2 * SLOPE_RANGE as usize + 1;
const WINDOW_CELLS: usize = WINDOW_SIDE * WINDOW_SIDE;

/// Posición de `(dx, dz)` (relativa al origen, en `-SLOPE_RANGE..=SLOPE_RANGE`) en la ventana.
#[inline]
fn window_index(dx: i8, dz: i8) -> usize {
    let r = SLOPE_RANGE as i8;
    ((dx + r) as usize) * WINDOW_SIDE + (dz + r) as usize
}

#[inline]
fn state_index(dx: i8, dz: i8, dir: usize) -> usize {
    window_index(dx, dz) * 4 + dir
}

/// Clasificación de una celda del diamante para la búsqueda de caída.
#[derive(Clone, Copy, PartialEq, Eq)]
enum CellClass {
    /// Sólida o con agua fuente: el camino no continúa.
    Blocked,
    /// Libre con suelo debajo: el camino continúa.
    Floor,
    /// Libre sin suelo (el agua caería): destino.
    Drop,
}

/// Memoria de la clasificación de las celdas de una ventana, en la pila.
struct SlopeWindow {
    /// 0 = sin consultar; si no, el código de `CellClass`.
    class: [u8; WINDOW_CELLS],
}

impl SlopeWindow {
    fn new() -> Self {
        Self {
            class: [0; WINDOW_CELLS],
        }
    }

    fn class<T: WaterTerrain>(
        &mut self,
        sim: &WaterSim,
        terrain: &T,
        (ox, y, oz): (i32, i32, i32),
        dx: i8,
        dz: i8,
    ) -> CellClass {
        let slot = &mut self.class[window_index(dx, dz)];
        match *slot {
            1 => return CellClass::Blocked,
            2 => return CellClass::Floor,
            3 => return CellClass::Drop,
            _ => {}
        }
        let (x, z) = (ox + i32::from(dx), oz + i32::from(dz));
        // Una fuente (generada por el terreno o de la simulación) no es camino ni destino: el agua
        // no se extiende por ella, igual que en las reglas clásicas de fluidos por bloques.
        let class = if !is_free(terrain.block(x, y, z)) || sim.cell(terrain, x, y, z) & SOURCE != 0
        {
            CellClass::Blocked
        } else if sim.rests_on_floor(terrain, x, y, z) {
            CellClass::Floor
        } else {
            CellClass::Drop
        };
        *slot = match class {
            CellClass::Blocked => 1,
            CellClass::Floor => 2,
            CellClass::Drop => 3,
        };
        class
    }
}

fn water_position(key: [i32; 3], index: u16) -> (i32, i32, i32) {
    (
        key[0] * 32 + i32::from(index & 31),
        key[1] * 32 + i32::from(index >> 10),
        key[2] * 32 + i32::from((index >> 5) & 31),
    )
}

/// Índice de la dirección opuesta en [`HORIZONTAL`] (+x↔-x, +z↔-z).
#[inline]
fn opposite_index(index: usize) -> usize {
    index ^ 1
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod incremental_tests;
