//! Regresiones GPU opt-in del agua de F9 (render transparente por espesor).
//!
//! Ignoradas en `cargo test --workspace` (necesitan adaptador gráfico); llaman al mismo
//! pipeline de producción que el juego: terreno → cielo → agua.
//!
//! Incluye las regresiones del fundido del borde del detalle ×1: en el borde el agua cercana
//! coincide con la representación lejana (macro-sección ×2) y es opaca; dentro del anillo no
//! cambia ni un píxel.

use vx_render::atmosphere::{
    AtmosphereConfig, DEFAULT_QUALITY_WHITE_POINT, QUALITY_ALL, QUALITY_TONEMAP,
};
use vx_render::lit_vertex::{LitVertex, VertexLight};
use vx_render::{Camera, MeshVertex, SectionKey};

use crate::offscreen::{
    render_lit_atmosphere, render_lit_atmosphere_scaled, render_lit_atmosphere_water,
};
use crate::water_render::WaterRuntime;
use crate::world_pipeline;
use crate::{test_gpu, texture_source::TextureSource, BlockAtlas};

const W: u32 = 32;
const H: u32 = 32;

/// Suelo opaco de 1×1 bloque en y=1 (cara +Y), el mismo que usan las pruebas de P7.
fn floor() -> (Vec<LitVertex>, Vec<u32>) {
    let (mesh, indices) = test_gpu::face_quad(2);
    let light = VertexLight::new(15, 0, 3, 0).expect("luz");
    (
        mesh.into_iter().map(|v| LitVertex::new(v, light)).collect(),
        indices,
    )
}

/// Superficie de agua de 1×1 bloque a 1,5 de altura, en coordenadas finas (octavos), con el
/// espesor de columna dado en el `pad` (octavos).
fn water(depth_octants: u16) -> (Vec<LitVertex>, Vec<u32>) {
    let light = VertexLight::new(15, 0, 3, 0).expect("luz");
    let corners = [[0u16, 12, 0], [8, 12, 0], [8, 12, 8], [0, 12, 8]];
    let vertices = corners
        .into_iter()
        .map(|p| {
            // Bit 15 de x marca coordenadas finas (octavos).
            let mesh = MeshVertex::new([p[0] | 0x8000, p[1], p[2]], 2, 0);
            LitVertex::with_pad(mesh, light, depth_octants)
        })
        .collect();
    (vertices, vec![0, 1, 2, 0, 2, 3])
}

fn config() -> AtmosphereConfig {
    AtmosphereConfig::for_stream_radius(6)
        .expect("radio")
        .with_fog_density(0.0)
        .expect("sin niebla")
}

fn render(depth: Option<u16>, atmosphere: AtmosphereConfig) -> Vec<u8> {
    let (fv, fi) = floor();
    let camera = test_gpu::face_camera(2).0;
    match depth {
        Some(d) => {
            let (wv, wi) = water(d);
            render_lit_atmosphere_water(
                W,
                H,
                SectionKey([0; 3]),
                &fv,
                &fi,
                &wv,
                &wi,
                camera,
                &TextureSource::Classic,
                atmosphere,
                0.0,
            )
            .expect("render con agua")
        }
        None => render_lit_atmosphere(
            W,
            H,
            SectionKey([0; 3]),
            &fv,
            &fi,
            camera,
            &TextureSource::Classic,
            atmosphere,
        )
        .expect("render sin agua"),
    }
}

fn center(image: &[u8]) -> [u8; 4] {
    test_gpu::pixel(image, W, W / 2, H / 2)
}

