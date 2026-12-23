//! Entidades sintéticas de simulación pura (F8-P3, cierre): el scheduler con trabajo real.
//!
//! Hasta ahora el [`Scheduler`] solo se había validado en un banco y en tests. Este módulo lo
//! conecta a un mundo que **corre en el hilo de simulación**: N entidades con posición en
//! punto fijo, un estado de dos fases (deambular y comer), hambre y un paso de movimiento. Es
//! una cota de coste razonable del «animal» de `f8_p1_sim_bench`, no una IA: sirve para
//! comprobar que niveles, anclas, hilo y publicación se comportan juntos.
//!
//! Reglas (AGENTS §9):
//!
//! * **Todo entero.** Posición y velocidad en punto fijo 1/256 ([`crate::sim::FIXED_ONE`]);
//!   hambre y temporizador en enteros. Sin `f32` ni funciones transcendentes (el reparto
//!   inicial usa `isqrt` entera, no `sin`/`cos`, que no son idénticas entre plataformas).
//! * **RNG con semilla explícita.** El ruido de cada paso es SplitMix64 de
//!   `(semilla de la entidad, tick)`: no depende del orden en que se actualizan.
//! * **Orden estable.** Las entidades viven ordenadas por id en el [`Scheduler`] y se
//!   actualizan en ese orden; el orden de creación no cambia nada (lo comprueba un test).
//! * **Sin terreno.** Las entidades no consultan bloques: no hay colisión ni gravedad. Es un
//!   límite declarado; el terreno llega con las entidades reales (F10).
//! * **Sin reloj de pared.** Nada de `Instant` aquí: el coste lo mide el runner desde fuera.
//!
//! El mundo no es un [`TickWorld`](crate::sim::TickWorld): quien lo posee (en el juego, el
//! mundo compuesto del streamer) llama a [`SyntheticWorld::run_entities`] en la fase
//! `Entities` y a [`SyntheticWorld::report`] en la de publicación.

use crate::sim::schedule::{bucket_of, Anchor, Scheduler, LEVEL_COUNT};
use crate::sim::{Coalesce, FIXED_ONE};

/// Radio, en bloques, del disco donde se reparten las entidades del juego.
///
/// 1 500 bloques son casi tres veces el límite de L2 (512): con el reparto uniforme **en
/// radio** de [`spawn_position`] y 2 000 entidades caen unas 64 en L0 (< 48 bloques), 107 en
/// L1, 512 en L2 y el resto en L3 respecto a un ancla en el origen. Un reparto uniforme en
/// **área** dejaría solo ~2 entidades en L0 y ~13 en L1, y no ejercitaría los niveles.
pub const SPAWN_RADIUS_BLOCKS: i64 = 1_500;

/// Velocidad máxima por eje, en punto fijo por actualización: 26/256 ≈ 0,1 bloque.
///
/// Con un tick de 50 ms son ~2 bloques/s, el paso de un animal. Un L1 se mueve lo mismo por
/// actualización (aunque actualiza 4 veces menos): es lo que cuesta la «IA reducida» de la
/// spec; no hay interpolación de lo lejano.
const MAX_SPEED: i32 = 26;

/// Límite de posición por eje en punto fijo (4 096 bloques): mantiene las cuentas en rango.
const POSITION_LIMIT: i32 = 4_096 * FIXED_ONE;

/// Estado: deambula.
const WANDER: u8 = 0;
/// Estado: come (quieto) durante [`EAT_UPDATES`] actualizaciones.
const EAT: u8 = 1;
/// Actualizaciones que dura la comida.
const EAT_UPDATES: u16 = 40;

/// Cuántas entidades hay y en qué niveles, más lo que hicieron en el último tick.
///
/// Es lo que el mundo publica al hilo principal. Se fusiona con [`Coalesce`] si el principal
/// no drena: gana el más nuevo y las actualizaciones por tick se **suman** para no perder
/// trabajo en la cuenta.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EntityReport {
    /// Tick al que corresponde el informe.
    pub tick: u64,
    /// Entidades registradas (no cambia mientras no se creen ni se quiten).
    pub total: u32,
    /// Entidades en cada nivel, indexado por [`Level::index`](crate::sim::schedule::Level::index).
    pub levels: [u32; LEVEL_COUNT],
    /// Actualizaciones de los ticks que representa este informe (1 tick salvo fusión).
    pub updates: u32,
    /// Actualizaciones acumuladas desde el arranque.
    pub updates_total: u64,
    /// Cambios de nivel acumulados.
    pub transitions: u64,
    /// Checksum del estado de todas las entidades.
    pub checksum: u64,
}

