//! Regresión de GPU: ambos lados, silueta real y profundidad de las zonas recortadas.
use super::*;
use crate::{
    origins::{Origins, ORIGIN_USAGE_TEST},
    test_gpu,
    texture::BlockAtlas,
    world_pipeline,
};
use std::collections::HashMap;
use vx_render::{Camera, MeshVertex, SectionKey};

#[test]
#[ignore = "requiere GPU: recarga de la capa alfa y primer submit posterior"]
fn la_recarga_de_la_variante_alfa_es_visible_sin_cambiar_la_malla() {
    let (device, queue) = test_gpu::device();
    let map = TileMap::new();
    let atlas = BlockAtlas::new(&device, &queue, &device.limits()).unwrap();
    upload(&queue, &atlas.texture, &map).unwrap();
    let world = world_pipeline::create(&device, test_gpu::TARGET_FORMAT, &atlas.layout);
    let (camera_buf, camera_bg) = world_pipeline::camera_bind_group(&device, &world.camera_layout);
    let mut origins = Origins::new(&device, &world.section_layout, ORIGIN_USAGE_TEST);
    let mut sections = HashMap::new();
    let key = SectionKey([-2, 1, -3]);
    let vertices =
        [[0, 0, 0], [1, 0, 1], [1, 1, 1], [0, 1, 0]].map(|p| MeshVertex::new(p, 6, foliage::LAYER));
    let layout = world.pipeline.get_bind_group_layout(1);
    crate::upload_section_gpu(
        &device,
        &queue,
        &mut origins,
        &mut sections,
        &layout,
        key,
        &vertices,
        &[0, 1, 2, 0, 2, 3],
    );
    let center = [-63.5, 32.5, -95.5];
    let eye = [-63.5, 32.5, -100.5];
    let camera = Camera {
        eye,
        view_proj: test_gpu::mul(
            test_gpu::ortho_rh(0.6, 0.1, 20.0),
            test_gpu::look_at_rh(eye, center, [0.0, 1.0, 0.0]),
        ),
    };
    let render = || {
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
            256,
            256,
        )
    };
    let before = render();
    let seed = crate::reload::layer_seed(&map, 18, 3).unwrap();
    let image = foliage::render_cutout_with_recipe_seed(seed);
    let chain = TileMips::from_base(&image).unwrap();
    let levels: [&[u8]; 6] = std::array::from_fn(|m| chain.level(m as u32));
    crate::reload::validate_layer(foliage::LAYER, 256, &levels).unwrap();
    let report = crate::reload::upload_layer(&queue, &atlas.texture, foliage::LAYER, &levels);
    assert_eq!((report.calls, report.bytes), (6, 5460));
    // Sin remallado ni espera intermedia: render() hace el primer submit tras las escrituras.
    let after = render();
    let diff = before
        .iter()
        .zip(&after)
        .map(|(a, b)| a.abs_diff(*b))
        .max()
        .unwrap();
    assert!(diff > 5, "la variante de la planta debe cambiar: {diff}");
    assert_eq!(sections.len(), 1);
    assert_eq!(sections[&key].index_count, 6);
    let sky = test_gpu::pixel(&after, 256, 0, 0);
    let holes = (24..232)
        .flat_map(|y| (24..232).map(move |x| (x, y)))
        .filter(|&(x, y)| test_gpu::pixel(&after, 256, x, y) == sky)
        .count();
    assert!(holes > 2000, "la variante debe seguir recortando el fondo");
    println!("[p9-foliage] primer submit: diferencia {diff} LSB, {holes} huecos, misma malla");
}

