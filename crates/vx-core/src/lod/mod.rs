//! Macro-secciones de LOD volumétrico (PR 3, ADR-009 §2): tipos, generación directa
//! a paso ×2/×4, referencia de submuestreo por mayoría y agregación de ediciones.
//!
//! Cada macro-sección es un volumen de `32³` celdas que reutiliza [`Section`] (paleta local
//! e índices empaquetados):
//!
//! * [`MacroLevel::Step2`]: paso de 2 bloques por celda, cubre `2×2×2` secciones (`64³` bloques).
//! * [`MacroLevel::Step4`]: paso de 4 bloques por celda, cubre `4×4×4` secciones (`128³` bloques).
//!
//! La generación directa (`generate`) comparte las funciones puras del generador de biomas
//! (`gen::scenic::biomes`) sin generar columnas ×1 para tirarlas. La referencia por mayoría
//! ([`downsample_macro_majority`]) queda restringida a pruebas de fidelidad y benchmarks.

use crate::gen::hydro::HydroLayer;
use crate::gen::scenic::biomes;
use crate::gen::vertical::{SY_MAX, SY_MIN};
use crate::gen::{generate_section, WorldKind};
use crate::{idx, is_opaque, material_id, BlockId, Section, AIR, SEC, SEC_VOLUME, WATER};

pub mod edits;
pub mod generate;
#[cfg(test)]
mod rios_tests;
#[cfg(test)]
mod tests;

pub use edits::{aggregate_macro_edits, apply_macro_edits};
pub use generate::{
    generate_macro_column, generate_macro_column_with, generate_macro_section,
    generate_macro_section_with, MacroColumnPlan,
};

/// Nivel de detalle volumétrico de una macro-sección (ADR-009 §2).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum MacroLevel {
    /// Paso ×2: 2 bloques por celda, cubre `2×2×2` secciones (`64³` bloques).
    Step2 = 1,
    /// Paso ×4: 4 bloques por celda, cubre `4×4×4` secciones (`128³` bloques).
    Step4 = 2,
}

impl MacroLevel {
    /// Bloques de mundo por lado de celda gruesa (`2` o `4`).
    #[inline]
    pub const fn step(self) -> usize {
        match self {
            Self::Step2 => 2,
            Self::Step4 => 4,
        }
    }

    /// Bloques de mundo por lado de celda gruesa como entero con signo.
    #[inline]
    pub const fn step_i32(self) -> i32 {
        self.step() as i32
    }

    /// Factor de escala para `origin.w` en `RenderBackend::upload_section_lit_scaled` (PR 2).
    #[inline]
    pub const fn scale(self) -> f32 {
        match self {
            Self::Step2 => 2.0,
            Self::Step4 => 4.0,
        }
    }

    /// Secciones ×1 que cubre la macro-sección por eje (`2` o `4`).
    #[inline]
    pub const fn sections_per_axis(self) -> i32 {
        self.step_i32()
    }

    /// Bloques ×1 que agrupa una sola celda gruesa (`step³`: `8` o `64`).
    #[inline]
    pub const fn cell_volume(self) -> usize {
        let s = self.step();
        s * s * s
    }

    /// Extensión total de la macro-sección en bloques de mundo por eje (`64` o `128`).
    #[inline]
    pub const fn world_span(self) -> i32 {
        SEC as i32 * self.step_i32()
    }

    /// Rango vertical de coordenadas `my` que cubren el mundo vertical (`SY_MIN..=SY_MAX`).
    #[inline]
    pub const fn vertical_my_range(self) -> std::ops::RangeInclusive<i32> {
        let s = self.sections_per_axis();
        SY_MIN.div_euclid(s)..=SY_MAX.div_euclid(s)
    }
}

/// Clave estable de una macro-sección en la rejilla alineada a su nivel.
///
/// `coord` vive en coordenadas de macro-sección: [`Self::base_section`] devuelve siempre un
/// múltiplo exacto de `2` (en [`MacroLevel::Step2`]) o de `4` (en [`MacroLevel::Step4`]) en
/// los tres ejes, compatible con `SectionKey(key.base_section())` y `aabb_scaled(level.scale())`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct MacroKey {
    pub level: MacroLevel,
    pub coord: [i32; 3],
}

impl MacroKey {
    /// Crea la clave para una coordenada de macro-sección `(mx, my, mz)`.
    #[inline]
    pub const fn new(level: MacroLevel, coord: [i32; 3]) -> Self {
        Self { level, coord }
    }

    /// Macro-sección de nivel `level` que contiene la sección ×1 `section`.
    #[inline]
    pub const fn from_section(level: MacroLevel, section: [i32; 3]) -> Self {
        let s = level.sections_per_axis();
        Self {
            level,
            coord: [
                section[0].div_euclid(s),
                section[1].div_euclid(s),
                section[2].div_euclid(s),
            ],
        }
    }

    /// Macro-sección de nivel `level` que contiene el bloque de mundo `block`.
    #[inline]
    pub const fn from_world_block(level: MacroLevel, block: [i32; 3]) -> Self {
        let span = level.world_span();
        Self {
            level,
            coord: [
                block[0].div_euclid(span),
                block[1].div_euclid(span),
                block[2].div_euclid(span),
            ],
        }
    }

