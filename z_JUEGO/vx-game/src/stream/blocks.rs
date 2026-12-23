//! D-1: autoridad de celdas y transporte ordenado, sin cascadas.
use super::*;
use std::borrow::Cow;
use std::collections::VecDeque;
use vx_core::boxels::{BoxelEdits, CellChange, CellParts, ShapeSection};
use vx_core::fasthash::FastMap;
use vx_core::save::EditLog;
use vx_core::sim::Coalesce;
use vx_core::world::WorldKey;

/// Resuelve el bloque entero igual en la autoridad y en la búsqueda del streamer.
pub(super) fn block_with_player_edit(
    edits: &BoxelEdits,
    cell: [i32; 3],
    base: vx_core::BlockId,
) -> vx_core::BlockId {
    match edits.player_cell(cell).map(CellParts::pieces) {
        Some([]) => vx_core::AIR,
        Some([piece]) if piece.bounds.min() == [0; 3] && piece.bounds.max() == [16; 3] => {
            piece.block
        }
        _ => base,
    }
}

type Cell = [i32; 3];
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct CellEdit {
    pub cell: Cell,
    pub before: Option<CellParts>,
    pub after: Option<CellParts>,
}
#[derive(Clone)]
pub(super) enum BlockCommand {
    Bootstrap {
        edits: BoxelEdits,
        world: WorldKey,
    },
    Load {
        coord: Coord3,
        base: Arc<Section>,
        generated: Option<Arc<ShapeSection>>,
        player: Option<ShapeSection>,
    },
    Unload(Coord3),
    Acknowledge(u64),
    Edit {
        sequence: u64,
        cells: Vec<CellEdit>,
    },
    Import {
        bytes: Vec<u8>,
        world: WorldKey,
    },
}
#[derive(Clone, Debug)]
pub(super) struct Confirmation {
    pub sequence: u64,
    pub accepted: bool,
    pub cells: Arc<[(Cell, Option<CellParts>)]>,
}
#[derive(Clone, Copy, Debug, Default)]
pub struct BlockStats {
    pub tick: u64,
    pub sequence: u64,
    pub rejected: u64,
    pub hash: u64,
    pub registry_payload_bytes: usize,
    pub base_sections: usize,
    pub shared_base_bytes: usize,
    pub index_bytes: usize,
    pub raster_bytes: usize,
    /// Secciones olvidadas por el índice `known` al superar su tope (acumulado de sesión).
    pub known_evictions: u64,
}
/// Origen de un cambio de bloque: decide la prioridad de re-mallado (R3/A7).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ChangeOrigin {
    /// Predicción o confirmación del jugador: urgente y cuenta para la latencia de edición.
    Player,
    /// Nacido en la simulación (cascada): clase normal y sin muestra de latencia.
    Simulation,
}

#[derive(Default)]
pub(super) struct PublishedBlocks {
    pub confirmations: Vec<Confirmation>,
    /// Valor autoritativo por celda: gana siempre la **última** escritura, venga del jugador
    /// (`ChangeOrigin::Player`) o de la cascada (`ChangeOrigin::Simulation`). Un solo mapa
    /// evita que dos escrituras del mismo tick se pisen en el orden equivocado.
    pub cells: BTreeMap<Cell, Option<CellParts>>,
    /// Claves de `cells` cuyo **último** origen es la simulación. Va aparte para que el hilo
    /// principal no trate los cambios de la cascada como edición del jugador (R3/A7).
    pub sim_cells: BTreeSet<Cell>,
    pub stats: BlockStats,
}
impl Coalesce for PublishedBlocks {
    fn coalesce(older: &mut Self, newer: Self) {
        let PublishedBlocks {
            confirmations,
            cells,
            sim_cells,
            stats,
        } = newer;
        let mut merged: BTreeMap<_, _> = std::mem::take(&mut older.confirmations)
            .into_iter()
            .map(|c| (c.sequence, c))
            .collect();
        merged.extend(confirmations.into_iter().map(|c| (c.sequence, c)));
        older.confirmations = merged.into_values().collect();
        // Gana la última escritura autoritativa y, con ella, su origen: si el frame nuevo
        // escribe la celda desde el jugador, deja de estar marcada como simulación.
        for (cell, value) in cells {
            older.cells.insert(cell, value);
            if sim_cells.contains(&cell) {
                older.sim_cells.insert(cell);
            } else {
                older.sim_cells.remove(&cell);
            }
        }
        older.stats = stats;
    }
}
/// Tope de las entradas **no residentes** del índice `known`: cuántas secciones **descargadas**
/// recuerda la autoridad como «celdas del jugador ya instaladas».
///
/// `known` es solo una memo para no reinstalar `player.cells` en cada `Load`; no guarda
/// ediciones (esas viven en [`BoxelEdits`] y no se tocan al desalojar). El tope cuenta **solo**
/// lo que ya no está cargado: una sección residente **nunca** se olvida, porque su recarga
/// reinstalaría el espejo del jugador, que puede llevar predicciones sin confirmar (D-1). Así el
/// índice queda acotado por «residentes + 8.192» y no por «secciones visitadas en la sesión».
///
/// La cuenta: a radio 6 el mundo vertical completo tiene ~6.600 secciones residentes, a radio 8
/// ~10.400 y a radio 10 ~14.900 (33 secciones por columna), y Q4a pide jugar a radio 6-8. Por eso
/// el tope va sobre lo descargado y no sobre el conjunto entero: 8.192 entradas olvidables son
/// 192 KiB lógicos (24 B por sección: la coordenada del conjunto y la de su cola FIFO).
pub(super) const KNOWN_SECTIONS_LIMIT: usize = 8_192;

