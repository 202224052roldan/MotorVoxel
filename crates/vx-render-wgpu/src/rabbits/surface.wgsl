@fragment
fn fs_main(s: Surface) -> @location(0) vec4<f32> {
    let color = textureSample(coats, coat_sampler, s.uv, i32(s.light_coat.z)).rgb;
    let sky = pow(s.light_coat.x, 1.4);
    let block = pow(s.light_coat.y, 1.4) * vec3<f32>(1.0, 0.72, 0.42);
    return vec4<f32>(illuminate(s, color * s.ambient, sky, block), 1.0);
}
