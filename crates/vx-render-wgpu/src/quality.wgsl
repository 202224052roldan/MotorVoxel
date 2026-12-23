// F7-P9: calidad visual OPT-IN sobre la ruta de P7.
//
// Se concatena DESPUÉS de `atmosphere_common.wgsl` y ANTES del cuerpo de la ruta de
// calidad. El camino por defecto no incluye este archivo: así el shader de P7/P8 sigue
// siendo el mismo texto de antes (y su imagen, byte a byte igual), mientras que esta ruta
// paga las ramas y las funciones extra solo cuando se piden con --lighting-quality.
//
// El estado de calidad llega en un uniform propio (binding 3 del grupo 0): así el
// `AtmosphereParams` de P7/P8 no cambia de tamaño ni de contenido.

// x = máscara de bits, y = punto blanco del tonemap, z = escala de niebla por altura.
@group(0) @binding(3) var<uniform> quality: vec4<f32>;

// Deben coincidir con vx_render::atmosphere (prueba CPU los fija).
const QUALITY_AMBIENT: u32 = 1u;
const QUALITY_TONEMAP: u32 = 2u;
const QUALITY_DITHER: u32 = 4u;
const QUALITY_SUN_DISC: u32 = 8u;
const QUALITY_FOG_HEIGHT: u32 = 16u;
const QUALITY_INSCATTER: u32 = 32u;
const QUALITY_TORCH: u32 = 64u;

const QUALITY_TINT_STRENGTH: f32 = 0.45;
const QUALITY_SUN_TINT_STRENGTH: f32 = 0.85;
const QUALITY_DOME_HORIZON: f32 = 0.40;
const QUALITY_GROUND_BOUNCE: vec3<f32> = vec3<f32>(0.80, 0.50, 0.30);
const QUALITY_INSCATTER_GAIN: f32 = 0.22;
const QUALITY_SUN_DISC_OUTER: f32 = 0.99974;
const QUALITY_SUN_DISC_INNER: f32 = 0.99986;
const QUALITY_SUN_DISC_GAIN: f32 = 2.5;
const QUALITY_TONEMAP_KNEE: f32 = 0.6;
const QUALITY_TORCH_FLICKER: f32 = 0.10;
const QUALITY_TORCH_FLICKER_HZ: f32 = 15.0;
const IGN_WEIGHTS: vec2<f32> = vec2<f32>(0.06711056, 0.00583715);
const IGN_SCALE: f32 = 52.982919;
const LUMA_WEIGHTS: vec3<f32> = vec3<f32>(0.2126, 0.7152, 0.0722);

fn quality_flags() -> u32 {
    return u32(max(quality.x, 0.0) + 0.5);
}

fn quality_on(flag: u32) -> bool {
    return (quality_flags() & flag) != 0u;
}

fn quality_white_point() -> f32 {
    return quality.y;
}

fn fog_height_scale() -> f32 {
    return quality.z;
}

// Tiempo de render que escribe el backend por frame; solo lo lee el parpadeo.
fn render_time() -> f32 {
    return max(atmosphere_frame.viewport.z, 0.0);
}

// Normaliza un color a luminancia 1 y lo mezcla con gris: cambia el COLOR, no el brillo.
// Un color degenerado devuelve gris 1, que es exactamente el término de P7.
fn normalized_tint(color: vec3<f32>, strength: f32) -> vec3<f32> {
    let luminance = dot(color, LUMA_WEIGHTS);
    if !(luminance > 1.0e-6) {
        return vec3<f32>(1.0, 1.0, 1.0);
    }
    return mix(vec3<f32>(1.0, 1.0, 1.0), color / luminance, strength);
}

// Ambiente hemisférico: arriba la cúpula entera (cenit mezclado con horizonte: una cara
// horizontal no ve solo el cenit, y con él solo el suelo al sol salía azul), a los lados el horizonte y abajo un rebote
// cálido del suelo. El término direccional usa el color solar (sol cálido) y el resto la
// paleta del cielo (sombra fría); los dos tintes tienen luminancia 1, así que el brillo
// total es el de P7 (sky_curve * (0.55 + 0.45 * sun_dot)) y lo que cambia es el color.
// Los dos tintes dependen solo de la normal de la cara y de los parámetros del frame, así
// que se calculan UNA vez por vértice (planos) y el fragmento solo multiplica.
struct AmbientTints {
    hemi: vec3<f32>,
    sun: vec3<f32>,
};

