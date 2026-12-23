// Definición compartida entre la capa 2D (`clouds_layer.wgsl`) y el raymarch volumétrico
// (`clouds_volumetric.wgsl`): bindings del mapa de clima, UVs, `density_from` y fundido al
// horizonte. Así las nubes ocupan las mismas posiciones X/Z en todos los presets (ADR-010 §2.2).
struct Clouds {
    params: vec4<f32>,   // altura, radio, cobertura (0..1), opacidad
    offsets: vec4<f32>,  // desplazamiento de las dos lecturas en fracciones del periodo
    sun_step: vec4<f32>, // xy = paso hacia el sol (uv de la lectura 1); z = detalle (0/1)
    eye: vec4<f32>,      // ojo de la cámara: el grupo 0 no lo expone al vértice
    band: vec4<f32>,     // base_y, top_y, shape (0..1), overcast (0..1); [0;4] = legacy
    climate: vec4<f32>,  // high_y, high (0..1), storm (0..1), precipitation (0..1)
};
@group(1) @binding(0) var<uniform> clouds: Clouds;
@group(1) @binding(1) var weather_tex: texture_2d<f32>;
@group(1) @binding(2) var weather_smp: sampler;
@group(1) @binding(3) var front_map: texture_2d<f32>;

// Posición de mundo. Mover la cámara desplaza la ventana por texeles enteros,
// sin arrastrar el frente. El margen de medio texel evita repetir el borde.
fn regional_weather(xz: vec2<f32>) -> vec2<f32> {
    let step = clouds.sun_step.w;
    if step <= 0.0 {
        return vec2<f32>(clouds.params.z, clouds.band.w);
    }
    let size = vec2<f32>(textureDimensions(front_map, 0));
    let cell = xz / step - floor(clouds.eye.xz / step) + size * 0.5;
    let uv = clamp(cell, vec2<f32>(0.5), size - 0.5) / size;
    return textureSampleLevel(front_map, weather_smp, uv, 0.0).rg;
}

// Deben coincidir con `vx_render::clouds::{LAYER_PERIODS, LAYER_ROTATION}`.
const INV_PERIOD_1: f32 = 1.0 / 4096.0;
const INV_PERIOD_2: f32 = 1.0 / 2531.0;
const ROT_COS: f32 = 0.7986355;
const ROT_SIN: f32 = 0.601815;

// El viento mueve el dibujo: la posición en el mapa es la del mundo menos la deriva.
fn uv_layer_1(xz: vec2<f32>) -> vec2<f32> {
    return xz * INV_PERIOD_1 - clouds.offsets.xy;
}

fn uv_layer_2(xz: vec2<f32>) -> vec2<f32> {
    let rotated = vec2<f32>(xz.x * ROT_COS - xz.y * ROT_SIN, xz.x * ROT_SIN + xz.y * ROT_COS);
    return rotated * INV_PERIOD_2 - clouds.offsets.zw + vec2<f32>(0.37, 0.61);
}

// La cobertura fija el umbral; la rampa corta deja el interior de la nube opaco y el
// detalle erosiona los bordes. Misma función para 2D y volumétricas.
fn density_from(macro_coverage: f32, detail: f32, coverage: f32) -> f32 {
    let threshold = 1.0 - coverage;
    return smoothstep(threshold, threshold + 0.18, macro_coverage - (1.0 - detail) * 0.12);
}

// Fundido horizontal al horizonte con radio explícito (la capa lejana climática puede superar
// `clouds.params.y` cuando la banda sube por encima de y = 800).
fn cloud_horizon_haze_with_radius(world_xz: vec2<f32>, eye_xz: vec2<f32>, radius: f32) -> f32 {
    let safe_radius = max(radius, 1.0);
    let horizontal = length(world_xz - eye_xz);
    return smoothstep(0.2 * safe_radius, safe_radius, horizontal);
}

// Fundido horizontal al horizonte de la fase A (nunca `fog_factor_with_vertical`: el margen
// del streaming borraría las nubes altas).
fn cloud_horizon_haze(world_xz: vec2<f32>, eye_xz: vec2<f32>) -> f32 {
    return cloud_horizon_haze_with_radius(world_xz, eye_xz, clouds.params.y);
}

