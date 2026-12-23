//! Pruebas manuales de F4-P7: Repeat en un quad greedy de 8x4.
//!
//! Escena: un solo quad de 8x4 bloques (4 vertices / 6 indices) frente a una referencia
//! tessellada de 32 quads unidad (128 vertices / 192 indices) en el mismo plano, con la
//! misma camara, material, capa y origen de seccion. Se dibujan con el pipeline, shader,
//! atlas y pase reales. El oraculo independiente es un patron analitico por texel y la
//! periodicidad estricta de 1 bloque en las 32 celdas; no se apoya en la tabla de
//! sombreado de ninguna revision: el multiplicador por normal se calibra en la propia
//! cara con una capa blanca.
//!
//! Ejecutar por backend en serie:
//!
//!   $env:WGPU_BACKEND = 'vulkan'
//!   $env:VOXEL_P4_ARTIFACTS = 'target/p7-artifacts'
//!   cargo test -p vx-render-wgpu -- --ignored --nocapture --test-threads=1

use std::collections::HashMap;

use crate::origins::{Origins, ORIGIN_USAGE_TEST};
use crate::test_gpu;
use crate::texture::BlockAtlas;
use crate::world_pipeline;
use vx_core::tex::{
    TileMap, CAP, FACE_NEG_X, FACE_NEG_Y, FACE_NEG_Z, FACE_POS_X, FACE_POS_Y, FACE_POS_Z, TILE,
};
use vx_render::{Camera, MeshVertex, SectionKey};
use wgpu::*;

/// El quad greedy mide 8x4 bloques y empieza en la posicion local (8,4).
const CELLS_U: u32 = 8;
const CELLS_V: u32 = 4;
const QUAD_W: u16 = 8;
const QUAD_H: u16 = 4;
const U0: u16 = 8;
const V0: u16 = 4;

/// Target cuadrado que cubre el quad 8x4 con 1,6 px por texel (mip 0 con Nearest).
const TARGET: u32 = 512;
const HALF_EXTENT: f32 = 5.0;

/// Capas sinteticas reservadas en la instancia de atlas de la prueba.
const PATTERN_LAYER: u16 = 255;
const SOLID_LAYER: u16 = 254;

/// Origenes estrictamente positivos y negativos (componentes no nulos).
const ORIGINS: [SectionKey; 2] = [SectionKey([2, 3, 1]), SectionKey([-2, -3, -1])];
const FACE_NAME: [&str; 6] = ["+X", "-X", "+Y", "-Y", "+Z", "-Z"];
const FACE_KEY: [&str; 6] = ["posx", "negx", "posy", "negy", "posz", "negz"];

/// Capas de la hierba de suelo por cara: +X,-X,+Y,-Y,+Z,-Z (tabla de la spec 2.5).
const REAL_LAYERS: [u16; 6] = [3, 3, 2, 1, 3, 3];

/// Texeles de muestreo dentro de cada celda de 1 bloque: 3 interiores y 4 de borde.
const PATTERN_ROLES: [(u32, u32); 7] = [
    (16, 16),
    (8, 8),
    (24, 24),
    (0, 16),
    (31, 16),
    (16, 0),
    (16, 31),
];
/// Muestras de material real: interior y dos bordes horizontales.
const REAL_ROLES: [(u32, u32); 5] = [(16, 16), (8, 8), (24, 24), (0, 16), (31, 16)];

/// Dispositivo, atlas, pipeline y origenes de produccion para una prueba.
struct P7Scene {
    device: Device,
    queue: Queue,
    atlas: BlockAtlas,
    world: world_pipeline::WorldPipeline,
    camera_buf: Buffer,
    camera_bg: BindGroup,
    origins: Origins,
}

impl P7Scene {
    fn new() -> P7Scene {
        let (device, queue) = test_gpu::device();
        let atlas = BlockAtlas::new(&device, &queue, &device.limits()).expect("atlas de bloques");
        let world = world_pipeline::create(&device, test_gpu::TARGET_FORMAT, &atlas.layout);
        let (camera_buf, camera_bg) =
            world_pipeline::camera_bind_group(&device, &world.camera_layout);
        let origins = Origins::new(&device, &world.section_layout, ORIGIN_USAGE_TEST);
        P7Scene {
            device,
            queue,
            atlas,
            world,
            camera_buf,
            camera_bg,
            origins,
        }
    }

