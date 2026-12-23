//! Jugador en primera persona: física a paso fijo contra la rejilla de vóxeles (z_JUEGO, fase 2).
//!
//! Diseño propio sobre el `main` actual (la rebanada jugable M0 no se usa como referencia,
//! decisión de diseño, 2026-11-23):
//!
//! - **Caja de colisión** por defecto de 0,6 × 1,8 bloques con los ojos a 1,62; `pos` son los
//!   **pies** (centro de la base). La estatura de pie se puede cambiar con [`Player::try_resize`]:
//!   el ancho y los ojos escalan con ella (los ojos, al 90 % de la altura física actual).
//! - **Paso fijo** de [`STEP`] segundos (60 Hz). Quien dibuja interpola entre el estado
//!   anterior y el actual con [`Player::eye_lerp`]; así la física no depende de los fps.
//! - **Colisión exacta por barrido** contra los cuboides sólidos de cada celda (terreno
//!   completo, cincelado o microbloques) y contra el terreno sin cargar. El barrido continuo
//!   no atraviesa caras finas aunque la velocidad sea alta y no reserva memoria.
//! - **Puerta de carga:** si alguna celda alrededor de la caja no está cargada, el jugador se
//!   queda quieto (`waiting`) en vez de caer al vacío mientras llega el terreno.
//! - **Posturas:** `Input.descend` en el suelo agacha al jugador; en el agua adopta la postura
//!   de nado. En ambos casos la caja y los ojos se reducen, y no se incorpora si no cabe.
//! - Gravedad, salto (~1,25 bloques), correr, vuelo y nado. La estatura no cambia esas
//!   estadísticas.
//!
//! El mundo se consulta con [`Terrain::cell`] (agua y carga) y [`Terrain::visit_solid`]
//! (geometría de colisión); en el juego lo implementa el `Streamer` con lo que ya tiene
//! cargado en el hilo principal. Las posiciones van en `f64` para que la física no pierda
//! precisión lejos del origen.

use vx_core::boxels::STEPS as BOXEL_STEPS;

/// Paso fijo de la física (s).
pub const STEP: f64 = 1.0 / 60.0;
/// Pasos como mucho por frame: tras un tirón no se intenta recuperar más de 0,25 s.
pub const MAX_STEPS_PER_FRAME: u32 = 15;
/// Medio ancho de la caja (bloques) con la estatura por defecto.
pub const HALF_WIDTH: f64 = 0.3;
/// Alto de la caja (bloques) con la estatura por defecto.
pub const HEIGHT: f64 = 1.8;
/// Altura de los ojos sobre los pies (bloques) con la estatura por defecto.
pub const EYE_HEIGHT: f64 = 1.62;
/// Estatura mínima: dos microbloques (`2 / STEPS` = 0,25 bloques).
pub const MIN_HEIGHT: f64 = 2.0 / BOXEL_STEPS as f64;
/// Estatura máxima (bloques).
pub const MAX_HEIGHT: f64 = 7.0;

const GRAVITY: f64 = 32.0;
const TERMINAL: f64 = 60.0;
const JUMP_SPEED: f64 = 9.0;
const WALK: f64 = 4.3;
const SPRINT: f64 = 5.6;
const FLY: f64 = 11.0;
const FLY_SPRINT: f64 = 22.0;
const SWIM: f64 = 2.6;
const SWIM_UP: f64 = 3.5;
const WATER_SINK: f64 = 2.0;
const WATER_GRAVITY: f64 = 0.15;
/// Rapidez con que la velocidad horizontal alcanza la deseada (1/s): en el suelo casi
/// instantánea, en el aire se conserva el impulso.
const GROUND_RESPONSE: f64 = 20.0;
const AIR_RESPONSE: f64 = 3.0;
/// Separación que se deja contra una pared para no quedar pegado a su plano.
const EPS: f64 = 1.0e-4;
/// Fracción de la estatura que ocupa la caja agachada o nadando.
const LOW_POSTURE_SCALE: f64 = 0.5;

