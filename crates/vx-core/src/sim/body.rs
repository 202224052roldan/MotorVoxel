//! Cuerpos de F10 en punto fijo. El terreno pertenece al mundo que ejecuta el tick.
pub mod navigation;
mod sweep;

use super::{FIXED_ONE, TICK_HZ};
use crate::boxels::{self, Piece, STEPS, UNITS};

/// Intensidad de referencia del salto, en bloques/s².
pub const DEFAULT_GRAVITY: u8 = 32;
/// Lado mínimo del cincel en unidades de simulación.
pub const MICRO: i32 = FIXED_ONE / STEPS as i32;

/// Verifica contacto directo a un bloque de distancia con las mismas piezas de la física.
/// Un tramo desconocido o fuera del alcance se considera bloqueado.
pub fn clear_contact(terrain: &mut impl Terrain, from: [i32; 3], to: [i32; 3]) -> bool {
    if super::behavior::distance_sq(from, to) > (FIXED_ONE as u64).pow(2) {
        return false;
    }
    let delta = std::array::from_fn(|i| to[i] - from[i]);
    let point = from.map(|v| v.saturating_sub(MICRO / 2));
    let hit = sweep::cast(terrain, point, [MICRO; 3], delta);
    hit.axis.is_none() && hit.stop.is_none()
}
const HZ: i32 = TICK_HZ as i32;
/// Igual que la velocidad terminal del jugador. Acota también el trabajo de cada barrido.
const LIMIT: i32 = 60 * FIXED_ONE * HZ;

/// Ocupación binaria por planos XZ. Se construye solo para celdas fragmentadas.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Occupancy([u64; 8]);

impl Occupancy {
    /// Convierte las cajas semiabiertas en filas de bits sin raster de materiales.
    pub fn from_pieces(pieces: &[Piece]) -> Self {
        let mut mask = Self::default();
        for p in pieces.iter().filter(|p| boxels::is_solid(p.block)) {
            let [x, y, z] = p.bounds.min().map(|v| usize::from(v / 2));
            let [u, v, w] = p.bounds.max().map(|v| usize::from(v / 2));
            let row = (1_u64 << u) - (1_u64 << x);
            for layer in &mut mask.0[y..v] {
                for k in z..w {
                    *layer |= row << (k * 8);
                }
            }
        }
        mask
    }
}

/// Forma efectiva consultada durante un tick.
#[derive(Debug)]
pub enum Cell<'a> {
    /// Volumen transitable.
    Air,
    /// Líquido transitable, detectable durante el movimiento.
    Water,
    /// Cubo macizo.
    Solid,
    /// Cajas de la edición o del generador.
    Pieces(&'a [Piece]),
    /// Misma geometría que las cajas, con ocupación precalculada.
    Mask(&'a Occupancy),
}

/// Vista estable del tick. Puede memorizar consultas sin alterar el mundo.
pub trait Terrain {
    /// Devuelve `None` si falta la sección, sin pedir su carga.
    fn cell(&mut self, block: [i32; 3]) -> Option<Cell<'_>>;

    /// Altura local del agua en punto fijo, con cero para una celda seca.
    /// Las fuentes en reposo alcanzan siete octavos. El mundo puede aportar niveles de flujo.
    fn water_height(&mut self, block: [i32; 3]) -> i32 {
        if matches!(self.cell(block), Some(Cell::Water)) {
            7 * FIXED_ONE / 8
        } else {
            0
        }
    }

    /// Gravedad vertical local en bloques/s², consultada en la base del cuerpo.
    fn gravity_at(&self, _position: [i32; 3]) -> u8 {
        DEFAULT_GRAVITY
    }
}

/// Resultado del último avance. Los pasos aplazados conservan toda la cinemática.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// Aún no se conoce todo el terreno necesario.
    Waiting,
    /// Una edición o una creación superpone un sólido al cuerpo.
    Embedded,
    /// El cuerpo tiene apoyo.
    Grounded,
    /// El cuerpo está en el aire o en el agua.
    Airborne,
}

