// Rayo procedural nube-a-suelo en un único draw instanciado (sin SSBO ni index buffer).
//
// Cada instancia es un segmento del canal/ramas (`kind == 0`) o un quad de destello
// (`kind == 1` flare de contacto, `2` disco en suelo, `3` resplandor en base de nube).
// El recorte contra el near plane ocurre en espacio de clip antes de expandir cada
// billboard para evitar inversiones de perspectiva cuando un trazo cruza la cámara.

struct BoltParams {
    // xyz = posición del ojo en mundo, w = envolvente de intensidad [0, 1].
    eye_strength: vec4<f32>,
    // x = 1.0 en profundidad invertida (0.0 en estándar), yzw = reservado.
    flags: vec4<f32>,
};

@group(0) @binding(0) var<uniform> bolt_view_proj: mat4x4<f32>;
@group(1) @binding(0) var<uniform> bolt_params: BoltParams;

const BOLT_MIN_CLIP_W: f32 = 0.1;

struct BoltVertexIn {
    @location(0) a: vec3<f32>,
    @location(1) b: vec3<f32>,
    // x = radio halo en A, y = radio halo en B, z = intensidad en A, w = intensidad en B.
    @location(2) style: vec4<f32>,
    // x = tipo (0 segmento, 1 flare suelo, 2 disco suelo, 3 nube), y = nivel (0..2).
    @location(3) kind_tier: vec2<f32>,
};

struct BoltVertexOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) intensity: f32,
    @location(2) @interpolate(flat) cap_scales: vec2<f32>,
    @location(3) @interpolate(flat) kind: f32,
    @location(4) @interpolate(flat) tier: f32,
};

fn bolt_safe_normalize(v: vec3<f32>) -> vec3<f32> {
    let len_sq = dot(v, v);
    if len_sq > 1.0e-8 {
        return v * inverseSqrt(len_sq);
    }
    return vec3<f32>(0.0, 1.0, 0.0);
}

fn bolt_near_dist(clip: vec4<f32>, reversed: bool) -> f32 {
    return select(clip.z, clip.w - clip.z, reversed);
}

// Recorta el intervalo paramétrico [t0, t1] contra d(t) >= 0 lineal en t.
fn bolt_clip_interval(da: f32, db: f32, t0: f32, t1: f32) -> vec2<f32> {
    if t0 >= t1 {
        return vec2<f32>(1.0, 0.0);
    }
    let d0 = mix(da, db, t0);
    let d1 = mix(da, db, t1);
    if d0 < 0.0 && d1 < 0.0 {
        return vec2<f32>(1.0, 0.0);
    }
    if d0 >= 0.0 && d1 >= 0.0 {
        return vec2<f32>(t0, t1);
    }
    let denom = da - db;
    if abs(denom) < 1.0e-7 {
        return vec2<f32>(1.0, 0.0);
    }
    let hit = clamp(da / denom, t0, t1);
    if d0 < 0.0 {
        return vec2<f32>(hit, t1);
    }
    return vec2<f32>(t0, hit);
}

// Acorta la tapa redondeada si empujara el vértice por detrás del near plane.
fn bolt_fit_cap(origin: vec3<f32>, step_dir: vec3<f32>, max_len: f32, reversed: bool) -> f32 {
    if max_len <= 1.0e-5 {
        return 0.0;
    }
    let c0 = bolt_view_proj * vec4<f32>(origin, 1.0);
    let c1 = bolt_view_proj * vec4<f32>(origin + step_dir * max_len, 1.0);
    var span = bolt_clip_interval(
        bolt_near_dist(c0, reversed),
        bolt_near_dist(c1, reversed),
        0.0,
        1.0,
    );
    span = bolt_clip_interval(c0.w - BOLT_MIN_CLIP_W, c1.w - BOLT_MIN_CLIP_W, span.x, span.y);
    if span.x > 1.0e-5 || span.y <= 0.0 {
        return 0.0;
    }
    return max_len * span.y;
}

fn bolt_cull() -> BoltVertexOut {
    return BoltVertexOut(
        vec4<f32>(2.0, 2.0, 2.0, 1.0),
        vec2<f32>(0.0, 0.0),
        0.0,
        vec2<f32>(1.0, 1.0),
        0.0,
        0.0,
    );
}

