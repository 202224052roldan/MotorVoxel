//! Captura barata de columnas para guardarlas fuera del tick (F8-D1b, entrega 7).
//!
//! El registro autoritativo de bloques vive en el hilo de simulación. Producir allí el
//! registro guardado (diff contra lo generado, delta, raster de 32³) metería CPU en el tick,
//! y producirlo en el hilo principal obligaba a reconstruir la vista confirmada del espejo
//! predictivo. La solución es partir el trabajo en dos:
//!
//! 1. [`ColumnCapture::capture`] solo clona `Arc` (sección efectiva, generada y terreno
//!    base) de las secciones con formas de una columna. Es lo único que corre en el tick.
//! 2. [`ColumnSave::encode`] hace el trabajo caro en el hilo que escribe (`vx-save`): el
//!    mismo algoritmo que antes corría en el hilo principal, byte a byte.

use std::collections::BTreeMap;
use std::ops::RangeInclusive;
use std::sync::Arc;

use super::store::ColumnUpdate;
use super::{
    choose_body, EditLog, PendingEvent, SaveError, SectionBody, WaterSection,
    SNAPSHOT_MIN_DELTA_BYTES,
};
use crate::boxels::{is_solid, BoxelEdits, CellParts, ShapeSection};
use crate::sim::degrade::DegradeRecord;
use crate::sim::plants::PlantRecord;
use crate::world::WorldKey;
use crate::{BlockId, Section, AIR, SEC_VOLUME};

/// Una sección con formas tal como estaba en la autoridad al capturarla. Solo guarda `Arc`.
#[derive(Clone, Debug)]
pub struct SectionCapture {
    sy: i32,
    /// Capa efectiva (jugador + generador), como la ve la malla.
    effective: Arc<ShapeSection>,
    /// Copia intacta de lo generado, mientras la sección está cargada.
    generated: Option<Arc<ShapeSection>>,
    /// Terreno generado, para el cuerpo en raster; `None` si la sección no está cargada.
    base: Option<Arc<Section>>,
}

impl SectionCapture {
    /// Celdas propias del jugador: las efectivas que difieren de lo generado.
    fn player_cells(&self) -> BTreeMap<[u8; 3], CellParts> {
        self.effective
            .cells()
            .filter(|(local, parts)| {
                self.generated
                    .as_ref()
                    .is_none_or(|generated| generated.get(**local) != Some(*parts))
            })
            .map(|(local, parts)| (*local, parts.clone()))
            .collect()
    }

    /// Raster de bloques enteros de la sección, o `None` si alguna celda no cabe en él
    /// (piezas parciales, o bloques no sólidos como agua y plantas, que no son del registro).
    fn raster(&self) -> Option<Vec<BlockId>> {
        let base = self.base.as_ref()?;
        let mut raster = Vec::with_capacity(SEC_VOLUME);
        for y in 0..32u8 {
            for z in 0..32u8 {
                for x in 0..32u8 {
                    let mut block = base.get(usize::from(x), usize::from(y), usize::from(z));
                    if let Some(parts) = self.effective.get([x, y, z]) {
                        block = match parts.pieces() {
                            [] => AIR,
                            [piece]
                                if piece.bounds.min() == [0; 3]
                                    && piece.bounds.max() == [16; 3] =>
                            {
                                piece.block
                            }
                            _ => return None,
                        };
                    }
                    if block != AIR && !is_solid(block) {
                        return None;
                    }
                    raster.push(block);
                }
            }
        }
        Some(raster)
    }
}

/// Las secciones con formas de una columna, capturadas en un instante de la autoridad.
#[derive(Clone, Debug, Default)]
pub struct ColumnCapture {
    column: [i32; 2],
    sections: Vec<SectionCapture>,
    /// F8-P6: cultivos de la columna (la autoridad los posee junto a los bloques).
    plants: Vec<PlantRecord>,
    /// F9 criterio 4: degradaciones de arcilla pendientes de la columna.
    degradations: Vec<DegradeRecord>,
}

impl ColumnCapture {
    /// Captura la columna `column` en el rango vertical `sy`. Coste: dos búsquedas y hasta
    /// tres clones de `Arc` por sección; no copia celdas.
    ///
    /// `base` devuelve el terreno generado de una sección cargada (la autoridad lo tiene).
    pub fn capture(
        column: [i32; 2],
        sy: RangeInclusive<i32>,
        edits: &BoxelEdits,
        base: impl Fn([i32; 3]) -> Option<Arc<Section>>,
    ) -> Self {
        let sections = sy
            .filter_map(|sy| {
                let coord = [column[0], sy, column[1]];
                let effective = edits.snapshot(coord)?;
                Some(SectionCapture {
                    sy,
                    effective,
                    generated: edits.generated_snapshot(coord),
                    base: base(coord),
                })
            })
            .collect();
        Self {
            column,
            sections,
            plants: Vec::new(),
            degradations: Vec::new(),
        }
    }

