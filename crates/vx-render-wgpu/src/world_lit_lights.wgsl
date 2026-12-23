// Shader iluminado con luces dinámicas móviles (F7-P6).
//
// Es la ruta de P5 más un término aditivo por luz puntual evaluado en el fragment shader.
// La antorcha, proyectiles y mobs NO tocan la rejilla (D4): solo cambian uniforms.
//
// Vértice de 12 B (los 8 B legacy + u16 de luz) y layouts reales:
//   * Grupo 1: origen de la sección (16 B) + índices en 8 vec4<u32> (128 B) + count.
//     El slot mide 256 B por el dynamic offset; el struct WGSL mide 160 B.
//   * Grupo 3: UBO global con cabecera vec4<u32> (x = count) y array<GpuLight, 64>.
//
// El array de índices NO usa array<u32, 32>: en uniform ese tipo tendría stride 16. Se
// empaqueta como vec4<u32> y el fragmento decodifica el índice con >> 2 y & 3.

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
    pos_r: vec4<f32>,   // xyz = centro, w = radio
    color_i: vec4<f32>, // rgb = color*intensidad, w = 1/radio^2
};
struct LightsU {
    header: vec4<u32>,           // x = count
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
    @builtin(position) clip: vec4<f32>,
    @location(0) @interpolate(flat) normal: u32,
    @location(1) @interpolate(flat) layer: u32,
    @location(2) uv: vec2<f32>,
    @location(3) sky: f32,
    @location(4) ao: f32,
    @location(5) block: f32,
    // Posición de mundo para la distancia a cada luz. Los triángulos son planos: la
    // interpolación es exacta en la cara.
    @location(6) world: vec3<f32>,
};

fn face_uv(n: u32, p: vec3<f32>) -> vec2<f32> {
    switch n {
        case 6u, 7u: { return vec2<f32>(p.x, -p.y); }
        case 0u, 1u: { return vec2<f32>(p.z, -p.y); }
        case 2u, 3u: { return vec2<f32>(p.x, p.z); }
        default: { return vec2<f32>(p.x, -p.y); }
    }
}

// Normal real de la cara (0..5) para N·L. Las plantas (6/7) no tienen una normal
// almacenada: se usa +Y como normal ambiental, igual que su término solar precomputado
// en P4/P5; no hay NaN ni direcciones degeneradas.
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
    switch n {
        case 0u: { return 0.36; }
        case 1u: { return 0.0; }
        case 2u: { return 0.80; }
        case 3u: { return 0.0; }
        case 4u: { return 0.48; }
        case 5u: { return 0.0; }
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
    if scale > 1.0 && (in.packed & 8191u) == 5u {
        // Bits 13..15 de la luz: ajuste entero con signo desde el techo grueso.
        p.y += f32(bitcast<i32>(in.light.x << 16u) >> 29) - 0.125;
    }
    out.clip = cam.view_proj * vec4<f32>(p, 1.0);
    let n = (in.packed >> 13u) & 7u;
    out.normal = n;
    out.layer = in.packed & 8191u;
    out.uv = face_uv(n, p);
    let levels = surface_light(in.light);
    out.sky = levels.x;
    out.block = levels.y;
    out.ao = levels.z;
    out.world = p;
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let texel = textureSample(tiles, tiles_smp, in.uv, i32(in.layer));
    if in.normal >= 6u && texel.a < 0.5 {
        discard;
    }

    // La misma luz estática de P4/P5, en lineal y sin doble sRGB.
    let sky_curve = pow(clamp(in.sky, 0.0, 1.0), 1.4);
    let block_curve = pow(clamp(in.block, 0.0, 1.0), 1.4);
    let sun = sun_dot(in.normal);
    let sky_amount = sky_curve * (0.55 + 0.45 * sun);
    let block_amount = block_curve;
    let ambient = vec3<f32>(sky_amount, sky_amount, sky_amount)
        + block_amount * vec3<f32>(1.0, 0.72, 0.42);

    // Falloff acotado: (1 - d²/r²)², exactamente cero fuera de radio y sin 1/d².
    // N·L se calcula con la normal real de la cara; con d²=0 no se llama a inverseSqrt
    // (0*inf sería NaN) y el término direccional queda a cero.
    let normal = face_normal(in.normal);
    var dynamic = vec3<f32>(0.0);
    let count = min(sec.light_count, 32u);
    // Solo se leen las luces activas del frame. El UBO solo sube el prefijo activo, así
    // que un índice obsoleto (>= count global) se ignora: no se convierte en 0, 63 ni en
    // una entrada retirada que aún quede en bytes viejos del buffer.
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
        let t = 1.0 - d2 * light.color_i.w;
        let window = t * t;
        var ndl = 0.0;
        if d2 > 1.0e-8 {
            ndl = max(dot(normal, d * inverseSqrt(d2)), 0.0);
        }
        // ADR-007: 1.0 exacto sin `--light-occlusion` (occlusion_off.wgsl).
        let visible = light_visibility(in.world, normal, light.pos_r.xyz);
        dynamic = dynamic + light.color_i.rgb * (window * (0.35 + 0.65 * ndl)) * visible;
    }

    let total = ambient + dynamic;
    // AO convenio P3: 3 = abierto (1.0), 0 = ocluido (0.45). También modula la dinámica.
    let ao_k = mix(0.45, 1.0, clamp(in.ao, 0.0, 1.0));
    return vec4<f32>(texel.rgb * total * ao_k, 1.0);
}
