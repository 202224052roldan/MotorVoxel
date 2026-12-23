// Reproyección temporal a 1/2 resolución y composición bilateral guiada por profundidad
// (ADR-010, paso B5). Sustituye a la composición mínima de B4.
//
// Se concatena detrás de `atmosphere_common.wgsl`, opcionalmente `quality.wgsl`, y la función
// `finish_composite(rgb, pixel)` que aplica `tonemap_shoulder` y dither antes de mezclar en
// la swapchain (`dst·T + scatter`, sin target HDR).
//
// Dos entry points sobre el mismo layout del grupo 1 (ping-pong de historia):
// - `fs_reproject`: corre a 1/2 resolución (960×540 en 1080p) y escribe MRT
//   `(history[curr] Rgba16Float, depth_history[curr] R16Float)` leyendo `history[prev]`.
//   Combina el patrón Bayer 2×2 con reproyección `prev_view_proj`, recorte de vecindad 3×3
//   en espacio lineal premultiplicado `(scatter.rgb, T)` y descarte por fuera de pantalla,
//   salto de profundidad o reinicio de cámara/resize/bajo el agua.
// - `fs_composite`: corre a resolución completa sobre la swapchain, lee `history[curr]` y
//   `depth_history[curr]` con reescalado bilateral 2×2 guiado por la profundidad completa
//   `depth_tex`, evitando halos y bordes sin nubes en cumbres y siluetas.

struct ReprojectParams {
    prev_view_proj: mat4x4<f32>,
    dims: vec4<f32>,  // half_w, half_h, full_w, full_h
    state: vec4<u32>, // frame_index, reset (0|1), frames_since_reset, 0
};
@group(1) @binding(0) var<uniform> reproj: ReprojectParams;
@group(1) @binding(1) var raymarch_tex: texture_2d<f32>;
@group(1) @binding(2) var history_tex: texture_2d<f32>;
@group(1) @binding(3) var history_depth_tex: texture_2d<f32>;
@group(1) @binding(4) var depth_tex: texture_depth_2d;
@group(1) @binding(5) var linear_smp: sampler;
@group(1) @binding(6) var nearest_smp: sampler;

// Espejo de `struct Clouds` en `clouds_common.wgsl` (96 B): permite que reproyección y recorte
// bilateral sigan la altura de la banda climática y la capa alta sin añadir pases.
struct Clouds {
    params: vec4<f32>,   // altura, radio, cobertura (0..1), opacidad
    offsets: vec4<f32>,  // desplazamiento de las dos lecturas
    sun_step: vec4<f32>, // xy = paso hacia el sol; z = detalle (0/1)
    eye: vec4<f32>,      // ojo de la cámara
    band: vec4<f32>,     // base_y, top_y, shape (0..1), overcast (0..1); [0;4] = legacy
    climate: vec4<f32>,  // high_y, high (0..1), storm (0..1), precipitation (0..1)
};
@group(2) @binding(0) var<uniform> clouds: Clouds;

// Deben coincidir con `vx_render::clouds::volumetric`.
const CLOUD_BAND_MIN: f32 = 600.0;
const CLOUD_BAND_MAX: f32 = 780.0;
const CLOUD_BAND_MID: f32 = 690.0;
// Igual que en `clouds_volumetric.wgsl`: lo fija el juego al crear el pipeline.
override CLOUD_D_MAX: f32 = 3200.0;
const SKY_DEPTH_SENTINEL: f32 = 65000.0;
const SKY_DEPTH_THRESHOLD: f32 = 60000.0;
const TERRAIN_DEPTH_MAX: f32 = 50000.0;
const HISTORY_BLEND_ALPHA: f32 = 0.25;

struct FullscreenOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

struct ReprojectOut {
    @location(0) cloud: vec4<f32>,
    @location(1) depth: f32,
};

fn bayer_subpixel(frame_index: u32) -> vec2<i32> {
    switch frame_index & 3u {
        case 0u: { return vec2<i32>(0, 0); }
        case 1u: { return vec2<i32>(1, 1); }
        case 2u: { return vec2<i32>(1, 0); }
        default: { return vec2<i32>(0, 1); }
    }
}

