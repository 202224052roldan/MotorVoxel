// Capa 3D local de nieve acumulada en un único draw instanciado.
//
// Cada instancia representa una única cara visible (tapa superior `+Y` o lateral `+X/-X/+Z/-Z`)
// de una celda dentro de la rejilla 32×32, generada desde `vertex_index` (0..6) sin index buffer,
// sin SSBO y con una única textura R8Unorm 128×128 repetible muestreada en LOD 0:
// compatible con Vulkan, DX12, Metal y GL 4.3 (incluidas nubes 2D).

struct SnowParams {
    // rgb = luz lineal día/noche, w = reservado.
    light: vec4<f32>,
    // xy = esquina mínima XZ de la rejilla en espacio de mundo (f32), zw = reservado.
    origin_f: vec4<f32>,
    // xy = misma esquina XZ en complemento a dos (u32) para anclar el patrón al mundo sin deriva.
    origin_i: vec4<u32>,
};

@group(0) @binding(0) var<uniform> snow_view_proj: mat4x4<f32>;
@group(1) @binding(0) var<uniform> snow_params: SnowParams;
@group(1) @binding(1) var snow_noise_tex: texture_2d<f32>;
@group(1) @binding(2) var snow_noise_sampler: sampler;

const SNOW_GRID_CENTER: f32 = 16.0;
const SNOW_EDGE_START: f32 = 13.0;
const SNOW_EDGE_END: f32 = 16.0;
const SNOW_NOISE_SIZE: f32 = 128.0;
const SNOW_NOISE_MASK: u32 = 127u;
const SNOW_NOISE_INV_SIZE: f32 = 1.0 / SNOW_NOISE_SIZE;
// Periodo de la octava gruesa en bloques (2 bloques/texel × 128 texeles = 256).
const SNOW_COARSE_PERIOD_MASK: u32 = 255u;
// Periodo de la octava fina en bloques (0.5 bloques/texel × 128 texeles = 64).
const SNOW_FINE_PERIOD_MASK: u32 = 63u;
// A partir de este espesor (bloques) la tapa cubre por completo la celda sin agujeros.
const SNOW_SOLID_THICKNESS: f32 = 0.055;
// Los laterales alcanzan opacidad plena un poco antes para no abrir grietas en bordes finos.
const SNOW_SIDE_SOLID_THICKNESS: f32 = 0.04;
const SNOW_PATCH_SOFT: f32 = 0.22;

struct SnowVertexIn {
    // x = bottom_y, y = top_y, z = thickness (0..=0.185), w = sx | (sz << 5) | (face << 10)
    // con sx/sz en coordenadas de mundo módulo 32.
    @location(0) geom: vec4<f32>,
};

struct SnowVertexOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) local_xz: vec2<f32>,
    @location(1) cell_frac: vec2<f32>,
    @location(2) @interpolate(flat) thickness: f32,
    @location(3) @interpolate(flat) cell_mod: vec2<u32>,
    @location(4) @interpolate(flat) face: u32,
};

// Mapea la fracción cúbica al centro del texel para que el filtrado bilineal equivalga a value noise.
fn snow_octave_uv(texel: vec2<u32>, frac_in: vec2<f32>) -> vec2<f32> {
    let u = frac_in * frac_in * (vec2<f32>(3.0) - 2.0 * frac_in);
    return (vec2<f32>(texel) + u + vec2<f32>(0.5)) * SNOW_NOISE_INV_SIZE;
}

// Ruido suave de dos octavas (2 bloques y 0.5 bloques) con dos lecturas bilineales en LOD 0:
// continuo en negativos y bordes porque el módulo de mundo se aplica en enteros antes de f32.
fn snow_patch_noise(cell_mod: vec2<u32>, cell_frac_raw: vec2<f32>) -> f32 {
    let f = clamp(cell_frac_raw, vec2<f32>(0.0), vec2<f32>(1.0));

    let coarse_texel = cell_mod >> vec2<u32>(1u);
    let coarse_frac = (vec2<f32>(cell_mod & vec2<u32>(1u)) + f) * 0.5;
    let coarse_uv = snow_octave_uv(coarse_texel, coarse_frac);
    let coarse = textureSampleLevel(snow_noise_tex, snow_noise_sampler, coarse_uv, 0.0).r;

    let s = f * 2.0;
    let sub = vec2<u32>(select(0u, 1u, s.x >= 1.0), select(0u, 1u, s.y >= 1.0));
    let fine_texel = ((cell_mod & vec2<u32>(SNOW_FINE_PERIOD_MASK)) * 2u + sub)
        & vec2<u32>(SNOW_NOISE_MASK);
    let fine_frac = s - vec2<f32>(sub);
    let fine_uv = snow_octave_uv(fine_texel, fine_frac);
    let fine = textureSampleLevel(snow_noise_tex, snow_noise_sampler, fine_uv, 0.0).r;

    let combined = coarse * 0.65 + fine * 0.35;
    return clamp((combined - 0.15) / 0.70, 0.0, 1.0);
}