    /// Escribe el mip 0 de una capa sintetica. La tabla de materiales usa 0..18.
    fn write_layer(&self, layer: u16, texel: impl Fn(u32, u32) -> [u8; 4]) {
        assert!(layer < CAP, "capa {layer} fuera del array");
        let mut data = Vec::with_capacity((TILE * TILE * 4) as usize);
        for y in 0..TILE {
            for x in 0..TILE {
                data.extend_from_slice(&texel(x, y));
            }
        }
        self.queue.write_texture(
            TexelCopyTextureInfo {
                texture: &self.atlas.texture,
                mip_level: 0,
                origin: Origin3d {
                    x: 0,
                    y: 0,
                    z: u32::from(layer),
                },
                aspect: TextureAspect::All,
            },
            &data,
            TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(TILE * 4),
                rows_per_image: Some(TILE),
            },
            Extent3d {
                width: TILE,
                height: TILE,
                depth_or_array_layers: 1,
            },
        );
    }

    /// Sube exactamente la geometria dada por el alta de produccion y dibuja la escena.
    ///
    /// Antes de dibujar comprueba que los buffers contienen justo esos vertices e
    /// indices: la escena greedy no puede esconder 32 baldosas con mas geometria.
    fn render(
        &mut self,
        key: SectionKey,
        vertices: &[MeshVertex],
        indices: &[u32],
        camera: &Camera,
    ) -> Vec<u8> {
        assert_eq!(core::mem::size_of::<MeshVertex>(), MeshVertex::SIZE);
        assert_eq!(MeshVertex::SIZE, 8);
        assert_eq!(
            bytemuck::cast_slice::<_, u8>(vertices).len(),
            vertices.len() * MeshVertex::SIZE
        );
        let mut sections = HashMap::new();
        let layout = self.world.pipeline.get_bind_group_layout(1);
        crate::upload_section_gpu(
            &self.device,
            &self.queue,
            &mut self.origins,
            &mut sections,
            &layout,
            key,
            vertices,
            indices,
        );
        let section = sections.get(&key).expect("la seccion debe quedar subida");
        assert_eq!(section.index_count as usize, indices.len());
        assert_eq!(
            section.byte_sizes().vb,
            (vertices.len() * MeshVertex::SIZE) as u64
        );
        assert_eq!(section.byte_sizes().ib, (indices.len() * 4) as u64);
        test_gpu::sin_errores_de_validacion(&self.device, || {
            test_gpu::render_pixels(
                &self.device,
                &self.queue,
                &test_gpu::Scene {
                    pipeline: &self.world.pipeline,
                    camera_buf: &self.camera_buf,
                    camera_bg: &self.camera_bg,
                    blocks_bg: &self.atlas.bind_group,
                    origins_bg: self.origins.bind_group(),
                    sections: &sections,
                },
                camera,
                TARGET,
                TARGET,
            )
        })
    }
}

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// Cara positiva -> plano local 1; cara negativa -> plano local 0.
fn plane_of(normal: u8) -> u16 {
    if normal.is_multiple_of(2) {
        1
    } else {
        0
    }
}

/// Ejes del plano de la cara: (u, v) con u = horizontal y v = vertical.
fn in_plane_axes(normal: u8) -> (usize, usize) {
    match normal {
        FACE_POS_X | FACE_NEG_X => (2, 1),
        FACE_POS_Y | FACE_NEG_Y => (0, 2),
        _ => (0, 1),
    }
}

/// Posicion local (0..=32) a partir de coordenadas del plano de la cara.
fn local_position(normal: u8, u: u16, v: u16, plane: u16) -> [u16; 3] {
    match normal {
        FACE_POS_X | FACE_NEG_X => [plane, v, u],
        FACE_POS_Y | FACE_NEG_Y => [u, plane, v],
        _ => [u, v, plane],
    }
}