// Profundidad más cercana en el bloque 2×2 que cubre `half_px` con un único `textureGather`
// (usa `nearest_smp` no filtrante para cumplir con `Depth32Float` en Vulkan/DX12/Metal).
fn block_nearest_depth_2x2(half_px: vec2<i32>, full_f: vec2<f32>, reversed: bool) -> f32 {
    let gather_uv = (vec2<f32>(half_px * vec2<i32>(2, 2)) + vec2<f32>(1.0, 1.0)) / full_f;
    let d = textureGather(depth_tex, nearest_smp, gather_uv);
    if reversed {
        return max(max(d.x, d.y), max(d.z, d.w));
    }
    return min(min(d.x, d.y), min(d.z, d.w));
}

fn band_active() -> bool {
    return clouds.band.y > clouds.band.x + 1.0;
}

fn band_min() -> f32 {
    return select(CLOUD_BAND_MIN, clouds.band.x, band_active());
}

fn band_max() -> f32 {
    return select(CLOUD_BAND_MAX, clouds.band.y, band_active());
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

fn has_low_before(eye_y: f32, dir_y: f32, max_t: f32) -> bool {
    let b_min = band_min();
    let b_max = band_max();
    if abs(dir_y) < 1.0e-6 {
        return eye_y >= b_min && eye_y <= b_max;
    }
    let t0 = (b_min - eye_y) / dir_y;
    let t1 = (b_max - eye_y) / dir_y;
    let enter = max(min(t0, t1), 0.0);
    let exit = min(max(t0, t1), max_t);
    return exit - enter > 0.01;
}

fn has_high_before(eye_y: f32, dir_y: f32, max_t: f32) -> bool {
    if !high_active() || abs(dir_y) <= 1.0e-4 {
        return false;
    }
    let t_high = (clouds.climate.x - eye_y) / dir_y;
    return t_high > 0.01 && t_high < max_t;
}

// Indica si el rayo entra en la banda activa (o alcanza la capa alta proyectada) antes del
// terreno en `max_t`. Descarta terreno delantero en `fs_reproject` y `fs_composite`.
fn has_cloud_before(eye_y: f32, dir_y: f32, max_t: f32) -> bool {
    if max_t <= 0.01 {
        return false;
    }
    let has_low = max(clouds.params.z, clouds.eye.w) > 0.001 && clouds.params.w > 0.001;
    if has_low && has_low_before(eye_y, dir_y, max_t) {
        return true;
    }
    return has_high_before(eye_y, dir_y, max_t);
}

fn reproject_distance(eye_y: f32, dir_y: f32, max_t: f32) -> f32 {
    let has_low = max(clouds.params.z, clouds.eye.w) > 0.001 && clouds.params.w > 0.001;
    let low_hit = has_low && has_low_before(eye_y, dir_y, max_t);
    let high_hit = has_high_before(eye_y, dir_y, max_t);
    if high_hit && (!low_hit || eye_y > clouds.climate.x) {
        let high_cap = clamp(max_t, 1.0, 40000.0);
        let t_high = (clouds.climate.x - eye_y) / dir_y;
        return clamp(t_high, min(50.0, high_cap), high_cap);
    }
    let cap = clamp(max_t, 1.0, CLOUD_D_MAX);
    if abs(dir_y) > 1.0e-4 {
        let t_mid = (band_mid() - eye_y) / dir_y;
        if t_mid > 0.0 {
            return clamp(t_mid, min(50.0, cap), cap);
        }
    }
    return cap;
}

fn history_depth_compatible(curr_t: f32, prev_t: f32) -> bool {
    let curr_sky = curr_t >= SKY_DEPTH_THRESHOLD;
    let prev_sky = prev_t >= SKY_DEPTH_THRESHOLD;
    if curr_sky != prev_sky {
        return false;
    }
    if curr_sky {
        return true;
    }
    let limit = max(0.10 * min(curr_t, prev_t), 12.0);
    return abs(curr_t - prev_t) <= limit;
}

fn bilateral_depth_weight(full_t: f32, half_t: f32) -> f32 {
    let full_sky = full_t >= SKY_DEPTH_THRESHOLD;
    let half_sky = half_t >= SKY_DEPTH_THRESHOLD;
    if full_sky && half_sky {
        return 1.0;
    }
    if full_sky != half_sky {
        return 0.0;
    }
    let sigma = max(0.08 * min(full_t, half_t), 12.0);
    let rel = abs(full_t - half_t) / sigma;
    return exp(-(rel * rel));
}

fn temporal_blend_alpha(
    history_valid: bool,
    is_active: bool,
    frames_since_reset: u32,
    motion_px: f32,
) -> f32 {
    if !history_valid {
        return 1.0;
    }
    if is_active && frames_since_reset < 4u {
        return 1.0;
    }
    let motion = clamp(max(motion_px, 0.0) * 0.15, 0.0, 1.0);
    if is_active {
        return mix(HISTORY_BLEND_ALPHA, 0.65, motion);
    }
    return 0.15 * motion;
}

@vertex
fn vs_fullscreen(@builtin(vertex_index) index: u32) -> FullscreenOut {
    var positions = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(3.0, -1.0),
        vec2<f32>(-1.0, 3.0),
    );
    let pos = positions[index];
    let uv = vec2<f32>(pos.x * 0.5 + 0.5, 0.5 - pos.y * 0.5);
    return FullscreenOut(vec4<f32>(pos, 0.0, 1.0), uv);
}

