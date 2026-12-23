//! Niveles de actividad L0..L3 con histéresis (spec §2.5 y ADR-003 §3).
//!
//! Una entidad se actualiza con el periodo de su nivel: L0 cada tick, L1 cada 4, L2 cada
//! 20 y L3 nunca (se despierta cuando un ancla se acerca). Las fronteras tienen
//! **histéresis**: se entra a un nivel al cruzar el umbral de entrada y se sale al cruzar
//! el de salida, más lejos. Sin eso, caminar por el borde haría cambiar de nivel cada tick
//! (*thrashing*); es el mismo patrón que el streaming, que genera hasta `r+2` y descarga
//! más allá de `r+3`.
//!
//! **Todas las constantes de niveles están en este archivo.** Cambiarlas es un cambio de
//! especificación y debe verse en el banco.

use crate::sim::FIXED_ONE;

/// Niveles que hay.
pub const LEVEL_COUNT: usize = 4;

// Los umbrales de entrada son los de la spec §2.5 (48 / 128 / 512). Los de salida añaden
// una **dilación** que crece con el nivel: **8 / 16 / 32** bloques. Criterio: la histéresis
// tiene que cubrir holgadamente lo que un ancla se mueve mientras el nivel tarda en
// reevaluarse (RELEVEL_PERIOD · 0,3 bloques/tick ≈ 6 bloques a pie) y tiene que ser pequeña
// frente al radio del nivel para no robarle banda (8/48, 16/128, 32/512 ≈ 1/6, 1/8, 1/16).
// Se dobla al cuadruplicar el radio, que es lo que hace que la banda visible sea parecida en
// los tres niveles; el de L0 (48/56) lo fija la spec y los otros dos lo siguen.

/// L0 — burbuja: entrada a 48 bloques (spec §2.5).
pub const L0_ENTER_BLOCKS: u32 = 48;
/// L0 — burbuja: salida por encima de 56 bloques (spec §2.5; dilación de 8).
pub const L0_LEAVE_BLOCKS: u32 = 56;
/// L1 — cercano: entrada a 128 bloques (spec §2.5).
pub const L1_ENTER_BLOCKS: u32 = 128;
/// L1 — cercano: salida por encima de 144 bloques (dilación de 16).
pub const L1_LEAVE_BLOCKS: u32 = 144;
/// L2 — región: entrada a 512 bloques (spec §2.5).
pub const L2_ENTER_BLOCKS: u32 = 512;
/// L2 — región: salida por encima de 544 bloques (dilación de 32).
pub const L2_LEAVE_BLOCKS: u32 = 544;

/// Ticks entre actualizaciones de cada nivel, indexado por [`Level::index`].
///
/// L0 cada tick (20 Hz), L1 cada 4 (5 Hz), L2 cada 20 (1 Hz) y L3 nunca (0 = dormido).
pub const LEVEL_PERIODS: [u32; LEVEL_COUNT] = [1, 4, 20, 0];

/// Cada cuántos ticks se recalcula el nivel de **una** entidad.
///
/// Es el retraso máximo de transición: una entidad que entra o sale de un nivel tarda como
/// mucho [`RELEVEL_PERIOD`] ticks en notarlo, y por eso su espera máxima es
/// `periodo + RELEVEL_PERIOD`. Se elige 20 por lo que dice la spec §2.6 («mantener
/// regiones activas: recalcular cada 20 ticks, no cada tick») y porque la histéresis
/// (8/16/32 bloques) tarda mucho más que 1 s en cruzarse a pie: un jugador a 6 bloques/s
/// tarda 1,3 s en recorrer los 8 bloques de la histéresis de L0.
///
/// Se escalona (1/20 de las entidades por tick) para que el coste por tick no dependa del
/// número de entidades y para que el pico sea 1/20 del barrido completo. La **fase** de cada
/// entidad sale de su id (`bucket_of(id) % RELEVEL_PERIOD`), no de su índice en la tabla:
/// con altas y bajas frecuentes la fase por índice se desincronizaba y una entidad podía
/// quedarse sin recalcular más de este periodo.
pub const RELEVEL_PERIOD: u64 = 20;

/// Escalones de recálculo: uno por tick del ciclo de [`RELEVEL_PERIOD`].
///
/// La fase de cada entidad sale de su **id** (`bucket_of(id) % RELEVEL_SLOTS`), así que
/// altas y bajas no cambian el turno de las demás. El scheduler mantiene una lista ordenada
/// de índices por escalón, que es lo que recorre cada tick.
pub const RELEVEL_SLOTS: usize = RELEVEL_PERIOD as usize;

