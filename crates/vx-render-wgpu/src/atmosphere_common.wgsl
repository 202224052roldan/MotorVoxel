// Definición única de cielo y niebla para el fondo y los fragmentos del mundo.
// Todos los colores llegan en lineal; el target sRGB codifica una sola vez.
struct AtmosphereParams {
    params: vec4<f32>,        // k, potencia horizonte, fuerza halo, exponente halo
    fog_margin: vec4<f32>,    // P8: x = borde (f=1), y = ancho horizontal; y=0 apaga.
                              // P8c: z = inicio de la niebla vertical, w = su ancho (0 apaga).
    horizon_color: vec4<f32>, // rgb = horizonte; w = distancia de la perspectiva aérea (0 apaga)
    zenith_color: vec4<f32>,
    sun_color: vec4<f32>,     // rgb = color solar y de la luz; w = borde del detalle ×1
                              // (unidades de mundo; 0 = sin anillo exterior, sin fundido)
    sun_direction: vec4<f32>, // xyz = dirección solar compartida con P4-P6;
                              // w = distancia sin niebla (0 = niebla de P7/P8 exacta).
    quality: vec4<f32>,       // P9 (lo lee quality.wgsl)
    daylight: vec4<f32>,      // fase C: rgb = luz del cielo; w = escala de la perspectiva aérea
    light: vec4<f32>,         // fase C: xyz = luz dominante; w = visibilidad de las estrellas
    light_color: vec4<f32>,   // fase C: rgb = luz directa; w = fracción iluminada de la luna
    moon: vec4<f32>,          // fase C (C5): xyz = dirección de la luna
};
@group(0) @binding(1) var<uniform> atmosphere: AtmosphereParams;

struct AtmosphereFrame {
    inv_view_proj: mat4x4<f32>,
    eye: vec4<f32>,
    viewport: vec4<f32>, // ancho, alto en píxeles
};
@group(0) @binding(2) var<uniform> atmosphere_frame: AtmosphereFrame;

fn safe_normalize(v: vec3<f32>) -> vec3<f32> {
    let length_squared = dot(v, v);
    if length_squared > 1.0e-12 {
        return v * inverseSqrt(length_squared);
    }
    return vec3<f32>(0.0, 1.0, 0.0);
}

fn pixel_ndc(pixel_position: vec4<f32>) -> vec2<f32> {
    let viewport = max(atmosphere_frame.viewport.xy, vec2<f32>(1.0, 1.0));
    return vec2<f32>(
        pixel_position.x / viewport.x * 2.0 - 1.0,
        1.0 - pixel_position.y / viewport.y * 2.0,
    );
}

// Reconstruye el mismo rayo para el fondo y para cada fragmento de mundo. La diferencia
// entre near y far es correcta tanto en perspectiva como en ortográfica: en la primera
// describe la recta que sale del ojo y en la segunda conserva la dirección paralela. Si un
// plano lejano está en el infinito, su w=0 ya representa una dirección homogénea válida.
fn view_direction(pixel_position: vec4<f32>) -> vec3<f32> {
    let ndc = pixel_ndc(pixel_position);
    let reversed = atmosphere_frame.viewport.w > 0.5;
    let near_z = select(0.0, 1.0, reversed);
    let far_z = select(1.0, 0.0, reversed);
    let near_clip = atmosphere_frame.inv_view_proj * vec4<f32>(ndc, near_z, 1.0);
    let far_clip = atmosphere_frame.inv_view_proj * vec4<f32>(ndc, far_z, 1.0);
    let near_finite = abs(near_clip.w) > 1.0e-6;
    let far_finite = abs(far_clip.w) > 1.0e-6;
    if near_finite && far_finite {
        let near_world = near_clip.xyz / near_clip.w;
        let far_world = far_clip.xyz / far_clip.w;
        return safe_normalize(far_world - near_world);
    }
    if !far_finite {
        return safe_normalize(far_clip.xyz);
    }
    if !near_finite {
        return safe_normalize(-near_clip.xyz);
    }
    return vec3<f32>(0.0, 1.0, 0.0);
}

// Altura solar (componente y) en la que empieza y termina la rampa que apaga los
// términos solares. Con el sol alto vale exactamente 1 y la imagen diurna no cambia.
const SUN_ABOVE_LOW: f32 = -0.02;
const SUN_ABOVE_HIGH: f32 = 0.04;

