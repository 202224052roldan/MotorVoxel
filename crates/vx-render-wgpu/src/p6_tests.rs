//! Regresiones manuales de F4-P6 (GPU): orientación UV por cara y sombreado por normal.
//!
//! Todas las pruebas dibujan con el pipeline, el shader, el atlas y el uploader de
//! producción (world_pipeline::create, BlockAtlas, upload_section_gpu, draw_world). Las
//! capas 254 y 255 del array son sintéticas y solo existen dentro de estas pruebas:
//! sirven para aislar signos, ejes y la tabla de sombreado. Hierba y tronco se contrastan
//! contra los bytes reales de las recetas de P2 (recipes::render_layer), no contra una
//! copia del shader.
//!
//! Los orígenes de sección de las tablas son estrictamente positivos ([2,3,1]) y
//! negativos ([-2,-3,-1]); las comprobaciones independientes que ya existían conservan su
//! origen cero (las de P4/P5 y las testas de hierba de este módulo).
//!
//! Ejecutar por backend en serie:
//!
//!   $env:WGPU_BACKEND = 'vulkan'
//!   $env:VOXEL_P4_ARTIFACTS = 'target/p6-artifacts'
//!   cargo test -p vx-render-wgpu -- --ignored --nocapture --test-threads=1

use std::collections::HashMap;

use crate::origins::{Origins, ORIGIN_USAGE_TEST};
use crate::test_gpu;
use crate::texture::BlockAtlas;
use crate::world_pipeline;
use vx_core::tex::{
    recipes, TileMap, CAP, FACE_NEG_X, FACE_NEG_Y, FACE_NEG_Z, FACE_POS_X, FACE_POS_Y, FACE_POS_Z,
    TILE,
};
use vx_render::{Camera, MeshVertex, SectionKey};
use wgpu::*;

/// Capas de la tabla de la spec §2.5 usadas como referencia externa.
///
/// Se escriben aquí a propósito (en vez de preguntárselas a TileMap) para no validar la
/// tabla contra sí misma: si P5 horneara otra capa, el contraste de color fallaría.
const DIRT: u16 = 1;
const GRASS_TOP: u16 = 2;
const GRASS_SIDE: u16 = 3;
const LOG_TOP: u16 = 6;
const LOG_SIDE: u16 = 7;

/// Capas reservadas por las pruebas en la parte alta del array; la tabla usa 0..18.
const PATTERN_LAYER: u16 = 255;
const ALTERNATE_LAYER: u16 = 254;

/// Tabla explícita de la spec §6.3 (multiplicadores LINEALES), por normal 0..5.
const SPEC_SHADE: [f32; 6] = [0.86, 0.70, 1.00, 0.42, 0.80, 0.64];

/// Tabla anterior de F3/P5, solo para comprobar que la regresión distingue el cambio.
const P5_SHADE: [f32; 6] = [0.86, 0.66, 1.00, 0.35, 0.82, 0.66];

const FACE_NAME: [&str; 6] = ["+X", "-X", "+Y", "-Y", "+Z", "-Z"];
const FACE_KEY: [&str; 6] = ["posx", "negx", "posy", "negy", "posz", "negz"];
const SIDES: [u8; 4] = [FACE_POS_X, FACE_NEG_X, FACE_POS_Z, FACE_NEG_Z];
const CAPS: [u8; 2] = [FACE_POS_Y, FACE_NEG_Y];
const ORIGINS: [SectionKey; 2] = [SectionKey([2, 3, 1]), SectionKey([-2, -3, -1])];
const SAMPLES: [u32; 5] = [16, 24, 32, 40, 48];

/// Dispositivo, atlas, pipeline y orígenes de producción compartidos por una prueba.
struct P6Scene {
    device: Device,
    queue: Queue,
    atlas: BlockAtlas,
    world: world_pipeline::WorldPipeline,
    camera_buf: Buffer,
    camera_bg: BindGroup,
    origins: Origins,
}

impl P6Scene {
    fn new() -> P6Scene {
        let (device, queue) = test_gpu::device();
        let atlas = BlockAtlas::new(&device, &queue, &device.limits()).expect("atlas de bloques");
        let world = world_pipeline::create(&device, test_gpu::TARGET_FORMAT, &atlas.layout);
        let (camera_buf, camera_bg) =
            world_pipeline::camera_bind_group(&device, &world.camera_layout);
        let origins = Origins::new(&device, &world.section_layout, ORIGIN_USAGE_TEST);
        P6Scene {
            device,
            queue,
            atlas,
            world,
            camera_buf,
            camera_bg,
            origins,
        }
    }

