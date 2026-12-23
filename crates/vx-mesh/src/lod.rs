//! Mallado aditivo de macro-secciones LOD sin AO ni `LightSection` (PR 3, ADR-009 §2).
//!
//! Produce un [`LitMesh`] compatible con [`LitMesh::build_buffers`] y con
//! `RenderBackend::upload_section_lit_scaled` (PR 2):
//!
//! * **Posiciones:** en celdas locales `0..=32` sin `POSITION_FLAG`; la escala (`2.0` o `4.0`)
//!   la aplica el shader desde `sec.origin.w`.
//! * **AO:** plano (`AO_OPEN = 3` en las cuatro esquinas) para maximizar la fusión greedy.
//! * **Luz de bloque:** `0` (sin `LightSection`).
//! * **Luz de cielo aproximada (barata y determinista):** barrido por columna de arriba abajo
//!   sobre la macro-sección y su halo. Si se aporta la macro-sección superior (`above`),
//!   también cuenta sus oclusores sobre las columnas centrales:
//!   * `0` celdas opacas encima → `15` (cielo abierto);
//!   * `1` celda opaca encima → `11` (copa, voladizo fino o borde de pilar);
//!   * `2` celdas opacas encima → `8` (bajo pilar flotante o arco);
//!   * `3` celdas opacas encima → `5` (techo grueso / entrada de cueva);
//!   * `>= 4` celdas opacas encima → `2` (interior de cueva; evita costuras negras sin luz de
//!     bloque).
//!
//!   Cada cara toma la luz de la celda exterior hacia la que mira, incluido el halo.
//!   Una cara de transición forzada contra un vecino opaco usa la luz de su propia celda.
//! * **Caras de transición (`transition_faces: u8`):** máscara de 6 bits (`1 << dir`, con
//!   `dir` en `0..6` siguiendo `DIR_POS_X..DIR_NEG_Z`). En el plano exterior de una dirección
//!   marcada (`n = 31` en caras positivas, `n = 0` en negativas), toda celda opaca emite su cara
//!   aunque el vecino en [`Padded`] también sea opaco, sellando cualquier grieta entre niveles
//!   `×1 ↔ ×2` o `×2 ↔ ×4` (incluidos pilares flotantes, arcos y cuevas).

use vx_core::mesh_input::{Padded, PAD, PAD_VOLUME};
use vx_core::{is_opaque, material_id, BlockId, Section, SEC, WATER};

use crate::ao::AO_OPEN;
use crate::lit::{LitMesh, LitQuad};
use crate::{
    plane_to_xyz, plane_walk, DIR_NEG_X, DIR_NEG_Y, DIR_NEG_Z, DIR_POS_X, DIR_POS_Y, DIR_POS_Z,
    PAD2,
};

#[cfg(test)]
mod tests;

/// Ninguna cara de transición marcada.
pub const TRANSITION_NONE: u8 = 0;
/// Bit de transición para la cara `+X` (`DIR_POS_X`).
pub const TRANSITION_POS_X: u8 = 1 << DIR_POS_X;
/// Bit de transición para la cara `-X` (`DIR_NEG_X`).
pub const TRANSITION_NEG_X: u8 = 1 << DIR_NEG_X;
/// Bit de transición para la cara `+Y` (`DIR_POS_Y`).
pub const TRANSITION_POS_Y: u8 = 1 << DIR_POS_Y;
/// Bit de transición para la cara `-Y` (`DIR_NEG_Y`).
pub const TRANSITION_NEG_Y: u8 = 1 << DIR_NEG_Y;
/// Bit de transición para la cara `+Z` (`DIR_POS_Z`).
pub const TRANSITION_POS_Z: u8 = 1 << DIR_POS_Z;
/// Bit de transición para la cara `-Z` (`DIR_NEG_Z`).
pub const TRANSITION_NEG_Z: u8 = 1 << DIR_NEG_Z;
/// Todas las 6 caras marcadas como transición.
pub const TRANSITION_ALL: u8 = 0x3F;

