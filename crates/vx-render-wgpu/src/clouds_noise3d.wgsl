// Ruido 3D de las nubes volumétricas (ADR-010, fase B). Un dispatch al arrancar.
//
// Réplica exacta de `vx_render::clouds::volume` (mismas operaciones y en el mismo orden);
// los tests comparan ambos con tolerancia porque la GPU puede fusionar multiplicaciones y
// sumas. Escribe en un buffer de almacenamiento (RGBA8 empaquetado, filas de 256 B) que luego
// se copia a la textura 3D: las texturas 3D de almacenamiento no son fiables en todos los
// backends (en el GL de wgpu solo se escribe la capa 0).

struct NoiseParams {
    size: u32,
    seed: u32,
    kind: u32,       // 0 = forma, 1 = erosión
    row_texels: u32, // texeles por fila del buffer (filas rellenadas a 256 B)
    z_base: u32,     // primera capa z de esta tanda
    pad0: u32,
    pad1: u32,
    pad2: u32,
};
@group(0) @binding(0) var<uniform> params: NoiseParams;
@group(0) @binding(1) var<storage, read_write> texels: array<u32>;

fn hash3(x: u32, y: u32, z: u32, seed: u32) -> u32 {
    var v = (x * 0x8da6b343u) ^ (y * 0xd8163841u) ^ (z * 0xcb1ab31fu) ^ seed;
    v = v ^ (v >> 16u);
    v = v * 0x7feb352du;
    v = v ^ (v >> 15u);
    v = v * 0x846ca68bu;
    return v ^ (v >> 16u);
}

fn wrap(i: i32, period: i32) -> u32 {
    return u32(((i % period) + period) % period);
}

fn gradient(h: u32) -> vec3<f32> {
    switch h % 12u {
        case 0u: { return vec3<f32>(1.0, 1.0, 0.0); }
        case 1u: { return vec3<f32>(-1.0, 1.0, 0.0); }
        case 2u: { return vec3<f32>(1.0, -1.0, 0.0); }
        case 3u: { return vec3<f32>(-1.0, -1.0, 0.0); }
        case 4u: { return vec3<f32>(1.0, 0.0, 1.0); }
        case 5u: { return vec3<f32>(-1.0, 0.0, 1.0); }
        case 6u: { return vec3<f32>(1.0, 0.0, -1.0); }
        case 7u: { return vec3<f32>(-1.0, 0.0, -1.0); }
        case 8u: { return vec3<f32>(0.0, 1.0, 1.0); }
        case 9u: { return vec3<f32>(0.0, -1.0, 1.0); }
        case 10u: { return vec3<f32>(0.0, 1.0, -1.0); }
        default: { return vec3<f32>(0.0, -1.0, -1.0); }
    }
}

fn fade(t: f32) -> f32 {
    return t * t * t * (t * (t * 6.0 - 15.0) + 10.0);
}

fn lerp1(a: f32, b: f32, t: f32) -> f32 {
    return a + (b - a) * t;
}

fn corner(base: vec3<i32>, f: vec3<f32>, d: vec3<i32>, period: i32, seed: u32) -> f32 {
    let h = hash3(
        wrap(base.x + d.x, period),
        wrap(base.y + d.y, period),
        wrap(base.z + d.z, period),
        seed,
    );
    let g = gradient(h);
    return g.x * (f.x - f32(d.x)) + g.y * (f.y - f32(d.y)) + g.z * (f.z - f32(d.z));
}

fn perlin3(p: vec3<f32>, period: u32, seed: u32) -> f32 {
    let scaled = p * f32(period);
    let cell = floor(scaled);
    let f = scaled - cell;
    let base = vec3<i32>(cell);
    let pi = i32(period);
    let u = vec3<f32>(fade(f.x), fade(f.y), fade(f.z));
    let x00 = lerp1(corner(base, f, vec3<i32>(0, 0, 0), pi, seed), corner(base, f, vec3<i32>(1, 0, 0), pi, seed), u.x);
    let x10 = lerp1(corner(base, f, vec3<i32>(0, 1, 0), pi, seed), corner(base, f, vec3<i32>(1, 1, 0), pi, seed), u.x);
    let x01 = lerp1(corner(base, f, vec3<i32>(0, 0, 1), pi, seed), corner(base, f, vec3<i32>(1, 0, 1), pi, seed), u.x);
    let x11 = lerp1(corner(base, f, vec3<i32>(0, 1, 1), pi, seed), corner(base, f, vec3<i32>(1, 1, 1), pi, seed), u.x);
    let y0 = lerp1(x00, x10, u.y);
    let y1 = lerp1(x01, x11, u.y);
    return clamp(lerp1(y0, y1, u.z) * 0.5 + 0.5, 0.0, 1.0);
}

fn worley3(p: vec3<f32>, period: u32, seed: u32) -> f32 {
    let scaled = p * f32(period);
    let cell = floor(scaled);
    let f = scaled - cell;
    let base = vec3<i32>(cell);
    let pi = i32(period);
    var best = 4.0;
    for (var dz = -1; dz <= 1; dz = dz + 1) {
        for (var dy = -1; dy <= 1; dy = dy + 1) {
            for (var dx = -1; dx <= 1; dx = dx + 1) {
                let h = hash3(wrap(base.x + dx, pi), wrap(base.y + dy, pi), wrap(base.z + dz, pi), seed);
                let px = f32(h & 1023u) * (1.0 / 1024.0);
                let py = f32((h >> 10u) & 1023u) * (1.0 / 1024.0);
                let pz = f32((h >> 20u) & 1023u) * (1.0 / 1024.0);
                let ox = f32(dx) + px - f.x;
                let oy = f32(dy) + py - f.y;
                let oz = f32(dz) + pz - f.z;
                best = min(best, ox * ox + oy * oy + oz * oz);
            }
        }
    }
    return 1.0 - min(sqrt(best), 1.0);
}

@compute @workgroup_size(4, 4, 4)
fn cs_main(@builtin(global_invocation_id) local_id: vec3<u32>) {
    let gid = vec3<u32>(local_id.x, local_id.y, local_id.z + params.z_base);
    let n = params.size;
    if gid.x >= n || gid.y >= n || gid.z >= n {
        return;
    }
    let inv = 1.0 / f32(n);
    let p = (vec3<f32>(gid) + vec3<f32>(0.5, 0.5, 0.5)) * inv;
    let seed = params.seed;
    var out: vec4<f32>;
    if params.kind == 0u {
        let w4 = worley3(p, 4u, seed);
        let w8 = worley3(p, 8u, seed + 1u);
        let w16 = worley3(p, 16u, seed + 2u);
        let billows = perlin3(p, 4u, seed + 3u) * 0.5
            + perlin3(p, 8u, seed + 4u) * 0.3
            + perlin3(p, 16u, seed + 5u) * 0.2;
        let cells = w4 * 0.625 + w8 * 0.25 + w16 * 0.125;
        let low = (1.0 - cells) * 0.55;
        let shape = clamp((billows - low) / (1.0 - low), 0.0, 1.0);
        out = vec4<f32>(shape, w4, w8, w16);
    } else {
        let w8 = worley3(p, 8u, seed + 10u);
        let w16 = worley3(p, 16u, seed + 11u);
        let w32 = worley3(p, 32u, seed + 12u);
        out = vec4<f32>(w8, w16, w32, w8 * 0.625 + w16 * 0.25 + w32 * 0.125);
    }
    // El buffer de staging solo aloja la tanda actual (`local_id.z` en 0..slab).
    let index = (local_id.z * n + gid.y) * params.row_texels + gid.x;
    texels[index] = pack4x8unorm(out);
}
