//! Camino de render aditivo: sólidos legacy y plantas de dos planos diagonales.
use super::*;
use vx_core::is_grass_top;
use vx_core::tex::{foliage as tile, noise::splitmix64, TileMap};

/// Los dos patrones libres del campo normal identifican los planos de plantas.
pub const CROSS_A: u8 = 6;
pub const CROSS_B: u8 = 7;

pub(crate) fn plant(out: &mut Vec<Quad>, x: usize, y: usize, z: usize) {
    for dir in [CROSS_A, CROSS_B] {
        out.push(Quad {
            x: x as u8,
            y: y as u8,
            z: z as u8,
            w: 1,
            h: 1,
            dir,
            block: tile::BLOCK,
        });
    }
}

pub(crate) fn selected(coord: [i32; 3], x: usize, y: usize, z: usize) -> bool {
    let wx = i64::from(coord[0]) * SEC as i64 + x as i64;
    let wy = i64::from(coord[1]) * SEC as i64 + y as i64;
    let wz = i64::from(coord[2]) * SEC as i64 + z as i64;
    let hash = splitmix64(
        (wx as u64).wrapping_mul(0x9E37_79B9) ^ (wz as u64).wrapping_mul(0x85EB_CA6B) ^ wy as u64,
    );
    hash & 7 == 0
}

/// Mallado visual. El mesher y la generación usados por los contratos quedan intactos.
/// Las plantas explícitas no ocluyen sólidos; además se decora 1/8 de las superficies
/// de hierba con aire encima, por hash de coordenada mundial (sin RNG mutable).
pub fn mesh_vegetated(p: &Padded, coord: [i32; 3]) -> Vec<Quad> {
    let contains_plants = p.raw_data().contains(&tile::BLOCK);
    let filtered;
    let solid = if contains_plants {
        filtered = p.without_block(tile::BLOCK);
        &filtered
    } else {
        p
    };
    let mut out = mesh_greedy(solid);
    // Solo las superficies +Y necesitan exploración para la decoración habitual.
    let solid_count = out.len();
    for index in 0..solid_count {
        let q = out[index];
        if !is_grass_top(q.block) || q.dir != DIR_POS_Y || q.y as usize + 1 >= SEC {
            continue;
        }
        let y = q.y as usize + 1;
        for z in q.z as usize..q.z as usize + q.h as usize {
            for x in q.x as usize..q.x as usize + q.w as usize {
                if p.at(x as i32, y as i32, z as i32) == AIR && selected(coord, x, y, z) {
                    plant(&mut out, x, y, z);
                }
            }
        }
    }
    // Una planta que nace sobre el borde superior pertenece a la sección de arriba.
    for z in 0..SEC {
        for x in 0..SEC {
            if is_grass_top(p.at(x as i32, -1, z as i32))
                && p.at(x as i32, 0, z as i32) == AIR
                && selected(coord, x, 0, z)
            {
                plant(&mut out, x, 0, z);
            }
        }
    }
    if contains_plants {
        for y in 0..SEC {
            for z in 0..SEC {
                for x in 0..SEC {
                    if p.at(x as i32, y as i32, z as i32) == tile::BLOCK {
                        plant(&mut out, x, y, z);
                    }
                }
            }
        }
    }
    out
}

/// Expansión exclusiva del camino visual. Los builders legacy siguen rechazando
/// direcciones 6/7; aquí solo se admiten para una planta unidad del material correcto.
pub fn build_buffers_vegetated(
    quads: &[Quad],
    map: &TileMap,
) -> Result<TexturedMeshBuffers, TextureLayerError> {
    let mut out = TexturedMeshBuffers {
        verts: Vec::with_capacity(quads.len() * 4),
        indices: Vec::with_capacity(quads.len() * 6),
    };
    for (quad, q) in quads.iter().enumerate() {
        let error = TextureLayerError {
            quad,
            block: q.block,
            dir: q.dir,
        };
        let (corners, layer) = if q.dir >= CROSS_A {
            if q.dir > CROSS_B
                || q.block != tile::BLOCK
                || q.w != 1
                || q.h != 1
                || usize::from(q.x.max(q.y).max(q.z)) >= SEC
            {
                return Err(error);
            }
            let (x, y, z) = (u16::from(q.x), u16::from(q.y), u16::from(q.z));
            let corners = if q.dir == CROSS_A {
                [
                    [x, y, z],
                    [x + 1, y, z + 1],
                    [x + 1, y + 1, z + 1],
                    [x, y + 1, z],
                ]
            } else {
                [
                    [x, y, z + 1],
                    [x + 1, y, z],
                    [x + 1, y + 1, z],
                    [x, y + 1, z + 1],
                ]
            };
            (corners, tile::LAYER)
        } else {
            (
                quad_corners(q).0,
                map.try_layer(q.block, q.dir).ok_or(error)?,
            )
        };
        let base = out.verts.len() as u32;
        out.verts
            .extend(corners.map(|corner| (corner, q.dir, layer)));
        out.indices
            .extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }
    Ok(out)
}

#[cfg(test)]
mod tests;
