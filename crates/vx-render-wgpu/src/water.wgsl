// Agua de F9 (render transparente por espesor). Se antepone atmosphere_common.wgsl.
//
// Una sola tirada por sección, después del terreno y del cielo, con mezcla alfa y sin escribir
// profundidad. La transparencia sale del espesor de agua que lleva cada vértice (`extra`), no de
// una lectura de la profundidad de escena: sin copia de profundidad ni refracción, apto para una
// GPU integrada. El reflejo reutiliza `sky_color` (la misma función que fondo y niebla de P7).
struct Camera {
    view_proj: mat4x4<f32>,
};
@group(0) @binding(0) var<uniform> cam: Camera;

struct SectionOrigin {
    origin: vec4<f32>,
};
@group(1) @binding(0) var<uniform> sec: SectionOrigin;

@group(2) @binding(0) var tiles: texture_2d_array<f32>;
@group(2) @binding(1) var tiles_smp: sampler;

struct VsIn {
    @location(0) pos_xy: vec2<u32>,
    @location(1) pos_z: u32,
    @location(2) packed: u32,
    @location(3) light: u32,
    // pad del LitVertex: bits 0-7 espesor en octavos, 8-10 dirección de flujo, 11 orilla,
    // 12 bit alto de la dirección de flujo.
    @location(4) extra: u32,
};

struct VsOut {
    @builtin(position) position: vec4<f32>,
    @location(0) @interpolate(flat) normal: u32,
    @location(1) @interpolate(flat) layer: u32,
    @location(2) world: vec3<f32>,
    @location(3) sky: f32,
    @location(4) block: f32,
    @location(5) thickness: f32,
    @location(6) @interpolate(flat) flow: u32,
    @location(7) shore: f32,
};

// `WATER_SIGMA`, `WATER_SHALLOW`, `WATER_DEEP`, `WATER_F0` y `water_fresnel` vienen de
// `atmosphere_common.wgsl` para que ×1, macro-secciones y horizonte compartan constantes.
const WATER_MIN_ALPHA: f32 = 0.10;
const WATER_MAX_ALPHA: f32 = 0.96;
// Velocidad de caída de la textura en las caras laterales, en repeticiones por segundo.
const FALL_SPEED: f32 = 0.6;

fn face_normal(n: u32) -> vec3<f32> {
    switch n {
        case 0u: { return vec3<f32>(1.0, 0.0, 0.0); }
        case 1u: { return vec3<f32>(-1.0, 0.0, 0.0); }
        case 3u: { return vec3<f32>(0.0, -1.0, 0.0); }
        case 4u: { return vec3<f32>(0.0, 0.0, 1.0); }
        case 5u: { return vec3<f32>(0.0, 0.0, -1.0); }
        default: { return vec3<f32>(0.0, 1.0, 0.0); }
    }
}

fn flow_vector(code: u32) -> vec2<f32> {
    switch code {
        case 1u: { return vec2<f32>(1.0, 0.0); }
        case 2u: { return vec2<f32>(-1.0, 0.0); }
        case 3u: { return vec2<f32>(0.0, 1.0); }
        case 4u: { return vec2<f32>(0.0, -1.0); }
        case 5u: { return vec2<f32>(0.7071, 0.7071); }
        case 6u: { return vec2<f32>(-0.7071, 0.7071); }
        case 7u: { return vec2<f32>(-0.7071, -0.7071); }
        case 8u: { return vec2<f32>(0.7071, -0.7071); }
        default: { return vec2<f32>(0.0, 0.0); }
    }
}

@vertex
fn vs_main(in: VsIn) -> VsOut {
    var out: VsOut;
    // El agua siempre usa coordenadas finas (octavos de bloque).
    let local = vec3<f32>(f32(in.pos_xy.x & 32767u), f32(in.pos_xy.y), f32(in.pos_z)) * 0.125;
    let p = local + sec.origin.xyz;
    out.position = cam.view_proj * vec4<f32>(p, 1.0);
    out.normal = (in.packed >> 13u) & 7u;
    out.layer = in.packed & 8191u;
    out.world = p;
    out.sky = f32(in.light & 15u) / 15.0;
    out.block = f32((in.light >> 4u) & 15u) / 15.0;
    out.thickness = f32(in.extra & 255u) * 0.125;
    out.flow = ((in.extra >> 8u) & 7u) | (((in.extra >> 12u) & 1u) << 3u);
    out.shore = f32((in.extra >> 11u) & 1u);
    return out;
}

