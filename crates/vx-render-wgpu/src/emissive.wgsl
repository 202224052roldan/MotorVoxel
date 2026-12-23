// Texturas emisivas: brillo propio por capa de textura (`vx_render::emissive`).
//
// Cada fila es (intensidad, umbral bajo, umbral alto, modo); modo 0 = toda la textura,
// 1 = texeles saturados, 2 = texeles claros. Una fila a ceros no brilla. Solo se añade a
// las rutas con atmósfera; las legacy/P4-P6 no declaran el binding.
@group(0) @binding(4) var<uniform> emissive_layers: array<vec4<f32>, 256>;

// Fracción del albedo que la superficie conserva a oscuras (0 = no brilla).
fn emissive_strength(albedo: vec3<f32>, layer: u32) -> f32 {
    let row = emissive_layers[min(layer, 255u)];
    if row.x <= 0.0 {
        return 0.0;
    }
    if row.w < 0.5 {
        return row.x;
    }
    var signal: f32;
    if row.w < 1.5 {
        signal = max(max(albedo.r, albedo.g), albedo.b) - min(min(albedo.r, albedo.g), albedo.b);
    } else {
        signal = dot(albedo, vec3<f32>(0.2126, 0.7152, 0.0722));
    }
    return row.x * smoothstep(row.y, row.z, signal);
}

// Aplica el brillo propio sobre el color ya iluminado: manda el mayor de los dos, así que
// con luz fuerte la textura no se quema y a oscuras se ve su color. Con brillo 0 devuelve
// `lit` sin tocarlo (la imagen sin tabla es byte a byte la de siempre).
fn apply_emissive(lit: vec3<f32>, albedo: vec3<f32>, layer: u32) -> vec3<f32> {
    let glow = emissive_strength(albedo, layer);
    if glow <= 0.0 {
        return lit;
    }
    return max(lit, albedo * glow);
}
