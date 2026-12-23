//! RN-6: recorta el envío de una macro-sección sin cambiar el orden de sus caras.
//! Las caras opacas orientadas al otro lado se descartan a partir de su normal
//! declarada, sin depender del winding. Conserva los índices y su orden original.

use std::{iter, ops::Range};

use vx_core::tex::TileId;
use vx_render::{aabb_culled, lit_vertex::LitVertex, Plane};

// Por debajo de 128 triángulos conviene cubrir el hueco con el mismo dibujo.
const MIN_SPLIT_INDICES: u32 = 128 * 3;

#[derive(Debug)]
pub(crate) struct DirectionalRanges {
    spans: Box<[Span]>,
    section_min: [f32; 3],
    section_max: [f32; 3],
}

#[derive(Debug)]
struct Span {
    indices: Range<u32>,
    min: [f32; 3],
    max: [f32; 3],
    opaque_normal: Option<u16>,
}

struct LocalSpan {
    normal: u16,
    indices: Range<u32>,
    min: [u16; 3],
    max: [u16; 3],
    two_sided: bool,
}

impl DirectionalRanges {
    /// El mesher macro emite quads de cuatro vértices agrupados por dirección.
    /// Si un consumidor sube otro formato, se dibuja la malla entera.
    pub(crate) fn from_mesh(
        vertices: &[LitVertex],
        indices: &[u32],
        origin: [f32; 3],
        scale: f32,
    ) -> Option<Self> {
        if vertices.is_empty()
            || !vertices.len().is_multiple_of(4)
            || !indices.len().is_multiple_of(6)
            || vertices.len() / 4 != indices.len() / 6
        {
            return None;
        }
        u32::try_from(indices.len()).ok()?;

        let mut groups: Vec<LocalSpan> = Vec::with_capacity(6);
        for (quad, (corners, triangles)) in vertices
            .chunks_exact(4)
            .zip(indices.chunks_exact(6))
            .enumerate()
        {
            let base = (quad * 4) as u32;
            let normal = corners[0].mesh().meta >> 13;
            if normal >= 6 || !triangles.iter().all(|i| (base..base + 4).contains(i)) {
                return None;
            }
            let start = (quad * 6) as u32;
            if groups.last().is_none_or(|group| group.normal != normal) {
                if groups.last().is_some_and(|group| group.normal >= normal) {
                    return None;
                }
                groups.push(LocalSpan {
                    normal,
                    indices: start..start,
                    min: [u16::MAX; 3],
                    max: [0; 3],
                    two_sided: false,
                });
            }
            let group = groups.last_mut()?;
            group.indices.end = start + 6;
            let normal_axis = usize::from(normal / 2);
            let plane = corners[0].mesh().pos[normal_axis];
            for vertex in corners {
                let mesh = vertex.mesh();
                if mesh.meta >> 13 != normal || mesh.pos.iter().any(|&pos| pos > 32) {
                    return None;
                }
                group.two_sided |=
                    mesh.meta & 0x1fff == TileId::Water as u16 || mesh.pos[normal_axis] != plane;
                for (axis, pos) in mesh.pos.into_iter().enumerate() {
                    group.min[axis] = group.min[axis].min(pos);
                    group.max[axis] = group.max[axis].max(pos);
                }
            }
        }

        Some(Self {
            spans: groups
                .into_iter()
                .map(|group| {
                    let world = |pos: [u16; 3]| {
                        std::array::from_fn(|axis| origin[axis] + f32::from(pos[axis]) * scale)
                    };
                    let mut min = world(group.min);
                    let mut max = world(group.max);
                    for axis in 0..3 {
                        // La proyección de GPU y los planos CPU pueden redondear distinto.
                        let margin =
                            4.0 * f32::EPSILON * min[axis].abs().max(max[axis].abs()).max(1.0);
                        min[axis] -= margin;
                        max[axis] += margin;
                    }
                    // Los shaders desplazan la lámina macro entre -4,125 y +2,875 bloques.
                    // La geometría de agua se emite hacia +Y.
                    if group.normal == 2 {
                        min[1] -= 4.125;
                        max[1] += 2.875;
                    }
                    Span {
                        indices: group.indices,
                        min,
                        max,
                        opaque_normal: (!group.two_sided).then_some(group.normal),
                    }
                })
                .collect(),
            section_min: origin,
            section_max: origin.map(|coord| coord + 32.0 * scale),
        })
    }