fn ambient_tints(normal: vec3<f32>) -> AmbientTints {
    let side_color = atmosphere.horizon_color.rgb;
    let up_color = mix(atmosphere.zenith_color.rgb, side_color, QUALITY_DOME_HORIZON);
    let ground_color = side_color * QUALITY_GROUND_BOUNCE;
    let ny = clamp(normal.y, -1.0, 1.0);
    let up_weight = max(ny, 0.0);
    let down_weight = max(-ny, 0.0);
    let side_weight = 1.0 - up_weight - down_weight;
    let hemi = up_color * up_weight + side_color * side_weight + ground_color * down_weight;
    return AmbientTints(
        normalized_tint(hemi, QUALITY_TINT_STRENGTH),
        normalized_tint(atmosphere.sun_color.rgb, QUALITY_SUN_TINT_STRENGTH),
    );
}

fn ambient_from_tints(tints: AmbientTints, sun_dot: f32, sky_curve: f32) -> vec3<f32> {
    let sun = clamp(sun_dot, 0.0, 1.0);
    // Fase C: la luz del cielo y la directa de la hora multiplican los tintes (de día valen 1).
    return sky_curve * (0.55 * tints.hemi * atmosphere.daylight.rgb
        + 0.45 * sun * tints.sun * atmosphere.light_color.rgb);
}

fn ambient_hemispheric(normal: vec3<f32>, sun_dot: f32, sky_curve: f32) -> vec3<f32> {
    return ambient_from_tints(ambient_tints(normal), sun_dot, sky_curve);
}

// Tonemap de hombro: identidad exacta por debajo de la rodilla y compresión suave por
// encima. Sustituye el recorte duro contra 1,0 de la luz aditiva sin aplastar las sombras
// (que es lo que haría ACES). El punto blanco 4 no escala la entrada.
fn tonemap_shoulder(color: vec3<f32>) -> vec3<f32> {
    let white_point = quality_white_point();
    if white_point <= 0.0 {
        return color;
    }
    let scale = 4.0 / white_point;
    let knee = QUALITY_TONEMAP_KNEE;
    let span = 1.0 - knee;
    // Camino rápido: por debajo de la rodilla el hombro es la identidad (y es lo habitual).
    let peak = max(max(color.r, color.g), color.b);
    if peak * scale <= knee {
        return max(color, vec3<f32>(0.0)) * scale;
    }
    // Sin indexación dinámica ni bucle: el compilador GLSL de algunos drivers GL
    // antiguos (Intel HD 4600, GL 4.3) miscompila `out[i]` dentro del bucle y devuelve
    // negro. Tres canales explícitos son la misma matemática, byte a byte.
    let xr = max(color.r, 0.0) * scale;
    let xg = max(color.g, 0.0) * scale;
    let xb = max(color.b, 0.0) * scale;
    let rr = select(knee + span * (1.0 - exp(-(xr - knee) / span)), xr, xr <= knee);
    let rg = select(knee + span * (1.0 - exp(-(xg - knee) / span)), xg, xg <= knee);
    let rb = select(knee + span * (1.0 - exp(-(xb - knee) / span)), xb, xb <= knee);
    return vec3<f32>(rr, rg, rb);
}

// sRGB: la codificación que aplica el target; se replica solo para ditherar en el espacio
// donde ocurre la cuantización de 8 bits.
fn srgb_encode(linear: f32) -> f32 {
    let value = clamp(linear, 0.0, 1.0);
    if value <= 0.0031308 {
        return value * 12.92;
    }
    return 1.055 * pow(value, 1.0 / 2.4) - 0.055;
}

fn srgb_decode(encoded: f32) -> f32 {
    let value = clamp(encoded, 0.0, 1.0);
    if value <= 0.04045 {
        return value / 12.92;
    }
    return pow((value + 0.055) / 1.055, 2.4);
}