    /// Escribe una capa de mip 0 con un patrón sintético. Las capas 254/255 no las usa la
    /// tabla de materiales, así que no alteran ninguna evidencia de P5.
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

    /// Sube un quad de la cara normal con la capa pedida y lo dibuja en un target 64x64.
    ///
    /// Usa el alta de sección y el pase de producción. El mapa de secciones es local para
    /// que cada render contenga exactamente el quad de esta cara.
    fn render_face(&mut self, key: SectionKey, normal: u8, layer: u16, camera: &Camera) -> Vec<u8> {
        let (quad, indices) = test_gpu::face_quad(normal);
        let vertices: Vec<MeshVertex> = quad
            .into_iter()
            .map(|vertex| MeshVertex::new(vertex.pos, normal, layer))
            .collect();
        let mut sections = HashMap::new();
        let layout = self.world.pipeline.get_bind_group_layout(1);
        crate::upload_section_gpu(
            &self.device,
            &self.queue,
            &mut self.origins,
            &mut sections,
            &layout,
            key,
            &vertices,
            &indices,
        );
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
                test_gpu::SMALL,
                test_gpu::SMALL,
            )
        })
    }
}

/// Ejes de pantalla (derecha, arriba) de la cámara ortográfica de cada cara.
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

/// Cámara ortográfica que mira de frente la cara normal del cubo unidad cuya esquina
/// está en origin (mundo). Devuelve el punto de la cara que queda en el centro de la
/// vista, la derecha y la arriba de pantalla.
///
/// El punto central se desplaza 0.51 en los dos ejes de la cara (igual que
/// test_gpu::face_camera) para no muestrear justo el borde del quad.
fn camera_for_face(normal: u8, origin: [f32; 3]) -> (Camera, [f32; 3], [f32; 3], [f32; 3]) {
    let mut center = [origin[0] + 0.51, origin[1] + 0.51, origin[2] + 0.51];
    let axis = usize::from(normal / 2);
    center[axis] = origin[axis] + if normal.is_multiple_of(2) { 1.0 } else { 0.0 };
    let (eye, up) = match normal {
        FACE_POS_X => ([center[0] + 20.0, center[1], center[2]], [0.0, 1.0, 0.0]),
        FACE_NEG_X => ([center[0] - 20.0, center[1], center[2]], [0.0, 1.0, 0.0]),
        FACE_POS_Y => ([center[0], center[1] + 20.0, center[2]], [0.0, 0.0, 1.0]),
        FACE_NEG_Y => ([center[0], center[1] - 20.0, center[2]], [0.0, 0.0, 1.0]),
        FACE_POS_Z => ([center[0], center[1], center[2] + 20.0], [0.0, 1.0, 0.0]),
        _ => ([center[0], center[1], center[2] - 20.0], [0.0, 1.0, 0.0]),
    };
    let (right, screen_up) = screen_axes(normal);
    (
        test_gpu::camera_at(eye, center, up),
        center,
        right,
        screen_up,
    )
}

/// Punto de mundo que proyecta el centro del píxel (x, y).
fn pixel_world_point(x: u32, y: u32, center: [f32; 3], right: [f32; 3], up: [f32; 3]) -> [f32; 3] {
    let step = 1.5 / test_gpu::SMALL as f32;
    let dx = (x as f32 + 0.5) * step - 0.75;
    let dy = 0.75 - (y as f32 + 0.5) * step;
    std::array::from_fn(|axis| center[axis] + right[axis] * dx + up[axis] * dy)
}

/// ¿Cae p dentro del quad de la cara, con margen para no tocar los bordes?
fn inside_face(normal: u8, origin: [f32; 3], p: [f32; 3]) -> bool {
    let q = [p[0] - origin[0], p[1] - origin[1], p[2] - origin[2]];
    let inside = |v: f32| v > 0.02 && v < 0.98;
    match normal {
        FACE_POS_X => (q[0] - 1.0).abs() < 1e-3 && inside(q[1]) && inside(q[2]),
        FACE_NEG_X => q[0].abs() < 1e-3 && inside(q[1]) && inside(q[2]),
        FACE_POS_Y => (q[1] - 1.0).abs() < 1e-3 && inside(q[0]) && inside(q[2]),
        FACE_NEG_Y => q[1].abs() < 1e-3 && inside(q[0]) && inside(q[2]),
        FACE_POS_Z => (q[2] - 1.0).abs() < 1e-3 && inside(q[0]) && inside(q[1]),
        _ => q[2].abs() < 1e-3 && inside(q[0]) && inside(q[1]),
    }
}

