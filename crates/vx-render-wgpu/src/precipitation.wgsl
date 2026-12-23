// Precipitación GPU (lluvia en trazos y nieve en copos) en un único pase instanciado.
//
// Sin buffers de almacenamiento ni vertex buffers: cada instancia genera un quad en
// TriangleStrip de 4 vértices desde `vertex_index` (0..4) e `instance_index`, anclada de
// forma determinista al mundo en un volumen de 32×32×32 bloques alineado con el mapa
// entero `roofs` (`R16Sint`, 32×32, 2 KiB, leído con `textureLoad` sin sampler).

struct PrecipParams {
    // xyz = ojo en mundo, w = altura Y absoluta de la base de nubes.
    eye_base: vec4<f32>,
    // xy = esquina inferior XZ de `roofs`, z = Y inferior del volumen, w = altura del volumen.
    origin_box: vec4<f32>,
    // xy = advección horizontal de lluvia (mod 32), z = caída lluvia, w = caída nieve (mod 512).
    motion: vec4<f32>,
    // xy = advección horizontal de nieve (mod 32), z = fase armónica de vaivén [0, TAU),
    // w = origen Y entero de la textura relativa `precip_roofs` (en bloques).
    advect_snow: vec4<f32>,
    // xy = viento horizontal (bloques/s), z = intensidad [0, 1], w = mezcla nieve [0, 1].
    weather: vec4<f32>,
    // rgb = luz lineal de las partículas, w = libre.
    light: vec4<f32>,
    // xy = (-origin) mod 32, z = (-box_y_min) mod 32, w = libre.
    wrap: vec4<f32>,
    // x = semilla, y = instancias activas, z = capacidad máxima, w = reservado.
    identifiers: vec4<u32>,
};

@group(0) @binding(0) var<uniform> precip_view_proj: mat4x4<f32>;
@group(1) @binding(0) var<uniform> precip: PrecipParams;
// Alturas Y relativas en 1/16 de bloque (`z * 32 + x`); -32768 = sin techo, 32767 = infinito.
@group(1) @binding(1) var precip_roofs: texture_2d<i32>;

const PRECIP_GRID_SIZE: f32 = 32.0;
const PRECIP_RAIN_FALL_SPEED: f32 = 26.0;
const PRECIP_RAIN_WIND_FACTOR: f32 = 0.80;
const PRECIP_NO_ROOF_Y: f32 = -1.0e9;
const PRECIP_FULL_ROOF_Y: f32 = 1.0e9;
const PRECIP_ROOF_SENTINEL_NONE: i32 = -32768;
const PRECIP_ROOF_SENTINEL_FULL: i32 = 32767;
const PRECIP_ROOF_INV_SCALE: f32 = 1.0 / 16.0;
const PRECIP_TAU: f32 = 6.2831853;
// Semiejes conservadores de culling VS:
// - Nieve: vaivén <= 0.45 en X/Z + diagonal de billboard <= sqrt(2) * 0.065 (~0.092) + margen.
const PRECIP_SNOW_CULL_EXTENT: vec3<f32> = vec3<f32>(0.58, 0.13, 0.58);
// - Lluvia: semilargo <= 0.50 en cualquier inclinación + semiancho <= 0.018 + margen.
const PRECIP_RAIN_CULL_EXTENT: vec3<f32> = vec3<f32>(0.55, 0.55, 0.55);

struct PrecipOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec3<f32>,
    @location(2) alpha: f32,
    @location(3) @interpolate(flat) is_snow: u32,
};

fn precip_hash_u32(x_in: u32) -> u32 {
    var x = x_in;
    x = x ^ (x >> 16u);
    x = x * 0x7feb352du;
    x = x ^ (x >> 15u);
    x = x * 0x846ca68bu;
    x = x ^ (x >> 16u);
    return x;
}

fn precip_hash_unit(x: u32) -> f32 {
    return f32(precip_hash_u32(x) & 0x00ffffffu) * (1.0 / 16777216.0);
}

fn precip_rem_pos(value: f32, period: f32) -> f32 {
    let r = value - floor(value / period) * period;
    return select(r, 0.0, r >= period);
}

fn precip_safe_normalize(v: vec3<f32>) -> vec3<f32> {
    let len_sq = dot(v, v);
    if len_sq > 1.0e-8 {
        return v * inverseSqrt(len_sq);
    }
    return vec3<f32>(0.0, 1.0, 0.0);
}