// Dither en espacio lineal con la pendiente del sRGB aproximada por gamma 2 (un `sqrt` por
// canal en lugar de dos `pow`): d(lineal)/d(codificado) = 2·sqrt(c), con un suelo que imita
// el tramo lineal de sRGB cerca del negro. El error frente al roundtrip exacto es sub-LSB.
fn apply_dither_fast(color: vec3<f32>, pixel: vec2<f32>) -> vec3<f32> {
    let noise = ign_dither(pixel) / 255.0;
    let slope = 2.0 * max(sqrt(max(color, vec3<f32>(0.0))), vec3<f32>(0.0387));
    return max(color + slope * noise, vec3<f32>(0.0));
}

// Ruido de gradiente entrelazado (IGN, Jiménez 2014) en [-0.5, +0.5) LSB.
fn ign_dither(pixel: vec2<f32>) -> f32 {
    let inner = fract(dot(pixel, IGN_WEIGHTS));
    return fract(IGN_SCALE * inner) - 0.5;
}

fn apply_dither(color: vec3<f32>, pixel: vec2<f32>) -> vec3<f32> {
    let noise = ign_dither(pixel) / 255.0;
    var out: vec3<f32>;
    for (var i: u32 = 0u; i < 3u; i = i + 1u) {
        out[i] = srgb_decode(srgb_encode(color[i]) + noise);
    }
    return out;
}

// Parpadeo determinista de la luz dinámica: hash entero de (ticks, índice de luz). No usa
// reloj de pared ni RNG, no entra en la simulación y no toca la propagación.
fn torch_flicker(index: u32) -> f32 {
    let tick = u32(max(render_time(), 0.0) * QUALITY_TORCH_FLICKER_HZ);
    var h = (tick + index * 7919u) ^ (index * 2654435761u);
    h = (h ^ (h >> 16u)) * 0x7feb352du;
    h = (h ^ (h >> 15u)) * 0x846ca68bu;
    h = h ^ (h >> 16u);
    let unit = f32(h & 0x00ffffffu) / 16777215.0;
    return 1.0 + (unit - 0.5) * QUALITY_TORCH_FLICKER;
}

// Fase C (C6): banda crepuscular. Con el sol cerca del horizonte, el horizonte se tiñe de
// naranja hacia el sol y de índigo en el lado opuesto. `atmosphere.moon.w` es su fuerza: 0 a
// pleno día y de noche cerrada, así que entonces la imagen es la de siempre. Unos 12 ALU.
const TWILIGHT_WARM: vec3<f32> = vec3<f32>(1.00, 0.42, 0.16);
const TWILIGHT_COOL: vec3<f32> = vec3<f32>(0.20, 0.16, 0.38);
fn twilight_band(color: vec3<f32>, d: vec3<f32>) -> vec3<f32> {
    let strength = atmosphere.moon.w;
    if !(strength > 0.0) {
        return color;
    }
    let sun = atmosphere.sun_direction.xyz;
    let flat_d = vec2<f32>(d.x, d.z);
    let flat_sun = vec2<f32>(sun.x, sun.z);
    let lengths = max(dot(flat_d, flat_d) * dot(flat_sun, flat_sun), 1.0e-8);
    // 1 mirando hacia el sol, 0 de espaldas.
    let side = dot(flat_d, flat_sun) * inverseSqrt(lengths) * 0.5 + 0.5;
    let band = exp2(-abs(d.y) * 6.0);
    let tint = mix(TWILIGHT_COOL, TWILIGHT_WARM, side * side);
    return mix(color, tint, strength * band * mix(0.35, 0.6, side));
}

// Términos solares de la ruta de calidad. Se apagan con una rampa suave cuando el sol
// está bajo el horizonte (`sun_above_horizon`, en atmosphere_common.wgsl): de día la
// rampa vale 1 y la imagen no cambia ni un byte. Se factorizan para que cielo y niebla
// compartan UNA sola definición.
fn sun_inscatter_quality(alignment: f32, sun_above: f32) -> vec3<f32> {
    if !quality_on(QUALITY_INSCATTER) {
        return vec3<f32>(0.0);
    }
    return atmosphere.sun_color.rgb
        * (pow(alignment, 6.0) * QUALITY_INSCATTER_GAIN * sun_above);
}