impl Coalesce for EntityReport {
    fn coalesce(older: &mut Self, newer: Self) {
        let updates = older.updates.saturating_add(newer.updates);
        *older = newer;
        older.updates = updates;
    }
}

/// Estado propio de una entidad (la posición vive en el [`Scheduler`]).
#[derive(Clone, Copy, Debug)]
struct Animal {
    /// Velocidad XZ en punto fijo por actualización.
    vel: [i32; 2],
    hunger: u16,
    state: u8,
    timer: u16,
    /// Semilla propia (SplitMix64 de la semilla del mundo y el id).
    seed: u64,
}

impl Animal {
    /// Un paso de trabajo: deambular con ruido de semilla explícita o comer. Entero.
    fn step(&mut self, pos: &mut [i32; 3], tick: u64) {
        self.timer = self.timer.wrapping_add(1);
        if self.state == WANDER {
            let noise = bucket_of(self.seed ^ tick.wrapping_shl(8));
            self.vel[0] = (self.vel[0] + (noise & 0xF) as i32 - 8).clamp(-MAX_SPEED, MAX_SPEED);
            self.vel[1] =
                (self.vel[1] + ((noise >> 8) & 0xF) as i32 - 8).clamp(-MAX_SPEED, MAX_SPEED);
            pos[0] = (pos[0] + self.vel[0]).clamp(-POSITION_LIMIT, POSITION_LIMIT);
            pos[2] = (pos[2] + self.vel[1]).clamp(-POSITION_LIMIT, POSITION_LIMIT);
            self.hunger = self.hunger.saturating_sub(1);
            if self.hunger == 0 {
                self.state = EAT;
                self.timer = 0;
                self.vel = [0, 0];
            }
        } else if self.timer >= EAT_UPDATES {
            self.state = WANDER;
            self.timer = 0;
            self.hunger = 400 + (self.seed & 0xFF) as u16;
        }
    }
}

/// Entidad por crear: id estable y posición en punto fijo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpawnSpec {
    pub id: u64,
    pub pos: [i32; 3],
}

/// Posición determinista de la entidad `id` para la semilla `seed`: dirección tomada de un
/// punto de un cuadrado (normalizada con `isqrt` entera) y radio **uniforme** en
/// `0..SPAWN_RADIUS_BLOCKS`. La dirección queda algo sesgada hacia las diagonales, lo que
/// aquí no importa: lo que se busca es poblar los cuatro niveles. La Y es 0.
pub fn spawn_position(seed: u64, id: u64) -> [i32; 3] {
    let noise = bucket_of(seed ^ bucket_of(id));
    let mut x = (noise & 0xFFFF) as i64 - 32_768;
    let z = ((noise >> 16) & 0xFFFF) as i64 - 32_768;
    if x == 0 && z == 0 {
        x = 1;
    }
    let len = ((x * x + z * z) as u64).isqrt() as i64;
    let len = len.max(1);
    let radius = ((noise >> 32) % (SPAWN_RADIUS_BLOCKS as u64 * FIXED_ONE as u64)) as i64;
    [(x * radius / len) as i32, 0, (z * radius / len) as i32]
}

/// Las entidades por defecto del juego: ids `0..count` con [`spawn_position`].
pub fn default_specs(seed: u64, count: u32) -> Vec<SpawnSpec> {
    (0..u64::from(count))
        .map(|id| SpawnSpec {
            id,
            pos: spawn_position(seed, id),
        })
        .collect()
}

/// Radio, en bloques, del disco denso de --sim-entities-dense (F8-P7).
///
/// El arnés de «5 000 activas» necesita que **todas** estén en L0, y L0 es un disco de 48
/// bloques alrededor del ancla del jugador ([crate::sim::schedule::L0_ENTER_BLOCKS]). El radio
/// deja margen para dos efectos medibles: la posición del ancla es el **centro** de su columna
/// (hasta 16·√2 ≈ 23 bloques de error en la diagonal) y las entidades se mueven (paseo aleatorio
/// de media cero, ≈0,1 bloque por actualización). 48 − 16 − 23 = 9 bloques de holgura.
pub const DENSE_RADIUS_BLOCKS: i32 = 16;