/// Mapeo explícito de la spec §6.2. Es la referencia externa al shader: ±X = (z, -y),
/// ±Y = (x, z), ±Z = (x, -y).
fn spec_face_uv(normal: u8, p: [f32; 3]) -> (f32, f32) {
    match normal {
        FACE_POS_X | FACE_NEG_X => (p[2], -p[1]),
        FACE_POS_Y | FACE_NEG_Y => (p[0], p[2]),
        _ => (p[0], -p[1]),
    }
}

/// Texel que selecciona el sampler (Nearest + Repeat) para esas coordenadas.
fn uv_texel(u: f32, v: f32) -> (i32, i32) {
    let ix = ((u * TILE as f32).floor() as i32).rem_euclid(TILE as i32);
    let iy = ((v * TILE as f32).floor() as i32).rem_euclid(TILE as i32);
    (ix, iy)
}

/// Color sRGB esperado de un texel RGBA8 sRGB con un multiplicador lineal.
fn expected_texel(texel: [u8; 4], shade: f32) -> [u8; 3] {
    [
        test_gpu::srgb_encode(test_gpu::srgb_decode(texel[0]) * shade),
        test_gpu::srgb_encode(test_gpu::srgb_decode(texel[1]) * shade),
        test_gpu::srgb_encode(test_gpu::srgb_decode(texel[2]) * shade),
    ]
}

/// Color esperado de un texel de una capa de nivel 0 (fila 0 = arriba de la imagen).
fn expected_layer_texel(level0: &[u8], ix: i32, iy: i32, shade: f32) -> [u8; 3] {
    let x = ix.rem_euclid(TILE as i32) as usize;
    let y = iy.rem_euclid(TILE as i32) as usize;
    let index = (y * TILE as usize + x) * 4;
    expected_texel(
        [
            level0[index],
            level0[index + 1],
            level0[index + 2],
            level0[index + 3],
        ],
        shade,
    )
}

/// Bytes de nivel 0 de una capa, generados con la receta real de P2 y su semilla.
fn layer_level0(map: &TileMap, wanted_layer: u16) -> Vec<u8> {
    for (layer, tile) in map.tiles() {
        if layer == wanted_layer {
            let def = map
                .def_of_tile(tile)
                .expect("la capa pertenece a un material");
            return recipes::render_layer(tile, recipes::seed_for(def.seed, tile));
        }
    }
    panic!("la capa {wanted_layer} no tiene identidad en la tabla");
}

fn save_artifact(artifacts: Option<&std::path::Path>, name: &str, pixels: &[u8]) {
    if let Some(dir) = artifacts {
        test_gpu::guardar_bmp(
            &dir.join(format!("{name}.bmp")),
            pixels,
            test_gpu::SMALL,
            test_gpu::SMALL,
        );
    }
}

fn luminance(rgb: [u8; 3]) -> f32 {
    0.2126 * f32::from(rgb[0]) + 0.7152 * f32::from(rgb[1]) + 0.0722 * f32::from(rgb[2])
}

/// Patrón asimétrico de la capa sintética: R codifica x, G codifica y, B una diagonal.
/// Cualquier volteo, intercambio de ejes o capa equivocada cambia el color del texel.
fn asymmetric_pattern(x: u32, y: u32) -> [u8; 4] {
    [
        (6 + 8 * x.min(TILE - 1)) as u8,
        (6 + 8 * y.min(TILE - 1)) as u8,
        (64 + 4 * ((x + y) % TILE)) as u8,
        255,
    ]
}

// ---------------------------------------------------------------- orientación UV