#[test]
#[ignore = "requiere GPU: ejecutar para Vulkan, DX12 y GL, en serie"]
fn plantas_recortadas_son_visibles_por_ambos_lados() {
    let (device, queue) = test_gpu::device();
    let map = TileMap::new();
    let atlas = BlockAtlas::new(&device, &queue, &device.limits()).unwrap();
    upload(&queue, &atlas.texture, &map).unwrap();
    let world = world_pipeline::create(&device, test_gpu::TARGET_FORMAT, &atlas.layout);
    let (camera_buf, camera_bg) = world_pipeline::camera_bind_group(&device, &world.camera_layout);
    let mut origins = Origins::new(&device, &world.section_layout, ORIGIN_USAGE_TEST);
    let key = SectionKey([-2, 1, -3]);
    let base = [-64.0, 32.0, -96.0];
    let vertices: Vec<_> = [
        [0, 0, 0],
        [1, 0, 1],
        [1, 1, 1],
        [0, 1, 0],
        [0, 0, 1],
        [1, 0, 0],
        [1, 1, 0],
        [0, 1, 1],
    ]
    .into_iter()
    .enumerate()
    .map(|(i, p)| MeshVertex::new(p, if i < 4 { 6 } else { 7 }, foliage::LAYER))
    .collect();
    let mut sections = HashMap::new();
    let layout = world.pipeline.get_bind_group_layout(1);
    crate::upload_section_gpu(
        &device,
        &queue,
        &mut origins,
        &mut sections,
        &layout,
        key,
        &vertices,
        &[0, 1, 2, 0, 2, 3, 4, 5, 6, 4, 6, 7],
    );
    let center = [base[0] + 0.5, base[1] + 0.5, base[2] + 0.5];
    for side in [-1.0, 1.0] {
        let eye = [center[0], center[1], center[2] + side * 5.0];
        let camera = Camera {
            eye,
            view_proj: test_gpu::mul(
                test_gpu::ortho_rh(0.6, 0.1, 20.0),
                test_gpu::look_at_rh(eye, center, [0.0, 1.0, 0.0]),
            ),
        };
        let scene = test_gpu::Scene {
            pipeline: &world.pipeline,
            camera_buf: &camera_buf,
            camera_bg: &camera_bg,
            blocks_bg: &atlas.bind_group,
            origins_bg: origins.bind_group(),
            sections: &sections,
        };
        let image = test_gpu::sin_errores_de_validacion(&device, || {
            test_gpu::render_pixels(&device, &queue, &scene, &camera, 256, 256)
        });
        let sky = test_gpu::pixel(&image, 256, 0, 0);
        let mut sky_inside = 0;
        let mut grass = 0;
        for y in 24..232 {
            for x in 24..232 {
                let p = test_gpu::pixel(&image, 256, x, y);
                if p == sky {
                    sky_inside += 1;
                } else {
                    grass += 1;
                    assert!(
                        p[1] > p[0] && p[1] > p[2],
                        "brizna verde, no fondo oscuro: {p:?}"
                    );
                }
            }
        }
        assert!(sky_inside > 2000, "el fondo debe verse entre las briznas");
        assert!(grass > 2000, "la planta debe ser visible por ambos lados");
        if let Some(dir) = test_gpu::artifact_dir() {
            test_gpu::guardar_bmp(
                &dir.join(format!("hierba-cruz-{side}.bmp")),
                &image,
                256,
                256,
            );
        }
        println!("[foliage] lado={side}: {grass} pixeles de planta, {sky_inside} de cielo dentro de su caja");
    }
    // Fondo rojo DETRÁS de la planta: un píxel recortado no debe escribir profundidad.
    // Se sube después de la planta para detectar también una oclusión indebida.
    let red: Vec<u8> = [220, 40, 40, 255].repeat(32 * 32);
    queue.write_texture(
        TexelCopyTextureInfo {
            texture: &atlas.texture,
            mip_level: 0,
            origin: Origin3d { x: 0, y: 0, z: 253 },
            aspect: TextureAspect::All,
        },
        &red,
        TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(128),
            rows_per_image: Some(32),
        },
        Extent3d {
            width: 32,
            height: 32,
            depth_or_array_layers: 1,
        },
    );
    let mut with_back = vertices;
    with_back
        .extend([[0, 0, 2], [1, 0, 2], [1, 1, 2], [0, 1, 2]].map(|p| MeshVertex::new(p, 4, 253)));
    crate::upload_section_gpu(
        &device,
        &queue,
        &mut origins,
        &mut sections,
        &layout,
        key,
        &with_back,
        &[0, 1, 2, 0, 2, 3, 4, 5, 6, 4, 6, 7, 8, 9, 10, 8, 10, 11],
    );
    let eye = [center[0], center[1], center[2] - 5.0];
    let camera = Camera {
        eye,
        view_proj: test_gpu::mul(
            test_gpu::ortho_rh(0.6, 0.1, 20.0),
            test_gpu::look_at_rh(eye, center, [0.0, 1.0, 0.0]),
        ),
    };
    let scene = test_gpu::Scene {
        pipeline: &world.pipeline,
        camera_buf: &camera_buf,
        camera_bg: &camera_bg,
        blocks_bg: &atlas.bind_group,
        origins_bg: origins.bind_group(),
        sections: &sections,
    };
    let image = test_gpu::render_pixels(&device, &queue, &scene, &camera, 256, 256);
    let mut red_count = 0;
    let mut green_count = 0;
    for y in 24..232 {
        for x in 24..232 {
            let p = test_gpu::pixel(&image, 256, x, y);
            if u16::from(p[0]) > u16::from(p[1]) * 2 {
                red_count += 1;
            }
            if p[1] > p[0] && p[1] > p[2] {
                green_count += 1;
            }
        }
    }
    assert!(
        red_count > 2000 && green_count > 2000,
        "el fondo rojo y las briznas deben verse: {red_count}/{green_count}"
    );
    if let Some(dir) = test_gpu::artifact_dir() {
        test_gpu::guardar_bmp(&dir.join("hierba-fondo.bmp"), &image, 256, 256);
    }
}