/// Posición determinista de la entidad id en el disco denso: reparto **uniforme en área**
/// (r = R·√u, no uniforme en radio) alrededor de center, en punto fijo.
///
/// Es un arnés de medida, no un reparto del juego: la Y es la del centro. Entero y con semilla
/// explícita, como el resto del módulo (AGENTS §9): sin sin/cos ni f32.
#[must_use]
pub fn dense_position(seed: u64, id: u64, center: [i32; 3]) -> [i32; 3] {
    let noise = bucket_of(seed ^ bucket_of(id ^ 0x0D3E_5EED));
    // Dirección: punto de un cuadrado normalizado con isqrt entera (mismo truco que
    // spawn_position). El sesgo hacia las diagonales no importa aquí.
    let mut dx = (noise & 0xFFFF) as i64 - 32_768;
    let dz = ((noise >> 16) & 0xFFFF) as i64 - 32_768;
    if dx == 0 && dz == 0 {
        dx = 1;
    }
    let len = (((dx * dx + dz * dz) as u64).isqrt() as i64).max(1);
    // Radio uniforme en área: r² = R² · u con u = muestra / 65 536.
    let radius_fixed = i64::from(DENSE_RADIUS_BLOCKS) * i64::from(FIXED_ONE);
    let sample = i64::from((noise >> 32) as u16);
    let radius_sq = (radius_fixed * radius_fixed / 65_536) * sample;
    let radius = (radius_sq as u64).isqrt() as i64;
    [
        center[0].saturating_add((dx * radius / len) as i32),
        center[1],
        center[2].saturating_add((dz * radius / len) as i32),
    ]
}

/// Las entidades del modo denso: ids 0..count en un disco de [DENSE_RADIUS_BLOCKS] alrededor de
/// center (punto fijo). Solo vale con el ancla del jugador en center.
#[must_use]
pub fn dense_specs(seed: u64, count: u32, center: [i32; 3]) -> Vec<SpawnSpec> {
    (0..u64::from(count))
        .map(|id| SpawnSpec {
            id,
            pos: dense_position(seed, id, center),
        })
        .collect()
}

/// Mundo de entidades sintéticas: scheduler + estado de cada entidad.
#[derive(Clone, Debug, Default)]
pub struct SyntheticWorld {
    scheduler: Scheduler,
    /// Estado de cada entidad, **en el orden interno del scheduler** (por id).
    animals: Vec<Animal>,
    /// Buffer reutilizado de las entidades que tocan este tick (sin asignar por tick).
    due: Vec<usize>,
    /// Semilla del mundo (para el estado de cada entidad).
    seed: u64,
    updates_tick: u32,
    updates_total: u64,
}

impl SyntheticWorld {
    /// Mundo vacío: sin entidades ni anclas.
    pub fn new() -> Self {
        Self::default()
    }

    /// Crea las entidades dadas, **en el orden dado** (el scheduler las ordena por id).
    ///
    /// Solo vale con el mundo vacío: devuelve `false` (y no hace nada) si ya había entidades
    /// o si algún id se repite. El estado de cada entidad sale de `seed` y de su id, nunca
    /// de su posición en `specs`, así que el orden de creación no cambia el resultado.
    pub fn spawn(&mut self, seed: u64, specs: &[SpawnSpec]) -> bool {
        if !self.scheduler.is_empty() {
            return false;
        }
        let mut ids: Vec<u64> = specs.iter().map(|spec| spec.id).collect();
        ids.sort_unstable();
        if ids.windows(2).any(|pair| pair[0] == pair[1]) {
            return false;
        }
        self.seed = seed;
        for spec in specs {
            self.scheduler.register(spec.id, spec.pos);
        }
        self.animals.clear();
        // Estado en el orden interno del scheduler: por id, no por orden de creación.
        self.animals.extend(ids.iter().map(|&id| {
            let entity_seed = bucket_of(seed ^ bucket_of(id ^ 0xA11C_E000));
            Animal {
                vel: [0, 0],
                hunger: 100 + ((entity_seed >> 32) % 300) as u16,
                state: WANDER,
                timer: 0,
                seed: entity_seed,
            }
        }));
        self.due = Vec::with_capacity(ids.len());
        true
    }

