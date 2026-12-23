use super::strata::{self, GpuStrata};
use super::{Coverage, Depth, Horizon, Vertex, COVER_SIZE, MIN_SECTION_Y};
use crate::atmosphere::AtmosphereRuntime;
use crate::test_gpu::{self, look_at_rh, mul, ortho_rh, pixel, SMALL, TARGET_FORMAT};
use crate::{draw_world_impl, texture, world_pipeline, DrawScene, DrawSections};
use std::collections::HashMap;
use vx_core::gen::strata::StrataTable;
use vx_core::gen::WorldKind;
use vx_core::tex::TileMap;
use vx_core::BlockIdExt;
use vx_render::{atmosphere::AtmosphereConfig, Camera};
use wgpu::*;

/// Semilla y mundo de las pruebas con estratos: el mundo vertical de referencia.
const STRATA_SEED: u32 = 20261027;

fn has(coverage: &Coverage, position: [i32; 3]) -> bool {
    let x = position[0] - coverage.origin[0];
    let z = position[2] - coverage.origin[1];
    let idx = z * COVER_SIZE as i32 + x;
    coverage.masks[idx as usize] & (1 << (position[1] - MIN_SECTION_Y)) != 0
}

#[test]
fn horizon_coverage_tracks_real_extents_at_every_scale() {
    let mut coverage = Coverage::new();
    for [x, z] in [[0, 0], [-41, 37], [34, -22]] {
        coverage.reset([x, z]);
        coverage.include([x, 1, z], 1);
        coverage.include([x + 1, 6, z], 2);
        coverage.include([x - 4, -8, z], 4);
        coverage.include([x, 24, z], 1);
        assert!(has(&coverage, [x, 1, z]));
        assert!(has(&coverage, [x, 24, z]));
        assert!(!has(&coverage, [x, 12, z]), "hueco vertical real");
        assert!(!has(&coverage, [x, 2, z]));
        assert!(has(&coverage, [x + 2, 7, z + 1]));
        assert!(!has(&coverage, [x + 3, 7, z + 1]));
        assert!(has(&coverage, [x - 1, -5, z + 3]));
        assert!(!has(&coverage, [x - 1, -4, z + 3]));
    }
}

fn top_camera(height: f32, depth: Depth) -> Camera {
    let eye = [32.0, height, 16.0];
    let view = look_at_rh(eye, [32.0, 0.0, 16.0], [0.0, 0.0, -1.0]);
    let half = 48.0;
    let near = 0.3;
    let far = 16384.0;
    if depth == Depth::Standard {
        return Camera {
            eye,
            view_proj: mul(ortho_rh(half, near, far), view),
        };
    }
    let coeff = height / half;
    let p = [
        [coeff, 0.0, 0.0, 0.0],
        [0.0, coeff, 0.0, 0.0],
        [0.0, 0.0, far / (near - far), -1.0],
        [0.0, 0.0, near * far / (near - far), 0.0],
    ];
    depth.perspective(
        Camera {
            eye,
            view_proj: mul(p, view),
        },
        near,
        far,
    )
}

fn tile(y: i16, biome: u8) -> Vec<Vertex> {
    (0..17)
        .flat_map(|z| {
            (0..17).map(move |x| Vertex {
                xz: [x * 2, z * 2],
                height_twice: y * 2,
                normal: [0, 127, 0],
                biome,
                tile: 0,
            })
        })
        .collect()
}

/// Acantilado: meseta alta en la mitad -X y baja en la +X, con la pared entre las dos.
///
/// La pared cae de `high` a `low` en una celda (2 bloques de ancho), así que su normal es
/// casi horizontal: es el caso que antes salía con vetas verticales de color.
fn cliff_tile(high: i16, low: i16, biome: u8) -> Vec<Vertex> {
    (0..17)
        .flat_map(|z| {
            (0..17).map(move |x| Vertex {
                xz: [x * 2, z * 2],
                height_twice: if x < 8 { high * 2 } else { low * 2 },
                normal: [0, 127, 0],
                biome,
                tile: 0,
            })
        })
        .collect()
}

