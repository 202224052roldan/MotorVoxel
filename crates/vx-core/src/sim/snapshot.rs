//! Doble buffer e interpolación de lo que se **dibuja** (spec §1.2 y §7.4).
//!
//! El tick deja el estado en `current`; el render lee `(previous, current, alpha)`. Se
//! interpola **solo la vista** (posición, rotación, animación): nunca el estado de juego
//! (vida, inventario, etapa del cultivo, agua). Eso se lee del último tick y punto; la
//! receta de interpolar gameplay son los bugs irrepresentables de §1.4.
//!
//! Las posiciones de simulación son punto fijo 1/256 (D8-3: `i32`, 256 = un bloque) y
//! [`lerp_fixed`] es el único sitio donde se convierten a `f32`, ya para el render.
//!
//! En P2 todavía no hay nada que interpolar en el juego (el agua se lee del último tick y
//! no se interpola): esta maquinaria queda lista para las entidades de P3, y su `alpha`
//! será el que publica el runner a partir del deadline del último tick.

/// Unidades de punto fijo por bloque (D8-3).
pub const FIXED_ONE: i32 = 256;

/// Estado anterior y actual de lo que se dibuja, con el número de tick.
///
/// `T` puede ser cualquier cosa que se dibuje (posiciones en punto fijo, ángulos,
/// animación). El snapshot **no** guarda estado de gameplay a propósito.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot<T> {
    previous: T,
    current: T,
    tick: u64,
}

impl<T: Clone> Snapshot<T> {
    /// Primer snapshot: anterior y actual valen lo mismo y el tick es 0.
    pub fn new(value: T) -> Self {
        Self {
            previous: value.clone(),
            current: value,
            tick: 0,
        }
    }

    /// El tick avanzó: lo actual pasa a anterior y entra lo nuevo.
    pub fn advance(&mut self, next: T) {
        self.previous = std::mem::replace(&mut self.current, next);
        self.tick += 1;
    }

    /// Estado del tick anterior (lo que se interpola desde).
    pub fn previous(&self) -> &T {
        &self.previous
    }

    /// Estado del último tick (el que lee el gameplay).
    pub fn current(&self) -> &T {
        &self.current
    }

    /// Tick del estado actual.
    pub fn tick(&self) -> u64 {
        self.tick
    }

    /// Interpola `previous → current` con `alpha` (que se recorta a `[0, 1]`).
    pub fn interpolate<U>(&self, alpha: f32, f: impl Fn(&T, &T, f32) -> U) -> U {
        f(&self.previous, &self.current, alpha.clamp(0.0, 1.0))
    }
}

impl<T: Clone + Default> Default for Snapshot<T> {
    fn default() -> Self {
        Self::new(T::default())
    }
}

/// Interpola una posición en punto fijo 1/256 y la devuelve en **bloques** (`f32`).
///
/// Es el único punto de la ruta de render donde se pasa a coma flotante, y se hace una vez
/// por frame y por objeto: no se acumula, así que no deriva (AGENTS §9).
pub fn lerp_fixed(previous: [i32; 3], current: [i32; 3], alpha: f32) -> [f32; 3] {
    let alpha = alpha.clamp(0.0, 1.0);
    let mut out = [0.0f32; 3];
    for (axis, value) in out.iter_mut().enumerate() {
        let from = previous[axis] as f32;
        let to = current[axis] as f32;
        *value = (from + (to - from) * alpha) / FIXED_ONE as f32;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn el_snapshot_guarda_anterior_actual_y_tick() {
        let mut snapshot = Snapshot::new([0i32, 0, 0]);
        assert_eq!(snapshot.tick(), 0);
        assert_eq!(*snapshot.previous(), *snapshot.current());
        snapshot.advance([FIXED_ONE, 0, 0]);
        assert_eq!(snapshot.tick(), 1);
        assert_eq!(*snapshot.previous(), [0, 0, 0]);
        assert_eq!(*snapshot.current(), [FIXED_ONE, 0, 0]);
        snapshot.advance([2 * FIXED_ONE, 0, 0]);
        assert_eq!(snapshot.tick(), 2);
        assert_eq!(*snapshot.previous(), [FIXED_ONE, 0, 0]);
    }

    #[test]
    fn la_interpolacion_va_de_anterior_a_actual() {
        let mut snapshot = Snapshot::new([0, 0, 0]);
        snapshot.advance([4 * FIXED_ONE, 0, -2 * FIXED_ONE]);
        let half = snapshot.interpolate(0.5, |from, to, alpha| lerp_fixed(*from, *to, alpha));
        assert_eq!(half, [2.0, 0.0, -1.0]);
        let start = snapshot.interpolate(0.0, |from, to, alpha| lerp_fixed(*from, *to, alpha));
        assert_eq!(start, [0.0, 0.0, 0.0]);
        let end = snapshot.interpolate(1.0, |from, to, alpha| lerp_fixed(*from, *to, alpha));
        assert_eq!(end, [4.0, 0.0, -2.0]);
    }

    #[test]
    fn alpha_se_recorta_y_las_fracciones_son_de_bloque() {
        let mut snapshot = Snapshot::new([0, 0, 0]);
        snapshot.advance([FIXED_ONE, 128, -256]);
        // alpha fuera de rango no extrapola.
        let clamped = snapshot.interpolate(2.0, |from, to, alpha| lerp_fixed(*from, *to, alpha));
        assert_eq!(clamped, [1.0, 0.5, -1.0]);
        let negative = snapshot.interpolate(-1.0, |from, to, alpha| lerp_fixed(*from, *to, alpha));
        assert_eq!(negative, [0.0, 0.0, 0.0]);
        // 1/256 de bloque en el eje Y = medio bloque.
        let quarter = snapshot.interpolate(0.25, |from, to, alpha| lerp_fixed(*from, *to, alpha));
        assert!((quarter[1] - 0.125).abs() < 1e-6);
    }

    #[test]
    fn el_snapshot_por_defecto_esta_a_cero() {
        let snapshot = Snapshot::<[i32; 3]>::default();
        assert_eq!(*snapshot.current(), [0, 0, 0]);
        assert_eq!(snapshot.tick(), 0);
    }
}
