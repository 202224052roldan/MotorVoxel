//! Pruebas de la textura de bloques: descriptores (sin GPU) y verificación en GPU.
//!
//! Las que necesitan GPU son manuales (#[ignore]) y usan el código de producción:
//! `BlockAtlas::new`, `upload_layers`, `world_pipeline::create` y `draw_world`.

#[path = "p7_tests.rs"]
mod p7_tests;

use super::{
    check_limits, sampler_descriptor, texture_descriptor, upload_layers, upload_plan,
    view_descriptor, BlockAtlas, UploadCall, BIND_GROUP_ENTRIES, TEXTURE_USAGE,
};
use crate::origins::{Origins, ORIGIN_USAGE_TEST};
use crate::test_gpu;
use crate::world_pipeline;
use std::collections::HashMap;
use vx_core::tex::mips::{self, TileMipImages};
use vx_core::tex::{TileMap, CAP, LAYERS, MIPS, TILE};
use vx_render::SectionKey;
use wgpu::*;

/// Genera las 19 cadenas con el mismo camino de P3 que usa el backend.
fn cadenas() -> TileMipImages {
    let map = TileMap::new();
    mips::render_all_mips_threads(&map, 3)
}

#[test]
fn el_descriptor_de_la_textura_es_el_aprobado() {
    let descriptor = texture_descriptor(TEXTURE_USAGE);
    assert_eq!(descriptor.size.width, TILE);
    assert_eq!(descriptor.size.height, TILE);
    assert_eq!(descriptor.size.depth_or_array_layers, u32::from(CAP));
    assert_eq!(descriptor.mip_level_count, MIPS);
    assert_eq!(descriptor.sample_count, 1);
    assert_eq!(descriptor.dimension, TextureDimension::D2);
    assert_eq!(descriptor.format, TextureFormat::Rgba8UnormSrgb);
    assert_eq!(
        descriptor.usage,
        TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST
    );
    assert!(descriptor.view_formats.is_empty());

    // Los números de la spec §2.1, sin duplicarlos en el código de producción.
    assert_eq!((TILE, CAP, MIPS), (32, 256, 6));
}

#[test]
fn la_vista_es_d2array_con_todas_las_capas_y_mips() {
    let view = view_descriptor();
    assert_eq!(view.dimension, Some(TextureViewDimension::D2Array));
    assert_eq!(view.base_mip_level, 0);
    assert_eq!(view.mip_level_count, None);
    assert_eq!(view.base_array_layer, 0);
    assert_eq!(view.array_layer_count, None);
    assert_eq!(view.aspect, TextureAspect::All);
}

#[test]
fn el_sampler_es_nearest_con_repeat_y_mips_lineales() {
    let sampler = sampler_descriptor();
    assert_eq!(sampler.address_mode_u, AddressMode::Repeat);
    assert_eq!(sampler.address_mode_v, AddressMode::Repeat);
    assert_eq!(sampler.address_mode_w, AddressMode::Repeat);
    assert_eq!(sampler.mag_filter, FilterMode::Nearest);
    assert_eq!(sampler.min_filter, FilterMode::Nearest);
    assert_eq!(sampler.mipmap_filter, MipmapFilterMode::Linear);
    assert_eq!(sampler.lod_min_clamp, 0.0);
    assert_eq!(sampler.lod_max_clamp, 4.0);
    assert_eq!(sampler.anisotropy_clamp, 1);
    assert_eq!(sampler.compare, None);
    assert_eq!(sampler.border_color, None);
}

