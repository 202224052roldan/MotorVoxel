//! Anclas de simulación (ADR-003 §3): lo que exige datos reales en una zona.
//!
//! Hasta P2 el streamer preguntaba «¿está cerca de la cámara?». A partir de P3 pregunta
//! «¿qué anclas lo piden?»: cada ancla es un punto del mundo con un radio en **columnas**.
//! El jugador es una ancla (`Player`) cuyo radio sale de la configuración gráfica; las
//! máquinas activas (taladros, granjas) son anclas `Machine`; los vehículos
//! (`Vehicle`) se declaran pero su lógica es F11.
//!
//! Todo en punto fijo 1/256 de bloque (D8-3, [`crate::sim::FIXED_ONE`]) y distancias
//! horizontales al cuadrado en `i128`: dos coordenadas `i32` opuestas necesitan 128 bits
//! al elevarse al cuadrado y no queremos saturar en silencio. Nada de `f32` en las
//! decisiones de nivel (AGENTS §9).

use crate::sim::FIXED_ONE;

/// Qué pide el ancla.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AnchorKind {
    /// El jugador: el caso por defecto; su radio es el de la configuración gráfica.
    Player,
    /// Una máquina activa que necesita bloques reales en su zona (taladro, granja).
    Machine,
    /// Un vehículo con posición conocida. Declarado para F11: en P3 no tiene lógica
    /// propia y el streamer lo ignora.
    Vehicle,
}

impl AnchorKind {
    /// Nombre corto para logs.
    pub const fn name(self) -> &'static str {
        match self {
            AnchorKind::Player => "jugador",
            AnchorKind::Machine => "máquina",
            AnchorKind::Vehicle => "vehículo",
        }
    }
}

/// Un ancla: identidad estable, tipo, posición en punto fijo y radio en columnas.
///
/// El `id` es estable y único: manda el orden de iteración (estable, AGENTS §9) y no cambia
/// cuando el ancla se mueve. El radio va en **columnas** porque es la unidad del streaming;
/// la conversión a bloques la hace quien la use (`radius_cols · 32`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Anchor {
    pub id: u64,
    pub kind: AnchorKind,
    /// Posición en punto fijo 1/256 de bloque (D8-3).
    pub pos: [i32; 3],
    /// Radio de interés en columnas.
    pub radius_cols: u32,
}

impl Anchor {
    /// Construye un ancla.
    pub const fn new(id: u64, kind: AnchorKind, pos: [i32; 3], radius_cols: u32) -> Self {
        Self {
            id,
            kind,
            pos,
            radius_cols,
        }
    }

    /// Distancia **horizontal** (XZ) al cuadrado, en unidades de punto fijo al cuadrado.
    ///
    /// Se ignora Y a propósito: los niveles son de distancia horizontal (spec §2.5) y así
    /// un jugador volando no cambia el nivel del suelo.
    pub fn distance_sq(&self, pos: [i32; 3]) -> i128 {
        let dx = i128::from(pos[0]) - i128::from(self.pos[0]);
        let dz = i128::from(pos[2]) - i128::from(self.pos[2]);
        dx * dx + dz * dz
    }

    /// Distancia horizontal al cuadrado **en i64**, saturada a un rango seguro.
    ///
    /// Es la variante rápida de [`Anchor::distance_sq`] para el bucle de niveles: en 64
    /// bits no hay multiplicación de 128 (que en `x86_64` acaba en una llamada a
    /// `__multi3` y costaba ~60 ns por entidad recalculada). Se recorta cada eje a ±2²⁰
    /// unidades de punto fijo (4 096 bloques): los umbrales de nivel llegan como mucho a
    /// 544 bloques, así que cualquier valor recortado ya está fuera de todos los niveles y
    /// la decisión es la misma. La suma cabe de sobra en `i64` (2 · 2⁴⁰).
    pub fn distance_sq_i64(&self, pos: [i32; 3]) -> i64 {
        const LIMIT: i64 = 1 << 20;
        let dx = (i64::from(pos[0]) - i64::from(self.pos[0])).clamp(-LIMIT, LIMIT);
        let dz = (i64::from(pos[2]) - i64::from(self.pos[2])).clamp(-LIMIT, LIMIT);
        dx * dx + dz * dz
    }

    /// Radio en bloques (para logs y para los umbrales en bloques).
    pub const fn radius_blocks(&self) -> u32 {
        self.radius_cols.saturating_mul(32)
    }
}

/// Conjunto de anclas ordenado por `id` (vector ordenado: se recorre muy a menudo y se
/// modifica muy poco).
///
/// Sin `HashMap`: el orden de iteración es el de los ids y no depende del hasher ni del
/// momento de creación (AGENTS §9).
#[derive(Clone, Debug, Default)]
pub struct AnchorSet {
    anchors: Vec<Anchor>,
}

