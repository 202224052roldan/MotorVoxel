//! Prioridad de mallado por vista: lo que la cámara tiene delante se malla antes.
//!
//! El orden de la cola de malla era solo la distancia² en columnas al centro, con desempate
//! por `(x, sy, z)`: dentro de un anillo se mallaba de abajo arriba, y lo que queda a la
//! espalda competía igual que lo que se ve. Con una dirección de vista:
//!
//! * la distancia de una sección pasa a ser 3D (columnas y secciones verticales respecto a la
//!   de la cámara). En los mundos verticales, lo que está a la altura de los ojos va antes que
//!   el fondo de la ventana residente;
//! * lo que queda **fuera de un cono** alrededor de la vista se ordena como si su distancia²
//!   fuera [`BEHIND_FACTOR`] veces mayor (el doble de distancia). No se aparta: sigue
//!   avanzando, solo que detrás de lo visible cercano;
//! * lo muy cercano ([`NEAR_D2`]) nunca se penaliza, para que un giro brusco no deje huecos.
//!
//! Las clases del planificador (edición y su luz, anillo cercano sin malla, agua, resto) no
//! cambian: la vista solo reordena **dentro** de cada clase. La generación y la luz siguen
//! por distancia: ordenarlas también por vista retrasaba el radio completo sin adelantar lo
//! visible (medido en el PR). Sin dirección de vista (las pruebas y cualquier llamador que no
//! la dé) el orden es exactamente el de antes.
//!
//! La dirección se cuantiza ([`QUANT`]) y la cola solo se reordena cuando cambia el
//! cuantizado o la sección vertical de la cámara; un giro continuo reordena unas pocas veces
//! por segundo, no en cada frame.

use std::time::Instant;

use super::{Coord3, Streamer};

/// Pasos por unidad al cuantizar cada componente de la dirección (≈ 14° de resolución).
const QUANT: f32 = 4.0;
/// Coseno² del semiángulo del cono de vista, como fracción entera: 0,31² = 961/10000
/// (≈ 72°). La cámara usa 80° de FOV vertical; a 16:9 la esquina del frustum queda a ≈ 60°
/// del eje, así que hay margen para la cuantización (≈ 10°) y para el tamaño de la sección.
/// La prueba del cono va en enteros: el orden no depende de redondeos de coma flotante.
const VIEW_COS2_NUM: i128 = 961;
const VIEW_COS2_DEN: i128 = 10_000;
/// Lo que sale del cono se ordena como si su distancia² fuera este múltiplo (el doble de
/// distancia). Detrás a distancia `r` compite con delante a `2r`: avanza, pero después.
const BEHIND_FACTOR: u32 = 4;
/// Distancia² (en secciones) que nunca se penaliza: la sección de la cámara y sus vecinas
/// horizontales, directas y diagonales, a la misma altura (y las de justo encima y debajo).
const NEAR_D2: u32 = 2;

/// Dirección de vista cuantizada. Igualdad = misma dirección para ordenar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ViewHint {
    bucket: [i8; 3],
}

/// Estado con el que está ordenada la cola de malla: la vista y la sección vertical de la
/// cámara en ese momento. Las claves dependen de los dos, así que cambian juntos y en
/// `update`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ViewOrder {
    hint: ViewHint,
    sy: i32,
}

impl ViewHint {
    /// Cuantiza una dirección. `None` si no es finita o es (casi) nula.
    pub(super) fn new(forward: [f32; 3]) -> Option<Self> {
        if forward.iter().any(|v| !v.is_finite()) {
            return None;
        }
        // En f64 para que una dirección finita enorme no desborde al elevar al cuadrado.
        let wide = forward.map(f64::from);
        let len = wide.iter().map(|v| v * v).sum::<f64>().sqrt();
        if !len.is_finite() || len < 1e-6 {
            return None;
        }
        let bucket = wide.map(|v| (v / len * f64::from(QUANT)).round() as i8);
        (bucket != [0; 3]).then_some(Self { bucket })
    }