    /// Inserta el ancla o, si ya había una con ese id, la **mueve** (posición y radio).
    pub fn upsert_anchor(&mut self, anchor: Anchor) {
        match self.scheduler.anchors_mut().get_mut(anchor.id) {
            Some(existing) => *existing = anchor,
            None => {
                self.scheduler.add_anchor(anchor);
            }
        }
    }

    /// Quita un ancla. Devuelve `false` si no estaba.
    pub fn remove_anchor(&mut self, id: u64) -> bool {
        self.scheduler.anchors_mut().remove(id)
    }

    /// Anclas actuales (para tests y para el log).
    pub fn scheduler(&self) -> &Scheduler {
        &self.scheduler
    }

    /// Fase `Entities` del tick: prepara el scheduler **una vez** (recalcula el escalón de
    /// niveles que toca) y actualiza las entidades que tocan, en orden de id.
    pub fn run_entities(&mut self, tick: u64) {
        self.scheduler.begin_tick(tick);
        self.updates_tick = 0;
        if self.scheduler.is_empty() {
            return;
        }
        let count = self.scheduler.due_into(tick, &mut self.due);
        for position in 0..count {
            let index = self.due[position];
            if let Some(entity) = self.scheduler.entity_mut(index) {
                self.animals[index].step(&mut entity.pos, tick);
            }
        }
        self.updates_tick = count as u32;
        self.updates_total += count as u64;
    }

    /// Informe de publicación del tick: recuentos por nivel, trabajo y checksum.
    pub fn report(&self, tick: u64) -> EntityReport {
        EntityReport {
            tick,
            total: self.scheduler.len() as u32,
            levels: self.scheduler.level_counts(),
            updates: self.updates_tick,
            updates_total: self.updates_total,
            transitions: self.scheduler.transitions(),
            checksum: self.checksum(),
        }
    }

    /// Checksum FNV-1a del estado de todas las entidades en orden de id: id, posición XZ,
    /// hambre, estado, temporizador y nivel actual.
    pub fn checksum(&self) -> u64 {
        let mut state = 0xcbf2_9ce4_8422_2325u64;
        let levels = self.scheduler.levels();
        for (index, animal) in self.animals.iter().enumerate() {
            let Some(entity) = self.scheduler.entity(index) else {
                continue;
            };
            fold(&mut state, entity.id);
            fold(&mut state, entity.pos[0] as u64);
            fold(&mut state, entity.pos[2] as u64);
            fold(&mut state, u64::from(animal.hunger));
            fold(&mut state, u64::from(animal.state));
            fold(&mut state, u64::from(animal.timer));
            fold(&mut state, levels[index].index() as u64);
        }
        state
    }
}

