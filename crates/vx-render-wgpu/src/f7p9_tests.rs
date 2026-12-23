//! Regresiones GPU opt-in de F7-P9: calidad visual sobre la ruta de P7.
//!
//! Son ignoradas por `cargo test --workspace` porque requieren un adaptador gráfico. Se
//! ejecutan explícitamente con Vulkan y GL, y usan las mismas funciones offscreen que la
//! producción (mismo pipeline, misma grabación, mismo uniform).

use vx_render::atmosphere::{
    ambient_hemispheric, dither_offset, fog_factor_height, luma, tonemap_shoulder,
    AtmosphereConfig, DEFAULT_QUALITY_WHITE_POINT, QUALITY_ALL, QUALITY_AMBIENT, QUALITY_DITHER,
    QUALITY_FOG_HEIGHT, QUALITY_INSCATTER, QUALITY_SUN_DISC, QUALITY_TONEMAP, QUALITY_TORCH,
};
use vx_render::lights::{DynamicLight, LightId, LightKind, LightsConfig};
use vx_render::lit_vertex::{LitVertex, VertexLight};
use vx_render::{Camera, MeshVertex, SectionKey};

use crate::offscreen::{
    render_lit_scene_with_lights_atmosphere, render_lit_scene_with_lights_atmosphere_at_time,
    LitSection,
};
use crate::test_gpu;
use crate::texture_source::TextureSource;

const WIDTH: u32 = 96;
const HEIGHT: u32 = 96;

/// Configuración de P7 estricta (sin ninguna mejora de P9).
fn config_p7() -> AtmosphereConfig {
    AtmosphereConfig::for_stream_radius(6).expect("radio válido")
}

/// Configuración con TODAS las mejoras y su punto blanco ya resuelto.
fn calidad_total() -> AtmosphereConfig {
    config_p7()
        .with_quality(QUALITY_ALL)
        .expect("máscara completa")
        .with_quality_white_point(DEFAULT_QUALITY_WHITE_POINT)
        .expect("punto blanco")
}

/// La misma configuración con un bit menos: sirve para probar el apagado aislado.
fn calidad_sin(flag: u32) -> AtmosphereConfig {
    let flags = QUALITY_ALL & !flag;
    let config = config_p7().with_quality(flags).expect("máscara parcial");
    if flags & QUALITY_TONEMAP != 0 {
        config
            .with_quality_white_point(DEFAULT_QUALITY_WHITE_POINT)
            .expect("punto blanco")
    } else {
        config
    }
}

/// La misma configuración con un único bit (el tonemap con su punto blanco).
fn calidad_solo(flag: u32) -> AtmosphereConfig {
    let config = config_p7().with_quality(flag).expect("un bit");
    if flag == QUALITY_TONEMAP {
        config
            .with_quality_white_point(DEFAULT_QUALITY_WHITE_POINT)
            .expect("punto blanco")
    } else {
        config
    }
}

fn camera_towards_sun() -> Camera {
    let direction = [0.36f32, 0.80, 0.48];
    let eye = [16.0f32, 16.0, 16.0];
    let look = [
        eye[0] + direction[0] * 10.0,
        eye[1] + direction[1] * 10.0,
        eye[2] + direction[2] * 10.0,
    ];
    test_gpu::camera_at(eye, look, [0.0, 0.0, 1.0])
}

fn camera_mundo() -> Camera {
    test_gpu::camera_at([16.0, 14.0, 44.0], [16.0, 4.0, 8.0], [0.0, 1.0, 0.0])
}

fn quad(corners: [[u16; 3]; 4], normal: u8, sky: u8) -> (Vec<LitVertex>, Vec<u32>) {
    let light = VertexLight::new(sky, 0, 3, 0).expect("luz de fixture");
    let vertices = corners
        .into_iter()
        .map(|position| LitVertex::new(MeshVertex::new(position, normal, 0), light))
        .collect();
    (vertices, vec![0, 1, 2, 0, 2, 3])
}

/// Suelo de 32×32 en y=0 con cielo lleno (normal +Y).
fn suelo() -> (Vec<LitVertex>, Vec<u32>) {
    quad([[0, 0, 0], [32, 0, 0], [32, 0, 32], [0, 0, 32]], 2, 15)
}

/// Pared vertical de 32×16 mirando a +Z en el borde geométrico de la sección
/// (z local 0 → z de mundo = origen de la sección).
fn pared(sky: u8) -> (Vec<LitVertex>, Vec<u32>) {
    quad([[0, 0, 0], [32, 0, 0], [32, 16, 0], [0, 16, 0]], 4, sky)
}