fn local_position_f(normal: u8, u: f32, v: f32, plane: u16) -> [f32; 3] {
    match normal {
        FACE_POS_X | FACE_NEG_X => [plane as f32, v, u],
        FACE_POS_Y | FACE_NEG_Y => [u, plane as f32, v],
        _ => [u, v, plane as f32],
    }
}

/// Ejes de pantalla (derecha, arriba) de la camara ortografica de cada cara.
fn screen_axes(normal: u8) -> ([f32; 3], [f32; 3]) {
    match normal {
        FACE_POS_X => ([0.0, 0.0, -1.0], [0.0, 1.0, 0.0]),
        FACE_NEG_X => ([0.0, 0.0, 1.0], [0.0, 1.0, 0.0]),
        FACE_POS_Y => ([-1.0, 0.0, 0.0], [0.0, 0.0, 1.0]),
        FACE_NEG_Y => ([1.0, 0.0, 0.0], [0.0, 0.0, 1.0]),
        FACE_POS_Z => ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0]),
        _ => ([-1.0, 0.0, 0.0], [0.0, 1.0, 0.0]),
    }
}

/// Camara ortografica que cubre el quad 8x4 desde fuera de su cara.
///
/// Devuelve el centro del quad, la derecha y la arriba de pantalla para proyectar
/// posiciones de mundo a pixeles.
fn camera_for_quad(normal: u8, origin: [f32; 3]) -> (Camera, [f32; 3], [f32; 3], [f32; 3]) {
    let plane = plane_of(normal);
    let center_local = local_position_f(
        normal,
        U0 as f32 + QUAD_W as f32 / 2.0,
        V0 as f32 + QUAD_H as f32 / 2.0,
        plane,
    );
    let center = [
        origin[0] + center_local[0],
        origin[1] + center_local[1],
        origin[2] + center_local[2],
    ];
    let normal_dir = match normal {
        FACE_POS_X => [1.0, 0.0, 0.0],
        FACE_NEG_X => [-1.0, 0.0, 0.0],
        FACE_POS_Y => [0.0, 1.0, 0.0],
        FACE_NEG_Y => [0.0, -1.0, 0.0],
        FACE_POS_Z => [0.0, 0.0, 1.0],
        _ => [0.0, 0.0, -1.0],
    };
    let up = match normal {
        FACE_POS_X | FACE_NEG_X | FACE_POS_Z | FACE_NEG_Z => [0.0, 1.0, 0.0],
        _ => [0.0, 0.0, 1.0],
    };
    let eye = [
        center[0] + normal_dir[0] * 20.0,
        center[1] + normal_dir[1] * 20.0,
        center[2] + normal_dir[2] * 20.0,
    ];
    let camera = test_gpu::camera_ortografica(eye, center, up, HALF_EXTENT);
    let (right, screen_up) = screen_axes(normal);
    (camera, center, right, screen_up)
}

/// Pixel cuyo centro proyecta p (formula directa de la vista ortografica).
fn pixel_for_world(center: [f32; 3], right: [f32; 3], up: [f32; 3], p: [f32; 3]) -> (u32, u32) {
    let d = sub(p, center);
    let ndc_x = dot(d, right) / HALF_EXTENT;
    let ndc_y = dot(d, up) / HALF_EXTENT;
    let x = ((ndc_x + 1.0) * 0.5 * TARGET as f32 - 0.5).round();
    let y = ((1.0 - ndc_y) * 0.5 * TARGET as f32 - 0.5).round();
    assert!(
        (0.0..TARGET as f32).contains(&x) && (0.0..TARGET as f32).contains(&y),
        "pixel fuera del target: ({x},{y})"
    );
    (x as u32, y as u32)
}

/// Mundo que proyecta el centro del pixel (x, y).
fn world_for_pixel(center: [f32; 3], right: [f32; 3], up: [f32; 3], x: u32, y: u32) -> [f32; 3] {
    let ndc_x = 2.0 * (x as f32 + 0.5) / TARGET as f32 - 1.0;
    let ndc_y = 1.0 - 2.0 * (y as f32 + 0.5) / TARGET as f32;
    std::array::from_fn(|axis| {
        center[axis] + right[axis] * ndc_x * HALF_EXTENT + up[axis] * ndc_y * HALF_EXTENT
    })
}