#[test]
#[ignore = "requiere GPU; ejecutar con --ignored --nocapture --test-threads=1"]
fn la_textura_asimetrica_detecta_volteos_ejes_y_capa_incorrecta() {
    let mut scene = P6Scene::new();
    scene.write_layer(PATTERN_LAYER, asymmetric_pattern);
    // Capa alternativa distinta: si el shader muestreara la capa equivocada, se vería rojo.
    scene.write_layer(ALTERNATE_LAYER, |_, _| [240, 40, 40, 255]);
    let artifacts = test_gpu::artifact_dir();

    let mut samples = 0usize;
    let mut v_flip_sensitive = 0usize;
    let mut axes_sensitive = 0usize;
    let mut layer_sensitive = 0usize;

    for normal in 0..6u8 {
        for key in ORIGINS {
            let origin = key.origin();
            let (camera, center, right, up) = camera_for_face(normal, origin);
            let pixels = scene.render_face(key, normal, PATTERN_LAYER, &camera);
            let shade = SPEC_SHADE[usize::from(normal)];
            let mut combo_samples = 0usize;

            for y in SAMPLES {
                for x in SAMPLES {
                    let p = pixel_world_point(x, y, center, right, up);
                    if !inside_face(normal, origin, p) {
                        continue;
                    }
                    let (u, v) = spec_face_uv(normal, p);
                    let (ix, iy) = uv_texel(u, v);
                    let observed = test_gpu::rgb(test_gpu::pixel(&pixels, test_gpu::SMALL, x, y));
                    let expected = expected_texel(asymmetric_pattern(ix as u32, iy as u32), shade);
                    assert!(
                        test_gpu::diff(observed, expected) <= 2,
                        "cara {}, origen {:?}, píxel ({x},{y}), uv ({u:.3},{v:.3}), texel ({ix},{iy}): {observed:?} != {expected:?}",
                        FACE_NAME[usize::from(normal)],
                        key.0
                    );
                    samples += 1;
                    combo_samples += 1;

                    // La prueba debe distinguir los errores que P6 evita. Solo se exige
                    // comparación cuando el texel mutante es claramente distinto.
                    let (mx, my) = uv_texel(u, -v);
                    let v_mutant = expected_texel(asymmetric_pattern(mx as u32, my as u32), shade);
                    if (mx, my) != (ix, iy) && test_gpu::diff(expected, v_mutant) > 12 {
                        assert!(
                            test_gpu::diff(observed, v_mutant) > 6,
                            "cara {}: el píxel {observed:?} coincide con v invertida",
                            FACE_NAME[usize::from(normal)]
                        );
                        v_flip_sensitive += 1;
                    }

                    let (ex, ey) = uv_texel(v, u);
                    let axes_mutant =
                        expected_texel(asymmetric_pattern(ex as u32, ey as u32), shade);
                    if (ex, ey) != (ix, iy) && test_gpu::diff(expected, axes_mutant) > 12 {
                        assert!(
                            test_gpu::diff(observed, axes_mutant) > 6,
                            "cara {}: el píxel {observed:?} coincide con ejes intercambiados",
                            FACE_NAME[usize::from(normal)]
                        );
                        axes_sensitive += 1;
                    }

                    let layer_mutant = expected_texel([240, 40, 40, 255], shade);
                    if test_gpu::diff(expected, layer_mutant) > 12 {
                        assert!(
                            test_gpu::diff(observed, layer_mutant) > 6,
                            "cara {}: el píxel {observed:?} coincide con la capa alternativa",
                            FACE_NAME[usize::from(normal)]
                        );
                        layer_sensitive += 1;
                    }
                }
            }

            assert_eq!(
                combo_samples,
                SAMPLES.len() * SAMPLES.len(),
                "cara {} origen {:?}: faltan muestras dentro de la cara",
                FACE_NAME[usize::from(normal)],
                key.0
            );

            let suffix = if key.0[0] < 0 { "neg" } else { "pos" };
            save_artifact(
                artifacts.as_deref(),
                &format!("p6-asimetrica-{}-{suffix}", FACE_KEY[usize::from(normal)]),
                &pixels,
            );
        }
    }

    assert_eq!(
        samples,
        6 * ORIGINS.len() * SAMPLES.len() * SAMPLES.len(),
        "se esperaban 300 muestras (6 caras x 2 orígenes x 25)"
    );
    assert!(
        v_flip_sensitive >= 20,
        "la prueba no detectaría v invertida: {v_flip_sensitive}"
    );
    assert!(
        axes_sensitive >= 20,
        "la prueba no detectaría ejes cambiados: {axes_sensitive}"
    );
    assert!(
        layer_sensitive >= 20,
        "la prueba no detectaría una capa equivocada: {layer_sensitive}"
    );
    println!(
        "[p6] asimétrica: {samples} muestras exactas; {v_flip_sensitive} distinguen v invertida, {axes_sensitive} ejes y {layer_sensitive} capa incorrecta"
    );
}

// ---------------------------------------------------------------- hierba de suelo

