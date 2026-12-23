// Estrellas y luna (fase C, paso C5): sprites instanciados sobre el cielo.
//
// Se dibujan después del cielo (y del cielo con nubes 2D) y antes del agua, con mezcla
// aditiva y sin escribir profundidad. Cada instancia se proyecta en el infinito (w = 0) y
// se lleva a la profundidad del cielo: la prueba de profundidad la recorta detrás del
// terreno y del horizonte. Las volumétricas se componen después y las tapan solas; la capa
// 2D se tiene en cuenta con `star_cloud_transmittance`, que genera Rust.
//
// Se concatena detrás de `atmosphere_common.wgsl` (y de `clouds_common.wgsl` en la variante
// con nubes), con `SKY_DEPTH`, el grupo de este uniform y `star_cloud_transmittance`.
// Reglas de GL 4.3: solo f32 en vectores, sin `select` sobre vectores enteros.
struct Camera { view_proj: mat4x4<f32> };
@group(0) @binding(0) var<uniform> cam: Camera;

struct NightParams {
    viewport: vec4<f32>, // ancho y alto en píxeles, tiempo en segundos, capas (1 o 2)
};
@group(NIGHT_GROUP) @binding(0) var<uniform> night: NightParams;

// Polo de la órbita del sol (`vx_render::atmosphere::daylight`): normal del plano que forman
// `SUN_DIRECTION` y el punto de salida. La bóveda gira con el sol.
const SKY_POLE: vec3<f32> = vec3<f32>(-0.48, 0.6, -0.64);
const MOON_RADIUS: f32 = 0.035;
const MOON_QUAD: f32 = 0.040;
const MOON_COLOR: vec3<f32> = vec3<f32>(0.86, 0.90, 1.0);

struct StarIn {
    @location(0) dir: vec3<f32>,
    @location(1) packed: u32,
};

struct StarOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) local: vec2<f32>,
    @location(1) color: vec3<f32>,
    @location(2) world_dir: vec3<f32>,
    @location(3) moon: f32,
};

fn quad_corner(index: u32) -> vec2<f32> {
    switch index {
        case 0u: { return vec2<f32>(-1.0, -1.0); }
        case 1u: { return vec2<f32>(1.0, -1.0); }
        case 2u: { return vec2<f32>(1.0, 1.0); }
        case 3u: { return vec2<f32>(-1.0, -1.0); }
        case 4u: { return vec2<f32>(1.0, 1.0); }
        default: { return vec2<f32>(-1.0, 1.0); }
    }
}

// Del marco de la bóveda (hacia el sol, perpendicular en la órbita, polo) al mundo. El sol
// está siempre en el plano de la órbita: `cross(SKY_POLE, sol)` ya es unitario.
fn sky_to_world(local: vec3<f32>) -> vec3<f32> {
    let sun = atmosphere.sun_direction.xyz;
    let side = cross(SKY_POLE, sun);
    return sun * local.x + side * local.y + SKY_POLE * local.z;
}

// Proyección al infinito, llevada a la profundidad del cielo.
fn project_sky(direction: vec3<f32>) -> vec4<f32> {
    var clip = cam.view_proj * vec4<f32>(direction, 0.0);
    clip.z = SKY_DEPTH * clip.w;
    return clip;
}

const HIDDEN: vec4<f32> = vec4<f32>(2.0, 2.0, 2.0, 1.0);

