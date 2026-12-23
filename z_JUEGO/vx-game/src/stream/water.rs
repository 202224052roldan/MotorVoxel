//! Agua en el streamer (F9 adelantada, integración con las secciones cargadas).
//!
//! Opt-in con [`Streamer::enable_water`]: sin él no se paga nada (el campo es `None`). La
//! simulación vive en `vx_core::water`; aquí solo se conecta con las secciones cargadas:
//!
//! * El terreno que ve la simulación son las secciones cargadas; lo no cargado cuenta como
//!   sólido para que el agua no se escape del mundo.
//! * La malla de agua es **aparte** del terreno: cambiar el agua nunca re-malla el terreno.
//! * Las secciones con agua generada (`WATER` en la paleta) o con capa de simulación se mallan
//!   en un **worker** (F9-P2, `vx_jobs::water`): el hilo principal solo reúne `Arc`, envía el
//!   trabajo con el presupuesto común de re-mallado y sube el resultado si su identidad sigue
//!   siendo la vigente.
//!
//! Límite declarado: las piezas F6 colocadas por el jugador (`BoxelEdits`) todavía no frenan
//! el agua; solo la frena el terreno generado.
//!
//! Desde F8-P2 la simulación **no se avanza aquí**: vive en el hilo `vx-sim` (ver
//! `stream/sim.rs`; desde el cierre de F8-P3 el hilo y su runner los posee el streamer,
//! en `stream/simulation.rs`, y existe también sin agua) y este módulo mantiene un espejo
//! de lo que publica:
//!
//! * el streamer manda comandos (sección cargada con su `Arc<Section>`, descargada y fuente
//!   vertida) y el hilo simula a 20 Hz fijos;
//! * cada tick publicado trae tick, hash, si está activo, pasos y una copia de la capa de
//!   cada sección sucia; aquí se guarda en un espejo ordenado (`LayerMirror`) que leen el
//!   mallador y [`Streamer::water_at`];
//! * la ventana vertical y la espera por la luz no cambian: se deciden en el hilo principal
//!   dentro del presupuesto común de re-mallado; solo el cálculo de la malla salió de él.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use vx_core::fasthash::FastMap as HashMap;

use vx_core::boxels::is_solid;
#[cfg(test)]
use vx_core::light::LightStore;
#[cfg(test)]
use vx_core::water::WaterSim;
use vx_core::water::WaterTerrain;
use vx_core::{Section, WATER};
#[cfg(test)]
use vx_jobs::water::{to_lit, BELOW};
use vx_jobs::water::{WaterBuilt, WaterWork};
use vx_jobs::{Coord2, Coord3, Job, Slots};
#[cfg(test)]
use vx_mesh::water::{mesh_water, WaterField};
use vx_render::{RenderBackend, RenderError, SectionKey};

use super::sim::{PublishedWater, SectionTerrain, SimCommand};
use super::simulation::SimulationCommand;
use super::Streamer;

/// Espejo en el hilo principal de las capas que publica el hilo de simulación.
///
/// `BTreeMap` por orden estable (AGENTS §9) y porque se consulta **solo por búsqueda**: el
/// mallador pide secciones concretas, nunca recorre el mapa entero.
#[derive(Default)]
struct LayerMirror {
    layers: BTreeMap<Coord3, Arc<[u8]>>,
}

/// Fuente de capas de agua para el mallador.
///
/// La impl para `WaterSim` es la que usa el test del campo denso, que construye el campo
/// directamente desde la simulación; en producción la fuente es el espejo publicado, porque
/// el `WaterSim` ya no vive en este hilo.
#[cfg(test)]
trait LayerSource {
    fn layer(&self, key: Coord3) -> Option<&[u8]>;
}

#[cfg(test)]
impl LayerSource for LayerMirror {
    fn layer(&self, key: Coord3) -> Option<&[u8]> {
        self.layers.get(&key).map(|cells| &cells[..])
    }
}

#[cfg(test)]
impl LayerSource for WaterSim {
    fn layer(&self, key: Coord3) -> Option<&[u8]> {
        WaterSim::layer(self, key)
    }
}

