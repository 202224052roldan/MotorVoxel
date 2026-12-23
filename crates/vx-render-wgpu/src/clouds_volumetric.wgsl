// Raymarch volumétrico de nubes a 1/4 de resolución por eje (ADR-010, pasos B4 y B5).
//
// Se concatena detrás de `atmosphere_common.wgsl`, `quality.wgsl` (o fallback de `ign_dither`
// y `sky_base`) y `clouds_common.wgsl`. Escribe `(scatter.rgb, transmittance)` en `Rgba16Float`.
// - Banda: y = 600..780; forma 2D desde la misma `density_from` que la fase A.
// - Canal B estirado del mapa de clima: estratos, cúmulos y torres.
// - Patrón Bayer 2×2 sobre la rejilla de historia a 1/2 resolución (960×540 en 1080p): cada
//   frame actualiza 1 de los 4 sub-texeles y en 4 frames cubre la rejilla completa.
// - Corte con el terreno: bloque 2×2 de profundidad del sub-texel activo (muestra más cercana)
//   → `t_scene` en Z estándar o invertida según `atmosphere_frame.viewport.w`.
// - Lejanía: pasado `CLOUD_D_MAX` (3200 bloques por defecto, `--cloud-dmax`) entra la capa 2D a `CLOUD_BAND_MID`
//   (y = 690, centro de la banda) detrás de la banda, pesada por la transmitancia restante y con
//   contacto suave contra el terreno lejano, para que desde encima de y = 800 no quede una línea
//   flotando sobre las cumbres del horizonte.

struct VolumetricParams {
    dims: vec4<f32>,  // low_w, low_h, full_w, full_h
    steps: vec4<u32>, // primary_steps, light_steps, use_erosion (0|1), frame_index
};
@group(2) @binding(0) var<uniform> vol: VolumetricParams;
@group(2) @binding(1) var shape_tex: texture_3d<f32>;
@group(2) @binding(2) var erosion_tex: texture_3d<f32>;
@group(2) @binding(3) var volume_smp: sampler;
@group(2) @binding(4) var depth_tex: texture_depth_2d;

// Deben coincidir con `vx_render::clouds::volumetric`.
const CLOUD_BAND_MIN: f32 = 600.0;
const CLOUD_BAND_MAX: f32 = 780.0;
const CLOUD_BAND_MID: f32 = 690.0;
const CLOUD_BAND_HEIGHT: f32 = 180.0;
const CLOUD_FAR_DEPTH_FADE: f32 = 90.0;
// Distancia máxima de raymarch en bloques. `override`: el juego la fija al crear el pipeline
// (`--cloud-dmax`, calibración de B6); por defecto, `vx_render::clouds::volumetric::CLOUD_D_MAX`.
override CLOUD_D_MAX: f32 = 3200.0;
// Fundido cruzado banda → capa lejana (fracciones de `CLOUD_D_MAX`, como en la CPU).
fn cloud_fade_start() -> f32 {
    return CLOUD_D_MAX * 0.75;
}
fn cloud_far_full() -> f32 {
    return CLOUD_D_MAX * 1.05;
}
const CLOUD_DENSITY_SCALE: f32 = 0.055;
const HG_G1: f32 = 0.8;
const HG_G2: f32 = -0.3;
const HG_BLEND: f32 = 0.65;
const FOUR_PI: f32 = 12.5663706;
// Periodos submúltiplos enteros de LAYER_PERIODS[0] = 4096 (4096/512 = 8, 4096/128 = 32):
// el desplazamiento por viento envuelve sin saltos con `AddressMode::Repeat`.
const INV_SHAPE_XZ: f32 = 1.0 / 512.0;
const INV_SHAPE_Y: f32 = 1.0 / 256.0;
const SHAPE_WIND_MULT: f32 = 8.0;
const INV_EROSION_SCALE: f32 = 1.0 / 128.0;
const EROSION_WIND_MULT: f32 = 32.0;
// Escalas más amplias para el modo climático (submúltiplos enteros de 4096: 4 y 16, cero saltos
// al envolver `offsets.xy`) que generan siluetas más grandes y coherentes sin pasos extra.
const WEATHER_INV_SHAPE_XZ: f32 = 1.0 / 1024.0;
const WEATHER_SHAPE_WIND_MULT: f32 = 4.0;
const WEATHER_INV_EROSION_SCALE: f32 = 1.0 / 256.0;
const WEATHER_EROSION_WIND_MULT: f32 = 16.0;