@vertex
fn vs_star(@builtin(vertex_index) vertex: u32, star: StarIn) -> StarOut {
    var out: StarOut;
    let corner = quad_corner(vertex % 6u);
    let visibility = atmosphere.light.w;
    let is_moon = (star.packed >> 31u) != 0u;
    let layer = (star.packed >> 30u) & 1u;
    out.local = corner;
    out.moon = select(0.0, 1.0, is_moon);
    if visibility <= 0.0 || f32(layer) + 0.5 > night.viewport.w {
        out.clip = HIDDEN;
        return out;
    }
    if is_moon {
        let m = safe_normalize(atmosphere.moon.xyz);
        let t = safe_normalize(cross(m, vec3<f32>(0.0, 1.0, 0.0)));
        let b = cross(t, m);
        let world = safe_normalize(m + (t * corner.x + b * corner.y) * MOON_QUAD);
        out.world_dir = m;
        out.clip = select(project_sky(world), HIDDEN, m.y < -0.05);
        out.local = corner * (MOON_QUAD / MOON_RADIUS);
        out.color = MOON_COLOR * visibility * smoothstep(-0.01, 0.04, m.y);
        return out;
    }
    let dir = safe_normalize(sky_to_world(star.dir));
    out.world_dir = dir;
    if dir.y < 0.0 {
        out.clip = HIDDEN;
        return out;
    }
    let magnitude = f32(star.packed & 1023u) / 1023.0;
    let temperature = f32((star.packed >> 10u) & 1023u) / 1023.0;
    let phase = f32((star.packed >> 20u) & 1023u) / 1023.0;
    // Radio del sprite en píxeles: el núcleo nunca baja de ~0,75 px (sin parpadeo al girar).
    let radius_px = 1.5 + 2.0 * magnitude;
    var clip = project_sky(dir);
    clip.x = clip.x + corner.x * radius_px * 2.0 / max(night.viewport.x, 1.0) * clip.w;
    clip.y = clip.y + corner.y * radius_px * 2.0 / max(night.viewport.y, 1.0) * clip.w;
    out.clip = clip;
    out.local = corner * radius_px;
    let warm = vec3<f32>(1.0, 0.84, 0.60);
    let white = vec3<f32>(1.0, 0.97, 0.92);
    let blue = vec3<f32>(0.72, 0.82, 1.0);
    let color = select(select(warm, white, temperature > 0.3), blue, temperature > 0.75);
    // Centelleo propio (onda triangular), más fuerte cerca del horizonte.
    let wave = fract(night.viewport.z * (0.4 + 0.6 * temperature) + phase);
    let depth = 0.25 + 0.35 * (1.0 - dir.y);
    let twinkle = 1.0 - depth + 2.0 * depth * abs(wave * 2.0 - 1.0);
    // Cerca del horizonte la masa de aire las apaga.
    let horizon = smoothstep(0.02, 0.28, dir.y);
    out.color = color * (0.30 + 2.2 * magnitude) * twinkle * horizon * visibility;
    return out;
}

@fragment
fn fs_star(in: StarOut) -> @location(0) vec4<f32> {
    let transmittance = star_cloud_transmittance(in.world_dir);
    if in.moon > 0.5 {
        // Disco con la fase exacta (terminador por el sol) y dos octavas de mares.
        let r2 = dot(in.local, in.local);
        let edge = 1.0 - smoothstep(0.90, 1.0, sqrt(r2));
        if edge <= 0.0 {
            discard;
        }
        let m = safe_normalize(atmosphere.moon.xyz);
        let t = safe_normalize(cross(m, vec3<f32>(0.0, 1.0, 0.0)));
        let b = cross(t, m);
        let z = sqrt(max(1.0 - r2, 0.0));
        let normal = in.local.x * t + in.local.y * b - z * m;
        let lit = smoothstep(-0.05, 0.10, dot(normal, safe_normalize(atmosphere.sun_direction.xyz)));
        let x = in.local.x;
        let y = in.local.y;
        // Mares suaves: frecuencias bajas y no alineadas con los ejes (sin aspecto de rejilla).
        let maria = 0.86 - 0.10 * smoothstep(0.2, 0.9, sin(x * 3.1 + y * 1.7 + 0.8) * sin(y * 2.6 - x * 1.2 + 0.3))
            - 0.05 * smoothstep(0.3, 1.0, sin((x - y) * 4.7 + 1.9));
        return vec4<f32>(in.color * (0.03 + 1.15 * lit * maria) * edge * transmittance, 0.0);
    }
    // Núcleo gaussiano en píxeles.
    let glow = exp2(-dot(in.local, in.local) * 1.4);
    if glow < 0.004 {
        discard;
    }
    return vec4<f32>(in.color * glow * transmittance, 0.0);
}
