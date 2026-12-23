// Triángulo de fondo de la ruta de calidad (F7-P9): mismo contrato de profundidad que
// P7 (z=1, Compare::Equal) y el MISMO cielo que la niebla, más tonemap y dither.
struct SkyOutQuality {
    @builtin(position) clip: vec4<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) index: u32) -> SkyOutQuality {
    var positions = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(3.0, -1.0),
        vec2<f32>(-1.0, 3.0),
    );
    var out: SkyOutQuality;
    out.clip = vec4<f32>(positions[index], SKY_DEPTH, 1.0);
    return out;
}

@fragment
fn fs_main(@builtin(position) pixel: vec4<f32>) -> @location(0) vec4<f32> {
    var color = sky_color_quality(view_direction(pixel));
    if quality_on(QUALITY_TONEMAP) {
        color = tonemap_shoulder(color);
    }
    if quality_on(QUALITY_DITHER) {
        color = apply_dither_fast(color, pixel.xy);
    }
    return vec4<f32>(color, 1.0);
}