/// Mapeo explicito de la spec 6.2, usado como referencia geometrica del texel.
fn spec_face_uv(normal: u8, p: [f32; 3]) -> (f32, f32) {
    match normal {
        FACE_POS_X | FACE_NEG_X => (p[2], -p[1]),
        FACE_POS_Y | FACE_NEG_Y => (p[0], p[2]),
        _ => (p[0], -p[1]),
    }
}

/// Texel que elige Nearest + Repeat para una UV de mundo.
fn uv_texel(u: f32, v: f32) -> (u32, u32) {
    let x = ((u * TILE as f32).floor() as i32).rem_euclid(TILE as i32);
    let y = ((v * TILE as f32).floor() as i32).rem_euclid(TILE as i32);
    (x as u32, y as u32)
}

/// Patron analitico: R codifica x, G codifica y, B una mezcla diagonal. Cada texel es
/// distinto y el borde izquierdo (x=0) no se parece al derecho (x=31).
fn asymmetric_texel(x: u32, y: u32) -> [u8; 4] {
    [
        (40 + 6 * x.min(TILE - 1)) as u8,
        (40 + 6 * y.min(TILE - 1)) as u8,
        (40 + 6 * ((3 * x + 5 * y + 7) % TILE)) as u8,
        255,
    ]
}

/// Color sRGB esperado de un texel con el multiplicador lineal calibrado de la cara.
fn texel_color(texel: [u8; 4], shade: f32) -> [u8; 3] {
    [
        test_gpu::srgb_encode(test_gpu::srgb_decode(texel[0]) * shade),
        test_gpu::srgb_encode(test_gpu::srgb_decode(texel[1]) * shade),
        test_gpu::srgb_encode(test_gpu::srgb_decode(texel[2]) * shade),
    ]
}

/// Geometria del quad greedy: exactamente 4 vertices y 6 indices.
fn greedy_geometry(normal: u8, layer: u16) -> (Vec<MeshVertex>, Vec<u32>) {
    let plane = plane_of(normal);
    let corners = [
        (U0, V0),
        (U0 + QUAD_W, V0),
        (U0 + QUAD_W, V0 + QUAD_H),
        (U0, V0 + QUAD_H),
    ];
    let vertices = corners
        .into_iter()
        .map(|(u, v)| MeshVertex::new(local_position(normal, u, v, plane), normal, layer))
        .collect();
    (vertices, vec![0, 1, 2, 0, 2, 3])
}

/// Referencia tessellada: un quad unidad por cada una de las 32 celdas.
fn tessellated_geometry(normal: u8, layer: u16) -> (Vec<MeshVertex>, Vec<u32>) {
    let plane = plane_of(normal);
    let mut vertices = Vec::with_capacity((CELLS_U * CELLS_V * 4) as usize);
    let mut indices = Vec::with_capacity((CELLS_U * CELLS_V * 6) as usize);
    for cell_v in 0..CELLS_V {
        for cell_u in 0..CELLS_U {
            let base = vertices.len() as u32;
            for (du, dv) in [(0u16, 0u16), (1, 0), (1, 1), (0, 1)] {
                let u = U0 + cell_u as u16 + du;
                let v = V0 + cell_v as u16 + dv;
                vertices.push(MeshVertex::new(
                    local_position(normal, u, v, plane),
                    normal,
                    layer,
                ));
            }
            indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
        }
    }
    (vertices, indices)
}

/// Comprueba normal, capa, posiciones locales 0..=32 y extension exacta 8x4.
fn assert_local_quad(vertices: &[MeshVertex], normal: u8, layer: u16) {
    let (axis_u, axis_v) = in_plane_axes(normal);
    let plane_axis = usize::from(normal / 2);
    let plane_value = plane_of(normal);
    let mut min = [u16::MAX; 3];
    let mut max = [0u16; 3];
    for vertex in vertices {
        assert_eq!((vertex.meta >> 13) as u8, normal, "normal del vertice");
        assert_eq!(vertex.meta & 0x1FFF, layer, "capa del vertice");
        for (axis, &value) in vertex.pos.iter().enumerate() {
            assert!(value <= 32, "posicion local {value} fuera de 0..=32");
            min[axis] = min[axis].min(value);
            max[axis] = max[axis].max(value);
        }
    }
    assert_eq!(min[plane_axis], plane_value, "plano local de la cara");
    assert_eq!(max[plane_axis], plane_value, "plano local de la cara");
    assert_eq!((min[axis_u], max[axis_u]), (U0, U0 + QUAD_W));
    assert_eq!((min[axis_v], max[axis_v]), (V0, V0 + QUAD_H));
}

