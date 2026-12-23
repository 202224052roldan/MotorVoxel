// Shader iluminado del mundo (F7-P4). Un solo par vertex/fragment.
// Vértice de 12 B: los 8 B legacy (pos/meta) + u16 de luz (sky 0..3, block 4..7,
// AO 8..9, flags 10..15) y u16 final de fracciones de las caras recortadas.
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
    @builtin(position) clip: vec4<f32>,
    @location(0) @interpolate(flat) normal: u32,
    @location(1) @interpolate(flat) layer: u32,
    @location(2) uv: vec2<f32>,
    // Cielo y AO se interpolan (son datos por vértice). El bloque también, para P5.
    @location(3) sky: f32,
    @location(4) ao: f32,
    @location(5) block: f32,
};

// UV de cara derivada de la posición de MUNDO, igual que la ruta legacy.
fn face_uv(n: u32, p: vec3<f32>) -> vec2<f32> {
    switch n {
        case 6u, 7u: { return vec2<f32>(p.x, -p.y); }
        case 0u, 1u: { return vec2<f32>(p.z, -p.y); }
        case 2u, 3u: { return vec2<f32>(p.x, p.z); }
        default: { return vec2<f32>(p.x, -p.y); }
    }
}

// Producto N·L del sol con la normal de cara, precomputado para las seis normales.
// Dirección normalizada: (0.36, 0.80, 0.48); solo interesa el hemisferio positivo.
// Las plantas (6/7) reciben un término ambiental sin dirección dominante.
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
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let texel = textureSample(tiles, tiles_smp, in.uv, i32(in.layer));
    if in.normal >= 6u && texel.a < 0.5 {
        discard;
    }
    // Curvas de 16 niveles en LINEAL (x^1.4). La textura llega decodificada de sRGB y el
    // target sRGB vuelve a codificar al final: no hay doble conversión.
    let sky_curve = pow(clamp(in.sky, 0.0, 1.0), 1.4);
    let block_curve = pow(clamp(in.block, 0.0, 1.0), 1.4);
    let sun = sun_dot(in.normal);
    let sky_amount = sky_curve * (0.55 + 0.45 * sun);
    // El canal block queda a 0 en los datos de P4 (emisores = P5), pero el shader lo
    // decodifica y lo usa: la prueba GPU lo ejercita con un bit de bloque distinto de 0.
    let block_amount = block_curve;
    let lights = vec3<f32>(sky_amount, sky_amount, sky_amount)
        + block_amount * vec3<f32>(1.0, 0.72, 0.42);
    // AO convenio P3: 3 = abierto (1.0), 0 = ocluido (0.45). Oscurece, no anula.
    let ao_k = mix(0.45, 1.0, clamp(in.ao, 0.0, 1.0));
    return vec4<f32>(texel.rgb * lights * ao_k, 1.0);
}