/// Caja alineada a los ejes con posición en unidades de 1/256 de bloque.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Body {
    min: [i32; 3],
    size: [i32; 3],
    // Velocidad en unidades fijas/s multiplicada por HZ para integrar sin deriva.
    speed: [i32; 3],
    carry: [i32; 3],
    state: State,
    wet: bool,
    swimming: bool,
}

impl Body {
    /// Crea una caja desde la esquina mínima y tres tamaños en punto fijo.
    /// Rechaza ejes vacíos o mayores de 16 bloques para acotar las consultas locales.
    pub fn new(min: [i32; 3], size: [i32; 3]) -> Option<Self> {
        size.iter()
            .all(|v| (1..=16 * FIXED_ONE).contains(v))
            .then_some(Self {
                min,
                size,
                speed: [0; 3],
                carry: [0; 3],
                state: State::Waiting,
                wet: false,
                swimming: false,
            })
    }

    /// Esquina mínima en punto fijo.
    pub fn position(&self) -> [i32; 3] {
        self.min
    }

    /// Centro de la base, para medir distancias sin depender de la especie.
    pub fn feet(&self) -> [i32; 3] {
        let [x, y, z] = self.min;
        [
            x.saturating_add(self.size[0] / 2),
            y,
            z.saturating_add(self.size[2] / 2),
        ]
    }

    /// Velocidad en unidades fijas por segundo.
    pub fn velocity(&self) -> [i32; 3] {
        self.speed.map(|v| v / HZ)
    }

    /// Apoyo o motivo por el que se aplazó el movimiento.
    pub fn state(&self) -> State {
        self.state
    }

    /// Indica si el último paso válido tocó agua.
    pub fn touched_water(&self) -> bool {
        self.wet
    }

    /// La flotación está sosteniendo el cuerpo. Rozar el agua no basta.
    pub fn swimming(&self) -> bool {
        self.swimming
    }

    fn draft(&self) -> i32 {
        (self.size[1] * 9 / 32).max(1)
    }

    /// Fija la velocidad en unidades fijas por segundo, limitada a 60 bloques/s por eje.
    pub fn set_velocity(&mut self, velocity: [i32; 3]) {
        self.speed = velocity.map(|v| v.saturating_mul(HZ).clamp(-LIMIT, LIMIT));
        self.carry = [0; 3];
    }

    /// Cambia la marcha horizontal sin cancelar la caída o el salto en curso.
    pub fn walk(&mut self, xz: [i32; 2]) {
        for (axis, v) in [0, 2].into_iter().zip(xz) {
            self.speed[axis] = v.saturating_mul(HZ).clamp(-LIMIT, LIMIT);
        }
    }

    fn jump_impulse(rise: i32) -> i32 {
        let square = 2 * i64::from(DEFAULT_GRAVITY) * i64::from(FIXED_ONE) * i64::from(rise);
        (square.isqrt() as i32 * HZ).min(LIMIT)
    }

    /// Impulso desde el suelo o desde el nivel de flotación para salir a la orilla.
    pub fn jump(&mut self, height: u16) -> bool {
        let afloat = self.swimming && self.state == State::Airborne && self.speed[1] == 0;
        if height == 0 || !(self.state == State::Grounded || afloat) {
            return false;
        }
        let rise = i32::from(height) + if afloat { self.draft() } else { 0 };
        self.speed[1] = Self::jump_impulse(rise);
        self.carry[1] = 0;
        self.swimming = false;
        self.state = State::Airborne;
        true
    }

    /// Integra un tick a 20 Hz y desliza la caja sobre las caras que la detienen.
    pub fn step(&mut self, terrain: &mut impl Terrain) {
        self.integrate(terrain, None);
    }