/// Estado del agua dentro del streamer.
pub(super) struct WaterState {
    /// Espejo de las capas publicadas (lo leen el mallador y [`Streamer::water_at`]).
    layers: LayerMirror,
    /// Secciones por (re)mallar, en orden estable.
    pub(super) pending: BTreeSet<Coord3>,
    /// Secciones que tienen malla de agua subida a GPU.
    meshed: BTreeSet<Coord3>,
    /// F9-P2: secciones con una malla de agua en el pool y la identidad de su petición. Una
    /// sola por sección: lo que cambie mientras tanto espera al resultado y se re-malla.
    pub(super) inflight: BTreeMap<Coord3, u64>,
    /// Último estado publicado por el hilo de simulación.
    published: PublishedWater,
    /// Secciones cuyo agua guardada ya se instaló en el simulador en esta sesión.
    ///
    /// No se puede retirar a ciegas al descargar: `WaterSim::import_section` **borra y
    /// reescribe** la capa, así que reimportar el disco encima del agua viva la haría retroceder.
    /// Se retira solo cuando reimportar no cambiaría nada (ni capa viva ni agua en el guardado,
    /// ver [`Streamer::water_section_unloaded`]), de modo que el conjunto queda acotado por las
    /// secciones **con agua** y no por las visitadas.
    imported: BTreeSet<Coord3>,
    terrain: HashMap<Coord3, Arc<Section>>,
    /// Capa de textura del agua (de la tabla de baldosas).
    layer: u16,
    /// Contadores acumulados para el log.
    pub(super) stats: WaterStreamStats,
    /// Revisión y capas vivas por columna `(cx, cz)` (solo columnas con agua).
    weather_revs: HashMap<Coord2, (u64, usize)>,
    weather_rev_seq: u64,
}

impl WaterState {
    /// Actualiza una capa del espejo y mantiene acotada la revisión por columna.
    fn apply_layer(&mut self, coord: Coord3, next: Option<Arc<[u8]>>, bump_rev: bool) {
        let is_present = next.is_some();
        let was_present = match next {
            Some(cells) => self.layers.layers.insert(coord, cells).is_some(),
            None => self.layers.layers.remove(&coord).is_some(),
        };
        if (!bump_rev && was_present == is_present) || (!was_present && !is_present) {
            return;
        }
        let col = [coord[0], coord[2]];
        let rev = self.weather_rev_seq.wrapping_add(1).max(1);
        self.weather_rev_seq = rev;
        if was_present && !is_present {
            let empty = self
                .weather_revs
                .get_mut(&col)
                .is_some_and(|(slot, count)| {
                    *count = count.saturating_sub(1);
                    *slot = rev;
                    *count == 0
                });
            if empty {
                self.weather_revs.remove(&col);
            }
        } else {
            let delta = usize::from(!was_present);
            self.weather_revs
                .entry(col)
                .and_modify(|(slot, count)| {
                    *slot = rev;
                    *count += delta;
                })
                .or_insert((rev, 1));
        }
    }
}

/// Contadores del agua en el streamer.
#[derive(Clone, Copy, Debug, Default)]
pub struct WaterStreamStats {
    pub steps: u64,
    pub meshes: u64,
    pub empty_meshes: u64,
    pub resident_meshes: usize,
    pub tris: u64,
}

/// Mismo contrato que tenía el campo denso del streamer, solo para las pruebas y el banco:
/// el campo real vive ahora en `vx_jobs::water` porque lo construye el worker.
#[cfg(test)]
struct DenseField;

#[cfg(test)]
impl DenseField {
    fn build<L: LayerSource>(
        loaded: &HashMap<Coord3, Arc<Section>>,
        layers: &L,
        lights: &LightStore,
        coord: Coord3,
    ) -> vx_jobs::water::DenseField {
        let snapshot = lights.snapshot(coord);
        vx_jobs::water::DenseField::build(
            coord,
            |key| loaded.get(&key).map(|section| &**section),
            |key| layers.layer(key),
            snapshot.as_ref().map(|snapshot| snapshot.light()),
        )
    }
}

impl Streamer {
    /// Identidad de la última capa publicada. Permite invalidar solo los techos
    /// de secciones próximas con cambios de agua, incluso con ríos lejanos activos.
    pub(super) fn weather_water(&self, key: Coord3) -> Option<&Arc<[u8]>> {
        self.water.as_ref()?.layers.layers.get(&key)
    }

    /// Revisión lógica de las capas publicadas en la columna `(cx, cz)` (`0` si no hay).
    #[inline]
    pub(super) fn weather_water_column_rev(&self, col: Coord2) -> u64 {
        self.water
            .as_ref()
            .filter(|water| !water.weather_revs.is_empty())
            .and_then(|water| water.weather_revs.get(&col))
            .map_or(0, |&(rev, _)| rev)
    }

    #[cfg(test)]
    pub(super) fn weather_water_rev_len(&self) -> usize {
        self.water
            .as_ref()
            .map_or(0, |water| water.weather_revs.len())
    }