    /// Devuelve rangos en orden de dibujo. Conserva las superficies a dos caras
    /// y solo divide el dibujo ante huecos que compensan el envío adicional.
    pub(crate) fn visible<'a>(
        &'a self,
        planes: &'a [Plane; 6],
        eye: [f32; 3],
    ) -> impl Iterator<Item = Range<u32>> + 'a {
        let mut visible = self.spans.iter().filter(move |span| {
            let back = span.opaque_normal.is_some_and(|normal| {
                let axis = usize::from(normal / 2);
                if normal.is_multiple_of(2) {
                    eye[axis] < self.section_min[axis]
                } else {
                    eye[axis] > self.section_max[axis]
                }
            });
            !back && !aabb_culled(planes, span.min, span.max)
        });
        let mut next = visible.next();
        iter::from_fn(move || {
            let mut range = next.take()?.indices.clone();
            for span in visible.by_ref() {
                if span.indices.start - range.end >= MIN_SPLIT_INDICES {
                    next = Some(span);
                    break;
                }
                range.end = span.indices.end;
            }
            Some(range)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vx_render::{lit_vertex::VertexLight, MeshVertex};

    fn quad(x: u16, normal: u8) -> [LitVertex; 4] {
        [[x, 8, 0], [x, 8, 1], [x, 9, 1], [x, 9, 0]]
            .map(|pos| LitVertex::new(MeshVertex::new(pos, normal, 0), VertexLight::DARK))
    }

    const INDICES: [u32; 18] = [0, 1, 2, 0, 2, 3, 4, 5, 6, 4, 6, 7, 8, 9, 10, 8, 10, 11];

    fn quad_indices(quads: u32) -> Vec<u32> {
        (0..quads)
            .flat_map(|quad| [0, 1, 2, 0, 2, 3].map(|corner| quad * 4 + corner))
            .collect()
    }

    fn x_frustum(min: f32, max: f32) -> [Plane; 6] {
        let mut planes = [Plane {
            n: [0.0; 3],
            d: 1.0,
        }; 6];
        planes[0] = Plane {
            n: [1.0, 0.0, 0.0],
            d: -min,
        };
        planes[1] = Plane {
            n: [-1.0, 0.0, 0.0],
            d: max,
        };
        planes
    }

    #[test]
    fn recorta_los_extremos_fuera_de_la_vista() {
        let vertices = [quad(2, 0), quad(8, 1), quad(12, 2)].concat();
        let ranges =
            DirectionalRanges::from_mesh(&vertices, &INDICES, [100.0, 0.0, 0.0], 2.0).unwrap();
        let eye = [120.0, 8.0, 8.0];
        assert!(ranges
            .visible(&x_frustum(108.0, 120.0), eye)
            .eq(iter::once(6..12)));
        assert!(ranges
            .visible(&x_frustum(110.0, 115.0), eye)
            .next()
            .is_none());
        assert!(ranges
            .visible(&x_frustum(104.0, 125.0), eye)
            .eq(iter::once(0..18)));
    }

    #[test]
    fn conserva_un_solo_rango_si_el_hueco_esta_en_medio() {
        let vertices = [quad(5, 0), quad(30, 1), quad(6, 2)].concat();
        let ranges = DirectionalRanges::from_mesh(&vertices, &INDICES, [0.0; 3], 2.0).unwrap();
        assert!(ranges
            .visible(&x_frustum(0.0, 25.0), [8.0; 3])
            .eq(iter::once(0..18)));
    }

    #[test]
    fn omite_un_hueco_grande_sin_reordenar_los_dibujos() {
        let hidden_quads = MIN_SPLIT_INDICES / 6;
        let mut vertices = quad(5, 0).to_vec();
        vertices.extend((0..hidden_quads).flat_map(|_| quad(30, 1)));
        vertices.extend(quad(6, 2));
        let indices = quad_indices(hidden_quads + 2);
        let ranges = DirectionalRanges::from_mesh(&vertices, &indices, [0.0; 3], 2.0).unwrap();
        assert_eq!(
            ranges
                .visible(&x_frustum(0.0, 25.0), [8.0; 3])
                .collect::<Vec<_>>(),
            [0..6, (6 + MIN_SPLIT_INDICES)..(12 + MIN_SPLIT_INDICES)]
        );
    }

    #[test]
    fn recorta_caras_opacas_que_dan_la_espalda_desde_fuera() {
        let vertices = [quad(16, 0), quad(8, 1)].concat();
        let ranges =
            DirectionalRanges::from_mesh(&vertices, &INDICES[..12], [0.0; 3], 2.0).unwrap();
        let planes = x_frustum(0.0, 64.0);
        assert!(ranges
            .visible(&planes, [-8.0, 8.0, 8.0])
            .eq(iter::once(6..12)));
        assert!(ranges
            .visible(&planes, [70.0, 8.0, 8.0])
            .eq(iter::once(0..6)));
        assert!(ranges.visible(&planes, [8.0; 3]).eq(iter::once(0..12)));
    }

    #[test]
    fn formatos_ajenos_a_las_macro_secciones_conservan_el_envio_completo() {
        let vertices = [quad(8, 0), quad(9, 6), quad(10, 1)].concat();
        assert!(DirectionalRanges::from_mesh(&vertices, &INDICES, [0.0; 3], 2.0).is_none());
        let mut indices = INDICES;
        indices[3] = 10;
        let vertices = [quad(8, 0), quad(9, 1), quad(10, 2)].concat();
        assert!(DirectionalRanges::from_mesh(&vertices, &indices, [0.0; 3], 2.0).is_none());
    }

    #[test]
    fn incluye_el_desplazamiento_vertical_del_agua_macro() {
        let vertices = [[8, 8, 0], [9, 8, 0], [9, 8, 1], [8, 8, 1]].map(|pos| {
            LitVertex::new(
                MeshVertex::new(pos, 2, TileId::Water as u16),
                VertexLight::DARK,
            )
        });
        let ranges = DirectionalRanges::from_mesh(&vertices, &INDICES[..6], [0.0; 3], 2.0).unwrap();
        let mut planes = x_frustum(0.0, 25.0);
        planes[2] = Plane {
            n: [0.0, -1.0, 0.0],
            d: 13.0,
        };
        assert!(ranges
            .visible(&planes, [8.0, -8.0, 8.0])
            .eq(iter::once(0..6)));
    }

    #[test]
    #[ignore = "requiere GPU: cargo test -p vx-render-wgpu -- --ignored rn6"]
    fn rn6_recorta_indices_macro_sin_cambiar_los_pixeles() {
        use std::collections::HashMap;

        use crate::origins::{Origins, ORIGIN_USAGE_TEST};
        use crate::resident::ResidentGeometry;
        use crate::{
            test_gpu, texture::BlockAtlas, upload_section_lit_scaled_tracked, world_pipeline,
        };
        use vx_core::tex::{FACE_NEG_X, FACE_NEG_Y, FACE_POS_X, FACE_POS_Y};
        use vx_render::{frustum_planes, SectionKey};

        let (device, queue) = test_gpu::device();
        let atlas = BlockAtlas::new(&device, &queue, &device.limits()).expect("atlas");
        let world = world_pipeline::create_lit(&device, test_gpu::TARGET_FORMAT, &atlas.layout);
        let (camera_buf, camera_bg) =
            world_pipeline::camera_bind_group(&device, &world.camera_layout);
        let mut origins = Origins::new(&device, &world.section_layout, ORIGIN_USAGE_TEST);
        let mut sections = HashMap::new();
        let mut resident = ResidentGeometry::default();
        let key = SectionKey([0; 3]);
        let light = VertexLight::new(15, 0, 3, 0).expect("luz de cielo");
        let edge = test_gpu::face_quad(FACE_POS_X)
            .0
            .into_iter()
            .map(|mut mesh| {
                mesh.pos = mesh.pos.map(|coord| 2 + coord * 4);
                mesh.pos[1] += 6;
                LitVertex::new(mesh, light)
            });
        let outside = test_gpu::face_quad(FACE_NEG_X)
            .0
            .into_iter()
            .map(|mut mesh| {
                mesh.pos[0] += 30;
                LitVertex::new(mesh, light)
            });
        let ground = test_gpu::face_quad(FACE_POS_Y)
            .0
            .into_iter()
            .map(|mut mesh| {
                mesh.pos = mesh.pos.map(|coord| coord * 8);
                LitVertex::new(mesh, light)
            });
        let underside = test_gpu::face_quad(FACE_NEG_Y)
            .0
            .into_iter()
            .map(|mut mesh| {
                // Queda dentro de la silueta de la cara superior con la vista oblicua.
                mesh.pos = mesh.pos.map(|coord| 2 + coord * 4);
                LitVertex::new(mesh, light)
            });
        let hidden_quads = MIN_SPLIT_INDICES / 6;
        let vertices: Vec<_> = edge
            .chain((0..hidden_quads).flat_map(|_| outside.clone()))
            .chain(ground)
            .chain(underside)
            .collect();
        let indices = quad_indices(hidden_quads + 3);
        let mut render = |scale, enabled| {
            let camera = test_gpu::camera_ortografica(
                [8.0 * scale, 40.0 * scale, 4.0 * scale],
                [4.0 * scale, 0.0, 4.0 * scale],
                [0.0, 0.0, 1.0],
                5.0 * scale,
            );
            upload_section_lit_scaled_tracked(
                &device,
                &queue,
                &mut origins,
                &mut sections,
                &mut resident,
                &world.section_layout,
                key,
                &vertices,
                &indices,
                scale,
                None,
                enabled,
            );
            if enabled {
                let ranges = sections[&key]
                    .directional_ranges
                    .as_ref()
                    .expect("rangos macro");
                assert_eq!(
                    ranges
                        .visible(&frustum_planes(&camera.view_proj), camera.eye)
                        .collect::<Vec<_>>(),
                    [0..6, (6 + MIN_SPLIT_INDICES)..(12 + MIN_SPLIT_INDICES)]
                );
            }
            let scene = test_gpu::Scene {
                pipeline: &world.pipeline,
                camera_buf: &camera_buf,
                camera_bg: &camera_bg,
                blocks_bg: &atlas.bind_group,
                origins_bg: origins.bind_group(),
                sections: &sections,
            };
            test_gpu::render_pixels(&device, &queue, &scene, &camera, 64, 64)
        };
        for scale in [2.0, 4.0] {
            let baseline = render(scale, false);
            assert!(baseline
                .chunks_exact(4)
                .any(|pixel| pixel != &baseline[..4]));
            assert!(
                baseline == render(scale, true),
                "imagen distinta en ×{scale}"
            );
        }
    }
}