#[test]
#[ignore = "requiere GPU; ejecutar con --ignored --nocapture --test-threads=1"]
fn la_hierba_tiene_banda_verde_arriba_en_las_cuatro_caras_laterales() {
    let mut scene = P6Scene::new();
    let map = TileMap::new();
    // El catálogo consulta por id con estado 0 (F13-P5); el 3 de antes era el material puro.
    assert_eq!(map.try_layer(vx_core::GRASS, FACE_POS_Y), Some(GRASS_TOP));
    assert_eq!(map.try_layer(vx_core::GRASS, FACE_NEG_Y), Some(DIRT));
    for normal in SIDES {
        assert_eq!(
            map.try_layer(vx_core::GRASS, normal),
            Some(GRASS_SIDE),
            "la hierba de suelo debe usar su capa lateral en la cara {}",
            FACE_NAME[usize::from(normal)]
        );
    }

    let grass = layer_level0(&map, GRASS_SIDE);
    let dirt = layer_level0(&map, DIRT);
    let top_layer0 = layer_level0(&map, GRASS_TOP);
    let artifacts = test_gpu::artifact_dir();
    let mut total_green = 0usize;
    let mut total_dirt = 0usize;

    // Las cuatro laterales: la banda verde de la receta (filas 0..8 del tile) debe caer
    // ARRIBA del bloque en el render. Un signo de v invertido pondría tierra arriba.
    for normal in SIDES {
        for key in ORIGINS {
            let origin = key.origin();
            let (camera, center, right, up) = camera_for_face(normal, origin);
            let pixels = scene.render_face(key, normal, GRASS_SIDE, &camera);
            let shade = SPEC_SHADE[usize::from(normal)];
            let mut green_samples = 0usize;
            let mut dirt_samples = 0usize;

            for y in (8..56).step_by(2) {
                for x in (8..56).step_by(2) {
                    let p = pixel_world_point(x, y, center, right, up);
                    if !inside_face(normal, origin, p) {
                        continue;
                    }
                    let (u, v) = spec_face_uv(normal, p);
                    let (ix, iy) = uv_texel(u, v);
                    let observed = test_gpu::rgb(test_gpu::pixel(&pixels, test_gpu::SMALL, x, y));
                    let expected = expected_layer_texel(&grass, ix, iy, shade);
                    assert!(
                        test_gpu::diff(observed, expected) <= 2,
                        "hierba cara {}, origen {:?}, píxel ({x},{y}), texel ({ix},{iy}): {observed:?} != {expected:?}",
                        FACE_NAME[usize::from(normal)],
                        key.0
                    );
                    // La máscara no depende de la fórmula del shader: la paleta de hierba
                    // tiene G dominante y la de tierra R dominante.
                    if iy <= 2 {
                        green_samples += 1;
                        assert!(
                            observed[1] > observed[0] && observed[1] > observed[2],
                            "la banda superior de la cara {} debe ser verde: {observed:?}",
                            FACE_NAME[usize::from(normal)]
                        );
                    } else if iy >= 29 {
                        dirt_samples += 1;
                        assert!(
                            observed[0] > observed[1] && observed[1] > observed[2],
                            "la parte inferior de la cara {} debe ser tierra: {observed:?}",
                            FACE_NAME[usize::from(normal)]
                        );
                    }
                }
            }

            assert!(
                green_samples >= 4,
                "cara {}: sin muestras verdes",
                FACE_NAME[usize::from(normal)]
            );
            assert!(
                dirt_samples >= 4,
                "cara {}: sin muestras de tierra",
                FACE_NAME[usize::from(normal)]
            );
            total_green += green_samples;
            total_dirt += dirt_samples;
            let suffix = if key.0[0] < 0 { "neg" } else { "pos" };
            save_artifact(
                artifacts.as_deref(),
                &format!("p6-hierba-{}-{suffix}", FACE_KEY[usize::from(normal)]),
                &pixels,
            );
        }
    }

    // La testa (+Y) es hierba y la base (-Y) es tierra: confirma que la capa lateral no se
    // está usando en las caras horizontales. Se mantiene en origen cero y exige las 25
    // muestras de la rejilla para que ningún continue pueda saltarse la comparación.
    let mut cap_samples = 0usize;
    for (normal, layer, level0, label) in [
        (FACE_POS_Y, GRASS_TOP, &top_layer0, "hierba +Y"),
        (FACE_NEG_Y, DIRT, &dirt, "tierra -Y"),
    ] {
        let key = SectionKey([0, 0, 0]);
        let (camera, center, right, up) = camera_for_face(normal, [0.0; 3]);
        let pixels = scene.render_face(key, normal, layer, &camera);
        let shade = SPEC_SHADE[usize::from(normal)];
        let mut combo_samples = 0usize;
        for y in SAMPLES {
            for x in SAMPLES {
                let p = pixel_world_point(x, y, center, right, up);
                if !inside_face(normal, [0.0; 3], p) {
                    continue;
                }
                let (u, v) = spec_face_uv(normal, p);
                let (ix, iy) = uv_texel(u, v);
                let observed = test_gpu::rgb(test_gpu::pixel(&pixels, test_gpu::SMALL, x, y));
                let expected = expected_layer_texel(level0, ix, iy, shade);
                assert!(
                    test_gpu::diff(observed, expected) <= 2,
                    "{label}, píxel ({x},{y}): {observed:?} != {expected:?}"
                );
                combo_samples += 1;
                if normal == FACE_POS_Y {
                    assert!(
                        observed[1] > observed[0] && observed[1] > observed[2],
                        "la testa de hierba debe ser verde: {observed:?}"
                    );
                } else {
                    assert!(
                        observed[0] > observed[1] && observed[1] > observed[2],
                        "la base de hierba debe ser tierra: {observed:?}"
                    );
                }
            }
        }
        assert_eq!(
            combo_samples,
            SAMPLES.len() * SAMPLES.len(),
            "{label}: faltan muestras dentro de la cara"
        );
        cap_samples += combo_samples;
        save_artifact(
            artifacts.as_deref(),
            &format!("p6-{}-testa", FACE_KEY[usize::from(normal)]),
            &pixels,
        );
    }
    assert_eq!(
        cap_samples,
        2 * SAMPLES.len() * SAMPLES.len(),
        "se esperaban 50 muestras en las testas +Y/-Y"
    );

    println!(
        "[p6] hierba: {total_green} muestras verdes arriba y {total_dirt} de tierra abajo en las 4 laterales, con orígenes estrictamente positivos y negativos; {cap_samples} muestras +Y/-Y"
    );
}