    /// Activa el agua: simulación, malla aparte y pase transparente del backend.
    ///
    /// Requiere la ruta iluminada con atmósfera (`--atmosphere`); devuelve error explícito si
    /// el backend no la tiene o si no se puede lanzar el hilo de simulación. El mundo del
    /// agua pasa a ser propiedad del hilo de simulación, que se lanza aquí si no existía.
    pub fn enable_water(&mut self, backend: &mut dyn RenderBackend) -> Result<(), RenderError> {
        if self.water.is_some() {
            return Ok(());
        }
        let fresh = self.sim.is_none();
        if let Err(error) = self.ensure_sim() {
            return Err(RenderError::Other(error));
        }
        if let Err(error) = backend.enable_water() {
            // El hilo recién lanzado solo para el agua no tiene nada que hacer: se cierra.
            if fresh {
                self.sim = None;
            }
            return Err(error);
        }
        if let Some(host) = self.sim.as_mut() {
            host.send(SimulationCommand::EnableWater);
        }
        if let Some(save) = &mut self.save {
            let remainder = save.initial_water_clock();
            self.sim_send_water(SimCommand::Persistent);
            self.sim_send_water(SimCommand::RestoreClock(remainder));
        }
        let layer = self.tilemap.layer(WATER, 2);
        self.water = Some(WaterState {
            layers: LayerMirror::default(),
            pending: BTreeSet::new(),
            meshed: BTreeSet::new(),
            inflight: BTreeMap::new(),
            published: PublishedWater::default(),
            imported: BTreeSet::new(),
            terrain: HashMap::default(),
            layer,
            stats: WaterStreamStats::default(),
            weather_revs: HashMap::default(),
            weather_rev_seq: 0,
        });
        // Las secciones que ya estaban cargadas: su terreno al hilo de simulación y, si
        // tienen agua generada, su malla de agua.
        let mut loaded: Vec<Coord3> = self.loaded.keys().copied().collect();
        loaded.sort_unstable();
        for coord in loaded {
            self.water_section_loaded(coord);
        }
        Ok(())
    }

    pub fn water_enabled(&self) -> bool {
        self.water.is_some()
    }

    /// Contadores del agua (cero si no está activa).
    pub fn water_stats(&self) -> WaterStreamStats {
        self.water
            .as_ref()
            .map_or_else(WaterStreamStats::default, |water| {
                let mut stats = water.stats;
                // Los pasos de flujo los cuenta el hilo de simulación y llegan publicados.
                stats.steps = water.published.steps;
                stats.resident_meshes = water.meshed.len();
                stats
            })
    }

    /// Hash de la capa de agua (para pruebas de determinismo y logs).
    ///
    /// Es el último publicado por el hilo de simulación, no un hash recalculado aquí.
    pub fn water_hash(&self) -> Option<u64> {
        self.water.as_ref().map(|water| water.published.hash)
    }

    /// ¿La simulación tiene frente activo? (0 ms cuando no)
    pub fn water_active(&self) -> bool {
        self.water
            .as_ref()
            .is_some_and(|water| water.published.active)
    }

    /// Vierte una fuente de agua en la celda de mundo `cell` (si está libre).
    ///
    /// La comprobación de sólido se hace aquí, con el terreno cargado; el comando se aplica
    /// en la fase de entradas del siguiente tick del hilo de simulación.
    pub fn pour_water(&mut self, cell: [i32; 3]) -> bool {
        let Some(water) = self.water.as_ref() else {
            return false;
        };
        let terrain = SectionTerrain {
            sections: &water.terrain,
        };
        if is_solid(terrain.block(cell[0], cell[1], cell[2])) {
            return false;
        }
        self.sim_send_water(SimCommand::PourSource(cell))
    }

    /// ¿Hay agua (cualquier cantidad) en la celda de mundo? Gancho para la física de entidades.
    ///
    /// Misma semántica que `WaterSim::cell`: capa publicada si el byte no es 0; si no, fuente
    /// si el bloque generado es agua; si no, 0. La capa puede ir un tick por detrás del hilo
    /// de simulación (≤ 50 ms), que es imperceptible para el jugador.
    pub fn water_at(&self, cell: [i32; 3]) -> u8 {
        let Some(water) = self.water.as_ref() else {
            return 0;
        };
        let key = [
            cell[0].div_euclid(32),
            cell[1].div_euclid(32),
            cell[2].div_euclid(32),
        ];
        let local = |value: i32| value.rem_euclid(32) as usize;
        if let Some(cells) = water.layers.layers.get(&key) {
            if let Some(&byte) =
                cells.get(vx_core::idx(local(cell[0]), local(cell[1]), local(cell[2])))
            {
                if byte != 0 {
                    return byte;
                }
            }
        }
        match water.terrain.get(&key) {
            Some(section)
                if vx_core::material_of(section.get(
                    local(cell[0]),
                    local(cell[1]),
                    local(cell[2]),
                )) == vx_core::material_of(WATER) =>
            {
                vx_core::water::SOURCE | vx_core::water::MAX_LEVEL
            }
            _ => 0,
        }
    }