@fragment
fn fs_reproject(input: FullscreenOut) -> ReprojectOut {
    let half_f = max(reproj.dims.xy, vec2<f32>(1.0, 1.0));
    let half_i = vec2<i32>(half_f);
    let full_f = max(reproj.dims.zw, vec2<f32>(1.0, 1.0));
    let half_px = clamp(
        vec2<i32>(floor(input.clip.xy)),
        vec2<i32>(0, 0),
        half_i - vec2<i32>(1, 1),
    );

    let uv_half = (vec2<f32>(half_px) + vec2<f32>(0.5, 0.5)) / half_f;
    let full_pixel = vec4<f32>(uv_half * full_f, 0.0, 1.0);
    let eye = atmosphere_frame.eye.xyz;
    let reversed = atmosphere_frame.viewport.w > 0.5;
    let nearest_depth = block_nearest_depth_2x2(half_px, full_f, reversed);
    let is_sky = select(nearest_depth >= 1.0 - 1.0e-6, nearest_depth <= 1.0e-7, reversed);

    var curr_t = SKY_DEPTH_SENTINEL;
    var dir: vec3<f32>;
    if is_sky {
        dir = view_direction(full_pixel);
    } else {
        // Una sola multiplicación por `inv_view_proj` en terreno para distancia y rayo.
        let ndc = pixel_ndc(full_pixel);
        let clip = atmosphere_frame.inv_view_proj * vec4<f32>(ndc, nearest_depth, 1.0);
        if abs(clip.w) > 1.0e-6 {
            let delta = clip.xyz / clip.w - eye;
            let dist = length(delta);
            curr_t = min(dist, TERRAIN_DEPTH_MAX);
            dir = select(
                vec3<f32>(0.0, 1.0, 0.0),
                delta / max(dist, 1.0e-6),
                dist > 1.0e-6,
            );
        } else {
            dir = view_direction(full_pixel);
        }
    }

    let check_t = select(curr_t, 1.0e9, curr_t >= SKY_DEPTH_THRESHOLD);
    if !has_cloud_before(eye.y, dir.y, check_t) {
        return ReprojectOut(vec4<f32>(0.0, 0.0, 0.0, 1.0), curr_t);
    }

    let low_i = max(vec2<i32>(textureDimensions(raymarch_tex)), vec2<i32>(1, 1));
    let low_f = vec2<f32>(low_i);
    let low_max = low_i - vec2<i32>(1, 1);
    let low_px = clamp(half_px / vec2<i32>(2, 2), vec2<i32>(0, 0), low_max);
    let sub = bayer_subpixel(reproj.state.x);
    let is_active = ((half_px.x & 1) == sub.x) && ((half_px.y & 1) == sub.y);

    // Lectura exacta en el sub-texel activo del patrón Bayer (sin muestreo bilineal sobrante);
    // en los otros tres, bilineal compensado por el desfase sub-texel.
    var curr_cloud: vec4<f32>;
    var center_cloud: vec4<f32>;
    if is_active {
        center_cloud = textureLoad(raymarch_tex, low_px, 0);
        curr_cloud = center_cloud;
    } else {
        let ray_uv = clamp(
            (vec2<f32>(half_px - sub) + vec2<f32>(1.0, 1.0)) / (2.0 * low_f),
            vec2<f32>(0.5, 0.5) / low_f,
            (low_f - vec2<f32>(0.5, 0.5)) / low_f,
        );
        curr_cloud = textureSampleLevel(raymarch_tex, linear_smp, ray_uv, 0.0);
        center_cloud = textureLoad(raymarch_tex, low_px, 0);
    }

    // Sin historia válida (primer frame, resize o salto de cámara): se ahorra la vecindad y
    // la reproyección por completo.
    if reproj.state.y != 0u {
        let safe_reset = vec4<f32>(
            clamp(curr_cloud.rgb, vec3<f32>(0.0, 0.0, 0.0), vec3<f32>(64.0, 64.0, 64.0)),
            clamp(curr_cloud.a, 0.0, 1.0),
        );
        return ReprojectOut(safe_reset, curr_t);
    }

    // Recorte de vecindad en cruz de 5 muestras (centro + N/S/E/O) en espacio lineal
    // premultiplicado `(scatter.rgb, T)`: reduce de 9-10 a 5 lecturas de `raymarch_tex`.
    let nb_l = textureLoad(raymarch_tex, max(low_px - vec2<i32>(1, 0), vec2<i32>(0, 0)), 0);
    let nb_r = textureLoad(raymarch_tex, min(low_px + vec2<i32>(1, 0), low_max), 0);
    let nb_u = textureLoad(raymarch_tex, max(low_px - vec2<i32>(0, 1), vec2<i32>(0, 0)), 0);
    let nb_d = textureLoad(raymarch_tex, min(low_px + vec2<i32>(0, 1), low_max), 0);
    let nb_min = min(min(curr_cloud, center_cloud), min(min(nb_l, nb_r), min(nb_u, nb_d)));
    let nb_max = max(max(curr_cloud, center_cloud), max(max(nb_l, nb_r), max(nb_u, nb_d)));

    // Salida temprana exacta en cielo despejado: si toda la cruz está vacía (`scatter ≈ 0`,
    // `T ≈ 1`), `clamp(raw_hist, nb_min, nb_max)` vale `(0,0,0,1)` para cualquier historia,
    // evitando `prev_view_proj`, `history_depth_tex` y `history_tex`.
    if nb_min.a >= 0.9999 && max(nb_max.r, max(nb_max.g, nb_max.b)) <= 1.0e-4 {
        return ReprojectOut(vec4<f32>(0.0, 0.0, 0.0, 1.0), curr_t);
    }

    var history_valid = true;
    var hist = curr_cloud;
    var motion_px = 0.0;

    let reproj_t = reproject_distance(eye.y, dir.y, check_t);
    let world_pos = eye + dir * reproj_t;
    let prev_clip = reproj.prev_view_proj * vec4<f32>(world_pos, 1.0);
    if prev_clip.w > 1.0e-5 {
        let prev_ndc = prev_clip.xy / prev_clip.w;
        let prev_uv = vec2<f32>(prev_ndc.x * 0.5 + 0.5, 0.5 - prev_ndc.y * 0.5);
        if prev_uv.x >= 0.0 && prev_uv.x <= 1.0 && prev_uv.y >= 0.0 && prev_uv.y <= 1.0 {
            // La profundidad de historia distingue cielo y terreno; mezclar vecinos crea
            // una profundidad artificial en los bordes de las siluetas.
            let prev_t = textureSampleLevel(history_depth_tex, nearest_smp, prev_uv, 0.0).r;
            if history_depth_compatible(curr_t, prev_t) {
                let raw_hist = textureSampleLevel(history_tex, linear_smp, prev_uv, 0.0);
                hist = clamp(raw_hist, nb_min, nb_max);
                motion_px = length((prev_uv - uv_half) * half_f);
            } else {
                history_valid = false;
            }
        } else {
            history_valid = false;
        }
    } else {
        history_valid = false;
    }

    let blend = temporal_blend_alpha(history_valid, is_active, reproj.state.z, motion_px);
    let out_cloud = mix(hist, curr_cloud, blend);
    let safe_cloud = vec4<f32>(
        clamp(out_cloud.rgb, vec3<f32>(0.0, 0.0, 0.0), vec3<f32>(64.0, 64.0, 64.0)),
        clamp(out_cloud.a, 0.0, 1.0),
    );
    return ReprojectOut(safe_cloud, curr_t);
}