pub(super) struct BlockAuthority {
    pub edits: BoxelEdits,
    /// Terreno base por sección. Solo se consulta por clave (nunca se recorre), así que un
    /// mapa hash con hasher entero no afecta al determinismo y ahorra el descenso de un árbol
    /// de miles de secciones en cada lectura de bloque.
    base: FastMap<Coord3, Arc<Section>>,
    /// Suma de `byte_size` de `base`, mantenida al insertar y quitar: `publish` la copia en
    /// vez de recorrer todas las secciones en cada tick sucio.
    base_bytes: usize,
    /// Secciones cuyas celdas del jugador ya están instaladas en `edits` (memo, no autoridad).
    known: BTreeSet<Coord3>,
    /// Orden FIFO de `known`: la primera entrada es la sección recordada hace más tiempo y
    /// la primera candidata a desalojo. Sin duplicados: solo se añade cuando `known` la acepta.
    known_order: VecDeque<Coord3>,
    /// Entradas de `known` que **no** están en `base` (secciones descargadas). Se mantiene de
    /// forma incremental para que el recorte sea O(1) cuando no hay nada que recortar: es lo que
    /// se compara con `known_limit`.
    known_stale: usize,
    /// Tope efectivo de las entradas no residentes. Nace en el tope declarado
    /// `KNOWN_SECTIONS_LIMIT`; los tests lo bajan para no tener que cargar miles de secciones.
    known_limit: usize,
    /// Raster cacheado por sección (terreno con las ediciones aplicadas). Solo por clave.
    raster: FastMap<Coord3, Arc<Section>>,
    /// Suma de `byte_size` de `raster`, mantenida igual que `base_bytes`.
    raster_bytes: usize,
    world: Option<WorldKey>,
    sequence: u64,
    dirty: bool,
    rehash: bool,
    output: PublishedBlocks,
}
impl Default for BlockAuthority {
    fn default() -> Self {
        Self {
            edits: BoxelEdits::default(),
            base: FastMap::default(),
            base_bytes: 0,
            known: BTreeSet::new(),
            known_order: VecDeque::new(),
            known_stale: 0,
            known_limit: KNOWN_SECTIONS_LIMIT,
            raster: FastMap::default(),
            raster_bytes: 0,
            world: None,
            sequence: 0,
            dirty: false,
            rehash: false,
            output: PublishedBlocks::default(),
        }
    }
}
impl BlockAuthority {
    /// Devuelve las celdas que deben despertar el agua antes de Scheduled.
    pub fn apply(&mut self, command: &BlockCommand, tiles: &TileMap) -> Vec<Cell> {
        self.dirty |= !matches!(command, BlockCommand::Acknowledge(_));
        match command {
            BlockCommand::Acknowledge(sequence) => {
                self.output.confirmations.retain(|c| c.sequence > *sequence)
            }
            BlockCommand::Bootstrap { edits, world } => {
                self.edits = edits.clone();
                self.rehash = true;
                self.world = Some(*world);
                // `edited_sections` ya sale ordenado por coordenada, así que la cola FIFO
                // queda determinista sin ordenar nada.
                for (coord, _) in edits.edited_sections() {
                    // El valor de retorno no importa aquí: el bootstrap parte de un índice
                    // vacío, así que todas las secciones son nuevas.
                    let _ = self.remember(coord);
                }
            }
            BlockCommand::Load {
                coord,
                base,
                generated,
                player,
            } => {
                let (before_hash, before_bytes) = section_fingerprint(&self.edits, *coord);
                let was_resident = self.base.contains_key(coord);
                let was_known = self.known.contains(coord);
                self.base_bytes = self.base_bytes.saturating_add(base.byte_size());
                if let Some(old) = self.base.insert(*coord, Arc::clone(base)) {
                    self.base_bytes = self.base_bytes.saturating_sub(old.byte_size());
                }
                if let Some(shapes) = generated {
                    self.edits.install_generated(*coord, Arc::clone(shapes));
                }
                if self.remember(*coord) {
                    self.edits.install_cells(
                        *coord,
                        player
                            .iter()
                            .flat_map(|section| section.cells())
                            .map(|(p, v)| (*p, v.clone())),
                    );
                }
                // Si la sección vuelve a estar cargada, deja de contar como olvidable.
                if !was_resident && was_known {
                    self.known_stale = self.known_stale.saturating_sub(1);
                }
                let (after_hash, after_bytes) = section_fingerprint(&self.edits, *coord);
                self.output.stats.hash ^= before_hash ^ after_hash;
                self.output.stats.registry_payload_bytes = self
                    .output
                    .stats
                    .registry_payload_bytes
                    .saturating_sub(before_bytes)
                    .saturating_add(after_bytes);
                self.drop_raster(*coord);
            }
            BlockCommand::Unload(coord) => {
                if let Some(old) = self.base.remove(coord) {
                    self.base_bytes = self.base_bytes.saturating_sub(old.byte_size());
                }
                self.drop_raster(*coord);
                self.edits.remove_generated(*coord);
                // Al salir de residente la entrada pasa a contar como olvidable; el recorte se
                // hace aquí para que el tope se cumpla en reposo. Es O(1) mientras no haya que
                // recortar, que es el caso normal.
                if self.known.contains(coord) {
                    self.known_stale += 1;
                }
                self.trim_known();
                // La entrada de `known` se queda a propósito: al recargar, `player` es el
                // espejo predictivo y puede llevar predicciones sin confirmar; reinstalarlas
                // sustituiría la autoridad por el espejo (D-1). La cota la pone el desalojo
                // FIFO del índice, no la descarga.
            }
            BlockCommand::Import { bytes, world } => {
                if self.world != Some(*world) {
                    self.output.stats.rejected += 1;
                    return Vec::new();
                }
                if let Ok(log) = EditLog::decode(bytes, world) {
                    if log.apply_to(&mut self.edits).is_ok() {
                        self.rehash = true;
                        self.raster.clear();
                        self.raster_bytes = 0;
                    }
                }
            }
            BlockCommand::Edit { sequence, cells } => {
                let materials: BTreeSet<_> = cells
                    .iter()
                    .flat_map(|c| c.after.iter())
                    .flat_map(|parts| parts.pieces())
                    .map(|piece| piece.block)
                    .collect();
                let accepted = materials
                    .iter()
                    .all(|&block| (0..6).all(|face| tiles.try_layer(block, face).is_some()))
                    && self.sequence.checked_add(1) == Some(*sequence)
                    && cells.windows(2).all(|pair| pair[0].cell < pair[1].cell)
                    && cells.iter().all(|change| self.valid(change));
                self.sequence = self.sequence.max(*sequence);
                if accepted {
                    for change in cells {
                        self.set(change.cell, change.after.clone());
                    }
                } else {
                    self.output.stats.rejected += 1;
                }
                let values = cells
                    .iter()
                    .map(|c| (c.cell, self.edits.player_cell(c.cell).cloned()))
                    .collect::<Vec<_>>();
                if !accepted {
                    self.output.cells.extend(values.iter().cloned());
                }
                self.output.confirmations.push(Confirmation {
                    sequence: *sequence,
                    accepted,
                    cells: values.into(),
                });
                return if accepted {
                    cells.iter().map(|c| c.cell).collect()
                } else {
                    Vec::new()
                };
            }
        }
        Vec::new()
    }
    fn valid(&self, change: &CellEdit) -> bool {
        self.base
            .contains_key(&change.cell.map(|v| v.div_euclid(32)))
            && !self.edits.is_bedrock(change.cell[1])
            && self.edits.player_cell(change.cell) == change.before.as_ref()
    }
    pub fn set(&mut self, cell: Cell, value: Option<CellParts>) {
        self.set_with_origin(cell, value, ChangeOrigin::Player);
    }

