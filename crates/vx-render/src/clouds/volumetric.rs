//! Parámetros y referencia en CPU del raymarch volumétrico de nubes (ADR-010, paso B4).
//!
//! Las constantes y funciones puras de este módulo reflejan 1:1 a `clouds_volumetric.wgsl`
//! para que las pruebas unitarias verifiquen sin GPU la intersección rayo–banda, la
//! conversión de profundidad (Z estándar e invertida), el bloque 4×4 de profundidad,
//! el estiramiento del canal B, el perfil vertical, la fase de Henyey-Greenstein y la
//! transición a la capa 2D lejana a partir de [`CLOUD_D_MAX`].

use std::f32::consts::PI;

/// Base de la banda volumétrica de nubes, en bloques (ADR-010 §2.1).
pub const CLOUD_BAND_MIN: f32 = 600.0;
/// Techo de la banda volumétrica de nubes, en bloques (ADR-010 §2.1).
pub const CLOUD_BAND_MAX: f32 = 780.0;
/// Altura de la capa 2D lejana dentro del raymarch volumétrico: centro vertical de la banda
/// (`y = 690`) para continuar sin escalón ni línea flotante sobre las montañas al mirar desde
/// encima de `y = 800`, cortándose con `t_scene` contra el terreno lejano.
pub const CLOUD_BAND_MID: f32 = 0.5 * (CLOUD_BAND_MIN + CLOUD_BAND_MAX);
/// Franja de contacto suave (bloques) de la capa 2D lejana contra laderas que cruzan `y = 690`.
pub const CLOUD_FAR_DEPTH_FADE: f32 = 90.0;
/// Distancia máxima de raymarch en bloques por defecto. Calibrada en B6 (RX 5700): con 2000–2500
/// se ven franjas planas de la capa lejana en el horizonte; con 3200 casi desaparecen por el mismo
/// coste (decisión de diseño, 2026-11-23; ADR-010 §3.3). `--cloud-dmax` la cambia sin
/// recompilar. Más allá entra la capa 2D lejana a
/// [`CLOUD_BAND_MID`] (y = 690), pesada por la transmitancia restante.
pub const CLOUD_D_MAX: f32 = 3200.0;
/// Rango admitido para `D_max` (bloques): por debajo la banda se acaba demasiado cerca; por
/// encima del radio de vista de Ultra no aporta nada.
pub const CLOUD_D_MAX_RANGE: (f32, f32) = (500.0, 8192.0);
/// Fracción de `CLOUD_D_MAX` donde empieza el fundido cruzado entre la banda 3D y la capa 2D.
pub const CLOUD_FADE_START_FRACTION: f32 = 0.75;
/// Fracción de `CLOUD_D_MAX` donde la capa 2D lejana alcanza peso 1.
pub const CLOUD_FAR_FULL_FRACTION: f32 = 1.05;
/// Coeficiente de extinción de la banda volumétrica (`bloques⁻¹`).
pub const CLOUD_DENSITY_SCALE: f32 = 0.055;

/// Lóbulo frontal de Henyey-Greenstein (bordes plateados hacia el sol).
pub const HG_G1: f32 = 0.8;
/// Lóbulo trasero de Henyey-Greenstein (retrodispersión suave).
pub const HG_G2: f32 = -0.3;
/// Peso del lóbulo frontal en la fase de doble lóbulo.
pub const HG_BLEND: f32 = 0.65;

/// Pasos primarios en Alto (con salto de espacio vacío).
pub const PRIMARY_STEPS_HIGH: u32 = 32;
/// Pasos de luz en Alto.
pub const LIGHT_STEPS_HIGH: u32 = 4;
/// Pasos primarios en Ultra (48–64 según especificación B4).
pub const PRIMARY_STEPS_ULTRA: u32 = 56;
/// Pasos de luz en Ultra.
pub const LIGHT_STEPS_ULTRA: u32 = 6;

/// Factor de reducción por eje del target de raymarch (1920×1080 → 480×270, 1 rayo / 16 px).
pub const RAYMARCH_DIVISOR: u32 = 4;
/// Factor de reducción por eje del buffer de historia temporal (1920×1080 → 960×540).
pub const HISTORY_DIVISOR: u32 = 2;
/// Centinela de profundidad de cielo en la historia `R16Float` (cabe exacto bajo el máx. 65 504 de `f16`).
pub const SKY_DEPTH_SENTINEL: f32 = 65_000.0;
/// Salto de posición (bloques/frame) a partir del cual se descarta la historia temporal.
pub const HISTORY_JUMP_DISTANCE: f32 = 64.0;
/// Coseno mínimo del giro en un frame (~60°) antes de descartar la historia temporal.
pub const HISTORY_JUMP_COS: f32 = 0.5;
/// Peso base de mezcla temporal en cámara quieta (convergencia en ~4 frames).
pub const HISTORY_BLEND_ALPHA: f32 = 0.25;