    /// Coordenada de la sección ×1 mínima cubierta (siempre múltiplo de `2` o `4`).
    #[inline]
    pub const fn base_section(self) -> [i32; 3] {
        let s = self.level.sections_per_axis();
        [self.coord[0] * s, self.coord[1] * s, self.coord[2] * s]
    }

    /// Esquina mínima de la macro-sección en coordenadas globales de bloque.
    #[inline]
    pub const fn world_origin(self) -> [i32; 3] {
        let span = self.level.world_span();
        [
            self.coord[0] * span,
            self.coord[1] * span,
            self.coord[2] * span,
        ]
    }

    /// Esquina mínima en mundo de la celda local `(lx, ly, lz)` (`0..32`).
    #[inline]
    pub const fn cell_world_origin(self, lx: usize, ly: usize, lz: usize) -> [i32; 3] {
        let o = self.world_origin();
        let s = self.level.step_i32();
        [
            o[0] + lx as i32 * s,
            o[1] + ly as i32 * s,
            o[2] + lz as i32 * s,
        ]
    }

    /// Clave vecina en la misma rejilla de macro-secciones.
    #[inline]
    pub const fn neighbor(self, offset: [i32; 3]) -> Self {
        Self {
            level: self.level,
            coord: [
                self.coord[0] + offset[0],
                self.coord[1] + offset[1],
                self.coord[2] + offset[2],
            ],
        }
    }
}

/// Volumen de `32³` celdas gruesas respaldado por una [`Section`] paletizada.
#[derive(Clone, Debug)]
pub struct MacroSection {
    key: MacroKey,
    section: Section,
}

impl MacroSection {
    /// Empaqueta una [`Section`] ya generada bajo su clave de macro-sección.
    pub fn new(key: MacroKey, section: Section) -> Self {
        Self { key, section }
    }

    /// Macro-sección uniforme (p. ej. todo aire, agua o piedra; ocupa 2 B de paleta).
    pub fn uniform(key: MacroKey, block: BlockId) -> Self {
        Self {
            key,
            section: Section::uniform(block),
        }
    }

    #[inline]
    pub const fn key(&self) -> MacroKey {
        self.key
    }

    #[inline]
    pub const fn level(&self) -> MacroLevel {
        self.key.level
    }

    /// Vista como [`Section`] de `32³` para construir [`crate::mesh_input::Padded`] o mallar.
    #[inline]
    pub fn section(&self) -> &Section {
        &self.section
    }

    /// Extrae la [`Section`] subyacente sin clonar.
    #[inline]
    pub fn into_section(self) -> Section {
        self.section
    }

    /// Bloque de la celda gruesa `(x, y, z)` (`0..32`).
    #[inline]
    pub fn get(&self, x: usize, y: usize, z: usize) -> BlockId {
        self.section.get(x, y, z)
    }

    #[inline]
    pub fn is_uniform(&self) -> bool {
        self.section.is_uniform()
    }

    #[inline]
    pub fn uniform_block(&self) -> Option<BlockId> {
        self.section.uniform_block()
    }

    #[inline]
    pub fn byte_size(&self) -> usize {
        self.section.byte_size()
    }

    /// Hash FNV-1a de 64 bits determinista sobre clave y los `32³` bloques en orden [`idx`].
    ///
    /// Independiente del orden interno de la paleta.
    pub fn content_hash(&self) -> u64 {
        const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
        const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;
        let mut h = FNV_OFFSET;
        let feed = |h: &mut u64, bytes: &[u8]| {
            for &b in bytes {
                *h ^= u64::from(b);
                *h = h.wrapping_mul(FNV_PRIME);
            }
        };
        feed(&mut h, &[self.key.level as u8]);
        for c in self.key.coord {
            feed(&mut h, &c.to_le_bytes());
        }
        if let Some(block) = self.section.uniform_block() {
            let bytes = block.to_le_bytes();
            for _ in 0..SEC_VOLUME {
                feed(&mut h, &bytes);
            }
        } else {
            for i in 0..SEC_VOLUME {
                feed(&mut h, &self.section.get_linear(i).to_le_bytes());
            }
        }
        h
    }
}