    /// ¿La celda es del fondo no editable del mundo?
    #[inline]
    pub fn is_bedrock(&self, cell: Cell) -> bool {
        self.edits.is_bedrock(cell[1])
    }

    /// ¿La celda efectiva tiene piezas que no forman un bloque completo 16³?
    ///
    /// Usa `edits.cell`, que ya superpone las formas generadas y las ediciones del jugador. Una
    /// celda con piezas parciales (losa, escalón, rama) no es ni aire ni su terreno base, así
    /// que la vista de la cascada la trata como ocupada y ninguna regla la sobrescribe.
    pub fn is_partial(&self, cell: Cell) -> bool {
        match self.edits.cell(cell) {
            None => false,
            Some(parts) => match parts.pieces() {
                [] => false,
                [piece] => !(piece.bounds.min() == [0; 3] && piece.bounds.max() == [16; 3]),
                _ => true,
            },
        }
    }

    /// Aplica un **bloque** desde la simulación (cascada), calculando el override que toca.
    ///
    /// `set_player_cell(cell, None)` retira el override y deja ver el terreno `base`: si la
    /// arena estaba en `base` (una playa generada, sin edición previa), vaciar la celda con
    /// `None` no hacía nada y un `Move` copiaba la arena al destino sin quitarla del origen
    /// (duplicación infinita). Aquí se decide el valor con la misma regla que
    /// `BoxelEdits::edit`:
    ///
    /// * si la celda ya es lo que el terreno produce sin ediciones, **no** se guarda override
    ///   (si no, una columna de 200 celdas dejaría 200 celdas vacías en el registro);
    /// * si hay una forma generada debajo, se guarda siempre explícita (es la huella de «aquí
    ///   ya no hay rama»);
    /// * si no, se guarda el bloque (o aire explícito sobre terreno sólido).
    ///
    /// Devuelve `false` sin escribir nada si:
    ///
    /// * la sección no está cargada o la celda es bedrock: la simulación no crea overrides fuera
    ///   de la autoridad ni rompe el fondo del mundo;
    /// * la celda tiene piezas parciales (del jugador o generadas, ver [`Self::is_partial`]): una
    ///   regla no puede sobrescribir una losa ni una rama fina;
    /// * `block` no es aire y no es sólido: `CellParts::from_block` lo convertiría en aire en
    ///   silencio. **Limitación conocida:** solo los bloques sólidos y el aire son escribibles desde
    ///   la simulación; el agua y las plantas no. P6 (cultivos) tendrá que levantar esta restricción.
    pub fn set_block_from_simulation(&mut self, cell: Cell, block: vx_core::BlockId) -> bool {
        if self.is_partial(cell) || (block != vx_core::AIR && !vx_core::boxels::is_solid(block)) {
            return false;
        }
        self.set_parts_from_simulation(cell, CellParts::from_block(block))
    }

    /// Aplica una forma válida desde la simulación y la publica por la autoridad de bloques.
    pub(super) fn set_parts_from_simulation(&mut self, cell: Cell, parts: CellParts) -> bool {
        let coord = cell.map(|v| v.div_euclid(32));
        let base_block = {
            let Some(base) = self.base.get(&coord) else {
                return false;
            };
            let local = cell.map(|v| v.rem_euclid(32) as usize);
            base.get(local[0], local[1], local[2])
        };
        let value = if !self.edits.has_generated(cell) && parts_match_base(&parts, base_block) {
            None
        } else {
            Some(parts)
        };
        self.set_with_origin(cell, value, ChangeOrigin::Simulation)
    }