fn fold(state: &mut u64, value: u64) {
    *state ^= value;
    *state = state.wrapping_mul(0x0000_0100_0000_01b3);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sim::schedule::{AnchorKind, Level};

    /// Id del ancla del jugador en las pruebas.
    const PLAYER: u64 = u64::MAX;
    /// Id de la ancla de máquina en las pruebas.
    const MACHINE: u64 = 1;

    fn fixed(blocks: i32) -> i32 {
        blocks * FIXED_ONE
    }

    /// Ancla del jugador sobre el camino del guion: se mueve en tramos de una columna cada
    /// 160 ticks (8 s), como cuando la cámara cruza columnas.
    fn player_at(tick: u64) -> Anchor {
        let column = (tick / 160) as i32;
        Anchor::new(
            PLAYER,
            AnchorKind::Player,
            [fixed(column * 32 + 16), 0, fixed(16)],
            6,
        )
    }

    /// Guion: crear, un ancla de máquina fija y el jugador moviéndose cada pocos ticks.
    /// Devuelve el checksum de cada tick y el informe final.
    fn run_script(ticks: u64, shuffled: bool) -> (Vec<u64>, EntityReport) {
        let mut specs = default_specs(7, 600);
        if shuffled {
            for index in (1..specs.len()).rev() {
                let other = (bucket_of(index as u64 ^ 0xB42A) % (index as u64 + 1)) as usize;
                specs.swap(index, other);
            }
        }
        let mut world = SyntheticWorld::new();
        assert!(world.spawn(7, &specs));
        let mut checksums = Vec::with_capacity(ticks as usize);
        let mut last = EntityReport::default();
        for tick in 0..ticks {
            // Inputs: el ancla del jugador cambia solo al cruzar de columna.
            if tick.is_multiple_of(160) {
                world.upsert_anchor(player_at(tick));
            }
            if tick == 0 {
                world.upsert_anchor(Anchor::new(
                    MACHINE,
                    AnchorKind::Machine,
                    [fixed(400), 0, fixed(-300)],
                    2,
                ));
            }
            world.run_entities(tick);
            last = world.report(tick);
            checksums.push(last.checksum);
        }
        (checksums, last)
    }

    #[test]
    fn dos_corridas_y_el_orden_de_creacion_barajado_dan_el_mismo_checksum_en_cada_tick() {
        let (first, report_a) = run_script(1_000, false);
        let (second, report_b) = run_script(1_000, false);
        let (shuffled, report_c) = run_script(1_000, true);
        assert_eq!(first, second, "dos corridas, mismo checksum en cada tick");
        assert_eq!(first, shuffled, "el orden de creación no cambia nada");
        assert_eq!(report_a, report_b);
        assert_eq!(report_a, report_c);
        // El guion tiene que mover cosas de verdad, o el test sería vacío.
        assert_ne!(first[0], first[999], "el estado cambia");
        assert!(report_a.updates_total > 0);
        assert!(report_a.transitions > 0, "las anclas provocan transiciones");
    }

    #[test]
    fn el_total_no_cambia_en_cinco_mil_ticks_con_anclas_que_se_mueven() {
        let specs = default_specs(11, 800);
        let mut world = SyntheticWorld::new();
        assert!(world.spawn(11, &specs));
        world.upsert_anchor(Anchor::new(
            MACHINE,
            AnchorKind::Machine,
            [fixed(300), 0, 0],
            2,
        ));
        let mut seen_levels = [false; LEVEL_COUNT];
        let mut previous_transitions = 0;
        for tick in 0..5_000u64 {
            // El jugador recorre 1 500 bloques de ida y vuelta: cruza los cuatro niveles.
            let phase = (tick % 2_000) as i32;
            let x = if phase < 1_000 { phase } else { 2_000 - phase };
            world.upsert_anchor(Anchor::new(
                PLAYER,
                AnchorKind::Player,
                [fixed(x * 3 / 2 - 750), 0, 0],
                6,
            ));
            world.run_entities(tick);
            let report = world.report(tick);
            assert_eq!(report.total, 800, "tick {tick}: el total cambió");
            assert_eq!(
                report.levels.iter().sum::<u32>(),
                800,
                "tick {tick}: cada entidad está en exactamente un nivel"
            );
            for (level, count) in report.levels.iter().enumerate() {
                seen_levels[level] |= *count > 0;
            }
            assert!(report.transitions >= previous_transitions);
            previous_transitions = report.transitions;
        }
        assert!(
            seen_levels.iter().all(|seen| *seen),
            "los cuatro niveles se usan: {seen_levels:?}"
        );
        assert!(previous_transitions > 0);
    }

    #[test]
    fn el_reparto_inicial_puebla_los_cuatro_niveles_con_2000_entidades() {
        let mut world = SyntheticWorld::new();
        assert!(world.spawn(1, &default_specs(1, 2_000)));
        world.upsert_anchor(Anchor::new(PLAYER, AnchorKind::Player, [0, 0, 0], 6));
        // Las entidades nacieron sin anclas (L3): un ciclo completo de recálculo (20 ticks)
        // las coloca en su nivel.
        for tick in 0..20 {
            world.run_entities(tick);
        }
        let levels = world.report(19).levels;
        for (level, count) in Level::ALL.iter().zip(levels) {
            assert!(count >= 20, "{} con solo {count} entidades", level.name());
        }
        assert_eq!(levels.iter().sum::<u32>(), 2_000);
    }

    /// El modo denso cumple lo que promete: TODAS las entidades caen en L0 si el ancla del
    /// jugador está en el centro del disco. Es la premisa del arnés de «N activas».
    #[test]
    fn el_modo_denso_pone_todas_las_entidades_en_l0() {
        // Centro de la columna 1: la misma cuenta que column_center_fixed en el streamer.
        let center = [fixed(32 + 16), 0, fixed(16)];
        let specs = dense_specs(5, 2_000, center);
        assert_eq!(specs.len(), 2_000);
        let limit = i64::from(DENSE_RADIUS_BLOCKS) * i64::from(FIXED_ONE);
        assert!(
            specs.iter().all(|spec| {
                let dx = i64::from(spec.pos[0]) - i64::from(center[0]);
                let dz = i64::from(spec.pos[2]) - i64::from(center[2]);
                dx * dx + dz * dz <= limit * limit
            }),
            "todo el reparto cabe en el disco de {DENSE_RADIUS_BLOCKS} bloques"
        );
        let distinct: std::collections::BTreeSet<_> = specs.iter().map(|spec| spec.pos).collect();
        assert!(
            distinct.len() > 1_000,
            "posiciones distintas: {}",
            distinct.len()
        );

        let mut world = SyntheticWorld::new();
        assert!(world.spawn(5, &specs));
        world.upsert_anchor(Anchor::new(PLAYER, AnchorKind::Player, center, 6));
        for tick in 0..20 {
            world.run_entities(tick);
        }
        let report = world.report(19);
        assert_eq!(report.levels[0], 2_000, "L0 = todas: {:?}", report.levels);
        assert_eq!(report.levels[1..], [0, 0, 0]);
        assert_eq!(report.updates, 2_000, "en L0 se actualizan todas cada tick");
    }

    /// El reparto denso es determinista, depende solo de la semilla y del id.
    #[test]
    fn el_reparto_denso_no_depende_del_orden_ni_de_la_corrida() {
        let center = [0, 0, 0];
        let first = dense_specs(9, 64, center);
        assert_eq!(first, dense_specs(9, 64, center));
        assert_eq!(first[7].pos, dense_position(9, 7, center));
        assert_ne!(
            first,
            dense_specs(10, 64, center),
            "la semilla cambia el reparto"
        );
    }

    #[test]
    fn sin_anclas_todas_duermen_y_no_hay_trabajo() {
        let mut world = SyntheticWorld::new();
        assert!(world.spawn(3, &default_specs(3, 100)));
        for tick in 0..50 {
            world.run_entities(tick);
        }
        let report = world.report(49);
        assert_eq!(report.levels, [0, 0, 0, 100]);
        assert_eq!(report.updates_total, 0);
    }

    #[test]
    fn crear_dos_veces_o_con_ids_repetidos_no_hace_nada() {
        let mut world = SyntheticWorld::new();
        let repeated = [
            SpawnSpec {
                id: 1,
                pos: [0, 0, 0],
            },
            SpawnSpec {
                id: 1,
                pos: [1, 0, 0],
            },
        ];
        assert!(!world.spawn(1, &repeated));
        assert_eq!(world.report(0).total, 0);
        assert!(world.spawn(1, &default_specs(1, 10)));
        assert!(!world.spawn(1, &default_specs(1, 10)), "ya había entidades");
        assert_eq!(world.report(0).total, 10);
    }

    #[test]
    fn la_fusion_suma_las_actualizaciones_y_se_queda_con_lo_mas_nuevo() {
        let mut older = EntityReport {
            tick: 4,
            total: 10,
            levels: [1, 2, 3, 4],
            updates: 7,
            updates_total: 30,
            transitions: 2,
            checksum: 11,
        };
        let newer = EntityReport {
            tick: 5,
            total: 10,
            levels: [2, 2, 3, 3],
            updates: 5,
            updates_total: 35,
            transitions: 3,
            checksum: 22,
        };
        EntityReport::coalesce(&mut older, newer);
        assert_eq!(older.tick, 5);
        assert_eq!(older.levels, [2, 2, 3, 3]);
        assert_eq!(older.updates, 12, "se suman las actualizaciones");
        assert_eq!(older.updates_total, 35);
        assert_eq!(older.transitions, 3);
        assert_eq!(older.checksum, 22);
    }

    #[test]
    fn la_posicion_inicial_es_determinista_y_queda_dentro_del_disco() {
        for id in 0..500u64 {
            let a = spawn_position(9, id);
            assert_eq!(a, spawn_position(9, id));
            let (x, z) = (i64::from(a[0]), i64::from(a[2]));
            let limit = SPAWN_RADIUS_BLOCKS * i64::from(FIXED_ONE);
            // El `isqrt` entero puede dejar un error de redondeo de una unidad.
            assert!(x * x + z * z <= (limit + 2) * (limit + 2), "id {id} fuera");
            assert_eq!(a[1], 0);
        }
        assert_ne!(spawn_position(9, 0), spawn_position(10, 0));
    }
}