/// Suelo + pared en LA MISMA sección [0,0,0]: un solo origen y la luz delante de la
/// pared. La pared interior va en z local 8 (mundo z=8) para que se vea el suelo y la
/// luz de la antorcha quede entre la cámara y ella.
fn mundo_vertices() -> (Vec<LitVertex>, Vec<u32>) {
    let (mut vertices, mut indices) = suelo();
    let (pared_vertices, pared_indices) =
        quad([[0, 0, 8], [32, 0, 8], [32, 16, 8], [0, 16, 8]], 4, 8);
    let base = vertices.len() as u32;
    vertices.extend(pared_vertices);
    indices.extend(pared_indices.into_iter().map(|index| index + base));
    (vertices, indices)
}

fn antorcha(intensidad: f32) -> DynamicLight {
    DynamicLight::new(
        LightId::new(77).expect("id de fixture"),
        LightKind::Stress,
        [16.0, 9.0, 16.0],
        20.0,
        [1.0, 0.72, 0.42],
        intensidad,
    )
    .expect("luz de fixture")
}

fn render_mundo(config: AtmosphereConfig, lights: &[DynamicLight], time: f32) -> Vec<u8> {
    let mundo = mundo_vertices();
    let sections = [LitSection {
        key: SectionKey([0, 0, 0]),
        vertices: &mundo.0,
        indices: &mundo.1,
    }];
    render_lit_scene_with_lights_atmosphere_at_time(
        WIDTH,
        HEIGHT,
        &sections,
        camera_mundo(),
        &TextureSource::Classic,
        lights,
        LightsConfig::default(),
        config,
        time,
    )
    .expect("render de mundo")
}

fn render_cielo(config: AtmosphereConfig, time: f32) -> Vec<u8> {
    render_lit_scene_with_lights_atmosphere_at_time(
        WIDTH,
        HEIGHT,
        &[],
        camera_towards_sun(),
        &TextureSource::Classic,
        &[],
        LightsConfig::default(),
        config,
        time,
    )
    .expect("render de cielo")
}

fn max_delta(a: &[u8], b: &[u8]) -> u8 {
    a.chunks_exact(4)
        .zip(b.chunks_exact(4))
        .map(|(left, right)| {
            (0..3)
                .map(|index| left[index].abs_diff(right[index]))
                .max()
                .unwrap_or(0)
        })
        .max()
        .unwrap_or(0)
}

fn mean_luma(image: &[u8]) -> f32 {
    let sum = image
        .chunks_exact(4)
        .map(|pixel| {
            let [r, g, b] = [pixel[0], pixel[1], pixel[2]].map(test_gpu::srgb_decode);
            0.2126 * r + 0.7152 * g + 0.0722 * b
        })
        .sum::<f32>();
    sum / (image.len() as f32 / 4.0)
}

/// Píxeles con algún canal a 255 (recorte duro contra el máximo del target de 8 bits).
fn clipped(image: &[u8]) -> usize {
    image
        .chunks_exact(4)
        .filter(|pixel| pixel[..3].contains(&255))
        .count()
}

fn centro(image: &[u8], x: u32, y: u32) -> [u8; 4] {
    test_gpu::pixel(image, WIDTH, x, y)
}

#[test]
#[ignore = "requiere GPU; ejecutar con WGPU_BACKEND=vulkan"]
fn p9_la_calidad_apagada_es_la_imagen_de_p7() {
    // Contrato del opt-in: con la máscara a 0 la imagen es la de P7/P8. Se compara la
    // configuración derivada del radio (que ya viaja con el vec4 de calidad a 0) contra
    // la misma con el bit de calidad explícitamente apagado: cualquier byte distinto
    // sería una rama de P9 activa sin pedirla.
    let base = config_p7();
    assert_eq!(base.quality_flags, 0);
    let explicito = base.with_quality(0).expect("máscara cero");
    let sin = render_mundo(base, &[antorcha(2.0)], 0.0);
    let con = render_mundo(explicito, &[antorcha(2.0)], 0.0);
    assert_eq!(max_delta(&sin, &con), 0, "calidad 0 == P7 (mundo)");
    assert_eq!(
        max_delta(&render_cielo(base, 0.0), &render_cielo(base, 3.0)),
        0,
        "sin mejoras el tiempo de render es inerte"
    );
}

