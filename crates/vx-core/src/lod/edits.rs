//! Agregación determinista de ediciones de [`EditLog`] sobre macro-secciones (ADR-009 §2 y §7).
//!
//! Regla de mayoría (nunca «gana la última escritura»):
//!
//! * Una celda gruesa (`step³` bloques: `8` en ×2, `64` en ×4) **solo** se sustituye si las
//!   celdas editadas dentro de ella son **≥ 50 %** de `step³` (`>= 4` en ×2, `>= 32` en ×4) y,
//!   dentro de ese subconjunto editado, un material tiene **mayoría estricta** (> 50 % de las
//!   celdas editadas).
//! * Si no se cumple, prevalece el bloque generado en la macro-sección.
//! * Un bloque editado aislado **nunca** hincha una celda de 64 bloques.
//! * Toda la acumulación y resolución usa [`BTreeMap`] en orden canónico (AGENTS §9).

use std::collections::BTreeMap;

use crate::boxels::CellParts;
use crate::save::{EditLog, SectionBody};
use crate::{idx, BlockId, Section, AIR, SEC, SEC_VOLUME};

use super::{MacroKey, MacroSection};

/// Volumen total de una celda de bloque en unidades de `(1/16)³` (`16³ = 4 096`).
const CELL_VOLUME_16: u32 = 16 * 16 * 16;

/// Material efectivo de una celda editada (`CellParts`) para el voto de mayoría.
///
/// * Sin piezas → [`AIR`] (hueco explícito).
/// * Un bloque entero → su [`BlockId`].
/// * Piezas parciales F6 → si el volumen sólido suma ≥ 50 % de la celda (`>= 2 048 / 4 096`),
///   el material con mayor volumen (desempate determinista por `BlockId` menor); si no, [`AIR`].
fn effective_block(parts: &CellParts) -> BlockId {
    let pieces = parts.pieces();
    if pieces.is_empty() {
        return AIR;
    }
    if pieces.len() == 1 && u32::from(pieces[0].bounds.volume()) == CELL_VOLUME_16 {
        return pieces[0].block;
    }
    let mut volumes: BTreeMap<BlockId, u32> = BTreeMap::new();
    let mut total_solid = 0u32;
    for piece in pieces {
        let vol = u32::from(piece.bounds.volume());
        total_solid += vol;
        *volumes.entry(piece.block).or_insert(0) += vol;
    }
    if total_solid * 2 < CELL_VOLUME_16 {
        return AIR;
    }
    let mut best_block = AIR;
    let mut best_vol = 0u32;
    for (block, vol) in volumes {
        if vol > best_vol {
            best_block = block;
            best_vol = vol;
        }
    }
    best_block
}

/// Agrega las ediciones de `log` que caen dentro de `key` y devuelve un mapa determinista
/// `idx(mx, my, mz) -> BlockId` solo para las celdas gruesas que cumplen la regla de mayoría.
///
/// Si ninguna sub-sección tiene ediciones o ninguna celda supera el umbral del 50 %, devuelve
/// un mapa vacío sin asignar buffers de `32³`.
pub fn aggregate_macro_edits(log: &EditLog, key: MacroKey) -> BTreeMap<usize, BlockId> {
    let step = key.level.step();
    let cells_per_sub = SEC / step;
    let base = key.base_section();
    let cell_vol = key.level.cell_volume();

    let mut votes: BTreeMap<usize, BTreeMap<BlockId, usize>> = BTreeMap::new();

    for sub_y in 0..step {
        let sy = base[1] + sub_y as i32;
        let my0 = sub_y * cells_per_sub;
        for sub_z in 0..step {
            let sz = base[2] + sub_z as i32;
            let mz0 = sub_z * cells_per_sub;
            for sub_x in 0..step {
                let sx = base[0] + sub_x as i32;
                let Some(body) = log.section([sx, sy, sz]) else {
                    continue;
                };
                let mx0 = sub_x * cells_per_sub;
                match body {
                    SectionBody::Delta(cells) => {
                        for (&pos, parts) in cells {
                            let lx = (pos & 31) as usize;
                            let lz = ((pos >> 5) & 31) as usize;
                            let ly = ((pos >> 10) & 31) as usize;
                            let m_idx = idx(mx0 + lx / step, my0 + ly / step, mz0 + lz / step);
                            let block = effective_block(parts);
                            *votes.entry(m_idx).or_default().entry(block).or_insert(0) += 1;
                        }
                    }
                    SectionBody::Full(runs) => {
                        let mut pos = 0usize;
                        for run in runs {
                            let len = usize::from(run.len);
                            for offset in 0..len {
                                let p = pos + offset;
                                if p >= SEC_VOLUME {
                                    break;
                                }
                                let lx = p & 31;
                                let lz = (p >> 5) & 31;
                                let ly = (p >> 10) & 31;
                                let m_idx = idx(mx0 + lx / step, my0 + ly / step, mz0 + lz / step);
                                *votes
                                    .entry(m_idx)
                                    .or_default()
                                    .entry(run.block)
                                    .or_insert(0) += 1;
                            }
                            pos += len;
                        }
                    }
                }
            }
        }
    }

    let mut overrides = BTreeMap::new();
    for (cell_idx, counts) in votes {
        let edited_total: usize = counts.values().sum();
        if edited_total * 2 < cell_vol {
            continue;
        }
        // Mayoría estricta dentro de las celdas editadas: garantiza ganador único y sin sesgo.
        if let Some((&winner, _)) = counts
            .iter()
            .max_by_key(|&(_, count)| count)
            .filter(|&(_, &count)| count * 2 > edited_total)
        {
            overrides.insert(cell_idx, winner);
        }
    }
    overrides
}

/// Aplica sobre `base` las ediciones agregadas por mayoría del [`EditLog`].
///
/// Sin ediciones que superen el umbral, devuelve una copia directa sin reconstruir la paleta.
pub fn apply_macro_edits(base: &MacroSection, log: &EditLog) -> MacroSection {
    let overrides = aggregate_macro_edits(log, base.key());
    if overrides.is_empty() {
        return base.clone();
    }
    let mut raw = if let Some(uniform) = base.uniform_block() {
        vec![uniform; SEC_VOLUME]
    } else {
        (0..SEC_VOLUME)
            .map(|i| base.section().get_linear(i))
            .collect()
    };
    for (cell_idx, block) in overrides {
        if cell_idx < SEC_VOLUME {
            raw[cell_idx] = block;
        }
    }
    MacroSection::new(base.key(), Section::from_raw(&raw))
}