/// Qué hay en una celda, a efectos de la física.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cell {
    /// Se atraviesa.
    Air,
    /// Bloquea el movimiento.
    Solid,
    /// Se atraviesa y se nada.
    Water,
    /// La sección todavía no está cargada.
    Unloaded,
}

/// Lectura del mundo que necesita la física.
pub trait Terrain {
    fn cell(&self, cell: [i32; 3]) -> Cell;

    /// Recorre los cuboides sólidos o sin cargar de `cell` en coordenadas de mundo.
    ///
    /// Cada cuboide se entrega como `lo` y `hi`. Por defecto, una celda `Solid` o
    /// `Unloaded` es el bloque entero; las capas con formas cinceladas o microbloques
    /// sobrescriben esta consulta para dar la geometría exacta sin cambiar [`Terrain::cell`].
    fn visit_solid(&self, cell: [i32; 3], visit: &mut dyn FnMut([f64; 3], [f64; 3])) {
        if matches!(self.cell(cell), Cell::Solid | Cell::Unloaded) {
            let lo = cell.map(f64::from);
            visit(lo, lo.map(|value| value + 1.0));
        }
    }
}

/// Entrada de un paso. `forward` y `strafe` van de -1 a 1; `yaw` en radianes (0 mira a +X,
/// positivo gira hacia +Z, como la cámara).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Input {
    pub forward: f64,
    pub strafe: f64,
    pub yaw: f64,
    pub jump: bool,
    pub descend: bool,
    pub sprint: bool,
}

/// Estado del jugador.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Player {
    /// Pies: centro de la base de la caja.
    pub pos: [f64; 3],
    pub vel: [f64; 3],
    pub on_ground: bool,
    pub in_water: bool,
    pub flying: bool,
    /// Esperando terreno: falta alguna celda alrededor y el jugador no se mueve.
    pub waiting: bool,
    /// Pies en el paso anterior, para interpolar al dibujar.
    prev: [f64; 3],
    /// Estatura de pie configurada (bloques).
    height: f64,
    /// Postura agachada actual (por `descend` o porque no cabe de pie).
    crouching: bool,
}

impl Player {
    pub fn new(pos: [f64; 3]) -> Self {
        Self {
            pos,
            vel: [0.0; 3],
            on_ground: false,
            in_water: false,
            flying: false,
            waiting: true,
            prev: pos,
            height: HEIGHT,
            crouching: false,
        }
    }

    /// Lleva al jugador a `pos` sin velocidad (teletransporte): no interpola desde donde estaba.
    pub fn teleport(&mut self, pos: [f64; 3]) {
        self.pos = pos;
        self.prev = pos;
        self.vel = [0.0; 3];
        self.on_ground = false;
        self.waiting = true;
    }

    /// Activa o quita el vuelo; al cambiar se anula la velocidad vertical.
    pub fn set_flying(&mut self, flying: bool) {
        if self.flying != flying {
            self.flying = flying;
            self.vel[1] = 0.0;
        }
    }

    /// Estatura de pie configurada (bloques).
    pub fn height(&self) -> f64 {
        self.height
    }

    /// Altura física actual de la caja: estatura de pie, agachada o nadando.
    pub fn body_height(&self) -> f64 {
        if self.crouching || self.in_water {
            (self.height * LOW_POSTURE_SCALE).max(MIN_HEIGHT)
        } else {
            self.height
        }
    }

    /// Medio ancho actual de la caja (escala con la estatura de pie).
    pub fn half_width(&self) -> f64 {
        half_width_for(self.height)
    }

    /// Altura de los ojos sobre los pies en la postura actual (90 % de la altura física).
    pub fn eye_height(&self) -> f64 {
        EYE_HEIGHT * (self.body_height() / HEIGHT)
    }

    /// ¿La postura actual es agachada (por `descend` o porque no cabe de pie)?
    pub fn crouching(&self) -> bool {
        self.crouching
    }