#[test]
#[ignore = "requiere GPU; ejecutar con WGPU_BACKEND=vulkan"]
fn p9_cada_mejora_se_puede_apagar_sola() {
    // Para cada bit: el paquete completo y el paquete sin ese bit difieren, así que la
    // mejora se puede apagar de forma aislada; y el bit encendido solo también cambia la
    // fixture, así que no está muerta.
    let mundo_completo = render_mundo(calidad_total(), &[antorcha(2.0)], 0.0);
    let cielo_completo = render_cielo(calidad_total(), 0.0);
    let mundo_p7 = render_mundo(config_p7(), &[antorcha(2.0)], 0.0);
    let cielo_p7 = render_cielo(config_p7(), 0.0);
    for flag in [
        QUALITY_AMBIENT,
        QUALITY_TONEMAP,
        QUALITY_DITHER,
        QUALITY_FOG_HEIGHT,
        QUALITY_INSCATTER,
        QUALITY_SUN_DISC,
        QUALITY_TORCH,
    ] {
        let mundo_sin = render_mundo(calidad_sin(flag), &[antorcha(2.0)], 0.0);
        let cielo_sin = render_cielo(calidad_sin(flag), 0.0);
        let delta_mundo = max_delta(&mundo_completo, &mundo_sin);
        let delta_cielo = max_delta(&cielo_completo, &cielo_sin);
        assert!(
            delta_mundo > 0 || delta_cielo > 0,
            "apagar {flag:#x} no cambia nada: la mejora no se puede aislar"
        );
        let mundo_solo = render_mundo(calidad_solo(flag), &[antorcha(2.0)], 0.0);
        let cielo_solo = render_cielo(calidad_solo(flag), 0.0);
        assert!(
            max_delta(&mundo_solo, &mundo_p7) > 0 || max_delta(&cielo_solo, &cielo_p7) > 0,
            "encender {flag:#x} solo no hace nada en las fixtures"
        );
        println!("[p9] {flag:#x}: apagarlo mueve mundo {delta_mundo} / cielo {delta_cielo}");
    }
}

#[test]
#[ignore = "requiere GPU; ejecutar con WGPU_BACKEND=vulkan"]
fn p9_el_ambiente_hemisferico_tine_la_sombra_sin_cambiar_el_brillo() {
    // La premisa medible: el tinte no cambia la luminancia (el brillo sigue siendo el de
    // P7) y sí cambia el color: el cenit vira a azul. El píxel del shader y el oráculo
    // CPU deben coincidir en el ORDEN de canales (b > r) en una cara +Y.
    let sin = render_mundo(config_p7(), &[], 0.0);
    let con = render_mundo(calidad_total(), &[], 0.0);
    let delta_luma = (mean_luma(&sin) - mean_luma(&con)).abs();
    // Fila inferior: es suelo (normal +Y), no la pared ni el cielo.
    let p7_pixel = centro(&sin, WIDTH / 2, HEIGHT - 6);
    let p9_pixel = centro(&con, WIDTH / 2, HEIGHT - 6);
    println!(
        "[p9] luma P7 {:.4} vs P9 {:.4} (delta {:.4}); techo P7 {p7_pixel:?} P9 {p9_pixel:?}",
        mean_luma(&sin),
        mean_luma(&con),
        delta_luma
    );
    assert!(
        delta_luma < 0.01,
        "el ambiente hemisférico no debe cambiar el brillo: {delta_luma}"
    );
    assert!(max_delta(&sin, &con) > 0, "el tinte tiene que verse");
    let p7_gap = f32::from(p7_pixel[2]) - f32::from(p7_pixel[0]);
    let p9_gap = f32::from(p9_pixel[2]) - f32::from(p9_pixel[0]);
    assert!(
        p9_gap > p7_gap,
        "el cenit debe teñir de azul: hueco azul-rojo P7 {p7_gap}, P9 {p9_gap}"
    );
    // El oráculo CPU describe la MISMA cara: su luma es la de P7 y su canal azul manda.
    let oracle = ambient_hemispheric(&calidad_total(), [0.0, 1.0, 0.0], 0.80, 1.0);
    assert!(oracle[2] > oracle[0], "{oracle:?}");
    // La luma del oráculo es la MISMA que la de P7 para esa cara: sky_curve=1 y
    // sun_dot=0.80 => 0.55 + 0.45*0.80. El tinte no toca la escala.
    let expected = 0.55 + 0.45 * 0.80;
    assert!(
        (luma(oracle) - expected).abs() < 1.0e-4,
        "luma {:.6} vs P7 {expected:.4}",
        luma(oracle)
    );
}

