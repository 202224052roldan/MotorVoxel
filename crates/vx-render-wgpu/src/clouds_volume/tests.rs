use super::VolumeNoise;
use crate::test_gpu;
use vx_render::clouds::volume::{quantize, volume_seed, volume_texel, VolumeKind};
use wgpu::*;

/// Lee una textura 3D RGBA8 entera (filas rellenadas a 256 B).
fn read_volume(device: &Device, queue: &Queue, texture: &Texture) -> (u32, u32, Vec<u8>) {
    let size = texture.size();
    let row = (size.width * 4).div_ceil(256) * 256;
    let buffer = device.create_buffer(&BufferDescriptor {
        label: Some("volume readback"),
        size: u64::from(row * size.height * size.depth_or_array_layers),
        usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&CommandEncoderDescriptor::default());
    encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
        TexelCopyBufferInfo {
            buffer: &buffer,
            layout: TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(row),
                rows_per_image: Some(size.height),
            },
        },
        size,
    );
    queue.submit([encoder.finish()]);
    (size.width, row, test_gpu::map_read(device, &buffer))
}

/// Compara texeles repartidos con la referencia en CPU. La GPU puede fusionar multiplicaciones
/// y sumas: se admite una diferencia de unos pocos niveles de 8 bits.
fn compare_with_cpu(
    texture: &Texture,
    kind: VolumeKind,
    seed: u64,
    device: &Device,
    queue: &Queue,
) {
    let (side, row, bytes) = read_volume(device, queue, texture);
    let seed = volume_seed(seed);
    let mut worst = 0u8;
    let mut checked = 0;
    let step = (side / 8).max(1);
    for z in (0..side).step_by(step as usize) {
        for y in (1..side).step_by(step as usize) {
            for x in (2..side).step_by(step as usize) {
                let at = (z * side * row + y * row + x * 4) as usize;
                let gpu = &bytes[at..at + 4];
                let cpu = volume_texel(seed, side, kind, x, y, z).map(quantize);
                for channel in 0..4 {
                    worst = worst.max(gpu[channel].abs_diff(cpu[channel]));
                }
                checked += 1;
            }
        }
    }
    println!("[clouds] {kind:?} {side}³: {checked} texeles, diferencia máxima {worst}/255");
    assert!(
        worst <= 3,
        "{kind:?}: la GPU se aparta {worst}/255 de la referencia"
    );
    // No es una textura plana: el canal de forma usa buena parte del rango.
    let red: Vec<u8> = bytes.chunks_exact(4).map(|texel| texel[0]).collect();
    let (lo, hi) = (red.iter().min().copied(), red.iter().max().copied());
    assert!(
        hi.unwrap_or(0).saturating_sub(lo.unwrap_or(0)) > 128,
        "rango {lo:?}–{hi:?}"
    );
}

#[test]
#[ignore = "requiere GPU con compute (Vulkan, DX12 o Metal): WGPU_BACKEND=dx12 cargo test -p vx-render-wgpu -- --ignored clouds_volume"]
fn el_ruido_3d_de_la_gpu_coincide_con_la_referencia() {
    let (device, queue) = test_gpu::device();
    let noise = test_gpu::sin_errores_de_validacion(&device, || {
        VolumeNoise::new(&device, &queue, 20_261_027, 64, true).expect("ruido 3D")
    });
    println!(
        "[clouds] forma 64³ + erosión 32³: {:.2} MiB, {:.1} ms",
        noise.bytes() as f32 / (1024.0 * 1024.0),
        noise.generate_ms()
    );
    assert_eq!(noise.bytes(), 64 * 64 * 64 * 4 + 32 * 32 * 32 * 4);
    compare_with_cpu(
        noise.shape(),
        VolumeKind::Shape,
        20_261_027,
        &device,
        &queue,
    );
    let erosion = noise.erosion().expect("erosión");
    compare_with_cpu(erosion, VolumeKind::Erosion, 20_261_027, &device, &queue);
}

