// Shader del mundo (WGSL). Un solo par vertex/fragment para todo el terreno.
// Vértice de 8 B: pos.xy (u16x2) + pos.z (u16) + meta (u16).
struct Camera {
    view_proj: mat4x4<f32>,
};
@group(0) @binding(0) var<uniform> cam: Camera;

// Origen de la sección: llega por uniform con dynamic offset (uno por sección dibujada).
struct SectionOrigin {
    origin: vec4<f32>,
};
@group(1) @binding(0) var<uniform> sec: SectionOrigin;

// F4 · P4: array de bloques A32 (256 capas, 6 mips) y su sampler (spec §5.3).
@group(2) @binding(0) var tiles: texture_2d_array<f32>;
@group(2) @binding(1) var tiles_smp: sampler;

struct VsIn {
    @location(0) pos_xy: vec2<u32>,
    @location(1) pos_z: u32,
    @location(2) packed: u32,
};

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    // Los enteros entre etapas DEBEN ser flat (no se interpolan).
    @location(0) @interpolate(flat) normal: u32,
    // F4-P5: capa horneada por cara en CPU; se conservan las ubicaciones de P4.
    @location(1) @interpolate(flat) layer: u32,
    // UV suave: 1 unidad de mundo = 1 baldosa (spec §6.2).
    @location(2) uv: vec2<f32>,
};

// F4 · P6: UV de la cara derivada de la posición de MUNDO (spec §6.2).
// El plano de la cara elige los dos ejes y el signo de v: ±X = (z, -y), ±Y = (x, z),
// ±Z = (x, -y). No hace falta fract(): el sampler usa AddressMode::Repeat y una unidad
// de mundo equivale a una repetición del tile.
fn face_uv(n: u32, p: vec3<f32>) -> vec2<f32> {
    switch n {
        case 6u, 7u: { return vec2<f32>(p.x, -p.y); }
        case 0u, 1u: { return vec2<f32>(p.z, -p.y); }
        case 2u, 3u: { return vec2<f32>(p.x, p.z); }
        default: { return vec2<f32>(p.x, -p.y); }
    }
}

// F4 · P6: multiplicadores LINEALES por normal (spec §6.3). No son valores sRGB:
// la textura llega decodificada y el target sRGB vuelve a codificar al final.
// +Y = 1.00, -Y = 0.42, +X = 0.86, -X = 0.70, +Z = 0.80, -Z = 0.64.
fn face_shade(n: u32) -> f32 {
    switch n {
        case 6u, 7u: { return 1.00; }
        case 2u: { return 1.00; }
        case 3u: { return 0.42; }
        case 0u: { return 0.86; }
        case 1u: { return 0.70; }
        case 4u: { return 0.80; }
        default: { return 0.64; }
    }
}

@vertex
fn vs_main(in: VsIn) -> VsOut {
    var out: VsOut;
    // Las posiciones vienen locales a la sección; el origen la coloca en el mundo.
    // F6: solo la ruta fina marca pos.x; los cubos legacy conservan bytes y escala.
    let fine = (in.pos_xy.x & 32768u) != 0u;
    let local = vec3<f32>(f32(in.pos_xy.x & 32767u), f32(in.pos_xy.y), f32(in.pos_z));
    let scale = sec.origin.w;
    let p = local * select(scale, 0.125 * scale, fine) + sec.origin.xyz;
    out.clip = cam.view_proj * vec4<f32>(p, 1.0);
    let n = (in.packed >> 13u) & 7u;
    out.normal = n;
    out.layer = in.packed & 8191u;
    out.uv = face_uv(n, p);
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    // textureSample en la raíz del fragment (WGSL lo exige) y sin fract(): con Repeat el
    // hardware hace el módulo y las derivadas quedan continuas (spec §6.4-1 y §6.4-2).
    let texel = textureSample(tiles, tiles_smp, in.uv, i32(in.layer));
    // Solo las plantas usan alfa: dos planos sin fondo, depth-write activo y sin blend.
    // El muestreo permanece fuera de la condición para conservar las derivadas.
    if in.normal >= 6u && texel.a < 0.5 { discard; }
    return vec4<f32>(texel.rgb * face_shade(in.normal), 1.0);
}