#[test]
#[ignore = "requiere GPU; ejecutar con WGPU_BACKEND=vulkan"]
fn p9_el_tonemap_elimina_el_recorte_duro_de_la_luz_aditiva() {
    // Con una luz dinámica intensa el color lineal pasa de 1 y P7 recorta a 255. El
    // hombro de P9 comprime en vez de recortar: menos píxeles a 255.
    let sin = render_mundo(config_p7(), &[antorcha(10.0)], 0.0);
    let con = render_mundo(calidad_solo(QUALITY_TONEMAP), &[antorcha(10.0)], 0.0);
    let clipped_sin = clipped(&sin);
    let clipped_con = clipped(&con);
    println!("[p9] recorte: P7 {clipped_sin} px a 255, P9 {clipped_con}");
    assert!(
        clipped_sin > 40,
        "la fixture debe saturar en P7: {clipped_sin}"
    );
    assert!(
        clipped_con < clipped_sin,
        "el tonemap debe reducir el recorte: {clipped_con} < {clipped_sin}"
    );
    // Y el oráculo CPU del hombro es la identidad por debajo de la rodilla: eso es lo
    // que evita aplastar las sombras que P7 conserva.
    let knee = vx_render::atmosphere::QUALITY_TONEMAP_KNEE;
    let linear = [0.5f32, 0.5, 0.5];
    assert_eq!(
        tonemap_shoulder(linear, DEFAULT_QUALITY_WHITE_POINT),
        linear,
        "por debajo de la rodilla ({knee}) el tonemap no toca nada"
    );
}

#[test]
#[ignore = "requiere GPU; ejecutar con WGPU_BACKEND=vulkan"]
fn p9_el_dither_reparte_los_niveles_sin_cambiar_la_media() {
    // Dithering de ±0,5 LSB: cada canal se mueve como mucho un nivel de 8 bits y la
    // media de la imagen no cambia de forma medible. Se aplica al cielo, que es la zona
    // con gradiente suave donde P7 hace bandas.
    // Solo el bit de dither: el disco solar y la dispersión moverían la imagen mucho
    // más que ±0,5 LSB y esta prueba mide justo la cuantización.
    let sin = render_cielo(config_p7(), 0.0);
    let con = render_cielo(calidad_solo(QUALITY_DITHER), 0.0);
    let delta_max = max_delta(&sin, &con);
    let delta_media = (mean_luma(&sin) - mean_luma(&con)).abs();
    println!("[p9] dither: delta maximo por canal {delta_max}, delta de luma media {delta_media}");
    assert!(
        delta_max <= 1,
        "el dither no puede mover más de 1 nivel: {delta_max}"
    );
    assert!(delta_max >= 1, "el dither tiene que verse en el cielo");
    assert!(
        delta_media < 0.5 / 255.0 + 1.0e-4,
        "media alterada: {delta_media}"
    );
    // La magnitud coincide con el oráculo CPU de IGN (±0,5 LSB).
    let mut worst = 0.0f32;
    for y in 0..8u32 {
        for x in 0..8u32 {
            worst = worst.max(dither_offset(x, y).abs());
        }
    }
    assert!(worst <= 0.5, "IGN fuera de ±0,5 LSB: {worst}");
}

#[test]
#[ignore = "requiere GPU; ejecutar con WGPU_BACKEND=vulkan"]
fn p9_la_niebla_por_altura_espesa_los_valles() {
    // La cámara mira el suelo desde arriba: el terreno está por debajo del ojo, así que
    // la densidad efectiva sube. Se contrasta con el oráculo CPU en vez de con un número
    // mágico de píxeles.
    let base = config_p7();
    let sin = render_mundo(base, &[], 0.0);
    let con = render_mundo(calidad_solo(QUALITY_FOG_HEIGHT), &[], 0.0);
    let near = centro(&sin, WIDTH / 2, HEIGHT / 2);
    let far = centro(&con, WIDTH / 2, HEIGHT / 2);
    println!("[p9] niebla por altura: centro P7 {near:?} vs P9 {far:?}");
    assert!(
        max_delta(&sin, &con) > 0,
        "la niebla por altura debe cambiar un valle"
    );
    let density = base.fog_density;
    let flat = fog_factor_height(60.0, density, 14.0, 14.0, 32.0);
    let valley = fog_factor_height(60.0, density, 0.0, 14.0, 32.0);
    assert!(valley > flat, "{valley} vs {flat}");
}

