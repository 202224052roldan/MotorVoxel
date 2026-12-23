// Ruta de calidad del agua ×1. Las funciones de niebla y acabado son las del terreno.
@fragment
fn fs_quality(in: VsOut) -> @location(0) vec4<f32> {
    let surface = water_surface(in);
    var fog = fog_factor_quality(in.world);
    // La malla lejana omite la niebla vertical (`sec.origin.w > 1`): en la franja el agua ×1
    // se apaga igual, o el color no coincidiría al cruzar el borde.
    let edge = water_edge_fade(in.world);
    if edge > 0.0 {
        fog = mix(fog, fog_factor_quality_with_vertical(in.world, false), edge);
    }
    var color = surface.rgb;
    if fog > 0.0 {
        color = mix(color, fog_color_quality(in.position), fog);
    }
    if quality_on(QUALITY_TONEMAP) {
        color = tonemap_shoulder(color);
    }
    if quality_on(QUALITY_DITHER) {
        color = apply_dither_fast(color, in.position.xy);
    }
    return vec4<f32>(color, mix(surface.a, 1.0, fog));
}