// Normal perturbada de la superficie: dos senos desplazados por tiempo y por la corriente.
// Barata (sin texturas) y con amplitud decreciente con la distancia para no hacer ruido lejos.
fn wave_normal(world: vec3<f32>, flow: u32, time: f32, distance: f32) -> vec3<f32> {
    let drift = flow_vector(flow) * (time * 0.9);
    let q = world.xz - drift;
    let a = sin(q.x * 1.7 + q.y * 0.9 + time * 1.3);
    let b = sin(q.y * 2.3 - q.x * 1.1 + time * 1.7);
    let fade = 1.0 / (1.0 + distance * 0.02);
    let slope = vec2<f32>(a * 0.45 + b * 0.2, b * 0.45 - a * 0.2) * 0.08 * fade;
    return normalize(vec3<f32>(-slope.x, 1.0, -slope.y));
}

// Reflejos de la superficie: una red de crestas claras que se deforma con el tiempo.
//
// Es el dibujo propio del agua del juego: se calcula por texel de 1/16 de bloque (la misma
// rejilla que las baldosas de 16 px), en tres tonos y a 12 pasos por segundo, para que se lea
// como pixel art animado y no como un ruido suave. Dos familias de curvas (los ceros de dos
// senos deformados) se cruzan y forman celdas de ~1,4 bloques. Ocho senos por fragmento, sin
// texturas ni lecturas de profundidad.
const GLINT_TEXELS: f32 = 16.0;
const GLINT_FPS: f32 = 12.0;
const GLINT_WIDTH: f32 = 0.22;
const GLINT_COLOR: vec3<f32> = vec3<f32>(0.55, 0.88, 0.80);

//
// Solo se dibuja donde el agua corre (ríos, su entrada al mar y agua simulada en movimiento):
// el mar y los lagos en reposo quedan lisos. La red no se arrastra con la corriente, para que
// sea continua entre caras con direcciones distintas; el movimiento lo dan las motas.
fn surface_glints(xz: vec2<f32>, time: f32) -> f32 {
    let t = floor(time * GLINT_FPS) / GLINT_FPS;
    let q = (floor(xz * GLINT_TEXELS) + 0.5) / GLINT_TEXELS;
    let w = q + 0.30 * vec2<f32>(sin(q.y * 1.9 + t * 0.7), sin(q.x * 1.7 - t * 0.6));
    let a = sin(w.x * 2.3 + 1.2 * sin(w.y * 1.3 + t * 0.5));
    let b = sin(w.y * 2.1 - 1.2 * sin(w.x * 1.1 - t * 0.4));
    let lines = clamp(1.0 - min(abs(a), abs(b)) / GLINT_WIDTH, 0.0, 1.0);
    return floor(lines * 3.0 + 0.5) / 3.0;
}

// Motas de corriente: trazos claros y dispersos que bajan con el flujo. Cada trazo vive en
// una celda de 2 bloques a lo largo por 1/4 a lo ancho, y solo una de cada siete lleva mota,
// así que un corte entre dos caras con direcciones distintas apenas se nota.
const FLECK_SPEED: f32 = 1.5;

fn current_flecks(xz: vec2<f32>, dir: vec2<f32>, time: f32) -> f32 {
    let t = floor(time * GLINT_FPS) / GLINT_FPS;
    let p = (floor(xz * GLINT_TEXELS) + 0.5) / GLINT_TEXELS;
    let along = (dot(p, dir) - t * FLECK_SPEED) * 0.5;
    let across = dot(p, vec2<f32>(-dir.y, dir.x)) * 4.0;
    let cell = floor(vec2<f32>(along, across));
    let chance = fract(sin(dot(cell, vec2<f32>(12.9898, 78.233))) * 43758.5453);
    let f = fract(along);
    let dash = smoothstep(0.0, 0.15, f) * (1.0 - smoothstep(0.45, 0.6, f));
    return step(0.86, chance) * dash;
}