/// Punto de mundo en el centro de un texel de una celda concreta.
fn cell_sample_point(
    normal: u8,
    origin: [f32; 3],
    cell_u: u32,
    cell_v: u32,
    role: (u32, u32),
) -> [f32; 3] {
    let u = U0 as f32 + cell_u as f32 + (role.0 as f32 + 0.5) / TILE as f32;
    let v = V0 as f32 + cell_v as f32 + (role.1 as f32 + 0.5) / TILE as f32;
    let local = local_position_f(normal, u, v, plane_of(normal));
    [
        origin[0] + local[0],
        origin[1] + local[1],
        origin[2] + local[2],
    ]
}

/// Proyecta un punto y devuelve el color observado y el texel geometrico esperado.
fn sample_point(
    pixels: &[u8],
    normal: u8,
    center: [f32; 3],
    right: [f32; 3],
    up: [f32; 3],
    point: [f32; 3],
) -> ([u8; 3], (u32, u32)) {
    let (x, y) = pixel_for_world(center, right, up, point);
    let actual = world_for_pixel(center, right, up, x, y);
    let (u, v) = spec_face_uv(normal, actual);
    let texel = uv_texel(u, v);
    let color = test_gpu::rgb(test_gpu::pixel(pixels, TARGET, x, y));
    (color, texel)
}

fn save(artifacts: Option<&std::path::Path>, name: &str, pixels: &[u8]) {
    if let Some(dir) = artifacts {
        test_gpu::guardar_bmp(&dir.join(format!("{name}.bmp")), pixels, TARGET, TARGET);
    }
}

fn max_image_diff(a: &[u8], b: &[u8]) -> u8 {
    assert_eq!(a.len(), b.len(), "imagenes de distinto tamano");
    let mut max = 0u8;
    for (pa, pb) in a.chunks_exact(4).zip(b.chunks_exact(4)) {
        for (ca, cb) in pa.iter().zip(pb.iter()) {
            max = max.max(ca.abs_diff(*cb));
        }
    }
    max
}

// ---------------------------------------------------------------- equivalencia geometrica