    fn set_with_origin(
        &mut self,
        cell: Cell,
        value: Option<CellParts>,
        origin: ChangeOrigin,
    ) -> bool {
        let coord = cell.map(|v| v.div_euclid(32));
        if !self.base.contains_key(&coord) || self.edits.is_bedrock(cell[1]) {
            return false;
        }
        let (before_hash, before_bytes) = cell_fingerprint(cell, self.edits.player_cell(cell));
        // `set_player_cell` guarda `value` o, si es `None`, la forma generada; `player_cell`
        // devuelve esa celda salvo que coincida con la generada (entonces no es una edición).
        // El valor publicado se deriva de `value` sin volver a consultar el registro: una
        // búsqueda menos por cambio y ningún clon cuando la celda vuelve al terreno.
        let after = match &value {
            None => None,
            Some(parts) => (self.edits.generated_at(cell) != Some(parts)).then(|| parts.clone()),
        };
        self.edits.set_player_cell(cell, value);
        let (after_hash, after_bytes) = cell_fingerprint(cell, after.as_ref());
        self.output.stats.hash ^= before_hash ^ after_hash;
        self.output.stats.registry_payload_bytes = self
            .output
            .stats
            .registry_payload_bytes
            .saturating_sub(before_bytes)
            .saturating_add(after_bytes);
        // R2: parchear el raster cacheado en vez de invalidarlo. Reconstruir una sección de
        // 32³ cuesta 32 768 lecturas de `edits`; con la cascada tocando hasta 8 secciones por
        // tick eso no cabe en el presupuesto.
        if !self.patch_raster(cell, after.as_ref()) {
            self.drop_raster(coord);
        }
        // Un solo mapa de valores: la última escritura autoritativa manda y `sim_cells` solo
        // recuerda de quién fue. Así una edición del jugador posterior a un cambio de la
        // cascada (o al revés) no deja un valor obsoleto en el otro mapa.
        self.output.cells.insert(cell, after);
        match origin {
            ChangeOrigin::Player => {
                self.output.sim_cells.remove(&cell);
            }
            ChangeOrigin::Simulation => {
                self.output.sim_cells.insert(cell);
            }
        }
        self.dirty = true;
        true
    }

    /// Parchea el raster cacheado de la sección con el cambio, si se puede.
    ///
    /// Solo vale cuando el bloque efectivo de la celda ya está en la paleta de la sección; si
    /// no, devuelve `false` y el llamante invalida el raster. El bloque efectivo es:
    ///
    /// * con override de aire explícito (`CellParts::default()`), **aire** — antes caía en el
    ///   `_` y tiraba el raster 32³ entero por un hueco sobre terreno sólido;
    /// * con override de bloque completo, ese bloque;
    /// * sin override, lo que da el terreno `base` en esa celda — **no** aire — salvo que haya
    ///   una forma generada, que es la que se vería y no se puede parchear.
    fn patch_raster(&mut self, cell: Cell, value: Option<&CellParts>) -> bool {
        let coord = cell.map(|v| v.div_euclid(32));
        let local = cell.map(|v| v.rem_euclid(32) as usize);
        let block = match value {
            None => {
                if self.edits.has_generated(cell) {
                    return false;
                }
                let Some(base) = self.base.get(&coord) else {
                    return false;
                };
                base.get(local[0], local[1], local[2])
            }
            Some(parts) => match parts.pieces() {
                [] => vx_core::AIR,
                [piece] if piece.bounds.min() == [0; 3] && piece.bounds.max() == [16; 3] => {
                    piece.block
                }
                _ => return false,
            },
        };
        let Some(section) = self.raster.get_mut(&coord) else {
            return false;
        };
        let section = Arc::make_mut(section);
        section.set(local[0], local[1], local[2], block)
    }

    /// Bloque autoritativo de una celda, o `None` si su sección no está cargada.
    /// F8-D1b: captura las secciones con formas de `column` para guardarlas.
    ///
    /// Corre dentro del tick (`Phase::Inputs`), así que solo clona `Arc`: la codificación la
    /// hace el hilo de E/S con [`vx_core::save::capture::ColumnSave::encode`]. La autoridad
    /// es la fuente: las predicciones sin confirmar del espejo no pueden colarse.
    pub fn capture_column(
        &self,
        column: Coord2,
        sy: std::ops::RangeInclusive<i32>,
    ) -> vx_core::save::capture::ColumnCapture {
        vx_core::save::capture::ColumnCapture::capture(column, sy, &self.edits, |coord| {
            self.base.get(&coord).cloned()
        })
    }

    pub fn block_at(&self, cell: [i32; 3]) -> Option<vx_core::BlockId> {
        let coord = cell.map(|v| v.div_euclid(32));
        let base = self.base.get(&coord)?;
        let local = cell.map(|v| v.rem_euclid(32) as usize);
        Some(block_with_player_edit(
            &self.edits,
            cell,
            base.get(local[0], local[1], local[2]),
        ))
    }

    /// ¿Está cargada la sección de esta celda?
    pub fn is_loaded(&self, cell: [i32; 3]) -> bool {
        self.base.contains_key(&cell.map(|v| v.div_euclid(32)))
    }

    /// Terreno base cargado de una sección (solo lectura, para consultas rápidas de paleta).
    pub(super) fn base_section(&self, coord: Coord3) -> Option<&Arc<Section>> {
        self.base.get(&coord)
    }
    pub fn terrain(&mut self, coord: Coord3) -> Option<Arc<Section>> {
        if let Some(cached) = self.raster.get(&coord) {
            return Some(Arc::clone(cached));
        }
        let base = self.base.get(&coord)?;
        let Some(edits) = self.edits.edited_section(coord) else {
            return Some(Arc::clone(base));
        };
        let section = Arc::new(Section::from_fn(|x, y, z| {
            match edits.get([x as u8, y as u8, z as u8]).map(|p| p.pieces()) {
                Some([]) => vx_core::AIR,
                Some([piece]) if piece.bounds.min() == [0; 3] && piece.bounds.max() == [16; 3] => {
                    piece.block
                }
                _ => base.get(x, y, z),
            }
        }));
        self.raster_bytes = self.raster_bytes.saturating_add(section.byte_size());
        if let Some(old) = self.raster.insert(coord, Arc::clone(&section)) {
            self.raster_bytes = self.raster_bytes.saturating_sub(old.byte_size());
        }
        self.dirty = true;
        Some(section)
    }

    /// Quita el raster cacheado de una sección y descuenta sus bytes.
    fn drop_raster(&mut self, coord: Coord3) {
        if let Some(old) = self.raster.remove(&coord) {
            self.raster_bytes = self.raster_bytes.saturating_sub(old.byte_size());
        }
    }