/// Resuelve una celda gruesa de `step³` bloques por mayoría ≥ 50 % (solo referencia y pruebas).
///
/// Regla:
/// 1. Si los bloques opacos (`is_opaque`) son ≥ 50 % de `step³`, gana el material opaco más
///    frecuente (desempate determinista por `BlockId` menor).
/// 2. Si no, si `(opacos + agua)` son ≥ 50 % de `step³`, devuelve `WATER`.
/// 3. En otro caso, devuelve `AIR`.
fn majority_cell(sec: &Section, bx0: usize, by0: usize, bz0: usize, step: usize) -> BlockId {
    let total = step * step * step;
    let half = total / 2;
    let mut solid_count = 0usize;
    let mut water_count = 0usize;
    let mut hist = [(AIR, 0u8); 64];
    let mut hist_len = 0usize;

    for dy in 0..step {
        for dz in 0..step {
            for dx in 0..step {
                let block = sec.get(bx0 + dx, by0 + dy, bz0 + dz);
                let mat = material_id(block);
                if mat == AIR {
                    continue;
                }
                if mat == WATER {
                    water_count += 1;
                    continue;
                }
                if is_opaque(block) {
                    solid_count += 1;
                    let mut found = false;
                    for entry in &mut hist[..hist_len] {
                        if entry.0 == block {
                            entry.1 += 1;
                            found = true;
                            break;
                        }
                    }
                    if !found && hist_len < hist.len() {
                        hist[hist_len] = (block, 1);
                        hist_len += 1;
                    }
                }
            }
        }
    }

    if solid_count >= half {
        let mut best_block = AIR;
        let mut best_count = 0u8;
        for &(block, count) in &hist[..hist_len] {
            if count > best_count || (count == best_count && block < best_block) {
                best_block = block;
                best_count = count;
            }
        }
        best_block
    } else if solid_count + water_count >= half {
        WATER
    } else {
        AIR
    }
}

/// Submuestrea las `step³` secciones ×1 cubiertas por `key` mediante mayoría ≥ 50 %.
///
/// `sections` debe tener exactamente `step³` referencias en orden `(sub_y * step + sub_z) * step + sub_x`
/// (`sub_x, sub_y, sub_z` en `0..step`), correspondientes a `base_section + [sub_x, sub_y, sub_z]`.
/// Pensada para pruebas de fidelidad y benchmarks.
pub fn downsample_sections_majority(key: MacroKey, sections: &[&Section]) -> MacroSection {
    let step = key.level.step();
    assert_eq!(
        sections.len(),
        step * step * step,
        "se esperaban {} secciones ×1 para {:?}",
        step * step * step,
        key.level
    );
    if let Some(first) = sections[0]
        .uniform_block()
        .filter(|&first| sections.iter().all(|s| s.uniform_block() == Some(first)))
    {
        return MacroSection::uniform(key, first);
    }

    let cells_per_sub = SEC / step;
    let mut raw = vec![AIR; SEC_VOLUME];
    for sub_y in 0..step {
        for sub_z in 0..step {
            for sub_x in 0..step {
                let sec = sections[(sub_y * step + sub_z) * step + sub_x];
                let my0 = sub_y * cells_per_sub;
                let mz0 = sub_z * cells_per_sub;
                let mx0 = sub_x * cells_per_sub;
                if let Some(uniform) = sec.uniform_block() {
                    if uniform == AIR {
                        continue;
                    }
                    for cy in 0..cells_per_sub {
                        for cz in 0..cells_per_sub {
                            let row = idx(mx0, my0 + cy, mz0 + cz);
                            raw[row..row + cells_per_sub].fill(uniform);
                        }
                    }
                    continue;
                }
                for cy in 0..cells_per_sub {
                    for cz in 0..cells_per_sub {
                        for cx in 0..cells_per_sub {
                            let b = majority_cell(sec, cx * step, cy * step, cz * step, step);
                            raw[idx(mx0 + cx, my0 + cy, mz0 + cz)] = b;
                        }
                    }
                }
            }
        }
    }
    MacroSection::new(key, Section::from_raw(&raw))
}

/// Referencia de fidelidad: genera las `step³` secciones ×1 que cubre `key` y las submuestrea
/// por mayoría ≥ 50 %.
///
/// Solo para pruebas y benchmarks; nunca debe usarse en runtime para construir el LOD.
pub fn downsample_macro_majority(kind: WorldKind, key: MacroKey, seed: u32) -> MacroSection {
    downsample_macro_majority_with(kind, key, seed, None)
}

/// Como [`downsample_macro_majority`], con capa de hidrografía opcional (`None` = idéntica).
pub fn downsample_macro_majority_with(
    kind: WorldKind,
    key: MacroKey,
    seed: u32,
    hydro: Option<&dyn HydroLayer>,
) -> MacroSection {
    let step = key.level.step();
    let base = key.base_section();
    let mut owned = Vec::with_capacity(step * step * step);
    if kind.is_biomes() {
        let mut plans = Vec::with_capacity(step * step);
        for sub_z in 0..step {
            for sub_x in 0..step {
                plans.push(biomes::ColumnPlan::build_for(
                    kind,
                    base[0] + sub_x as i32,
                    base[2] + sub_z as i32,
                    seed,
                    hydro,
                ));
            }
        }
        for sub_y in 0..step {
            let sy = base[1] + sub_y as i32;
            for plan in &plans {
                owned.push(plan.section(sy));
            }
        }
    } else {
        for sub_y in 0..step {
            for sub_z in 0..step {
                for sub_x in 0..step {
                    owned.push(generate_section(
                        kind,
                        base[0] + sub_x as i32,
                        base[1] + sub_y as i32,
                        base[2] + sub_z as i32,
                        seed,
                    ));
                }
            }
        }
    }
    let refs: Vec<&Section> = owned.iter().collect();
    downsample_sections_majority(key, &refs)
}
