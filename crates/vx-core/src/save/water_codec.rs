//! Extensión v3: agua dispersa y frente activo, ambos delta-codificados por índice.

use super::*;

/// Estado canónico de una sección. El cero significa ausencia de override y no se guarda.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WaterSection {
    cells: Vec<(u16, u8)>,
    active: Vec<u16>,
}

impl WaterSection {
    /// Valida antes de construir: índices estrictamente crecientes y solo bits definidos.
    pub fn new(cells: Vec<(u16, u8)>, active: Vec<u16>) -> Result<Self, SaveError> {
        validate_indices(cells.iter().map(|&(i, _)| i))?;
        validate_indices(active.iter().copied())?;
        if cells.iter().any(|&(_, byte)| byte == 0 || byte & !31 != 0) {
            return Err(SaveError::Corrupt("byte de agua inválido"));
        }
        Ok(Self { cells, active })
    }

    pub fn cells(&self) -> &[(u16, u8)] {
        &self.cells
    }
    pub fn active(&self) -> &[u16] {
        &self.active
    }
    pub fn is_empty(&self) -> bool {
        self.cells.is_empty() && self.active.is_empty()
    }
}

fn validate_indices(indices: impl Iterator<Item = u16>) -> Result<(), SaveError> {
    let mut previous = None;
    for index in indices {
        if usize::from(index) >= SEC_VOLUME || previous.is_some_and(|p| index <= p) {
            return Err(SaveError::Corrupt("índice de agua fuera de rango u orden"));
        }
        previous = Some(index);
    }
    Ok(())
}

impl EditLog {
    pub fn has_water(&self) -> bool {
        self.columns.values().any(|c| !c.water.is_empty())
    }

    /// Sustituye el agua de la columna; una columna sin ediciones también puede tener agua.
    pub fn set_column_water(
        &mut self,
        col: [i32; 2],
        last_tick: u64,
        water: BTreeMap<i32, WaterSection>,
    ) -> Result<(), SaveError> {
        if (!water.is_empty() && col.iter().any(|v| !(-32768..32768).contains(v)))
            || water.len() > MAX_SECTIONS_PER_COLUMN as usize
            || water.iter().any(|(&sy, section)| {
                section.is_empty()
                    || !(-32768..32768).contains(&sy)
                    || !section_in_range(sy, self.world.vertical_min(), self.world.vertical_max())
            })
        {
            return Err(SaveError::Corrupt(
                "secciones de agua fuera de rango o vacías",
            ));
        }
        if water.is_empty() && !self.columns.contains_key(&col) {
            return Ok(());
        }
        let column = self.columns.entry(col).or_insert_with(|| ColumnEdits {
            last_tick,
            sections: BTreeMap::new(),
            events: Vec::new(),
            water: BTreeMap::new(),
        });
        column.last_tick = last_tick;
        column.water = water;
        if column.is_empty() {
            self.columns.remove(&col);
        }
        Ok(())
    }
}

pub(super) fn write_water(writer: &mut Writer, sections: &BTreeMap<i32, WaterSection>) {
    writer.uvarint(sections.len() as u64);
    for (&sy, section) in sections {
        writer.ivarint(sy);
        writer.uvarint(section.cells.len() as u64);
        let mut previous = 0;
        for &(index, byte) in &section.cells {
            writer.uvarint(u64::from(index - previous));
            writer.u8(byte);
            previous = index;
        }
        writer.uvarint(section.active.len() as u64);
        previous = 0;
        for &index in &section.active {
            writer.uvarint(u64::from(index - previous));
            previous = index;
        }
    }
}

fn read_index(reader: &mut Reader<'_>, previous: &mut Option<u16>) -> Result<u16, SaveError> {
    let delta = reader.uvarint(SECTION_CELLS - 1)?;
    let index = u64::from(previous.unwrap_or(0)) + delta;
    if index >= SECTION_CELLS || (previous.is_some() && delta == 0) {
        return Err(SaveError::Corrupt("delta de agua inválido"));
    }
    *previous = Some(index as u16);
    Ok(index as u16)
}

pub(super) fn read_water(
    reader: &mut Reader<'_>,
    world: &WorldKey,
) -> Result<BTreeMap<i32, WaterSection>, SaveError> {
    let count = reader.uvarint(MAX_SECTIONS_PER_COLUMN.min(u64::from(world.sections_high())))?;
    let mut sections = BTreeMap::new();
    let mut previous = None;
    for _ in 0..count {
        let sy = reader.ivarint()?;
        if previous.is_some_and(|p| sy <= p)
            || !(-32768..32768).contains(&sy)
            || !section_in_range(sy, world.vertical_min(), world.vertical_max())
        {
            return Err(SaveError::Corrupt("sección de agua fuera de rango u orden"));
        }
        previous = Some(sy);
        let count = reader.uvarint(SECTION_CELLS)?;
        let mut cells = Vec::new();
        let mut previous = None;
        for _ in 0..count {
            let index = read_index(reader, &mut previous)?;
            cells.push((index, reader.u8()?));
        }
        let count = reader.uvarint(SECTION_CELLS)?;
        let mut active = Vec::new();
        let mut previous = None;
        for _ in 0..count {
            active.push(read_index(reader, &mut previous)?);
        }
        let section = WaterSection::new(cells, active)?;
        if section.is_empty() {
            return Err(SaveError::Corrupt("sección de agua vacía"));
        }
        sections.insert(sy, section);
    }
    Ok(sections)
}