#[test]
#[ignore = "requiere GPU; ejecutar con WGPU_BACKEND=vulkan o gl"]
fn el_agua_de_detalle_aplica_la_niebla_por_altura_de_calidad() {
    use vx_render::atmosphere::QUALITY_FOG_HEIGHT;

    let (vertices, indices) = water(96);
    let mut camera = test_gpu::face_camera(2).0;
    // Se mantiene el encuadre de la lámina y se simula el desnivel en el uniform de niebla.
    camera.eye[1] += 64.0;
    let base = config().with_fog_density(0.00004).expect("densidad");
    let render_water = |atmosphere| {
        render_lit_atmosphere_water(
            W,
            H,
            SectionKey([0; 3]),
            &[],
            &[],
            &vertices,
            &indices,
            camera,
            &TextureSource::Classic,
            atmosphere,
            0.0,
        )
        .expect("render de la lámina")
    };
    let legacy = center(&render_water(base));
    let quality = center(&render_water(
        base.with_quality(QUALITY_FOG_HEIGHT).expect("calidad"),
    ));
    assert!(
        legacy[0].abs_diff(quality[0]) >= 3,
        "el agua debe cambiar al activar la niebla de calidad: {legacy:?} → {quality:?}"
    );
}

#[test]
#[ignore = "requiere GPU; ejecutar con WGPU_BACKEND=vulkan o gl"]
fn agua_sin_malla_es_la_imagen_sin_agua() {
    let plain = render(None, config());
    let (fv, fi) = floor();
    // Malla de agua vacía: el pase de agua se activa pero no dibuja nada.
    let empty = render_lit_atmosphere_water(
        W,
        H,
        SectionKey([0; 3]),
        &fv,
        &fi,
        &[],
        &[],
        test_gpu::face_camera(2).0,
        &TextureSource::Classic,
        config(),
        0.0,
    )
    .expect("agua vacía");
    assert_eq!(plain, empty, "sin geometría de agua la imagen no cambia");
}

#[test]
#[ignore = "requiere GPU; ejecutar con WGPU_BACKEND=vulkan o gl"]
fn la_transparencia_baja_con_la_profundidad_de_agua() {
    let base = center(&render(None, config()));
    println!("[agua] base {base:?}");
    let depths = [2u16, 16, 64, 255];
    let mut red = Vec::new();
    let mut distance = Vec::new();
    for d in depths {
        let pixel = center(&render(Some(d), config()));
        red.push(pixel[0]);
        distance.push(
            (0..3)
                .map(|c| (i32::from(pixel[c]) - i32::from(base[c])).abs())
                .sum::<i32>(),
        );
    }
    println!("[agua] rojo por profundidad {depths:?}: {red:?}; distancia al suelo: {distance:?}");
    assert!(
        distance.windows(2).all(|w| w[0] <= w[1]),
        "el agua tapa más el fondo cuanto más profunda: {distance:?}"
    );
    assert!(
        distance[3] > distance[0] + 20,
        "agua profunda se distingue claramente de agua somera: {distance:?}"
    );
    assert!(
        red.windows(2).all(|w| w[0] >= w[1]),
        "el rojo se absorbe antes: {red:?}"
    );
}

#[test]
#[ignore = "requiere GPU; ejecutar con WGPU_BACKEND=vulkan o gl"]
fn la_preset_subacuatica_tine_el_cielo_de_agua() {
    let (fv, fi): (Vec<LitVertex>, Vec<u32>) = (Vec::new(), Vec::new());
    let sky = |config: AtmosphereConfig| {
        render_lit_atmosphere(
            W,
            H,
            SectionKey([0; 3]),
            &fv,
            &fi,
            test_gpu::camera_at([0.0; 3], [0.0, 0.0, 1.0], [0.0, 1.0, 0.0]),
            &TextureSource::Classic,
            config,
        )
        .expect("cielo")
    };
    let above = center(&sky(config()));
    let under = center(&sky(config().underwater()));
    println!("[agua] cielo sobre el agua {above:?} / bajo el agua {under:?}");
    assert_ne!(above, under);
    assert!(
        under[1] > under[0] && under[2] >= under[0],
        "bajo el agua domina el verde-azul: {under:?}"
    );
    assert!(
        under.iter().take(3).map(|&c| u32::from(c)).sum::<u32>()
            < above.iter().take(3).map(|&c| u32::from(c)).sum::<u32>(),
        "bajo el agua es más oscuro"
    );
}

/// Capa del agua en el atlas (`TileId::Water`; `world_pipeline.rs` fija el 5 del WGSL).
const WATER_TILE: u16 = vx_core::tex::TileId::Water as u16;