@vertex
fn vs_lightning(
    @builtin(vertex_index) vertex_index: u32,
    in: BoltVertexIn,
) -> BoltVertexOut {
    let strength = bolt_params.eye_strength.w;
    if strength <= 0.001 {
        return bolt_cull();
    }

    var cx = -1.0;
    var cy = 0.0;
    switch vertex_index {
        case 0u: { cx = -1.0; cy = 0.0; }
        case 1u: { cx = 1.0; cy = 0.0; }
        case 2u: { cx = -1.0; cy = 1.0; }
        case 3u: { cx = -1.0; cy = 1.0; }
        case 4u: { cx = 1.0; cy = 0.0; }
        default: { cx = 1.0; cy = 1.0; }
    }

    let eye = bolt_params.eye_strength.xyz;
    let reversed = bolt_params.flags.x > 0.5;
    let kind = in.kind_tier.x;
    let tier = in.kind_tier.y;

    // Destellos de contacto (flare en suelo, disco horizontal, resplandor en nube).
    if kind >= 0.5 {
        let center = in.a;
        let center_clip = bolt_view_proj * vec4<f32>(center, 1.0);
        if bolt_near_dist(center_clip, reversed) < 0.0 || center_clip.w < BOLT_MIN_CLIP_W {
            return bolt_cull();
        }
        let to_eye = eye - center;
        let dist = length(to_eye);
        if dist < 1.0e-3 {
            return bolt_cull();
        }
        let sy = cy * 2.0 - 1.0;
        var world_pos: vec3<f32>;
        if kind > 1.5 && kind < 2.5 {
            let disc_r = min(max(in.style.x, dist * 0.045), in.style.x * 2.5);
            world_pos = center + vec3<f32>(cx * disc_r, 0.0, sy * disc_r);
        } else {
            let is_cloud = kind > 2.5;
            let ang = select(0.060, 0.085, is_cloud);
            let radius = min(max(in.style.x, dist * ang), max(0.05, dist * 0.55));
            let forward = to_eye / dist;
            let up_ref = select(
                vec3<f32>(0.0, 1.0, 0.0),
                vec3<f32>(0.0, 0.0, 1.0),
                abs(forward.y) > 0.92,
            );
            let right = bolt_safe_normalize(cross(up_ref, forward));
            let cam_up = cross(forward, right);
            world_pos = center + (right * cx + cam_up * sy) * radius;
        }
        return BoltVertexOut(
            bolt_view_proj * vec4<f32>(world_pos, 1.0),
            vec2<f32>(cx, sy),
            in.style.z * strength,
            vec2<f32>(1.0, 1.0),
            kind,
            tier,
        );
    }

    // Recorta (a, b) contra el near plane y w mínimo antes de orientar el billboard.
    let ca = bolt_view_proj * vec4<f32>(in.a, 1.0);
    let cb = bolt_view_proj * vec4<f32>(in.b, 1.0);
    var interval = bolt_clip_interval(
        bolt_near_dist(ca, reversed),
        bolt_near_dist(cb, reversed),
        0.0,
        1.0,
    );
    interval = bolt_clip_interval(
        ca.w - BOLT_MIN_CLIP_W,
        cb.w - BOLT_MIN_CLIP_W,
        interval.x,
        interval.y,
    );
    if interval.x >= interval.y - 1.0e-5 {
        return bolt_cull();
    }

    let p0 = mix(in.a, in.b, interval.x);
    let p1 = mix(in.a, in.b, interval.y);
    let delta = p1 - p0;
    let seg_len = length(delta);
    if seg_len < 1.0e-4 {
        return bolt_cull();
    }
    let axis = delta / seg_len;
    let mid = 0.5 * (p0 + p1);
    var side = cross(eye - mid, axis);
    if dot(side, side) < 1.0e-6 {
        let fallback = select(
            vec3<f32>(0.0, 0.0, 1.0),
            vec3<f32>(1.0, 0.0, 0.0),
            abs(axis.z) > 0.9,
        );
        side = cross(fallback, axis);
    }
    side = bolt_safe_normalize(side);

    // Grosor en mundo con piso angular para que los rayos lejanos sigan siendo nítidos
    // y límite cercano para no cubrir la pantalla cuando el jugador está junto al arco.
    let r0 = mix(in.style.x, in.style.y, interval.x);
    let r1 = mix(in.style.x, in.style.y, interval.y);
    let i0 = mix(in.style.z, in.style.w, interval.x) * strength;
    let i1 = mix(in.style.z, in.style.w, interval.y) * strength;
    let ang_factor = mix(0.014, 0.0075, clamp(tier * 0.5, 0.0, 1.0));
    let d0 = length(eye - p0);
    let d1 = length(eye - p1);
    let hw0 = min(max(r0, d0 * ang_factor), max(0.03, d0 * 0.26));
    let hw1 = min(max(r1, d1 * ang_factor), max(0.03, d1 * 0.26));

    let cap_limit_a = select(0.0, hw0, interval.x <= 1.0e-5);
    let cap_limit_b = select(0.0, hw1, interval.y >= 1.0 - 1.0e-5);
    let cap_a = bolt_fit_cap(p0, -axis, cap_limit_a, reversed);
    let cap_b = bolt_fit_cap(p1, axis, cap_limit_b, reversed);

    let is_end = cy > 0.5;
    let base_pos = select(p0 - axis * cap_a, p1 + axis * cap_b, is_end);
    let hw = select(hw0, hw1, is_end);
    let world_pos = base_pos + side * (cx * hw);
    let uv_y = select(-cap_a / seg_len, 1.0 + cap_b / seg_len, is_end);
    let cap_scales = vec2<f32>(seg_len / max(hw0, 1.0e-4), seg_len / max(hw1, 1.0e-4));

    return BoltVertexOut(
        bolt_view_proj * vec4<f32>(world_pos, 1.0),
        vec2<f32>(cx, uv_y),
        select(i0, i1, is_end),
        cap_scales,
        kind,
        tier,
    );
}