// ---------------------------------------------------------------- tronco

#[test]
#[ignore = "requiere GPU; ejecutar con --ignored --nocapture --test-threads=1"]
fn el_tronco_muestra_vetas_verticales_y_anillos_en_las_testas() {
    let mut scene = P6Scene::new();
    let map = TileMap::new();
    // Material tronco con estado 0 (F13-P5): el id ya no es el número de material.
    assert_eq!(map.try_layer(vx_core::WOOD, FACE_POS_Y), Some(LOG_TOP));
    assert_eq!(map.try_layer(vx_core::WOOD, FACE_NEG_Y), Some(LOG_TOP));
    for normal in SIDES {
        assert_eq!(
            map.try_layer(vx_core::WOOD, normal),
            Some(LOG_SIDE),
            "el tronco debe usar corteza en la cara {}",
            FACE_NAME[usize::from(normal)]
        );
    }

    let bark = layer_level0(&map, LOG_SIDE);
    let cap = layer_level0(&map, LOG_TOP);
    let artifacts = test_gpu::artifact_dir();

    // Propiedad independiente de la receta (no del shader): las vetas de la corteza
    // dominan en horizontal. Si la textura se rotara 90°, esta prueba y el contraste de
    // píxeles de abajo lo detectarían.
    let (var_x, var_y) = bark_variation(&bark);
    assert!(
        var_x > var_y * 2.0,
        "la corteza debe tener vetas verticales: variación X {var_x:.2} vs Y {var_y:.2}"
    );

    let mut samples = 0usize;
    let mut axes_sensitive = 0usize;

    // Nota: la corteza es casi constante en vertical (sus vetas lo son), así que un solo
    // píxel no distingue v invertida. Esa sensibilidad la cubren la textura asimétrica y
    // la banda de hierba. Aquí se demuestra la orientación con la anisotropía de la receta
    // y con que el render no coincide con el mapeo de ejes intercambiados.
    for normal in SIDES {
        for key in ORIGINS {
            let origin = key.origin();
            let (camera, center, right, up) = camera_for_face(normal, origin);
            let pixels = scene.render_face(key, normal, LOG_SIDE, &camera);
            let shade = SPEC_SHADE[usize::from(normal)];
            let mut combo_samples = 0usize;

            for y in SAMPLES {
                for x in SAMPLES {
                    let p = pixel_world_point(x, y, center, right, up);
                    if !inside_face(normal, origin, p) {
                        continue;
                    }
                    let (u, v) = spec_face_uv(normal, p);
                    let (ix, iy) = uv_texel(u, v);
                    let observed = test_gpu::rgb(test_gpu::pixel(&pixels, test_gpu::SMALL, x, y));
                    let expected = expected_layer_texel(&bark, ix, iy, shade);
                    assert!(
                        test_gpu::diff(observed, expected) <= 2,
                        "corteza cara {}, origen {:?}, píxel ({x},{y}), texel ({ix},{iy}): {observed:?} != {expected:?}",
                        FACE_NAME[usize::from(normal)],
                        key.0
                    );
                    samples += 1;
                    combo_samples += 1;

                    let (ex, ey) = uv_texel(v, u);
                    let axes_mutant = expected_layer_texel(&bark, ex, ey, shade);
                    if test_gpu::diff(expected, axes_mutant) > 12 {
                        assert!(
                            test_gpu::diff(observed, axes_mutant) > 6,
                            "corteza cara {}: {observed:?} coincide con ejes intercambiados",
                            FACE_NAME[usize::from(normal)]
                        );
                        axes_sensitive += 1;
                    }
                }
            }

            assert_eq!(
                combo_samples,
                SAMPLES.len() * SAMPLES.len(),
                "corteza cara {} origen {:?}: faltan muestras dentro de la cara",
                FACE_NAME[usize::from(normal)],
                key.0
            );

            let suffix = if key.0[0] < 0 { "neg" } else { "pos" };
            save_artifact(
                artifacts.as_deref(),
                &format!("p6-tronco-{}-{suffix}", FACE_KEY[usize::from(normal)]),
                &pixels,
            );
        }
    }

    assert_eq!(
        samples,
        SIDES.len() * ORIGINS.len() * SAMPLES.len() * SAMPLES.len(),
        "se esperaban 200 muestras de corteza (4 caras x 2 orígenes x 25)"
    );
    assert!(
        axes_sensitive >= 5,
        "la prueba no detectaría ejes cambiados en corteza: {axes_sensitive}"
    );

    // Testas ±Y: anillos concéntricos (el núcleo es más oscuro) y capa LogTop, no LogSide.
    let mut cap_count = 0usize;
    for normal in CAPS {
        for key in ORIGINS {
            let origin = key.origin();
            let (camera, center, right, up) = camera_for_face(normal, origin);
            let pixels = scene.render_face(key, normal, LOG_TOP, &camera);
            let shade = SPEC_SHADE[usize::from(normal)];

            let mut core: Option<(u32, u32, [u8; 3], f32)> = None;
            let mut ring: Option<(u32, u32, [u8; 3], f32)> = None;
            let mut combo_samples = 0usize;
            for y in SAMPLES {
                for x in SAMPLES {
                    let p = pixel_world_point(x, y, center, right, up);
                    if !inside_face(normal, origin, p) {
                        continue;
                    }
                    let (u, v) = spec_face_uv(normal, p);
                    let (ix, iy) = uv_texel(u, v);
                    let observed = test_gpu::rgb(test_gpu::pixel(&pixels, test_gpu::SMALL, x, y));
                    let expected = expected_layer_texel(&cap, ix, iy, shade);
                    assert!(
                        test_gpu::diff(observed, expected) <= 2,
                        "testa {}, origen {:?}, píxel ({x},{y}), texel ({ix},{iy}): {observed:?} != {expected:?}",
                        FACE_NAME[usize::from(normal)],
                        key.0
                    );
                    combo_samples += 1;

                    // Radio en texeles del centro del tile (receta de anillos).
                    let rx = (ix as f32 + 0.5) / TILE as f32 - 0.5;
                    let ry = (iy as f32 + 0.5) / TILE as f32 - 0.5;
                    let radius = 2.0 * (rx * rx + ry * ry).sqrt();
                    if radius < 0.2 && core.is_none_or(|(_, _, _, l)| luminance(observed) < l) {
                        core = Some((x, y, observed, luminance(observed)));
                    }
                    if (0.45..0.9).contains(&radius)
                        && ring.is_none_or(|(_, _, _, l)| luminance(observed) > l)
                    {
                        ring = Some((x, y, observed, luminance(observed)));
                    }

                    // Capa equivocada: si se muestreara la corteza, el color diferiría.
                    let layer_mutant = expected_layer_texel(&bark, ix, iy, shade);
                    if test_gpu::diff(expected, layer_mutant) > 20 {
                        assert!(
                            test_gpu::diff(observed, layer_mutant) > 8,
                            "testa {}: {observed:?} parece corteza en vez de anillos",
                            FACE_NAME[usize::from(normal)]
                        );
                    }
                }
            }
            assert_eq!(
                combo_samples,
                SAMPLES.len() * SAMPLES.len(),
                "testa {} origen {:?}: faltan muestras dentro de la cara",
                FACE_NAME[usize::from(normal)],
                key.0
            );
            let (_, _, _, core_lum) = core.expect("núcleo de la testa visible");
            let (_, _, _, ring_lum) = ring.expect("anillo de la testa visible");
            assert!(
                ring_lum > core_lum + 5.0,
                "la testa {} debe tener el núcleo más oscuro (anillo {ring_lum:.1} vs núcleo {core_lum:.1})",
                FACE_NAME[usize::from(normal)]
            );
            cap_count += 1;

            let suffix = if key.0[0] < 0 { "neg" } else { "pos" };
            save_artifact(
                artifacts.as_deref(),
                &format!("p6-testas-{}-{suffix}", FACE_KEY[usize::from(normal)]),
                &pixels,
            );
        }
    }

    println!(
        "[p6] tronco: {samples} muestras de corteza exactas ({axes_sensitive} detectan ejes cambiados); {cap_count} testas con anillos y núcleo oscuro; variación X/Y {var_x:.2}/{var_y:.2}"
    );
}