    /// Cambia la estatura de pie dentro de [`MIN_HEIGHT`]..=[`MAX_HEIGHT`].
    ///
    /// Devuelve `false` sin tocar el estado si `height` no es finito o está fuera de rango,
    /// si la caja resultante solapa un sólido o si toca terreno sin cargar. No cambia
    /// velocidad, gravedad, paso ni ninguna otra estadística.
    pub fn try_resize(&mut self, height: f64, terrain: &impl Terrain) -> bool {
        if !height.is_finite() || !(MIN_HEIGHT..=MAX_HEIGHT).contains(&height) {
            return false;
        }
        let (lo, hi) = body_box(self.pos, height, half_width_for(height));
        if obstructed(terrain, lo, hi) {
            return false;
        }
        self.height = height;
        // La postura anterior podría interpolarse en un hueco que ya no admite la nueva caja.
        self.prev = self.pos;
        true
    }

    /// Ojos en el paso actual (el juego usa [`Self::eye_lerp`]; esto lo usan los tests).
    #[cfg(test)]
    pub fn eye(&self) -> [f64; 3] {
        [self.pos[0], self.pos[1] + self.eye_height(), self.pos[2]]
    }

    /// Ojos interpolados entre el paso anterior y el actual (`alpha` en `0..=1`).
    pub fn eye_lerp(&self, alpha: f64) -> [f64; 3] {
        let a = alpha.clamp(0.0, 1.0);
        let lerp = |k: usize| self.prev[k] + (self.pos[k] - self.prev[k]) * a;
        [lerp(0), lerp(1) + self.eye_height(), lerp(2)]
    }

    /// Un paso de [`STEP`] segundos.
    pub fn step(&mut self, input: &Input, terrain: &impl Terrain) {
        self.prev = self.pos;
        // Puerta de carga: sin terreno alrededor no se decide nada.
        if self.touches_unloaded(terrain) {
            self.waiting = true;
            self.vel = [0.0; 3];
            return;
        }
        self.waiting = false;
        // Si aparece dentro de un sólido (terreno que cambió bajo los pies), sube.
        let (lo, hi) = body_box(self.pos, self.body_height(), self.half_width());
        if obstructed(terrain, lo, hi) {
            self.pos[1] = self.pos[1].floor() + 1.0;
            self.vel = [0.0; 3];
            return;
        }
        let probe = [
            self.pos[0],
            self.pos[1] + self.body_height() * 0.5,
            self.pos[2],
        ];
        let was_in_water = self.in_water;
        self.in_water = terrain.cell(probe.map(|value| value.floor() as i32)) == Cell::Water;
        if self.in_water {
            self.crouching = false;
        } else {
            let wants_crouch = input.descend && self.on_ground && !self.flying;
            if wants_crouch {
                self.crouching = true;
            } else if self.crouching || was_in_water {
                let (lo, hi) = body_box(self.pos, self.height, self.half_width());
                self.crouching = obstructed(terrain, lo, hi);
            }
        }

        self.update_velocity(input);
        let delta = self.vel.map(|value| value * STEP);
        self.on_ground = false;
        for axis in [1, 0, 2] {
            self.move_axis(axis, delta[axis], terrain);
        }
    }

    fn update_velocity(&mut self, input: &Input) {
        let (sin, cos) = input.yaw.sin_cos();
        let forward = input.forward.clamp(-1.0, 1.0);
        let strafe = input.strafe.clamp(-1.0, 1.0);
        // Adelante = (cos, sin); derecha = (-sin, cos) en el plano XZ.
        let mut dir = [forward * cos - strafe * sin, forward * sin + strafe * cos];
        let len = (dir[0] * dir[0] + dir[1] * dir[1]).sqrt();
        if len > 1.0 {
            dir = dir.map(|value| value / len);
        }
        let speed = match (self.flying, self.in_water, input.sprint) {
            (true, _, false) => FLY,
            (true, _, true) => FLY_SPRINT,
            (false, true, _) => SWIM,
            (false, false, false) => WALK,
            (false, false, true) => SPRINT,
        };
        let response = if self.flying || self.on_ground || self.in_water {
            GROUND_RESPONSE
        } else {
            AIR_RESPONSE
        };
        let k = (response * STEP).min(1.0);
        self.vel[0] += (dir[0] * speed - self.vel[0]) * k;
        self.vel[2] += (dir[1] * speed - self.vel[2]) * k;

        if self.flying {
            let up = f64::from(u8::from(input.jump)) - f64::from(u8::from(input.descend));
            self.vel[1] += (up * speed - self.vel[1]) * k;
        } else if self.in_water {
            self.vel[1] -= GRAVITY * WATER_GRAVITY * STEP;
            if input.jump {
                self.vel[1] = (self.vel[1] + GRAVITY * STEP).min(SWIM_UP);
            }
            self.vel[1] = self.vel[1].max(-WATER_SINK);
        } else {
            if input.jump && self.on_ground {
                self.vel[1] = JUMP_SPEED;
            }
            self.vel[1] = (self.vel[1] - GRAVITY * STEP).max(-TERMINAL);
        }
    }