// Lee la altura de techo entera en 1/16 de bloque sin sampler (`textureLoad`).
fn precip_roof_at(local_xz: vec2<f32>) -> f32 {
    if !(local_xz.x >= 0.0 && local_xz.y >= 0.0 && local_xz.x < PRECIP_GRID_SIZE && local_xz.y < PRECIP_GRID_SIZE) {
        return PRECIP_NO_ROOF_Y;
    }
    let cx = i32(floor(local_xz.x));
    let cz = i32(floor(local_xz.y));
    let q = textureLoad(precip_roofs, vec2<i32>(cx, cz), 0).r;
    if q <= PRECIP_ROOF_SENTINEL_NONE {
        return PRECIP_NO_ROOF_Y;
    }
    if q >= PRECIP_ROOF_SENTINEL_FULL {
        return PRECIP_FULL_ROOF_Y;
    }
    return precip.advect_snow.w + f32(q) * PRECIP_ROOF_INV_SCALE;
}

// Prueba conservadora exacta de un AABB contra el volumen clip de WebGPU (x, y en [-w, w], z en [0, w]).
// Válida para perspectiva, ortográfica y Reverse Z siempre que el volumen visible tenga w > 0.
fn precip_box_outside_frustum(center: vec3<f32>, half_ext: vec3<f32>) -> bool {
    let m0 = precip_view_proj[0];
    let m1 = precip_view_proj[1];
    let m2 = precip_view_proj[2];
    let c = precip_view_proj * vec4<f32>(center, 1.0);
    let r_w = abs(m0.w) * half_ext.x + abs(m1.w) * half_ext.y + abs(m2.w) * half_ext.z;
    let r_l = abs(m0.w + m0.x) * half_ext.x + abs(m1.w + m1.x) * half_ext.y + abs(m2.w + m2.x) * half_ext.z;
    let r_r = abs(m0.w - m0.x) * half_ext.x + abs(m1.w - m1.x) * half_ext.y + abs(m2.w - m2.x) * half_ext.z;
    let r_b = abs(m0.w + m0.y) * half_ext.x + abs(m1.w + m1.y) * half_ext.y + abs(m2.w + m2.y) * half_ext.z;
    let r_t = abs(m0.w - m0.y) * half_ext.x + abs(m1.w - m1.y) * half_ext.y + abs(m2.w - m2.y) * half_ext.z;
    let r_n = abs(m0.z) * half_ext.x + abs(m1.z) * half_ext.y + abs(m2.z) * half_ext.z;
    let r_f = abs(m0.w - m0.z) * half_ext.x + abs(m1.w - m1.z) * half_ext.y + abs(m2.w - m2.z) * half_ext.z;
    return c.w < -r_w
        || c.w + c.x < -r_l
        || c.w - c.x < -r_r
        || c.w + c.y < -r_b
        || c.w - c.y < -r_t
        || c.z < -r_n
        || c.w - c.z < -r_f;
}

fn precip_cull() -> PrecipOut {
    return PrecipOut(
        vec4<f32>(2.0, 2.0, 2.0, 1.0),
        vec2<f32>(0.0, 0.0),
        vec3<f32>(0.0, 0.0, 0.0),
        0.0,
        0u,
    );
}