/// Nivel de actividad de una entidad.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Level {
    /// Burbuja: IA completa, física, pathfinding; cada tick.
    L0,
    /// Cercano: IA reducida; 1 de cada 4 ticks.
    L1,
    /// Región: cohortes y agregados; 1 de cada 20 ticks.
    L2,
    /// Mundo: nada; se despierta cuando un ancla se acerca.
    L3,
}

impl Level {
    /// Los cuatro niveles, de más a menos actividad.
    pub const ALL: [Level; LEVEL_COUNT] = [Level::L0, Level::L1, Level::L2, Level::L3];

    /// Índice estable 0..4 (para arrays y `LEVEL_PERIODS`).
    pub const fn index(self) -> usize {
        match self {
            Level::L0 => 0,
            Level::L1 => 1,
            Level::L2 => 2,
            Level::L3 => 3,
        }
    }

    /// Nombre para logs.
    pub const fn name(self) -> &'static str {
        match self {
            Level::L0 => "L0",
            Level::L1 => "L1",
            Level::L2 => "L2",
            Level::L3 => "L3",
        }
    }

    /// Ticks entre actualizaciones (0 = nunca).
    pub const fn period(self) -> u32 {
        LEVEL_PERIODS[self.index()]
    }

    /// Umbral de **entrada** en bloques.
    pub const fn enter_blocks(self) -> u32 {
        match self {
            Level::L0 => L0_ENTER_BLOCKS,
            Level::L1 => L1_ENTER_BLOCKS,
            Level::L2 => L2_ENTER_BLOCKS,
            Level::L3 => u32::MAX,
        }
    }

    /// Umbral de **salida** en bloques (L3 no tiene: nunca se sale por distancia).
    pub const fn leave_blocks(self) -> u32 {
        match self {
            Level::L0 => L0_LEAVE_BLOCKS,
            Level::L1 => L1_LEAVE_BLOCKS,
            Level::L2 => L2_LEAVE_BLOCKS,
            Level::L3 => u32::MAX,
        }
    }

    /// Umbral de entrada al cuadrado, en punto fijo² (lo que compara [`Level::next`]).
    pub const fn enter_sq(self) -> i128 {
        blocks_sq(self.enter_blocks())
    }

    /// Umbral de salida al cuadrado, en punto fijo².
    pub const fn leave_sq(self) -> i128 {
        blocks_sq(self.leave_blocks())
    }

    /// El nivel inmediatamente más activo (L3 → L2 → L1 → L0).
    pub const fn better(self) -> Level {
        match self {
            Level::L0 => Level::L0,
            Level::L1 => Level::L0,
            Level::L2 => Level::L1,
            Level::L3 => Level::L2,
        }
    }

    /// El nivel inmediatamente menos activo (L0 → L1 → L2 → L3).
    pub const fn worse(self) -> Level {
        match self {
            Level::L0 => Level::L1,
            Level::L1 => Level::L2,
            Level::L2 => Level::L3,
            Level::L3 => Level::L3,
        }
    }

    /// Nivel siguiente con **histéresis**, dada la distancia² horizontal a la ancla más
    /// cercana (`None` = no hay anclas ⇒ L3).
    ///
    /// La regla es asimétrica a propósito. Para **acercarse** hace falta cruzar el umbral
    /// de entrada del nivel superior (48/128/512). Para **alejarse** hace falta cruzar el
    /// umbral de salida del nivel actual (56/144/544). Así una entidad que pasea dentro de
    /// la banda (p. ej. entre 48 y 56) se queda donde estaba en vez de oscilar.
    ///
    /// Los dos bucles no pueden pelearse: si se aleja no cumple la condición de entrada del
    /// nivel superior (la salida es mayor que esa entrada), y si se acerca no cumple la de
    /// salida del nivel actual.
    pub fn next(current: Level, distance_sq: Option<i128>) -> Level {
        let Some(distance_sq) = distance_sq else {
            return Level::L3;
        };
        let mut level = current;
        // Se aleja: baja solo si pasa el umbral de salida del nivel en el que está.
        while level != Level::L3 && distance_sq > level.leave_sq() {
            level = level.worse();
        }
        // Se acerca: sube solo si entra en el umbral de entrada del nivel superior.
        while level != Level::L0 && distance_sq <= level.better().enter_sq() {
            level = level.better();
        }
        level
    }
}