/// Bit de máscara de transición correspondiente a una dirección `0..6`.
#[inline]
pub const fn transition_bit(dir: u8) -> u8 {
    if dir < 6 {
        1u8 << dir
    } else {
        0
    }
}

/// Nivel de luz de cielo (0..=15) a partir del número de celdas opacas encima en la columna.
#[inline]
const fn sky_from_blocked(blocked: u8) -> u8 {
    match blocked {
        0 => 15,
        1 => 11,
        2 => 8,
        3 => 5,
        _ => 2,
    }
}

/// Calcula la luz de cada celda antes de sumar su propia oclusión hacia abajo.
/// El resultado comparte índices con `padded`. Las columnas laterales empiezan con
/// cielo abierto y cuentan los oclusores del halo, que solo cubre la altura central.
fn approximate_sky_light(padded: &Padded, above: Option<&Section>) -> Vec<u8> {
    let mut blocked = [0u8; PAD2];
    match above {
        Some(top) => match top.uniform_block() {
            Some(block) if !is_opaque(block) => {}
            Some(_) => {
                for row in blocked.chunks_exact_mut(PAD).skip(1).take(SEC) {
                    row[1..=SEC].fill(4);
                }
            }
            None => {
                for z in 0..SEC {
                    for x in 0..SEC {
                        let mut count = 0u8;
                        for y in 0..SEC {
                            if is_opaque(top.get(x, y, z)) {
                                count += 1;
                                if count >= 4 {
                                    break;
                                }
                            }
                        }
                        blocked[(z + 1) * PAD + x + 1] = count;
                    }
                }
            }
        },
        None => {
            for z in 0..SEC {
                for x in 0..SEC {
                    if is_opaque(padded.at(x as i32, SEC as i32, z as i32)) {
                        blocked[(z + 1) * PAD + x + 1] = 2;
                    }
                }
            }
        }
    }

    let mut sky_cells = vec![15u8; PAD_VOLUME];
    let (bottom, rest) = sky_cells.split_at_mut(PAD2);
    let (middle, top) = rest.split_at_mut(SEC * PAD2);
    // Solo se lee la luz del halo superior para vecinos no opacos. En esas
    // columnas los oclusores de `above` están por encima del propio halo.
    for (light, &count) in top.iter_mut().zip(&blocked) {
        *light = sky_from_blocked(count);
    }
    let blocks = &padded.raw_data()[PAD2..(SEC + 1) * PAD2];
    for (light_layer, block_layer) in middle
        .chunks_exact_mut(PAD2)
        .zip(blocks.chunks_exact(PAD2))
        .rev()
    {
        for ((light, count), &block) in light_layer.iter_mut().zip(&mut blocked).zip(block_layer) {
            *light = sky_from_blocked(*count);
            *count = (*count + u8::from(is_opaque(block))).min(4);
        }
    }
    for (light, count) in bottom.iter_mut().zip(blocked) {
        *light = sky_from_blocked(count);
    }
    sky_cells
}

/// Cubo máximo de profundidad del agua lejana (3 bits: `0..=7`, en `VertexLight::flags`).
pub const WATER_DEPTH_MAX_BUCKET: u8 = 7;

/// Cuantiza una profundidad de agua en bloques a un cubo de 3 bits (`0..=7`) para
/// guardarla en los bits `0..2` de `VertexLight::flags`.
///
/// Los tramos son más finos en aguas someras (donde Beer-Lambert cambia más rápido) y
/// saturan en mar abierto (`>= 41` bloques), de modo que el océano profundo comparte el
/// mismo cubo y el greedy lo fusiona en un solo quad.
#[inline]
pub const fn water_depth_bucket(depth_blocks: u16) -> u8 {
    match depth_blocks {
        0..=1 => 0,
        2..=3 => 1,
        4..=6 => 2,
        7..=11 => 3,
        12..=18 => 4,
        19..=28 => 5,
        29..=40 => 6,
        _ => WATER_DEPTH_MAX_BUCKET,
    }
}

