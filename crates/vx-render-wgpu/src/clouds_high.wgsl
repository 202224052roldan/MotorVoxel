// Pase directo a resolución completa para solo nubes altas (altoestratos/cirros).
//
// Se concatena detrás de `clouds_volumetric.wgsl` (y de `finish_composite`) reutilizando
// `vs_volumetric`, los layouts existentes y `eval_high_layer`, sin raymarch, sin MRT,
// sin historia temporal y sin muestrear las texturas 3D.

@fragment
fn fs_high_only(@builtin(position) pixel: vec4<f32>) -> @location(0) vec4<f32> {
    // La salida y la profundidad comparten tamaño. Conserva el mismo rayo y la
    // misma proyección de distancia que el paso volumétrico, también en ortográfica.
    let eye = atmosphere_frame.eye.xyz;
    let dir = view_direction(pixel);
    if abs(dir.y) <= 0.01 {
        discard;
    }
    let t_high = (clouds.climate.x - eye.y) / dir.y;
    if t_high <= 0.01 {
        discard;
    }

    let reversed = atmosphere_frame.viewport.w > 0.5;
    let raw_depth = textureLoad(depth_tex, vec2<i32>(pixel.xy), 0);
    let is_sky = select(raw_depth >= 1.0 - 1.0e-6, raw_depth <= 1.0e-7, reversed);
    var t_scene = 1.0e9;
    if !is_sky {
        let clip = atmosphere_frame.inv_view_proj * vec4<f32>(pixel_ndc(pixel), raw_depth, 1.0);
        if abs(clip.w) > 1.0e-6 {
            t_scene = dot(clip.xyz / clip.w - eye, dir);
            if t_high >= t_scene {
                discard;
            }
        }
    }

    // `eval_high_layer` solo mezcla con `sky` cuando `|dir.y| < 0,30`.
    var sky = vec3<f32>(0.0, 0.0, 0.0);
    if abs(dir.y) < 0.30 {
        sky = sky_base(dir);
    }

    let high_cloud = eval_high_layer(eye, dir, t_high, t_scene, sky);
    let alpha = clamp(high_cloud.a, 0.0, 1.0);
    if alpha <= 0.001 {
        discard;
    }
    let transmittance = 1.0 - alpha;
    let linear_rgb = clamp(
        high_cloud.rgb,
        vec3<f32>(0.0, 0.0, 0.0),
        vec3<f32>(64.0, 64.0, 64.0),
    );
    let rgb = finish_composite(linear_rgb, pixel.xy);
    return vec4<f32>(rgb * alpha, transmittance);
}