/// `bloques² · 256²` en `i128`: el umbral en las mismas unidades que la distancia.
const fn blocks_sq(blocks: u32) -> i128 {
    let fixed = blocks as i128 * FIXED_ONE as i128;
    fixed * fixed
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Distancia² de N bloques en punto fijo.
    fn distance_sq(blocks: u32) -> i128 {
        blocks_sq(blocks)
    }

    #[test]
    fn las_constantes_estan_en_orden_y_las_documenta_la_spec() {
        // Son constantes de compilación: se comprueban en bloques const (clippy exige que
        // estas aserciones no se evalúen en tiempo de ejecución).
        const {
            assert!(L0_ENTER_BLOCKS < L0_LEAVE_BLOCKS);
            assert!(L0_LEAVE_BLOCKS < L1_ENTER_BLOCKS);
            assert!(L1_ENTER_BLOCKS < L1_LEAVE_BLOCKS);
            assert!(L1_LEAVE_BLOCKS < L2_ENTER_BLOCKS);
            assert!(L2_ENTER_BLOCKS < L2_LEAVE_BLOCKS);
            assert!(
                LEVEL_PERIODS[0] == 1
                    && LEVEL_PERIODS[1] == 4
                    && LEVEL_PERIODS[2] == 20
                    && LEVEL_PERIODS[3] == 0
            );
            assert!(RELEVEL_PERIOD == 20);
        }
        // Indexar y periodos coinciden.
        for (index, level) in Level::ALL.iter().enumerate() {
            assert_eq!(level.index(), index);
            assert_eq!(level.period(), LEVEL_PERIODS[index]);
            assert!(!level.name().is_empty());
        }
    }

    #[test]
    fn sin_anclas_todo_duerme() {
        assert_eq!(Level::next(Level::L0, None), Level::L3);
        assert_eq!(Level::next(Level::L2, None), Level::L3);
        assert_eq!(Level::next(Level::L3, None), Level::L3);
    }

    #[test]
    fn entrar_exige_el_umbral_de_entrada() {
        assert_eq!(Level::next(Level::L1, Some(distance_sq(48))), Level::L0);
        assert_eq!(Level::next(Level::L1, Some(distance_sq(49))), Level::L1);
        assert_eq!(Level::next(Level::L2, Some(distance_sq(128))), Level::L1);
        assert_eq!(Level::next(Level::L2, Some(distance_sq(129))), Level::L2);
        assert_eq!(Level::next(Level::L3, Some(distance_sq(512))), Level::L2);
        assert_eq!(Level::next(Level::L3, Some(distance_sq(513))), Level::L3);
    }

    #[test]
    fn salir_exige_el_umbral_de_salida() {
        assert_eq!(Level::next(Level::L0, Some(distance_sq(55))), Level::L0);
        assert_eq!(Level::next(Level::L0, Some(distance_sq(56))), Level::L0);
        assert_eq!(Level::next(Level::L0, Some(distance_sq(57))), Level::L1);
        assert_eq!(Level::next(Level::L1, Some(distance_sq(144))), Level::L1);
        assert_eq!(Level::next(Level::L1, Some(distance_sq(145))), Level::L2);
        assert_eq!(Level::next(Level::L2, Some(distance_sq(544))), Level::L2);
        assert_eq!(Level::next(Level::L2, Some(distance_sq(545))), Level::L3);
    }

    /// La banda (48..=56) no hace cambiar de nivel a quien ya está en L0.
    #[test]
    fn la_banda_de_histeresis_no_oscila() {
        for blocks in [48u32, 50, 52, 54, 56] {
            assert_eq!(
                Level::next(Level::L0, Some(distance_sq(blocks))),
                Level::L0,
                "{blocks} bloques"
            );
        }
        // Desde L1, la misma banda queda fuera (para volver a L0 hay que bajar de 48).
        for blocks in [49u32, 52, 56] {
            assert_eq!(
                Level::next(Level::L1, Some(distance_sq(blocks))),
                Level::L1,
                "{blocks} bloques"
            );
        }
    }

    /// Un salto grande se resuelve de una vez (no hace falta pasar por todos los niveles).
    #[test]
    fn un_salto_grande_cambia_varios_niveles_a_la_vez() {
        assert_eq!(Level::next(Level::L0, Some(distance_sq(600))), Level::L3);
        assert_eq!(Level::next(Level::L3, Some(distance_sq(10))), Level::L0);
        // 200 bloques es banda L2 (128..512): despierta en L2, no en L1.
        assert_eq!(Level::next(Level::L3, Some(distance_sq(200))), Level::L2);
        assert_eq!(Level::next(Level::L3, Some(distance_sq(100))), Level::L1);
    }

    /// La transición entre niveles vecinos nunca deja un estado inestable.
    #[test]
    fn la_funcion_es_idempotente() {
        for level in Level::ALL {
            for blocks in [0u32, 40, 48, 56, 57, 128, 144, 200, 512, 544, 600] {
                let first = Level::next(level, Some(distance_sq(blocks)));
                let second = Level::next(first, Some(distance_sq(blocks)));
                assert_eq!(first, second, "{level:?} a {blocks} bloques");
            }
        }
    }
}