fn band_active() -> bool {
    return clouds.band.y > clouds.band.x + 1.0;
}

fn band_min() -> f32 {
    return select(CLOUD_BAND_MIN, clouds.band.x, band_active());
}

fn band_max() -> f32 {
    return select(CLOUD_BAND_MAX, clouds.band.y, band_active());
}

fn band_height() -> f32 {
    return max(band_max() - band_min(), 1.0);
}

fn band_mid() -> f32 {
    if !band_active() {
        return CLOUD_BAND_MID;
    }
    let mass_frac = mix(0.42, 0.52, clamp(clouds.band.z, 0.0, 1.0));
    return mix(clouds.band.x, clouds.band.y, mass_frac);
}

fn high_active() -> bool {
    return clouds.climate.x > 0.0 && clouds.climate.y > 0.001;
}

fn weather_cluster_mix(shape: f32) -> f32 {
    return mix(0.45, 0.18, smoothstep(0.0, 0.70, shape));
}

fn weather_density_from(macro_coverage: f32, detail: f32, shape: f32, local: vec2<f32>) -> f32 {
    let overcast = local.y;
    let threshold = 1.0 - clamp(local.x, 0.0, 1.0);
    let detail_cut = mix(0.05, 0.11, shape) * (1.0 - 0.55 * overcast);
    let width = mix(0.24, 0.18, shape);
    return smoothstep(threshold, threshold + width, macro_coverage - (1.0 - detail) * detail_cut);
}

fn weather_band_envelope(h: f32, base_2d: f32, macro_cov: f32, s1_b: f32, shape: f32) -> f32 {
    let base_soft = mix(0.14, 0.08, shape);
    let base = smoothstep(0.0, base_soft, h);
    let dome = clamp(base_2d * 0.70 + s1_b * 0.35, 0.0, 1.0);
    let top_hi_flat = mix(0.88, 0.94, shape);
    let top_hi_dome = mix(0.48, 0.98, dome);
    let dome_weight = smoothstep(0.18, 0.75, shape) * (1.0 - smoothstep(0.78, 1.0, shape) * 0.25);
    let top_hi = mix(top_hi_flat, top_hi_dome, dome_weight);
    let top_lo = top_hi * mix(0.62, 0.52, dome_weight);
    let top = 1.0 - smoothstep(top_lo, top_hi, h);
    let layer_env = clamp(base * top, 0.0, 1.0) * base_2d;

    let cb_weight = smoothstep(0.72, 1.0, shape);
    if cb_weight > 0.001 {
        // Cumulonimbo: base oscura ancha, columna convectiva estrecha y yunque superior.
        let storm_core = smoothstep(0.30, 0.72, s1_b * 0.55 + macro_cov * 0.45);
        let base_sheet = (1.0 - smoothstep(0.14, 0.34, h)) * base_2d;
        let tower_gate = smoothstep(0.24, 0.60, base_2d) * mix(0.32, 1.0, storm_core);
        let tower_body = smoothstep(0.06, 0.20, h) * (1.0 - smoothstep(0.84, 0.99, h))
            * base_2d * mix(0.22, 1.0, tower_gate);
        let anvil_zone = smoothstep(0.66, 0.80, h) * (1.0 - smoothstep(0.90, 1.0, h));
        let anvil_spread = smoothstep(0.10, 0.42, base_2d) * anvil_zone
            * mix(0.45, 0.95, storm_core);
        let cb_env = max(max(base_sheet, tower_body), anvil_spread) * smoothstep(0.0, 0.07, h);
        return mix(layer_env, cb_env, cb_weight);
    }
    return layer_env;
}

fn density_scale_for(b_active: bool, b_height: f32, overcast: f32, storm: f32, precip: f32) -> f32 {
    if !b_active {
        return CLOUD_DENSITY_SCALE;
    }
    let size_norm = clamp((b_height / CLOUD_BAND_HEIGHT - 1.0) / 1.8, 0.0, 1.0);
    return CLOUD_DENSITY_SCALE
        * mix(1.0, 0.72, size_norm)
        * (1.0 + 0.30 * overcast + 0.45 * storm + 0.18 * precip);
}

fn remap_clamped(value: f32, old_lo: f32, old_hi: f32, new_lo: f32, new_hi: f32) -> f32 {
    let span = old_hi - old_lo;
    if abs(span) < 1.0e-6 {
        return new_lo;
    }
    return clamp(new_lo + (value - old_lo) / span * (new_hi - new_lo), 0.0, 1.0);
}