    /// Añade los cultivos de la columna (F8-P6); van al registro como eventos `kind = 1`.
    #[must_use]
    pub fn with_plants(mut self, plants: Vec<PlantRecord>) -> Self {
        self.plants = plants;
        self
    }

    /// Cultivos capturados de la columna.
    pub fn plants(&self) -> &[PlantRecord] {
        &self.plants
    }

    /// Añade las degradaciones pendientes de la columna (F9 criterio 4, `kind = 2`).
    #[must_use]
    pub fn with_degradations(mut self, degradations: Vec<DegradeRecord>) -> Self {
        self.degradations = degradations;
        self
    }

    /// Degradaciones pendientes capturadas de la columna.
    pub fn degradations(&self) -> &[DegradeRecord] {
        &self.degradations
    }

    /// Columna capturada.
    pub fn column(&self) -> [i32; 2] {
        self.column
    }

    /// Número de secciones con formas capturadas.
    pub fn len(&self) -> usize {
        self.sections.len()
    }

    /// ¿La columna no tenía ninguna sección con formas ni eventos de autoridad?
    pub fn is_empty(&self) -> bool {
        self.sections.is_empty() && self.plants.is_empty() && self.degradations.is_empty()
    }

    /// Capa efectiva capturada de la sección `sy`, si la hay (para comprobar identidad).
    pub fn effective(&self, sy: i32) -> Option<&Arc<ShapeSection>> {
        self.sections
            .iter()
            .find(|section| section.sy == sy)
            .map(|section| &section.effective)
    }
}

/// Todo lo que hace falta para escribir una columna: la captura de bloques de la autoridad
/// más lo que posee el hilo principal (reloj, eventos dormidos y agua).
#[derive(Clone, Debug)]
pub struct ColumnSave {
    pub capture: ColumnCapture,
    /// `last_tick` de las secciones y eventos de la columna.
    pub column_tick: u64,
    /// `last_tick` del agua si la columna no tiene secciones ni eventos (tick de la sesión).
    pub session_tick: u64,
    pub events: Vec<PendingEvent>,
    pub water: BTreeMap<i32, WaterSection>,
}