impl AnchorSet {
    /// Conjunto vacío.
    pub fn new() -> Self {
        Self::default()
    }

    /// Inserta un ancla. Devuelve `false` si ya había una con ese `id` (no la sustituye:
    /// para moverla se usa [`AnchorSet::get_mut`]).
    pub fn insert(&mut self, anchor: Anchor) -> bool {
        match self.anchors.binary_search_by_key(&anchor.id, |a| a.id) {
            Ok(_) => false,
            Err(index) => {
                self.anchors.insert(index, anchor);
                true
            }
        }
    }

    /// Quita un ancla por id.
    pub fn remove(&mut self, id: u64) -> bool {
        match self.anchors.binary_search_by_key(&id, |a| a.id) {
            Ok(index) => {
                self.anchors.remove(index);
                true
            }
            Err(_) => false,
        }
    }

    /// Ancla por id.
    pub fn get(&self, id: u64) -> Option<&Anchor> {
        let index = self.anchors.binary_search_by_key(&id, |a| a.id).ok()?;
        self.anchors.get(index)
    }

    /// Ancla por id, para moverla en el sitio.
    pub fn get_mut(&mut self, id: u64) -> Option<&mut Anchor> {
        let index = self.anchors.binary_search_by_key(&id, |a| a.id).ok()?;
        self.anchors.get_mut(index)
    }

    /// Anclas en orden de id.
    pub fn iter(&self) -> impl Iterator<Item = &Anchor> {
        self.anchors.iter()
    }

    /// Número de anclas.
    pub fn len(&self) -> usize {
        self.anchors.len()
    }

    /// ¿No hay anclas?
    pub fn is_empty(&self) -> bool {
        self.anchors.is_empty()
    }

    /// Distancia² horizontal a la ancla más cercana, o `None` si no hay anclas.
    ///
    /// Con pocas anclas (jugador + 1–2 máquinas) el barrido lineal es más rápido y más
    /// determinista que cualquier índice.
    pub fn nearest_distance_sq(&self, pos: [i32; 3]) -> Option<i128> {
        let mut best: Option<i128> = None;
        for anchor in &self.anchors {
            let distance = anchor.distance_sq(pos);
            best = Some(match best {
                Some(current) => current.min(distance),
                None => distance,
            });
        }
        best
    }

    /// Como [`AnchorSet::nearest_distance_sq`] pero en `i64` saturado: es la que usa el
    /// bucle de niveles del scheduler (sin multiplicación de 128 bits).
    pub fn nearest_distance_sq_i64(&self, pos: [i32; 3]) -> Option<i64> {
        let mut best: Option<i64> = None;
        for anchor in &self.anchors {
            let distance = anchor.distance_sq_i64(pos);
            best = Some(match best {
                Some(current) => current.min(distance),
                None => distance,
            });
        }
        best
    }
}

/// Columnas de una posición en punto fijo (suelo, sin coma flotante).
///
/// Una columna son [`crate::SEC`] bloques y un bloque son [`FIXED_ONE`] unidades, así que
/// el divisor es `FIXED_ONE · SEC` = 8 192. `div_euclid` redondea hacia −∞ también con
/// coordenadas negativas, que es lo que hace el resto del streamer.
pub const fn column_of_fixed(fixed: i32) -> i32 {
    (fixed as i64).div_euclid(FIXED_ONE as i64 * crate::SEC as i64) as i32
}