    /// Las ediciones de bloques enteros frenan el agua; las formas parciales conservan
    /// la limitación anterior de F9 (el autómata trabaja con celdas enteras).
    fn water_terrain_section(&self, coord: Coord3) -> Option<Arc<Section>> {
        let base = self.loaded.get(&coord)?;
        let Some(edits) = self.edits.edited_section(coord) else {
            return Some(Arc::clone(base));
        };
        Some(Arc::new(Section::from_fn(|x, y, z| {
            match edits.get([x as u8, y as u8, z as u8]).map(|p| p.pieces()) {
                Some([]) => vx_core::AIR,
                Some([piece]) if piece.bounds.min() == [0; 3] && piece.bounds.max() == [16; 3] => {
                    piece.block
                }
                _ => base.get(x, y, z),
            }
        })))
    }

    /// Espejo del aviso de cambio de bloques en el hilo principal (F8-P5.5, H2/B5).
    ///
    /// Antes se delegaba en `water_section_updated`, que encolaba la sección y sus seis
    /// vecinas con malla aunque la celda editada estuviera lejos del agua: cada edición seca
    /// costaba re-mallas de agua (0,9–2 ms por sección) sin que la capa cambiara.
    ///
    /// Ahora, para una sección ya importada, solo se sustituye su terreno en el espejo y se
    /// encola la malla de agua **únicamente** de las secciones que tienen agua en la vecindad
    /// `3×3×3` de una celda cuyo sólido o cuya agua cambió: el mallador de agua lee el sólido
    /// de las vecinas horizontales y de debajo y el nivel de las vecinas, así que esas son
    /// todas las mallas que una celda puede alterar. Es conservador también con el agua
    /// simulada (un charco quieto no siempre cambia de capa al ponerle un bloque al lado, pero
    /// su cara lateral sí desaparece); el agua que sí cambie llega además por
    /// `PublishedWater.dirty`. Sin agua cerca, no se encola nada.
    pub(super) fn water_terrain_changed(&mut self, changes: &[vx_core::boxels::CellChange]) {
        if self.water.is_none() || changes.is_empty() {
            return;
        }
        let sections: BTreeSet<Coord3> = changes
            .iter()
            .map(|change| change.cell.map(|v| v.div_euclid(32)))
            .collect();
        // Estado previo de cada vecindad, leído con el terreno viejo del espejo.
        let before: Vec<([bool; 27], bool)> = changes
            .iter()
            .map(|change| self.water_neighborhood(change.cell))
            .collect();
        for &coord in &sections {
            let imported = self
                .water
                .as_ref()
                .is_some_and(|water| water.imported.contains(&coord));
            if !imported {
                // Caso raro (sección sin importar): el camino completo de carga.
                self.water_section_updated(coord, false);
                continue;
            }
            let Some(section) = self.water_terrain_section(coord) else {
                continue;
            };
            if let Some(water) = self.water.as_mut() {
                water.terrain.insert(coord, section);
            }
        }
        let mut dirty = BTreeSet::new();
        for (change, (wet_before, solid_before)) in changes.iter().zip(before) {
            let (wet_after, solid_after) = self.water_neighborhood(change.cell);
            let center = 13;
            if solid_before == solid_after && wet_before[center] == wet_after[center] {
                continue;
            }
            for (index, (&was, &is)) in wet_before.iter().zip(wet_after.iter()).enumerate() {
                if !was && !is {
                    continue;
                }
                let offset = [
                    (index % 3) as i32 - 1,
                    ((index / 3) % 3) as i32 - 1,
                    (index / 9) as i32 - 1,
                ];
                let cell: [i32; 3] = std::array::from_fn(|i| change.cell[i] + offset[i]);
                dirty.insert(cell.map(|v| v.div_euclid(32)));
            }
        }
        let Some(water) = self.water.as_mut() else {
            return;
        };
        for coord in dirty {
            if self.loaded.contains_key(&coord) {
                water.pending.insert(coord);
            }
        }
    }