// Cuánto ilumina el sol el cielo: 0 cuando está bajo el horizonte y 1 cuando está alto.
// La rampa es suave para no cortar el amanecer ni el atardecer de golpe.
fn sun_above_horizon(sun_direction: vec3<f32>) -> f32 {
    let sun_dir = safe_normalize(sun_direction);
    return smoothstep(SUN_ABOVE_LOW, SUN_ABOVE_HIGH, sun_dir.y);
}

// Gradiente del cielo (horizonte -> cenit), sin ningún término solar. Recibe una
// dirección YA normalizada: cielo y niebla comparten esta definición para que el borde
// del streaming no tenga costura.
fn sky_gradient(d: vec3<f32>) -> vec3<f32> {
    let horizon = clamp(d.y * 0.5 + 0.5, 0.0, 1.0);
    let gradient = pow(horizon, atmosphere.params.y);
    return mix(atmosphere.horizon_color.rgb, atmosphere.zenith_color.rgb, gradient);
}

fn sky_color(direction: vec3<f32>) -> vec3<f32> {
    let d = safe_normalize(direction);
    let sun_dir = safe_normalize(atmosphere.sun_direction.xyz);
    let sun_alignment = max(dot(d, sun_dir), 0.0);
    // El halo es un término solar: sin sol sobre el horizonte no existe (de noche el
    // `sun_color` sigue siendo la luna, que no debe pintar un resplandor en el cielo).
    let halo = pow(sun_alignment, atmosphere.params.w) * atmosphere.params.z
        * sun_above_horizon(sun_dir);
    return sky_gradient(d) + atmosphere.sun_color.rgb * halo;
}

// F13-P8c (D13-5): rampa de niebla vertical. Vale 0 antes de (inicio - ancho) y 1 en
// `inicio`; en los mundos verticales el juego fija inicio = M/2 · 32, el corte de la
// ventana de malla vertical, para fundirlo con el cielo. Con ancho 0 devuelve 0 y la
// imagen sigue siendo la de P7/P8 exacta.
fn vertical_fog_factor(world: vec3<f32>) -> f32 {
    let width = atmosphere.fog_margin.w;
    if width <= 0.0 {
        return 0.0;
    }
    let start = atmosphere.fog_margin.z;
    if start < width {
        return 0.0;
    }
    let dy = abs(world.y - atmosphere_frame.eye.y);
    return clamp((dy - (start - width)) / width, 0.0, 1.0);
}

// Distancia al cuadrado que cuenta para la niebla exponencial: descuenta el tramo
// despejado de `sun_direction.w`. Con 0 devuelve la misma distancia sin pasar por sqrt,
// así la imagen sin tramo despejado no cambia ni un byte.
fn fog_distance_squared(distance_squared: f32) -> f32 {
    let start = atmosphere.sun_direction.w;
    if start <= 0.0 {
        return distance_squared;
    }
    let shifted = max(sqrt(distance_squared) - start, 0.0);
    return shifted * shifted;
}

fn fog_factor_with_vertical(world: vec3<f32>, apply_vertical: bool) -> f32 {
    let delta = world - atmosphere_frame.eye.xyz;
    let raw_distance_squared = dot(delta, delta);
    let distance_squared = min(max(raw_distance_squared, 0.0), 1.0e30);
    let exponent = min(fog_distance_squared(distance_squared) * atmosphere.params.x, 128.0);
    let base = clamp(1.0 - exp2(-exponent), 0.0, 1.0);
    // P8: margen horizontal opcional (solo niebla). Rampa lineal en distancia de mundo
    // que vale 0 antes de (borde - ancho) y 1 exactamente en el borde geométrico del
    // streaming, de modo que la última franja de terreno se funde con el cielo y el
    // corte deja de verse. Con ancho 0 la función devuelve exactamente el factor de
    // P7: la imagen sin margen no cambia ni un byte.
    let margin_width = atmosphere.fog_margin.y;
    // PR 2 (LOD): las secciones escaladas (`origin.w > 1`) omiten la niebla vertical para
    // no fundir terreno lejano alto/bajo que cubre fuera de la ventana de detalle.
    var vertical = 0.0;
    if apply_vertical {
        vertical = vertical_fog_factor(world);
    }
    if margin_width <= 0.0 {
        return max(base, vertical);
    }
    let distance = sqrt(distance_squared);
    let begin = atmosphere.fog_margin.x - margin_width;
    let ramp = clamp((distance - begin) / margin_width, 0.0, 1.0);
    return max(base, max(ramp, vertical));
}