/// Calcula el cubo de profundidad (`0..=7`) de una lámina de agua en `(x, y, z)`.
///
/// Cuenta celdas consecutivas de agua hacia abajo dentro de la misma macro-sección
/// (incluida la propia lámina) y multiplica por `scale`. Si alcanza el fondo (`y == 0`) sin
/// encontrar suelo, devuelve [`WATER_DEPTH_MAX_BUCKET`].
fn macro_water_depth_bucket(padded: &Padded, x: usize, y: usize, z: usize, scale: u8) -> u8 {
    let mut cells: u16 = 1;
    let mut cy = y;
    while cy > 0 {
        cy -= 1;
        if material_id(padded.at(x as i32, cy as i32, z as i32)) == WATER {
            cells += 1;
        } else {
            let depth_blocks = cells.saturating_mul(u16::from(scale.max(1)));
            return water_depth_bucket(depth_blocks);
        }
    }
    WATER_DEPTH_MAX_BUCKET
}

/// Empaqueta `(material_id, flags, sky)` en un `u32` no nulo para el greedy 2D (`0` = sin cara).
///
/// El greedy solo fusiona celdas que coinciden en material, luz de cielo y `flags` (cubo de
/// profundidad de agua), así que el mar abierto de igual cubo sigue saliendo en un solo quad.
#[inline(always)]
fn pack_key(material: BlockId, sky: u8, flags: u8) -> u32 {
    (u32::from(material_id(material)) << 10) | (u32::from(flags & 0x3F) << 4) | u32::from(sky & 0xF)
}

/// Fusión greedy 2D de una máscara `32×32` empaquetada `(material << 10) | (flags << 4) | sky`.
fn merge_macro_mask(
    mask: &mut [u32; SEC * SEC],
    mut rows: u32,
    dir: u8,
    n: usize,
    out: &mut LitMesh,
) {
    while rows != 0 {
        let v = rows.trailing_zeros() as usize;
        rows &= rows - 1;
        let base = v * SEC;
        let mut u = 0usize;
        while u < SEC {
            let key = mask[base + u];
            if key == 0 {
                u += 1;
                continue;
            }
            let mut w = 1usize;
            while u + w < SEC && mask[base + u + w] == key {
                w += 1;
            }
            mask[base + u..base + u + w].fill(0);
            let mut h = 1usize;
            while v + h < SEC {
                let r = (v + h) * SEC + u;
                if mask[r..r + w].iter().any(|&cell| cell != key) {
                    break;
                }
                mask[r..r + w].fill(0);
                h += 1;
            }
            let (x, y, z) = plane_to_xyz(dir, u, v, n);
            let material = (key >> 10) as BlockId;
            let flags = ((key >> 4) & 0x3F) as u8;
            let sky = (key & 0xF) as u8;
            let quad_index = out.coarse.len();
            out.coarse.push(LitQuad {
                plane: [x as u16, y as u16, z as u16],
                size: [w as u16, h as u16],
                dir,
                material,
                ao: [AO_OPEN; 4],
                sky: [sky; 4],
                block: [0; 4],
            });
            if flags != 0 {
                if out.coarse_flags.len() < quad_index {
                    out.coarse_flags.resize(quad_index, 0);
                }
                out.coarse_flags.push(flags);
            }
            u += w;
        }
    }
}

/// Malla una macro-sección (`32³` con halo [`Padded`]) sin AO ni `LightSection`, asumiendo
/// escala ×2 para el cálculo de profundidad de agua.
///
/// Para niveles con otra escala (`×2`, `×4`, …) usa [`mesh_macro_scaled`].
pub fn mesh_macro(padded: &Padded, above: Option<&Section>, transition_faces: u8) -> LitMesh {
    mesh_macro_scaled(padded, above, transition_faces, 2)
}

