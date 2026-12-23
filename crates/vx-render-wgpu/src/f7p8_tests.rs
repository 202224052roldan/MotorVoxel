//! Regresiones GPU opt-in de F7-P8: margen de niebla e integración por calidad.
//!
//! Son ignoradas por `cargo test --workspace` porque requieren un adaptador gráfico. Se
//! ejecutan explícitamente con Vulkan y GL y usan las mismas funciones offscreen que
//! las fixtures de evidencia y la producción.

use std::collections::HashMap;

use vx_render::atmosphere::AtmosphereConfig;
use vx_render::lights::{
    DynamicLight, LightId, LightKind, LightsConfig, GLOBAL_LIGHTS_BYTES, SECTION_UNIFORM_BYTES,
};
use vx_render::lit_vertex::{LitVertex, VertexLight};
use vx_render::{Camera, MeshVertex, SectionKey};
use wgpu::*;

use crate::lights::LightsRuntime;
use crate::offscreen::{render_lit_scene_with_lights_atmosphere, LitSection};
use crate::origins::{Origins, ORIGIN_USAGE};
use crate::GpuSection;
use crate::{test_gpu, texture_source::TextureSource};

const WIDTH: u32 = 64;
const HEIGHT: u32 = 64;

/// Distancia del borde geométrico para radio 6: 6 columnas × 32 bloques.
const EDGE_RADIUS6: f32 = 192.0;

/// Cámara ortográfica que mira de frente una pared situada en el borde del radio 6.
fn edge_camera() -> Camera {
    test_gpu::camera_ortografica(
        [16.0, 16.0, 0.0],
        [16.0, 16.0, -EDGE_RADIUS6],
        [0.0, 1.0, 0.0],
        20.0,
    )
}

/// Pared vertical de 32×32 en la sección [0, 0, -6] (z de mundo = -192).
fn edge_wall() -> (Vec<LitVertex>, Vec<u32>) {
    let light = VertexLight::new(15, 0, 3, 0).expect("luz de pared");
    let corners = [[0u16, 0, 0], [0, 32, 0], [32, 32, 0], [32, 0, 0]];
    let vertices = corners
        .into_iter()
        .map(|position| LitVertex::new(MeshVertex::new(position, 4, 0), light))
        .collect();
    (vertices, vec![0, 1, 2, 0, 2, 3])
}

fn max_delta(a: &[u8], b: &[u8]) -> u8 {
    a.chunks_exact(4)
        .zip(b.chunks_exact(4))
        .map(|(left, right)| {
            (0..3)
                .map(|index| left[index].abs_diff(right[index]))
                .max()
                .unwrap_or(0)
        })
        .max()
        .unwrap_or(0)
}

#[test]
#[ignore = "requiere GPU; ejecutar con WGPU_BACKEND=vulkan"]
fn p8_margen_cero_reproduce_p7_byte_a_byte() {
    // El margen apagado (0) no puede cambiar ni un byte la imagen de P7: es el
    // contrato de aditividad del opt-in. Se compara la configuración derivada del
    // radio (que ya trae el borde calculado pero el margen apagado) con la misma
    // configuración pasando explícitamente 0.
    let (vertices, indices) = edge_wall();
    let section = LitSection {
        key: SectionKey([0, 0, -6]),
        vertices: &vertices,
        indices: &indices,
    };
    let config = AtmosphereConfig::for_stream_radius(6).expect("radio válido");
    assert_eq!(config.fog_margin, 0.0, "el default es margen apagado");
    let explicit_zero = config.with_fog_margin(0.0).expect("margen cero válido");
    let render = |config: AtmosphereConfig| {
        render_lit_scene_with_lights_atmosphere(
            WIDTH,
            HEIGHT,
            &[section],
            edge_camera(),
            &TextureSource::Classic,
            &[],
            LightsConfig::default(),
            config,
        )
        .expect("render de la pared en el borde")
    };
    let default = render(config);
    let zero = render(explicit_zero);
    assert_eq!(max_delta(&default, &zero), 0, "margen 0 == P7");
}

#[test]
#[ignore = "requiere GPU; ejecutar con WGPU_BACKEND=vulkan"]
fn p8_el_margen_funde_el_borde_del_streaming_con_el_cielo() {
    // La pared está exactamente a la distancia del borde geométrico (radio 6). Sin
    // margen, la niebla deja pasar ~18 % de terreno y el corte se ve; con margen de
    // una columna (32 unidades) la rampa vale 1 en el borde y el píxel de pared es
    // el mismo color de cielo que el triángulo de fondo en ese píxel.
    let (vertices, indices) = edge_wall();
    let section = LitSection {
        key: SectionKey([0, 0, -6]),
        vertices: &vertices,
        indices: &indices,
    };
    let camera = edge_camera();
    let sky_only = render_lit_scene_with_lights_atmosphere(
        WIDTH,
        HEIGHT,
        &[],
        camera,
        &TextureSource::Classic,
        &[],
        LightsConfig::default(),
        AtmosphereConfig::for_stream_radius(6).expect("radio válido"),
    )
    .expect("cielo de control");
    let without_margin = render_lit_scene_with_lights_atmosphere(
        WIDTH,
        HEIGHT,
        &[section],
        camera,
        &TextureSource::Classic,
        &[],
        LightsConfig::default(),
        AtmosphereConfig::for_stream_radius(6).expect("radio válido"),
    )
    .expect("pared sin margen");
    let with_margin = render_lit_scene_with_lights_atmosphere(
        WIDTH,
        HEIGHT,
        &[section],
        camera,
        &TextureSource::Classic,
        &[],
        LightsConfig::default(),
        AtmosphereConfig::for_stream_radius(6)
            .expect("radio válido")
            .with_fog_margin(32.0)
            .expect("margen de una columna"),
    )
    .expect("pared con margen");

    let seam_without = max_delta(&without_margin, &sky_only);
    let seam_with = max_delta(&with_margin, &sky_only);
    println!("[p8] costura borde: sin margen {seam_without}, con margen {seam_with}");
    // La pared está a 192 con el k derivado del radio 6: la niebla deja pasar ~18 % y
    // la costura medida es 14 (la fixture de suelo de P7 midió 24 con su geometría).
    assert!(
        seam_without >= 8,
        "la fixture debe reproducir el corte sin margen: costura {seam_without}"
    );
    assert!(
        seam_with <= 2,
        "el margen debe fundir el borde con el cielo: costura {seam_with} (sin margen {seam_without})"
    );
    assert!(
        seam_with < seam_without,
        "el margen debe mejorar el corte: {seam_with} < {seam_without}"
    );
}