#[test]
#[ignore = "requiere GPU; ejecutar con --ignored --nocapture --test-threads=1"]
fn el_quad_greedy_y_la_referencia_de_32_quads_dibujan_los_mismos_pixeles() {
    let mut scene = P7Scene::new();
    scene.write_layer(PATTERN_LAYER, asymmetric_texel);
    let map = TileMap::new();
    let artifacts = test_gpu::artifact_dir();

    let mut combos = 0usize;
    let mut seen_normals = 0u8;
    let mut synthetic_max_diff = 0u8;
    let mut real_max_diff = 0u8;

    for normal in 0..6u8 {
        seen_normals |= 1 << normal;
        let real_layer = map
            .try_layer(vx_core::GRASS, normal)
            .expect("la hierba de suelo tiene capa en las seis caras");
        assert_eq!(
            real_layer,
            REAL_LAYERS[usize::from(normal)],
            "capa real de la cara {}",
            FACE_NAME[usize::from(normal)]
        );
        for key in ORIGINS {
            let origin = key.origin();
            assert!(
                origin.iter().all(|component| *component > 0.0)
                    || origin.iter().all(|component| *component < 0.0),
                "origen no estrictamente positivo ni negativo: {:?}",
                key.0
            );
            let (camera, _, _, _) = camera_for_quad(normal, origin);

            let (greedy_vertices, greedy_indices) = greedy_geometry(normal, PATTERN_LAYER);
            let (unit_vertices, unit_indices) = tessellated_geometry(normal, PATTERN_LAYER);
            assert_eq!((greedy_vertices.len(), greedy_indices.len()), (4, 6));
            assert_eq!((unit_vertices.len(), unit_indices.len()), (128, 192));
            assert_eq!(greedy_vertices.len() * MeshVertex::SIZE, 32);
            assert_eq!(unit_vertices.len() * MeshVertex::SIZE, 1024);
            assert_local_quad(&greedy_vertices, normal, PATTERN_LAYER);
            assert_local_quad(&unit_vertices, normal, PATTERN_LAYER);

            let greedy = scene.render(key, &greedy_vertices, &greedy_indices, &camera);
            let unit = scene.render(key, &unit_vertices, &unit_indices, &camera);
            let diff = max_image_diff(&greedy, &unit);
            synthetic_max_diff = synthetic_max_diff.max(diff);
            assert!(
                diff <= 1,
                "cara {} origen {:?}: greedy y 32 quads difieren hasta {diff} LSB",
                FACE_NAME[usize::from(normal)],
                key.0
            );

            let (real_greedy, real_greedy_indices) = greedy_geometry(normal, real_layer);
            let (real_unit, real_unit_indices) = tessellated_geometry(normal, real_layer);
            assert_eq!(
                (real_greedy.len(), real_greedy_indices.len()),
                (4, 6),
                "el material real no cambia la geometria greedy"
            );
            assert_eq!(
                (real_unit.len(), real_unit_indices.len()),
                (128, 192),
                "la referencia real debe tener 32 quads unidad"
            );
            assert_local_quad(&real_greedy, normal, real_layer);
            assert_local_quad(&real_unit, normal, real_layer);
            let real_a = scene.render(key, &real_greedy, &real_greedy_indices, &camera);
            let real_b = scene.render(key, &real_unit, &real_unit_indices, &camera);
            let real_diff = max_image_diff(&real_a, &real_b);
            real_max_diff = real_max_diff.max(real_diff);
            assert!(
                real_diff <= 1,
                "material real, cara {} origen {:?}: greedy y 32 quads difieren hasta {real_diff} LSB",
                FACE_NAME[usize::from(normal)],
                key.0
            );

            if key.0[0] > 0 {
                save(
                    artifacts.as_deref(),
                    &format!("p7-greedy-{}-pos", FACE_KEY[usize::from(normal)]),
                    &greedy,
                );
                save(
                    artifacts.as_deref(),
                    &format!("p7-unit-{}-pos", FACE_KEY[usize::from(normal)]),
                    &unit,
                );
            }
            combos += 1;
        }
    }

    assert_eq!(combos, 12, "6 caras x 2 origenes");
    assert_eq!(
        seen_normals, 0b0011_1111,
        "deben cubrirse las seis normales"
    );
    println!(
        "[p7] greedy 4/6 vs tessellated 128/192: 12 combinaciones, 8 B/vertice; diferencia maxima sintetica {synthetic_max_diff} LSB, material real {real_max_diff} LSB"
    );
}

// ---------------------------------------------------------------- 32 celdas y Repeat