/// Malla una macro-sección (`32³` con halo [`Padded`]) sin AO ni `LightSection`, indicando
/// el tamaño en bloques de cada celda (`scale`, p. ej. `2` en ×2 o `4` en ×4).
///
/// * `padded`: macro-sección central y sus 6 vecinas del mismo nivel (si las hay).
/// * `above`: macro-sección entera inmediatamente superior (`my + 1`), opcional, para proyectar
///   sombra aproximada bajo pilares flotantes o techos lejanos.
/// * `transition_faces`: máscara de 6 bits (`TRANSITION_*`); en cada dirección marcada, las
///   caras de las celdas opacas del borde exterior se emiten aunque el vecino en `padded` tape.
/// * `scale`: bloques por celda del nivel macro, usado para cuantizar la profundidad del agua
///   en los bits `0..2` de `VertexLight::flags`.
pub fn mesh_macro_scaled(
    padded: &Padded,
    above: Option<&Section>,
    transition_faces: u8,
    scale: u8,
) -> LitMesh {
    mesh_macro_with_water_level(padded, above, transition_faces, scale, |_, _| None)
}

/// Malla con el nivel natural de cada columna en bloques relativos al origen de la sección.
/// Si la superficie procede de una edición lejos del nivel natural, usa el último bloque
/// de la celda de agua. Los tres bits altos codifican el ajuste entero con signo.
pub fn mesh_macro_with_water_level(
    padded: &Padded,
    above: Option<&Section>,
    transition_faces: u8,
    scale: u8,
    mut water_level: impl FnMut(usize, usize) -> Option<i32>,
) -> LitMesh {
    let data = padded.raw_data();
    let sky_cells = approximate_sky_light(padded, above);
    let mut out = LitMesh::default();
    let mut mask = [0u32; SEC * SEC];

    for dir in 0..6u8 {
        let boundary_n = if dir.is_multiple_of(2) { SEC - 1 } else { 0 };
        let has_transition = (transition_faces & (1u8 << dir)) != 0;

        for n in 0..SEC {
            let force_emit = has_transition && n == boundary_n;
            let (cur0, nb0, row_step, col_step) = plane_walk(dir, n);
            let mut rows = 0u32;

            for v in 0..SEC {
                let c_row = cur0 + v * row_step;
                let n_row = nb0 + v * row_step;
                let m_base = v * SEC;
                let mut acc = 0u32;

                for u in 0..SEC {
                    let cur_index = c_row + u * col_step;
                    let cur = data[cur_index];
                    let cur_water = dir == DIR_POS_Y && material_id(cur) == WATER;
                    if !is_opaque(cur) && !cur_water {
                        mask[m_base + u] = 0;
                        continue;
                    }
                    let nb_index = n_row + u * col_step;
                    let nb = data[nb_index];
                    let nb_opaque = is_opaque(nb);
                    if cur_water {
                        // Lámina superior de agua lejana: cara opaca con TileId::Water solo donde
                        // toca aire; evita cortinas azules verticales bajo el agua en las fronteras.
                        if nb_opaque || material_id(nb) == WATER {
                            mask[m_base + u] = 0;
                            continue;
                        }
                    } else if !force_emit && nb_opaque {
                        mask[m_base + u] = 0;
                        continue;
                    }
                    let sky = sky_cells[if nb_opaque { cur_index } else { nb_index }];
                    let flags = if cur_water {
                        let (x, y, z) = plane_to_xyz(dir, u, v, n);
                        let roof = (y as i32 + 1) * i32::from(scale);
                        // Rango admitido: `-(scale - 1)..=scale / 2`. La cota baja llega hasta la
                        // celda completa porque un río somero fuerza su celda de agua aunque la
                        // lámina real solo toque el primer bloque (offset `1 - scale`); una
                        // lámina natural nunca baja de `-scale / 2`, así que sin río no cambia.
                        let offset = water_level(x, z)
                            .map(|level| level + 1 - roof)
                            .filter(|d| (1 - i32::from(scale)..=i32::from(scale / 2)).contains(d))
                            .unwrap_or(0);
                        macro_water_depth_bucket(padded, x, y, z, scale) | ((offset as u8 & 7) << 3)
                    } else {
                        0
                    };
                    let packed = pack_key(cur, sky, flags);
                    mask[m_base + u] = packed;
                    acc |= packed;
                }
                rows |= u32::from(acc != 0) << v;
            }

            if rows != 0 {
                merge_macro_mask(&mut mask, rows, dir, n, &mut out);
            }
        }
    }

    // Mantiene `fine` y `plants` vacíos: una macro-sección solo tiene geometría gruesa escalada.
    out
}