/// Quad de agua **×1** en coordenadas finas (octavos): `side` bloques de lado a la altura
/// `y_octants`, con el espesor de columna que lee `water.wgsl` en el `pad`.
///
/// `sky` es la luz de cielo del vértice: la celda de agua filtra un nivel, así que en mar
/// abierto vale 14 mientras la macro-sección lee la celda de aire de encima (15).
fn detail_water(
    side: u16,
    y_octants: u16,
    thickness_octants: u16,
    sky: u8,
) -> (Vec<LitVertex>, Vec<u32>) {
    let light = VertexLight::new(sky, 0, 3, 0).expect("luz");
    let side = side * 8;
    let corners = [
        [0u16, y_octants, 0],
        [side, y_octants, 0],
        [side, y_octants, side],
        [0, y_octants, side],
    ];
    let vertices = corners
        .into_iter()
        .map(|p| {
            LitVertex::with_pad(
                MeshVertex::new([p[0] | 0x8000, p[1], p[2]], 2, WATER_TILE),
                light,
                thickness_octants,
            )
        })
        .collect();
    (vertices, vec![0, 1, 2, 0, 2, 3])
}

/// Superficie de agua de una **macro-sección ×2**: la representación lejana (opaca) que
/// dibuja `world_lit_*_atmosphere*.wgsl` con `water_distant_surface`. La altura local se
/// multiplica por 2 y el shader le resta 1/8, así que `local_y = 8` da y = 15,875.
fn macro_water(side: u16, local_y: u16, bucket: u8, sky: u8) -> (Vec<LitVertex>, Vec<u32>) {
    let light = VertexLight::new(sky, 0, 3, bucket).expect("luz");
    let corners = [
        [0u16, local_y, 0],
        [side, local_y, 0],
        [side, local_y, side],
        [0, local_y, side],
    ];
    let vertices = corners
        .into_iter()
        .map(|p| LitVertex::new(MeshVertex::new(p, 2, WATER_TILE), light))
        .collect();
    (vertices, vec![0, 1, 2, 0, 2, 3])
}

/// Quad opaco de suelo (capa 0) con la luz de cielo dada: dos suelos de brillo muy distinto
/// para detectar si el agua los deja ver.
fn floor_quad(side: u16, y: u16, sky: u8) -> (Vec<LitVertex>, Vec<u32>) {
    let light = VertexLight::new(sky, 0, 3, 0).expect("luz");
    let corners = [[0u16, y, 0], [side, y, 0], [side, y, side], [0, y, side]];
    let vertices = corners
        .into_iter()
        .map(|p| LitVertex::new(MeshVertex::new(p, 2, 0), light))
        .collect();
    (vertices, vec![0, 1, 2, 0, 2, 3])
}

/// Cámara ortográfica que mira al agua desde `eye` con media extensión `half`. El plano
/// lejano es grande a propósito: el ojo se aleja 300 bloques del agua para caer en la franja
/// del borde del detalle.
fn looking_camera(eye: [f32; 3], look: [f32; 3], half: f32) -> Camera {
    Camera {
        view_proj: test_gpu::mul(
            test_gpu::ortho_rh(half, 0.1, 4000.0),
            test_gpu::look_at_rh(eye, look, [0.0, 1.0, 0.0]),
        ),
        eye,
    }
}

/// Configuración con anillo ×2 fuera: borde del detalle ×1 en `edge` bloques (256 = radio 8
/// columnas, el preset alto) y sin niebla, para medir solo el color del agua.
fn config_con_borde(edge: f32) -> AtmosphereConfig {
    AtmosphereConfig {
        water_detail_edge: edge,
        ..config()
    }
}

/// El agua ×1 lee la luz de su propia celda y la malla lejana la de la celda de aire de
/// encima: entre las dos hay justo el coste de transmisión del agua. La franja suma ese nivel
/// (`WATER_SKY_LEVELS_HIDDEN` en `atmosphere_common.wgsl`) antes de evaluar la superficie
/// lejana; si el coste del agua cambiara, este test lo avisa.
#[test]
fn el_agua_filtra_un_nivel_de_cielo_respecto_al_aire_de_encima() {
    assert_eq!(vx_core::sky::transmission_cost(vx_core::WATER), 1);
}

