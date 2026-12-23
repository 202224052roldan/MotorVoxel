//! Capa de hidrografía opcional (F13-P7): el gancho del **drenaje (D8 de ADR-001)**.
//!
//! F13 **no** implementa la hidrología: no hay priority-flood, ni D8, ni acumulación, ni
//! caudal. Lo que deja es el **punto de aplicación** y el contrato entre el generador y una
//! capa externa que F9 construirá sobre el grafo horneado (spec-agua-y-clima §3.3), y lo
//! verifica con un sustituto determinista.
//!
//! * [HydroLayer] es la capa: una función pura `(x, z) -> Option<RiverSample>` más una
//!   **identidad** que entra en `gen_version` (spec-agua §3.4: un mundo no puede
//!   regenerarse distinto en silencio).
//! * [RiverSample] describe el cauce de esa columna: cota del fondo y de la lámina de agua.
//! * [ChannelStub] es el sustituto de **pruebas y demostración**: un canal en V que
//!   serpentea siguiendo el relieve del mundo, con aritmética entera y el DEM de
//!   [super::surface_height].
//!
//! Reglas que no se rompen:
//!
//! * **Función pura** de `(x, z)`: la capa no ve el plan, ni el chunk, ni secciones ya
//!   generadas (spec-agua §3.4, «el tallado nunca depende del vecino»). Por eso los dos
//!   lados de un borde de sección evalúan lo mismo y no hay costura.
//! * **`Send + Sync`**: la generación corre en los workers de `vx-jobs`; la capa se
//!   comparte por referencia y no tiene estado mutable.
//! * La **geometría** del cauce va en enteros (cotas en bloques): nada de `f32` acumulado
//!   en una decisión que tiene que coincidir entre plataformas (AGENTS §9).

use super::vertical::{MAX_TERRAIN, MIN_TERRAIN};

pub mod cache;
pub mod grid;
pub mod network;

pub use cache::{
    BakeCancelled, BakeError, BakeProgress, BakeStage, CacheBakeOutcome, CacheSource,
    RiverBakeHandle, RiverCacheError, RiverCacheHeader,
};
pub use network::RiverNetwork;

/// Identidad estable de una capa de hidrografía.
///
/// Entra en la versión de generación ([crate::world::gen_version_with_hydro]) para que dos
/// capas distintas no compartan la misma clave de mundo. El valor **0 está reservado** para
/// «sin capa»; el resto lo asigna cada capa.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct HydroId(u8);

impl HydroId {
    /// Sin capa (reservado).
    pub const NONE: HydroId = HydroId(0);

    /// Identidad de una capa a partir de su número (1..=255).
    pub const fn new(value: u8) -> Self {
        Self(value)
    }

    /// Número de la identidad.
    pub const fn value(self) -> u8 {
        self.0
    }
}

/// Las **ocho vecinas** en el orden de los índices de flujo D8 (E, SE, S, SO, O, NO, N, NE).
pub const D8_NEIGHBORS: [(i32, i32); 8] = [
    (1, 0),
    (1, 1),
    (0, 1),
    (-1, 1),
    (-1, 0),
    (-1, -1),
    (0, -1),
    (1, -1),
];

/// Índice D8 (0..=7) del vecino al que apunta un desplazamiento `(dx, dz)`.
///
/// Es el criterio de dirección de ADR-001 §2.1 **sin** pendientes: la capa ya trae decidida
/// su dirección de flujo y aquí solo se cuantiza a una de las ocho vecinas. La comparación
/// es **angular**: la proyección sobre una recta pesa 7 y sobre una diagonal 5 (≈ 1/√2),
/// que es lo mismo que normalizar por la longitud del paso. En un empate gana la de menor
/// índice, así que el resultado no depende del orden de ninguna colección; un vector nulo
/// devuelve la primera (este).
pub fn d8_of(dx: i32, dz: i32) -> u8 {
    let mut best = 0u8;
    let mut best_score = i32::MIN;
    for (index, &(ex, ez)) in D8_NEIGHBORS.iter().enumerate() {
        let weight = if ex != 0 && ez != 0 { 5 } else { 7 };
        let score = (dx * ex + dz * ez) * weight;
        if score > best_score {
            best_score = score;
            best = index as u8;
        }
    }
    best
}