#[test]
#[ignore = "requiere GPU con compute: WGPU_BACKEND=dx12 cargo test --release -p vx-render-wgpu -- --ignored clouds_volume --nocapture"]
fn ultra_genera_128_al_cubo_con_erosion() {
    let (device, queue) = test_gpu::device();
    let noise = test_gpu::sin_errores_de_validacion(&device, || {
        VolumeNoise::new(&device, &queue, 7, 128, true).expect("ruido 3D")
    });
    println!(
        "[clouds] Ultra: {:.2} MiB en {:.1} ms",
        noise.bytes() as f32 / (1024.0 * 1024.0),
        noise.generate_ms()
    );
    assert_eq!(noise.bytes(), 128 * 128 * 128 * 4 + 32 * 32 * 32 * 4);
}

/// Decodifica un IEEE 754 `f16` (formato de `Rgba16Float`) sin dependencias externas.
fn f16_to_f32(bits: u16) -> f32 {
    let sign = u32::from(bits >> 15) << 31;
    let exp = u32::from((bits >> 10) & 0x1f);
    let mant = u32::from(bits & 0x03ff);
    let f32_bits = if exp == 0 {
        if mant == 0 {
            sign
        } else {
            let mut m = mant;
            let mut e = 127 - 14;
            while (m & 0x0400) == 0 {
                m <<= 1;
                e -= 1;
            }
            sign | (e << 23) | ((m & 0x03ff) << 13)
        }
    } else if exp == 0x1f {
        sign | (0xff << 23) | (mant << 13)
    } else {
        sign | ((exp + (127 - 15)) << 23) | (mant << 13)
    };
    f32::from_bits(f32_bits)
}

#[test]
fn decodificador_f16_cubre_cero_uno_y_subnormales() {
    assert_eq!(f16_to_f32(0x0000), 0.0);
    assert_eq!(f16_to_f32(0x3c00), 1.0);
    assert_eq!(f16_to_f32(0x3800), 0.5);
    assert!((f16_to_f32(0x0001) - 2.0_f32.powi(-24)).abs() < 1.0e-12);
}

fn read_rgba16f(device: &Device, queue: &Queue, texture: &Texture) -> Vec<[f32; 4]> {
    let size = texture.size();
    let row = (size.width * 8).div_ceil(256) * 256;
    let buffer = device.create_buffer(&BufferDescriptor {
        label: Some("volumetric readback"),
        size: u64::from(row * size.height),
        usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&CommandEncoderDescriptor::default());
    encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
        TexelCopyBufferInfo {
            buffer: &buffer,
            layout: TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(row),
                rows_per_image: None,
            },
        },
        size,
    );
    queue.submit([encoder.finish()]);
    let bytes = test_gpu::map_read(device, &buffer);
    let mut texels = Vec::with_capacity((size.width * size.height) as usize);
    for y in 0..size.height {
        let base = (y * row) as usize;
        for x in 0..size.width {
            let at = base + (x * 8) as usize;
            let ch = |i: usize| {
                f16_to_f32(u16::from_le_bytes([
                    bytes[at + i * 2],
                    bytes[at + i * 2 + 1],
                ]))
            };
            texels.push([ch(0), ch(1), ch(2), ch(3)]);
        }
    }
    texels
}

