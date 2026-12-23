struct Camera { view_proj: mat4x4<f32> }
@group(0) @binding(0) var<uniform> cam: Camera;
@group(1) @binding(0) var coats: texture_2d_array<f32>;
@group(1) @binding(1) var coat_sampler: sampler;

struct Vertex {
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) joint_ambient: vec2<u32>,
    @location(4) base_yaw: vec4<f32>,
    @location(5) motion: vec4<f32>,
    @location(6) light_coat_pitch: vec4<f32>,
}
struct Surface {
    @builtin(position) pixel: vec4<f32>,
    @location(0) world: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(4) ambient: f32,
    @location(3) @interpolate(flat) light_coat: vec3<f32>,
}

fn turn(angle: f32) -> mat2x2<f32> {
    let cs = cos(angle);
    let sn = sin(angle);
    return mat2x2<f32>(cs, sn, -sn, cs);
}