    /// Lo que hace falta para leer bloques de una sección sin volver a buscarla: su terreno
    /// base (o `None` si no está cargada) y si es **lisa**, es decir, sin ninguna celda con
    /// formas (ni del jugador ni generadas). En una sección lisa el bloque efectivo es el del
    /// terreno base y ninguna celda es parcial.
    fn probe_section(&self, coord: Coord3) -> (Option<Arc<Section>>, bool) {
        let base = self.base.get(&coord).cloned();
        let plain = self.edits.snapshot(coord).is_none();
        (base, plain)
    }
    pub fn publish(&mut self, tick: u64) -> PublishedBlocks {
        if self.dirty {
            if self.rehash {
                let (hash, bytes) = registry_fingerprint(&self.edits);
                self.output.stats.hash = hash;
                self.output.stats.registry_payload_bytes = bytes;
                self.rehash = false;
            }
            self.output.stats.base_sections = self.base.len();
            self.output.stats.shared_base_bytes = self.base_bytes;
            // `known` cuesta dos coordenadas por sección recordada: la pertenencia del
            // conjunto y su posición en la cola FIFO de desalojo.
            self.output.stats.index_bytes = self.base.len()
                * (std::mem::size_of::<Coord3>() + std::mem::size_of::<Arc<Section>>())
                + (self.known.len() + self.known_order.len()) * std::mem::size_of::<Coord3>();
            self.output.stats.raster_bytes = self.raster_bytes;
            self.dirty = false;
        }
        self.output.stats.tick = tick;
        self.output.stats.sequence = self.sequence;
        // El consumidor puede haber drenado otro subsistema sin aplicar bloques.
        // Hasta su acuse se repiten las confirmaciones y el valor autoritativo ACTUAL.
        for confirmation in &self.output.confirmations {
            for (cell, _) in confirmation.cells.iter() {
                if self.output.cells.contains_key(cell) {
                    continue;
                }
                let value = self.edits.player_cell(*cell).cloned();
                self.output.cells.insert(*cell, value);
                // Republicada por una confirmación del jugador: no puede quedar marcada
                // como cambio de la simulación.
                self.output.sim_cells.remove(cell);
            }
        }
        PublishedBlocks {
            confirmations: self.output.confirmations.clone(),
            cells: std::mem::take(&mut self.output.cells),
            sim_cells: std::mem::take(&mut self.output.sim_cells),
            stats: self.output.stats,
        }
    }
    /// Recuerda una sección como «celdas del jugador ya instaladas» y devuelve si era nueva.
    ///
    /// La entrada se añade al final de la cola FIFO y, si el índice supera el tope, se
    /// desaloja lo más antiguo (`trim_known`). No instala ni borra celdas: de eso se encarga
    /// el llamante.
    #[must_use]
    fn remember(&mut self, coord: Coord3) -> bool {
        if !self.known.insert(coord) {
            return false;
        }
        self.known_order.push_back(coord);
        // En `Load` la sección ya está en `base`; en `Bootstrap` todavía no, y entonces la
        // entrada nace como olvidable.
        if !self.base.contains_key(&coord) {
            self.known_stale += 1;
        }
        self.trim_known();
        true
    }

    /// Devuelve al tope las entradas **no residentes** de `known`, desalojando la sección
    /// recordada hace más tiempo.
    ///
    /// El tope cuenta solo lo descargado: una sección cargada **nunca** es candidata, porque su
    /// recarga reinstalaría el espejo del jugador, que puede llevar predicciones sin confirmar
    /// (D-1). Desalojar **no** borra ediciones: solo olvida que `player.cells` ya estaba
    /// instalado. Las secciones con una confirmación sin acusar se saltan (son las únicas cuyo
    /// contenido puede diferir del espejo ahora mismo) y se reintentan en el siguiente recorte.
    ///
    /// Es O(1) cuando no hay nada que recortar, que es el caso normal: el recorte solo recorre
    /// la cola cuando `known_stale` supera el tope.
    fn trim_known(&mut self) {
        if self.known_stale <= self.known_limit {
            return;
        }
        let in_flight = self.in_flight_sections();
        while self.known_stale > self.known_limit {
            let Some(coord) = self.oldest_evictable(&in_flight) else {
                // Todas las olvidables están en vuelo: se reintenta en el siguiente recorte.
                break;
            };
            if !self.known.remove(&coord) {
                // La cola y el conjunto se mantienen sincronizados por construcción; si algo
                // los separara, cortar evita un bucle infinito y la próxima carga reintenta.
                break;
            }
            self.known_stale -= 1;
            self.output.stats.known_evictions = self.output.stats.known_evictions.saturating_add(1);
        }
    }

    /// Secciones con alguna edición todavía sin acusar por el espejo.
    fn in_flight_sections(&self) -> BTreeSet<Coord3> {
        self.output
            .confirmations
            .iter()
            .flat_map(|confirmation| confirmation.cells.iter())
            .map(|(cell, _)| cell.map(|v| v.div_euclid(32)))
            .collect()
    }

    /// Primera sección de la cola FIFO que se puede olvidar: **descargada** y sin una edición
    /// en vuelo. Las cargadas no son candidatas nunca y las que están en vuelo se saltan (se
    /// reintentan en el siguiente recorte). Devuelve `None` si no hay ninguna.
    ///
    /// Las descartadas vuelven al final de la cola: siguen siendo candidatas, pero no las
    /// primeras, así que el orden es determinista (FIFO entre iguales).
    fn oldest_evictable(&mut self, in_flight: &BTreeSet<Coord3>) -> Option<Coord3> {
        let len = self.known_order.len();
        for _ in 0..len {
            let coord = self.known_order.pop_front()?;
            if !self.base.contains_key(&coord) && !in_flight.contains(&coord) {
                return Some(coord);
            }
            self.known_order.push_back(coord);
        }
        None
    }
}

/// Entradas del memo de secciones: una por paridad de cada eje.
const MEMO_SLOTS: usize = 8;