/// Cauce de un río en **una columna** del mundo (F13-P7).
///
/// Todo son cotas enteras en coordenadas de bloque del mundo, así que el generador y el
/// agua de F9 no tienen que interpretar nada: el cauce son los bloques
/// `bed + 1 ..= water` (agua) sobre el bloque `bed` (fondo sólido).
///
/// El generador **normaliza** lo que recibe (ver `ColumnPlan::build_with`): el cauce
/// nunca sube el terreno, el agua siempre queda al menos un bloque por encima del fondo y
/// todo cabe en `[MIN_TERRAIN, MAX_TERRAIN]`. Una capa mal formada no puede inundar el
/// mundo ni dejar agua colgando.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RiverSample {
    /// Cota del **fondo** del cauce: el último bloque sólido bajo el agua.
    pub bed: i32,
    /// Cota de la **lámina de agua** (inclusive): el agua llena `bed + 1 ..= water`.
    ///
    /// Se interpreta como la altura del agua de la columna (el `H(s)` de spec-agua §3.4).
    /// Que sea **monótona aguas abajo** es responsabilidad de la capa, no del generador: el
    /// sustituto de pruebas sigue al DEM y no lo garantiza.
    pub water: i32,
    /// Identidad estable del cauce (qué río de la red es). F9 la necesita para el estado
    /// del agua (dirección de flujo, ADR-001 §2.1); P7 la transporta sin escribirla en el id.
    pub river: u32,
    /// Dirección de flujo como índice D8 (0..=7, ver [D8_NEIGHBORS]): la corriente y el
    /// sonido de F9 irán en esta dirección. P7 no la escribe en el id: en F9 viajará en el
    /// estado del bloque de agua.
    pub flow: u8,
}

/// Todo lo que la capa de hidrografía dice de una columna `(x, z)`, en una sola consulta.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HydroColumn {
    /// La capa no altera ni restringe esta columna.
    None,
    /// Columna perteneciente al cauce del río.
    Channel(RiverSample),
    /// Columna fuera del cauce dentro del talud de orilla (`cap`) o como caballón (`levee`).
    Bank {
        /// Cota máxima del talud seco, si la capa lo limita.
        cap: Option<i32>,
        /// Cota mínima del caballón protector respecto a vecinas de cauce, si las hay.
        levee: Option<i32>,
    },
}

/// Capa de hidrografía que el generador puede aplicar al mundo de producto.
///
/// La implementa F9 (con el grafo D8 horneado) y [ChannelStub] (pruebas y demostración).
/// Es una función **pura** de `(x, z)`: si dependiera de otra columna generada,
/// aparecerían costuras en los bordes de sección (spec-agua §3.4).
pub trait HydroLayer: Send + Sync {
    /// Identidad de la capa; entra en `gen_version` (ver
    /// [crate::world::gen_version_with_hydro]).
    fn id(&self) -> HydroId;

    /// Cauce en la columna `(x, z)`, o `None` si no pasa ningún río por ella.
    fn river_at(&self, x: i32, z: i32) -> Option<RiverSample>;

    /// Cota común de una cuenca nativa, identificada por su celda de generación.
    /// Por defecto la hidrografía no modifica los lagos del relieve.
    fn lake_level(&self, _cell: [i32; 2], natural: i32) -> i32 {
        natural
    }

    /// Cota máxima del terreno en una columna de orilla (talud seco), o `None` si la capa no la limita.
    fn bank_at(&self, _x: i32, _z: i32) -> Option<i32> {
        None
    }

    /// Cota MÍNIMA del terreno de una columna que no es cauce pero es vecina (4-conexa) de una
    /// columna de cauce: la mayor lámina de agua de sus vecinas de cauce. `None` si no es vecina.
    fn levee_at(&self, _x: i32, _z: i32) -> Option<i32> {
        None
    }

    /// Resuelve cauce, talud y caballón de una columna `(x, z)` en una sola consulta.
    fn column_at(&self, x: i32, z: i32) -> HydroColumn {
        if let Some(sample) = self.river_at(x, z) {
            return HydroColumn::Channel(sample);
        }
        let cap = self.bank_at(x, z);
        let levee = self.levee_at(x, z);
        if cap.is_none() && levee.is_none() {
            HydroColumn::None
        } else {
            HydroColumn::Bank { cap, levee }
        }
    }
}

/// Identidad de [ChannelStub] dentro del espacio de `gen_version`.
pub const STUB_ID: HydroId = HydroId::new(1);
/// Identidad del río del canal de pruebas (un solo cauce).
pub const STUB_RIVER: u32 = 1;

/// Longitud de onda del meandro del canal de pruebas, en bloques de Z.
pub const MEANDER_WAVELENGTH: i32 = 384;
/// Amplitud del meandro del canal de pruebas, en bloques de X (`±`).
pub const MEANDER_AMPLITUDE: i32 = 96;
/// Semiancho del cauce: el canal ocupa `2 * HALF_WIDTH + 1` columnas.
pub const HALF_WIDTH: i32 = 3;
/// Profundidad del cauce en el eje, en bloques (el borde tiene la cuarta parte).
pub const DEPTH_CENTER: i32 = 8;

/// Coordenada X del eje del canal a una altura Z.
///
/// Onda triangular con aritmética **entera**: sube de 0 a [MEANDER_AMPLITUDE] y baja a 0 en
/// media longitud de onda, y la siguiente media onda la hace negativa. No usa seno ni
/// `f32` (determinismo entre plataformas) y su pendiente es de un bloque por bloque como
/// mucho, así que el cauce es continuo entre columnas vecinas.
pub fn axis_x(z: i32) -> i32 {
    let period = 2 * MEANDER_WAVELENGTH;
    let p = z.rem_euclid(period);
    let half = p.rem_euclid(MEANDER_WAVELENGTH);
    let t = if half * 2 <= MEANDER_WAVELENGTH {
        half
    } else {
        MEANDER_WAVELENGTH - half
    };
    let v = t * MEANDER_AMPLITUDE / (MEANDER_WAVELENGTH / 2);
    if p < MEANDER_WAVELENGTH {
        v
    } else {
        -v
    }
}

