use super::*;
use crate::{test_gpu as gpu, world_pipeline};
use vx_core::tex::mips::TILE_MIP_BYTES;

#[test]
fn tres_pelajes_completos_y_reproducibles() {
    let atlas = skin::atlas();
    assert_eq!(atlas.len(), 3 * TILE_MIP_BYTES);
    assert_eq!(atlas, skin::atlas());
    let layers: Vec<_> = atlas.chunks_exact(TILE_MIP_BYTES).collect();
    for i in 0..3 {
        assert_ne!(layers[i], layers[(i + 1) % 3]);
    }
    let mesh = mesh::Mesh::new();
    assert!(mesh
        .indices
        .iter()
        .all(|&i| usize::from(i) < mesh.vertices.len()));
    assert_eq!(size_of::<RabbitInstance>(), 48);
}

const W: u32 = 960;
const H: u32 = 448;

fn render_row(motion: [f32; 4]) -> Vec<u8> {
    let (device, queue) = gpu::device();
    let layout = world_pipeline::camera_bind_group_layout(&device);
    let (camera, group) = world_pipeline::camera_bind_group(&device, &layout);
    let mut pass = Rabbits::new(
        &device,
        &queue,
        gpu::TARGET_FORMAT,
        &layout,
        false,
        Depth::Standard,
    );
    let mut rabbits = [RabbitInstance {
        base_yaw: [0., 0., 0., 1.06],
        motion,
        light_coat_pitch: [1., 0., 0., 0.],
    }; 3];
    for (i, rabbit) in rabbits.iter_mut().enumerate() {
        rabbit.base_yaw[0] = (i as f32 - 1.) * 0.94;
        rabbit.light_coat_pitch[2] = i as f32;
    }
    pass.update(&device, &queue, &[rabbits[0]; 256]);
    let buffer_size = pass.instances.size();
    pass.update(&device, &queue, &rabbits);
    assert_eq!(pass.instances.size(), buffer_size);
    let mut view = gpu::camera_ortografica([0., 1.7, 6.], [0., 0.48, 0.], [0., 1., 0.], 0.64);
    view.view_proj[0][0] *= H as f32 / W as f32;
    queue.write_buffer(&camera, 0, bytemuck::cast_slice(&view.view_proj));
    let size = Extent3d {
        width: W,
        height: H,
        depth_or_array_layers: 1,
    };
    let color = device.create_texture(&TextureDescriptor {
        label: None,
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: gpu::TARGET_FORMAT,
        usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let depth = crate::create_depth_view(&device, W, H);
    let readback = device.create_buffer(&BufferDescriptor {
        label: None,
        size: u64::from(W * H * 4),
        usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    {
        let mut render = encoder.begin_render_pass(&RenderPassDescriptor {
            color_attachments: &[Some(RenderPassColorAttachment {
                view: &color.create_view(&Default::default()),
                depth_slice: None,
                resolve_target: None,
                ops: Operations {
                    load: LoadOp::Clear(Color {
                        r: 0.13,
                        g: 0.18,
                        b: 0.22,
                        a: 1.,
                    }),
                    store: StoreOp::Store,
                },
            })],
            depth_stencil_attachment: Some(RenderPassDepthStencilAttachment {
                view: &depth,
                depth_ops: Some(Operations {
                    load: LoadOp::Clear(1.),
                    store: StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            ..Default::default()
        });
        assert_eq!(pass.draw(&mut render, &group), 3 * pass.index_count / 3);
    }
    encoder.copy_texture_to_buffer(
        color.as_image_copy(),
        TexelCopyBufferInfo {
            buffer: &readback,
            layout: TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(4 * W),
                rows_per_image: Some(H),
            },
        },
        size,
    );
    queue.submit([encoder.finish()]);
    pass.update(&device, &queue, &[]);
    assert_eq!(pass.count, 0);
    gpu::map_read(&device, &readback)
}

#[test]
#[ignore = "requiere GPU para comprobar los tres pelajes y exportar el render"]
fn conejo_gpu() {
    let pixels = render_row([0.; 4]);
    if let Some(dir) = gpu::artifact_dir() {
        gpu::guardar_bmp(&dir.join("conejos.bmp"), &pixels, W, H);
    }
    // Comparar solo el pelo, excluyendo el color del fondo.
    let mut mean = [[0u64; 3]; 3];
    for (i, rgb) in mean.iter_mut().enumerate() {
        let mut count = 0;
        for y in 0..H {
            for x in i as u32 * (W / 3)..(i as u32 + 1) * (W / 3) {
                let p = gpu::pixel(&pixels, W, x, y);
                if p != gpu::pixel(&pixels, W, 0, 0) {
                    for (total, channel) in rgb.iter_mut().zip(p) {
                        *total += u64::from(channel);
                    }
                    count += 1;
                }
            }
        }
        assert!(count > 5000);
        for total in rgb {
            *total /= count;
        }
    }
    assert!(mean[0][0] > mean[0][2] + 40);
    assert!(mean[1][2] > mean[1][0]);
    assert!(mean[2][1] > mean[0][1] + 20);
}

#[test]
#[ignore = "requiere GPU para comparar dos fases opuestas de la brazada"]
fn nado_gpu_alterna_patas_y_mantiene_estable_la_cabeza() {
    let left = render_row([-1., -1., 0., 0.]);
    let right = render_row([1., -1., 0., 0.]);
    if let Some(dir) = gpu::artifact_dir() {
        gpu::guardar_bmp(&dir.join("nado-izquierda.bmp"), &left, W, H);
        gpu::guardar_bmp(&dir.join("nado-derecha.bmp"), &right, W, H);
    }
    // Verificar los tres pelajes. La cabeza conserva la altura aunque el cuerpo gire.
    for i in 0..3 {
        let mut changes = 0;
        let mut stable = 0;
        for x in i * (W / 3)..(i + 1) * (W / 3) {
            for y in 0..H {
                let a = gpu::pixel(&left, W, x, y);
                let b = gpu::pixel(&right, W, x, y);
                if y > H * 2 / 3 && a != b {
                    changes += 1;
                }
                if y < H / 2 && a == b && a != gpu::pixel(&left, W, 0, 0) {
                    stable += 1;
                }
            }
        }
        assert!(changes > 500 && stable > 1000, "{i}: {changes}, {stable}");
    }
}

const POSE_PACK_SCALE: f32 = 262_144.0;

fn pack_coat_pose(coat: u8, graze: f32, strike: f32, land: f32, juvenile: f32) -> f32 {
    let q = |v: f32, max: u32| (v.clamp(0., 1.) * max as f32).round() as u32;
    let packed = q(graze, 31) | (q(strike, 31) << 5) | (q(land, 31) << 10) | (q(juvenile, 7) << 15);
    f32::from(coat) + packed as f32 / POSE_PACK_SCALE
}

fn render_pose_row(
    motion: [f32; 4],
    pitch: f32,
    graze: f32,
    strike: f32,
    land: f32,
    juvenile: f32,
    eye_y: f32,
) -> Vec<u8> {
    render_batch(None, motion, pitch, [graze, strike, land, juvenile], eye_y)
}

fn render_batch(
    model: Option<AnimalModel>,
    motion: [f32; 4],
    pitch: f32,
    [graze, strike, land, juvenile]: [f32; 4],
    eye_y: f32,
) -> Vec<u8> {
    let zoom = match model {
        Some(AnimalModel::Wolf) => 2.2,
        Some(AnimalModel::Lynx) => 1.4,
        _ => 1.,
    };
    let mut rabbits = [RabbitInstance {
        base_yaw: [0., 0., 0., 1.06],
        motion,
        light_coat_pitch: [1., 0., 0., pitch],
    }; 3];
    for (i, rabbit) in rabbits.iter_mut().enumerate() {
        rabbit.base_yaw[0] = (i as f32 - 1.) * 0.94 * zoom;
        rabbit.light_coat_pitch[2] = if model.is_some_and(|m| m != AnimalModel::Rabbit) {
            ((i as u32) << 21
                | (strike * 31.) as u32
                | ((graze * 31.) as u32) << 10
                | ((land * 31.) as u32) << 15
                | (juvenile as u32) << 20) as f32
        } else {
            pack_coat_pose(i as u8, graze, strike, land, juvenile)
        };
    }
    render_scene::<W, H>(
        model,
        &rabbits,
        eye_y,
        0.48,
        0.64 * zoom,
        Color {
            r: 0.13,
            g: 0.18,
            b: 0.22,
            a: 1.,
        },
    )
}

fn render_scene<const WIDTH: u32, const HEIGHT: u32>(
    model: Option<AnimalModel>,
    rabbits: &[RabbitInstance],
    eye_y: f32,
    center: f32,
    half_height: f32,
    bg: Color,
) -> Vec<u8> {
    let (device, queue) = gpu::device();
    let layout = world_pipeline::camera_bind_group_layout(&device);
    let (camera, group) = world_pipeline::camera_bind_group(&device, &layout);
    let mut pass = Rabbits::build(
        &device,
        &queue,
        gpu::TARGET_FORMAT,
        &layout,
        false,
        Depth::Standard,
        model,
    );
    pass.update(&device, &queue, rabbits);
    let mut view =
        gpu::camera_ortografica([0., eye_y, 6.], [0., center, 0.], [0., 1., 0.], half_height);
    view.view_proj[0][0] *= HEIGHT as f32 / WIDTH as f32;
    queue.write_buffer(&camera, 0, bytemuck::cast_slice(&view.view_proj));
    let size = Extent3d {
        width: WIDTH,
        height: HEIGHT,
        depth_or_array_layers: 1,
    };
    let color = device.create_texture(&TextureDescriptor {
        label: None,
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: gpu::TARGET_FORMAT,
        usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let depth = crate::create_depth_view(&device, WIDTH, HEIGHT);
    let readback = device.create_buffer(&BufferDescriptor {
        label: None,
        size: u64::from(WIDTH * HEIGHT * 4),
        usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    {
        let mut render = encoder.begin_render_pass(&RenderPassDescriptor {
            color_attachments: &[Some(RenderPassColorAttachment {
                view: &color.create_view(&Default::default()),
                depth_slice: None,
                resolve_target: None,
                ops: Operations {
                    load: LoadOp::Clear(bg),
                    store: StoreOp::Store,
                },
            })],
            depth_stencil_attachment: Some(RenderPassDepthStencilAttachment {
                view: &depth,
                depth_ops: Some(Operations {
                    load: LoadOp::Clear(1.),
                    store: StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            ..Default::default()
        });
        assert_eq!(
            pass.draw(&mut render, &group),
            rabbits.len() as u32 * pass.index_count / 3
        );
    }
    encoder.copy_texture_to_buffer(
        color.as_image_copy(),
        TexelCopyBufferInfo {
            buffer: &readback,
            layout: TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(4 * WIDTH),
                rows_per_image: Some(HEIGHT),
            },
        },
        size,
    );
    queue.submit([encoder.finish()]);
    gpu::map_read(&device, &readback)
}

fn silhouette_stats(pixels: &[u8], slot: u32) -> (usize, u32, u32) {
    let bg = gpu::pixel(pixels, W, 0, 0);
    let mut count = 0usize;
    let mut min_y = H;
    let mut max_y = 0u32;
    for y in 0..H {
        for x in slot * (W / 3)..(slot + 1) * (W / 3) {
            if gpu::pixel(pixels, W, x, y) != bg {
                count += 1;
                min_y = min_y.min(y);
                max_y = max_y.max(y);
            }
        }
    }
    (count, min_y, max_y)
}

fn diff_slot_pixels(a: &[u8], b: &[u8], slot: u32) -> usize {
    let mut diff = 0usize;
    for y in 0..H {
        for x in slot * (W / 3)..(slot + 1) * (W / 3) {
            if gpu::pixel(a, W, x, y) != gpu::pixel(b, W, x, y) {
                diff += 1;
            }
        }
    }
    diff
}

#[test]
fn empaquetado_pelaje_conserva_capas_y_poses() {
    assert_eq!(size_of::<RabbitInstance>(), 48);
    for coat in 0..3u8 {
        // Las instancias originales (parte fraccionaria cero) mantienen pose adulto exacta.
        let base = pack_coat_pose(coat, 0., 0., 0., 0.);
        assert_eq!(base, f32::from(coat));
        // Combinaciones máximas no desbordan a la siguiente capa de pelaje.
        let full = pack_coat_pose(coat, 1., 1., 1., 1.);
        assert_eq!(full.floor() as u8, coat);
        let unpacked = ((full - full.floor()) * POSE_PACK_SCALE).round() as u32;
        assert_eq!(unpacked & 31, 31);
        assert_eq!((unpacked >> 5) & 31, 31);
        assert_eq!((unpacked >> 10) & 31, 31);
        assert_eq!((unpacked >> 15) & 7, 7);
    }
}

#[test]
#[ignore = "requiere GPU para comparar poses de reposo, salto, aterrizaje, pastoreo y golpe"]
fn poses_gpu_distinguen_reposo_salto_aterrizaje_pastoreo_y_golpe() {
    let idle = render_pose_row([0., 0., 0., 0.], 0., 0., 0., 0., 0., 1.7);
    let hop = render_pose_row([0.85, 2.4, 0., 0.], 0., 0., 0., 0., 0., 1.7);
    let jump_up = render_pose_row([0.95, 0., 0., 0.], 0.34, 0., 0., 0., 0., 1.7);
    let landing = render_pose_row([0., 0., 0., 0.], 0., 0., 0., 1., 0., 1.7);
    let graze_a = render_pose_row([0., 0., 1., 0.], 0., 1., 0., 0., 0., 1.7);
    let graze_b = render_pose_row([0., 0., -1., 0.], 0., 1., 0., 0., 0., 1.7);
    let strike = render_pose_row([0., 0., 0., 0.], 0., 0., 0.42, 0., 0., 1.7);

    for slot in 0..3 {
        let (_, idle_top, idle_bottom) = silhouette_stats(&idle, slot);
        let (_, hop_top, hop_bottom) = silhouette_stats(&hop, slot);
        let (_, land_top, land_bottom) = silhouette_stats(&landing, slot);
        let (_, graze_top, graze_bottom) = silhouette_stats(&graze_a, slot);

        assert!(
            diff_slot_pixels(&idle, &hop, slot) > 800,
            "slot {slot}: carrera a saltitos poco distinguible del reposo"
        );
        assert!(
            diff_slot_pixels(&idle, &jump_up, slot) > 800,
            "slot {slot}: salto real poco distinguible del reposo"
        );
        assert!(
            diff_slot_pixels(&idle, &landing, slot) > 800,
            "slot {slot}: aterrizaje poco distinguible del reposo"
        );
        assert!(
            diff_slot_pixels(&idle, &graze_a, slot) > 1200,
            "slot {slot}: pastoreo poco distinguible del reposo"
        );
        assert!(
            diff_slot_pixels(&graze_a, &graze_b, slot) > 120,
            "slot {slot}: masticación y cabeceo de pastoreo sin movimiento visible"
        );
        assert!(
            diff_slot_pixels(&idle, &strike, slot) > 1200,
            "slot {slot}: golpe defensivo poco distinguible del reposo"
        );
        assert!(
            diff_slot_pixels(&graze_a, &strike, slot) > 1500,
            "slot {slot}: golpe defensivo debe diferenciarse del pastoreo"
        );
        // En saltito se eleva respecto al suelo; en aterrizaje y pastoreo baja manteniendo los pies.
        assert!(hop_bottom + 4 < idle_bottom && hop_top < idle_top);
        assert!(
            land_top > idle_top + 4 && land_bottom.abs_diff(idle_bottom) <= 5,
            "slot {slot}: aterrizaje ({land_top}..{land_bottom}) vs reposo ({idle_top}..{idle_bottom})"
        );
        assert!(
            graze_top > idle_top + 15 && graze_bottom.abs_diff(idle_bottom) <= 5,
            "slot {slot}: pastoreo ({graze_top}..{graze_bottom}) vs reposo ({idle_top}..{idle_bottom})"
        );
    }
}

#[test]
#[ignore = "requiere GPU para comprobar escala juvenil (~0.6), proporciones y pies anclados"]
fn cria_gpu_escala_proporciones_y_pies_anclados() {
    // Cámara ortográfica a nivel (eye_y == target_y) para comprobar exactamente el plano y = 0.
    let adult = render_pose_row([0., 0., 0., 0.], 0., 0., 0., 0., 0., 0.48);
    let juvenile = render_pose_row([0., 0., 0., 0.], 0., 0., 0., 0., 1., 0.48);
    let bg = gpu::pixel(&juvenile, W, 0, 0);
    let mut juv_mean = [[0u64; 3]; 3];

    for slot in 0..3 {
        let (adult_px, adult_top, adult_bottom) = silhouette_stats(&adult, slot);
        let (juv_px, juv_top, juv_bottom) = silhouette_stats(&juvenile, slot);
        let adult_h = (adult_bottom - adult_top) as f32;
        let juv_h = (juv_bottom - juv_top) as f32;
        let ratio = juv_h / adult_h;
        assert!(
            juv_px > 1500 && juv_px * 100 < adult_px * 60,
            "slot {slot}: área juvenil {juv_px} frente a adulto {adult_px}"
        );
        assert!(
            (0.54..=0.68).contains(&ratio),
            "slot {slot}: razón de altura juvenil esperada ~0.6, obtenida {ratio:.3}"
        );
        assert!(
            juv_bottom.abs_diff(adult_bottom) <= 1,
            "slot {slot}: pies juveniles ({juv_bottom}) deben anclarse al suelo adulto ({adult_bottom})"
        );

        let mut count = 0u64;
        for y in 0..H {
            for x in slot * (W / 3)..(slot + 1) * (W / 3) {
                let p = gpu::pixel(&juvenile, W, x, y);
                if p != bg {
                    for (total, ch) in juv_mean[slot as usize].iter_mut().zip(p) {
                        *total += u64::from(ch);
                    }
                    count += 1;
                }
            }
        }
        for total in &mut juv_mean[slot as usize] {
            *total /= count;
        }
    }
    // Los tres pelajes siguen diferenciándose claramente en crías.
    assert!(juv_mean[0][0] > juv_mean[0][2] + 40);
    assert!(juv_mean[1][2] > juv_mean[1][0]);
    assert!(juv_mean[2][1] > juv_mean[0][1] + 20);
}

#[test]
fn pelajes_de_cazadores_con_cuatro_capas_distintas() {
    for pixels in [wolf::atlas(), lynx::atlas()] {
        let layers: std::collections::BTreeSet<_> = pixels
            .chunks_exact(vx_core::tex::mips::TILE_MIP_BYTES)
            .collect();
        assert_eq!(layers.len(), 4);
    }
}

#[test]
#[ignore = "requiere GPU para comprobar materiales y movimiento con la escala del juego"]
fn depredadores_gpu() {
    for (name, model) in [("lobo", AnimalModel::Wolf), ("lince", AnimalModel::Lynx)] {
        let draw = |motion, pose| render_batch(Some(model), motion, 0., pose, 1.5);
        let rest = draw([0.; 4], [0.; 4]);
        if let Some(dir) = gpu::artifact_dir() {
            gpu::guardar_bmp(&dir.join(format!("{name}.bmp")), &rest, W, H);
        }
        let recovered = draw([0.; 4], [0., 1., 0., 0.]);
        for slot in 0..3 {
            assert!(silhouette_stats(&rest, slot).0 > 1000);
            assert!(diff_slot_pixels(&rest, &recovered, slot) < 100);
        }
        for (motion, pose) in [
            ([1.3, 1., 0., 1.], [0.; 4]),
            ([1.1, 0.8, -1., 0.], [0.; 4]),
            ([0.7, 0.5, 1., 0.], [0.; 4]),
            ([0.; 4], [0., 0.45, 0., 0.]),
            ([0.; 4], [1., 0., 0., 0.]),
            ([0.; 4], [0., 0., 0., 1.]),
        ] {
            let moving = draw(motion, pose);
            for slot in 0..3 {
                assert!(
                    diff_slot_pixels(&rest, &moving, slot) > 100,
                    "{name} {motion:?} {pose:?}"
                );
            }
        }
    }
}

#[test]
#[ignore = "requiere GPU para comparar las siluetas de inspección y comida"]
fn depredadores_inspeccionan_con_la_cabeza_alta_gpu() {
    const SIDE: u32 = 384;
    const WIDTH: u32 = SIDE * 4;
    const EAT: u32 = 31 << 10;
    const LOOK: u32 = EAT | (1 << 23);
    let bg = Color {
        r: 0.88,
        g: 0.86,
        b: 0.8,
        a: 1.,
    };
    for (name, model, scale) in [
        ("lobo", AnimalModel::Wolf, 1.),
        ("lince", AnimalModel::Lynx, 0.70),
    ] {
        let pose = |x: f32, idle: f32, bits: u32| RabbitInstance {
            base_yaw: [x * scale, 0., 0., 0.85],
            motion: [0., 0., 0., idle],
            light_coat_pitch: [1., 0., bits as f32, 0.],
        };
        let views = [
            pose(-2.7, 0.38, 0),
            pose(-0.9, 0.38, LOOK),
            pose(0.9, 1.05, LOOK),
            pose(2.7, 0.38, EAT),
        ];
        let pixels = render_scene::<WIDTH, SIDE>(
            Some(model),
            &views,
            0.60 * scale + 0.7,
            0.60 * scale,
            0.90 * scale,
            bg,
        );
        if let Some(dir) = gpu::artifact_dir() {
            gpu::guardar_bmp(
                &dir.join(format!("{name}-gestos.bmp")),
                &pixels,
                WIDTH,
                SIDE,
            );
        }
        let background = gpu::pixel(&pixels, WIDTH, 0, 0);
        let sample = |slot: u32, x, y| gpu::pixel(&pixels, WIDTH, slot * SIDE + x, y);
        let top = |slot| {
            (0..SIDE)
                .find(|&y| (0..SIDE).any(|x| sample(slot, x, y) != background))
                .unwrap()
        };
        for slot in [1, 2] {
            assert!(
                top(slot) + 20 < top(3),
                "{name} baja la cabeza al inspeccionar"
            );
        }
        // El giro debe ser visible tanto frente al reposo como entre ambas fases.
        for slot in [0, 2] {
            let changed: usize = (0..SIDE)
                .map(|y| {
                    (0..SIDE)
                        .filter(|&x| sample(1, x, y) != sample(slot, x, y))
                        .count()
                })
                .sum();
            assert!(
                changed > 1000,
                "{name} sin movimiento durante la inspección"
            );
        }
    }
}

/// Usar la cámara y el shader de producción para comparar con las vistas de entidades/.
#[test]
#[ignore = "requiere GPU y exporta las dos láminas de cada especie"]
fn vistas_de_referencia_gpu() {
    const WIDTH: u32 = 1536;
    const HEIGHT: u32 = 704;
    let bg = Color {
        r: 0.88,
        g: 0.86,
        b: 0.8,
        a: 1.,
    };
    for (name, model, scale) in [
        ("lobo", AnimalModel::Wolf, 1.),
        ("lince", AnimalModel::Lynx, 0.70),
    ] {
        let pose = |x: f32, y: f32, yaw: f32, motion: [f32; 4], bits: u32| RabbitInstance {
            base_yaw: [x * scale, y * scale, 0., yaw],
            motion,
            light_coat_pitch: [1., 0., bits as f32, 0.],
        };
        let views = [
            pose(-2.67, 0.23, 0.94, [0.; 4], 0),
            pose(-0.65, 0.23, 0., [0.; 4], 0),
            pose(1.21, 0.23, std::f32::consts::FRAC_PI_2, [0.; 4], 0),
            pose(2.70, 0.23, 2.24, [0.; 4], 1 << 20),
            pose(-2.74, -1.45, 0.74, [1.52, 0.55, 0., 0.], 0),
            pose(-0.92, -1.30, 0.66, [0.3, 1., 1., 0.], 0),
            pose(0.92, -1.38, 0.69, [1.2, 0.86, -1., 0.], 0),
            pose(2.74, -1.34, 2.22, [0.; 4], 13),
        ];
        let pixels = render_scene::<WIDTH, HEIGHT>(Some(model), &views, 0.74, 0., 1.68 * scale, bg);
        let coats: [_; 4] = std::array::from_fn(|i| {
            pose((i as f32 - 1.5) * 1.46, 0., 0.98, [0.; 4], (i as u32) << 21)
        });
        let fur = render_scene::<WIDTH, 448>(
            Some(model),
            &coats,
            0.60 * scale + 0.72,
            0.60 * scale,
            0.85 * scale,
            bg,
        );
        for i in 0..4 {
            // Cada vista debe contener un animal con detalles de color.
            let mut colors = std::collections::BTreeSet::new();
            for y in 0..448 {
                for x in i * WIDTH / 4..(i + 1) * WIDTH / 4 {
                    colors.insert(gpu::pixel(&fur, WIDTH, x, y));
                }
            }
            assert!(colors.len() > 10, "{name} pelaje {i}");
        }
        if let Some(dir) = gpu::artifact_dir() {
            gpu::guardar_bmp(
                &dir.join(format!("{name}-vistas.bmp")),
                &pixels,
                WIDTH,
                HEIGHT,
            );
            gpu::guardar_bmp(&dir.join(format!("{name}-pelajes.bmp")), &fur, WIDTH, 448);
        }
    }
}