#[test]
fn el_layout_del_grupo_2_es_textura_array_filtrable_y_sampler_filtering() {
    assert_eq!(BIND_GROUP_ENTRIES.len(), 2);

    let texture = BIND_GROUP_ENTRIES[0];
    assert_eq!(texture.binding, 0);
    assert_eq!(texture.visibility, ShaderStages::FRAGMENT);
    assert_eq!(
        texture.ty,
        BindingType::Texture {
            sample_type: TextureSampleType::Float { filterable: true },
            view_dimension: TextureViewDimension::D2Array,
            multisampled: false,
        }
    );
    assert!(texture.count.is_none());

    let sampler = BIND_GROUP_ENTRIES[1];
    assert_eq!(sampler.binding, 1);
    assert_eq!(sampler.visibility, ShaderStages::FRAGMENT);
    assert_eq!(
        sampler.ty,
        BindingType::Sampler(SamplerBindingType::Filtering)
    );
    assert!(sampler.count.is_none());
}

#[test]
fn todas_las_capas_llegan_con_sus_seis_niveles() {
    let images = cadenas();
    assert_eq!(images.len(), usize::from(LAYERS));
    let layers = usize::from(LAYERS);
    assert!(layers >= 19, "el catálogo no puede perder capas de F4");
    assert_eq!(images.byte_len(), mips::LAYERS_MIP_BYTES);
    assert_eq!(
        mips::LAYERS_MIP_BYTES,
        usize::from(LAYERS) * mips::TILE_MIP_BYTES
    );

    for (layer, chain) in images.layers() {
        assert_eq!(chain.byte_len(), mips::TILE_MIP_BYTES, "capa {layer}");
        assert_eq!(chain.byte_len(), 5_460);
        let mut offsets = Vec::new();
        for (mip, level) in chain.levels() {
            assert_eq!(level.len(), mips::level_len(mip));
            assert_eq!(mips::level_size(mip), TILE >> mip);
            offsets.push(mips::level_offset(mip));
        }
        assert_eq!(
            offsets,
            vec![0, 4096, 5120, 5376, 5440, 5456],
            "la cadena de P3 debe ir contigua y sin metadatos"
        );
    }
}

#[test]
fn el_plan_de_subida_cubre_todas_las_llamadas_con_dimensiones_correctas() {
    let images = cadenas();
    let plan = upload_plan(&images);
    assert_eq!(
        plan.len(),
        usize::from(LAYERS) * MIPS as usize,
        "cada capa x 6 mips"
    );
    assert_eq!(
        plan.iter().map(|call| call.len).sum::<usize>(),
        mips::LAYERS_MIP_BYTES,
        "bytes útiles de todas las cadenas"
    );

    // El nivel 0 mide 32x32 y el último 1x1 con 4 B; sin padding (write_texture).
    for call in &plan {
        let size = TILE >> call.mip;
        assert_eq!(call.size, size);
        assert_eq!(call.bytes_per_row, size * 4, "sin padding a 256");
        assert_eq!(call.rows_per_image, size);
        assert_eq!(call.offset, mips::level_offset(call.mip));
        assert_eq!(call.len, mips::level_len(call.mip));

        // El tramo del plan coincide con el nivel de la cadena de P3: el uploader no
        // reinterpreta offsets ni reordena niveles.
        let chain = images.layer(call.layer);
        assert_eq!(
            &chain.bytes()[call.offset..call.offset + call.len],
            chain.level(call.mip)
        );
    }

    // Último mip de 4 B y última capa activa (la última del catálogo).
    let last = plan.last().expect("hay plan");
    assert_eq!(
        (last.layer, last.mip, last.len, last.offset),
        (LAYERS - 1, 5, 4, 5_456)
    );

    // Primera llamada de la primera capa.
    let first = plan.first().expect("hay plan");
    assert_eq!((first.layer, first.mip, first.len), (0, 0, 4_096));
    assert_eq!(first.bytes_per_row, 128);

    // Cada capa usa exactamente el mismo plan de offsets (solo cambia origin.z).
    for layer in 0..LAYERS {
        let calls: Vec<&UploadCall> = plan.iter().filter(|c| c.layer == layer).collect();
        assert_eq!(calls.len(), 6);
        for (mip, call) in calls.iter().enumerate() {
            assert_eq!(call.mip, mip as u32);
        }
    }
}