/// Una sección ya resuelta: su terreno base y si es lisa (ver `BlockAuthority::probe_section`).
struct MemoEntry {
    coord: Coord3,
    base: Option<Arc<Section>>,
    plain: bool,
}

/// Memo de secciones para leer muchos bloques seguidos de la autoridad.
///
/// Leer un bloque con [`BlockAuthority::block_at`] cuesta tres búsquedas por coordenada (el
/// terreno base, la capa de formas y la capa generada). La cascada y los cultivos leen miles
/// de celdas por tick que caen en unas pocas secciones, y casi todas son **lisas** (sin
/// formas): con la sección resuelta una vez, cada lectura es un acceso directo a su terreno.
///
/// Es una tabla de ocho entradas indexada por la paridad de la sección en cada eje, de modo
/// que una sección y sus seis vecinas nunca comparten entrada (leer una celda de borde y sus
/// vecinos no expulsa nada).
///
/// **Validez.** El memo guarda datos derivados de la autoridad y **no** se entera de sus
/// cambios: quien lo use tiene que llamar a [`SectionMemo::clear`] después de cualquier
/// escritura (un cambio de celda puede convertir una sección lisa en una con formas) y no
/// puede conservarlo entre comandos de carga o descarga. Los dos usuarios lo crean dentro de
/// una fase del tick y lo tiran al salir.
#[derive(Default)]
pub(super) struct SectionMemo {
    slots: std::cell::RefCell<[Option<MemoEntry>; MEMO_SLOTS]>,
}

impl SectionMemo {
    #[inline]
    fn slot(coord: Coord3) -> usize {
        ((coord[0] & 1) | ((coord[1] & 1) << 1) | ((coord[2] & 1) << 2)) as usize
    }

    /// Olvida todo. Hay que llamarlo después de escribir en la autoridad.
    pub(super) fn clear(&self) {
        *self.slots.borrow_mut() = Default::default();
    }

    /// Aplica `read` a la entrada de la sección, resolviéndola si no estaba.
    #[inline]
    fn with<R>(
        &self,
        authority: &BlockAuthority,
        coord: Coord3,
        read: impl FnOnce(&MemoEntry) -> R,
    ) -> R {
        let mut slots = self.slots.borrow_mut();
        let slot = &mut slots[Self::slot(coord)];
        match slot {
            Some(entry) if entry.coord == coord => read(entry),
            _ => {
                let (base, plain) = authority.probe_section(coord);
                read(slot.insert(MemoEntry { coord, base, plain }))
            }
        }
    }

    /// ¿Está cargada la sección de la celda? Igual que [`BlockAuthority::is_loaded`].
    #[inline]
    pub(super) fn is_loaded(&self, authority: &BlockAuthority, cell: Cell) -> bool {
        self.with(authority, cell.map(|v| v.div_euclid(32)), |entry| {
            entry.base.is_some()
        })
    }

    /// Bloque autoritativo de la celda. Igual que [`BlockAuthority::block_at`].
    #[inline]
    pub(super) fn block_at(
        &self,
        authority: &BlockAuthority,
        cell: Cell,
    ) -> Option<vx_core::BlockId> {
        let fast = self.with(authority, cell.map(|v| v.div_euclid(32)), |entry| {
            let Some(base) = &entry.base else {
                return Some(None);
            };
            if !entry.plain {
                return None;
            }
            let local = cell.map(|v| v.rem_euclid(32) as usize);
            Some(Some(base.get(local[0], local[1], local[2])))
        });
        match fast {
            Some(block) => block,
            // Sección con formas: el camino completo, que superpone las ediciones.
            None => authority.block_at(cell),
        }
    }

    /// ¿La celda tiene piezas parciales? Igual que [`BlockAuthority::is_partial`].
    #[inline]
    pub(super) fn is_partial(&self, authority: &BlockAuthority, cell: Cell) -> bool {
        let plain = self.with(authority, cell.map(|v| v.div_euclid(32)), |entry| {
            entry.plain
        });
        !plain && authority.is_partial(cell)
    }
}

/// ¿La celda es idéntica a lo que el terreno `base` ya produce sin ediciones?
///
/// Misma regla que `CellParts::matches_base` de vx-core (que es `pub(crate)`): solo aire y
/// sólidos tienen esa forma implícita. Un aire explícito sobre agua o una planta es una
/// edición real (quita lo que había).
fn parts_match_base(parts: &CellParts, base: vx_core::BlockId) -> bool {
    if base == vx_core::AIR {
        parts.pieces().is_empty()
    } else {
        vx_core::boxels::is_solid(base) && *parts == CellParts::from_block(base)
    }
}

/// Huella por celda, independiente de punteros, reloj, plataforma y orden de inserción.
/// XOR permite actualizar solo el delta. La igualdad del códec se verifica aparte.
fn cell_fingerprint(cell: Cell, value: Option<&CellParts>) -> (u64, usize) {
    section_cell_fingerprint(
        cell.map(|v| v.div_euclid(32)),
        cell.map(|v| v.rem_euclid(32) as u8),
        value,
    )
}
fn section_cell_fingerprint(
    coord: Coord3,
    local: [u8; 3],
    value: Option<&CellParts>,
) -> (u64, usize) {
    let Some(parts) = value else { return (0, 0) };
    let mut hash = 0xcbf29ce484222325u64;
    let mut feed = |byte: u8| {
        hash = (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3);
    };
    for v in coord {
        for byte in v.to_le_bytes() {
            feed(byte);
        }
    }
    for byte in local {
        feed(byte);
    }
    for byte in (parts.pieces().len() as u64).to_le_bytes() {
        feed(byte);
    }
    for piece in parts.pieces() {
        for byte in piece
            .bounds
            .min()
            .into_iter()
            .chain(piece.bounds.max())
            .chain(piece.block.to_le_bytes())
        {
            feed(byte);
        }
    }
    (
        hash,
        std::mem::size_of::<Cell>()
            + std::mem::size_of::<CellParts>()
            + std::mem::size_of_val(parts.pieces()),
    )
}
fn registry_fingerprint(edits: &BoxelEdits) -> (u64, usize) {
    let (mut hash, mut bytes) = (0, 0);
    for (coord, section) in edits.edited_sections() {
        for (local, parts) in section.cells() {
            let (h, b) = section_cell_fingerprint(coord, *local, Some(parts));
            hash ^= h;
            bytes += b;
        }
    }
    (hash, bytes)
}

