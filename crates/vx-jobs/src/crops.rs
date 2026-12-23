//! Malla de cultivos de una sección (F8-P6.3): aparte del terreno, mismo vértice de 12 B.
//!
//! Cada cultivo son cuatro planos cutout: las dos diagonales de la celda y dos planos paralelos
//! al eje X a 3/8 y 5/8. Todos usan las normales de planta (6/7) del shader del terreno: así
//! reciben el recorte alfa y la luz ambiental de las plantas, y su UV sale de la `x` de mundo
//! (por eso ningún plano es paralelo al eje Z). Las posiciones van en octavos de bloque (bit 15
//! de `x`, como el agua) para poder desplazar cada planta un octavo y que el campo no se vea en
//! rejilla. La luz es la de la propia celda (el cultivo no tapa nada: su celda es aire).

use vx_core::light::LightSection;
use vx_core::sim::plants::Crop;
use vx_core::tex::crop;
use vx_render::lit_vertex::{LitVertex, VertexLight};
use vx_render::MeshVertex;

/// Normal de planta del shader (diagonal y planos de cultivo).
const PLANT_A: u8 = 6;
/// Segunda normal de planta (la otra diagonal).
const PLANT_B: u8 = 7;
/// Octavos de bloque por bloque.
const EIGHTHS: i32 = 8;
/// Bit de coordenadas finas (octavos) en la `x` del vértice.
const FINE: u16 = 0x8000;

/// Mezcla de 32 bits para el desplazamiento por celda (determinista).
fn jitter(cell: [i32; 3]) -> [i32; 2] {
    let [x, y, z] = cell.map(|v| v as u32);
    let mut h = x.wrapping_mul(0x9E37_79B1) ^ z.wrapping_mul(0x85EB_CA77) ^ y.rotate_left(16);
    h ^= h >> 15;
    h = h.wrapping_mul(0x2C1B_3C6D);
    h ^= h >> 12;
    // -1, 0 o +1 octavo en x y en z.
    [(h % 3) as i32 - 1, ((h >> 8) % 3) as i32 - 1]
}

/// Luz de la celda (cielo, bloque); cielo pleno si no hay luz calculada (ruta sin luz).
fn cell_light(light: Option<&LightSection>, local: [usize; 3]) -> (u8, u8) {
    let Some(light) = light else {
        return (15, 0);
    };
    light
        .get(local[0], local[1], local[2])
        .map_or((15, 0), |cell| (cell.sky(), cell.block()))
}

/// Malla de los cultivos de la sección `coord`. Vacía si no hay cultivos.
///
/// `crops` son celdas de **mundo** dentro de la sección; las de fuera se ignoran.
pub fn mesh_section(
    coord: [i32; 3],
    crops: impl IntoIterator<Item = ([i32; 3], Crop)>,
    light: Option<&LightSection>,
) -> (Vec<LitVertex>, Vec<u32>) {
    let mut vertices = Vec::new();
    let mut indices = Vec::new();
    mesh_section_into(coord, crops, light, &mut vertices, &mut indices);
    (vertices, indices)
}