fn height_profile(h: f32, cloud_type: f32) -> f32 {
    let t = clamp(cloud_type, 0.0, 1.0);
    let base = smoothstep(0.0, 0.12, h);
    let top_hi = 0.35 + 0.65 * t;
    let top_lo = top_hi * 0.62;
    let top = 1.0 - smoothstep(top_lo, top_hi, h);
    return clamp(base * top, 0.0, 1.0);
}

fn hg_phase(cos_theta: f32, g: f32) -> f32 {
    let g2 = g * g;
    let denom = max(1.0 + g2 - 2.0 * g * clamp(cos_theta, -1.0, 1.0), 1.0e-4);
    return (1.0 - g2) / (FOUR_PI * denom * sqrt(denom));
}

fn dual_hg(cos_theta: f32, g1: f32, g2: f32) -> f32 {
    let forward = hg_phase(cos_theta, g1);
    let back = hg_phase(cos_theta, g2);
    return FOUR_PI * (HG_BLEND * forward + (1.0 - HG_BLEND) * back);
}

fn two_octave_scatter(tau_sun: f32, cos_theta: f32) -> f32 {
    let tau = max(tau_sun, 0.0);
    let oct0 = exp(-tau) * dual_hg(cos_theta, HG_G1, HG_G2);
    let oct1 = 0.5 * exp(-tau * 0.25) * dual_hg(cos_theta, HG_G1 * 0.5, HG_G2 * 0.5);
    return oct0 + oct1;
}

// Envolvente macro 2D (barata, sin leer texturas 3D) para salto de espacio vacío.
fn macro_envelope(
    p: vec3<f32>,
    b_active: bool,
    b_min: f32,
    b_height: f32,
    shape: f32,
    overcast: f32,
) -> vec2<f32> {
    let h = clamp((p.y - b_min) / b_height, 0.0, 1.0);
    if !b_active {
        let s1 = textureSampleLevel(weather_tex, weather_smp, uv_layer_1(p.xz), 0.0);
        let s2 = textureSampleLevel(weather_tex, weather_smp, uv_layer_2(p.xz), 0.0);
        let macro_cov = s1.r * 0.78 + s2.r * 0.22;
        let detail = s1.g * 0.55 + s2.g * 0.45;
        let base_2d = density_from(macro_cov, detail, regional_weather(p.xz).x);
        if base_2d <= 0.001 {
            return vec2<f32>(0.0, h);
        }
        let cloud_type = s1.b * 0.78 + s2.b * 0.22;
        return vec2<f32>(base_2d * height_profile(h, cloud_type), h);
    }
    let macro_lod = mix(0.8, 0.25, shape);
    let s1 = textureSampleLevel(weather_tex, weather_smp, uv_layer_1(p.xz), macro_lod);
    let s2 = textureSampleLevel(weather_tex, weather_smp, uv_layer_2(p.xz), macro_lod * 0.75);
    let base_mix = s1.r * 0.72 + s2.r * 0.28;
    let broad_mix = s1.b * 0.55 + s1.r * 0.45;
    let macro_cov = mix(base_mix, broad_mix, weather_cluster_mix(shape));
    let detail = s1.g * 0.55 + s2.g * 0.45;
    let base_2d = weather_density_from(macro_cov, detail, shape, regional_weather(p.xz));
    if base_2d <= 0.001 {
        return vec2<f32>(0.0, h);
    }
    return vec2<f32>(weather_band_envelope(h, base_2d, macro_cov, s1.b, shape), h);
}