fn water_surface(in: VsOut) -> vec4<f32> {
    let eye = atmosphere_frame.eye.xyz;
    let time = max(atmosphere_frame.viewport.z, 0.0);
    let distance = length(in.world - eye);
    let view = view_direction(in.position);

    var normal = face_normal(in.normal);
    if in.normal == 2u {
        normal = wave_normal(in.world, in.flow, time, distance);
    }
    // Superficie de doble cara: la normal siempre mira hacia quien la ve (desde arriba o
    // desde debajo del agua), sin depender del sentido de giro de los triángulos.
    if dot(normal, -view) < 0.0 {
        normal = -normal;
    }
    let cos_view = clamp(dot(-view, normal), 0.05, 1.0);

    // Espesor oblicuo: más agua en el camino de la luz cuanto más rasante es la vista.
    let thickness = in.thickness / max(cos_view, 0.25);
    let transmit = exp(-WATER_SIGMA * thickness);
    var alpha = clamp(1.0 - dot(transmit, vec3<f32>(0.3333333)), WATER_MIN_ALPHA, WATER_MAX_ALPHA);

    // Cuerpo del agua: se oscurece con la profundidad y toma la luz del cielo y del bloque.
    // En una cara lateral (cascada o escalón) la textura se proyecta sobre la propia cara y
    // baja con el tiempo; en el resto se proyecta en planta y la arrastra la corriente.
    let side = in.normal != 2u && in.normal != 3u;
    let along = select(in.world.x, in.world.z, in.normal < 2u);
    let top_uv = in.world.xz * 0.5 + flow_vector(in.flow) * (time * 0.1);
    let fall_uv = vec2<f32>(along * 0.5, in.world.y * 0.5 + time * FALL_SPEED);
    let pattern = textureSample(tiles, tiles_smp, select(top_uv, fall_uv, side), i32(in.layer)).rgb;
    let body = mix(WATER_DEEP, WATER_SHALLOW, transmit.g) * (0.75 + 0.5 * dot(pattern, vec3<f32>(0.3333333)));
    let sky_amount = pow(clamp(in.sky, 0.0, 1.0), 1.4);
    let block_amount = pow(clamp(in.block, 0.0, 1.0), 1.4);
    // Fase C: la luz del cielo de la hora (1 de día; la luna azulada de noche). La luz de
    // bloque no depende de la hora.
    let daylight = atmosphere.daylight.rgb;
    let lit = body * (sky_amount * 0.9 + 0.1) * daylight
        + body * block_amount * vec3<f32>(1.0, 0.72, 0.42);

    // Red de reflejos sobre la cara superior, atenuada con la distancia para no hacer ruido
    // lejos. Va antes del Fresnel: a vista rasante manda el reflejo del cielo, como debe.
    var lit_surface = lit;
    if in.normal == 2u && in.flow != 0u {
        let fade = 1.0 / (1.0 + distance * 0.03);
        let shade = (sky_amount * 0.9 + 0.1) * daylight;
        let glints = surface_glints(in.world.xz, time) * fade;
        let flecks = current_flecks(in.world.xz, flow_vector(in.flow), time) * fade;
        lit_surface = lit + GLINT_COLOR * glints * 0.22 * shade
            + vec3<f32>(0.90, 0.97, 0.95) * flecks * 0.30 * shade;
        alpha = max(alpha, max(glints * 0.30, flecks * 0.40));
    }

    // Fresnel (Schlick) y reflejo del cielo con la misma función que el fondo.
    let fresnel = water_fresnel(cos_view);
    let reflected = reflect(view, normal);
    let reflection = sky_color(reflected) * sky_amount;
    var color = mix(lit_surface, reflection, fresnel);
    alpha = max(alpha, fresnel);

    // Destello de la luz dominante (el sol de día, la luna de noche): solo si la superficie
    // recibe cielo.
    let sun_dir = safe_normalize(atmosphere.light.xyz);
    let glint = pow(max(dot(reflected, sun_dir), 0.0), 220.0) * atmosphere.sun_color.rgb
        * atmosphere.light_color.rgb * sky_amount;
    color = color + glint;

    // Espuma en la orilla: franja con ruido analítico, sin leer la profundidad.
    if in.shore > 0.0 && in.normal == 2u {
        let noise = 0.5 + 0.5 * sin(in.world.x * 7.0 + time * 1.5) * sin(in.world.z * 7.0 - time * 1.1);
        let foam = in.shore * noise * 0.55;
        color = mix(color, vec3<f32>(0.92, 0.96, 0.98) * (sky_amount * 0.8 + 0.2) * daylight, foam);
        alpha = max(alpha, foam);
    }

    // Caída: vetas verticales de espuma que bajan por las caras laterales. Analítico, como la
    // espuma de orilla, y atenuado con la distancia para no hacer ruido lejos.
    //
    // El octavo superior de cada bloque no lleva espuma: ahí viven las franjas y triángulos de
    // 1/8 que el mallado deja entre una celda llena y su vecina a 7/8 (por ejemplo donde un río
    // entra al mar un bloque por encima). No son cascadas y con espuma se ven como astillas
    // blancas sobre el agua. El vértice no dice cuánto mide la cara, así que se decide por cota.
    if side {
        let in_block = fract(in.world.y - 0.001);
        let below_lip = 1.0 - smoothstep(0.80, 0.87, in_block);
        let wobble = sin(in.world.y * 1.3 + time * 2.0) * 0.6;
        let streak = 0.5 + 0.5 * sin(along * 9.0 + wobble);
        let band = 0.5 + 0.5 * sin(in.world.y * 5.0 + time * FALL_SPEED * 10.0 + along * 3.0);
        let fall = streak * streak * band * below_lip * 0.4 / (1.0 + distance * 0.02);
        color = mix(color, vec3<f32>(0.92, 0.96, 0.98) * (sky_amount * 0.8 + 0.2) * daylight, fall);
        alpha = max(alpha, fall);
    }

    // Borde del anillo de detalle ×1: la última franja de agua cercana se funde con la
    // representación lejana (opaca, sin luz de bloque, espuma ni brillos), que es la que
    // dibujan las macro-secciones ×2/×4. Sin esto el agua pasa de translúcida a opaca de un
    // píxel a otro al cruzar el borde y se ve un escalón con la forma del anillo.
    //
    // La franja evalúa `water_distant_surface` con las MISMAS entradas que la malla lejana,
    // que no son las del agua ×1:
    // - profundidad: cubeta de `water_depth_bucket` (la lejana la trae cuantizada y topada),
    // - cielo: la celda de agua filtra un nivel, así que su cielo es uno menos que el de la
    //   celda de aire de encima, que es la que lee la malla lejana,
    // - textura: la UV de la lejana es `world.xz` (sin el 0,5 del agua ×1), con sus mismos
    //   gradientes para que el nivel de mip coincida.
    // Con el borde a 0 (presets sin LOD) no se paga nada: el muestreo y el cálculo quedan
    // detrás de la rama.
    let far_dx = dpdx(in.world.xz);
    let far_dy = dpdy(in.world.xz);
    let edge = water_edge_fade(in.world);
    if edge > 0.0 {
        let far_pattern = textureSampleGrad(
            tiles,
            tiles_smp,
            in.world.xz,
            i32(in.layer),
            far_dx,
            far_dy,
        ).rgb;
        let far_sky = select(0.0, min(in.sky + WATER_SKY_LEVELS_HIDDEN, 1.0), in.sky > 0.0);
        let distant = water_distant_surface(
            in.position,
            water_distant_depth(in.thickness),
            far_sky,
            dot(far_pattern, vec3<f32>(0.3333333)),
        );
        color = mix(color, distant, edge);
        alpha = mix(alpha, 1.0, edge);
    }

    color = aerial_perspective(color, in.world, in.sky);
    return vec4<f32>(color, alpha);
}

// Pase de P7, usado también por el preset bajo.
@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let surface = water_surface(in);
    var fog = fog_factor(in.world);
    // La malla lejana omite la niebla vertical (`sec.origin.w > 1`): en la franja el agua ×1
    // se apaga igual, o el color no coincidiría al cruzar el borde.
    let edge = water_edge_fade(in.world);
    if edge > 0.0 {
        fog = mix(fog, fog_factor_with_vertical(in.world, false), edge);
    }
    let color = mix(surface.rgb, fog_color(in.position), fog);
    let alpha = mix(surface.a, 1.0, fog);
    return vec4<f32>(color, alpha);
}