    /// Mueve `delta` en un eje con barrido continuo contra los cuboides sólidos.
    fn move_axis(&mut self, axis: usize, delta: f64, terrain: &impl Terrain) {
        if delta == 0.0 {
            return;
        }
        let (lo, hi) = body_box(self.pos, self.body_height(), self.half_width());
        let mut swept_lo = lo;
        let mut swept_hi = hi;
        if delta > 0.0 {
            swept_hi[axis] += delta;
        } else {
            swept_lo[axis] += delta;
        }
        let (cell_lo, cell_hi) = box_range(swept_lo, swept_hi);
        let mut stop = delta;
        let mut hit = false;
        'cells: for x in cell_lo[0]..=cell_hi[0] {
            for y in cell_lo[1]..=cell_hi[1] {
                for z in cell_lo[2]..=cell_hi[2] {
                    terrain.visit_solid([x, y, z], &mut |b_lo, b_hi| {
                        if let Some(distance) = axis_hit_distance(lo, hi, axis, delta, b_lo, b_hi) {
                            let closer = if delta > 0.0 {
                                distance <= stop
                            } else {
                                distance >= stop
                            };
                            if closer {
                                stop = distance;
                                hit = true;
                            }
                        }
                    });
                    if hit && stop == 0.0 {
                        break 'cells;
                    }
                }
            }
        }
        if hit {
            self.pos[axis] += stop;
            self.vel[axis] = 0.0;
            if axis == 1 && delta < 0.0 {
                self.on_ground = true;
            }
        } else {
            self.pos[axis] += delta;
        }
    }

    /// ¿Solapa la caja actual algún sólido o terreno sin cargar? (Solo para las pruebas de
    /// este módulo; la física usa [`obstructed`] con la geometría exacta).
    #[cfg(test)]
    fn overlaps(&self, pos: [f64; 3], terrain: &impl Terrain, test: impl Fn(Cell) -> bool) -> bool {
        let (lo, hi) = body_box(pos, self.body_height(), self.half_width());
        let (lo, hi) = box_range(lo, hi);
        (lo[0]..=hi[0]).any(|x| {
            (lo[1]..=hi[1]).any(|y| (lo[2]..=hi[2]).any(|z| test(terrain.cell([x, y, z]))))
        })
    }

    /// ¿Falta terreno en la caja o una celda alrededor (incluida la de debajo)?
    fn touches_unloaded(&self, terrain: &impl Terrain) -> bool {
        let (lo, hi) = body_box(self.pos, self.body_height(), self.half_width());
        let (lo, hi) = box_range(lo, hi);
        (lo[0] - 1..=hi[0] + 1).any(|x| {
            (lo[1] - 1..=hi[1] + 1)
                .any(|y| (lo[2] - 1..=hi[2] + 1).any(|z| terrain.cell([x, y, z]) == Cell::Unloaded))
        })
    }
}

/// Caja física de un jugador con los pies en `pos`.
fn body_box(pos: [f64; 3], height: f64, half_width: f64) -> ([f64; 3], [f64; 3]) {
    (
        [pos[0] - half_width, pos[1], pos[2] - half_width],
        [pos[0] + half_width, pos[1] + height, pos[2] + half_width],
    )
}

/// Medio ancho proporcional a la estatura de pie.
fn half_width_for(height: f64) -> f64 {
    HALF_WIDTH * (height / HEIGHT)
}