fn sample_cloud_density(
    p: vec3<f32>,
    envelope: f32,
    h: f32,
    with_erosion: bool,
    b_active: bool,
    b_min: f32,
    b_height: f32,
    shape_type: f32,
) -> f32 {
    if envelope <= 0.001 {
        return 0.0;
    }
    let inv_shape_xz = select(INV_SHAPE_XZ, WEATHER_INV_SHAPE_XZ, b_active);
    let shape_wind = select(SHAPE_WIND_MULT, WEATHER_SHAPE_WIND_MULT, b_active);
    let inv_shape_y = select(INV_SHAPE_Y, 1.0 / max(b_height * 0.85, 256.0), b_active);
    let shape_uvw = vec3<f32>(
        p.x * inv_shape_xz - clouds.offsets.x * shape_wind,
        (p.y - b_min) * inv_shape_y,
        p.z * inv_shape_xz - clouds.offsets.y * shape_wind,
    );
    let shape = textureSampleLevel(shape_tex, volume_smp, shape_uvw, 0.0);
    let low_fbm = shape.g * 0.625 + shape.b * 0.25 + shape.a * 0.125;
    let shape_carve = select(0.35, mix(0.20, 0.38, shape_type), b_active);
    let base_shape = remap_clamped(shape.r, (1.0 - low_fbm) * shape_carve, 1.0, 0.0, 1.0);
    var d = remap_clamped(base_shape, 1.0 - envelope, 1.0, 0.0, 1.0) * envelope;
    if with_erosion && d > 0.001 {
        let inv_erosion = select(INV_EROSION_SCALE, WEATHER_INV_EROSION_SCALE, b_active);
        let erosion_wind = select(EROSION_WIND_MULT, WEATHER_EROSION_WIND_MULT, b_active);
        let erosion_uvw = vec3<f32>(
            p.x * inv_erosion - clouds.offsets.x * erosion_wind,
            (p.y - b_min) * inv_erosion,
            p.z * inv_erosion - clouds.offsets.y * erosion_wind,
        );
        let erosion = textureSampleLevel(erosion_tex, volume_smp, erosion_uvw, 0.0).a;
        let erosion_h = select(clamp(h * 5.0, 0.0, 1.0), clamp(h * 4.0, 0.0, 1.0), b_active);
        let erosion_mod = mix(1.0 - erosion, erosion, erosion_h);
        let erosion_strength = select(0.25, mix(0.16, 0.30, shape_type), b_active);
        d = remap_clamped(d, erosion_mod * erosion_strength, 1.0, 0.0, 1.0);
    }
    return d * clouds.params.w;
}

fn march_sun_optical_depth(
    p: vec3<f32>,
    sun_dir: vec3<f32>,
    light_steps: u32,
    b_active: bool,
    b_min: f32,
    b_max: f32,
    b_height: f32,
    shape: f32,
    overcast: f32,
    density_scale: f32,
    thick: bool,
) -> f32 {
    var tau = 0.0;
    let size_norm = clamp((b_height / CLOUD_BAND_HEIGHT - 1.0) / 1.8, 0.0, 1.0);
    var l_step = select(12.0, 12.0 * mix(1.0, 2.0, size_norm), b_active);
    var l_t = l_step * 0.5;
    // En lluvia espesa se conservan los dos pasos cercanos y se agrupa cada par
    // lejano con el peso de las dos muestras. El límite es uniforme para todo el pase.
    let count = select(light_steps, 1u + light_steps / 2u, thick);
    for (var i: u32 = 0u; i < count; i = i + 1u) {
        var sp = p + sun_dir * l_t;
        var weight = l_step;
        var scale = 1.65;
        if thick && i >= 2u {
            // El centroide conserva la integral lineal. Si la segunda muestra
            // sale de la banda, la primera mantiene su posición y peso.
            let next_y = sp.y + sun_dir.y * l_step;
            let inside = next_y >= b_min && next_y <= b_max;
            sp += sun_dir * select(0.0, l_step * (1.65 / 2.65), inside);
            weight = select(l_step, l_step * 2.65, inside);
            scale = 1.65 * 1.65;
        }
        if sp.y > b_max || sp.y < b_min {
            break;
        }
        let env = macro_envelope(sp, b_active, b_min, b_height, shape, overcast);
        if env.x > 0.001 {
            let d = sample_cloud_density(sp, env.x, env.y, false, b_active, b_min, b_height, shape);
            tau = tau + d * density_scale * weight;
        }
        l_t = l_t + weight;
        l_step = l_step * scale;
    }
    return tau;
}