/// Una carga solo puede cambiar los overrides de su sección, no los del mundo entero.
fn section_fingerprint(edits: &BoxelEdits, coord: Coord3) -> (u64, usize) {
    let (mut hash, mut bytes) = (0, 0);
    if let Some(section) = edits.edited_section(coord) {
        for (local, parts) in section.cells() {
            let (h, b) = section_cell_fingerprint(coord, *local, Some(parts));
            hash ^= h;
            bytes += b;
        }
    }
    (hash, bytes)
}

/// Solo retiene base autoritativa para las celdas que aún tienen predicciones.
pub(super) struct BlockMirror {
    pub world: WorldKey,
    pub pending: BTreeMap<u64, Vec<CellEdit>>,
    pub sent: BTreeSet<Coord3>,
    base: BTreeMap<Cell, Option<CellParts>>,
    pub sequence: u64,
    pub divergences: u64,
    pub applying: bool,
    pub stats: BlockStats,
}
impl BlockMirror {
    pub fn new(world: WorldKey) -> Self {
        Self {
            world,
            pending: BTreeMap::new(),
            sent: BTreeSet::new(),
            base: BTreeMap::new(),
            sequence: 0,
            divergences: 0,
            applying: false,
            stats: BlockStats::default(),
        }
    }
    pub fn predict(&mut self, cells: Vec<CellEdit>) -> BlockCommand {
        self.sequence += 1;
        for cell in &cells {
            self.base
                .entry(cell.cell)
                .or_insert_with(|| cell.before.clone());
        }
        self.pending.insert(self.sequence, cells.clone());
        BlockCommand::Edit {
            sequence: self.sequence,
            cells,
        }
    }
    pub fn confirmed<'a>(
        &self,
        mirror: &'a BoxelEdits,
        column: Option<Coord2>,
    ) -> Cow<'a, BoxelEdits> {
        let cells: Vec<_> = self
            .base
            .iter()
            .filter(|(cell, _)| {
                column.is_none_or(|c| c == [cell[0].div_euclid(32), cell[2].div_euclid(32)])
            })
            .collect();
        if cells.is_empty() {
            return Cow::Borrowed(mirror);
        }
        let mut copy = mirror.clone();
        for (cell, value) in cells {
            copy.set_player_cell(*cell, value.clone());
        }
        Cow::Owned(copy)
    }
    pub fn reconcile(
        &mut self,
        mirror: &mut BoxelEdits,
        delta: PublishedBlocks,
    ) -> Vec<(CellChange, ChangeOrigin)> {
        let PublishedBlocks {
            confirmations,
            cells,
            sim_cells,
            stats,
        } = delta;
        self.stats = stats;
        // Celdas que el jugador confirma en este delta: una confirmación es una escritura del
        // jugador y su origen manda sobre el de la simulación.
        let confirmed: BTreeSet<Cell> = confirmations
            .iter()
            .flat_map(|confirmation| confirmation.cells.iter().map(|(cell, _)| *cell))
            .collect();
        let mut affected = cells;
        for confirmation in confirmations {
            if let Some(prediction) = self.pending.remove(&confirmation.sequence) {
                if !confirmation.accepted
                    || prediction
                        .iter()
                        .map(|c| (&c.cell, &c.after))
                        .ne(confirmation.cells.iter().map(|(c, v)| (c, v)))
                {
                    self.divergences += 1;
                }
                for change in prediction {
                    affected
                        .entry(change.cell)
                        .or_insert_with(|| self.base.get(&change.cell).cloned().unwrap_or(None));
                }
            }
        }
        // `base` guarda el valor autoritativo de las celdas con predicción viva: se refresca
        // con el delta para que un rechazo posterior restaure el valor de ahora y no el de
        // antes de la predicción (incluidos los cambios de la cascada).
        for (cell, value) in &affected {
            if let Some(base) = self.base.get_mut(cell) {
                *base = value.clone();
            }
        }
        let mut latest = BTreeMap::new();
        for cells in self.pending.values() {
            for cell in cells {
                if affected.contains_key(&cell.cell) {
                    latest.insert(cell.cell, cell.after.clone());
                }
            }
        }
        let mut changes = Vec::new();
        for (cell, value) in affected {
            // Una predicción viva manda en el espejo hasta su acuse; si no, parpadearía.
            let next = if let Some(predicted) = latest.remove(&cell) {
                predicted
            } else {
                self.base.remove(&cell);
                value
            };
            if let Some(change) = mirror.set_player_cell(cell, next) {
                // R3/A7: la cascada va por el camino normal; el jugador, por el urgente.
                let origin = if sim_cells.contains(&cell) && !confirmed.contains(&cell) {
                    ChangeOrigin::Simulation
                } else {
                    ChangeOrigin::Player
                };
                changes.push((change, origin));
            }
        }
        changes
    }
}