    /// Pondera la distancia² `d2` de algo situado a `delta` de la cámara.
    fn weigh(self, d2: u32, delta: [i128; 3]) -> u32 {
        if d2 <= NEAR_D2 {
            return d2;
        }
        // cos(ángulo) ≥ 0,31  ⇔  punto > 0 y punto² · DEN ≥ NUM · |delta|² · |dir|².
        // Con coordenadas `i32` y `dir` en [-4, 4], todo cabe en `i128` sin saturar.
        let dir = self.bucket.map(i128::from);
        let dot: i128 = (0..3).map(|i| delta[i] * dir[i]).sum();
        let delta2: i128 = delta.iter().map(|v| v * v).sum();
        let dir2: i128 = dir.iter().map(|v| v * v).sum();
        if dot > 0 && dot * dot * VIEW_COS2_DEN >= VIEW_COS2_NUM * delta2 * dir2 {
            d2
        } else {
            d2.saturating_mul(BEHIND_FACTOR)
        }
    }
}

impl Streamer {
    /// Dirección de la cámara para ordenar la cola de malla. Se aplica en el próximo `update`.
    ///
    /// Sin llamarla (o con una dirección nula) el orden es solo por distancia, como antes.
    pub fn set_view_direction(&mut self, forward: [f32; 3]) {
        self.wanted_view = ViewHint::new(forward);
    }

    /// Adopta la vista pedida con la cámara en `eye`. Devuelve si cambió el orden de la cola
    /// (otra dirección cuantizada u otra sección vertical de la cámara).
    pub(super) fn adopt_view(&mut self, eye: [f32; 3]) -> bool {
        // La sección real de los ojos, también fuera de los mundos verticales (allí
        // `center_sy` se queda en `sy_min` porque la ventana es la columna entera).
        let sy = ((eye[1] / 32.0).floor() as i32).clamp(self.sy_min, self.sy_max);
        let order = self.wanted_view.map(|hint| ViewOrder { hint, sy });
        if order == self.order_view {
            return false;
        }
        self.order_view = order;
        true
    }

    /// Reordena la cola de malla con la vista nueva sin mover el centro.
    ///
    /// Solo rehace las claves de lo que ya está listo (lo que espera no tiene clave), así que
    /// no vuelve a preguntar por vecinas ni por luz. El agua se reordena sola en
    /// `prepare_water_meshes`, que compara el centro y la vista con los de sus claves.
    pub(super) fn reorder_for_view(&mut self) {
        #[cfg(test)]
        super::bump(&self.probe.view_reorders);
        let started = Instant::now();
        let ready: Vec<Coord3> = self
            .mesh_ready
            .iter()
            .map(|key| [key.1, key.2, key.3])
            .collect();
        self.mesh_ready.clear();
        for coord in ready {
            self.mesh_ready.insert(self.mesh_key(coord));
        }
        self.stats.view_reorders += 1;
        let us = started.elapsed().as_micros().min(u128::from(u64::MAX)) as u64;
        self.stats.view_reorder_us_max = self.stats.view_reorder_us_max.max(us);
    }

    /// Rango de prioridad de una sección dentro de su clase (menor = antes).
    pub(super) fn section_rank(&self, coord: Coord3) -> u32 {
        let col = Self::column_distance([coord[0], coord[2]], self.center_col);
        let Some(ViewOrder { hint, sy }) = self.order_view else {
            return col;
        };
        let dy = i128::from(coord[1]) - i128::from(sy);
        let d2 = (i128::from(col) + dy * dy).min(i128::from(u32::MAX)) as u32;
        hint.weigh(
            d2,
            [
                i128::from(coord[0]) - i128::from(self.center_col[0]),
                dy,
                i128::from(coord[2]) - i128::from(self.center_col[1]),
            ],
        )
    }
}

#[cfg(test)]
#[path = "view_tests.rs"]
mod tests;