/// Atmósfera del preset alto en un mundo vertical con horizonte a 4096: niebla lejana,
/// perspectiva aérea, margen horizontal y la niebla vertical de la ventana de 15 secciones.
fn atmosfera_preset_alto(flags: u32) -> AtmosphereConfig {
    let config = AtmosphereConfig::for_view_distance(4096.0)
        .expect("vista 4096")
        .with_aerial(3072.0)
        .expect("aerial")
        .with_fog_margin(409.6)
        .expect("margen")
        .with_vertical_fog(224.0, 32.0)
        .expect("niebla vertical")
        .with_quality(flags)
        .expect("calidad");
    if flags & QUALITY_TONEMAP != 0 {
        config
            .with_quality_white_point(DEFAULT_QUALITY_WHITE_POINT)
            .expect("punto blanco")
    } else {
        config
    }
}

/// La misma atmósfera con el borde del anillo ×1 activo.
fn con_borde(base: AtmosphereConfig, edge: f32) -> AtmosphereConfig {
    AtmosphereConfig {
        water_detail_edge: edge,
        ..base
    }
}

/// Casos del borde: etiqueta, octavos de espesor del agua ×1 y cubeta de profundidad que la
/// malla ×2 guardaría para esa misma columna.
const CASOS_DEL_BORDE: [(&str, u16, u8); 3] = [
    // 3 bloques = 24 octavos: cubeta 1 (2..=3 bloques).
    ("somera 3 b", 24, 1),
    // 30 bloques: cubeta 6 (29..=40 bloques), que la malla lejana decodifica como 36.
    ("media 30 b", 240, 6),
    // 60 bloques: el `pad` satura en 255 octavos y la cubeta es la del mar abierto.
    ("profunda 60 b", 255, 7),
];