impl Streamer {
    /// El camino del clic solo revisa las secciones que toca su forma. La primera
    /// inicialización ya transfirió el resto; no se recorre el mundo por edición.
    pub(super) fn start_block_edit(
        &mut self,
        origin: [i64; 3],
        shape: &vx_core::boxels::Shape,
    ) -> Result<(), vx_core::boxels::ShapeError> {
        self.ensure_sim().map(|_| ()).map_err(|error| {
            eprintln!("[blocks] {error}");
            vx_core::boxels::ShapeError::Coordinate
        })?;
        let mut coords = BTreeSet::new();
        for &bounds in shape.boxes() {
            let mut lo = [0; 3];
            let mut hi = [0; 3];
            for axis in 0..3 {
                lo[axis] = i32::try_from(
                    (i128::from(origin[axis]) + i128::from(bounds.min()[axis])).div_euclid(512),
                )
                .map_err(|_| vx_core::boxels::ShapeError::Coordinate)?;
                hi[axis] = i32::try_from(
                    (i128::from(origin[axis]) + i128::from(bounds.max()[axis]) - 1).div_euclid(512),
                )
                .map_err(|_| vx_core::boxels::ShapeError::Coordinate)?;
            }
            for x in lo[0]..=hi[0] {
                for y in lo[1]..=hi[1] {
                    for z in lo[2]..=hi[2] {
                        let coord = [x, y, z];
                        if !self.blocks.sent.contains(&coord) {
                            coords.insert(coord);
                        }
                    }
                }
            }
        }
        for coord in coords {
            self.send_block_load(coord);
        }
        Ok(())
    }
    pub(super) fn send_block_command(&mut self, command: BlockCommand) {
        if let BlockCommand::Unload(coord) = &command {
            self.blocks.sent.remove(coord);
        }
        if let Some(host) = &mut self.sim {
            host.send(super::simulation::SimulationCommand::Blocks(command));
        }
    }
    pub(super) fn send_block_load(&mut self, coord: Coord3) {
        if self.sim.is_none() {
            return;
        }
        if let Some(base) = self.loaded.get(&coord) {
            self.blocks.sent.insert(coord);
            self.send_block_command(BlockCommand::Load {
                coord,
                base: Arc::clone(base),
                generated: self.edits.generated_snapshot(coord),
                player: self.edits.edited_section(coord),
            });
        }
    }
    pub(super) fn predict_blocks(&mut self, changes: &[CellChange]) {
        let cells = changes
            .iter()
            .map(|change| CellEdit {
                cell: change.cell,
                before: change.before.clone().filter(|before| {
                    self.edits
                        .generated_snapshot(change.cell.map(|v| v.div_euclid(32)))
                        .and_then(|s| s.get(change.cell.map(|v| v.rem_euclid(32) as u8)).cloned())
                        .as_ref()
                        != Some(before)
                }),
                after: self.edits.player_cell(change.cell).cloned(),
            })
            .collect();
        let command = self.blocks.predict(cells);
        self.send_block_command(command);
    }
    pub(super) fn apply_block_delta(&mut self, delta: PublishedBlocks) {
        // El inventario decide con la confirmación real, no con la predicción: guarda el
        // resultado de cada secuencia antes de que `reconcile` consuma el delta.
        self.confirmed_edits
            .extend(delta.confirmations.iter().map(|c| (c.sequence, c.accepted)));
        let sequence = delta.confirmations.iter().map(|c| c.sequence).max();
        // `sim_cells ⊆ cells.keys()` por construcción, pero la unión se hace explícita: los
        // cambios de la cascada también tienen que marcarse para guardar.
        let acknowledged: Vec<_> = delta
            .cells
            .keys()
            .chain(delta.sim_cells.iter())
            .copied()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .map(|cell| CellChange { cell, before: None })
            .collect();
        let changes = self.blocks.reconcile(&mut self.edits, delta);
        if let Some(sequence) = sequence {
            self.send_block_command(BlockCommand::Acknowledge(sequence));
        }
        if self.save.is_some() && !acknowledged.is_empty() {
            // Distingue este checkpoint confirmado de otro que pudo escribir la base
            // anterior mientras la predicción seguía pendiente.
            self.edit_serial = self.edit_serial.saturating_add(1);
            self.save_mark_changes(&acknowledged, self.edit_serial);
        }
        if changes.is_empty() {
            return;
        }
        // R3/A7: los cambios del jugador van por el camino urgente (y cuentan para la
        // latencia de edición); los nacidos en la cascada, por el normal.
        let (player, simulation): (Vec<_>, Vec<_>) = changes
            .into_iter()
            .partition(|(_, origin)| *origin == ChangeOrigin::Player);
        self.blocks.applying = true;
        let revision = self.edit_serial.saturating_add(1);
        if !player.is_empty() {
            let changes = player.into_iter().map(|(change, _)| change).collect();
            self.mark_shape_changes(changes, revision, ChangeOrigin::Player);
        }
        if !simulation.is_empty() {
            let changes = simulation.into_iter().map(|(change, _)| change).collect();
            self.mark_shape_changes(changes, revision, ChangeOrigin::Simulation);
        }
        self.blocks.applying = false;
    }
    pub(super) fn confirmed_block_edits(&self, column: Option<Coord2>) -> Cow<'_, BoxelEdits> {
        self.blocks.confirmed(&self.edits, column)
    }
    pub fn block_stats(&self) -> (BlockStats, u64, usize) {
        (
            self.blocks.stats,
            self.blocks.divergences,
            self.blocks.pending.len(),
        )
    }

    /// Última secuencia de edición enviada y aún sin confirmar.
    ///
    /// El juego la toma antes y después de una edición del jugador: si cambió, la edición
    /// produjo una predicción nueva a la que atar el cambio de inventario.
    pub fn last_pending_sequence(&self) -> Option<u64> {
        self.blocks.pending.keys().next_back().copied()
    }

    /// Confirmaciones resueltas desde la última llamada, como `(secuencia, aceptada)`.
    pub fn take_confirmed_edits(&mut self) -> Vec<(u64, bool)> {
        std::mem::take(&mut self.confirmed_edits)
    }

    /// Inyecta una confirmación para las pruebas del cierre del inventario.
    #[cfg(test)]
    pub fn push_confirmed_edit(&mut self, sequence: u64, accepted: bool) {
        self.confirmed_edits.push((sequence, accepted));
    }
}

#[cfg(test)]
mod memo_tests;
#[cfg(test)]
mod p51_tests;
#[cfg(test)]
mod tests;