/// Capa de hidrografía **solo para pruebas y demostración**: un canal en V que serpentea.
///
/// No es una capa de juego. Existe para verificar el gancho de F13-P7 sin hidrología: el
/// cauce sigue la curva [axis_x] (aritmética entera) y su lámina de agua es el DEM del
/// mundo ([super::surface_height]) menos un bloque, con la misma cota en toda la sección
/// transversal (el `H(s)` de spec-agua §3.4, que es función del arco y no del chunk). El
/// fondo baja hasta [DEPTH_CENTER] bloques en el eje y la cuarta parte en el borde.
///
/// Coste: solo consulta el DEM dentro del cauce (7 de cada 46 columnas del plan), que es lo
/// que mantiene el sobrecoste por debajo del 30 % (+9…+13 % medido por columna completa).
pub struct ChannelStub {
    seed: u32,
}

impl ChannelStub {
    /// Canal de prueba para un mundo con esta semilla.
    pub const fn new(seed: u32) -> Self {
        Self { seed }
    }

    /// Semilla del mundo cuyo DEM sigue el canal.
    pub const fn seed(&self) -> u32 {
        self.seed
    }
}

impl HydroLayer for ChannelStub {
    fn id(&self) -> HydroId {
        STUB_ID
    }

    fn river_at(&self, x: i32, z: i32) -> Option<RiverSample> {
        let axis = axis_x(z);
        let distance = (x - axis).abs();
        if distance > HALF_WIDTH {
            return None;
        }
        // La lámina es la del **eje**: una cota por sección transversal, como el H(s) de la
        // spec. Se consulta el DEM solo dentro del cauce (rechazo barato primero).
        let surface =
            super::surface_height(crate::gen::WorldKind::VerticalBiomes, axis, z, self.seed);
        // Cotas ya normalizadas al rango del mundo: el generador las vuelve a acotar (una
        // capa no puede inundar el mundo), pero el sustituto entrega siempre un cauce legal.
        let water = (surface - 1).clamp(MIN_TERRAIN + 1, MAX_TERRAIN);
        // Perfil en V: profundidad 8 en el eje, 6, 4 y 2 en los bordes.
        let depth = 2 * (HALF_WIDTH + 1 - distance);
        let bed = (water - depth).clamp(MIN_TERRAIN, water - 1);
        Some(RiverSample {
            bed,
            water,
            river: STUB_RIVER,
            flow: d8_of(axis_x(z + 1) - axis, 1),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn el_meandro_es_continuo_y_acotado() {
        let origin = i32::MIN / 4;
        let mut previous = axis_x(origin);
        for z in origin + 1..origin + 4096 {
            let axis = axis_x(z);
            assert!(
                (axis - previous).abs() <= 1,
                "salto de eje en z={z}: {previous} -> {axis}"
            );
            assert!(axis.abs() <= MEANDER_AMPLITUDE);
            previous = axis;
        }
    }

    #[test]
    fn el_indice_d8_prefiere_las_direcciones_rectas() {
        assert_eq!(d8_of(0, 1), 2, "sur");
        assert_eq!(d8_of(1, 0), 0, "este");
        assert_eq!(d8_of(0, -1), 6, "norte");
        assert_eq!(d8_of(-1, 0), 4, "oeste");
        assert_eq!(d8_of(1, 1), 1, "sureste");
        assert_eq!(d8_of(-1, -1), 5, "noroeste");
        assert_eq!(d8_of(-1, 1), 3, "suroeste");
        assert_eq!(d8_of(1, -1), 7, "noreste");
        // La comparación es angular: un vector casi recto cae en la recta, no en la
        // diagonal (que tiene más proyección pero está a 45°).
        assert_eq!(d8_of(1, 6), 2);
        assert_eq!(d8_of(1, 3), 2);
        assert_eq!(d8_of(2, 3), 1);
        assert_eq!(d8_of(3, 1), 0);
    }

    #[test]
    fn el_canal_solo_existe_dentro_del_cauce_y_el_agua_cubre_el_fondo() {
        let stub = ChannelStub::new(20261027);
        assert_eq!(stub.id(), STUB_ID);
        let mut dentro = 0usize;
        for z in -512..512 {
            let axis = axis_x(z);
            for x in axis - HALF_WIDTH - 4..=axis + HALF_WIDTH + 4 {
                match stub.river_at(x, z) {
                    Some(sample) => {
                        dentro += 1;
                        assert!(sample.water > sample.bed);
                        assert!(sample.bed >= crate::gen::vertical::MIN_Y);
                        assert_eq!(sample.river, STUB_RIVER);
                        assert!(sample.flow < 8);
                    }
                    None => assert!(
                        (x - axis).abs() > HALF_WIDTH,
                        "fuera del cauce en ({x},{z})"
                    ),
                }
            }
        }
        assert!(dentro > 0, "el canal de prueba no tiene cauce");
    }
}