#[test]
fn los_limites_insuficientes_devuelven_error_con_contexto() {
    let limits = Limits::default();
    assert!(
        check_limits(&limits).is_ok(),
        "los límites por defecto bastan"
    );
    assert_eq!(limits.max_texture_array_layers, u32::from(CAP));

    let sin_capas = Limits {
        max_texture_array_layers: u32::from(CAP) - 1,
        ..Limits::default()
    };
    let error = check_limits(&sin_capas).expect_err("faltan capas");
    let text = error.to_string();
    assert!(
        text.contains("capas"),
        "el error debe explicar qué falta: {text}"
    );
    assert!(
        text.contains("256"),
        "el error debe dar la capacidad pedida: {text}"
    );

    let sin_texeles = Limits {
        max_texture_dimension_2d: TILE - 1,
        ..Limits::default()
    };
    assert!(
        check_limits(&sin_texeles).is_err(),
        "faltan texeles en la base"
    );
}

// ------------------------------------------------------------------ pruebas de GPU

#[test]
#[ignore = "requiere GPU; WGPU_BACKEND=vulkan cargo test -p vx-render-wgpu -- --ignored --nocapture"]
fn la_textura_el_pipeline_y_el_pase_se_crean_sin_errores_de_validacion() {
    let (device, queue) = test_gpu::device();
    // Todo el camino de produccion (atlas, pipeline con el shader real, alta de una seccion
    // por upload_section_gpu y el pase) dentro del error scope de validacion.
    let atlas = test_gpu::sin_errores_de_validacion(&device, || {
        BlockAtlas::new(&device, &queue, &device.limits()).expect("atlas de bloques")
    });
    assert_eq!(atlas.size(), (TILE, TILE, u32::from(CAP)));
    // Todas las capas del catálogo x 6 mips (F4 eran 19 capas = 114 llamadas / 103 740 B).
    assert_eq!(
        atlas.stats.upload_calls,
        usize::from(LAYERS) * MIPS as usize
    );
    assert_eq!(atlas.stats.uploaded_bytes, mips::LAYERS_MIP_BYTES);
    assert_eq!(atlas.stats.capacity_bytes, 1_397_760);

    // El pipeline compila el world.wgsl de produccion y valida el layout del grupo 2.
    let world = test_gpu::sin_errores_de_validacion(&device, || {
        world_pipeline::create(&device, test_gpu::TARGET_FORMAT, &atlas.layout)
    });
    let (camera_buf, camera_bg) = world_pipeline::camera_bind_group(&device, &world.camera_layout);
    let mut origins = Origins::new(&device, &world.section_layout, ORIGIN_USAGE_TEST);

    // Alta de la seccion por el MISMO camino que upload_section (buffers, AABB, slot, origen).
    let key = SectionKey([0, 0, 0]);
    let (vertices, indices) = test_gpu::face_quad(vx_core::tex::FACE_POS_Z);
    let section_layout = world.pipeline.get_bind_group_layout(1);
    let mut sections = HashMap::new();
    crate::upload_section_gpu(
        &device,
        &queue,
        &mut origins,
        &mut sections,
        &section_layout,
        key,
        &vertices,
        &indices,
    );
    let (camera, _) = test_gpu::face_camera(vx_core::tex::FACE_POS_Z);

    let pixels = test_gpu::sin_errores_de_validacion(&device, || {
        test_gpu::render_pixels(
            &device,
            &queue,
            &test_gpu::Scene {
                pipeline: &world.pipeline,
                camera_buf: &camera_buf,
                camera_bg: &camera_bg,
                blocks_bg: &atlas.bind_group,
                origins_bg: origins.bind_group(),
                sections: &sections,
            },
            &camera,
            test_gpu::SMALL,
            test_gpu::SMALL,
        )
    });

    let center = test_gpu::rgb(test_gpu::pixel(&pixels, test_gpu::SMALL, 32, 32));
    let corner = test_gpu::rgb(test_gpu::pixel(&pixels, test_gpu::SMALL, 0, 0));
    assert_ne!(
        center, corner,
        "la sección debe cubrir el centro del target"
    );
    assert!(
        center.iter().all(|c| *c < 200),
        "piedra bajo la luz: {center:?}"
    );
}