#[test]
#[ignore = "requiere GPU; ejecutar con WGPU_BACKEND=vulkan"]
fn p9_el_parpadeo_de_la_antorcha_es_determinista_y_depende_del_tiempo() {
    // Mismo tiempo = misma imagen; tick distinto = cambio acotado (no es ruido de azar).
    let config = calidad_total();
    let t0 = render_mundo(config, &[antorcha(2.0)], 0.0);
    let t0_otra_vez = render_mundo(config, &[antorcha(2.0)], 0.0);
    let t1 = render_mundo(config, &[antorcha(2.0)], 1.0 / 15.0);
    assert_eq!(
        max_delta(&t0, &t0_otra_vez),
        0,
        "determinista con el mismo t"
    );
    let delta = max_delta(&t0, &t1);
    println!("[p9] parpadeo: delta entre ticks {delta}");
    assert!(delta > 0, "el parpadeo tiene que verse");
    assert!(
        delta <= 40,
        "el parpadeo debe ser sutil, no un flash: {delta}"
    );
    // Sin la mejora encendida el tiempo no importa: el camino de P7 no lo lee.
    let base = config_p7();
    assert_eq!(
        max_delta(
            &render_mundo(base, &[antorcha(2.0)], 0.0),
            &render_mundo(base, &[antorcha(2.0)], 5.0)
        ),
        0,
        "sin torch el tiempo es inerte"
    );
}

#[test]
#[ignore = "requiere GPU; ejecutar con WGPU_BACKEND=vulkan"]
fn p9_el_borde_del_streaming_sigue_sin_costura_con_calidad() {
    // La invariante que más fácil se rompe: con tonemap y dither activos el fragmento de
    // mundo con niebla f=1 debe seguir dando el MISMO píxel que el triángulo de cielo. Si
    // el tonemap se aplicara antes de mezclar la niebla, el borde se vería.
    let camera = test_gpu::camera_ortografica(
        [16.0, 16.0, 0.0],
        [16.0, 16.0, -192.0],
        [0.0, 1.0, 0.0],
        20.0,
    );
    let (vertices, indices) = pared(15);
    let section = LitSection {
        key: SectionKey([0, 0, -6]),
        vertices: &vertices,
        indices: &indices,
    };
    let config = calidad_total()
        .with_fog_margin(32.0)
        .expect("margen de una columna");
    let cielo = render_lit_scene_with_lights_atmosphere(
        WIDTH,
        HEIGHT,
        &[],
        camera,
        &TextureSource::Classic,
        &[],
        LightsConfig::default(),
        config,
    )
    .expect("cielo del borde");
    let mundo = render_lit_scene_with_lights_atmosphere(
        WIDTH,
        HEIGHT,
        &[section],
        camera,
        &TextureSource::Classic,
        &[],
        LightsConfig::default(),
        config,
    )
    .expect("pared del borde");
    let seam = max_delta(&mundo, &cielo);
    println!("[p9] costura con calidad: {seam}");
    // P8 midió 0 con margen de una columna sin calidad; P9 exige lo mismo CON calidad:
    // tonemap y dither se aplican después de mezclar la niebla precisamente para esto.
    assert!(
        seam <= 2,
        "el borde debe seguir fundiéndose con el cielo tonemapado: {seam}"
    );
}

#[test]
#[ignore = "requiere GPU; ejecutar con WGPU_BACKEND=vulkan"]
fn p9_el_tonemap_del_shader_coincide_con_el_oraculo_cpu() {
    // El cielo permite recalcular el valor esperado entero en CPU: se toma el color
    // lineal de P7 en un píxel, se le aplica el oráculo del tonemap y se compara con el
    // píxel del shader de calidad. El dither mueve ±0,5 LSB y el redondeo del target
    // otro tanto: 2 niveles es el margen honesto.
    // Solo el bit de tonemap: el disco solar haría que el píxel comparado no fuera el de
    // P7 y la comparación contra el oráculo dejaría de ser la misma entrada.
    let sin = render_cielo(config_p7(), 0.0);
    let con = render_cielo(calidad_solo(QUALITY_TONEMAP), 0.0);
    let mut worst = 0u8;
    for y in (0..HEIGHT).step_by(7) {
        for x in (0..WIDTH).step_by(7) {
            let reference = centro(&sin, x, y);
            let shader = centro(&con, x, y);
            let linear = [
                test_gpu::srgb_decode(reference[0]),
                test_gpu::srgb_decode(reference[1]),
                test_gpu::srgb_decode(reference[2]),
            ];
            let oracle = tonemap_shoulder(linear, DEFAULT_QUALITY_WHITE_POINT);
            for channel in 0..3 {
                let expected = test_gpu::srgb_encode(oracle[channel]);
                worst = worst.max(shader[channel].abs_diff(expected));
            }
        }
    }
    println!("[p9] oraculo vs shader: delta maximo {worst} niveles");
    assert!(
        worst <= 2,
        "el shader se separa del oráculo en {worst} niveles"
    );
}