#[test]
#[ignore = "requiere GPU; ejecutar con --ignored --nocapture --test-threads=1"]
fn el_quad_greedy_repite_el_tile_en_32_celdas_por_cara_y_origen() {
    let mut scene = P7Scene::new();
    scene.write_layer(PATTERN_LAYER, asymmetric_texel);
    scene.write_layer(SOLID_LAYER, |_, _| [255, 255, 255, 255]);
    let map = TileMap::new();
    let artifacts = test_gpu::artifact_dir();

    let mut combos = 0usize;
    let mut seen_normals = 0u8;
    let mut pattern_cells = 0usize;
    let mut pattern_samples = 0usize;
    let mut real_cells = 0usize;
    let mut real_samples = 0usize;

    for normal in 0..6u8 {
        seen_normals |= 1 << normal;
        let real_layer = map
            .try_layer(vx_core::GRASS, normal)
            .expect("la hierba de suelo tiene capa en las seis caras");
        assert_eq!(real_layer, REAL_LAYERS[usize::from(normal)]);

        for key in ORIGINS {
            let origin = key.origin();
            assert!(
                origin.iter().all(|component| *component > 0.0)
                    || origin.iter().all(|component| *component < 0.0),
                "origen no estrictamente positivo ni negativo: {:?}",
                key.0
            );
            let (camera, center, right, up) = camera_for_quad(normal, origin);

            // Calibracion del multiplicador lineal de la cara con una capa blanca: asi
            // la prueba no depende de la tabla de brillo de P5 ni de la de P6.
            let (solid_vertices, solid_indices) = greedy_geometry(normal, SOLID_LAYER);
            let solid_pixels = scene.render(key, &solid_vertices, &solid_indices, &camera);
            let solid_center = pixel_for_world(center, right, up, center);
            let solid = test_gpu::rgb(test_gpu::pixel(
                &solid_pixels,
                TARGET,
                solid_center.0,
                solid_center.1,
            ));
            assert!(
                solid[0].abs_diff(solid[1]) <= 2 && solid[1].abs_diff(solid[2]) <= 2,
                "la capa de calibracion debe ser blanca: {solid:?}"
            );
            let shade = (test_gpu::srgb_decode(solid[0])
                + test_gpu::srgb_decode(solid[1])
                + test_gpu::srgb_decode(solid[2]))
                / 3.0;
            assert!(shade > 0.05, "multiplicador de cara nulo: {shade}");

            let (greedy_vertices, greedy_indices) = greedy_geometry(normal, PATTERN_LAYER);
            assert_local_quad(&greedy_vertices, normal, PATTERN_LAYER);
            let pixels = scene.render(key, &greedy_vertices, &greedy_indices, &camera);
            let suffix = if key.0[0] < 0 { "neg" } else { "pos" };
            save(
                artifacts.as_deref(),
                &format!("p7-celdas-{}-{suffix}", FACE_KEY[usize::from(normal)]),
                &pixels,
            );

            let mut cell_values: Vec<[[u8; 3]; PATTERN_ROLES.len()]> = Vec::with_capacity(32);
            let mut cell_texels: Vec<[(u32, u32); PATTERN_ROLES.len()]> = Vec::with_capacity(32);
            let mut cells = 0usize;
            let samples_before = pattern_samples;
            for cell_v in 0..CELLS_V {
                for cell_u in 0..CELLS_U {
                    let mut values = [[0u8; 3]; PATTERN_ROLES.len()];
                    let mut texels = [(0u32, 0u32); PATTERN_ROLES.len()];
                    let mut role_count = 0usize;
                    for (role_index, role) in PATTERN_ROLES.iter().enumerate() {
                        let point = cell_sample_point(normal, origin, cell_u, cell_v, *role);
                        let (observed, texel) =
                            sample_point(&pixels, normal, center, right, up, point);
                        let expected = texel_color(asymmetric_texel(texel.0, texel.1), shade);
                        assert!(
                            test_gpu::diff(observed, expected) <= 2,
                            "cara {} origen {:?} celda ({cell_u},{cell_v}) rol {role_index} texel {texel:?}: {observed:?} != {expected:?}",
                            FACE_NAME[usize::from(normal)],
                            key.0
                        );
                        values[role_index] = observed;
                        texels[role_index] = texel;
                        pattern_samples += 1;
                        role_count += 1;
                    }
                    assert_eq!(role_count, PATTERN_ROLES.len(), "roles por celda");
                    // Borde horizontal y vertical duros: el texel 0 no se parece al 31.
                    assert!(
                        test_gpu::diff(values[3], values[4]) > 15,
                        "cara {} celda ({cell_u},{cell_v}): borde horizontal sin contraste",
                        FACE_NAME[usize::from(normal)]
                    );
                    assert!(
                        test_gpu::diff(values[5], values[6]) > 15,
                        "cara {} celda ({cell_u},{cell_v}): borde vertical sin contraste",
                        FACE_NAME[usize::from(normal)]
                    );
                    cell_values.push(values);
                    cell_texels.push(texels);
                    cells += 1;
                    pattern_cells += 1;
                }
            }
            assert_eq!(cells, 32, "8x4 celdas");
            assert_eq!(
                pattern_samples - samples_before,
                32 * PATTERN_ROLES.len(),
                "muestras por cara/origen"
            );
            for role in 0..PATTERN_ROLES.len() {
                for cell in 1..cell_values.len() {
                    assert!(
                        test_gpu::diff(cell_values[cell][role], cell_values[0][role]) <= 1,
                        "cara {} origen {:?}: la celda {cell} no repite el rol {role} de la celda 0",
                        FACE_NAME[usize::from(normal)],
                        key.0
                    );
                    assert_eq!(
                        cell_texels[cell][role],
                        cell_texels[0][role],
                        "cara {} origen {:?}: fase de texel distinta en la celda {cell} rol {role}",
                        FACE_NAME[usize::from(normal)],
                        key.0
                    );
                }
            }

            // Material real: la misma periodicidad de 1 bloque, sin patron sintetico.
            let (real_vertices, real_indices) = greedy_geometry(normal, real_layer);
            assert_local_quad(&real_vertices, normal, real_layer);
            let real_pixels = scene.render(key, &real_vertices, &real_indices, &camera);
            save(
                artifacts.as_deref(),
                &format!("p7-real-{}-{suffix}", FACE_KEY[usize::from(normal)]),
                &real_pixels,
            );
            let mut real_values: Vec<[[u8; 3]; REAL_ROLES.len()]> = Vec::with_capacity(32);
            let mut real_texels: Vec<[(u32, u32); REAL_ROLES.len()]> = Vec::with_capacity(32);
            let mut real_cells_combo = 0usize;
            let real_samples_before = real_samples;
            for cell_v in 0..CELLS_V {
                for cell_u in 0..CELLS_U {
                    let mut values = [[0u8; 3]; REAL_ROLES.len()];
                    let mut texels = [(0u32, 0u32); REAL_ROLES.len()];
                    let mut role_count = 0usize;
                    for (role_index, role) in REAL_ROLES.iter().enumerate() {
                        let point = cell_sample_point(normal, origin, cell_u, cell_v, *role);
                        let (observed, texel) =
                            sample_point(&real_pixels, normal, center, right, up, point);
                        values[role_index] = observed;
                        texels[role_index] = texel;
                        real_samples += 1;
                        role_count += 1;
                    }
                    assert_eq!(role_count, REAL_ROLES.len(), "roles reales por celda");
                    real_values.push(values);
                    real_texels.push(texels);
                    real_cells_combo += 1;
                    real_cells += 1;
                }
            }
            assert_eq!(real_cells_combo, 32, "8x4 celdas reales");
            assert_eq!(
                real_samples - real_samples_before,
                32 * REAL_ROLES.len(),
                "muestras reales por cara/origen"
            );
            for role in 0..REAL_ROLES.len() {
                for cell in 1..real_values.len() {
                    assert!(
                        test_gpu::diff(real_values[cell][role], real_values[0][role]) <= 1,
                        "material real, cara {} origen {:?}: la celda {cell} no repite el rol {role}",
                        FACE_NAME[usize::from(normal)],
                        key.0
                    );
                    assert_eq!(
                        real_texels[cell][role], real_texels[0][role],
                        "material real, cara {} origen {:?}: fase distinta en celda {cell} rol {role}",
                        FACE_NAME[usize::from(normal)],
                        key.0
                    );
                }
            }

            combos += 1;
        }
    }

    assert_eq!(combos, 12, "6 caras x 2 origenes");
    assert_eq!(
        seen_normals, 0b0011_1111,
        "deben cubrirse las seis normales"
    );
    assert_eq!(pattern_cells, 12 * 32, "celdas sinteticas exactas");
    assert_eq!(
        pattern_samples,
        12 * 32 * PATTERN_ROLES.len(),
        "muestras sinteticas exactas"
    );
    assert_eq!(real_cells, 12 * 32, "celdas reales exactas");
    assert_eq!(
        real_samples,
        12 * 32 * REAL_ROLES.len(),
        "muestras reales exactas"
    );
    println!(
        "[p7] Repeat en 8x4: 12 combinaciones x 32 celdas = 384 celdas por material; {} muestras sinteticas y {} reales por backend; 7/5 roles por celda",
        pattern_samples, real_samples
    );
}