@fragment
fn fs_composite(input: FullscreenOut) -> @location(0) vec4<f32> {
    let full_f = max(reproj.dims.zw, vec2<f32>(1.0, 1.0));
    let full_i = vec2<i32>(full_f);
    let full_px = clamp(
        vec2<i32>(floor(input.clip.xy)),
        vec2<i32>(0, 0),
        full_i - vec2<i32>(1, 1),
    );

    let reversed = atmosphere_frame.viewport.w > 0.5;
    let raw_depth = textureLoad(depth_tex, full_px, 0);
    let is_sky = select(raw_depth >= 1.0 - 1.0e-6, raw_depth <= 1.0e-7, reversed);

    var t_full = SKY_DEPTH_SENTINEL;
    if is_sky {
        // Vía rápida (~98 % del cielo): un único `textureGather` comprueba si los 4 vecinos de
        // la historia 1/2 son cielo puro; en ese caso todos los pesos bilaterales valen 1 y el
        // filtro equivale exactamente a un solo muestreo bilineal hardware, sin matrices ni `exp`.
        let hd = textureGather(0, history_depth_tex, linear_smp, input.uv);
        let min_hd = min(min(hd.x, hd.y), min(hd.z, hd.w));
        if min_hd >= SKY_DEPTH_THRESHOLD {
            let cloud = textureSampleLevel(history_tex, linear_smp, input.uv, 0.0);
            let transmittance = clamp(cloud.a, 0.0, 1.0);
            let alpha = 1.0 - transmittance;
            if alpha < 1.0e-4 {
                discard;
            }
            let rgb = finish_composite(
                max(cloud.rgb, vec3<f32>(0.0, 0.0, 0.0)) / alpha,
                input.clip.xy,
            );
            return vec4<f32>(rgb * alpha, transmittance);
        }
    } else {
        // Terreno: una sola multiplicación por `inv_view_proj` reconstruye a la vez distancia y
        // dirección del rayo (antes `view_direction` + `scene_t_from_depth` hacía tres).
        let eye = atmosphere_frame.eye.xyz;
        let ndc = pixel_ndc(input.clip);
        let clip = atmosphere_frame.inv_view_proj * vec4<f32>(ndc, raw_depth, 1.0);
        if abs(clip.w) > 1.0e-6 {
            let delta = clip.xyz / clip.w - eye;
            let dist = length(delta);
            t_full = min(dist, TERRAIN_DEPTH_MAX);
            let dir_y = select(1.0, delta.y / max(dist, 1.0e-6), dist > 1.0e-6);
            if !has_cloud_before(eye.y, dir_y, t_full) {
                discard;
            }
        }
    }

    // Reescalado bilateral 2×2 (~1-2 % de píxeles: siluetas cielo↔terreno y cumbres dentro de
    // la banda): separa cielo y terreno por profundidad para evitar halos y bordes sin nubes.
    let half_f = max(reproj.dims.xy, vec2<f32>(1.0, 1.0));
    let half_i = vec2<i32>(half_f);
    let half_max = half_i - vec2<i32>(1, 1);
    let half_coord = input.uv * half_f - vec2<f32>(0.5, 0.5);
    let base = vec2<i32>(floor(half_coord));
    let frac = clamp(half_coord - vec2<f32>(base), vec2<f32>(0.0, 0.0), vec2<f32>(1.0, 1.0));

    var accum = vec4<f32>(0.0, 0.0, 0.0, 0.0);
    var weight_sum = 0.0;
    var best_cloud = vec4<f32>(0.0, 0.0, 0.0, 1.0);
    var best_diff = 1.0e30;

    for (var oy: i32 = 0; oy < 2; oy = oy + 1) {
        let wy = select(1.0 - frac.y, frac.y, oy == 1);
        for (var ox: i32 = 0; ox < 2; ox = ox + 1) {
            let wx = select(1.0 - frac.x, frac.x, ox == 1);
            let tap = clamp(base + vec2<i32>(ox, oy), vec2<i32>(0, 0), half_max);
            let h_depth = textureLoad(history_depth_tex, tap, 0).r;
            let h_cloud = textureLoad(history_tex, tap, 0);
            let dw = bilateral_depth_weight(t_full, h_depth);
            let w = (wx * wy + 1.0e-4) * dw;
            accum = accum + h_cloud * w;
            weight_sum = weight_sum + w;
            let diff = abs(t_full - h_depth);
            if diff < best_diff {
                best_diff = diff;
                best_cloud = h_cloud;
            }
        }
    }

    let cloud = select(
        best_cloud,
        accum / max(weight_sum, 1.0e-5),
        weight_sum > 1.0e-5,
    );
    let transmittance = clamp(cloud.a, 0.0, 1.0);
    let alpha = 1.0 - transmittance;
    if alpha < 1.0e-4 {
        discard;
    }
    let rgb = finish_composite(max(cloud.rgb, vec3<f32>(0.0, 0.0, 0.0)) / alpha, input.clip.xy);
    return vec4<f32>(rgb * alpha, transmittance);
}