// Fase C: luz del cielo y luz directa de la hora sobre una superficie. De día
// (`daylight.rgb` = `light_color.rgb` = 1) da exactamente `sky_curve · (0,55 + 0,45 · direct)`,
// la fórmula de siempre. Las antorchas y las luces de bloque no pasan por aquí.
fn sky_lighting(sky_curve: f32, direct: f32) -> vec3<f32> {
    return sky_curve * (0.55 * atmosphere.daylight.rgb + 0.45 * direct * atmosphere.light_color.rgb);
}

fn fog_factor(world: vec3<f32>) -> f32 {
    return fog_factor_with_vertical(world, true);
}

// Perspectiva aérea: bruma pastel que aclara la lejanía sin taparla. Deben coincidir con
// vx_render::atmosphere (AERIAL_MAX, AERIAL_TINT, AERIAL_LIGHTEN); la prueba CPU lo fija.
const AERIAL_MAX: f32 = 0.45;
const AERIAL_TINT: vec3<f32> = vec3<f32>(0.80, 0.70, 0.95);
const AERIAL_LIGHTEN: f32 = 0.5;

// `sky` es la luz de cielo del fragmento (0..1): dentro de una cueva no hay bruma que
// aclare. Con la distancia a 0 devuelve el color sin tocar (imagen de P7/P8 exacta).
fn aerial_perspective(color: vec3<f32>, world: vec3<f32>, sky: f32) -> vec3<f32> {
    let half_distance = atmosphere.horizon_color.w;
    if half_distance <= 0.0 {
        return color;
    }
    let delta = world - atmosphere_frame.eye.xyz;
    let distance_squared = min(max(dot(delta, delta), 0.0), 1.0e30);
    // Curva cuadrática en la distancia: lo cercano queda nítido y la bruma crece lejos.
    let ratio_squared = fog_distance_squared(distance_squared) / (half_distance * half_distance);
    // Fase C: de noche no hay bruma pastel (`daylight.w` = 0); de día vale 1 y no cambia nada.
    let amount = AERIAL_MAX * (1.0 - exp2(-ratio_squared)) * clamp(sky, 0.0, 1.0)
        * atmosphere.daylight.w;
    let haze = mix(atmosphere.horizon_color.rgb, AERIAL_TINT, AERIAL_LIGHTEN);
    return mix(color, haze, amount);
}

fn fog_color(pixel_position: vec4<f32>) -> vec3<f32> {
    return sky_color(view_direction(pixel_position));
}

// Constantes y modelo de superficie de agua compartidos entre `water.wgsl` (×1),
// las macro-secciones LOD (`world_lit_*_atmosphere*`) y el horizonte (`horizon.wgsl`).
const WATER_SIGMA: vec3<f32> = vec3<f32>(0.45, 0.12, 0.05);
const WATER_SHALLOW: vec3<f32> = vec3<f32>(0.10, 0.42, 0.46);
const WATER_DEEP: vec3<f32> = vec3<f32>(0.015, 0.14, 0.26);
const WATER_F0: f32 = 0.02;
// Capa de `TileId::Water` en el atlas (validado en compilación en `world_pipeline.rs`).
const WATER_LAYER: u32 = 5u;
// Luminancia lineal media de `TileId::Water` para el horizonte (sin muestreo de atlas).
const WATER_MEAN_PATTERN_LUMA: f32 = 0.28;

fn water_fresnel(cos_view: f32) -> f32 {
    return WATER_F0 + (1.0 - WATER_F0) * pow(1.0 - cos_view, 5.0);
}

// Decodifica la profundidad en bloques desde los 3 bits bajos de `flags` de `VertexLight`
// (cubos `0..=7` emitidos por `vx_mesh::lod::water_depth_bucket`).
fn water_depth_from_bucket(bucket: u32) -> f32 {
    switch bucket & 7u {
        case 0u: { return 1.0; }
        case 1u: { return 2.5; }
        case 2u: { return 5.0; }
        case 3u: { return 9.0; }
        case 4u: { return 15.0; }
        case 5u: { return 24.0; }
        case 6u: { return 36.0; }
        default: { return 48.0; }
    }
}