    /// Agua en la vecindad `3×3×3` de `cell` (índice `x + 3·y + 9·z`, centro 13) y si la
    /// propia celda es sólida, vistos con el terreno actual del espejo.
    fn water_neighborhood(&self, cell: [i32; 3]) -> ([bool; 27], bool) {
        let mut wet = [false; 27];
        for (index, slot) in wet.iter_mut().enumerate() {
            let offset = [
                (index % 3) as i32 - 1,
                ((index / 3) % 3) as i32 - 1,
                (index / 9) as i32 - 1,
            ];
            *slot = self.water_at(std::array::from_fn(|i| cell[i] + offset[i])) != 0;
        }
        let solid = self.water.as_ref().is_some_and(|water| {
            let terrain = SectionTerrain {
                sections: &water.terrain,
            };
            is_solid(terrain.block(cell[0], cell[1], cell[2]))
        });
        (wet, solid)
    }

    /// Una sección entró (o se actualizó) y hay que decidir si tiene agua que mallar.
    ///
    /// Al activar el agua, pide el terreno que ya posee la autoridad.
    pub(super) fn water_section_loaded(&mut self, coord: Coord3) {
        self.water_section_updated(coord, true);
    }

    /// Las cargas y ediciones ya actualizan el agua en Inputs; aquí solo cambia su espejo.
    pub(super) fn water_section_updated(&mut self, coord: Coord3, refresh: bool) {
        if self.water.is_none() {
            return;
        }
        let Some(section) = self.water_terrain_section(coord) else {
            return;
        };
        let first = self
            .water
            .as_mut()
            .is_some_and(|water| water.imported.insert(coord));
        if first {
            let saved = self
                .save
                .as_ref()
                .and_then(|save| save.water_section(coord))
                .cloned()
                .unwrap_or_default();
            // El espejo se instala antes de mallar; el comando precede al terreno en Inputs.
            if let Some(water) = self.water.as_mut() {
                if !saved.cells().is_empty() {
                    let mut cells = vec![0u8; vx_core::SEC_VOLUME];
                    for &(index, byte) in saved.cells() {
                        cells[usize::from(index)] = byte;
                    }
                    water.apply_layer(coord, Some(Arc::from(cells)), true);
                    water.pending.insert(coord);
                }
            }
            self.sim_send_water(SimCommand::Import(coord, saved));
        }
        if let Some(water) = &mut self.water {
            water.terrain.insert(coord, Arc::clone(&section));
        }
        if refresh {
            if let Some(host) = &mut self.sim {
                host.send(SimulationCommand::RefreshWater(coord));
            }
        }
        let Some(water) = self.water.as_mut() else {
            return;
        };
        let has_generated = self.loaded.get(&coord).is_some_and(|section| {
            section
                .palette()
                .iter()
                .any(|&block| vx_core::material_of(block) == vx_core::material_of(WATER))
        });
        if has_generated || water.meshed.contains(&coord) {
            water.pending.insert(coord);
        }
        // Los vecinos que ya tienen agua leen el borde de esta sección: los seis de cara y
        // también los cuatro en diagonal horizontal. Las esquinas de la superficie promedian
        // las cuatro celdas que las comparten, y en la esquina de una sección una de ellas es
        // de la sección en diagonal. Si esa no estaba cargada al mallar, contó como sólida y
        // la esquina quedó marcada como orilla: una cuña de espuma en mitad del mar, cada 32
        // bloques, que nadie volvía a mallar.
        for (dx, dy, dz) in [
            (1, 0, 0),
            (-1, 0, 0),
            (0, 1, 0),
            (0, -1, 0),
            (0, 0, 1),
            (0, 0, -1),
            (1, 0, 1),
            (1, 0, -1),
            (-1, 0, 1),
            (-1, 0, -1),
        ] {
            let n = [coord[0] + dx, coord[1] + dy, coord[2] + dz];
            if water.meshed.contains(&n) {
                water.pending.insert(n);
            }
        }
    }