#[test]
#[ignore = "requiere GPU; WGPU_BACKEND=vulkan cargo test -p vx-render-wgpu -- --ignored --nocapture"]
fn todas_las_capas_y_los_seis_mips_se_suben_byte_a_byte_en_la_gpu() {
    let (device, queue) = test_gpu::device();
    let images = cadenas();

    // Textura gemela del descriptor de producción, con COPY_SRC para el readback. El
    // camino de subida es exactamente `upload_layers`, el mismo que usa el backend.
    let texture =
        device.create_texture(&texture_descriptor(TEXTURE_USAGE | TextureUsages::COPY_SRC));
    let report = upload_layers(&queue, &texture, &images);
    assert_eq!(report.calls as usize, usize::from(LAYERS) * MIPS as usize);
    assert_eq!(report.bytes as usize, mips::LAYERS_MIP_BYTES);

    let plan = upload_plan(&images);
    // Cada región se copia con filas alineadas a 256 B (lo exige copy_texture_to_buffer).
    let region = |call: &UploadCall| u64::from(call.size) * u64::from(test_gpu::COPY_ALIGN);
    let layer_bytes: u64 = plan
        .iter()
        .filter(|call| call.layer == 0)
        .map(&region)
        .sum();
    let total = layer_bytes * u64::from(LAYERS);
    assert_eq!(total, layer_bytes * u64::from(LAYERS));

    let readback = device.create_buffer(&BufferDescriptor {
        label: Some("test-texture-readback"),
        size: total,
        usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });

    let mut encoder = device.create_command_encoder(&CommandEncoderDescriptor {
        label: Some("test-texture-copy"),
    });
    let mut offset_of_call = Vec::with_capacity(plan.len());
    let mut offset = 0u64;
    for call in &plan {
        offset_of_call.push(offset);
        encoder.copy_texture_to_buffer(
            TexelCopyTextureInfo {
                texture: &texture,
                mip_level: call.mip,
                origin: Origin3d {
                    x: 0,
                    y: 0,
                    z: u32::from(call.layer),
                },
                aspect: TextureAspect::All,
            },
            TexelCopyBufferInfo {
                buffer: &readback,
                layout: TexelCopyBufferLayout {
                    offset,
                    bytes_per_row: Some(test_gpu::COPY_ALIGN),
                    rows_per_image: Some(call.size),
                },
            },
            Extent3d {
                width: call.size,
                height: call.size,
                depth_or_array_layers: 1,
            },
        );
        offset += region(call);
    }
    let started = std::time::Instant::now();
    queue.submit([encoder.finish()]);
    let gpu = test_gpu::map_read(&device, &readback);
    if let Some(dir) = test_gpu::artifact_dir() {
        // Readback completo de la GPU, revisable fuera del diff.
        let _ = std::fs::write(dir.join("p4-subida-readback.bin"), &gpu);
        let mut manifest = String::from(
            "capa mip lado bytes_per_row rows_per_image origen_z offset_buffer len_bytes\n",
        );
        for (call, offset) in plan.iter().zip(offset_of_call.iter()) {
            manifest.push_str(&format!(
                "{} {} {} {} {} {} {} {}\n",
                call.layer,
                call.mip,
                call.size,
                call.bytes_per_row,
                call.rows_per_image,
                call.layer,
                offset,
                call.len
            ));
        }
        manifest.push_str(&format!(
            "total_bytes_gpu={} total_bytes_utiles={}\n",
            total, report.bytes
        ));
        let _ = std::fs::write(dir.join("p4-subida-manifiesto.txt"), manifest);
    }
    // Tiempo de transferencia COMPLETADA: incluye la espera explícita de la prueba.
    println!(
        "[p4] subida completada (114 copias + espera): {:.2} ms",
        started.elapsed().as_secs_f32() * 1000.0
    );
    assert_eq!(gpu.len() as u64, total);

    let mut checked_rows = 0usize;
    for (call, offset) in plan.iter().zip(offset_of_call.iter()) {
        let chain = images.layer(call.layer);
        let expected = chain.level(call.mip);
        let width = (call.size * 4) as usize;
        for row in 0..call.size as usize {
            let gpu_row = *offset as usize + row * test_gpu::COPY_ALIGN as usize;
            assert_eq!(
                &gpu[gpu_row..gpu_row + width],
                &expected[row * width..(row + 1) * width],
                "capa {} mip {} fila {row}",
                call.layer,
                call.mip
            );
            checked_rows += 1;
        }
    }
    assert_eq!(
        checked_rows,
        usize::from(LAYERS) * (32 + 16 + 8 + 4 + 2 + 1)
    );

    // Último mip (4 B) y última capa activa: se comprueban de forma explícita.
    let last = plan.last().expect("hay plan");
    assert_eq!((last.layer, last.mip, last.len), (LAYERS - 1, 5, 4));
    let last_offset = (*offset_of_call.last().expect("hay offset")) as usize;
    assert_eq!(
        &gpu[last_offset..last_offset + 4],
        images.layer(LAYERS - 1).level(5),
        "el mip 1x1 de la última capa del catálogo debe ser el mismo byte a byte"
    );
}

