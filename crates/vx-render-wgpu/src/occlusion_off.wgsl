// Rutas de luces SIN oclusión (P6 tal cual, D12 sin el flag `--light-occlusion`).
//
// Multiplicar por 1.0 es exacto: la imagen es byte a byte la de antes de ADR-007. No declara
// bindings nuevos, así que el grupo 3 sigue teniendo solo el UBO de luces.
fn light_visibility(world: vec3<f32>, normal: vec3<f32>, light: vec3<f32>) -> f32 {
    return 1.0;
}