#[test]
#[ignore = "requiere GPU; ejecutar con WGPU_BACKEND=vulkan"]
fn p8_el_cambio_de_tier_en_caliente_se_aplica_al_runtime_de_luces() {
    // F7-P8: la degradación solo cambia un número del camino ya activo. Esta prueba
    // monta el runtime real de luces sobre un device de GPU y comprueba que bajar el
    // tier recorta los índices escritos por sección sin re-tocar geometría ni crear
    // otro camino, y que un tier inválido se rechaza conservando el vigente.
    let (device, queue) = test_gpu::device();
    let global_layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
        label: Some("p8-lights-global"),
        entries: &[BindGroupLayoutEntry {
            binding: 0,
            visibility: ShaderStages::FRAGMENT,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: std::num::NonZeroU64::new(GLOBAL_LIGHTS_BYTES as u64),
            },
            count: None,
        }],
    });
    let section_layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
        label: Some("p8-lights-section"),
        entries: &[BindGroupLayoutEntry {
            binding: 0,
            visibility: ShaderStages::VERTEX_FRAGMENT,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Uniform,
                has_dynamic_offset: true,
                min_binding_size: std::num::NonZeroU64::new(SECTION_UNIFORM_BYTES as u64),
            },
            count: None,
        }],
    });

    let mut runtime = LightsRuntime::new(
        &device,
        &global_layout,
        LightsConfig {
            per_section: 32,
            hysteresis: 0.2,
        },
    )
    .expect("runtime de luces");
    assert_eq!(runtime.selector_per_section(), 32);

    let mut origins = Origins::new_with_binding(
        &device,
        &section_layout,
        ORIGIN_USAGE,
        SECTION_UNIFORM_BYTES as u64,
    );
    let key = SectionKey([0, 0, 0]);
    let slot = origins.alloc(&device, &queue, &section_layout, key);
    origins.write(&queue, slot, [0.0, 0.0, 0.0, 1.0]);
    let vbuf = device.create_buffer(&BufferDescriptor {
        label: Some("p8-lights-vb"),
        size: 48,
        usage: BufferUsages::VERTEX,
        mapped_at_creation: false,
    });
    let ibuf = device.create_buffer(&BufferDescriptor {
        label: Some("p8-lights-ib"),
        size: 12,
        usage: BufferUsages::INDEX,
        mapped_at_creation: false,
    });
    let mut sections: HashMap<SectionKey, GpuSection> = HashMap::new();
    sections.insert(
        key,
        GpuSection {
            geometry: crate::Geometry::Dedicated {
                vertices: vbuf,
                indices: ibuf,
            },
            index_count: 3,
            directional_ranges: None,
            aabb_min: [0.0, 0.0, 0.0],
            aabb_max: [32.0, 32.0, 32.0],
            slot,
            lod_band: 0,
        },
    );
    let camera =
        test_gpu::camera_ortografica([16.0, 16.0, 80.0], [16.0, 16.0, 0.0], [0.0, 1.0, 0.0], 20.0);
    let lights: Vec<DynamicLight> = (0..12u32)
        .map(|index| {
            DynamicLight::new(
                LightId::new(1000 + index).expect("id"),
                LightKind::Stress,
                [16.0, 16.0, 16.0],
                40.0,
                [1.0, 0.7, 0.4],
                1.0,
            )
            .expect("luz válida")
        })
        .collect();
    runtime.set_lights(&lights).expect("luces del frame");
    let full = runtime
        .prepare(&queue, &origins, &sections, &camera)
        .expect("selección con tier 32");
    assert_eq!(full.section_refs, 12, "tier 32 selecciona las 12 luces");

    // Degradar a 4 recorta de inmediato: mismo runtime, misma geometría, menos índices.
    runtime.set_per_section(4).expect("tier 4");
    assert_eq!(runtime.selector_per_section(), 4);
    let degraded = runtime
        .prepare(&queue, &origins, &sections, &camera)
        .expect("selección con tier 4");
    assert_eq!(degraded.section_refs, 4, "tier 4 recorta a cuatro luces");

    // Un valor inválido se rechaza y conserva el tier vigente (no deja el camino roto).
    for invalid in [0u8, 33] {
        assert!(runtime.set_per_section(invalid).is_err(), "tier {invalid}");
        assert_eq!(runtime.selector_per_section(), 4);
    }

    // Recuperar sube otra vez, sin cambiar de pipeline ni de buffers.
    runtime.set_per_section(16).expect("tier 16");
    let recovered = runtime
        .prepare(&queue, &origins, &sections, &camera)
        .expect("selección con tier 16");
    assert_eq!(recovered.section_refs, 12, "tier 16 vuelve a las 12 luces");
}