#[test]
#[ignore = "requiere GPU; WGPU_BACKEND=vulkan cargo test -p vx-render-wgpu -- --ignored --nocapture"]
fn piedra_en_las_seis_caras_con_la_capa_0() {
    let (device, queue) = test_gpu::device();
    let images = cadenas();
    let stone = images.layer(0).level(0);

    let atlas = BlockAtlas::new(&device, &queue, &device.limits()).expect("atlas");
    let world = world_pipeline::create(&device, test_gpu::TARGET_FORMAT, &atlas.layout);
    let (camera_buf, camera_bg) = world_pipeline::camera_bind_group(&device, &world.camera_layout);
    let mut origins = Origins::new(&device, &world.section_layout, ORIGIN_USAGE_TEST);

    let key = SectionKey([0, 0, 0]);
    let section_layout = world.pipeline.get_bind_group_layout(1);

    let normales = [
        vx_core::tex::FACE_POS_X,
        vx_core::tex::FACE_NEG_X,
        vx_core::tex::FACE_POS_Y,
        vx_core::tex::FACE_NEG_Y,
        vx_core::tex::FACE_POS_Z,
        vx_core::tex::FACE_NEG_Z,
    ];
    for normal in normales {
        let (vertices, indices) = test_gpu::face_quad(normal);
        let mut sections = HashMap::new();
        crate::upload_section_gpu(
            &device,
            &queue,
            &mut origins,
            &mut sections,
            &section_layout,
            key,
            &vertices,
            &indices,
        );
        let (camera, look) = test_gpu::face_camera(normal);

        let pixels = test_gpu::sin_errores_de_validacion(&device, || {
            test_gpu::render_pixels(
                &device,
                &queue,
                &test_gpu::Scene {
                    pipeline: &world.pipeline,
                    camera_buf: &camera_buf,
                    camera_bg: &camera_bg,
                    blocks_bg: &atlas.bind_group,
                    origins_bg: origins.bind_group(),
                    sections: &sections,
                },
                &camera,
                test_gpu::SMALL,
                test_gpu::SMALL,
            )
        });

        let center = test_gpu::rgb(test_gpu::pixel(&pixels, test_gpu::SMALL, 32, 32));
        let sky = test_gpu::rgb(test_gpu::pixel(&pixels, test_gpu::SMALL, 0, 0));
        if let Some(dir) = test_gpu::artifact_dir() {
            test_gpu::guardar_bmp(
                &dir.join(format!("p4-cara-{normal}.bmp")),
                &pixels,
                test_gpu::SMALL,
                test_gpu::SMALL,
            );
        }
        assert_ne!(
            center, sky,
            "la cara {normal} debe estar cubierta por el quad, no por el cielo"
        );

        // UV de P4 (spec §6.2) en el centro del quad, aproximada en el píxel central.
        let (u, v) = uv_p4(normal, look);
        let shade = spec_shade_p6(normal);
        let mut best = u8::MAX;
        for dy in -1..=1i32 {
            for dx in -1..=1i32 {
                let ix = texel_index(u) + dx;
                let iy = texel_index(v) + dy;
                let expected = texel_srgb(stone, ix, iy, shade);
                best = best.min(test_gpu::diff(center, expected));
            }
        }
        assert!(
            best <= 8,
            "cara {normal}: el color {center:?} no coincide con la capa 0 (piedra), diferencia mínima {best}"
        );
    }
}