#[test]
#[ignore = "requiere GPU con compute (Vulkan, DX12 o Metal): cargo test -p vx-render-wgpu -- --ignored clouds_volume --nocapture"]
fn el_raymarch_responde_a_cobertura_y_corta_con_el_terreno() {
    if crate::test_gpu::adapter_backend() == Some(Backend::Gl) {
        // GLSL no admite `textureLoad` sobre texturas de profundidad: en GL no hay volumétricas.
        println!("[clouds] GL: sin volumétricas (ADR-010), prueba omitida");
        return;
    }
    use super::VolumetricClouds;
    use crate::atmosphere::AtmosphereRuntime;
    use crate::clouds::CloudsRuntime;
    use crate::test_gpu::{look_at_rh, mul, TARGET_FORMAT};
    use crate::{texture, world_pipeline, DEPTH_FORMAT};
    use vx_render::atmosphere::{AtmosphereConfig, QUALITY_ALL};
    use vx_render::clouds::{CloudConfig, CloudFrame, CLOUD_ALTITUDE};
    use vx_render::horizon::Depth;
    use vx_render::Camera;

    let (device, queue) = test_gpu::device();
    let full = (128u32, 128u32);
    let blocks = texture::bind_group_layout(&device);
    let world = world_pipeline::create_lit_atmosphere_quality(&device, TARGET_FORMAT, &blocks);
    let config = AtmosphereConfig {
        quality_flags: QUALITY_ALL,
        ..AtmosphereConfig::default()
    };
    let atmosphere = AtmosphereRuntime::new(&device, config).expect("atmósfera");
    let (camera_buf, camera_bg) = world_pipeline::camera_bind_group_atmosphere_quality(
        &device,
        &world.camera_layout,
        atmosphere.params(),
        atmosphere.frame(),
        atmosphere.quality(),
        atmosphere.emissive(),
    );

    let eye = [0.0, 384.0, 0.0];
    let target = [0.0, 720.0, -200.0];
    let near = 0.3_f32;
    let far = 3000.0_f32;
    let f = 1.0_f32 / (0.6_f32).tan();
    let proj = [
        [f, 0.0, 0.0, 0.0],
        [0.0, f, 0.0, 0.0],
        [0.0, 0.0, far / (near - far), -1.0],
        [0.0, 0.0, near * far / (near - far), 0.0],
    ];
    let base_cam = Camera {
        view_proj: mul(proj, look_at_rh(eye, target, [0.0, 1.0, 0.0])),
        eye,
    };

    let extent = Extent3d {
        width: full.0,
        height: full.1,
        depth_or_array_layers: 1,
    };
    let color = device.create_texture(&TextureDescriptor {
        label: Some("volumetric test color"),
        size: extent,
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: TARGET_FORMAT,
        usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let color_view = color.create_view(&TextureViewDescriptor::default());
    let depth = device.create_texture(&TextureDescriptor {
        label: Some("volumetric test depth"),
        size: extent,
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: DEPTH_FORMAT,
        usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    let depth_view = depth.create_view(&TextureViewDescriptor::default());

    let (mut clouds, _) = CloudsRuntime::new(
        &device,
        &queue,
        TARGET_FORMAT,
        &world.camera_layout,
        Depth::Standard,
        true,
        CloudConfig::volumetric(20_261_027, 64),
    )
    .expect("capa 2D base");
    let mut volumetric = test_gpu::sin_errores_de_validacion(&device, || {
        VolumetricClouds::new(
            &device,
            &queue,
            TARGET_FORMAT,
            &world.camera_layout,
            clouds.bind_group_layout(),
            &depth_view,
            full,
            20_261_027,
            64,
            true,
            vx_render::clouds::volumetric::CLOUD_D_MAX,
        )
        .expect("nubes volumétricas")
    });
    assert_eq!(volumetric.low_size(), (32, 32));

    let mut run = |depth_mode: Depth, coverage: f32, depth_clear: f32| -> Vec<[f32; 4]> {
        let cam = depth_mode.perspective(base_cam, near, far);
        queue.write_buffer(&camera_buf, 0, bytemuck::cast_slice(&cam.view_proj));
        atmosphere.write_frame_with_depth(&queue, cam, full, 0.0, depth_mode);
        clouds
            .set_frame(CloudFrame {
                light_direction: vx_render::atmosphere::SUN_DIRECTION,
                offsets: [0.0; 4],
                coverage,
                radius: CloudFrame::radius_for(far, eye[1], CLOUD_ALTITUDE),
            })
            .expect("frame");
        clouds.write(&queue, eye);

        test_gpu::sin_errores_de_validacion(&device, || {
            let mut encoder = device.create_command_encoder(&CommandEncoderDescriptor::default());
            {
                let _pass = encoder.begin_render_pass(&RenderPassDescriptor {
                    label: Some("volumetric test scene"),
                    color_attachments: &[Some(RenderPassColorAttachment {
                        view: &color_view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: Operations {
                            load: LoadOp::Clear(Color::BLACK),
                            store: StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: Some(RenderPassDepthStencilAttachment {
                        view: &depth_view,
                        depth_ops: Some(Operations {
                            load: LoadOp::Clear(depth_clear),
                            store: StoreOp::Store,
                        }),
                        stencil_ops: None,
                    }),
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
            }
            volumetric.draw(
                &mut encoder,
                &queue,
                &color_view,
                &camera_bg,
                clouds.bind_group(),
                cam,
                None,
            );
            queue.submit([encoder.finish()]);
        });
        read_rgba16f(&device, &queue, volumetric.target())
    };

    for depth_mode in [Depth::Standard, Depth::Reverse] {
        // 1. Cobertura 0: transmitancia 1 y dispersión 0 en todo el target.
        let clear = run(depth_mode, 0.0, depth_mode.clear());
        for px in &clear {
            assert!(
                (px[3] - 1.0).abs() < 1.0e-3 && px[0].max(px[1]).max(px[2]) < 1.0e-3,
                "{depth_mode:?} cobertura 0: {px:?}"
            );
        }

        // 2. Cobertura alta mirando al cielo: nubes visibles (T < 1 y dispersión > 0).
        let cloudy = run(depth_mode, 0.9, depth_mode.clear());
        let hit = cloudy
            .iter()
            .filter(|px| px[3] < 0.9 && px[0].max(px[1]).max(px[2]) > 0.05)
            .count();
        println!(
            "[clouds] raymarch {depth_mode:?}: {hit}/{} texeles con nube",
            cloudy.len()
        );
        assert!(
            hit > cloudy.len() / 8,
            "{depth_mode:?}: pocas nubes ({hit})"
        );
        assert!(cloudy
            .iter()
            .all(|px| px.iter().all(|v| v.is_finite()) && (0.0..=1.0).contains(&px[3])));

        // 3. Terreno delante (~0,6 bloques en z = 0,5 tanto en estándar como en invertida):
        // corta el rayo a 0 pasos → transmitancia 1 en todos los texeles.
        let occluded = run(depth_mode, 0.9, 0.5);
        for px in &occluded {
            assert!(
                (px[3] - 1.0).abs() < 1.0e-3 && px[0].max(px[1]).max(px[2]) < 1.0e-3,
                "{depth_mode:?} terreno delante: {px:?}"
            );
        }
    }
}

fn read_rgba8(device: &Device, queue: &Queue, texture: &Texture) -> Vec<[u8; 4]> {
    let size = texture.size();
    let row = (size.width * 4).div_ceil(256) * 256;
    let buffer = device.create_buffer(&BufferDescriptor {
        label: Some("volumetric color readback"),
        size: u64::from(row * size.height),
        usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&CommandEncoderDescriptor::default());
    encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
        TexelCopyBufferInfo {
            buffer: &buffer,
            layout: TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(row),
                rows_per_image: None,
            },
        },
        size,
    );
    queue.submit([encoder.finish()]);
    let bytes = test_gpu::map_read(device, &buffer);
    let mut pixels = Vec::with_capacity((size.width * size.height) as usize);
    for y in 0..size.height {
        let base = (y * row) as usize;
        for x in 0..size.width {
            let at = base + (x * 4) as usize;
            pixels.push([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]);
        }
    }
    pixels
}

#[test]
#[ignore = "requiere GPU con compute (Vulkan, DX12 o Metal): cargo test -p vx-render-wgpu -- --ignored clouds_volume --nocapture"]
fn reproyeccion_converge_sin_ghosting_y_bilateral_respeta_el_terreno() {
    if crate::test_gpu::adapter_backend() == Some(Backend::Gl) {
        // GLSL no admite `textureLoad` sobre texturas de profundidad: en GL no hay volumétricas.
        println!("[clouds] GL: sin volumétricas (ADR-010), prueba omitida");
        return;
    }
    use super::VolumetricClouds;
    use crate::atmosphere::AtmosphereRuntime;
    use crate::clouds::CloudsRuntime;
    use crate::test_gpu::{look_at_rh, mul, TARGET_FORMAT};
    use crate::{texture, world_pipeline, DEPTH_FORMAT};
    use vx_render::atmosphere::{AtmosphereConfig, QUALITY_ALL};
    use vx_render::clouds::{CloudConfig, CloudFrame, CLOUD_ALTITUDE};
    use vx_render::horizon::Depth;
    use vx_render::Camera;

    let (device, queue) = test_gpu::device();
    let full = (128u32, 128u32);
    let blocks = texture::bind_group_layout(&device);
    let world = world_pipeline::create_lit_atmosphere_quality(&device, TARGET_FORMAT, &blocks);
    let config = AtmosphereConfig {
        quality_flags: QUALITY_ALL,
        ..AtmosphereConfig::default()
    };
    let atmosphere = AtmosphereRuntime::new(&device, config).expect("atmósfera");
    let (camera_buf, camera_bg) = world_pipeline::camera_bind_group_atmosphere_quality(
        &device,
        &world.camera_layout,
        atmosphere.params(),
        atmosphere.frame(),
        atmosphere.quality(),
        atmosphere.emissive(),
    );

    let near = 0.3_f32;
    let far = 3000.0_f32;
    let f = 1.0_f32 / (0.6_f32).tan();
    let proj = [
        [f, 0.0, 0.0, 0.0],
        [0.0, f, 0.0, 0.0],
        [0.0, 0.0, far / (near - far), -1.0],
        [0.0, 0.0, near * far / (near - far), 0.0],
    ];
    let make_cam = |eye: [f32; 3], target: [f32; 3]| {
        Depth::Reverse.perspective(
            Camera {
                view_proj: mul(proj, look_at_rh(eye, target, [0.0, 1.0, 0.0])),
                eye,
            },
            near,
            far,
        )
    };
    let cam_a = make_cam([0.0, 384.0, 0.0], [0.0, 720.0, -200.0]);
    let cam_jump = make_cam([200.0, 384.0, 0.0], [200.0, 720.0, -200.0]);

    let extent = Extent3d {
        width: full.0,
        height: full.1,
        depth_or_array_layers: 1,
    };
    let color = device.create_texture(&TextureDescriptor {
        label: Some("reproj test color"),
        size: extent,
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: TARGET_FORMAT,
        usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let color_view = color.create_view(&TextureViewDescriptor::default());
    let depth = device.create_texture(&TextureDescriptor {
        label: Some("reproj test depth"),
        size: extent,
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: DEPTH_FORMAT,
        usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    let depth_view = depth.create_view(&TextureViewDescriptor::default());

    // Quad de terreno delantero en columnas x = 0..65 (borde impar para forzar un bloque 2×2
    // mixto entre terreno y cielo en half_x = 32), con profundidad 0,5 (~0,6 bloques) y verde puro.
    let terrain_shader = device.create_shader_module(ShaderModuleDescriptor {
        label: Some("reproj test terrain"),
        source: ShaderSource::Wgsl(
            r#"
@vertex
fn vs_main(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    var pts = array<vec2<f32>, 6>(
        vec2<f32>(-1.0, -1.0), vec2<f32>(0.015625, -1.0), vec2<f32>(-1.0, 1.0),
        vec2<f32>(0.015625, -1.0), vec2<f32>(0.015625, 1.0), vec2<f32>(-1.0, 1.0),
    );
    return vec4<f32>(pts[i], 0.5, 1.0);
}
@fragment
fn fs_main() -> @location(0) vec4<f32> {
    return vec4<f32>(0.0, 0.25, 0.0, 1.0);
}
"#
            .into(),
        ),
    });
    let terrain_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
        label: Some("reproj test terrain"),
        bind_group_layouts: &[],
        immediate_size: 0,
    });
    let terrain_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
        label: Some("reproj test terrain"),
        layout: Some(&terrain_layout),
        vertex: VertexState {
            module: &terrain_shader,
            entry_point: Some("vs_main"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        primitive: PrimitiveState {
            topology: PrimitiveTopology::TriangleList,
            cull_mode: None,
            ..Default::default()
        },
        depth_stencil: Some(DepthStencilState {
            format: DEPTH_FORMAT,
            depth_write_enabled: Some(true),
            depth_compare: Some(CompareFunction::Always),
            stencil: StencilState::default(),
            bias: DepthBiasState::default(),
        }),
        multisample: MultisampleState::default(),
        fragment: Some(FragmentState {
            module: &terrain_shader,
            entry_point: Some("fs_main"),
            compilation_options: Default::default(),
            targets: &[Some(ColorTargetState {
                format: TARGET_FORMAT,
                blend: None,
                write_mask: ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    });

    let (mut clouds, _) = CloudsRuntime::new(
        &device,
        &queue,
        TARGET_FORMAT,
        &world.camera_layout,
        Depth::Reverse,
        true,
        CloudConfig::volumetric(20_261_027, 64),
    )
    .expect("capa 2D base");
    let mut volumetric = test_gpu::sin_errores_de_validacion(&device, || {
        VolumetricClouds::new(
            &device,
            &queue,
            TARGET_FORMAT,
            &world.camera_layout,
            clouds.bind_group_layout(),
            &depth_view,
            full,
            20_261_027,
            64,
            true,
            vx_render::clouds::volumetric::CLOUD_D_MAX,
        )
        .expect("nubes volumétricas")
    });
    assert_eq!(volumetric.half_size(), (64, 64));
    assert_eq!(volumetric.history_color_bytes(), 64 * 64 * 8 * 2);
    assert_eq!(volumetric.history_depth_bytes(), 64 * 64 * 2 * 2);

    let mut step =
        |volumetric: &mut VolumetricClouds, cam: Camera, coverage: f32, draw_terrain: bool| {
            queue.write_buffer(&camera_buf, 0, bytemuck::cast_slice(&cam.view_proj));
            atmosphere.write_frame_with_depth(&queue, cam, full, 0.0, Depth::Reverse);
            clouds
                .set_frame(CloudFrame {
                    light_direction: vx_render::atmosphere::SUN_DIRECTION,
                    offsets: [0.0; 4],
                    coverage,
                    radius: CloudFrame::radius_for(far, cam.eye[1], CLOUD_ALTITUDE),
                })
                .expect("frame");
            clouds.write(&queue, cam.eye);

            test_gpu::sin_errores_de_validacion(&device, || {
                let mut encoder =
                    device.create_command_encoder(&CommandEncoderDescriptor::default());
                {
                    let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
                        label: Some("reproj test scene"),
                        color_attachments: &[Some(RenderPassColorAttachment {
                            view: &color_view,
                            depth_slice: None,
                            resolve_target: None,
                            ops: Operations {
                                load: LoadOp::Clear(Color::BLACK),
                                store: StoreOp::Store,
                            },
                        })],
                        depth_stencil_attachment: Some(RenderPassDepthStencilAttachment {
                            view: &depth_view,
                            depth_ops: Some(Operations {
                                load: LoadOp::Clear(Depth::Reverse.clear()),
                                store: StoreOp::Store,
                            }),
                            stencil_ops: None,
                        }),
                        timestamp_writes: None,
                        occlusion_query_set: None,
                        multiview_mask: None,
                    });
                    if draw_terrain {
                        pass.set_pipeline(&terrain_pipeline);
                        pass.draw(0..6, 0..1);
                    }
                }
                volumetric.draw(
                    &mut encoder,
                    &queue,
                    &color_view,
                    &camera_bg,
                    clouds.bind_group(),
                    cam,
                    None,
                );
                queue.submit([encoder.finish()]);
            });
        };

    // 1. Convergencia en cámara fija tras 4 frames completos (los 4 sub-texeles Bayer).
    for _ in 0..4 {
        step(&mut volumetric, cam_a, 0.9, false);
    }
    let h4 = read_rgba16f(&device, &queue, volumetric.last_history());
    step(&mut volumetric, cam_a, 0.9, false);
    let h5 = read_rgba16f(&device, &queue, volumetric.last_history());

    assert!(h4
        .iter()
        .all(|px| px.iter().all(|v| v.is_finite()) && (0.0..=1.0).contains(&px[3])));
    let hit = h4
        .iter()
        .filter(|px| px[3] < 0.9 && px[0].max(px[1]).max(px[2]) > 0.05)
        .count();
    assert!(
        hit > h4.len() / 8,
        "historia tras 4 frames sin nubes: {hit}"
    );
    let mean_dt: f32 = h4
        .iter()
        .zip(&h5)
        .map(|(a, b)| (a[3] - b[3]).abs())
        .sum::<f32>()
        / h4.len() as f32;
    println!(
        "[clouds] historia 64×64: {hit}/{} texeles con nube, |ΔT| medio f4→f5 = {mean_dt:.4}",
        h4.len()
    );
    assert!(
        mean_dt < 0.05,
        "la historia no converge en cámara fija: ΔT={mean_dt}"
    );

    // 2a. Sin ghosting al saltar de cámara (>64 bloques): descarta la historia al instante.
    step(&mut volumetric, cam_jump, 0.0, false);
    let after_jump = read_rgba16f(&device, &queue, volumetric.last_history());
    for px in &after_jump {
        assert!(
            (px[3] - 1.0).abs() < 1.0e-3 && px[0].max(px[1]).max(px[2]) < 1.0e-3,
            "ghosting tras teletransporte: {px:?}"
        );
    }

    // 2b. Sin ghosting en cámara fija cuando cae la cobertura a 0 (recorte 3×3).
    step(&mut volumetric, cam_a, 0.9, false);
    step(&mut volumetric, cam_a, 0.9, false);
    step(&mut volumetric, cam_a, 0.0, false);
    let after_clear = read_rgba16f(&device, &queue, volumetric.last_history());
    for px in &after_clear {
        assert!(
            (px[3] - 1.0).abs() < 1.0e-3 && px[0].max(px[1]).max(px[2]) < 1.0e-3,
            "ghosting tras apagar cobertura: {px:?}"
        );
    }

    // 3. Reescalado bilateral con silueta vertical en columna impar x=65:
    //    - Todo el terreno delantero (x=0..65, incluido x=64) conserva su verde puro sin halo.
    //    - El cielo a la derecha (incluida la columna x=65 pegada al borde) recibe nubes.
    volumetric.invalidate_history();
    for _ in 0..4 {
        step(&mut volumetric, cam_a, 0.9, true);
    }
    let pixels = read_rgba8(&device, &queue, &color);
    let mut sky_cloudy = 0usize;
    let mut border_cloudy = 0usize;
    for y in 0..full.1 {
        for x in 0..full.0 {
            let px = pixels[(y * full.0 + x) as usize];
            if x < 65 {
                assert!(
                    px[0] == 0 && px[2] == 0 && px[1] > 100,
                    "nube pintada sobre terreno en ({x}, {y}): {px:?}"
                );
            } else if px[0].max(px[1]).max(px[2]) > 20 {
                sky_cloudy += 1;
                if x == 65 {
                    border_cloudy += 1;
                }
            }
        }
    }
    println!(
        "[clouds] bilateral: terreno limpio en x<65; cielo con nubes = {sky_cloudy} px, borde x=65 = {border_cloudy}/{}",
        full.1
    );
    assert!(
        sky_cloudy > ((full.0 - 65) * full.1) as usize / 8,
        "pocas nubes en el cielo: {sky_cloudy}"
    );
    assert!(
        border_cloudy > 0,
        "el filtro bilateral dejó sin nubes el borde de cielo x=65 junto al terreno"
    );
}

mod perf;
