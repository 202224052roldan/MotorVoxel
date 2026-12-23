// Interfaz superpuesta (z_JUEGO): rectángulos y texto en píxeles, encima de todo.
//
// `params.x/y` = tamaño del viewport en píxeles; `params.z` = 1 si la superficie es sRGB
// (entonces el color sRGB del vértice se pasa a lineal y el hardware lo vuelve a codificar).

struct OverlayParams {
    params: vec4<f32>,
}

@group(0) @binding(0) var<uniform> overlay: OverlayParams;
@group(0) @binding(1) var atlas: texture_2d<f32>;
@group(1) @binding(0) var tiles: texture_2d_array<f32>;

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
    @location(2) @interpolate(flat) layer: i32,
}

@vertex
fn vs_overlay(
    @location(0) pos: vec2<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) color: vec4<f32>,
) -> VsOut {
    let size = max(overlay.params.xy, vec2<f32>(1.0, 1.0));
    var out: VsOut;
    out.clip = vec4<f32>(pos.x / size.x * 2.0 - 1.0, 1.0 - pos.y / size.y * 2.0, 0.0, 1.0);
    out.uv = uv;
    out.layer = -1;
    if uv.x < 0.0 {
        // Mismo empaquetado que Overlay::tile. Separa la capa antes de interpolar UV.
        let band = floor(-uv.x * 0.5);
        out.layer = i32(band) - 1;
        out.uv.x = -uv.x - 2.0 * band;
    }
    out.color = color;
    return out;
}

fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    let low = c / 12.92;
    let high = pow((c + 0.055) / 1.055, vec3<f32>(2.4));
    return select(high, low, c <= vec3<f32>(0.04045));
}

@fragment
fn fs_overlay(in: VsOut) -> @location(0) vec4<f32> {
    if in.layer >= 0 {
        let size = vec2<i32>(textureDimensions(tiles, 0));
        let coord = clamp(vec2<i32>(in.uv * vec2<f32>(size)), vec2<i32>(0), size - vec2<i32>(1));
        let tile = textureLoad(tiles, coord, in.layer, 0);
        let linear = tile.rgb * srgb_to_linear(in.color.rgb);
        if overlay.params.z > 0.5 {
            return vec4<f32>(linear, in.color.a * tile.a);
        }
        let srgb = select(1.055 * pow(linear, vec3<f32>(1.0 / 2.4)) - 0.055,
                          12.92 * linear, linear <= vec3<f32>(0.0031308));
        return vec4<f32>(srgb, in.color.a * tile.a);
    }
    // Texel exacto del atlas (sin filtrado): los glifos se escalan por enteros.
    let dims = vec2<i32>(textureDimensions(atlas));
    let texel = clamp(vec2<i32>(floor(in.uv)), vec2<i32>(0), dims - vec2<i32>(1));
    let coverage = textureLoad(atlas, texel, 0).r;
    let alpha = in.color.a * coverage;
    if alpha <= 0.0 {
        discard;
    }
    var rgb = in.color.rgb;
    if overlay.params.z > 0.5 {
        rgb = srgb_to_linear(rgb);
    }
    return vec4<f32>(rgb, alpha);
}