/// Diferencia media de luminancia entre vecinos horizontales y verticales de una capa.
/// Una capa de vetas verticales tiene mucha más variación en X que en Y.
fn bark_variation(level0: &[u8]) -> (f32, f32) {
    let tile = TILE as usize;
    let lum = |x: usize, y: usize| {
        let i = (y * tile + x) * 4;
        0.2126 * f32::from(level0[i])
            + 0.7152 * f32::from(level0[i + 1])
            + 0.0722 * f32::from(level0[i + 2])
    };
    let mut horizontal = 0.0f32;
    let mut vertical = 0.0f32;
    for y in 0..tile {
        for x in 0..(tile - 1) {
            horizontal += (lum(x + 1, y) - lum(x, y)).abs();
        }
    }
    for x in 0..tile {
        for y in 0..(tile - 1) {
            vertical += (lum(x, y + 1) - lum(x, y)).abs();
        }
    }
    let pairs = (tile * (tile - 1)) as f32;
    (horizontal / pairs, vertical / pairs)
}

// ---------------------------------------------------------------- sombreado §6.3

#[test]
#[ignore = "requiere GPU; ejecutar con --ignored --nocapture --test-threads=1"]
fn el_sombreado_por_normal_sigue_la_tabla_lineal_de_p6() {
    let mut scene = P6Scene::new();
    // Blanco puro: la textura sRGB se decodifica a 1.0 exacto y el resultado es
    // directamente la tabla lineal de §6.3 codificada por el target sRGB.
    scene.write_layer(ALTERNATE_LAYER, |_, _| [255, 255, 255, 255]);
    let artifacts = test_gpu::artifact_dir();

    for normal in 0..6u8 {
        let key = SectionKey([0, 0, 0]);
        let (camera, _, _, _) = camera_for_face(normal, [0.0; 3]);
        let pixels = scene.render_face(key, normal, ALTERNATE_LAYER, &camera);
        let observed = test_gpu::rgb(test_gpu::pixel(&pixels, test_gpu::SMALL, 32, 32));

        let shade = SPEC_SHADE[usize::from(normal)];
        let expected = [test_gpu::srgb_encode(shade); 3];
        assert!(
            test_gpu::diff(observed, expected) <= 2,
            "sombra {}: {observed:?} != {expected:?} para el multiplicador lineal {shade:.2}",
            FACE_NAME[usize::from(normal)]
        );

        // La tabla anterior de P5 no puede pasar esta comparación en las caras que cambian.
        let previous = [test_gpu::srgb_encode(P5_SHADE[usize::from(normal)]); 3];
        if test_gpu::diff(expected, previous) >= 2 {
            assert!(
                test_gpu::diff(observed, expected) < test_gpu::diff(observed, previous),
                "sombra {}: {observed:?} está más cerca de la tabla de P5 {previous:?} que de §6.3 {expected:?}",
                FACE_NAME[usize::from(normal)]
            );
        }

        save_artifact(
            artifacts.as_deref(),
            &format!("p6-sombreado-{}", FACE_KEY[usize::from(normal)]),
            &pixels,
        );
        println!(
            "[p6] sombra {}: RGB {:?} (spec §6.3 {:?}, P5 {:?})",
            FACE_NAME[usize::from(normal)],
            observed,
            expected,
            previous
        );
    }
}