    /// Una sección se descargó: su malla de agua y sus pendientes se retiran.
    ///
    /// La simulación deja de ver su terreno (lo no cargado cuenta como `STONE`), pero
    /// conserva sus capas: el agua no se pierde.
    pub(super) fn water_section_unloaded(
        &mut self,
        backend: &mut dyn RenderBackend,
        coord: Coord3,
    ) {
        self.forget_remesh(coord);
        if self.water.is_none() {
            return;
        }
        self.sim_send_water(SimCommand::SectionUnloaded(coord));
        if coord[1] == self.sy_max {
            self.save_request_water(false);
        }
        let Some(water) = self.water.as_mut() else {
            return;
        };
        water.pending.remove(&coord);
        water.terrain.remove(&coord);
        // El resultado que llegue de una vida anterior de la sección se descarta.
        water.inflight.remove(&coord);
        // F8-P5.5 (H3): acotar el aviso de importación sin reimportar agua viva encima. Si no
        // hay capa en el espejo ni agua en el guardado, reimportar esta sección al volver es
        // un no-op y el aviso puede olvidarse: así el conjunto no crece con cada visita.
        let no_live = !water.layers.layers.contains_key(&coord);
        let no_saved = self
            .save
            .as_ref()
            .and_then(|save| save.water_section(coord))
            .is_none_or(|section| section.cells().is_empty());
        if no_live && no_saved {
            water.imported.remove(&coord);
        }
        if water.meshed.remove(&coord) {
            backend.remove_water_section(SectionKey(coord));
        }
    }

    /// F13-P3: la sección salió de la ventana vertical: su malla de agua se retira de la
    /// GPU. La simulación sigue (el agua no se pierde); solo deja de dibujarse.
    pub(super) fn water_section_left_window(
        &mut self,
        backend: &mut dyn RenderBackend,
        coord: Coord3,
    ) {
        self.forget_remesh(coord);
        let Some(water) = self.water.as_mut() else {
            return;
        };
        water.pending.remove(&coord);
        water.inflight.remove(&coord);
        if water.meshed.remove(&coord) {
            backend.remove_water_section(SectionKey(coord));
        }
    }

    /// F13-P3: la sección volvió a la ventana: se malla si tiene agua generada o simulada.
    pub(super) fn water_section_entered_window(&mut self, coord: Coord3) {
        let Some(water) = self.water.as_mut() else {
            return;
        };
        let has_generated = self.loaded.get(&coord).is_some_and(|section| {
            section
                .palette()
                .iter()
                .any(|&block| vx_core::material_of(block) == vx_core::material_of(WATER))
        });
        if has_generated || water.layers.layers.contains_key(&coord) {
            water.pending.insert(coord);
        }
    }

    /// Cambió la luz de una sección: su malla de agua (si tiene o puede tener) se rehace.
    pub(super) fn water_light_changed(&mut self, coord: Coord3) {
        let Some(water) = self.water.as_mut() else {
            return;
        };
        if water.meshed.contains(&coord) {
            water.pending.insert(coord);
        } else {
            self.water_section_entered_window(coord);
        }
    }

    /// ¿La sección tiene malla de agua subida? (falso sin agua activa)
    pub(super) fn water_meshed(&self, coord: Coord3) -> bool {
        self.water
            .as_ref()
            .is_some_and(|water| water.meshed.contains(&coord))
    }

    /// ¿Cambió la luz de alguna celda **mojada** de `coord`? (F8-P5.5, B5)
    ///
    /// `mesh_water` solo lee `field.light(x, y, z)` en las celdas con agua de la propia
    /// sección, así que un cambio de luz en celdas secas no altera su malla. Solo se recorren
    /// los bytes distintos y, de esos, se consulta el agua.
    pub(super) fn wet_light_changed(
        &self,
        coord: Coord3,
        previous: &vx_core::light::LightSection,
        next: &vx_core::light::LightSection,
    ) -> bool {
        if self.water.is_none() {
            return false;
        }
        previous
            .as_bytes()
            .iter()
            .zip(next.as_bytes())
            .enumerate()
            .any(|(index, (before, after))| {
                if before == after {
                    return false;
                }
                // Mismo orden que `vx_core::idx`: x + 32·z + 1024·y.
                let local = [
                    (index & 31) as i32,
                    (index >> 10) as i32,
                    ((index >> 5) & 31) as i32,
                ];
                let cell: [i32; 3] = std::array::from_fn(|i| coord[i] * 32 + local[i]);
                self.water_at(cell) != 0
            })
    }