/// Tabla de estratos y colores del atlas para el horizonte de las pruebas.
fn far_strata() -> (StrataTable, GpuStrata) {
    let map = TileMap::new();
    let images = crate::texture_source::TextureSource::Classic
        .catalog(&map)
        .expect("el catálogo se genera en CPU");
    let tints = strata::atlas_tints(&images, &map).expect("tintes del atlas");
    let table = vx_core::gen::strata::strata_for(WorldKind::Vertical, STRATA_SEED)
        .expect("el mundo vertical tiene estratos");
    let far = GpuStrata::new(&table, &tints).expect("tabla para la GPU");
    (table, far)
}

/// Cámara nivelada que mira la pared de frente: el eje X de pantalla es Z de mundo y el
/// eje Y de pantalla es la altura de mundo, así que una fila es una cota exacta.
fn wall_camera(center_y: f32) -> Camera {
    let eye = [200.0, center_y, 16.0];
    let view = look_at_rh(eye, [0.0, center_y, 16.0], [0.0, 1.0, 0.0]);
    Camera {
        eye,
        view_proj: mul(ortho_rh(48.0, 0.3, 16384.0), view),
    }
}

/// Altura de mundo del centro de una fila de píxeles con [wall_camera] y [SMALL].
///
/// La vista ortográfica cubre 96 bloques (2 × 48) en 64 filas, así que una fila son 1,5
/// bloques y el centro de la fila `row` está a `48 · (1 − (2·row + 1) / 64)` del centro.
fn world_y_of_row(row: u32, center_y: f32) -> f32 {
    center_y + 48.0 - 0.75 * (2.0 * row as f32 + 1.0)
}

struct Fixture {
    device: Device,
    queue: Queue,
    world: world_pipeline::WorldPipeline,
    camera_buffer: Buffer,
    camera_group: BindGroup,
    unused_group: BindGroup,
    atmosphere: AtmosphereRuntime,
    horizon: Horizon,
    depth: Depth,
}

impl Fixture {
    fn new(depth: Depth, quality: bool) -> Self {
        Self::with_strata(depth, quality, &far_strata().1)
    }