fn eval_far_layer(
    world: vec3<f32>,
    sky: vec3<f32>,
    t_plane: f32,
    b_active: bool,
    shape: f32,
    overcast: f32,
    far_radius: f32,
) -> vec4<f32> {
    let local = regional_weather(world.xz);
    let lod = clamp(log2(max(t_plane / 600.0, 1.0)), 0.0, 4.0);
    let uv1 = uv_layer_1(world.xz);
    let s1 = textureSampleLevel(weather_tex, weather_smp, uv1, lod);
    let s2 = textureSampleLevel(weather_tex, weather_smp, uv_layer_2(world.xz), lod);
    let toward_sun = textureSampleLevel(weather_tex, weather_smp, uv1 + clouds.sun_step.xy, lod);
    if !b_active {
        let macro_cov = s1.r * 0.78 + s2.r * 0.22;
        let detail = s1.g * 0.55 + s2.g * 0.45;
        let sun_density = density_from(toward_sun.r, toward_sun.g, local.x);
        let direct = exp2(-sun_density * 1.6);
        let density = density_from(macro_cov, detail, local.x);
        return shade_cloud_layer(world, sky, density, sun_density, direct);
    }
    let cluster = weather_cluster_mix(shape);
    let macro_cov = mix(s1.r * 0.72 + s2.r * 0.28, s1.b * 0.55 + s1.r * 0.45, cluster);
    let detail = s1.g * 0.55 + s2.g * 0.45;
    let sun_cov = mix(toward_sun.r, toward_sun.b * 0.55 + toward_sun.r * 0.45, cluster);
    let sun_density = weather_density_from(sun_cov, toward_sun.g, shape, local);
    let direct = exp2(-sun_density * 1.6);
    let density = weather_density_from(macro_cov, detail, shape, local);
    return shade_cloud_layer_with_radius(world, sky, density, sun_density, direct, far_radius);
}

// Capa alta económica proyectada en plano (altoestratos ~Y3384, cirros ~Y8384): dos lecturas
// del mapa de clima, estiramiento anisotrópico de envoltura entera (cero saltos por viento) y
// atenuación propia independiente de `clouds.params.y`.
fn eval_high_layer(eye: vec3<f32>, dir: vec3<f32>, t_high: f32, t_scene: f32, sky: vec3<f32>) -> vec4<f32> {
    let high_y = clouds.climate.x;
    let intensity = clamp(clouds.climate.y, 0.0, 1.0);
    let overcast = clamp(clouds.band.w, 0.0, 1.0);
    let storm = clamp(clouds.climate.z, 0.0, 1.0);
    let depth_fade = smoothstep(0.0, CLOUD_FAR_DEPTH_FADE, t_scene - t_high);
    let grazing_fade = smoothstep(0.01, 0.09, abs(dir.y));
    let weight = depth_fade * grazing_fade * intensity;
    if weight <= 0.001 {
        return vec4<f32>(0.0, 0.0, 0.0, 0.0);
    }

    let world = eye + dir * t_high;
    let lod = clamp(log2(max(t_high / 3000.0, 1.0)), 0.0, 2.2);
    let cirrus_mix = smoothstep(4500.0, 7000.0, high_y);

    // Cintas altas de varios kilómetros, con un ligero rizo transversal. Se
    // estira el espacio antes de sumar el viento para que su vuelta sea continua.
    let uv1 = uv_layer_1(world.xz * mix(0.65, 0.19, cirrus_mix));
    let s1 = textureSampleLevel(weather_tex, weather_smp, uv1, lod);
    let stretch = mix(vec2<f32>(0.85, 1.2), vec2<f32>(0.075, 0.85), cirrus_mix);
    let cirrus_uv = uv_layer_2(world.xz * stretch)
        + vec2<f32>(s1.b - 0.5, s1.g - 0.5) * 0.075;
    let s2 = textureSampleLevel(weather_tex, weather_smp, cirrus_uv, max(lod - 0.5, 0.0));

    // Altoestratos: velo amplio translúcido. Cirros: filamentos fibrosos estirados.
    let veil_field = s1.r * 0.45 + s1.b * 0.35 + s2.r * 0.20;
    let veil_lo = mix(0.62, 0.18, intensity);
    let veil = smoothstep(veil_lo, veil_lo + 0.34, veil_field) * 0.62;
    let streak_field = s1.r * 0.32 + s2.r * 0.46 + s2.g * 0.22;
    let streak_lo = mix(0.67, 0.40, intensity);
    let streaks = smoothstep(streak_lo, streak_lo + 0.29, streak_field) * 0.59;
    let alpha = mix(veil, streaks, cirrus_mix) * weight;
    if alpha < 0.002 {
        return vec4<f32>(0.0, 0.0, 0.0, 0.0);
    }

    let sun_dir = safe_normalize(atmosphere.light.xyz);
    let cos_theta = dot(dir, sun_dir);
    let sun_light = mix(vec3<f32>(1.0, 1.0, 1.0), atmosphere.sun_color.rgb, 0.35)
        * atmosphere.light_color.rgb * atmosphere.zenith_color.w;
    let ambient = mix(atmosphere.horizon_color.rgb, atmosphere.zenith_color.rgb, 0.50) * 0.85;
    let halo_pow = mix(6.0, 12.0, cirrus_mix);
    let halo_amp = mix(0.32, 0.22, cirrus_mix) * (1.0 - 0.65 * storm);
    let halo = pow(max(cos_theta, 1.0e-4), halo_pow) * halo_amp;
    let overcast_dim = mix(1.0, 0.52, max(overcast, storm));
    var rgb = mix(ambient, sun_light * (1.05 + halo), mix(0.72, 0.88, cirrus_mix)) * overcast_dim;
    let horizon_mix = 1.0 - smoothstep(0.02, 0.30, abs(dir.y));
    rgb = mix(rgb, sky, horizon_mix * 0.72);
    return vec4<f32>(rgb, clamp(alpha, 0.0, 1.0));
}