@vertex
fn vs_precipitation(
    @builtin(vertex_index) vertex_index: u32,
    @builtin(instance_index) instance_index: u32,
) -> PrecipOut {
    let max_instances = max(precip.identifiers.z, 1u);
    let idx_norm = (f32(instance_index) + 0.5) / f32(max_instances);
    let intensity_fade = clamp((precip.weather.z - idx_norm) * 16.0, 0.0, 1.0);
    if intensity_fade <= 0.004 {
        return precip_cull();
    }

    let s = precip.identifiers.x ^ (instance_index * 0x9e3779b9u);
    let hx = precip_hash_unit(s ^ 0x68bc21ebu);
    let hy = precip_hash_unit(s ^ 0x02e5be93u);
    let hz = precip_hash_unit(s ^ 0x967a889bu);
    let h_kind = precip_hash_unit(s ^ 0xa5a5a5a5u);
    let h_speed = precip_hash_u32(s ^ 0x2c1b3c6du);

    // Multiplicador racional k/16: continuo exactamente al envolver 16 ciclos verticales.
    let speed_k = 13u + (h_speed % 7u);
    let speed_mul = f32(speed_k) * (1.0 / 16.0);
    let is_snow = h_kind < precip.weather.w;
    let box_h = max(precip.origin_box.w, 1.0);
    let base_y = precip.eye_base.w;

    let fall_dist = select(precip.motion.z, precip.motion.w, is_snow);
    let advect = select(precip.motion.xy, precip.advect_snow.xy, is_snow);
    let local_x = precip_rem_pos(hx * PRECIP_GRID_SIZE + advect.x + precip.wrap.x, PRECIP_GRID_SIZE);
    let local_z = precip_rem_pos(hz * PRECIP_GRID_SIZE + advect.y + precip.wrap.y, PRECIP_GRID_SIZE);
    let local_y = precip_rem_pos(hy * box_h - fall_dist * speed_mul + precip.wrap.z, box_h);
    let local_xz = vec2<f32>(local_x, local_z);
    let local_y_norm = local_y / box_h;
    let vert_fade = smoothstep(0.0, 0.10, local_y_norm) * (1.0 - smoothstep(0.90, 1.0, local_y_norm));
    if vert_fade <= 0.004 {
        return precip_cull();
    }

    // TriangleStrip de 4 vértices: (0,1,2) y (2,1,3) conservan sentido y diagonal (1,0)-(-1,1).
    let corner_x = select(-1.0, 1.0, (vertex_index & 1u) != 0u);
    let corner_y = select(0.0, 1.0, (vertex_index & 2u) != 0u);

    if is_snow {
        let base_center = vec3<f32>(
            precip.origin_box.x + local_xz.x,
            precip.origin_box.z + local_y,
            precip.origin_box.y + local_xz.y,
        );
        if precip_box_outside_frustum(base_center, PRECIP_SNOW_CULL_EXTENT) {
            return precip_cull();
        }

        let h_size = precip_hash_unit(s ^ 0x517cc1b7u);
        let h_phase = precip_hash_unit(s ^ 0x297a2d39u);
        let freq_x = f32(1u + ((h_speed >> 8u) % 3u));
        let freq_z = f32(1u + ((h_speed >> 12u) % 3u));
        let phase_x = h_phase * PRECIP_TAU;
        let phase_z = precip_hash_unit(s ^ 0x7f4a7c15u) * PRECIP_TAU;
        let sway = vec2<f32>(
            sin(precip.advect_snow.z * freq_x + phase_x) * 0.45,
            cos(precip.advect_snow.z * freq_z + phase_z) * 0.45,
        );
        let snow_local = local_xz + sway;
        let edge_dist = max(abs(snow_local.x - 16.0), abs(snow_local.y - 16.0));
        let edge_fade = 1.0 - smoothstep(13.0, 16.0, edge_dist);
        if edge_fade <= 0.004 {
            return precip_cull();
        }

        let center = base_center + vec3<f32>(sway.x, 0.0, sway.y);
        let half_size = mix(0.023, 0.065, h_size);
        let roof_y = precip_roof_at(snow_local);
        if center.y - half_size * 0.2 <= roof_y || center.y - half_size >= base_y {
            return precip_cull();
        }

        let to_eye = precip.eye_base.xyz - center;
        let dist = length(to_eye);
        if dist < 0.35 {
            return precip_cull();
        }
        let dist_fade = smoothstep(0.35, 1.25, dist);
        let cloud_fade = 1.0 - smoothstep(base_y - 6.0, base_y, center.y);
        let alpha = intensity_fade * dist_fade * edge_fade * vert_fade * cloud_fade
            * mix(0.75, 0.96, h_size);
        if alpha <= 0.004 {
            return precip_cull();
        }

        let forward = to_eye / dist;
        let up_ref = select(
            vec3<f32>(0.0, 1.0, 0.0),
            vec3<f32>(0.0, 0.0, 1.0),
            abs(forward.y) > 0.92,
        );
        let right = precip_safe_normalize(cross(up_ref, forward));
        let cam_up = cross(forward, right);

        let sy = corner_y * 2.0 - 1.0;
        let spin_dir = select(-1.0, 1.0, (h_speed & 16u) != 0u);
        let angle = phase_x + precip.advect_snow.z * spin_dir;
        let ca = cos(angle);
        let sa = sin(angle);
        let rot_x = corner_x * ca - sy * sa;
        let rot_y = corner_x * sa + sy * ca;

        var world_pos = center + (right * rot_x + cam_up * rot_y) * half_size;
        world_pos.y = clamp(world_pos.y, roof_y, base_y);
        let lit = vec3<f32>(0.94, 0.97, 1.0) * (precip.light.rgb * 1.15 + vec3<f32>(0.045));
        return PrecipOut(
            precip_view_proj * vec4<f32>(world_pos, 1.0),
            vec2<f32>(corner_x, sy),
            lit,
            alpha,
            1u,
        );
    }

    let edge_dist = max(abs(local_xz.x - 16.0), abs(local_xz.y - 16.0));
    let edge_fade = 1.0 - smoothstep(13.0, 16.0, edge_dist);
    if edge_fade <= 0.004 {
        return precip_cull();
    }

    let center = vec3<f32>(
        precip.origin_box.x + local_xz.x,
        precip.origin_box.z + local_y,
        precip.origin_box.y + local_xz.y,
    );
    if precip_box_outside_frustum(center, PRECIP_RAIN_CULL_EXTENT) {
        return precip_cull();
    }

    let h_size = precip_hash_unit(s ^ 0x517cc1b7u);
    let vel = vec3<f32>(
        precip.weather.x * PRECIP_RAIN_WIND_FACTOR,
        -PRECIP_RAIN_FALL_SPEED * speed_mul,
        precip.weather.y * PRECIP_RAIN_WIND_FACTOR,
    );
    let speed = length(vel);
    let axis = precip_safe_normalize(-vel);
    let half_len = clamp(speed * 0.022, 0.25, 0.80) * mix(0.85, 1.25, h_size) * 0.5;
    let half_width = mix(0.009, 0.018, h_size);

    let p_bot = center - axis * half_len;
    let p_top = center + axis * half_len;
    if p_bot.y >= base_y {
        return precip_cull();
    }

    let roof_center = precip_roof_at(local_xz);
    let roof_bot = precip_roof_at(local_xz - axis.xz * half_len);
    let roof_y = max(roof_center, roof_bot);
    let span_y = max(p_top.y - p_bot.y, 1.0e-5);
    let t_top = clamp((base_y - p_bot.y) / span_y, 0.0, 1.0);
    let t_bot = clamp((roof_y - p_bot.y) / span_y, 0.0, 1.0);
    if t_bot >= t_top - 0.02 {
        return precip_cull();
    }

    let to_eye = precip.eye_base.xyz - center;
    let dist = length(to_eye);
    if dist < 0.35 {
        return precip_cull();
    }
    let dist_fade = smoothstep(0.35, 1.25, dist);
    let cloud_fade = 1.0 - smoothstep(base_y - 6.0, base_y, center.y);
    let alpha = intensity_fade * dist_fade * edge_fade * vert_fade * cloud_fade
        * mix(0.58, 0.82, h_size);
    if alpha <= 0.004 {
        return precip_cull();
    }

    var side = cross(to_eye, axis);
    if dot(side, side) < 1.0e-6 {
        let fallback = select(
            vec3<f32>(0.0, 0.0, 1.0),
            vec3<f32>(1.0, 0.0, 0.0),
            abs(axis.z) > 0.9,
        );
        side = cross(fallback, axis);
    }
    side = precip_safe_normalize(side);

    let trimmed_bot = mix(p_bot, p_top, t_bot);
    let trimmed_top = mix(p_bot, p_top, t_top);
    let world_mid = mix(trimmed_bot, trimmed_top, corner_y);
    var world_pos = world_mid + side * (corner_x * half_width);
    world_pos.y = clamp(world_pos.y, roof_y, base_y);
    let uv = vec2<f32>(corner_x, mix(t_bot, t_top, corner_y));
    let lit = vec3<f32>(0.72, 0.82, 0.96) * (precip.light.rgb * 1.15 + vec3<f32>(0.035));
    return PrecipOut(precip_view_proj * vec4<f32>(world_pos, 1.0), uv, lit, alpha, 0u);
}

@fragment
fn fs_precipitation(in: PrecipOut) -> @location(0) vec4<f32> {
    var mask: f32;
    var color = in.color;
    if in.is_snow != 0u {
        let r2 = dot(in.uv, in.uv);
        let disc = 1.0 - smoothstep(0.35, 0.95, r2);
        let core = 1.0 - smoothstep(0.0, 0.35, r2);
        mask = max(disc * 0.92, core);
        color = color * mix(0.90, 1.06, core);
    } else {
        let across = 1.0 - smoothstep(0.20, 1.0, abs(in.uv.x));
        let along = smoothstep(0.0, 0.16, in.uv.y) * (1.0 - 0.65 * in.uv.y);
        mask = across * along;
    }
    let alpha = in.alpha * mask;
    if alpha <= 0.004 {
        // Sin escritura de profundidad y con ALPHA_BLENDING, alfa 0 deja intacto el destino sin `discard`.
        return vec4<f32>(0.0, 0.0, 0.0, 0.0);
    }
    let finished = finish_precip(color, in.clip.xy);
    return vec4<f32>(finished, alpha);
}