    fn with_strata(depth: Depth, quality: bool, far: &GpuStrata) -> Self {
        let (device, queue) = test_gpu::device();
        let (world, camera_buffer, camera_group, unused_group, atmosphere, horizon) =
            test_gpu::sin_errores_de_validacion(&device, || {
                let world = world_pipeline::create_for_horizon(
                    &device,
                    TARGET_FORMAT,
                    &texture::bind_group_layout(&device),
                    false,
                    quality,
                    false,
                    depth,
                );
                let cfg = AtmosphereConfig {
                    fog_density: 0.0,
                    fog_margin: 0.0,
                    ..AtmosphereConfig::default()
                };
                let atmosphere = AtmosphereRuntime::new(&device, cfg).expect("atmósfera");
                let (camera_buffer, camera_group) = if quality {
                    world_pipeline::camera_bind_group_atmosphere_quality(
                        &device,
                        &world.camera_layout,
                        atmosphere.params(),
                        atmosphere.frame(),
                        atmosphere.quality(),
                        atmosphere.emissive(),
                    )
                } else {
                    world_pipeline::camera_bind_group_atmosphere(
                        &device,
                        &world.camera_layout,
                        atmosphere.params(),
                        atmosphere.frame(),
                        atmosphere.emissive(),
                    )
                };
                let unused_layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
                    label: None,
                    entries: &[],
                });
                let unused_group = device.create_bind_group(&BindGroupDescriptor {
                    label: None,
                    layout: &unused_layout,
                    entries: &[],
                });
                let horizon = Horizon::new(
                    &device,
                    &queue,
                    TARGET_FORMAT,
                    &world.camera_layout,
                    depth,
                    quality,
                    16,
                    far,
                )
                .expect("búferes del horizonte");
                (
                    world,
                    camera_buffer,
                    camera_group,
                    unused_group,
                    atmosphere,
                    horizon,
                )
            });
        Self {
            device,
            queue,
            world,
            camera_buffer,
            camera_group,
            unused_group,
            atmosphere,
            horizon,
            depth,
        }
    }

    fn publish(&mut self, tiles: &[([i32; 2], i16, u8)]) {
        let meshes: Vec<([i32; 2], Vec<Vertex>)> = tiles
            .iter()
            .map(|&(origin, y, biome)| (origin, tile(y, biome)))
            .collect();
        self.publish_mesh(&meshes);
    }

    fn publish_mesh(&mut self, tiles: &[([i32; 2], Vec<Vertex>)]) {
        self.horizon.begin(tiles.len() as u32, 16).expect("reserva");
        for (origin, vertices) in tiles {
            self.horizon
                .upload(&self.queue, *origin, &mut vertices.clone())
                .expect("subida");
        }
        self.horizon.finish().expect("snapshot completo");
        self.horizon.write_coverage(&self.queue);
    }

    fn pixels(&self, camera: Camera, enabled: bool) -> Vec<u8> {
        test_gpu::sin_errores_de_validacion(&self.device, || {
            let extent = Extent3d {
                width: SMALL,
                height: SMALL,
                depth_or_array_layers: 1,
            };
            let color = self.device.create_texture(&TextureDescriptor {
                label: None,
                size: extent,
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: TARGET_FORMAT,
                usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            let readback = self.device.create_buffer(&BufferDescriptor {
                label: None,
                size: u64::from(SMALL * SMALL * 4),
                usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            self.queue.write_buffer(
                &self.camera_buffer,
                0,
                bytemuck::bytes_of(&camera.view_proj),
            );
            self.atmosphere.write_frame_with_depth(
                &self.queue,
                camera,
                (SMALL, SMALL),
                0.0,
                self.depth,
            );
            let mut encoder = self
                .device
                .create_command_encoder(&CommandEncoderDescriptor::default());
            let sections = HashMap::new();
            let scene = DrawScene {
                pipeline: &self.world.pipeline,
                camera_bg: &self.camera_group,
                blocks_bg: &self.unused_group,
                origins_bg: &self.unused_group,
                sections: DrawSections::Flat(&sections),
            };
            draw_world_impl(
                &mut encoder,
                &color.create_view(&TextureViewDescriptor::default()),
                &crate::create_depth_view(&self.device, SMALL, SMALL),
                &scene,
                &camera,
                None,
                self.world.sky_pipeline.as_ref(),
                None,
                None,
                None,
                enabled.then_some(&self.horizon),
                None,
            );
            encoder.copy_texture_to_buffer(
                color.as_image_copy(),
                TexelCopyBufferInfo {
                    buffer: &readback,
                    layout: TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(SMALL * 4),
                        rows_per_image: Some(SMALL),
                    },
                },
                extent,
            );
            self.queue.submit([encoder.finish()]);
            test_gpu::map_read(&self.device, &readback)
        })
    }
}

#[test]
#[ignore = "requiere GPU, ejecutar con WGPU_BACKEND=vulkan"]
fn horizon_reverse_z_distinguishes_planes_one_block_apart_at_4096_and_8192() {
    let mut fixture = Fixture::new(Depth::Reverse, false);
    for distance in [4096.0, 8192.0] {
        let camera = top_camera(distance, Depth::Reverse);
        let near = ([0, 0], 1, 5);
        let far = ([0, 0], 0, 16);
        fixture.publish(&[far]);
        let far_pixels = fixture.pixels(camera, true);
        fixture.publish(&[near, far]);
        let near_pixels = fixture.pixels(camera, true);
        fixture.publish(&[far, near]);
        assert_eq!(
            fixture.pixels(camera, true),
            near_pixels,
            "orden a {distance} bloques"
        );
        assert_ne!(
            pixel(&far_pixels, SMALL, 21, 32),
            pixel(&near_pixels, SMALL, 21, 32),
            "la altura más cercana debe ganar a {distance} bloques"
        );
    }
}

#[test]
#[ignore = "requiere GPU, compatible con Vulkan y GL"]
fn horizon_gpu_coverage_and_complete_publication() {
    let mut fixture = Fixture::new(Depth::Standard, true);
    let camera = top_camera(1000.0, Depth::Standard);
    let standard_pixels = fixture.pixels(camera, false);
    assert_eq!(fixture.pixels(camera, true), standard_pixels);
    fixture.publish(&[([0, 0], 360, 5), ([32, 0], 720, 16)]);
    // La cima queda más de 224 bloques por encima del centro de la ventana cubierta.
    fixture.horizon.coverage.reset([0, 0]);
    fixture.horizon.coverage.include([0, 11, 0], 1);
    fixture.horizon.coverage.include([1, 11, 0], 1);
    fixture.horizon.write_coverage(&fixture.queue);
    let visible = fixture.pixels(camera, true);
    assert_eq!(
        pixel(&visible, SMALL, 21, 32),
        pixel(&standard_pixels, SMALL, 21, 32)
    );
    assert_ne!(
        pixel(&visible, SMALL, 43, 32),
        pixel(&standard_pixels, SMALL, 43, 32)
    );
    fixture.horizon.begin(2, 16).expect("reserva");
    fixture
        .horizon
        .upload(&fixture.queue, [0, 0], &mut tile(20, 2))
        .expect("hoja");
    assert!(
        fixture.horizon.finish().is_err(),
        "el backend no debe publicar una hoja de dos"
    );
    assert_eq!(fixture.pixels(camera, true), visible);
}

/// Un acantilado vertical se pinta con **bandas horizontales**: dos píxeles a la misma
/// altura y distinta columna dan el mismo color, y dos alturas de bandas distintas dan
/// colores distintos. Es la prueba de que el material se decide por la altura de mundo y
/// de que desaparecieron las vetas verticales de la versión con color por vértice.
#[test]
#[ignore = "requiere GPU, compatible con Vulkan y GL"]
fn horizon_cliff_paints_horizontal_strata_bands() {
    let (table, far) = far_strata();
    let mut fixture = Fixture::with_strata(Depth::Standard, false, &far);
    // Dos cotas separadas con materiales distintos: la pared las cruza. La ventana de la
    // cámara mide 96 bloques, así que la pared cabe entera y sobran filas en las dos bandas.
    let mut pair = None;
    'search: for low in 120..480i32 {
        for high in (low + 45)..(low + 75) {
            if !table.at(low).same_material(table.at(high)) {
                pair = Some((low, high));
                break 'search;
            }
        }
    }
    let (low, high) = pair.expect("la tabla de estratos alterna materiales");
    let center = (low + high) as f32 / 2.0;
    let camera = wall_camera(center);
    fixture.publish_mesh(&[([0, 0], cliff_tile(high as i16, low as i16, 4))]);
    let pixels = fixture.pixels(camera, true);
    let sky = fixture.pixels(camera, false);

    // Filas de la pared (centro de la celda) con el material que les toca por altura.
    let rows: Vec<(u32, vx_core::BlockId)> = (4..60u32)
        .filter_map(|row| {
            let y = world_y_of_row(row, center);
            (y > low as f32 + 2.0 && y < high as f32 - 2.0)
                .then(|| (row, table.at(y.floor() as i32)))
        })
        .collect();
    let mut chosen = None;
    for (index, &(top_row, top_material)) in rows.iter().enumerate() {
        for &(bottom_row, bottom_material) in &rows[index + 1..] {
            if bottom_row >= top_row + 8 && !top_material.same_material(bottom_material) {
                chosen = Some((top_row, bottom_row));
                break;
            }
        }
        if chosen.is_some() {
            break;
        }
    }
    let (top_row, bottom_row) = chosen.expect("dos filas de bandas distintas en la pared");

    // La pared se ve (no es cielo) y su color no depende de la columna a la misma altura.
    for row in [top_row, bottom_row] {
        for column in [28, 38] {
            let wall = test_gpu::rgb(pixel(&pixels, SMALL, column, row));
            let background = test_gpu::rgb(pixel(&sky, SMALL, column, row));
            assert!(
                test_gpu::diff(wall, background) > 4,
                "la fila {row} columna {column} tiene que ser pared: {wall:?} contra {background:?}"
            );
        }
        assert_eq!(
            pixel(&pixels, SMALL, 28, row),
            pixel(&pixels, SMALL, 38, row),
            "la banda es horizontal: misma altura, mismo color (fila {row})"
        );
    }
    // Dos bandas distintas, colores distintos.
    let top = test_gpu::rgb(pixel(&pixels, SMALL, 28, top_row));
    let bottom = test_gpu::rgb(pixel(&pixels, SMALL, 28, bottom_row));
    assert!(
        test_gpu::diff(top, bottom) > 3,
        "las bandas {top_row} y {bottom_row} deben pintarse distinto: {top:?} / {bottom:?}"
    );
}