// Sub-texel 2×2 (orden Bayer) dentro de la rejilla de historia a 1/2 resolución que actualiza
// el raymarch en `frame_index` (coincide con `vx_render::clouds::volumetric::bayer_subpixel`).
fn bayer_subpixel(frame_index: u32) -> vec2<i32> {
    switch frame_index & 3u {
        case 0u: { return vec2<i32>(0, 0); }
        case 1u: { return vec2<i32>(1, 1); }
        case 2u: { return vec2<i32>(1, 0); }
        default: { return vec2<i32>(0, 1); }
    }
}

// Profundidad más cercana en el bloque 2×2 de resolución completa que cubre el sub-texel de
// historia `half_px`: evita contaminar terreno cercano con nubes traseras y deja al filtro
// bilateral de `clouds_composite.wgsl` llevar las nubes hasta el borde exacto del cielo.
fn block_nearest_depth(half_px: vec2<i32>, full_i: vec2<i32>, reversed: bool) -> f32 {
    let max_coord = full_i - vec2<i32>(1, 1);
    let base_px = half_px * 2;
    var best = select(1.0, 0.0, reversed);
    for (var oy: i32 = 0; oy < 2; oy = oy + 1) {
        for (var ox: i32 = 0; ox < 2; ox = ox + 1) {
            let coord = clamp(base_px + vec2<i32>(ox, oy), vec2<i32>(0, 0), max_coord);
            let d = textureLoad(depth_tex, coord, 0);
            if reversed {
                best = max(best, d);
            } else {
                best = min(best, d);
            }
        }
    }
    return best;
}

@vertex
fn vs_volumetric(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    var positions = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(3.0, -1.0),
        vec2<f32>(-1.0, 3.0),
    );
    return vec4<f32>(positions[index], 0.0, 1.0);
}

