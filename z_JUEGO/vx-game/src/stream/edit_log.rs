//! F8-P4.2: exportar e importar el **registro de ediciones** del streamer.
//!
//! El registro es solo de lo que tocó el jugador (celdas de `BoxelEdits::edited_sections`);
//! las formas generadas (ramas finas de P6b) no viajan: se regeneran al cargar y las celdas
//! del jugador se aplican encima. La API vive aquí, junto a la capa de edición, y **no**
//! depende del guardado en disco (eso es F8-P4.3): solo bytes en memoria.
//!
//! La `WorldKey` la aporta el llamante a propósito: el streamer no conoce la versión del
//! generador ni el rango vertical (los fija `WorldSpec`), y el registro tiene que rechazar
//! otra semilla, otro tipo de mundo u otra versión de generación (D-9) en vez de cargar un
//! mundo distinto.

use super::*;
use vx_core::save::{EditLog, SaveError};
use vx_core::world::WorldKey;

impl Streamer {
    /// Exporta el registro de ediciones del jugador como un registro binario de F8-P4.1.
    ///
    /// Lleva las secciones con celdas del jugador —cargadas o ya descargadas, porque la capa
    /// de sesión las conserva— y **ninguna** forma del generador. `last_tick` es el reloj de
    /// juego que el llamante quiera anotar en la cabecera de cada columna (D-8). Esta API
    /// exporta el espejo predictivo; el guardado de disco usa su vista confirmada (D-1).
    // La API existe desde P4.2 y se conserva independiente de la persistencia porque la
    // aceptación de P4.2 la pide y las pruebas de `p4_tests` la ejercitan.
    #[allow(dead_code)]
    pub fn export_edit_log(&self, world: WorldKey, last_tick: u64) -> Vec<u8> {
        self.export_edit_log_of(&self.edits, world, last_tick)
    }

    /// Como [`Self::export_edit_log`], pero solo con la vista `confirmada` por la autoridad.
    ///
    /// Es la que se usa para conservar una sesión en memoria entre transiciones: una
    /// predicción no confirmada no debe convertirse en autoridad al reabrir.
    pub fn export_confirmed_edit_log(&self, world: WorldKey, last_tick: u64) -> Vec<u8> {
        let confirmed = self.confirmed_block_edits(None);
        self.export_edit_log_of(&confirmed, world, last_tick)
    }

    fn export_edit_log_of(
        &self,
        edits: &vx_core::boxels::BoxelEdits,
        world: WorldKey,
        last_tick: u64,
    ) -> Vec<u8> {
        use vx_core::sim::dormant::DeadlineSystem;
        let mut log = EditLog::from_edits(edits, world, last_tick);
        for (&col, system) in &self.dormant {
            let events = system.export_pending_events();
            if !events.is_empty() {
                let col_tick = self.dormant_synced.get(&col).copied().unwrap_or(last_tick);
                let _ = log.set_column_events(col, col_tick, events);
            }
        }
        log.encode()
    }

    /// Importa un registro **antes** de instalar las formas generadas de esas secciones.
    ///
    /// Con la capa del jugador ya puesta, la generación añade sus ramas por debajo y el
    /// resultado es el mismo que antes de descargar: lo editado encima y lo borrado sigue
    /// borrado (el hueco explícito de la celda tapa la rama). Devuelve cuántas celdas entraron.
    ///
    /// La comprobación de mundo es estricta: semilla, tipo, **versión del generador** y rango
    /// vertical ([`SaveError::ForeignWorld`]).
    #[allow(dead_code)]
    pub fn import_edit_log(&mut self, bytes: &[u8], world: &WorldKey) -> Result<usize, SaveError> {
        use vx_core::sim::dormant::{DeadlineSystem, FurnaceSystem};
        let log = EditLog::decode(bytes, world)?;
        let installed = log.apply_to(&mut self.edits)?;
        let seed = u64::from(world.seed());
        for (&col, column) in log.columns() {
            self.crops_import(col, column.events());
            let furnace: Vec<_> = column
                .events()
                .iter()
                .copied()
                .filter(|event| event.kind == vx_core::sim::dormant::FURNACE_EVENT_KIND)
                .collect();
            if !furnace.is_empty() {
                let system = self
                    .dormant
                    .entry(col)
                    .or_insert_with(|| FurnaceSystem::with_seed(seed));
                let sys_seed = if system.seed() != 0 {
                    system.seed()
                } else {
                    seed
                };
                system.import_pending_events(sys_seed, &furnace);
            }
        }
        self.send_block_command(super::blocks::BlockCommand::Import {
            bytes: bytes.to_vec(),
            world: *world,
        });
        self.macro_note_edits_imported();
        Ok(installed)
    }
}