    /// Aplica al espejo lo que el hilo de simulación publicó del agua (lo llama
    /// `sim_update` por cada frame drenado, en orden).
    ///
    /// Un frame con `ticks_merged > 0` representa varios ticks fusionados: su payload ya
    /// viene fusionado (el más nuevo gana y las capas sucias se unen por coordenada), así que
    /// el espejo final no depende de cuándo se drenó.
    pub(super) fn water_apply_published(&mut self, mut payload: PublishedWater) {
        let Some(water) = self.water.as_mut() else {
            return;
        };
        let dirty = std::mem::take(&mut payload.dirty);
        water.published = payload;
        for layer in dirty {
            let coord = layer.coord;
            let has_layer = layer.cells.is_some();
            // F8-P5.5 (H2/B5): vx-sim republica la capa de cada sección tocada por un cambio
            // de bloques aunque el agua no cambie. Si la sección ya tiene malla de agua y la
            // capa llega idéntica a la del espejo, esa malla sigue valiendo: no se re-malla.
            // Sin malla (recarga, entrada en ventana) se conserva el comportamiento de siempre.
            let unchanged = match (water.layers.layers.get(&coord), layer.cells.as_ref()) {
                (Some(old), Some(new)) => Arc::ptr_eq(old, new) || old[..] == new[..],
                (None, None) => true,
                _ => false,
            };
            water.apply_layer(coord, layer.cells, !unchanged);
            // Solo se re-malla lo que sigue cargado y tiene agua (o tenía malla y el
            // agua se fue). Reencolar toda sección cargada al cargar terreno volvería a
            // pagar una malla por sección sin agua: el presupuesto no cambia.
            if unchanged && water.meshed.contains(&coord) {
                continue;
            }
            if self.loaded.contains_key(&coord) && (has_layer || water.meshed.contains(&coord)) {
                water.pending.insert(coord);
            }
        }
    }

    /// ¿Hay una malla de agua de esta sección en el pool?
    pub(super) fn water_in_flight(&self, coord: Coord3) -> bool {
        self.water
            .as_ref()
            .is_some_and(|water| water.inflight.contains_key(&coord))
    }

    /// Reúne las entradas de la sección elegida por el presupuesto común y la envía al pool.
    ///
    /// F9-P2: en el hilo principal solo se clonan `Arc` (27 secciones, 27 capas y la luz); el
    /// campo denso, `mesh_water` y la conversión a vértices los hace un worker.
    pub(super) fn water_dispatch_section(&mut self, coord: Coord3) -> WaterAttempt {
        if self.water.is_none() {
            return WaterAttempt::Skipped;
        }
        let snapshot = self.light.snapshot(coord);
        if self.lit && snapshot.is_none() {
            // La llegada de la luz vuelve a avisar.
            return WaterAttempt::Skipped;
        }
        if !self.jobs.can_accept() {
            return WaterAttempt::Full;
        }
        let Some(request) = self.next_mesh_request() else {
            eprintln!("[water] identidades de malla agotadas; no se despacha {coord:?}");
            return WaterAttempt::Skipped;
        };
        let priority = if self.remesh.urgent.contains(&coord) {
            0
        } else {
            self.section_rank(coord).saturating_add(1)
        };
        let Some(water) = self.water.as_mut() else {
            return WaterAttempt::Skipped;
        };
        let mut sections: Slots<Option<Arc<Section>>> = Default::default();
        let mut layers: Slots<Option<Arc<[u8]>>> = Default::default();
        for (x, plane) in sections.iter_mut().enumerate() {
            for (y, row) in plane.iter_mut().enumerate() {
                for (z, slot) in row.iter_mut().enumerate() {
                    let key = [
                        coord[0] + x as i32 - 1,
                        coord[1] + y as i32 - 1,
                        coord[2] + z as i32 - 1,
                    ];
                    *slot = water.terrain.get(&key).cloned();
                    layers[x][y][z] = water.layers.layers.get(&key).cloned();
                }
            }
        }
        let work = Box::new(WaterWork {
            coord,
            request,
            layer: water.layer,
            sections,
            layers,
            light: snapshot.map(|snapshot| Arc::clone(snapshot.shared())),
        });
        if !self.jobs.submit(Job::MeshWater { priority, work }) {
            return WaterAttempt::Full;
        }
        water.inflight.insert(coord, request);
        WaterAttempt::Started
    }

    /// Acepta o descarta la malla de agua que devolvió un worker y la sube a la GPU.
    ///
    /// Solo vale si es la petición vigente de la sección y la sección sigue cargada, en
    /// ventana y con malla. Lo que cambió mientras tanto ya está pendiente de re-mallar.
    pub(super) fn apply_water_mesh(
        &mut self,
        backend: &mut dyn RenderBackend,
        coord: Coord3,
        request: u64,
        built: Option<WaterBuilt>,
    ) -> bool {
        // Solo la petición vigente libera el slot: un resultado de una vida anterior de la
        // sección no puede limpiar el trabajo nuevo que ocupa su lugar.
        let current = self.water.as_mut().is_some_and(|water| {
            let vigente = water.inflight.get(&coord).copied() == Some(request);
            if vigente {
                water.inflight.remove(&coord);
            }
            vigente
        });
        if !current {
            return false;
        }
        if !self.loaded.contains_key(&coord)
            || !self.in_resident(coord)
            || self.data_only.contains(&[coord[0], coord[2]])
        {
            return false;
        }
        let Some(water) = self.water.as_mut() else {
            return false;
        };
        let Some(built) = built else {
            if water.meshed.remove(&coord) {
                backend.remove_water_section(SectionKey(coord));
            }
            water.stats.empty_meshes += 1;
            return true;
        };
        match backend.upload_water_section(SectionKey(coord), &built.vertices, &built.indices) {
            Ok(()) => {
                water.meshed.insert(coord);
                water.stats.meshes += 1;
                water.stats.tris += u64::from(built.tris);
                true
            }
            Err(error) => {
                eprintln!("[water] no se pudo subir {coord:?}: {error}");
                false
            }
        }
    }