@vertex
fn vs_snow_cover(
    @builtin(vertex_index) vertex_index: u32,
    in: SnowVertexIn,
) -> SnowVertexOut {
    let code = u32(in.geom.w + 0.5);
    let sx = code & 31u;
    let sz = (code >> 5u) & 31u;
    let face = (code >> 10u) & 7u;
    // Recupera coordenadas locales restando origin_i módulo 32 (válido también con negativos).
    let lx = (sx - snow_params.origin_i.x) & 31u;
    let lz = (sz - snow_params.origin_i.y) & 31u;

    // Dos triángulos CCW (0, 1, 2) y (0, 2, 3) con UV en [0, 1]².
    var u = 0.0;
    var v = 0.0;
    switch vertex_index {
        case 0u: { u = 0.0; v = 0.0; }
        case 1u: { u = 1.0; v = 0.0; }
        case 2u: { u = 1.0; v = 1.0; }
        case 3u: { u = 0.0; v = 0.0; }
        case 4u: { u = 1.0; v = 1.0; }
        default: { u = 0.0; v = 1.0; }
    }

    let fx0 = f32(lx);
    let fz0 = f32(lz);
    let fx1 = fx0 + 1.0;
    let fz1 = fz0 + 1.0;
    let y0 = in.geom.x;
    let y1 = in.geom.y;
    let wall_y = mix(y0, y1, v);

    var local_xz: vec2<f32>;
    var world_y: f32;
    var cell_frac: vec2<f32>;
    switch face {
        // 0: Tapa superior (+Y), CCW vista desde arriba.
        case 0u: {
            local_xz = vec2<f32>(fx0 + u, fz1 - v);
            world_y = y1;
            cell_frac = vec2<f32>(u, 1.0 - v);
        }
        // 1: Lateral +X, CCW visto desde +X.
        case 1u: {
            local_xz = vec2<f32>(fx1, fz1 - u);
            world_y = wall_y;
            cell_frac = vec2<f32>(u, v);
        }
        // 2: Lateral -X, CCW visto desde -X.
        case 2u: {
            local_xz = vec2<f32>(fx0, fz0 + u);
            world_y = wall_y;
            cell_frac = vec2<f32>(u, v);
        }
        // 3: Lateral +Z, CCW visto desde +Z.
        case 3u: {
            local_xz = vec2<f32>(fx0 + u, fz1);
            world_y = wall_y;
            cell_frac = vec2<f32>(u, v);
        }
        // 4: Lateral -Z, CCW visto desde -Z.
        default: {
            local_xz = vec2<f32>(fx1 - u, fz0);
            world_y = wall_y;
            cell_frac = vec2<f32>(u, v);
        }
    }

    let world_pos = vec3<f32>(
        snow_params.origin_f.x + local_xz.x,
        world_y,
        snow_params.origin_f.y + local_xz.y,
    );
    // Módulo entero por 256 sobre el origen antes de convertir a f32 (exacto en negativos).
    let origin_mod = snow_params.origin_i.xy & vec2<u32>(SNOW_COARSE_PERIOD_MASK);
    let cell_mod = (origin_mod + vec2<u32>(lx, lz)) & vec2<u32>(SNOW_COARSE_PERIOD_MASK);
    return SnowVertexOut(
        snow_view_proj * vec4<f32>(world_pos, 1.0),
        local_xz,
        cell_frac,
        in.geom.z,
        cell_mod,
        face,
    );
}

@fragment
fn fs_snow_cover(in: SnowVertexOut) -> @location(0) vec4<f32> {
    let edge_dist = max(
        abs(in.local_xz.x - SNOW_GRID_CENTER),
        abs(in.local_xz.y - SNOW_GRID_CENTER),
    );
    let edge_fade = 1.0 - smoothstep(SNOW_EDGE_START, SNOW_EDGE_END, edge_dist);
    if edge_fade <= 0.004 {
        // Sin descarte en FS ni escritura de profundidad: alpha 0 deja intacto el destino.
        return vec4<f32>(0.0);
    }

    var base_color: vec3<f32>;
    var shade: f32;
    var coverage: f32;
    if in.face == 0u {
        let drift = snow_patch_noise(in.cell_mod, in.cell_frac);
        let fill = clamp(in.thickness / SNOW_SOLID_THICKNESS, 0.0, 1.0);
        // Barrido continuo: `0.0` exacto con `fill = 0` y `1.0` en toda la celda con `fill = 1`.
        let threshold = mix(1.0 + SNOW_PATCH_SOFT, -SNOW_PATCH_SOFT, fill);
        coverage = smoothstep(threshold - SNOW_PATCH_SOFT, threshold + SNOW_PATCH_SOFT, drift);
        base_color = vec3<f32>(0.90, 0.94, 0.99);
        shade = mix(0.95, 1.01, drift);
    } else {
        // Los laterales reciben tinte azul glaciar y contraste suave entre ejes X/Z.
        let is_x = in.face == 1u || in.face == 2u;
        base_color = select(
            vec3<f32>(0.68, 0.78, 0.96),
            vec3<f32>(0.60, 0.71, 0.92),
            is_x,
        );
        shade = mix(0.86, 1.0, clamp(in.cell_frac.y, 0.0, 1.0));
        coverage = smoothstep(0.0, SNOW_SIDE_SOLID_THICKNESS, in.thickness);
    }

    let alpha = coverage * edge_fade;
    if alpha <= 0.004 {
        return vec4<f32>(0.0);
    }
    let rgb = base_color * (snow_params.light.rgb * shade);
    return vec4<f32>(finish_snow(rgb, in.clip.xy), alpha);
}
