
// Mismo orden que en el mallador. Solo los cortes de la superficie necesitan
// octavos para que la GPU interpole el degradado original sin redondearlo.
fn surface_light(light: vec2<u32>) -> vec3<f32> {
    let whole = vec3<u32>(light.x, light.x >> 4u, light.x >> 8u) & vec3<u32>(15u, 15u, 3u);
    var levels = vec3<f32>(whole);
    if light.y != 0u {
        let fractions = vec3<u32>(light.y, light.y >> 3u, light.y >> 6u) & vec3<u32>(7u);
        levels += vec3<f32>(fractions) * 0.125;
    }
    return levels / vec3<f32>(15.0, 15.0, 3.0);
}