@fragment
fn fs_lightning(in: BoltVertexOut) -> @location(0) vec4<f32> {
    let core_rgb = vec3<f32>(3.0, 3.05, 3.35);
    let corona_rgb = vec3<f32>(0.65, 0.71, 1.22);
    let halo_rgb = vec3<f32>(0.32, 0.27, 0.68);

    var rgb: vec3<f32>;
    if in.kind < 0.5 {
        let dv_a = max(0.0 - in.uv.y, 0.0) * in.cap_scales.x;
        let dv_b = max(in.uv.y - 1.0, 0.0) * in.cap_scales.y;
        let end_dist = max(dv_a, dv_b);
        let r = sqrt(in.uv.x * in.uv.x + end_dist * end_dist);
        let edge = 1.0 - smoothstep(0.75, 1.0, r);
        let fall = clamp(1.0 - r, 0.0, 1.0);
        let core_k = select(154.0, 208.0, in.tier < 0.5);
        let core = exp(-r * r * core_k);
        let corona = exp(-r * r * 29.0);
        let halo = fall * fall * edge;
        rgb = (core_rgb * core + corona_rgb * corona * 0.43 + halo_rgb * halo * 0.32)
            * in.intensity;
    } else if in.kind < 1.5 {
        let r = length(in.uv);
        let edge = 1.0 - smoothstep(0.75, 1.0, r);
        let fall = clamp(1.0 - r, 0.0, 1.0);
        let core = exp(-r * r * 28.0);
        let corona = exp(-r * r * 6.5);
        let halo = fall * fall * edge;
        rgb = (core_rgb * core * 1.15 + corona_rgb * corona * 0.68 + halo_rgb * halo * 0.45)
            * in.intensity;
    } else if in.kind < 2.5 {
        let r = length(in.uv);
        let edge = 1.0 - smoothstep(0.72, 1.0, r);
        let fall = clamp(1.0 - r, 0.0, 1.0);
        let core = exp(-r * r * 14.0);
        let halo = fall * fall * edge;
        rgb = (vec3<f32>(1.6, 1.65, 2.2) * core * 0.75 + corona_rgb * halo * 0.42 + halo_rgb * halo * 0.35)
            * in.intensity;
    } else {
        let r = length(in.uv);
        let edge = 1.0 - smoothstep(0.70, 1.0, r);
        let fall = clamp(1.0 - r, 0.0, 1.0);
        let corona = exp(-r * r * 4.5);
        let halo = fall * fall * edge;
        rgb = (corona_rgb * corona * 0.40 + halo_rgb * halo * 0.38) * in.intensity;
    }

    let peak = max(max(rgb.r, rgb.g), rgb.b);
    if peak <= 0.002 {
        discard;
    }
    return vec4<f32>(finish_lightning(rgb, in.clip.xy), 1.0);
}
