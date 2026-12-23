// Triángulo de fondo: se dibuja AL FINAL del pase, con z=1 y Compare::Equal, así que solo
// cubre los píxeles cuyo depth clear (1.0) sigue intacto, y no escribe profundidad.
struct SkyOut {
    @builtin(position) clip: vec4<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) index: u32) -> SkyOut {
    var positions = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(3.0, -1.0),
        vec2<f32>(-1.0, 3.0),
    );
    var out: SkyOut;
    // Profundidad 1.0: tras el mundo solo pasa en los píxeles que conservaron el clear.
    out.clip = vec4<f32>(positions[index], SKY_DEPTH, 1.0);
    return out;
}

@fragment
fn fs_main(@builtin(position) pixel: vec4<f32>) -> @location(0) vec4<f32> {
    return vec4<f32>(sky_color(view_direction(pixel)), 1.0);
}