#[test]
#[ignore = "requiere GPU; ejecutar con WGPU_BACKEND=vulkan o gl"]
fn el_agua_del_borde_del_detalle_coincide_con_la_lejana() {
    // 33 px de lado (impar): el píxel central cae exactamente en el punto de mira, así que
    // las dos representaciones se comparan en el mismo punto de mundo.
    const SIDE: u32 = 33;
    const MID: u32 = SIDE / 2;
    // Clave con origen y=32 para que el AABB de la sección contenga la lámina (y=63).
    let key = SectionKey([0, 1, 0]);
    let source = TextureSource::Classic;
    // Dos geometrías: la del informe del juego (36 bloques sobre el mar, incidencia de 8°) y
    // una alta que satura la niebla vertical (260 bloques encima, 41°), donde la malla lejana
    // la lleva apagada y el agua ×1 no.
    let geometrias = [
        (
            "rasante 8°",
            looking_camera(
                [316.0, 63.0 + 300.0 * 8f32.to_radians().tan(), 16.0],
                [16.0, 63.0, 16.0],
                24.0,
            ),
        ),
        (
            "alto 41°",
            looking_camera([316.0, 323.0, 16.0], [16.0, 63.0, 16.0], 24.0),
        ),
    ];
    for (ruta, flags) in [("sin calidad", 0u32), ("calidad", QUALITY_ALL)] {
        let base = atmosfera_preset_alto(flags);
        for (caso, octavos, cubo) in CASOS_DEL_BORDE {
            // Cielo del caso real: la celda de agua filtra un nivel y la malla lejana lee la
            // de aire de encima. La franja tiene que sumar ese nivel.
            let (near_v, near_i) = detail_water(32, 248, octavos, 14);
            let (far_v, far_i) = macro_water(32, 16, cubo, 15);
            for (geometria, camera) in geometrias {
                let lejos = render_lit_atmosphere_scaled(
                    SIDE, SIDE, key, &far_v, &far_i, 2.0, camera, &source, base,
                )
                .expect("agua lejana ×2");
                let cerca = render_lit_atmosphere_water(
                    SIDE,
                    SIDE,
                    key,
                    &[],
                    &[],
                    &near_v,
                    &near_i,
                    camera,
                    &source,
                    con_borde(base, 256.0),
                    0.0,
                )
                .expect("agua ×1 en el borde");
                // Sin borde activo es el comportamiento anterior a este arreglo: deja por
                // escrito cuánto se separaban las dos representaciones.
                let anterior = render_lit_atmosphere_water(
                    SIDE,
                    SIDE,
                    key,
                    &[],
                    &[],
                    &near_v,
                    &near_i,
                    camera,
                    &source,
                    con_borde(base, 0.0),
                    0.0,
                )
                .expect("agua ×1 sin fundido");
                let lejos_px = test_gpu::pixel(&lejos, SIDE, MID, MID);
                let cerca_px = test_gpu::pixel(&cerca, SIDE, MID, MID);
                let anterior_px = test_gpu::pixel(&anterior, SIDE, MID, MID);
                let delta = test_gpu::diff(test_gpu::rgb(cerca_px), test_gpu::rgb(lejos_px));
                let delta_anterior =
                    test_gpu::diff(test_gpu::rgb(anterior_px), test_gpu::rgb(lejos_px));
                println!(
                    "[agua] {ruta} · {caso} · {geometria}: ×1 {cerca_px:?} · ×2 {lejos_px:?} · Δ{delta} (antes Δ{delta_anterior} con {anterior_px:?})"
                );
                assert!(
                    delta <= 2,
                    "{ruta} · {caso} · {geometria}: en el borde el agua cercana debe ser la lejana: ×1 {cerca_px:?} · ×2 {lejos_px:?} (Δ {delta})"
                );
            }
        }
    }

    // Alfa 1: con dos suelos de brillo muy distinto debajo, el píxel del agua no cambia.
    let base = atmosfera_preset_alto(0);
    let camera = geometrias[0].1;
    let (near_v, near_i) = detail_water(32, 248, 255, 14);
    // Suelo a y=62 (un bloque bajo la lámina, que está a y=63 con la clave [0,1,0]).
    let (bright, bright_i) = floor_quad(32, 30, 15);
    let (dark, dark_i) = floor_quad(32, 30, 0);
    let over = |floor_v: &[LitVertex], floor_i: &[u32]| {
        render_lit_atmosphere_water(
            SIDE,
            SIDE,
            key,
            floor_v,
            floor_i,
            &near_v,
            &near_i,
            camera,
            &source,
            con_borde(base, 256.0),
            0.0,
        )
        .expect("agua con suelo")
    };
    let over_bright = test_gpu::pixel(&over(&bright, &bright_i), SIDE, MID, MID);
    let over_dark = test_gpu::pixel(&over(&dark, &dark_i), SIDE, MID, MID);
    assert_eq!(
        over_bright, over_dark,
        "en el borde el agua debe ser opaca (el suelo no puede transparentarse)"
    );
}

#[test]
#[ignore = "requiere GPU; ejecutar con WGPU_BACKEND=vulkan o gl"]
fn el_agua_lejos_del_borde_del_detalle_no_cambia() {
    const SIDE: u32 = 33;
    const MID: u32 = SIDE / 2;
    // Ojo cerca del agua: la distancia horizontal (24..56) queda por debajo del arranque de
    // la franja (256 − 64), así que el fundido vale 0 en toda la lámina. La vista no es
    // vertical para que el rayo siga por debajo del agua y encuentre el suelo del fondo.
    let camera = looking_camera([16.0, 40.0, 56.0], [16.0, 15.875, 16.0], 24.0);
    let key = SectionKey([0, 0, 0]);
    let source = TextureSource::Classic;
    let (water_v, water_i) = detail_water(32, 127, 40, 15);
    // Suelo justo debajo de la lámina: el color de fondo se ve a través del agua translúcida.
    let (bright, bright_i) = floor_quad(32, 15, 15);
    let (dark, dark_i) = floor_quad(32, 15, 0);
    let render = |atmo: AtmosphereConfig, floor_v: &[LitVertex], floor_i: &[u32]| {
        render_lit_atmosphere_water(
            SIDE, SIDE, key, floor_v, floor_i, &water_v, &water_i, camera, &source, atmo, 0.0,
        )
        .expect("agua cerca del ojo")
    };

    // Con el borde activo, lejos de la franja la imagen es byte a byte la de sin anillo.
    let con_borde = render(config_con_borde(256.0), &bright, &bright_i);
    let sin_borde = render(config_con_borde(0.0), &bright, &bright_i);
    assert_eq!(
        con_borde, sin_borde,
        "fuera de la franja el borde del detalle no debe cambiar ni un píxel"
    );

    // Y sigue siendo translúcida: el suelo de debajo se ve (dos suelos, dos imágenes).
    let one = test_gpu::pixel(
        &render(config_con_borde(256.0), &bright, &bright_i),
        SIDE,
        MID,
        MID,
    );
    let other = test_gpu::pixel(
        &render(config_con_borde(256.0), &dark, &dark_i),
        SIDE,
        MID,
        MID,
    );
    println!("[agua] lejos del borde: suelo claro {one:?} · suelo oscuro {other:?}");
    assert_ne!(
        one, other,
        "fuera de la franja el agua cercana conserva su transparencia"
    );
    // La franja no debe comerse el anillo: con el borde a 0 y a 256 la diferencia es cero
    // también con el suelo oscuro.
    assert_eq!(
        render(config_con_borde(256.0), &dark, &dark_i),
        render(config_con_borde(0.0), &dark, &dark_i),
        "la franja de fundido no actúa dentro del anillo"
    );
}