#[test]
#[ignore = "requiere GPU; ejecutar con --ignored --nocapture --test-threads=1"]
fn los_16_materiales_muestrean_su_capa_en_las_seis_caras() {
    let (device, queue) = test_gpu::device();
    let map = TileMap::new();
    let images = cadenas();
    let atlas = BlockAtlas::new(&device, &queue, &device.limits()).expect("atlas");
    let world = world_pipeline::create(&device, test_gpu::TARGET_FORMAT, &atlas.layout);
    let (camera_buf, camera_bg) = world_pipeline::camera_bind_group(&device, &world.camera_layout);
    let mut origins = Origins::new(&device, &world.section_layout, ORIGIN_USAGE_TEST);
    let layout = world.pipeline.get_bind_group_layout(1);
    let mut sections = HashMap::new();
    let side_top_bottom = [
        [0, 0, 0],
        [1, 1, 1],
        [3, 2, 1],
        [4, 4, 4],
        [5, 5, 5],
        [7, 6, 6],
        [8, 8, 8],
        [9, 9, 9],
        [10, 10, 10],
        [11, 11, 11],
        [12, 12, 12],
        [13, 13, 13],
        [14, 14, 14],
        [15, 15, 15],
        [17, 16, 16],
        [18, 18, 18],
    ];
    let width = test_gpu::SMALL * 16;
    let height = test_gpu::SMALL * 6;
    let mut gallery = vec![0u8; (width * height * 4) as usize];
    for normal in 0..6 {
        let (camera, look) = test_gpu::face_camera(normal);
        for block in 1..=16u16 {
            // Los 16 materiales de §2.5, con estado 0 (F13-P5).
            let id = vx_core::block_id(block as u8, 0);
            let layer = map.try_layer(id, normal).expect("material del catálogo");
            let kind = match normal {
                2 => 1,
                3 => 2,
                _ => 0,
            };
            let expected_layer = side_top_bottom[block as usize - 1][kind];
            assert_eq!(layer, expected_layer);
            let (mut vertices, indices) = test_gpu::face_quad(normal);
            for vertex in &mut vertices {
                *vertex = vx_render::MeshVertex::new(vertex.pos, normal, layer);
            }
            assert_eq!(bytemuck::cast_slice::<_, u8>(&vertices).len(), 32);
            crate::upload_section_gpu(
                &device,
                &queue,
                &mut origins,
                &mut sections,
                &layout,
                SectionKey([0, 0, 0]),
                &vertices,
                &indices,
            );
            let pixels = test_gpu::sin_errores_de_validacion(&device, || {
                test_gpu::render_pixels(
                    &device,
                    &queue,
                    &test_gpu::Scene {
                        pipeline: &world.pipeline,
                        camera_buf: &camera_buf,
                        camera_bg: &camera_bg,
                        blocks_bg: &atlas.bind_group,
                        origins_bg: origins.bind_group(),
                        sections: &sections,
                    },
                    &camera,
                    test_gpu::SMALL,
                    test_gpu::SMALL,
                )
            });
            // Cámara ortográfica: ejes de pantalla según la vista de cada cara.
            // Se contrastan 25 texeles distribuidos, no solo un color medio.
            let (right, up) = match normal {
                0 => ([0.0, 0.0, -1.0], [0.0, 1.0, 0.0]),
                1 => ([0.0, 0.0, 1.0], [0.0, 1.0, 0.0]),
                2 => ([-1.0, 0.0, 0.0], [0.0, 0.0, 1.0]),
                3 => ([1.0, 0.0, 0.0], [0.0, 0.0, 1.0]),
                4 => ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0]),
                _ => ([-1.0, 0.0, 0.0], [0.0, 1.0, 0.0]),
            };
            for y in [16, 24, 32, 40, 48] {
                for x in [16, 24, 32, 40, 48] {
                    let dx = (x as f32 + 0.5) * 1.5 / test_gpu::SMALL as f32 - 0.75;
                    let dy = 0.75 - (y as f32 + 0.5) * 1.5 / test_gpu::SMALL as f32;
                    let p =
                        std::array::from_fn(|axis| look[axis] + right[axis] * dx + up[axis] * dy);
                    let (u, v) = uv_p4(normal, p);
                    let expected = texel_srgb(
                        images.layer(expected_layer).level(0),
                        texel_index(u),
                        texel_index(v),
                        spec_shade_p6(normal),
                    );
                    let actual = test_gpu::rgb(test_gpu::pixel(&pixels, test_gpu::SMALL, x, y));
                    assert!(test_gpu::diff(actual, expected) <= 2,
                        "bloque {block}, cara {normal}, capa {layer}, píxel ({x},{y}): {actual:?} != {expected:?}");
                }
            }
            for y in 0..test_gpu::SMALL {
                let src = (y * test_gpu::SMALL * 4) as usize;
                let dst = (((u32::from(normal) * test_gpu::SMALL + y) * width
                    + u32::from(block - 1) * test_gpu::SMALL)
                    * 4) as usize;
                gallery[dst..dst + (test_gpu::SMALL * 4) as usize]
                    .copy_from_slice(&pixels[src..src + (test_gpu::SMALL * 4) as usize]);
            }
        }
    }
    if let Some(dir) = test_gpu::artifact_dir() {
        test_gpu::guardar_bmp(&dir.join("p5-catalogo-16x6.bmp"), &gallery, width, height);
    }
    // Los mismos 16 materiales juntos en un mundo de prueba: 4x4 cubos separados,
    // con geometría opaca explícita incluso para agua/vidrio (sin adelantar F5/F6).
    let mut vertices = Vec::new();
    let mut indices = Vec::new();
    for block in 1..=16u16 {
        let offset = [((block - 1) % 4) * 2, 0, ((block - 1) / 4) * 2];
        for normal in 0..6 {
            let (face, face_indices) = test_gpu::face_quad(normal);
            let base = vertices.len() as u32;
            // Material de §2.5 con estado 0 (F13-P5).
            let id = vx_core::block_id(block as u8, 0);
            let layer = map.try_layer(id, normal).expect("material del catálogo");
            for vertex in face {
                let pos = std::array::from_fn(|axis| vertex.pos[axis] + offset[axis]);
                vertices.push(vx_render::MeshVertex::new(pos, normal, layer));
            }
            indices.extend(face_indices.into_iter().map(|index| base + index));
        }
    }
    assert_eq!(vertices.len() * vx_render::MeshVertex::SIZE, 16 * 6 * 32);
    crate::upload_section_gpu(
        &device,
        &queue,
        &mut origins,
        &mut sections,
        &layout,
        SectionKey([0, 0, 0]),
        &vertices,
        &indices,
    );
    let camera =
        test_gpu::camera_ortografica([10.0, 12.0, 16.0], [3.5, 0.5, 3.5], [0.0, 1.0, 0.0], 5.5);
    let scene = test_gpu::Scene {
        pipeline: &world.pipeline,
        camera_buf: &camera_buf,
        camera_bg: &camera_bg,
        blocks_bg: &atlas.bind_group,
        origins_bg: origins.bind_group(),
        sections: &sections,
    };
    let pixels = test_gpu::sin_errores_de_validacion(&device, || {
        test_gpu::render_pixels(&device, &queue, &scene, &camera, 512, 512)
    });
    let sky = test_gpu::rgb(test_gpu::pixel(&pixels, 512, 0, 0));
    for block in 0..16 {
        let top = [
            (block % 4) as f32 * 2.0 + 0.5,
            1.0,
            (block / 4) as f32 * 2.0 + 0.5,
            1.0,
        ];
        let clip: [f32; 4] = std::array::from_fn(|row| {
            (0..4)
                .map(|col| camera.view_proj[col][row] * top[col])
                .sum()
        });
        let x = ((clip[0] / clip[3] + 1.0) * 256.0) as u32;
        let y = ((1.0 - clip[1] / clip[3]) * 256.0) as u32;
        assert_ne!(
            test_gpu::rgb(test_gpu::pixel(&pixels, 512, x, y)),
            sky,
            "el bloque {} debe verse en la galería",
            block + 1
        );
    }
    if let Some(dir) = test_gpu::artifact_dir() {
        test_gpu::guardar_bmp(&dir.join("p5-mundo-16-materiales.bmp"), &pixels, 512, 512);
    }
    println!("[p5] 16 materiales x 6 caras: 2400 muestras coinciden con las 19 capas CPU; 8 B/vértice, 32 B/quad");
}