    /// Mantiene la línea de flotación también en reposo. Solo consulta la columna
    /// de los pies tras un contacto con agua y deja terminar los saltos de salida.
    pub fn step_swimmer(&mut self, terrain: &mut impl Terrain) {
        let float = if self.wet && (self.swimming || self.speed[1] <= 0) {
            self.float_step(terrain)
        } else {
            None
        };
        self.integrate(terrain, float);
    }

    fn float_step(&self, terrain: &mut impl Terrain) -> Option<i32> {
        // Medir a la altura de flotación también para especies de varios bloques.
        let [x, feet, z] = self.feet();
        let probe = feet.saturating_add(self.draft());
        let [x, y, z] = [x, probe, z].map(|v| v.div_euclid(FIXED_ONE));
        let local = probe.rem_euclid(FIXED_ONE);
        let level = terrain.water_height([x, y, z]);
        let surface = if level > 0 {
            let above = terrain.water_height([x, y + 1, z]);
            if above > 0 {
                FIXED_ONE + above
            } else {
                level
            }
        } else {
            if local >= self.draft() {
                return None;
            }
            let below = terrain.water_height([x, y - 1, z]);
            if below == 0 {
                return None;
            }
            below - FIXED_ONE
        };
        let error = surface - local;
        if error <= 0 && self.state == State::Grounded {
            return None;
        }
        // Cerrar un tercio de la distancia por tick, sin pasar del objetivo ni
        // acumular impulso. En profundidad basta saber que la columna continúa.
        Some(error.signum() * ((error.abs() + 2) / 3).min(FIXED_ONE / 8))
    }

    fn integrate(&mut self, terrain: &mut impl Terrain, float: Option<i32>) {
        let mut next = *self;
        match next.advance(terrain, float) {
            Ok(()) => *self = next,
            Err(state) => self.state = state,
        }
    }

    fn advance(&mut self, terrain: &mut impl Terrain, float: Option<i32>) -> Result<(), State> {
        self.swimming = float.is_some();
        if let Some(dy) = float {
            self.speed[1] = dy * HZ * HZ;
            self.carry[1] = 0;
        }
        let previous = self.speed;
        if !self.swimming {
            self.speed[1] =
                (previous[1] - i32::from(terrain.gravity_at(self.min)) * FIXED_ONE).max(-LIMIT);
        }
        // Regla del trapecio. Conservar el resto evita perder los desplazamientos subpíxel.
        let mut delta: [i32; 3] = std::array::from_fn(|i| {
            let num = self.carry[i] + previous[i] + self.speed[i];
            self.carry[i] = num % (2 * HZ * HZ);
            num / (2 * HZ * HZ)
        });
        self.wet = false;
        // Cada contacto elimina un eje. El resto del movimiento se vuelve a barrer.
        for _ in 0..3 {
            let hit = sweep::cast(terrain, self.min, self.size, delta);
            if let Some(reason) = hit.stop {
                return Err(reason);
            }
            self.wet |= hit.water;
            for (i, distance) in delta.iter_mut().enumerate() {
                let moved = hit.travel(*distance);
                self.min[i] = self.min[i].checked_add(moved).ok_or(State::Waiting)?;
                *distance -= moved;
            }
            let Some(axis) = hit.axis else { break };
            let landed = axis == 1 && delta[1] < 0;
            self.speed[axis] = 0;
            self.carry[axis] = 0;
            delta[axis] = 0;
            if delta == [0; 3] {
                // El apoyo ya se comprobó en la posición final. Es el caso de reposo.
                if landed {
                    self.state = State::Grounded;
                    return Ok(());
                }
                break;
            }
        }
        self.state = State::Airborne;
        if self.speed[1] <= 0 {
            // Comprobar el apoyo final también al salir de un borde o aterrizar justo al final.
            let support = sweep::cast(terrain, self.min, self.size, [0, -1, 0]);
            if support.axis == Some(1) && support.stop.is_none() {
                self.state = State::Grounded;
                self.speed[1] = 0;
                self.carry[1] = 0;
            }
        }
        Ok(())
    }
}