/// Punto fijo de una columna (esquina inferior).
pub const fn fixed_of_column(column: i32) -> i32 {
    column.saturating_mul(FIXED_ONE * crate::SEC as i32)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn anchor(id: u64, x: i32, z: i32) -> Anchor {
        Anchor::new(
            id,
            AnchorKind::Machine,
            [fixed_of_column(x), 0, fixed_of_column(z)],
            2,
        )
    }

    #[test]
    fn el_conjunto_esta_ordenado_por_id_y_no_duplica() {
        let mut set = AnchorSet::new();
        assert!(set.insert(anchor(7, 0, 0)));
        assert!(set.insert(anchor(3, 1, 1)));
        assert!(set.insert(anchor(5, -2, 4)));
        assert!(!set.insert(anchor(5, 9, 9)), "id repetido no se sustituye");
        let ids: Vec<u64> = set.iter().map(|a| a.id).collect();
        assert_eq!(ids, vec![3, 5, 7]);
        assert_eq!(set.len(), 3);
        assert!(set.remove(5));
        assert!(!set.remove(5));
        assert_eq!(set.len(), 2);
        assert!(set.get(7).is_some());
        assert!(set.get(5).is_none());
    }

    #[test]
    fn mover_un_ancla_cambia_la_distancia_mas_cercana() {
        let mut set = AnchorSet::new();
        set.insert(anchor(1, 0, 0));
        set.insert(anchor(2, 100, 0));
        let pos = [fixed_of_column(90), 0, 0];
        // La más cercana es la de x=100 (10 columnas).
        assert_eq!(set.nearest_distance_sq(pos), Some(fixed_sq_columns(10)));
        // Mover la de x=100 lejos deja a la del origen.
        set.get_mut(2).expect("ancla").pos[0] = fixed_of_column(400);
        assert_eq!(set.nearest_distance_sq(pos), Some(fixed_sq_columns(90)));
        // Sin anclas no hay distancia.
        set.remove(1);
        set.remove(2);
        assert_eq!(set.nearest_distance_sq(pos), None);
    }

    /// Distancia² horizontal en punto fijo para N columnas.
    fn fixed_sq_columns(columns: i32) -> i128 {
        let fixed = i128::from(columns) * i128::from(FIXED_ONE) * crate::SEC as i128;
        fixed * fixed
    }

    #[test]
    fn la_distancia_no_desborda_con_las_esquinas_del_dominio() {
        // Dos coordenadas i32 opuestas: el cuadrado no cabe en i64, por eso se usa i128.
        let a = Anchor::new(1, AnchorKind::Player, [i32::MIN, 0, i32::MIN], 0);
        let distance = a.distance_sq([i32::MAX, 0, i32::MAX]);
        assert!(distance > 0);
        assert!(
            distance > i128::from(i64::MAX),
            "hacen falta más de 64 bits"
        );
    }

    #[test]
    fn la_distancia_rapida_coincide_con_la_de_128_en_el_rango_de_los_niveles() {
        let anchor = Anchor::new(1, AnchorKind::Player, [0, 0, 0], 8);
        for (x, z) in [(0, 0), (48, 0), (-56, 32), (512, 0), (544, 544)] {
            let pos = [x * FIXED_ONE, 0, z * FIXED_ONE];
            let slow = anchor.distance_sq(pos);
            let fast = i128::from(anchor.distance_sq_i64(pos));
            assert_eq!(slow, fast, "({x}, {z})");
        }
        // Fuera del rango recortado: satura, pero por encima de cualquier umbral.
        let far = anchor.distance_sq_i64([i32::MAX, 0, i32::MAX]);
        let limit = 544 * FIXED_ONE;
        assert!(
            i128::from(far) > i128::from(limit) * i128::from(limit),
            "un punto lejísimos tiene que quedar fuera de todos los niveles"
        );
    }

    /// El recorte de `distance_sq_i64` está en ±2²⁰ unidades de punto fijo = **4 096
    /// bloques**, muy por encima del umbral de salida de L2 (544): a partir de ahí cualquier
    /// distancia es L3, y saturar no cambia ninguna decisión.
    #[test]
    fn el_recorte_de_la_distancia_rapida_esta_fuera_de_todos_los_niveles() {
        use crate::sim::schedule::levels::Level;
        let anchor = Anchor::new(1, AnchorKind::Player, [0, 0, 0], 8);
        // Frontera del recorte: 2²⁰ unidades de punto fijo = 4 096 bloques por eje.
        let boundary = 1 << 20;
        let at_limit = anchor.distance_sq_i64([boundary, 0, boundary]);
        let beyond = anchor.distance_sq_i64([i32::MAX, 0, i32::MAX]);
        assert_eq!(
            beyond, at_limit,
            "más allá del límite todo satura al mismo valor"
        );
        // El límite está por encima del umbral de salida de L2 (544 bloques) ⇒ L3.
        let l2_leave = i128::from(544 * FIXED_ONE);
        assert!(i128::from(at_limit) > l2_leave * l2_leave);
        assert_eq!(
            Level::next(Level::L2, Some(i128::from(at_limit))),
            Level::L3
        );
        assert_eq!(
            Level::next(Level::L0, Some(i128::from(at_limit))),
            Level::L3
        );
        // Justo en el borde de L2 (544 bloques) la distancia no se recorta y se queda en L2.
        let last_l2 = anchor.distance_sq_i64([544 * FIXED_ONE, 0, 0]);
        assert!(last_l2 < at_limit);
        assert_eq!(Level::next(Level::L2, Some(i128::from(last_l2))), Level::L2);
    }

    #[test]
    fn las_columnas_y_el_punto_fijo_son_inversos_y_redondean_hacia_abajo() {
        assert_eq!(column_of_fixed(0), 0);
        assert_eq!(column_of_fixed(FIXED_ONE * crate::SEC as i32), 1);
        assert_eq!(column_of_fixed(FIXED_ONE * crate::SEC as i32 - 1), 0);
        // Negativas: -1 bloque cae en la columna -1, no en la 0.
        assert_eq!(column_of_fixed(-1), -1);
        assert_eq!(column_of_fixed(-FIXED_ONE * crate::SEC as i32), -1);
        for column in [-3, -1, 0, 1, 5] {
            assert_eq!(column_of_fixed(fixed_of_column(column)), column);
        }
    }
}