/// Igual que [`mesh_section`], escribiendo en dos buffers que aporta el llamante.
///
/// Los buffers se **vacían** antes de mallar y conservan su capacidad: una sección llena son
/// 16 384 vértices y 24 576 índices (unos 294 KB), y pedirlos al asignador en cada malla es
/// memoria nueva que tocar por primera vez. Quien malla secciones una tras otra reutiliza los
/// mismos dos buffers.
pub fn mesh_section_into(
    coord: [i32; 3],
    crops: impl IntoIterator<Item = ([i32; 3], Crop)>,
    light: Option<&LightSection>,
    vertices: &mut Vec<LitVertex>,
    indices: &mut Vec<u32>,
) {
    vertices.clear();
    indices.clear();
    let crops = crops.into_iter();
    // Cuatro planos de cuatro vértices y seis índices por cultivo: se reserva de una vez.
    let (hint, _) = crops.size_hint();
    vertices.reserve(hint * 16);
    indices.reserve(hint * 24);
    for (cell, crop) in crops {
        let local = std::array::from_fn::<i32, 3, _>(|axis| cell[axis] - coord[axis] * 32);
        if local.iter().any(|v| !(0..32).contains(v)) {
            continue;
        }
        let [jx, jz] = jitter(cell);
        // En octavos; el desplazamiento no saca la planta de la sección.
        let x0 = (local[0] * EIGHTHS + jx).clamp(0, 31 * EIGHTHS);
        let z0 = (local[2] * EIGHTHS + jz).clamp(0, 31 * EIGHTHS);
        let y0 = local[1] * EIGHTHS;
        let y1 = y0 + EIGHTHS;
        let (sky, block) = cell_light(light, local.map(|v| v as usize));
        let light = VertexLight::new(sky.min(15), block.min(15), 3, 0).unwrap_or(VertexLight::DARK);
        let layer = crop::layer(crop.species(), crop.stage());
        let planes: [([i32; 2], [i32; 2], u8); 4] = [
            ([x0, z0], [x0 + EIGHTHS, z0 + EIGHTHS], PLANT_A),
            ([x0, z0 + EIGHTHS], [x0 + EIGHTHS, z0], PLANT_B),
            ([x0, z0 + 3], [x0 + EIGHTHS, z0 + 3], PLANT_A),
            ([x0, z0 + 5], [x0 + EIGHTHS, z0 + 5], PLANT_A),
        ];
        for ([ax, az], [bx, bz], normal) in planes {
            let base = vertices.len() as u32;
            for [x, y, z] in [[ax, y0, az], [bx, y0, bz], [bx, y1, bz], [ax, y1, az]] {
                // 0..=256 octavos cabe de sobra en los 15 bits de la coordenada fina.
                let position = [x as u16 | FINE, y as u16, z as u16];
                vertices.push(LitVertex::new(
                    MeshVertex::new(position, normal, layer),
                    light,
                ));
            }
            indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vx_core::sim::plants::Species;

    fn crop_at(stage_ticks: u64) -> Crop {
        Crop::planted(Species::Wheat, 7, [0, 0, 0], 0).advance(7, [0, 0, 0], stage_ticks)
    }

    #[test]
    fn cuatro_planos_por_cultivo_con_su_capa_y_normales_de_planta() {
        let crops = vec![([3, 65, 4], crop_at(0)), ([10, 65, 4], crop_at(30_000))];
        let (vertices, indices) = mesh_section([0, 2, 0], crops, None);
        assert_eq!(vertices.len(), 2 * 4 * 4);
        assert_eq!(indices.len(), 2 * 4 * 6);
        for vertex in &vertices[..16] {
            assert_eq!(
                (vertex.mesh().meta & 0x1FFF),
                crop::layer(Species::Wheat, 0)
            );
            assert!((vertex.mesh().meta >> 13) as u8 >= PLANT_A);
        }
        assert_eq!(
            (vertices[16].mesh().meta & 0x1FFF),
            crop::layer(Species::Wheat, vx_core::sim::plants::MAX_STAGE)
        );
    }

    #[test]
    fn las_posiciones_son_finas_y_quedan_dentro_de_la_seccion() {
        let crops: Vec<_> = (0..32)
            .flat_map(|z| (0..32).map(move |x| ([x, 64 + 31, z], crop_at(0))))
            .collect();
        let (vertices, _) = mesh_section([0, 2, 0], crops, None);
        for vertex in &vertices {
            let [x, y, z] = vertex.mesh().pos;
            assert_ne!(x & FINE, 0, "coordenada fina");
            let x = i32::from(x & !FINE);
            for v in [x, i32::from(y), i32::from(z)] {
                assert!(
                    (0..=32 * EIGHTHS + 1).contains(&v),
                    "{v} fuera de la sección"
                );
            }
        }
    }

    #[test]
    fn las_celdas_de_otra_seccion_se_ignoran_y_sin_cultivos_no_hay_malla() {
        let (vertices, indices) = mesh_section([0, 2, 0], vec![([3, 10, 3], crop_at(0))], None);
        assert!(vertices.is_empty() && indices.is_empty());
    }

    #[test]
    fn mallar_en_buffers_reutilizados_da_la_misma_malla() {
        // `LitVertex` no se compara directamente: se proyecta a sus campos.
        let campos = |vertices: &[LitVertex]| -> Vec<([u16; 3], u16, u16)> {
            vertices
                .iter()
                .map(|v| (v.mesh().pos, v.mesh().meta, v.light_bits()))
                .collect()
        };
        let llena: Vec<_> = (0..32)
            .flat_map(|z| (0..32).map(move |x| ([x, 70, z], crop_at(0))))
            .collect();
        let corta = vec![([3, 65, 4], crop_at(30_000))];
        let mut vertices = Vec::new();
        let mut indices = Vec::new();
        // Primero la grande y después la pequeña: no puede quedar nada de la anterior.
        mesh_section_into([0, 2, 0], llena.clone(), None, &mut vertices, &mut indices);
        let (esperados, esperados_idx) = mesh_section([0, 2, 0], llena, None);
        assert_eq!(vertices.len(), 1_024 * 16);
        assert_eq!(campos(&vertices), campos(&esperados));
        assert_eq!(indices, esperados_idx);
        let capacidad = vertices.capacity();
        mesh_section_into([0, 2, 0], corta.clone(), None, &mut vertices, &mut indices);
        let (esperados, esperados_idx) = mesh_section([0, 2, 0], corta, None);
        assert_eq!(vertices.len(), 16);
        assert_eq!(campos(&vertices), campos(&esperados));
        assert_eq!(indices, esperados_idx);
        assert_eq!(vertices.capacity(), capacidad, "la capacidad se conserva");
    }

    #[test]
    fn el_desplazamiento_es_determinista_y_variado() {
        assert_eq!(jitter([5, 6, 7]), jitter([5, 6, 7]));
        let distinct: std::collections::BTreeSet<_> = (0..64).map(|x| jitter([x, 65, 3])).collect();
        assert!(distinct.len() >= 5, "{distinct:?}");
    }
}
