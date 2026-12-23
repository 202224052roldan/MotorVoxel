// Capa 2D de nubes (ADR-010, fase A).
//
// Dos entradas sobre la misma función `cloud_at`:
// * `vs_sky`/`fs_sky`: cámara por **debajo** de la capa. El terreno está entero por debajo
//   de y = 780, así que ningún tramo ojo→terreno cruza y = 800: las nubes solo se ven donde
//   se pinta el cielo. Se evalúan dentro del triángulo de cielo y no añaden relleno.
// * `vs_main`/`fs_main`: cámara por **encima** de la capa. Un disco centrado en la cámara,
//   con mezcla alfa sobre el terreno y el agua.
//
// Se concatena detrás de `atmosphere_common.wgsl` (y de `quality.wgsl` en la ruta de
// calidad) y `clouds_common.wgsl`, con `SKY_DEPTH`, `sky_base` y `finish_clouds` generados
// en Rust. Reglas para el GL 4.3 de la HD 4600: solo f32 en vectores, nada de `select` sobre
// vectores enteros ni índices dinámicos, y las lecturas de textura en flujo uniforme.
struct Camera { view_proj: mat4x4<f32> };
@group(0) @binding(0) var<uniform> cam: Camera;

// Color lineal y opacidad de la capa en el punto `world` (sobre el plano y = altura).
// `sky` es el color del cielo en la dirección de la vista (la lejanía se funde con él en
// Medio y superiores). Debe llamarse en flujo uniforme: lee la textura antes de cualquier
// rama por píxel.
fn cloud_at(world: vec3<f32>, sky: vec3<f32>) -> vec4<f32> {
    let coverage = regional_weather(world.xz).x;
    let uv1 = uv_layer_1(world.xz);
    let s1 = textureSample(weather_tex, weather_smp, uv1);
    var macro_coverage = s1.r;
    var detail = s1.g;
    var direct = 1.0;
    var sun_density = 0.0;
    // `sun_step.z` viene de un uniform: la rama es uniforme y admite `textureSample`.
    if clouds.sun_step.z > 0.5 {
        let s2 = textureSample(weather_tex, weather_smp, uv_layer_2(world.xz));
        macro_coverage = s1.r * 0.78 + s2.r * 0.22;
        detail = s1.g * 0.55 + s2.g * 0.45;
        // Espesor interpuesto hacia el sol: autosombra detrás de las nubes gruesas.
        let toward_sun = textureSample(weather_tex, weather_smp, uv1 + clouds.sun_step.xy);
        sun_density = density_from(toward_sun.r, toward_sun.g, coverage);
        direct = exp2(-sun_density * 1.6);
    }
    let density = density_from(macro_coverage, detail, coverage);
    return shade_cloud_layer(world, sky, density, sun_density, direct);
}

// --- Cámara por debajo: cielo con nubes (sustituye al triángulo de cielo) ---

struct SkyOut {
    @builtin(position) clip: vec4<f32>,
};

@vertex
fn vs_sky(@builtin(vertex_index) index: u32) -> SkyOut {
    var positions = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(3.0, -1.0),
        vec2<f32>(-1.0, 3.0),
    );
    var out: SkyOut;
    out.clip = vec4<f32>(positions[index], SKY_DEPTH, 1.0);
    return out;
}

@fragment
fn fs_sky(@builtin(position) pixel: vec4<f32>) -> @location(0) vec4<f32> {
    let dir = view_direction(pixel);
    var color = sky_base(dir);
    // Corte del rayo con el plano. Hacia abajo no hay nubes: el factor `upward` las anula
    // sin ramificar, para que la lectura de textura siga en flujo uniforme.
    let eye = atmosphere_frame.eye.xyz;
    let rise = max(dir.y, 1.0e-3);
    let world = eye + dir * ((clouds.params.x - eye.y) / rise);
    // El cielo de fondo se reutiliza para la lejanía: un solo `sky_base` por píxel.
    let cloud = cloud_at(world, color);
    let upward = smoothstep(0.0, 0.01, dir.y);
    color = mix(color, cloud.rgb, cloud.a * upward);
    return vec4<f32>(finish_clouds(color, pixel), 1.0);
}

// --- Cámara por encima: disco con mezcla alfa ---

struct CloudOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) world: vec3<f32>,
};

@vertex
fn vs_main(@location(0) unit: vec2<f32>) -> CloudOut {
    let xz = clouds.eye.xz + unit * clouds.params.y;
    let world = vec3<f32>(xz.x, clouds.params.x, xz.y);
    return CloudOut(cam.view_proj * vec4<f32>(world, 1.0), world);
}

@fragment
fn fs_main(in: CloudOut) -> @location(0) vec4<f32> {
    let view = safe_normalize(in.world - atmosphere_frame.eye.xyz);
    let cloud = cloud_at(in.world, sky_base(view));
    if cloud.a < 0.002 {
        discard;
    }
    return vec4<f32>(finish_clouds(cloud.rgb, in.clip), cloud.a);
}