    /// Un worker falló con esta malla de agua: se libera su slot y se vuelve a pedir.
    pub(super) fn water_failed(&mut self, coord: Coord3, request: u64) {
        let Some(water) = self.water.as_mut() else {
            return;
        };
        if water.inflight.get(&coord).copied() == Some(request) {
            water.inflight.remove(&coord);
            water.pending.insert(coord);
        }
    }
}

/// Resultado de intentar enviar una sección de agua al pool.
pub(super) enum WaterAttempt {
    /// En el pool.
    Started,
    /// No procede ahora (sin agua activa, sin luz aún); un aviso posterior la vuelve a pedir.
    Skipped,
    /// El cupo está lleno: se reintenta en el siguiente frame.
    Full,
}

#[cfg(test)]
mod water_bench_tests;

#[cfg(test)]
mod dense_tests {
    use super::*;

    /// Mar de dos secciones de alto: la profundidad de columna de la sección de arriba baja
    /// hasta 32 celdas dentro de la de abajo. Antes el campo solo tenía una celda de halo y
    /// el mallador indexaba fuera del vector (pánico en el hilo principal).
    #[test]
    fn el_mar_que_cruza_secciones_no_sale_del_campo() {
        let mut loaded = HashMap::default();
        for dz in -1..=1 {
            for dx in -1..=1 {
                for sy in -1..=0 {
                    loaded.insert([dx, sy, dz], Arc::new(vx_core::Section::uniform(WATER)));
                }
                loaded.insert(
                    [dx, 1, dz],
                    Arc::new(vx_core::Section::uniform(vx_core::AIR)),
                );
            }
        }
        let field = DenseField::build(&loaded, &WaterSim::new(), &LightStore::new(), [0, 0, 0]);
        let mesh = mesh_water(&field);
        assert!(!mesh.is_empty(), "la superficie del mar debe mallarse");
        // La sección de abajo entera está en el campo y lo de fuera responde sin pánico.
        assert_ne!(field.water(5, -BELOW, 5), 0);
        assert_eq!(field.water(5, -BELOW - 1, 5), 0);
        assert!(field.solid(-2, 0, 0));
    }

    /// Por qué una carga también reencola las secciones en diagonal: si la diagonal no está
    /// cargada al mallar, cuenta como sólida y la esquina de la superficie que la toca sale
    /// marcada como orilla (una cuña de espuma en mitad del mar). Con ella cargada, no.
    #[test]
    fn la_diagonal_sin_cargar_marca_orilla_en_la_esquina() {
        let build = |con_diagonal: bool| {
            let mut loaded = HashMap::default();
            for dz in -1..=1 {
                for dx in -1..=1 {
                    if !con_diagonal && dx == -1 && dz == -1 {
                        continue;
                    }
                    loaded.insert([dx, -1, dz], Arc::new(vx_core::Section::uniform(WATER)));
                    loaded.insert([dx, 0, dz], Arc::new(vx_core::Section::uniform(WATER)));
                    loaded.insert(
                        [dx, 1, dz],
                        Arc::new(vx_core::Section::uniform(vx_core::AIR)),
                    );
                }
            }
            let field = DenseField::build(&loaded, &WaterSim::new(), &LightStore::new(), [0, 0, 0]);
            mesh_water(&field)
        };
        let orillas = |mesh: &vx_mesh::water::WaterMesh| {
            mesh.verts
                .iter()
                .filter(|v| v.normal == 2 && v.shore)
                .map(|v| (v.pos[0], v.pos[2]))
                .collect::<Vec<_>>()
        };
        assert!(orillas(&build(true)).is_empty(), "mar abierto: sin orilla");
        // Solo la esquina (0, 0), la que comparte con la sección en diagonal.
        assert_eq!(orillas(&build(false)), [(0, 0)]);
    }
}