/// UV que produce el vertex shader para una normal (spec §6.2).
fn uv_p4(normal: u8, p: [f32; 3]) -> (f32, f32) {
    match normal {
        vx_core::tex::FACE_POS_X | vx_core::tex::FACE_NEG_X => (p[2], -p[1]),
        vx_core::tex::FACE_POS_Y | vx_core::tex::FACE_NEG_Y => (p[0], p[2]),
        _ => (p[0], -p[1]),
    }
}

/// Índice de texel que elige el sampler con Repeat (filtro Nearest).
fn texel_index(u: f32) -> i32 {
    ((u * TILE as f32).floor() as i32).rem_euclid(TILE as i32)
}

/// Multiplicadores lineales de la spec §6.3, tabla que implementa F4-P6.
///
/// Antes de P6 estas pruebas usaban la tabla de F3 (+Y 1.00, -Y 0.35, +X 0.86,
/// +Z 0.82, -Z/-X 0.66). El cambio es intencionado: P6 completa §6.3 y este valor
/// esperado debe seguir a la spec, no a la tabla anterior.
fn spec_shade_p6(normal: u8) -> f32 {
    match normal {
        vx_core::tex::FACE_POS_Y => 1.00,
        vx_core::tex::FACE_NEG_Y => 0.42,
        vx_core::tex::FACE_POS_X => 0.86,
        vx_core::tex::FACE_NEG_X => 0.70,
        vx_core::tex::FACE_POS_Z => 0.80,
        _ => 0.64,
    }
}

/// Color sRGB esperado de un texel de la cadena de P3 con el sombreado aplicado en lineal.
fn texel_srgb(level0: &[u8], ix: i32, iy: i32, shade: f32) -> [u8; 3] {
    let x = ix.rem_euclid(TILE as i32) as usize;
    let y = iy.rem_euclid(TILE as i32) as usize;
    let index = (y * TILE as usize + x) * 4;
    [
        test_gpu::srgb_encode(test_gpu::srgb_decode(level0[index]) * shade),
        test_gpu::srgb_encode(test_gpu::srgb_decode(level0[index + 1]) * shade),
        test_gpu::srgb_encode(test_gpu::srgb_decode(level0[index + 2]) * shade),
    ]
}