/// Rango crudo del canal B del mapa de clima (Perlin fbm: p5 ≈ 0,31, p95 ≈ 0,70).
pub const CLOUD_TYPE_RAW_LO: f32 = 0.30;
pub const CLOUD_TYPE_RAW_HI: f32 = 0.70;

/// Uniform del pase volumétrico (32 B, alineado a `vec4`).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct VolumetricUniform {
    /// `[low_w, low_h, full_w, full_h]` en píxeles.
    pub dims: [f32; 4],
    /// `[primary_steps, light_steps, use_erosion (0|1), frame_index]`.
    pub steps: [u32; 4],
}

impl VolumetricUniform {
    /// Empaqueta dimensiones y calidad del pase para el frame `frame_index`.
    pub fn new(full: (u32, u32), low: (u32, u32), ultra: bool, frame_index: u32) -> Self {
        let (primary, light) = if ultra {
            (PRIMARY_STEPS_ULTRA, LIGHT_STEPS_ULTRA)
        } else {
            (PRIMARY_STEPS_HIGH, LIGHT_STEPS_HIGH)
        };
        Self {
            dims: [
                low.0.max(1) as f32,
                low.1.max(1) as f32,
                full.0.max(1) as f32,
                full.1.max(1) as f32,
            ],
            steps: [primary, light, u32::from(ultra), frame_index],
        }
    }
}

/// Uniform de reproyección y composición bilateral (96 B, alineado a `vec4`).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct ReprojectUniform {
    /// `view_proj` del frame anterior para reproyectar a la historia.
    pub prev_view_proj: [[f32; 4]; 4],
    /// `[half_w, half_h, full_w, full_h]` en píxeles.
    pub dims: [f32; 4],
    /// `[frame_index, reset (0|1), frames_since_reset, 0]`.
    pub state: [u32; 4],
}

impl ReprojectUniform {
    /// Empaqueta matriz previa, tamaños y estado temporal de este frame.
    pub fn new(
        prev_view_proj: [[f32; 4]; 4],
        half: (u32, u32),
        full: (u32, u32),
        frame_index: u32,
        reset: bool,
        frames_since_reset: u32,
    ) -> Self {
        Self {
            prev_view_proj,
            dims: [
                half.0.max(1) as f32,
                half.1.max(1) as f32,
                full.0.max(1) as f32,
                full.1.max(1) as f32,
            ],
            state: [frame_index, u32::from(reset), frames_since_reset, 0],
        }
    }
}

/// Dimensiones del target de raymarch (1/4 del viewport por eje, mínimo 1×1).
pub fn raymarch_size(width: u32, height: u32) -> (u32, u32) {
    (
        width.max(1).div_ceil(RAYMARCH_DIVISOR),
        height.max(1).div_ceil(RAYMARCH_DIVISOR),
    )
}

/// Dimensiones del buffer de historia temporal (1/2 del viewport por eje, mínimo 1×1).
pub fn history_size(width: u32, height: u32) -> (u32, u32) {
    (
        width.max(1).div_ceil(HISTORY_DIVISOR),
        height.max(1).div_ceil(HISTORY_DIVISOR),
    )
}

/// Sub-texel 2×2 (orden Bayer) que actualiza el raymarch en `frame_index`.
pub fn bayer_subpixel(frame_index: u32) -> [u32; 2] {
    match frame_index & 3 {
        0 => [0, 0],
        1 => [1, 1],
        2 => [1, 0],
        _ => [0, 1],
    }
}

/// Estira el canal B crudo del mapa de clima (`0,30..0,70` → `0..1`) para tener estratos,
/// cúmulos y torres en lugar de concentrarse alrededor de 0,5.
pub fn stretch_cloud_type(raw: f32) -> f32 {
    let span = CLOUD_TYPE_RAW_HI - CLOUD_TYPE_RAW_LO;
    ((raw - CLOUD_TYPE_RAW_LO) / span).clamp(0.0, 1.0)
}

fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let span = edge1 - edge0;
    if span.abs() < 1.0e-6 {
        return f32::from(u8::from(x >= edge1));
    }
    let t = ((x - edge0) / span).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Perfil vertical en la banda (`h ∈ [0, 1]`) según el tipo de nube (`0` = estratos bajos,
/// `0,5` = cúmulos medios, `1` = torres hasta el techo de la banda).
pub fn height_profile(h: f32, cloud_type: f32) -> f32 {
    let h = h.clamp(0.0, 1.0);
    let t = cloud_type.clamp(0.0, 1.0);
    let base = smoothstep(0.0, 0.12, h);
    let top_hi = 0.35 + 0.65 * t;
    let top_lo = top_hi * 0.62;
    let top = 1.0 - smoothstep(top_lo, top_hi, h);
    (base * top).clamp(0.0, 1.0)
}

/// Intersección de un rayo vertical `y(t) = eye_y + t · dir_y` con la banda
/// `[band_min, band_max]` dentro de `[0, max_dist]`.
///
/// Funciona con la cámara por debajo, dentro o por encima de la banda y con rayos horizontales.
pub fn intersect_band(
    eye_y: f32,
    dir_y: f32,
    band_min: f32,
    band_max: f32,
    max_dist: f32,
) -> Option<(f32, f32)> {
    if !eye_y.is_finite()
        || !dir_y.is_finite()
        || !max_dist.is_finite()
        || max_dist <= 0.0
        || band_max <= band_min
    {
        return None;
    }
    if dir_y.abs() < 1.0e-6 {
        return (eye_y >= band_min && eye_y <= band_max).then_some((0.0, max_dist));
    }
    let t0 = (band_min - eye_y) / dir_y;
    let t1 = (band_max - eye_y) / dir_y;
    let enter = t0.min(t1).max(0.0);
    let exit = t0.max(t1).min(max_dist);
    (enter < exit).then_some((enter, exit))
}

/// Reduce un bloque 4×4 de profundidad eligiendo la muestra **más cercana** a la cámara:
/// mínimo en Z estándar (`0` = cerca, `1` = cielo) y máximo en Z invertida (`1` = cerca, `0` = cielo).
pub fn nearest_depth_in_block(depths: &[f32], reversed: bool) -> f32 {
    let init = if reversed { 0.0_f32 } else { 1.0_f32 };
    depths.iter().copied().fold(
        init,
        |acc, d| {
            if reversed {
                acc.max(d)
            } else {
                acc.min(d)
            }
        },
    )
}

/// Convierte una muestra de profundidad (`Depth32Float`) en distancia `t_scene` a lo largo del
/// rayo unitario `dir` desde `eye`, tanto en Z estándar como en Z invertida.
///
/// Si la profundidad corresponde al clear del cielo, devuelve `1.0e9` (sin obstáculo).
pub fn depth_to_scene_t(
    ndc: [f32; 2],
    depth: f32,
    reversed: bool,
    inv_view_proj: [[f32; 4]; 4],
    eye: [f32; 3],
    dir: [f32; 3],
) -> f32 {
    let is_sky = if reversed {
        depth <= 1.0e-7
    } else {
        depth >= 1.0 - 1.0e-6
    };
    if is_sky || !depth.is_finite() {
        return 1.0e9;
    }
    let clip = mul_mat4_vec4(inv_view_proj, [ndc[0], ndc[1], depth, 1.0]);
    if clip[3].abs() <= 1.0e-6 || !clip[3].is_finite() {
        return 1.0e9;
    }
    let inv_w = 1.0 / clip[3];
    let dx = clip[0] * inv_w - eye[0];
    let dy = clip[1] * inv_w - eye[1];
    let dz = clip[2] * inv_w - eye[2];
    (dx * dir[0] + dy * dir[1] + dz * dir[2]).max(0.0)
}

fn mul_mat4_vec4(m: [[f32; 4]; 4], v: [f32; 4]) -> [f32; 4] {
    let mut out = [0.0_f32; 4];
    for row in 0..4 {
        out[row] = m[0][row] * v[0] + m[1][row] * v[1] + m[2][row] * v[2] + m[3][row] * v[3];
    }
    out
}

/// Función de fase de Henyey-Greenstein normalizada sobre la esfera (`∫ HG dΩ = 1`).
pub fn hg_phase(cos_theta: f32, g: f32) -> f32 {
    let g2 = g * g;
    let denom = (1.0 + g2 - 2.0 * g * cos_theta.clamp(-1.0, 1.0)).max(1.0e-4);
    (1.0 - g2) / (4.0 * PI * denom * denom.sqrt())
}

/// Fase de doble lóbulo normalizada a media isotrópica `1` (`4π · mix(HG(g2), HG(g1), blend)`).
pub fn dual_hg(cos_theta: f32, g1: f32, g2: f32) -> f32 {
    let forward = hg_phase(cos_theta, g1);
    let back = hg_phase(cos_theta, g2);
    4.0 * PI * (HG_BLEND * forward + (1.0 - HG_BLEND) * back)
}

/// Dispersión múltiple de dos octavas (Wrenninge): octava 0 directa y octava 1 con menor
/// extinción (`0,25×`), menor contribución (`0,5×`) y fase suavizada (`0,5×` de excentricidad).
pub fn two_octave_scatter(tau_sun: f32, cos_theta: f32) -> f32 {
    let tau = tau_sun.max(0.0);
    let oct0 = (-tau).exp() * dual_hg(cos_theta, HG_G1, HG_G2);
    let oct1 = 0.5 * (-tau * 0.25).exp() * dual_hg(cos_theta, HG_G1 * 0.5, HG_G2 * 0.5);
    oct0 + oct1
}

/// Pesos `(volumetric_fade, far_layer_weight)` en la transición alrededor de `d_max`:
/// la banda 3D se atenúa entre `0,75·d_max` y `d_max`, y la capa 2D lejana a [`CLOUD_BAND_MID`]
/// entra entre `0,75·d_max` y `1,05·d_max` detrás de la banda.
pub fn distance_weights(t_sample: f32, t_plane: f32, d_max: f32) -> (f32, f32) {
    let fade_start = d_max * CLOUD_FADE_START_FRACTION;
    let far_full = d_max * CLOUD_FAR_FULL_FRACTION;
    let vol_fade = 1.0 - smoothstep(fade_start, d_max, t_sample);
    let far_weight = if t_plane > fade_start {
        smoothstep(fade_start, far_full, t_plane)
    } else {
        0.0
    };
    (vol_fade, far_weight)
}

/// Atenuación de la capa 2D lejana por contacto suave con el terreno (`t_scene - t_plane`)
/// y por ángulo rasante cerca del horizonte (`|dir_y|`).
pub fn far_layer_attenuation(t_plane: f32, t_scene: f32, dir_y: f32) -> f32 {
    if t_plane >= t_scene || !t_plane.is_finite() || !t_scene.is_finite() {
        return 0.0;
    }
    let depth_fade = smoothstep(0.0, CLOUD_FAR_DEPTH_FADE, t_scene - t_plane);
    let grazing_fade = smoothstep(0.0, 0.025, dir_y.abs());
    depth_fade * grazing_fade
}

/// Vector unitario frontal de una cámara perspectiva RH a partir de su `view_proj`
/// (la fila W es `dot(p - eye, forward)` tanto en Z estándar como en Z invertida).
pub fn camera_forward_from_view_proj(vp: [[f32; 4]; 4]) -> Option<[f32; 3]> {
    let f = [vp[0][3], vp[1][3], vp[2][3]];
    let len_sq = f[0] * f[0] + f[1] * f[1] + f[2] * f[2];
    if !len_sq.is_finite() || len_sq <= 1.0e-12 {
        return None;
    }
    let inv = 1.0 / len_sq.sqrt();
    Some([f[0] * inv, f[1] * inv, f[2] * inv])
}

/// Decide si conviene descartar toda la historia por teletransporte o giro brusco de cámara.
pub fn should_reset_history(
    prev_eye: [f32; 3],
    curr_eye: [f32; 3],
    prev_vp: [[f32; 4]; 4],
    curr_vp: [[f32; 4]; 4],
) -> bool {
    let dx = curr_eye[0] - prev_eye[0];
    let dy = curr_eye[1] - prev_eye[1];
    let dz = curr_eye[2] - prev_eye[2];
    let dist_sq = dx * dx + dy * dy + dz * dz;
    if !dist_sq.is_finite() || dist_sq > HISTORY_JUMP_DISTANCE * HISTORY_JUMP_DISTANCE {
        return true;
    }
    let (Some(pf), Some(cf)) = (
        camera_forward_from_view_proj(prev_vp),
        camera_forward_from_view_proj(curr_vp),
    ) else {
        return true;
    };
    let dot = pf[0] * cf[0] + pf[1] * cf[1] + pf[2] * cf[2];
    !dot.is_finite() || dot < HISTORY_JUMP_COS
}

/// Distancia a lo largo del rayo donde se ancla el punto 3D para reproyectar nubes con
/// `prev_view_proj` (sigue el paralaje de la banda al mover la cámara, acotado a `t_scene`).
pub fn reproject_distance(eye_y: f32, dir_y: f32, t_scene: f32) -> f32 {
    let max_t = t_scene.clamp(1.0, CLOUD_D_MAX);
    if dir_y.abs() > 1.0e-4 {
        let t_mid = (CLOUD_BAND_MID - eye_y) / dir_y;
        if t_mid > 0.0 && t_mid.is_finite() {
            return t_mid.clamp(50.0, max_t);
        }
    }
    max_t
}

/// Proyecta un punto de mundo con `prev_view_proj` a UV `[0, 1]²` de pantalla anterior.
/// Devuelve `None` si queda detrás de la cámara o fuera de pantalla.
pub fn reproject_uv(prev_view_proj: [[f32; 4]; 4], world: [f32; 3]) -> Option<[f32; 2]> {
    let clip = mul_mat4_vec4(prev_view_proj, [world[0], world[1], world[2], 1.0]);
    if !clip[3].is_finite() || clip[3] <= 1.0e-5 {
        return None;
    }
    let inv_w = 1.0 / clip[3];
    let ndc_x = clip[0] * inv_w;
    let ndc_y = clip[1] * inv_w;
    let u = ndc_x * 0.5 + 0.5;
    let v = 0.5 - ndc_y * 0.5;
    if !(0.0..=1.0).contains(&u) || !(0.0..=1.0).contains(&v) {
        return None;
    }
    Some([u, v])
}

/// Comprueba si la profundidad actual y la reproyectada son compatibles para aceptar historia.
/// Descarta cualquier transición cielo↔terreno o salto relativo > 10 % (mínimo 12 bloques).
pub fn history_depth_compatible(curr_t: f32, prev_t: f32) -> bool {
    if !curr_t.is_finite() || !prev_t.is_finite() {
        return false;
    }
    let curr_sky = curr_t >= 60_000.0;
    let prev_sky = prev_t >= 60_000.0;
    if curr_sky != prev_sky {
        return false;
    }
    if curr_sky {
        return true;
    }
    let limit = (0.10 * curr_t.min(prev_t)).max(12.0);
    (curr_t - prev_t).abs() <= limit
}

/// Recorte de vecindad 3×3 componente a componente en espacio premultiplicado `(scatter.rgb, T)`.
pub fn clamp_neighborhood(history: [f32; 4], neighbors: &[[f32; 4]]) -> [f32; 4] {
    if neighbors.is_empty() {
        return history;
    }
    let mut lo = neighbors[0];
    let mut hi = neighbors[0];
    for nb in &neighbors[1..] {
        for c in 0..4 {
            lo[c] = lo[c].min(nb[c]);
            hi[c] = hi[c].max(nb[c]);
        }
    }
    [0, 1, 2, 3].map(|c| history[c].clamp(lo[c], hi[c]))
}

/// Peso bilateral guiado por profundidad entre un píxel completo (`full_t`) y un texel
/// vecino de la historia a 1/2 resolución (`half_t`).
pub fn bilateral_depth_weight(full_t: f32, half_t: f32) -> f32 {
    if !full_t.is_finite() || !half_t.is_finite() {
        return 0.0;
    }
    let full_sky = full_t >= 60_000.0;
    let half_sky = half_t >= 60_000.0;
    if full_sky && half_sky {
        return 1.0;
    }
    if full_sky != half_sky {
        return 0.0;
    }
    let sigma = (0.08 * full_t.min(half_t)).max(12.0);
    let rel = (full_t - half_t).abs() / sigma;
    (-(rel * rel)).exp()
}

/// Factor de mezcla hacia la muestra actual: 1,0 al reiniciar o en los primeros 4 frames de
/// cada sub-texel activo; 0,25 en reposo (convergencia en ~4 visitas) y hasta 0,65 en giros rápidos.
pub fn temporal_blend_alpha(
    history_valid: bool,
    is_active: bool,
    frames_since_reset: u32,
    motion_px: f32,
) -> f32 {
    if !history_valid {
        return 1.0;
    }
    if is_active && frames_since_reset < 4 {
        return 1.0;
    }
    let motion = (motion_px.max(0.0) * 0.15).clamp(0.0, 1.0);
    if is_active {
        HISTORY_BLEND_ALPHA + (0.65 - HISTORY_BLEND_ALPHA) * motion
    } else {
        0.15 * motion
    }
}
