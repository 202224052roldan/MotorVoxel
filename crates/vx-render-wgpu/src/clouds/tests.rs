use super::{CloudsRuntime, SECTORS};
use crate::atmosphere::AtmosphereRuntime;
use crate::night_sky::StarClouds;
use crate::test_gpu::{self, look_at_rh, mul, SMALL, TARGET_FORMAT};
use crate::{texture, world_pipeline, DEPTH_FORMAT};
use std::time::Instant;
use vx_render::atmosphere::AtmosphereConfig;
use vx_render::clouds::{CloudConfig, CloudFrame, CLOUD_ALTITUDE};
use vx_render::horizon::Depth;
use vx_render::Camera;
use wgpu::*;

fn perspective(fov_y: f32, aspect: f32, near: f32, far: f32) -> [[f32; 4]; 4] {
    let f = 1.0 / (fov_y * 0.5).tan();
    [
        [f / aspect, 0.0, 0.0, 0.0],
        [0.0, f, 0.0, 0.0],
        [0.0, 0.0, far / (near - far), -1.0],
        [0.0, 0.0, near * far / (near - far), 0.0],
    ]
}

/// Desde el nivel del mar mirando hacia la capa, o desde encima mirando hacia abajo.
fn camera(aspect: f32, from_above: bool) -> Camera {
    let (eye, target) = if from_above {
        ([0.0, 1000.0, 0.0], [0.0, CLOUD_ALTITUDE, -200.0])
    } else {
        ([0.0, 384.0, 0.0], [0.0, CLOUD_ALTITUDE, -200.0])
    };
    let view = look_at_rh(eye, target, [0.0, 1.0, 0.0]);
    Camera {
        view_proj: mul(perspective(1.2, aspect, 0.3, 3000.0), view),
        eye,
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Draw {
    /// Solo el clear.
    Empty,
    /// Triángulo de cielo de siempre.
    Sky,
    /// Cielo con nubes (cámara por debajo de la capa).
    CloudySky,
    /// Disco (cámara por encima).
    Disc,
    /// Fase C (C5): cielo de siempre y estrellas.
    Stars,
    /// Fase C (C5): cielo con nubes 2D y estrellas que las nubes tapan.
    CloudyStars,
    /// Fase C (C6): cielo de siempre y estrellas con la variante de las volumétricas (el mapa
    /// de clima leído en el centro de la banda). Sin la composición de las nubes, solo mide
    /// lo que tapa el mapa de clima.
    VolumetricStars,
}

/// Dispositivo, cámara, cielo y capa listos para dibujar en un target de `size`.
struct Rig {
    device: Device,
    queue: Queue,
    camera_bg: BindGroup,
    sky: RenderPipeline,
    clouds: CloudsRuntime,
    night: crate::night_sky::NightSky,
    color: TextureView,
    depth: TextureView,
    target: Texture,
}

impl Rig {
    fn new(quality: bool, coverage: f32, size: [u32; 2], from_above: bool) -> Self {
        Self::with_sky(quality, coverage, size, from_above, None)
    }

    /// Como [`Rig::new`], con el cielo de una hora (fase C) aplicado a la atmósfera.
    fn with_sky(
        quality: bool,
        coverage: f32,
        size: [u32; 2],
        from_above: bool,
        sky: Option<vx_render::atmosphere::daylight::SkyState>,
    ) -> Self {
        let (device, queue) = test_gpu::device();
        let blocks = texture::bind_group_layout(&device);
        let world = if quality {
            world_pipeline::create_lit_atmosphere_quality(&device, TARGET_FORMAT, &blocks)
        } else {
            world_pipeline::create_lit_atmosphere(&device, TARGET_FORMAT, &blocks)
        };
        let mut config = AtmosphereConfig::default();
        if quality {
            config.quality_flags = vx_render::atmosphere::QUALITY_ALL;
        }
        if let Some(sky) = sky {
            config = sky.apply(config);
        }
        let atmosphere = AtmosphereRuntime::new(&device, config).expect("atmósfera");
        let camera = camera(size[0] as f32 / size[1] as f32, from_above);
        atmosphere.write_frame(&queue, camera, (size[0], size[1]), 0.0);
        let (camera_buf, camera_bg) = if quality {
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
        queue.write_buffer(&camera_buf, 0, bytemuck::cast_slice(&camera.view_proj));
        let (mut clouds, info) = test_gpu::sin_errores_de_validacion(&device, || {
            CloudsRuntime::new(
                &device,
                &queue,
                TARGET_FORMAT,
                &world.camera_layout,
                Depth::Standard,
                quality,
                CloudConfig::new(20_261_027, quality),
            )
            .expect("nubes")
        });
        assert!(info.texture_bytes > 1_398_000, "{}", info.texture_bytes);
        clouds
            .set_frame(CloudFrame {
                light_direction: sky.map_or(vx_render::atmosphere::SUN_DIRECTION, |sky| {
                    sky.light_direction
                }),
                offsets: [0.25, 0.5, 0.75, 0.125],
                coverage,
                radius: CloudFrame::radius_for(3000.0, camera.eye[1], CLOUD_ALTITUDE),
            })
            .expect("frame");
        clouds.write(&queue, camera.eye);
        let mut night = crate::night_sky::NightSky::new(
            &device,
            TARGET_FORMAT,
            &world.camera_layout,
            Depth::Standard,
            quality,
        );
        night.enable_clouds(&device, clouds.bind_group_layout());
        night.write(&queue, (size[0], size[1]), 0.0);
        let extent = Extent3d {
            width: size[0],
            height: size[1],
            depth_or_array_layers: 1,
        };
        let target = device.create_texture(&TextureDescriptor {
            label: Some("clouds target"),
            size: extent,
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TARGET_FORMAT,
            usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let depth = device.create_texture(&TextureDescriptor {
            label: Some("clouds depth"),
            size: extent,
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: DEPTH_FORMAT,
            usage: TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        Self {
            color: target.create_view(&TextureViewDescriptor::default()),
            depth: depth.create_view(&TextureViewDescriptor::default()),
            target,
            device,
            queue,
            camera_bg,
            sky: world.sky_pipeline.expect("ruta con atmósfera"),
            night,
            clouds,
        }
    }

    /// Graba un pase con lo pedido y devuelve el encoder y si se dibujó.
    fn pass(&self, draw: Draw) -> (CommandEncoder, bool) {
        let mut encoder = self
            .device
            .create_command_encoder(&CommandEncoderDescriptor::default());
        let drawn = {
            let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
                label: Some("clouds test"),
                color_attachments: &[Some(RenderPassColorAttachment {
                    view: &self.color,
                    depth_slice: None,
                    resolve_target: None,
                    ops: Operations {
                        load: LoadOp::Clear(Color::BLACK),
                        store: StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(RenderPassDepthStencilAttachment {
                    view: &self.depth,
                    depth_ops: Some(Operations {
                        load: LoadOp::Clear(1.0),
                        store: StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            match draw {
                Draw::Empty => true,
                Draw::Sky => {
                    pass.set_pipeline(&self.sky);
                    pass.set_bind_group(0, &self.camera_bg, &[]);
                    pass.draw(0..3, 0..1);
                    true
                }
                Draw::CloudySky => self.clouds.draw_sky(&mut pass, &self.camera_bg),
                Draw::Disc => self.clouds.draw(&mut pass, &self.camera_bg) == 1,
                Draw::Stars => {
                    pass.set_pipeline(&self.sky);
                    pass.set_bind_group(0, &self.camera_bg, &[]);
                    pass.draw(0..3, 0..1);
                    self.night
                        .draw(&mut pass, &self.camera_bg, StarClouds::Open);
                    true
                }
                Draw::CloudyStars => {
                    let drawn = self.clouds.draw_sky(&mut pass, &self.camera_bg);
                    self.night.draw(
                        &mut pass,
                        &self.camera_bg,
                        StarClouds::Layer(self.clouds.bind_group()),
                    );
                    drawn
                }
                Draw::VolumetricStars => {
                    pass.set_pipeline(&self.sky);
                    pass.set_bind_group(0, &self.camera_bg, &[]);
                    pass.draw(0..3, 0..1);
                    self.night.draw(
                        &mut pass,
                        &self.camera_bg,
                        StarClouds::Volumetric(self.clouds.bind_group()),
                    );
                    true
                }
            }
        };
        (encoder, drawn)
    }

    /// Dibuja y lee los píxeles.
    fn pixels(&self, draw: Draw) -> Vec<u8> {
        let (mut encoder, drawn) =
            test_gpu::sin_errores_de_validacion(&self.device, || self.pass(draw));
        assert!(drawn, "no se dibujó");
        let size = self.target.size();
        let readback = self.device.create_buffer(&BufferDescriptor {
            label: Some("clouds readback"),
            size: u64::from(size.width * size.height * 4),
            usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        encoder.copy_texture_to_buffer(
            self.target.as_image_copy(),
            TexelCopyBufferInfo {
                buffer: &readback,
                layout: TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(size.width * 4),
                    rows_per_image: None,
                },
            },
            size,
        );
        self.queue.submit([encoder.finish()]);
        test_gpu::map_read(&self.device, &readback)
    }

    /// Mediana de milisegundos por frame esperando a la GPU en cada uno (sirve en GL, que
    /// no tiene timestamps en la HD 4600).
    fn frame_ms(&self, draw: Draw, frames: u32) -> f64 {
        let mut samples: Vec<f64> = (0..frames)
            .map(|_| {
                let start = Instant::now();
                let (encoder, _) = self.pass(draw);
                self.queue.submit([encoder.finish()]);
                self.device
                    .poll(PollType::wait_indefinitely())
                    .expect("esperar a la GPU");
                start.elapsed().as_secs_f64() * 1000.0
            })
            .collect();
        samples.sort_by(f64::total_cmp);
        samples[samples.len() / 2]
    }
}

/// Píxeles que se distinguen del cielo sin nubes.
fn cloudy_pixels(quality: bool, coverage: f32) -> usize {
    let rig = Rig::new(quality, coverage, [SMALL, SMALL], false);
    let plain = rig.pixels(Draw::Sky);
    let cloudy = rig.pixels(Draw::CloudySky);
    plain
        .chunks_exact(4)
        .zip(cloudy.chunks_exact(4))
        .filter(|(a, b)| (0..3).any(|c| a[c].abs_diff(b[c]) > 8))
        .count()
}

#[test]
fn el_disco_tiene_un_triangulo_por_sector() {
    assert_eq!(SECTORS, 32);
}

#[test]
#[ignore = "requiere GPU: cargo test -p vx-render-wgpu -- --ignored clouds"]
fn desde_abajo_el_cielo_lleva_las_nubes_y_la_cobertura_las_controla() {
    for quality in [false, true] {
        let (clear, half, overcast) = (
            cloudy_pixels(quality, 0.0),
            cloudy_pixels(quality, 0.5),
            cloudy_pixels(quality, 1.0),
        );
        println!("[clouds] cielo, calidad {quality}: despejado {clear}, medio {half}, cubierto {overcast}");
        assert_eq!(clear, 0, "cobertura 0 debe dar el cielo de siempre");
        assert!(half > 0, "cobertura 0,5 debe dibujar algo");
        assert!(overcast > half, "más cobertura, más nubes");
    }
}

#[test]
#[ignore = "requiere GPU: cargo test -p vx-render-wgpu -- --ignored clouds"]
fn desde_encima_se_dibuja_el_disco() {
    for quality in [false, true] {
        let below = Rig::new(quality, 0.6, [SMALL, SMALL], false);
        assert!(!below.pass(Draw::Disc).1, "desde abajo no hay disco");
        let above = Rig::new(quality, 0.6, [SMALL, SMALL], true);
        assert!(
            !above.pass(Draw::CloudySky).1,
            "desde arriba el cielo es el normal"
        );
        let lit = above
            .pixels(Draw::Disc)
            .chunks_exact(4)
            .filter(|p| p[0].max(p[1]).max(p[2]) > 8)
            .count();
        println!("[clouds] disco, calidad {quality}: {lit} píxeles");
        assert!(lit > 0);
    }
}

/// Coste a 1280×720 mirando al cielo: el cielo con nubes frente al cielo de siempre, y el
/// disco desde arriba frente a un pase vacío.
#[test]
#[ignore = "banco manual con GPU: cargo test --release -p vx-render-wgpu -- --ignored coste_de_la_capa --nocapture"]
fn coste_de_la_capa_a_720p() {
    let median = |rig: &Rig, base: Draw, with: Draw| {
        rig.frame_ms(with, 30); // calentamiento: compila en el driver y llena cachés
        let mut deltas: Vec<f64> = (0..5)
            .map(|_| rig.frame_ms(with, 120) - rig.frame_ms(base, 120))
            .collect();
        deltas.sort_by(f64::total_cmp);
        (deltas[2], deltas[0], deltas[4])
    };
    for (quality, name) in [(false, "bajo"), (true, "medio")] {
        let below = Rig::new(quality, 0.6, [1280, 720], false);
        let (mid, lo, hi) = median(&below, Draw::Sky, Draw::CloudySky);
        println!("[clouds] {name}: cielo con nubes − cielo, 720p a pantalla completa: {mid:.3} ms ({lo:.3}–{hi:.3})");
        let above = Rig::new(quality, 0.6, [1280, 720], true);
        let (mid, lo, hi) = median(&above, Draw::Empty, Draw::Disc);
        println!("[clouds] {name}: disco desde arriba − pase vacío: {mid:.3} ms ({lo:.3}–{hi:.3})");
    }
}

/// Fase C, paso C4: a mediodía el cielo con nubes es el de siempre; a medianoche las nubes
/// se oscurecen (ya no salen blancas), y sin luna todavía más.
#[test]
#[ignore = "requiere GPU: cargo test -p vx-render-wgpu -- --ignored clouds"]
fn las_nubes_siguen_la_hora_y_a_mediodia_no_cambian() {
    use vx_render::atmosphere::daylight::sky_state;
    // Luz lineal del píxel más claro (el target es sRGB).
    let brightest = |pixels: &[u8]| {
        let linear = |c: u8| {
            let c = f32::from(c) / 255.0;
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        pixels
            .chunks_exact(4)
            .map(|p| 0.2126 * linear(p[0]) + 0.7152 * linear(p[1]) + 0.0722 * linear(p[2]))
            .fold(0.0f32, f32::max)
    };
    for quality in [false, true] {
        let sky_at = |fraction: f64, moon: u8| {
            Rig::with_sky(
                quality,
                0.8,
                [SMALL, SMALL],
                false,
                Some(sky_state(fraction, moon)),
            )
            .pixels(Draw::CloudySky)
        };
        let reference = Rig::new(quality, 0.8, [SMALL, SMALL], false).pixels(Draw::CloudySky);
        assert_eq!(
            reference,
            sky_at(0.25, 0),
            "calidad {quality}: el mediodía no debe cambiar"
        );
        let day = brightest(&reference);
        let full_moon = brightest(&sky_at(0.75, 0));
        let new_moon = brightest(&sky_at(0.75, 4));
        println!(
            "[clouds] calidad {quality}: luz lineal del píxel más claro · mediodía {day:.3} · luna llena {full_moon:.3} · luna nueva {new_moon:.3}"
        );
        assert!(
            full_moon * 3.0 < day,
            "calidad {quality}: de noche las nubes deben oscurecerse"
        );
        assert!(
            new_moon < full_moon,
            "calidad {quality}: sin luna, más oscuras"
        );
    }
}

/// Píxeles de estrella: mucho más claros que el cielo nocturno que los rodea.
fn star_pixels(pixels: &[u8]) -> usize {
    pixels
        .chunks_exact(4)
        .filter(|p| p[0].max(p[1]).max(p[2]) > 70)
        .count()
}

/// Fase C, paso C5: de día no hay estrellas (el cielo es el de siempre); de noche sí, y las
/// nubes las tapan.
#[test]
#[ignore = "requiere GPU: cargo test -p vx-render-wgpu -- --ignored clouds"]
fn las_estrellas_salen_de_noche_y_las_tapan_las_nubes() {
    use vx_render::atmosphere::daylight::sky_state;
    for quality in [false, true] {
        let size = [128, 128];
        // Mediodía: el pase de estrellas no cambia el cielo de siempre.
        let reference = Rig::new(quality, 0.0, size, false).pixels(Draw::Sky);
        let noon =
            Rig::with_sky(quality, 0.0, size, false, Some(sky_state(0.25, 0))).pixels(Draw::Stars);
        assert_eq!(
            reference, noon,
            "calidad {quality}: de día no hay estrellas"
        );
        // Medianoche con luna nueva.
        let night = |coverage: f32| {
            Rig::with_sky(quality, coverage, size, false, Some(sky_state(0.75, 4)))
                .pixels(Draw::CloudyStars)
        };
        let clear = star_pixels(&night(0.0));
        let overcast = star_pixels(&night(1.0));
        println!("[stars] calidad {quality}: estrellas despejado {clear} · cubierto {overcast}");
        assert!(
            clear >= 3,
            "calidad {quality}: de noche debe haber estrellas"
        );
        assert!(
            overcast * 4 <= clear,
            "calidad {quality}: las nubes deben taparlas"
        );
        // C6: con las volumétricas, el mismo mapa de clima las tapa.
        let volumetric = |coverage: f32| {
            star_pixels(
                &Rig::with_sky(quality, coverage, size, false, Some(sky_state(0.75, 4)))
                    .pixels(Draw::VolumetricStars),
            )
        };
        let (clear, overcast) = (volumetric(0.0), volumetric(1.0));
        println!("[stars] calidad {quality}: volumétricas despejado {clear} · cubierto {overcast}");
        assert!(
            clear >= 3,
            "calidad {quality}: sin nubes, las estrellas se ven"
        );
        assert!(
            overcast * 4 <= clear,
            "calidad {quality}: las volumétricas deben taparlas"
        );
    }
}

/// Coste del pase de estrellas y luna a 1280×720 con el cielo a pantalla completa:
/// medianoche despejada con estrellas frente a la misma medianoche sin ellas.
#[test]
#[ignore = "banco manual con GPU: cargo test --release -p vx-render-wgpu -- --ignored coste_de_las_estrellas --nocapture"]
fn coste_de_las_estrellas_a_720p() {
    use vx_render::atmosphere::daylight::sky_state;
    for (quality, name) in [(false, "bajo"), (true, "medio")] {
        let night = Rig::with_sky(quality, 0.0, [1280, 720], false, Some(sky_state(0.75, 0)));
        night.frame_ms(Draw::Stars, 30);
        let mut deltas: Vec<f64> = (0..5)
            .map(|_| night.frame_ms(Draw::Stars, 120) - night.frame_ms(Draw::Sky, 120))
            .collect();
        deltas.sort_by(f64::total_cmp);
        println!(
            "[stars] {name}: pase de estrellas y luna, cielo a pantalla completa 720p: {:.3} ms ({:.3}–{:.3})",
            deltas[2], deltas[0], deltas[4]
        );
    }
}
