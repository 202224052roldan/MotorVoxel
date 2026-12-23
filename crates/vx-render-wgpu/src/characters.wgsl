struct Camera { view_proj: mat4x4<f32> }
@group(0) @binding(0) var<uniform> cam: Camera;
struct Vertex {
    @location(0) position: vec4<i32>,
    @location(1) color: vec4<f32>,
    @location(2) normal: vec4<i32>,
    @builtin(instance_index) instance: u32,
}
struct Surface {
    @builtin(position) position: vec4<f32>,
    @location(0) color: vec4<f32>,
}

@vertex
fn vs_main(v: Vertex) -> Surface {
    let stride = (u32(v.normal.w) & 255u) + 1u;
    let bone = bones[stride*v.instance+u32(v.position.w)];
    let world = bone * vec4<f32>(vec3<f32>(v.position.xyz)/32.,1.);
    let normal = normalize((bone * vec4<f32>(vec3<f32>(v.normal.xyz),0.)).xyz);
    let diffuse = 0.56 + 0.44*max(0.,dot(normal,normalize(vec3<f32>(0.45,1.,-0.4))));
    let linear = pow(v.color.rgb,vec3<f32>(2.2));
    var s: Surface;
    s.position = cam.view_proj * world;
    s.color = vec4<f32>(linear * diffuse, v.color.a);
    return s;
}

@fragment
fn fs_main(s: Surface) -> @location(0) vec4<f32> {return s.color;}