@fragment
fn fs_volumetric(@builtin(position) pixel: vec4<f32>) -> @location(0) vec4<f32> {
    let has_low = max(clouds.params.z, clouds.eye.w) > 0.001 && clouds.params.w > 0.001;
    let has_high = high_active();
    if !has_low && !has_high {
        return vec4<f32>(0.0, 0.0, 0.0, 1.0);
    }

    let b_active = band_active();
    let b_min = band_min();
    let b_max = band_max();
    let b_height = band_height();
    let b_mid = band_mid();
    let shape = clamp(clouds.band.z, 0.0, 1.0);
    let overcast = clamp(clouds.band.w, 0.0, 1.0);
    let storm = clamp(clouds.climate.z, 0.0, 1.0);
    let precip = clamp(clouds.climate.w, 0.0, 1.0);
    let weather_gray = overcast > 0.001 || storm > 0.001 || precip > 0.001;
    let eff_radius = select(
        max(clouds.params.y, 1.0),
        max(clouds.params.y, CLOUD_D_MAX * 2.2),
        b_active && clouds.params.y > 0.0,
    );

    // Coordenada en el viewport completo alineada con el centro del sub-texel Bayer 2×2 activo.
    let full_f = max(vol.dims.zw, vec2<f32>(1.0, 1.0));
    let full_i = vec2<i32>(full_f);
    let half_i = (full_i + vec2<i32>(1, 1)) / vec2<i32>(2, 2);
    let low_px = vec2<i32>(floor(pixel.xy));
    let half_px = min(low_px * vec2<i32>(2, 2) + bayer_subpixel(vol.steps.w), half_i - vec2<i32>(1, 1));
    let uv = (vec2<f32>(half_px) + vec2<f32>(0.5, 0.5)) / vec2<f32>(half_i);
    let full_pixel = vec4<f32>(uv * full_f, 0.0, 1.0);
    let eye = atmosphere_frame.eye.xyz;
    let dir = view_direction(full_pixel);
    let ndc = pixel_ndc(full_pixel);

    let reversed = atmosphere_frame.viewport.w > 0.5;
    let nearest_depth = block_nearest_depth(half_px, full_i, reversed);
    var t_scene = 1.0e9;
    let is_sky = select(nearest_depth >= 1.0 - 1.0e-6, nearest_depth <= 1.0e-7, reversed);
    if !is_sky {
        let clip = atmosphere_frame.inv_view_proj * vec4<f32>(ndc, nearest_depth, 1.0);
        if abs(clip.w) > 1.0e-6 {
            let world = clip.xyz / clip.w;
            t_scene = max(dot(world - eye, dir), 0.0);
        }
    }

    let max_march = min(CLOUD_D_MAX, t_scene);
    var t_start = 0.0;
    var t_end = 0.0;
    if has_low {
        if abs(dir.y) < 1.0e-6 {
            if eye.y >= b_min && eye.y <= b_max {
                t_start = 0.0;
                t_end = max_march;
            }
        } else {
            let t0 = (b_min - eye.y) / dir.y;
            let t1 = (b_max - eye.y) / dir.y;
            t_start = max(min(t0, t1), 0.0);
            t_end = min(max(t0, t1), max_march);
        }
    }

    let sky = sky_base(dir);
    var scatter = vec3<f32>(0.0, 0.0, 0.0);
    var transmittance = 1.0;

    if has_low && t_end - t_start > 0.01 {
        let primary_steps = max(vol.steps.x, 1u);
        let light_steps = vol.steps.y;
        let with_erosion = vol.steps.z != 0u;
        let base_step = (t_end - t_start) / f32(primary_steps);
        // Jitter con `ign_dither` sobre la rejilla 1/2 rotado por índice de frame (periodo de 64).
        let frame_offset = f32(vol.steps.w & 63u);
        let ign_pos = vec2<f32>(half_px) + vec2<f32>(0.5, 0.5)
            + vec2<f32>(5.588238, 5.588238) * frame_offset;
        let jitter = volumetric_ign(ign_pos) + 0.5;
        let density_scale = density_scale_for(b_active, b_height, overcast, storm, precip);

        // Fase C: la luz dominante y su color (el sol de día, la luna de noche).
        let sun_dir = safe_normalize(atmosphere.light.xyz);
        let cos_theta = dot(dir, sun_dir);
        // C6: `zenith_color.w` rebaja la luz de la luna (de día vale 1 y no cambia nada).
        var sun_light = mix(vec3<f32>(1.0, 1.0, 1.0), atmosphere.sun_color.rgb, 0.25)
            * atmosphere.light_color.rgb * atmosphere.zenith_color.w;
        var ambient = mix(atmosphere.horizon_color.rgb, atmosphere.zenith_color.rgb, 0.45) * 0.75;
        var cloud_gray = 0.0;
        var base_shade = 0.45;
        var top_shade = 1.05;
        if weather_gray {
            cloud_gray = clamp(max(overcast, max(storm, precip * 0.8)), 0.0, 1.0);
            sun_light = sun_light * mix(1.0, 0.38, overcast) * mix(1.0, 0.35, storm);
            let amb_luma = dot(ambient, vec3<f32>(0.2126, 0.7152, 0.0722));
            let amb_tint = mix(vec3<f32>(1.0), vec3<f32>(0.88, 0.91, 0.96), max(storm, precip * 0.6));
            ambient = mix(ambient, vec3<f32>(amb_luma) * amb_tint, cloud_gray * 0.80);
            base_shade = mix(0.45, 0.24, max(overcast * 0.55, storm * 0.95));
            top_shade = mix(1.05, 0.82, max(overcast * 0.35, storm * 0.55));
        }

        var t = t_start + jitter * base_step;
        var coarse = false;
        var empty_streak = 0u;
        let max_iters = primary_steps + 16u;
        for (var iter: u32 = 0u; iter < max_iters; iter = iter + 1u) {
            if t >= t_end || transmittance < 0.01 {
                break;
            }
            let p = eye + dir * t;
            let env = macro_envelope(p, b_active, b_min, b_height, shape, overcast);
            if env.x <= 0.001 {
                empty_streak = empty_streak + 1u;
                if empty_streak >= 2u {
                    coarse = true;
                }
                t = t + select(base_step, base_step * 2.0, coarse);
                continue;
            }
            if coarse {
                // Retrocede un paso fino al entrar en la nube para no cortar el borde.
                t = max(t - base_step, t_start);
                coarse = false;
                empty_streak = 0u;
                continue;
            }
            empty_streak = 0u;

            let vol_fade = 1.0 - smoothstep(cloud_fade_start(), CLOUD_D_MAX, t);
            let d = sample_cloud_density(p, env.x, env.y, with_erosion, b_active, b_min, b_height, shape) * vol_fade;
            let dt = min(base_step, t_end - t);
            if d > 0.001 {
                let tau_sun = march_sun_optical_depth(
                    p,
                    sun_dir,
                    light_steps,
                    b_active,
                    b_min,
                    b_max,
                    b_height,
                    shape,
                    overcast,
                    density_scale,
                    b_active && b_height >= 900.0 && max(precip, storm) >= 0.3,
                );
                let sun_energy_raw = two_octave_scatter(tau_sun, cos_theta);
                var sun_energy = sun_energy_raw;
                var vert_shade = mix(base_shade, top_shade, env.y);
                if weather_gray {
                    let tau_pos = max(tau_sun, 0.0);
                    let diffuse_scatter = 0.5 * exp(-tau_pos * 0.25) + 0.35 * exp(-tau_pos * 0.85);
                    sun_energy = mix(sun_energy_raw, diffuse_scatter, max(overcast * 0.75, storm * 0.90));
                    vert_shade = vert_shade * (1.0 - precip * 0.28 * (1.0 - smoothstep(0.0, 0.45, env.y)));
                }
                var luminance = sun_light * sun_energy + ambient * vert_shade;
                if weather_gray {
                    let lum_y = dot(luminance, vec3<f32>(0.2126, 0.7152, 0.0722));
                    let slate = vec3<f32>(lum_y) * vec3<f32>(0.90, 0.93, 0.98);
                    luminance = mix(luminance, slate, storm * 0.50);
                }
                let haze = cloud_horizon_haze_with_radius(p.xz, eye.xz, eff_radius);
                luminance = mix(luminance, sky, haze * 0.75);

                let sigma = d * density_scale;
                let step_t = exp(-sigma * dt);
                scatter = scatter + transmittance * luminance * (1.0 - step_t);
                transmittance = transmittance * step_t;
            }
            t = t + base_step;
        }
    }

    // Capa 2D lejana a `band_mid()` (y = 690 en legacy) detrás de la banda desde `CLOUD_D_MAX`.
    if has_low && abs(dir.y) > 1.0e-4 && transmittance > 0.005 {
        let t_plane = (b_mid - eye.y) / dir.y;
        if t_plane > cloud_fade_start() && t_plane < t_scene {
            let depth_fade = smoothstep(0.0, CLOUD_FAR_DEPTH_FADE, t_scene - t_plane);
            let grazing_fade = smoothstep(0.0, 0.025, abs(dir.y));
            let far_weight = smoothstep(cloud_fade_start(), cloud_far_full(), t_plane)
                * depth_fade
                * grazing_fade;
            if far_weight > 0.001 {
                let far_world = eye + dir * t_plane;
                let far_cloud = eval_far_layer(far_world, sky, t_plane, b_active, shape, overcast, eff_radius);
                // Fundido extra al cielo hacia el borde para evitar escalones sin niebla (--fog-off).
                let far_haze = cloud_horizon_haze_with_radius(far_world.xz, eye.xz, eff_radius);
                let far_rgb = mix(far_cloud.rgb, sky, far_haze * 0.25);
                let far_alpha = far_cloud.a * far_weight;
                scatter = scatter + transmittance * (far_rgb * far_alpha);
                transmittance = transmittance * (1.0 - far_alpha);
            }
        }
    }

    // Capa alta proyectada (altoestratos/cirros); se compone delante si la cámara la supera.
    if has_high && abs(dir.y) > 1.0e-4 {
        let high_in_front = eye.y > clouds.climate.x;
        if high_in_front || transmittance > 0.005 {
            let t_high = (clouds.climate.x - eye.y) / dir.y;
            if t_high > 0.01 && t_high < t_scene {
                let high_cloud = eval_high_layer(eye, dir, t_high, t_scene, sky);
                if high_cloud.a > 0.001 {
                    if high_in_front {
                        scatter = high_cloud.rgb * high_cloud.a + scatter * (1.0 - high_cloud.a);
                    } else {
                        scatter = scatter + transmittance * (high_cloud.rgb * high_cloud.a);
                    }
                    transmittance = transmittance * (1.0 - high_cloud.a);
                }
            }
        }
    }

    return vec4<f32>(max(scatter, vec3<f32>(0.0)), clamp(transmittance, 0.0, 1.0));
}