// Color lineal y opacidad de la capa 2D con radio explícito. Con `band.w == 0` y
// `climate.zw == 0` (legacy `[0; 4]`) reproduce bit a bit la ruta original.
fn shade_cloud_layer_with_radius(
    world: vec3<f32>,
    sky: vec3<f32>,
    density: f32,
    sun_density: f32,
    direct: f32,
    radius_in: f32,
) -> vec4<f32> {
    let eye = atmosphere_frame.eye.xyz;
    let radius = max(radius_in, 1.0);
    let horizontal = length(world.xz - eye.xz);
    let edge = 1.0 - smoothstep(0.7 * radius, radius, horizontal);
    let alpha = density * clouds.params.w * edge;
    if alpha < 0.002 {
        return vec4<f32>(0.0, 0.0, 0.0, 0.0);
    }

    // Desde abajo se ve la panza (más oscura cuanto más densa); desde arriba, la cima al sol.
    // Usa `world.y` (800 en capa 2D, `band_mid` en la continuación lejana del raymarch).
    let above = smoothstep(world.y - 6.0, world.y + 6.0, eye.y);
    let shade = mix(mix(1.0, 0.58, density), mix(0.85, 1.05, density), above);
    // Fase C: la luz directa de la hora (blanca de día; la luna, tenue y azulada, de noche).
    // El ambiente ya sigue al horizonte y al cenit de la hora.
    var sun_light = mix(vec3<f32>(1.0, 1.0, 1.0), atmosphere.sun_color.rgb, 0.25)
        * atmosphere.light_color.rgb;
    var ambient = mix(atmosphere.horizon_color.rgb, atmosphere.zenith_color.rgb, 0.45) * 0.75;
    let overcast = clamp(regional_weather(world.xz).y, 0.0, 1.0);
    let storm = clamp(clouds.climate.z, 0.0, 1.0);
    let precip = clamp(clouds.climate.w, 0.0, 1.0);
    let weather_gray = overcast > 0.001 || storm > 0.001 || precip > 0.001;
    var gray = 0.0;
    var belly_dim = 1.0;
    var silver_mask = 1.0;
    if weather_gray {
        gray = clamp(max(overcast, max(storm, precip * 0.75)), 0.0, 1.0);
        let sun_dim = mix(1.0, 0.40, overcast) * mix(1.0, 0.40, storm);
        sun_light = sun_light * sun_dim;
        let amb_luma = dot(ambient, vec3<f32>(0.2126, 0.7152, 0.0722));
        let amb_tint = mix(vec3<f32>(1.0), vec3<f32>(0.88, 0.91, 0.96), max(storm, precip * 0.6));
        ambient = mix(ambient, vec3<f32>(amb_luma) * amb_tint, gray * 0.80);
        belly_dim = mix(1.0, mix(0.68, 0.42, max(storm, precip * 0.7)), density * (1.0 - above));
        silver_mask = 1.0 - 0.80 * max(overcast, storm);
    }
    let haze = cloud_horizon_haze_with_radius(world.xz, eye.xz, radius);
    var color: vec3<f32>;
    // Lejanía: las nubes toman el color del horizonte (hereda el tinte del bioma).
    if clouds.sun_step.z > 0.5 {
        let view = safe_normalize(world - eye);
        let sun_dir = safe_normalize(atmosphere.light.xyz);
        let silver = pow(max(dot(view, sun_dir), 0.0), 8.0) * 0.30 * (1.0 - sun_density) * silver_mask;
        color = mix(ambient, sun_light * (1.0 + silver), clamp(direct * shade, 0.0, 1.0));
        if weather_gray {
            let col_luma = dot(color, vec3<f32>(0.2126, 0.7152, 0.0722));
            let col_tint = mix(vec3<f32>(1.0), vec3<f32>(0.88, 0.92, 0.97), storm);
            color = mix(color, vec3<f32>(col_luma) * col_tint, gray * 0.75) * belly_dim;
        }
        color = mix(color, sky, haze * 0.75);
    } else {
        // Bajo: sin halo plateado y fundido directo al horizonte (sin los `pow` del cielo).
        color = mix(ambient, sun_light, shade);
        if weather_gray {
            let col_luma = dot(color, vec3<f32>(0.2126, 0.7152, 0.0722));
            let col_tint = mix(vec3<f32>(1.0), vec3<f32>(0.88, 0.92, 0.97), storm);
            color = mix(color, vec3<f32>(col_luma) * col_tint, gray * 0.75) * belly_dim;
        }
        color = mix(color, atmosphere.horizon_color.rgb, haze * 0.75);
    }
    return vec4<f32>(color, alpha);
}

// Color lineal y opacidad de la capa 2D una vez leídas densidad y autosombra hacia el sol.
fn shade_cloud_layer(
    world: vec3<f32>,
    sky: vec3<f32>,
    density: f32,
    sun_density: f32,
    direct: f32,
) -> vec4<f32> {
    return shade_cloud_layer_with_radius(world, sky, density, sun_density, direct, clouds.params.y);
}
