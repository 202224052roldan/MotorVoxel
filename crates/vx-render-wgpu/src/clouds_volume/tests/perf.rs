//! Banco de nubes aislado con los timestamps del renderizador. La espera, el
//! borrado inicial y la lectura de color quedan fuera de los tiempos de GPU.
use super::read_rgba8;
use crate::atmosphere::AtmosphereRuntime;
use crate::clouds::CloudsRuntime;
use crate::clouds_volume::VolumetricClouds;
use crate::gpu_timing::GpuTimer;
use crate::test_gpu::{look_at_rh, mul, TARGET_FORMAT};
use crate::{texture, world_pipeline, DEPTH_FORMAT};
use vx_render::atmosphere::{AtmosphereConfig, QUALITY_ALL, SUN_DIRECTION};
use vx_render::clouds::{volumetric::CLOUD_D_MAX, CloudConfig, CloudFrame, CLOUD_ALTITUDE};
use vx_render::horizon::Depth;
use vx_render::Camera;
use wgpu::*;

#[test]
#[ignore = "banco manual a 1080p con compute y TIMESTAMP_QUERY"]
fn coste_clima_gpu() {
    let instance = Instance::new(InstanceDescriptor::new_without_display_handle_from_env());
    let adapter = pollster::block_on(instance.request_adapter(&RequestAdapterOptions {
        power_preference: PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .unwrap();
    let info = adapter.get_info();
    println!("{} ({:?})", info.name, info.backend);
    let (device, queue) = pollster::block_on(adapter.request_device(&DeviceDescriptor {
        required_features: Features::TIMESTAMP_QUERY
            | (adapter.features() & Features::TIMESTAMP_QUERY_INSIDE_ENCODERS),
        required_limits: adapter.limits(),
        ..Default::default()
    }))
    .unwrap();
    let mut timer = GpuTimer::new(&device, &queue);
    let full = (1920, 1080);
    let blocks = texture::bind_group_layout(&device);
    let world = world_pipeline::create_lit_atmosphere_quality(&device, TARGET_FORMAT, &blocks);
    let atmosphere = AtmosphereRuntime::new(
        &device,
        AtmosphereConfig {
            quality_flags: QUALITY_ALL,
            ..Default::default()
        },
    )
    .unwrap();
    let (camera_buf, camera_bg) = world_pipeline::camera_bind_group_atmosphere_quality(
        &device,
        &world.camera_layout,
        atmosphere.params(),
        atmosphere.frame(),
        atmosphere.quality(),
        atmosphere.emissive(),
    );
    let eye = [0., 384., 0.];
    let near = 0.3;
    let far = 10000.;
    let f = 1. / 0.6f32.tan();
    let proj = [
        [f * 9. / 16., 0., 0., 0.],
        [0., f, 0., 0.],
        [0., 0., far / (near - far), -1.],
        [0., 0., near * far / (near - far), 0.],
    ];
    let cam = Camera {
        eye,
        view_proj: mul(proj, look_at_rh(eye, [0., 720., -200.], [0., 1., 0.])),
    };
    queue.write_buffer(&camera_buf, 0, bytemuck::cast_slice(&cam.view_proj));
    atmosphere.write_frame_with_depth(&queue, cam, full, 0., Depth::Standard);
    let target = |format, extra| {
        device.create_texture(&TextureDescriptor {
            label: Some("banco de clima"),
            size: Extent3d {
                width: full.0,
                height: full.1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format,
            usage: TextureUsages::RENDER_ATTACHMENT | extra,
            view_formats: &[],
        })
    };
    let color = target(TARGET_FORMAT, TextureUsages::COPY_SRC);
    let color_view = color.create_view(&Default::default());
    let depth =
        target(DEPTH_FORMAT, TextureUsages::TEXTURE_BINDING).create_view(&Default::default());
    for size in [64, 128] {
        let seed = 20_261_027;
        let (mut clouds, _) = CloudsRuntime::new(
            &device,
            &queue,
            TARGET_FORMAT,
            &world.camera_layout,
            Depth::Standard,
            true,
            CloudConfig::volumetric(seed, size),
        )
        .unwrap();
        let start = std::time::Instant::now();
        let mut volume = VolumetricClouds::new(
            &device,
            &queue,
            TARGET_FORMAT,
            &world.camera_layout,
            clouds.bind_group_layout(),
            &depth,
            full,
            seed,
            size,
            true,
            CLOUD_D_MAX,
        )
        .unwrap();
        device.poll(PollType::wait_indefinitely()).unwrap();
        println!(
            "inicio {size} texturas {} bytes, listo en {:.2} ms",
            volume.bytes(),
            start.elapsed().as_secs_f64() * 1000.
        );
        for (name, coverage, band, climate) in [
            ("legacy", 0.60, [0.; 4], [0.; 4]),
            (
                "lluvia",
                0.95,
                [1034., 2234., 0.15, 1.],
                [3384., 0., 0., 1.],
            ),
            ("tormenta", 1., [1184., 4384., 1., 1.], [3384., 0., 1., 1.]),
            ("cirros", 0., [1384., 1834., 0.6, 0.], [8384., 0.85, 0., 0.]),
        ] {
            clouds.set_weather(band, climate);
            clouds
                .set_frame(CloudFrame {
                    light_direction: SUN_DIRECTION,
                    offsets: [0.; 4],
                    coverage,
                    radius: CloudFrame::radius_for(far, eye[1], CLOUD_ALTITUDE),
                })
                .unwrap();
            clouds.write(&queue, eye);
            volume.invalidate_history();
            let mut samples = Vec::new();
            // El temporizador rechaza pares de timestamps inválidos. Se piden
            // 64 muestras válidas tras el calentamiento, con reintentos acotados.
            let mut skipped = 0;
            for i in 0..96 {
                let mut enc = device.create_command_encoder(&Default::default());
                let mut timing = timer.begin_frame().unwrap();
                clear_scene(&mut enc, &color_view, &depth, 1., Some(timing.world_pass()));
                if clouds.high_only() {
                    volume.draw_high_only(
                        &mut enc,
                        &color_view,
                        &camera_bg,
                        clouds.bind_group(),
                        Some(&mut timing),
                    );
                } else {
                    volume.draw(
                        &mut enc,
                        &queue,
                        &color_view,
                        &camera_bg,
                        clouds.bind_group(),
                        cam,
                        Some(&mut timing),
                    );
                }
                let slot = timing.resolve(&mut enc);
                queue.submit([enc.finish()]);
                timer.request_readback_sample(slot);
                device.poll(PollType::wait_indefinitely()).unwrap();
                let sample = timer.collect_sample(&device).unwrap();
                if i >= 16 {
                    if let Some(ms) = sample.and_then(|s| s.clouds_ms) {
                        samples.push(ms);
                        if samples.len() == 64 {
                            break;
                        }
                    } else {
                        skipped += 1;
                    }
                }
            }
            assert_eq!(samples.len(), 64, "{name}, {skipped} pares inválidos");
            samples.sort_by(f32::total_cmp);
            let pixels = read_rgba8(&device, &queue, &color);
            let hits = pixels.iter().filter(|px| px[0] > 0).count();
            assert!(hits > 0, "{name} sin contribución");
            println!(
                "GPU {size} {name} mediana {:.4} p95 {:.4} ms, {hits} píxeles, {skipped} sin tiempo",
                samples[32], samples[60]
            );
            if let Some(dir) = std::env::var_os("VX_DUMP_CLOUDS") {
                let path = std::path::PathBuf::from(dir).join(format!("{name}-{size}.rgba"));
                std::fs::write(path, bytemuck::cast_slice(&pixels)).unwrap();
            }
            if name == "cirros" {
                assert!(clouds.high_only() && volume.prev_eye.is_none());
                // El terreno situado antes del velo debe taparlo en ambos sentidos de Z.
                for mode in [Depth::Standard, Depth::Reverse] {
                    let camera = mode.perspective(cam, near, far);
                    atmosphere.write_frame_with_depth(&queue, camera, full, 0., mode);
                    queue.write_buffer(&camera_buf, 0, bytemuck::cast_slice(&camera.view_proj));
                    let mut enc = device.create_command_encoder(&Default::default());
                    clear_scene(&mut enc, &color_view, &depth, 0.5, None);
                    volume.draw_high_only(
                        &mut enc,
                        &color_view,
                        &camera_bg,
                        clouds.bind_group(),
                        None,
                    );
                    queue.submit([enc.finish()]);
                    assert!(read_rgba8(&device, &queue, &color)
                        .iter()
                        .all(|p| *p == [0, 0, 0, 255]));
                }
                atmosphere.write_frame_with_depth(&queue, cam, full, 0., Depth::Standard);
                queue.write_buffer(&camera_buf, 0, bytemuck::cast_slice(&cam.view_proj));
            }
        }
    }
    if device
        .features()
        .contains(Features::TIMESTAMP_QUERY_INSIDE_ENCODERS)
    {
        let eye = [16.5, 76., 16.5];
        let camera = Camera {
            eye,
            view_proj: mul(proj, look_at_rh(eye, [16.5, 64., 16.5], [0., 0., -1.])),
        };
        queue.write_buffer(&camera_buf, 0, bytemuck::cast_slice(&camera.view_proj));
        atmosphere.write_frame_with_depth(&queue, camera, full, 0., Depth::Standard);
        measure_layers(
            &device,
            &queue,
            &world.camera_layout,
            &camera_bg,
            &color_view,
            &depth,
            camera,
        );
    }
}

fn clear_scene(
    encoder: &mut CommandEncoder,
    color: &TextureView,
    depth: &TextureView,
    depth_value: f32,
    timestamp_writes: Option<RenderPassTimestampWrites<'_>>,
) {
    let _pass = encoder.begin_render_pass(&RenderPassDescriptor {
        label: Some("fondo"),
        color_attachments: &[Some(RenderPassColorAttachment {
            view: color,
            depth_slice: None,
            resolve_target: None,
            ops: Operations {
                load: LoadOp::Clear(Color::BLACK),
                store: StoreOp::Store,
            },
        })],
        depth_stencil_attachment: Some(RenderPassDepthStencilAttachment {
            view: depth,
            depth_ops: Some(Operations {
                load: LoadOp::Clear(depth_value),
                store: StoreOp::Store,
            }),
            stencil_ops: None,
        }),
        timestamp_writes,
        ..Default::default()
    });
}

// Mide geometría y sombreado sin cargar un mundo ni sumar el borrado de fondo.
fn measure_layers(
    device: &Device,
    queue: &Queue,
    layout: &BindGroupLayout,
    bg: &BindGroup,
    color: &TextureView,
    depth: &TextureView,
    camera: Camera,
) {
    use crate::lightning::Lightning;
    use crate::precipitation::{DrawTarget, Precipitation};
    use crate::snow_cover::SnowCover;
    use vx_render::clouds::{LightningFrame, PrecipitationFrame, SnowCoverFrame};

    let stamps = device.create_query_set(&QuerySetDescriptor {
        label: Some("efectos de clima"),
        ty: QueryType::Timestamp,
        count: 2,
    });
    let out = device.create_buffer(&BufferDescriptor {
        label: None,
        size: 16,
        usage: BufferUsages::QUERY_RESOLVE | BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    });
    let mut snow = SnowCover::default();
    let mut bolt = Lightning::default();
    let mut rain = Precipitation::new();
    let strike = LightningFrame {
        seed: 19,
        top: [16.5, 90., 16.5],
        ground: [16.5, 64., 16.5],
        strength: 0.2,
    };
    snow.update(Some(SnowCoverFrame {
        origin: [0; 2],
        cells: Some(&[[64., 0.185]; 1024]),
        light: [0.5; 3],
    }));
    let target = || DrawTarget {
        color,
        depth_view: depth,
        camera_bg: bg,
        camera_layout: layout,
        format: TARGET_FORMAT,
        depth: Depth::Standard,
        quality: true,
        camera,
    };
    for name in ["manto", "lluvia", "mixto"] {
        let mut samples = Vec::new();
        for tick in 0..96 {
            rain.set_frame(PrecipitationFrame {
                tick,
                alpha: 0.,
                seed: 7,
                intensity: 1.,
                snow: if name == "lluvia" { 0. } else { 0.5 },
                wind: [2., 1.],
                light: [1.; 3],
                base_y: 120.,
                origin: [0; 2],
                roofs: None,
            });
            let mut enc = device.create_command_encoder(&Default::default());
            clear_scene(&mut enc, color, depth, 1., None);
            enc.write_timestamp(&stamps, 0);
            let terrain = if name != "lluvia" {
                snow.prepare(device, queue, target())
            } else {
                None
            };
            let flash = if name == "mixto" {
                bolt.prepare(device, queue, target(), strike)
            } else {
                None
            };
            let drops = if name != "manto" {
                rain.prepare(device, queue, target())
            } else {
                None
            };
            crate::precipitation::encode_weather_pass(&mut enc, target(), &[terrain, flash, drops]);
            enc.write_timestamp(&stamps, 1);
            enc.resolve_query_set(&stamps, 0..2, &out, 0);
            queue.submit([enc.finish()]);
            let times = crate::test_gpu::read_buffer(device, queue, &out, 16);
            let start = u64::from_le_bytes(times[..8].try_into().unwrap());
            let end = u64::from_le_bytes(times[8..].try_into().unwrap());
            if tick >= 16 && end >= start {
                samples.push((end - start) as f32 * queue.get_timestamp_period() * 1e-6);
                if samples.len() == 64 {
                    break;
                }
            }
        }
        assert_eq!(samples.len(), 64);
        samples.sort_by(f32::total_cmp);
        println!(
            "GPU capas {name} mediana {:.4} p95 {:.4} ms",
            samples[32], samples[60]
        );
    }
}
