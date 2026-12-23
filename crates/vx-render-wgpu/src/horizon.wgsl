// Material por píxel del terreno lejano. El color ya no viaja por vértice: el horizonte
// es una malla de alturas y los acantilados son triángulos estirados en vertical, así que
// un color por vértice se interpola en diagonal y deja "cortinas" de color. Aquí la
// normal, la luz y el material se resuelven **por fragmento** a partir de la posición de
// mundo, con la misma tabla de estratos que el terreno cercano.
//
// Qué se lee y cuánto cuesta (es un shader que cubre media pantalla):
//   * derivadas de world (gratis en la práctica: dos dpdx/dpdy),
//   * como mucho UNA lectura de la textura de estratos, y solo en las paredes,
//   * el resto son unos pocos mix/smoothstep sobre valores que ya estaban.
// Sin bucles y sin más triángulos.
//
// El stride coincide con los 12 B del mallador. Los últimos ocho bytes llegan como dos u32
// para respetar la alineación de atributos en GL.
struct Camera { view_proj: mat4x4<f32> };
struct Palette {
    colors: array<vec4<f32>, 21>,
    coverage: vec4<i32>,
    // Color lineal de cada material de estrato; el índice lo da la textura de estratos.
    materials: array<vec4<f32>, 8>,
    // Color lineal de la nieve.
    snow: vec4<f32>,
    // x = suelo de la tabla, y/z = ventana de cota de nieve, w = fuerza (0 = sin estratos).
    strata: vec4<f32>,
};
@group(0) @binding(0) var<uniform> cam: Camera;
@group(1) @binding(0) var<uniform> origins: array<vec4<i32>, 640>;
@group(1) @binding(1) var<uniform> palette: Palette;
@group(1) @binding(2) var coverage: texture_2d<u32>;
// Un índice de material (0..7) por altura, desde el suelo de la tabla. 256 texeles por
// fila = índice & 255 y >> 8, dos operaciones de bits; R8Uint existe en GLES 3.
@group(1) @binding(3) var strata_indices: texture_2d<u32>;

struct Fragment {
    @builtin(position) position: vec4<f32>,
    @location(0) world: vec3<f32>,
    // Bioma sin interpolar: con flat cada triángulo toma el del vértice dominante y se
    // acaban las vetas verticales de color entre dos biomas.
    @location(1) @interpolate(flat) biome: u32,
    @location(2) sea: f32,
    @location(3) sea_depth: f32,
};

fn signed_byte_raw(word: u32, shift: u32) -> i32 {
    return bitcast<i32>((word >> shift) << 24u) >> 24;
}

@vertex
fn vs_main(@location(0) local: vec2<u32>, @location(1) packed: vec2<u32>) -> Fragment {
    let origin = origins[packed.y >> 16u].xy;
    let xz = vec2<f32>(origin + vec2<i32>(local));
    let height = bitcast<i32>(packed.x << 16u) >> 16;
    let biome = min((packed.y >> 8u) & 31u, 20u);
    let water_offset = f32((packed.y >> 13u) & 3u) * (7.0 / 16.0);
    let is_sea = biome == 20u;
    // En los vértices de mar (bioma 20) el byte normal[0] transporta la profundidad en
    // bloques (0..=127); la normal de la superficie se resuelve por píxel, como en tierra.
    let sea_depth = select(0.0, f32(max(signed_byte_raw(packed.x, 16u), 0)), is_sea);
    let world = vec3<f32>(xz.x, f32(height) * 0.5 + water_offset, xz.y);
    return Fragment(
        cam.view_proj * vec4<f32>(world, 1.0),
        world,
        biome,
        select(0.0, 1.0, is_sea),
        sea_depth,
    );
}

fn covered(world: vec3<f32>) -> bool {
    let column = vec2<i32>(floor(world.xz / 32.0)) - palette.coverage.xy;
    let section_y = i32(floor((world.y - 0.001) / 32.0));
    if any(column < vec2<i32>(0)) || any(column >= vec2<i32>(textureDimensions(coverage))) ||
       section_y < palette.coverage.z || section_y > palette.coverage.w {
        return false;
    }
    let bit = u32(section_y - palette.coverage.z);
    let words = textureLoad(coverage, column, 0).xy;
    return (words[bit / 32u] & (1u << (bit % 32u))) != 0u;
}