impl ColumnSave {
    /// Codifica la columna. Es caro (diff, delta y, en secciones grandes, un raster de 32³),
    /// así que corre en el hilo de E/S y nunca en el tick ni en el frame.
    ///
    /// # Errors
    ///
    /// Devuelve [`SaveError`] si alguna celda, evento o capa de agua no es representable en
    /// el formato (coordenadas fuera de rango, demasiados eventos, capa vacía…).
    pub fn encode(self, world: WorldKey) -> Result<ColumnUpdate, SaveError> {
        let Self {
            capture,
            column_tick,
            session_tick,
            mut events,
            water,
        } = self;
        // F8-P6: todo evento tiene que ir estrictamente después del `last_tick` de la columna.
        // Un cultivo que vence en el tick de la captura (o que el tope por tick dejó para el
        // siguiente) obliga a anotar un `last_tick` anterior: así su hora no se corre y la
        // regla de avance sigue siendo la misma al cargar (ADR-003 §4.3).
        let column_tick = capture
            .plants
            .iter()
            .filter_map(|record| record.crop.next())
            .chain(capture.degradations.iter().map(|record| record.at_tick))
            .map(|at| at.saturating_sub(1))
            .fold(column_tick, u64::min);
        let mature_at = column_tick.saturating_add(1);
        events.extend(
            capture
                .plants
                .iter()
                .map(|record| record.crop.to_event(record.sy, record.cell, mature_at)),
        );
        events.extend(capture.degradations.iter().map(|record| record.to_event()));
        let column = capture.column;
        let mut log = EditLog::new(world);
        for section in &capture.sections {
            let cells = section.player_cells();
            if cells.is_empty() {
                continue;
            }
            let delta = SectionBody::delta(cells.clone())?;
            let body = if delta.encoded_len() > SNAPSHOT_MIN_DELTA_BYTES {
                choose_body(cells, section.raster().as_deref())?
            } else {
                delta
            };
            log.push_section(column, section.sy, column_tick, body);
        }
        if !events.is_empty() {
            log.set_column_events(column, column_tick, events)?;
        }
        let water_tick = log.last_tick(column).unwrap_or(session_tick);
        log.set_column_water(column, water_tick, water)?;
        Ok(ColumnUpdate {
            column,
            edits: log.column(column).cloned(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::boxels::ShapeSectionBuilder;
    use crate::gen::WorldKind;
    use crate::world::WorldSpec;
    use crate::{STONE, WOOD};

    fn world() -> WorldKey {
        WorldSpec::new(WorldKind::Plain, 7).key()
    }

    /// Ediciones del jugador en dos secciones de la columna `[0, 0]` y una rama generada.
    fn edits() -> BoxelEdits {
        let mut edits = BoxelEdits::default();
        let mut builder = ShapeSectionBuilder::default();
        builder
            .place([4, 4, 4], [0, 6, 6], [16, 4, 4], WOOD)
            .expect("rama generada");
        edits.install_generated([0, 1, 0], Arc::new(builder.build().expect("sección")));
        edits.set_player_cell([2, 33, 2], Some(CellParts::from_block(STONE)));
        edits.set_player_cell([3, 5, 3], Some(CellParts::from_block(WOOD)));
        edits.set_player_cell([3, 6, 3], Some(CellParts::default()));
        edits
    }

    fn save_of(capture: ColumnCapture, column_tick: u64) -> ColumnSave {
        ColumnSave {
            capture,
            column_tick,
            session_tick: column_tick,
            events: Vec::new(),
            water: BTreeMap::new(),
        }
    }

    #[test]
    fn la_captura_solo_clona_arc_de_la_autoridad() {
        let edits = edits();
        let capture = ColumnCapture::capture([0, 0], -1..=2, &edits, |_| None);
        assert_eq!(capture.len(), 2, "solo las secciones con formas");
        for sy in [0, 1] {
            let captured = capture.effective(sy).expect("sección capturada");
            let live = edits.snapshot([0, sy, 0]).expect("sección viva");
            assert!(
                Arc::ptr_eq(captured, &live),
                "la sección {sy} se copió en vez de compartirse"
            );
        }
        assert!(capture.effective(2).is_none());
    }

    /// Referencia independiente: `EditLog::from_edits` (delta con solo celdas del jugador).
    #[test]
    fn codificar_una_columna_pequena_coincide_con_from_edits() {
        let edits = edits();
        let capture = ColumnCapture::capture([0, 0], -1..=2, &edits, |_| None);
        let update = save_of(capture, 5).encode(world()).expect("codificar");
        let expected = EditLog::from_edits(&edits, world(), 5);
        assert_eq!(update.column, [0, 0]);
        assert_eq!(update.edits.as_ref(), expected.column([0, 0]));
        // La rama generada no entra: solo dos secciones y sin las celdas de la rama.
        let column = update.edits.expect("columna con ediciones");
        assert_eq!(column.sections().count(), 2);
    }

    /// Una sección muy editada con su terreno a mano se guarda como sección completa (D-3);
    /// sin el terreno (sección descargada) se queda en delta, como antes.
    #[test]
    fn una_seccion_grande_con_terreno_usa_el_raster() {
        let mut edits = BoxelEdits::default();
        for y in 0..8 {
            for z in 0..32 {
                for x in 0..32 {
                    edits.set_player_cell([x, y, z], Some(CellParts::from_block(STONE)));
                }
            }
        }
        let base = Arc::new(Section::uniform(AIR));
        let with_base = ColumnCapture::capture([0, 0], 0..=0, &edits, |_| Some(Arc::clone(&base)));
        let without = ColumnCapture::capture([0, 0], 0..=0, &edits, |_| None);
        let body = |capture| {
            save_of(capture, 1)
                .encode(world())
                .expect("codificar")
                .edits
                .expect("columna")
                .sections()
                .map(|(_, body)| body.clone())
                .next()
                .expect("sección")
        };
        assert!(matches!(body(with_base), SectionBody::Full(_)));
        assert!(matches!(body(without), SectionBody::Delta(_)));
    }

    /// Una columna sin formas guarda solo su agua y con el tick de la sesión.
    #[test]
    fn una_columna_solo_de_agua_usa_el_tick_de_la_sesion() {
        let edits = BoxelEdits::default();
        let capture = ColumnCapture::capture([3, 4], 0..=2, &edits, |_| None);
        assert!(capture.is_empty());
        let water = WaterSection::new(vec![(5, 0b1_0111)], Vec::new()).expect("agua");
        let save = ColumnSave {
            capture,
            column_tick: 3,
            session_tick: 40,
            events: Vec::new(),
            water: BTreeMap::from([(1, water)]),
        };
        let column = save
            .encode(world())
            .expect("codificar")
            .edits
            .expect("agua");
        assert_eq!(column.last_tick(), 40);
        assert_eq!(column.sections().count(), 0);
    }
}