/// Regresión de F13-P6a: el agua reutiliza el layout del grupo 1 del terreno. Con luces
/// dinámicas ese layout exige 160 B por sección; si el bind group del agua enlaza solo el
/// origen (16 B), wgpu aborta en `create_bind_group` con "Binding size 16 ... less than
/// minimum 160" (label `section-origins`). Antes del fix, el arranque con `--water` y
/// `--hand-light`/`--lights` moría aquí.
///
/// Reproduce la construcción real de `WgpuBackend::enable_water`: se crea el pipeline de
/// mundo con luces + atmósfera y el `WaterRuntime` con ese mismo layout de sección.
#[test]
#[ignore = "requiere GPU; ejecutar con WGPU_BACKEND=vulkan o gl"]
fn el_agua_con_luces_respeta_el_minimo_del_layout_del_terreno() {
    let (device, queue) = test_gpu::device();
    let limits = device.limits();
    let atlas = BlockAtlas::new(&device, &queue, &limits).expect("atlas");
    let world = world_pipeline::create_lit_lights_atmosphere(
        &device,
        test_gpu::TARGET_FORMAT,
        &atlas.layout,
    );
    let (wv, wi) = water(16);
    test_gpu::sin_errores_de_validacion(&device, || {
        let mut runtime = WaterRuntime::new(
            &device,
            test_gpu::TARGET_FORMAT,
            &world.camera_layout,
            &world.section_layout,
            &atlas.layout,
        );
        runtime
            .upload(&device, &queue, SectionKey([0; 3]), &wv, &wi)
            .expect("subir agua con el layout de luces");
    });
    println!("[agua+luces] bind group del agua compatible con el layout del terreno");
}

/// Fase C, paso C3: el agua sigue la hora. A mediodía la imagen es la de siempre; a
/// medianoche el agua se oscurece (ya no queda cian brillante).
#[test]
#[ignore = "requiere GPU; ejecutar con WGPU_BACKEND=vulkan o gl"]
fn el_agua_sigue_la_hora_y_a_mediodia_no_cambia() {
    use vx_render::atmosphere::daylight::sky_state;
    let base = config();
    let reference = center(&render(Some(16), base));
    let noon = center(&render(Some(16), sky_state(0.25, 0).apply(base)));
    assert_eq!(reference, noon, "el agua a mediodía debe ser la de siempre");
    let midnight = center(&render(Some(16), sky_state(0.75, 0).apply(base)));
    let sum = |p: [u8; 4]| u32::from(p[0]) + u32::from(p[1]) + u32::from(p[2]);
    println!("[agua] mediodía {reference:?} · medianoche {midnight:?}");
    assert!(
        sum(midnight) * 2 < sum(reference),
        "de noche el agua debe oscurecerse: {midnight:?} frente a {reference:?}"
    );
}