// Normal geométrica del triángulo a partir de la posición de mundo.
//
// Se elige la derivada y no la normal interpolada porque la malla son triángulos grandes
// (2-256 bloques de lado): la derivada da el plano que de verdad se ve, así que una pared
// entera se clasifica como pared y sus bandas quedan rectas y horizontales, en vez de
// hundirse en un degradado que viene de las normales suaves del mallador. Además coincide
// con el aspecto del anillo ×4, que sombrea cara a cara (normales de eje, planas).
//
// El signo se resuelve hacia el ojo: la malla solo enseña caras superiores, pero una pared
// es casi vertical y el producto vectorial puede salir con cualquiera de los dos sentidos.
fn pixel_normal(world: vec3<f32>) -> vec3<f32> {
    let normal = cross(dpdx(world), dpdy(world));
    let length_squared = dot(normal, normal);
    if length_squared < 1.0e-12 {
        // Triángulo degenerado en pantalla (visto de canto): plano.
        return vec3<f32>(0.0, 1.0, 0.0);
    }
    let unit = normal * inverseSqrt(length_squared);
    return select(-unit, unit, dot(unit, atmosphere_frame.eye.xyz - world) >= 0.0);
}

// Fracción de roca por pendiente: 1 en pared, 0 en llano.
//
// Los umbrales son los del generador cercano (espejo en horizon/strata.rs): 0,32 es 3
// bloques de desnivel por bloque (roca desnuda) y 0,45 son 2 (llano). Entre medias, mezcla.
fn rock_amount(normal_y: f32) -> f32 {
    return 1.0 - smoothstep(0.32, 0.45, normal_y);
}

// Índice de material de la tabla de estratos para una altura de mundo.
//
// Sin bucles: el índice se recorta a la tabla y se parte en (x, fila). textureLoad no
// filtra ni necesita sampler, así que dos alturas de la misma banda dan el mismo color
// exacto (es lo que pinta las bandas horizontales).
fn strata_index(y: f32) -> u32 {
    let dimensions = textureDimensions(strata_indices);
    let last = i32(dimensions.x * dimensions.y) - 1;
    let index = clamp(i32(floor(y - palette.strata.x)), 0, last);
    let offset = vec2<u32>(u32(index) % dimensions.x, u32(index) / dimensions.x);
    return textureLoad(strata_indices, offset, 0).x;
}

// Color lineal de la superficie lejana, sin luz: roca en las paredes, color del bioma en
// los llanos y nieve en las cumbres altas y planas.
fn surface_tint(biome_color: vec3<f32>, world: vec3<f32>, normal: vec3<f32>) -> vec3<f32> {
    var color = biome_color;
    let rock = rock_amount(normal.y) * palette.strata.w;
    if rock > 0.0 {
        color = mix(color, palette.materials[strata_index(world.y)].rgb, rock);
    }
    // La nieve sigue la cota del generador (SNOW_LINE) y no se posa en las paredes, donde
    // el terreno cercano rompe la nieve con piedra.
    let snow = smoothstep(palette.strata.y, palette.strata.z, world.y)
        * smoothstep(0.55, 0.75, normal.y);
    if snow > 0.0 {
        color = mix(color, palette.snow.rgb, snow);
    }
    return color;
}

@fragment
fn fs_main(in: Fragment) -> @location(0) vec4<f32> {
    if covered(in.world) { discard; }
    // Fase C: la luz dominante de la hora (el sol de día), ahora por píxel y no por vértice.
    let normal = pixel_normal(in.world);
    let sun = max(dot(normal, safe_normalize(atmosphere.light.xyz)), 0.0);
    let light = 0.55 * atmosphere.daylight.rgb + 0.45 * sun * atmosphere.light_color.rgb;
    var color = surface_tint(palette.colors[in.biome].rgb, in.world, normal) * light;
    if in.sea > 0.0 {
        let water = water_distant_surface(
            in.position,
            in.sea_depth,
            1.0,
            WATER_MEAN_PATTERN_LUMA,
        );
        color = mix(color, water, clamp(in.sea, 0.0, 1.0));
    }
    return vec4<f32>(finish(color, in.world, in.position), 1.0);
}
