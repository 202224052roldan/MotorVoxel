// Ruta P7 sobre P6. `atmosphere_common.wgsl` se antepone en world_pipeline.rs.
struct Camera {
    view_proj: mat4x4<f32>,
};
@group(0) @binding(0) var<uniform> cam: Camera;

struct SectionU {
    origin: vec4<f32>,
    light_index: array<vec4<u32>, 8>,
    light_count: u32,
};
@group(1) @binding(0) var<uniform> sec: SectionU;

@group(2) @binding(0) var tiles: texture_2d_array<f32>;
@group(2) @binding(1) var tiles_smp: sampler;

struct GpuLight {
    pos_r: vec4<f32>,
    color_i: vec4<f32>,
};
struct LightsU {
    header: vec4<u32>,
    data: array<GpuLight, 64>,
};
@group(3) @binding(0) var<uniform> dyn_lights: LightsU;

struct VsIn {
    @location(0) pos_xy: vec2<u32>,
    @location(1) pos_z: u32,
    @location(2) packed: u32,
    @location(3) light: vec2<u32>,
};

struct VsOut {
    @builtin(position) position: vec4<f32>,
    @location(0) @interpolate(flat) normal: u32,
    @location(1) @interpolate(flat) layer: u32,
    @location(2) uv: vec2<f32>,
    @location(3) sky: f32,
    @location(4) ao: f32,
    @location(5) block: f32,
    @location(6) world: vec3<f32>,
    @location(7) @interpolate(flat) flags: u32,
};

fn face_uv(n: u32, p: vec3<f32>) -> vec2<f32> {
    switch n {
        case 6u, 7u: { return vec2<f32>(p.x, -p.y); }
        case 0u, 1u: { return vec2<f32>(p.z, -p.y); }
        case 2u, 3u: { return vec2<f32>(p.x, p.z); }
        default: { return vec2<f32>(p.x, -p.y); }
    }
}

fn face_normal(n: u32) -> vec3<f32> {
    switch n {
        case 0u: { return vec3<f32>(1.0, 0.0, 0.0); }
        case 1u: { return vec3<f32>(-1.0, 0.0, 0.0); }
        case 2u: { return vec3<f32>(0.0, 1.0, 0.0); }
        case 3u: { return vec3<f32>(0.0, -1.0, 0.0); }
        case 4u: { return vec3<f32>(0.0, 0.0, 1.0); }
        case 5u: { return vec3<f32>(0.0, 0.0, -1.0); }
        default: { return vec3<f32>(0.0, 1.0, 0.0); }
    }
}

fn sun_dot(n: u32) -> f32 {
    // Fase C: la luz dominante (el sol de día, la luna de noche); de día es el sol.
    let sun = safe_normalize(atmosphere.light.xyz);
    switch n {
        case 0u: { return max(sun.x, 0.0); }
        case 1u: { return max(-sun.x, 0.0); }
        case 2u: { return max(sun.y, 0.0); }
        case 3u: { return max(-sun.y, 0.0); }
        case 4u: { return max(sun.z, 0.0); }
        case 5u: { return max(-sun.z, 0.0); }
        // Las plantas (6/7) no tienen normal almacenada: P6 usa 0.65 fijo como término
        // ambiental. Se conserva el MISMO valor para que con niebla cero la imagen coincida
        // con P6 también en el follaje.
        default: { return 0.65; }
    }
}

@vertex
fn vs_main(in: VsIn) -> VsOut {
    var out: VsOut;
    let fine = (in.pos_xy.x & 32768u) != 0u;
    let local = vec3<f32>(f32(in.pos_xy.x & 32767u), f32(in.pos_xy.y), f32(in.pos_z));
    let scale = sec.origin.w;
    var p = local * select(scale, 0.125 * scale, fine) + sec.origin.xyz;
    if scale > 1.0 && (in.packed & 8191u) == WATER_LAYER {
        // Bits 13..15 de la luz: ajuste entero con signo desde el techo grueso.
        p.y += f32(bitcast<i32>(in.light.x << 16u) >> 29) - 0.125;
    }
    out.position = cam.view_proj * vec4<f32>(p, 1.0);
    let n = (in.packed >> 13u) & 7u;
    out.normal = n;
    out.layer = in.packed & 8191u;
    out.uv = face_uv(n, p);
    let levels = surface_light(in.light);
    out.sky = levels.x;
    out.block = levels.y;
    out.ao = levels.z;
    out.flags = (in.light.x >> 10u) & 63u;
    out.world = p;
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let texel = textureSample(tiles, tiles_smp, in.uv, i32(in.layer));
    if in.normal >= 6u && texel.a < 0.5 {
        discard;
    }
    var surface: vec3<f32>;
    if sec.origin.w > 1.0 && in.layer == WATER_LAYER {
        let depth = water_depth_from_bucket(in.flags);
        let pattern_luma = dot(texel.rgb, vec3<f32>(0.3333333));
        surface = water_distant_surface(in.position, depth, in.sky, pattern_luma);
    } else {
        let sky_curve = pow(clamp(in.sky, 0.0, 1.0), 1.4);
        let block_curve = pow(clamp(in.block, 0.0, 1.0), 1.4);
        let ambient = sky_lighting(sky_curve, sun_dot(in.normal))
            + block_curve * vec3<f32>(1.0, 0.72, 0.42);

        let normal = face_normal(in.normal);
        var dynamic = vec3<f32>(0.0);
        let count = min(sec.light_count, 32u);
        let global_count = min(dyn_lights.header.x, 64u);
        for (var i: u32 = 0u; i < count; i = i + 1u) {
            let packed = sec.light_index[i >> 2u][i & 3u];
            if packed >= global_count {
                continue;
            }
            let light = dyn_lights.data[packed];
            let d = light.pos_r.xyz - in.world;
            let d2 = dot(d, d);
            let radius = light.pos_r.w;
            if d2 >= radius * radius {
                continue;
            }
            let window = (1.0 - d2 * light.color_i.w);
            var ndl = 0.0;
            if d2 > 1.0e-8 {
                ndl = max(dot(normal, d * inverseSqrt(d2)), 0.0);
            }
            // ADR-007: 1.0 exacto sin `--light-occlusion` (occlusion_off.wgsl).
            let visible = light_visibility(in.world, normal, light.pos_r.xyz);
            dynamic = dynamic + light.color_i.rgb * (window * window * (0.35 + 0.65 * ndl)) * visible;
        }

        let ao_k = mix(0.45, 1.0, clamp(in.ao, 0.0, 1.0));
        surface = apply_emissive(texel.rgb * (ambient + dynamic) * ao_k, texel.rgb, in.layer);
    }
    let lit = aerial_perspective(surface, in.world, in.sky);
    let fog = fog_factor_with_vertical(in.world, sec.origin.w <= 1.0);
    return vec4<f32>(mix(lit, fog_color(in.position), fog), 1.0);
}