// Tramo de `vx_mesh::lod::water_depth_bucket` al que corresponde un espesor continuo de
// columna (en bloques): los mismos umbrales con los que el mallador macro elige la cubeta.
// `WATER_MAX_COLUMN_DEPTH` es el tope del `pad` del agua ×1 (255 octavos); por encima, la
// columna real es más honda que lo que el vértice puede contar y cae en la cubeta máxima,
// que es la del mar abierto (>= 41 bloques).
const WATER_MAX_COLUMN_DEPTH: f32 = 31.875;

fn water_depth_bucket_from_thickness(thickness: f32) -> u32 {
    let depth = max(thickness, 0.0);
    if depth >= WATER_MAX_COLUMN_DEPTH {
        return 7u;
    }
    if depth < 2.0 {
        return 0u;
    }
    if depth < 4.0 {
        return 1u;
    }
    if depth < 7.0 {
        return 2u;
    }
    if depth < 12.0 {
        return 3u;
    }
    if depth < 19.0 {
        return 4u;
    }
    if depth < 29.0 {
        return 5u;
    }
    if depth < 41.0 {
        return 6u;
    }
    return 7u;
}

// Profundidad con la que la malla lejana evaluaría esta misma columna.
fn water_distant_depth(thickness: f32) -> f32 {
    return water_depth_from_bucket(water_depth_bucket_from_thickness(thickness));
}

// Ancho de la franja de fundido del agua ×1 hacia la lejana, en unidades de mundo. Debe
// coincidir con `vx_render::atmosphere::WATER_EDGE_FADE_WIDTH` (prueba CPU lo fija).
const WATER_EDGE_FADE_WIDTH: f32 = 64.0;

// Niveles de cielo que la celda de agua no deja pasar: `vx_core::sky::transmission_cost`
// del agua vale 1, así que la luz de cielo que llega a la celda de agua es un nivel menor
// que la de la celda de aire de encima. La malla ×1 lee la celda de agua y la lejana la de
// arriba: la franja suma este nivel para que las dos vean el mismo cielo.
const WATER_SKY_LEVELS_HIDDEN: f32 = 1.0 / 15.0;

// Fundido del borde del detalle: 0 dentro del anillo ×1 (nada cambia) y 1 desde el radio del
// detalle, medido en planta desde el ojo. La malla ×1 llega una columna más allá de ese radio
// (la escalera de celdas 2×2 del reparto LOD), así que ahí ya sale fundida del todo. Con el
// borde a 0 (presets sin anillo ×2/×4) devuelve 0 y el agua cercana es la de siempre.
fn water_edge_fade(world: vec3<f32>) -> f32 {
    let edge = atmosphere.sun_color.w;
    if !(edge > 0.0) {
        return 0.0;
    }
    let delta = world.xz - atmosphere_frame.eye.xz;
    let horizontal = sqrt(dot(delta, delta));
    let start = max(edge - WATER_EDGE_FADE_WIDTH, 0.0);
    return smoothstep(start, edge, horizontal);
}

// Color lineal de la superficie de agua lejana (antes de perspectiva aérea y niebla),
// con las mismas constantes Beer-Lambert, Fresnel de Schlick y destello solar que `water.wgsl`.
fn water_distant_surface(
    pixel_position: vec4<f32>,
    depth_blocks: f32,
    sky: f32,
    pattern_luma: f32,
) -> vec3<f32> {
    let view = view_direction(pixel_position);
    var normal = vec3<f32>(0.0, 1.0, 0.0);
    if dot(normal, -view) < 0.0 {
        normal = -normal;
    }
    let cos_view = clamp(dot(-view, normal), 0.05, 1.0);
    let thickness = max(depth_blocks, 0.0) / max(cos_view, 0.25);
    let transmit = exp(-WATER_SIGMA * thickness);
    let body = mix(WATER_DEEP, WATER_SHALLOW, transmit.g) * (0.75 + 0.5 * pattern_luma);
    let sky_amount = pow(clamp(sky, 0.0, 1.0), 1.4);
    // Fase C: la luz del cielo de la hora (1 de día), como el agua cercana.
    let lit = body * (sky_amount * 0.9 + 0.1) * atmosphere.daylight.rgb;
    let fresnel = water_fresnel(cos_view);
    let reflected = reflect(view, normal);
    let reflection = sky_color(reflected) * sky_amount;
    let sun_dir = safe_normalize(atmosphere.light.xyz);
    let glint = pow(max(dot(reflected, sun_dir), 0.0), 220.0) * atmosphere.sun_color.rgb
        * atmosphere.light_color.rgb * sky_amount;
    return mix(lit, reflection, fresnel) + glint;
}