/// Celdas que solapa una caja (rango inclusivo), sin contar el plano exacto de sus caras.
fn box_range(lo: [f64; 3], hi: [f64; 3]) -> ([i32; 3], [i32; 3]) {
    (
        lo.map(|value| (value + EPS).floor() as i32),
        hi.map(|value| (value - EPS).floor() as i32),
    )
}

/// ¿Se solapan dos cajas abiertas? Tocar una cara no cuenta como solapar.
fn boxes_overlap(a_lo: [f64; 3], a_hi: [f64; 3], b_lo: [f64; 3], b_hi: [f64; 3]) -> bool {
    (0..3).all(|axis| a_lo[axis] < b_hi[axis] - EPS && b_lo[axis] < a_hi[axis] - EPS)
}

/// Distancia de avance permitida en `axis` antes de tocar el cuboide `b`, si se toca dentro
/// del movimiento `delta`. Devuelve un valor con el mismo signo que `delta` (o cero).
fn axis_hit_distance(
    lo: [f64; 3],
    hi: [f64; 3],
    axis: usize,
    delta: f64,
    b_lo: [f64; 3],
    b_hi: [f64; 3],
) -> Option<f64> {
    for other in 0..3 {
        if other != axis && (lo[other] >= b_hi[other] - EPS || b_lo[other] >= hi[other] - EPS) {
            return None;
        }
    }
    if delta > 0.0 {
        if b_hi[axis] <= lo[axis] + EPS {
            return None;
        }
        let gap = if b_lo[axis] < hi[axis] - EPS {
            0.0
        } else {
            b_lo[axis] - hi[axis]
        };
        let gap = gap.max(0.0);
        (gap <= delta).then_some(gap)
    } else {
        if b_lo[axis] >= hi[axis] - EPS {
            return None;
        }
        let gap = if b_hi[axis] > lo[axis] + EPS {
            0.0
        } else {
            b_hi[axis] - lo[axis]
        };
        let gap = gap.min(0.0);
        (gap >= delta).then_some(gap)
    }
}

/// ¿La caja `lo`..`hi` solapa algún sólido o terreno sin cargar?
///
/// Usa exactamente la misma ruta de cuboides que la física ([`Terrain::visit_solid`]);
/// también sirve para la cámara.
pub fn obstructed(terrain: &impl Terrain, lo: [f64; 3], hi: [f64; 3]) -> bool {
    if !lo
        .iter()
        .zip(hi.iter())
        .all(|(low, high)| low.is_finite() && high.is_finite() && high > low)
    {
        return false;
    }
    let (cell_lo, cell_hi) = box_range(lo, hi);
    let mut blocked = false;
    'cells: for x in cell_lo[0]..=cell_hi[0] {
        for y in cell_lo[1]..=cell_hi[1] {
            for z in cell_lo[2]..=cell_hi[2] {
                terrain.visit_solid([x, y, z], &mut |b_lo, b_hi| {
                    if boxes_overlap(lo, hi, b_lo, b_hi) {
                        blocked = true;
                    }
                });
                if blocked {
                    break 'cells;
                }
            }
        }
    }
    blocked
}

/// Avanza la física con el tiempo real del frame: acumula y da pasos fijos.
#[derive(Clone, Copy, Debug, Default)]
pub struct Clock {
    accumulator: f64,
}

impl Clock {
    /// Suma `dt` segundos y devuelve cuántos pasos dar (como mucho [`MAX_STEPS_PER_FRAME`]).
    pub fn advance(&mut self, dt: f64) -> u32 {
        if !dt.is_finite() || dt <= 0.0 {
            return 0;
        }
        self.accumulator += dt;
        let steps = (self.accumulator / STEP).floor();
        let steps = steps.min(f64::from(MAX_STEPS_PER_FRAME));
        self.accumulator = (self.accumulator - steps * STEP).clamp(0.0, STEP);
        steps as u32
    }

    /// Fracción del paso siguiente ya transcurrida, para interpolar al dibujar.
    pub fn alpha(&self) -> f64 {
        (self.accumulator / STEP).clamp(0.0, 1.0)
    }
}

#[cfg(test)]
mod size_tests;
#[cfg(test)]
mod tests;