fn sun_disc_quality(alignment: f32, sun_above: f32) -> vec3<f32> {
    if !quality_on(QUALITY_SUN_DISC) {
        return vec3<f32>(0.0);
    }
    let disc = smoothstep(QUALITY_SUN_DISC_OUTER, QUALITY_SUN_DISC_INNER, alignment);
    return atmosphere.sun_color.rgb * (disc * QUALITY_SUN_DISC_GAIN * sun_above);
}

// Cielo completo, el que se pinta donde no hay geometría: fondo + halo + dispersión +
// disco solar. El disco vive SOLO aquí.
fn sky_color_quality(direction: vec3<f32>) -> vec3<f32> {
    let d = safe_normalize(direction);
    let sun_dir = safe_normalize(atmosphere.sun_direction.xyz);
    let alignment = max(dot(d, sun_dir), 0.0);
    let sun_above = sun_above_horizon(sun_dir);
    var color = twilight_band(sky_color(direction), d);
    color = color + sun_inscatter_quality(alignment, sun_above);
    color = color + sun_disc_quality(alignment, sun_above);
    return color;
}

// Color de la niebla: el cielo completo SIN el disco solar (fondo, halo y dispersión,
// todos apagados bajo el horizonte). El disco, de borde duro, se estamparía sobre el
// terreno y el agua lejanos (con el sol bajo el horizonte, como una falsa luna bajo el
// mar): el Z-buffer no puede ocultar lo que forma parte del color de la niebla. El halo,
// ancho y suave, sí se queda: si faltara, el borde del streaming con niebla saldría más
// oscuro que el cielo de detrás al mirar hacia el sol (costura del margen de P8).
fn sky_color_fog_quality(direction: vec3<f32>) -> vec3<f32> {
    let d = safe_normalize(direction);
    let sun_dir = safe_normalize(atmosphere.sun_direction.xyz);
    let alignment = max(dot(d, sun_dir), 0.0);
    var color = twilight_band(sky_color(direction), d);
    color = color + sun_inscatter_quality(alignment, sun_above_horizon(sun_dir));
    return color;
}

fn fog_color_quality(pixel_position: vec4<f32>) -> vec3<f32> {
    return sky_color_fog_quality(view_direction(pixel_position));
}

// Niebla de la ruta de calidad: la de P7 (con su margen de P8) y, opt-in, densidad
// decreciente con la altura respecto al ojo. Aproximación declarada: la densidad se
// evalúa en el punto de mundo, no integrada a lo largo del rayo.
fn fog_factor_quality_with_vertical(world: vec3<f32>, apply_vertical: bool) -> f32 {
    let scale = fog_height_scale();
    if !quality_on(QUALITY_FOG_HEIGHT) || !(scale > 0.0) {
        return fog_factor_with_vertical(world, apply_vertical);
    }
    let delta = world - atmosphere_frame.eye.xyz;
    let distance_squared = min(max(dot(delta, delta), 0.0), 1.0e30);
    // Dos octavas como máximo (×4): 190 bloques sobre el mar con escala 32 daban ×61.
    let octaves = clamp((atmosphere_frame.eye.y - world.y) / scale, -64.0, 2.0);
    let density = atmosphere.params.x * exp2(octaves);
    let exponent = min(fog_distance_squared(distance_squared) * density, 128.0);
    var factor = clamp(1.0 - exp2(-exponent), 0.0, 1.0);
    let margin_width = atmosphere.fog_margin.y;
    if margin_width > 0.0 {
        let distance = sqrt(distance_squared);
        let begin = atmosphere.fog_margin.x - margin_width;
        factor = max(factor, clamp((distance - begin) / margin_width, 0.0, 1.0));
    }
    // F13-P8c (D13-5) y PR 2 (LOD): la niebla vertical actúa en detalle (`origin.w <= 1`),
    // no en secciones escaladas LOD (`origin.w > 1`).
    if apply_vertical {
        return max(factor, vertical_fog_factor(world));
    }
    return factor;
}

fn fog_factor_quality(world: vec3<f32>) -> f32 {
    return fog_factor_quality_with_vertical(world, true);
}
