// Ruta de calidad F7-P9 sobre P7+P5 (sin luces dinámicas). Se anteponen
// `atmosphere_common.wgsl` y `quality.wgsl` en world_pipeline.rs.
struct Camera {
    view_proj: mat4x4<f32>,
};
@group(0) @binding(0) var<uniform> cam: Camera;

struct SectionOrigin {
    origin: vec4<f32>,
};
@group(1) @binding(0) var<uniform> sec: SectionOrigin;

@group(2) @binding(0) var tiles: texture_2d_array<f32>;
@group(2) @binding(1) var tiles_smp: sampler;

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
    @location(7) @interpolate(flat) sun: f32,
    @location(8) @interpolate(flat) face: vec3<f32>,
    // P9: tintes del ambiente hemisférico, por vértice (planos), no por fragmento.
    @location(9) @interpolate(flat) tint_hemi: vec3<f32>,
    @location(10) @interpolate(flat) tint_sun: vec3<f32>,
    @location(11) @interpolate(flat) flags: u32,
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
        // Plantas (6/7): mismo 0.65 fijo que P4/P5.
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
    out.sun = sun_dot(n);
    out.face = face_normal(n);
    let tints = ambient_tints(out.face);
    out.tint_hemi = tints.hemi;
    out.tint_sun = tints.sun;
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let texel = textureSample(tiles, tiles_smp, in.uv, i32(in.layer));
    if in.normal >= 6u && texel.a < 0.5 {
        discard;
    }
    var color: vec3<f32>;
    if sec.origin.w > 1.0 && in.layer == WATER_LAYER {
        let depth = water_depth_from_bucket(in.flags);
        let pattern_luma = dot(texel.rgb, vec3<f32>(0.3333333));
        color = water_distant_surface(in.position, depth, in.sky, pattern_luma);
    } else {
        let sky_curve = pow(clamp(in.sky, 0.0, 1.0), 1.4);
        let block_curve = pow(clamp(in.block, 0.0, 1.0), 1.4);
        var ambient: vec3<f32>;
        if quality_on(QUALITY_AMBIENT) {
            ambient = ambient_from_tints(AmbientTints(in.tint_hemi, in.tint_sun), in.sun, sky_curve);
        } else {
            ambient = sky_lighting(sky_curve, in.sun);
        }
        let lights = ambient + block_curve * vec3<f32>(1.0, 0.72, 0.42);
        let ao_k = mix(0.45, 1.0, clamp(in.ao, 0.0, 1.0));
        color = texel.rgb * lights * ao_k;
        color = apply_emissive(color, texel.rgb, in.layer);
    }
    color = aerial_perspective(color, in.world, in.sky);
    let fog = fog_factor_quality_with_vertical(in.world, sec.origin.w <= 1.0);
    if fog > 0.0 {
        color = mix(color, fog_color_quality(in.position), fog);
    }
    if quality_on(QUALITY_TONEMAP) {
        color = tonemap_shoulder(color);
    }
    if quality_on(QUALITY_DITHER) {
        color = apply_dither_fast(color, in.position.xy);
    }
    return vec4<f32>(color, 1.0);
}
