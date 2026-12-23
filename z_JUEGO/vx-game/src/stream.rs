//! Streaming de terreno: decide qué columnas deben existir alrededor del jugador,
//! encola trabajo en el pool y sube los resultados a la GPU.
//!
//! Reglas de diseño:
//! * El hilo principal es el ÚNICO dueño del mapa. Los workers reciben Arc<Section> ya resueltos.
//! * Un trabajo de meshing solo se lanza cuando están las 7 secciones (centro + 6 vecinas):
//!   así no aparecen paredes internas en los bordes del mundo cargado.
//! * Al cargar una columna se marcan como "sucias" las secciones de las 4 columnas vecinas,
//!   porque su borde cambia. Es el coste real del streaming y hay que medirlo.
//! * Al alejarse, las columnas fuera de radio+1 se descargan (memoria y buffers de GPU).
//! * La vigencia de una petición la identifica una secuencia monótona por `Streamer`, no un
//!   contador que se reinicia por columna: al salir y volver a pedir la misma columna la
//!   identidad es nueva, así un resultado tardío de la vida anterior no puede pasar por
//!   vigente (ABA).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use vx_core::block_light::EmissionTable;
// Mapas por coordenada con hasher entero (ver `vx_core::fasthash`): se consultan miles de
// veces por frame y nunca se decide nada por su orden de iteración.
use vx_core::fasthash::{FastMap as HashMap, FastSet as HashSet};
use vx_core::gen::WorldKind;
use vx_core::light::{LightSection, LightStore};
use vx_core::sim::schedule::{column_of_fixed, Anchor, AnchorKind};
use vx_core::tex::TileMap;
use vx_core::Section;
#[cfg(test)]
use vx_jobs::COLUMN_HEIGHT;
use vx_jobs::{
    AoMode, BuiltMesh, BuiltOrigin, BuiltVertices, Coord2, Coord3, FailTag, Job, JobKind,
    JobResult, JobSystem, JobTally, LitWork, SkyWork, Slots,
};
use vx_mesh::foliage::build_buffers_vegetated;
use vx_render::lit_vertex::{LitVertex, VertexLight};
use vx_render::{MeshVertex, RenderBackend, SectionKey};

type SectionWithNeighbors = (Arc<Section>, [Option<Arc<Section>>; 6]);
mod behavior;
mod blocks;
mod bodies;
pub(crate) use bodies::BodyCommand;
mod boxels;
mod degrade;
mod edit_log;
mod farm;
mod horizon;
mod light;
mod macro_ring;
mod mat;
mod occlusion;
#[cfg(test)]
mod p3_tests;
mod profiles;
pub(crate) use profiles::ProfileName;
mod rabbits;
mod relight;
mod remesh;
mod save;
mod sim;
mod simulation;
mod trivial;
mod view;
mod water;
pub(crate) mod weather;
mod wildlife;
pub(crate) use wildlife::WILD;

pub use macro_ring::MacroRingsMode;
pub use relight::RelightStats;

/// Estado del anillo exterior sin AO para el informe periódico (`[lod]`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LodAoStats {
    /// Radio configurado (`--far-no-ao-radius N`), o `None` si el anillo está desactivado.
    pub radius: Option<u32>,
    /// Secciones residentes subidas con AO completo ([`AoMode::Full`]).
    pub sections_full: usize,
    /// Secciones residentes subidas con AO plano ([`AoMode::Flat`]).
    pub sections_flat: usize,
    /// Remallados acumulados disparados al cruzar el borde del anillo.
    pub mode_remeshes: u64,
}

pub struct StreamStats {
    pub columns: usize,
    pub sections: usize,
    pub sections_meshed: u64,
    pub columns_loaded: u64,
    pub columns_unloaded: u64,
    pub jobs_done: u64,
    pub busy_us: u64,
    pub pending: usize,
    /// Columnas de cielo propagadas (F7-P4; 0 en la ruta legacy).
    pub light_columns: u64,
    /// Secciones de luz efectivamente insertadas o reemplazadas en el almacén.
    pub light_sections: u64,
    /// F13-P4: secciones de **volumen** propagadas (núcleo + halos), acumuladas. Mide el
    /// trabajo de luz real: con bandas incrementales crece mucho menos al subir y bajar.
    pub light_volume_sections: u64,
    /// Suma acumulada de celdas con luz de bloque en las columnas aceptadas (F7-P5).
    /// Es un contador de trabajo realizado, no de residentes: sirve para ver en el log que
    /// las fuentes propagan y que al retirarlas el recálculo vuelve a dar cero.
    pub block_lit_cells: u64,
    /// Suma acumulada de celdas emisoras vistas en las columnas aceptadas.
    pub block_emitters: u64,
    /// F13-P8a: secciones resueltas como **trivialmente vacías**: no se despachó trabajo de
    /// malla para ellas porque no pueden producir geometría. Es trabajo que antes costaba
    /// lo mismo que una malla real (preparar el trabajo, mallar nada y subir vacío).
    pub sections_trivial: u64,
    /// F13-P8a: de las anteriores, las de interior macizo (el resto son aire/agua sin
    /// caras). Es el desglose del tipo, no un total.
    pub sections_trivial_solid: u64,
    /// Reordenaciones de la cola de malla por cambio de la vista (sin mover el centro).
    pub view_reorders: u64,
    /// La más cara de esas reordenaciones, en microsegundos.
    pub view_reorder_us_max: u64,
}

/// Bloque seleccionado por un rayo desde la cámara (F4-P9).
///
/// Lo produce [`Streamer::select_block`]: la sección cargada que lo contiene, su id, la
/// coordenada de mundo del vóxel y la cara por la que entra el rayo en el orden del mesher.
/// Solo se devuelven bloques con geometría (`is_opaque`): el agua no genera caras hoy y no
/// puede tapar el bloque que sí se ve.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BlockHit {
    /// Sección cargada que contiene el bloque.
    // P-45 (recarga F6 diferida en vx-game): estos campos quedan para las pruebas de `p9_tests`.
    #[allow(dead_code)]
    pub section: SectionKey,
    /// Id de bloque (siempre con geometría: `is_opaque(block)`).
    #[allow(dead_code)]
    pub block: vx_core::BlockId,
    /// Coordenada de mundo del vóxel golpeado.
    pub voxel: [i32; 3],
    /// Normal de la cara de entrada (0..5, orden del mesher).
    pub normal: u8,
}

/// Tope duro de cruces de plano por consulta (unos 1,2 M de bloques en diagonal).
///
/// Ninguna distancia del streaming se acerca (radio + 3 columnas son ~700 cruces en
/// diagonal). Existe para que un `max_distance` absurdo no convierta la consulta en un
/// bucle de millones de iteraciones: por encima se devuelve `None`.
const MAX_CROSSINGS: usize = 1 << 21;

/// Semi-ancho por defecto de la ventana vertical (M = 5 secciones, 160 bloques).
const DEFAULT_MESH_HALF: i32 = 2;

/// F13-P8b: candidatos de malla que se examinan por frame **además** de los que se
/// despachan. Acota el coste de planificar aunque lo primero de la cola no se pueda
/// despachar (por ejemplo, si todavía espera la luz de una vecina).
const MESH_SCAN_SLACK: usize = 32;

/// F13-P8b: contadores de planificación. Solo existen en las pruebas: demuestran que el
/// coste por frame de decidir qué despachar no depende del tamaño de las colas.
#[cfg(test)]
#[derive(Default)]
struct ScheduleProbe {
    /// Veces que se evalúa `is_mesh_ready`.
    mesh_ready_evals: std::cell::Cell<u64>,
    /// Veces que se evalúa `light_column_loaded`.
    light_loaded_evals: std::cell::Cell<u64>,
    /// Trabajos de malla preparados (`lit_job` y equivalentes).
    lit_job_calls: std::cell::Cell<u64>,
    /// Entradas de luz preparadas (`sky_source`).
    sky_source_calls: std::cell::Cell<u64>,
    /// Candidatos de malla examinados por el bucle de despacho.
    mesh_examined: std::cell::Cell<u64>,
    /// Reordenaciones de la cola de malla y de la de luz.
    mesh_rebuilds: std::cell::Cell<u64>,
    light_rebuilds: std::cell::Cell<u64>,
    /// Reordenaciones por cambio de la dirección de vista.
    view_reorders: std::cell::Cell<u64>,
    /// P5.0: frame lógico de las pruebas. Lo incrementa `update` al empezar; el reloj de
    /// pared no entra (el estado determinista no lo lee).
    frame: std::cell::Cell<u64>,
    /// P5.0: cada despacho de malla con el frame en que ocurrió. Sirve para contar dobles
    /// despachos de la misma sección en un frame y la latencia hasta la subida.
    dispatch_log: std::cell::RefCell<Vec<(u64, [i32; 3])>>,
    /// P5.0: propagaciones de cielo despachadas (una por columna encolada que se prepara).
    light_dispatched: std::cell::Cell<u64>,
    /// F8-P5.4: selección común, incluida agua y resolución trivial.
    remesh_log: std::cell::RefCell<Vec<(u64, Coord3, usize)>>,
}

/// Suma uno a un contador de pruebas (no existe fuera de `cfg(test)`).
#[cfg(test)]
fn bump(counter: &std::cell::Cell<u64>) {
    counter.set(counter.get() + 1);
}

/// F13-P8b: resultado de intentar convertir una sección en trabajo de malla.
enum MeshAttempt {
    /// Trabajo enviado al pool: la sección sale de la cola.
    Started,
    /// Falta algo (una vecina, su luz): la sección pasa a `mesh_waiting` hasta que cambie.
    Waiting,
    /// El pool no lo aceptó en este instante: se reintenta en el siguiente frame.
    Full,
}

/// F8-P3: radio máximo de un ancla de máquina, en columnas.
///
/// Un radio `r` implica un disco de generación de `(r + 2)² · π` columnas: 64 columnas ya
/// son ~14 000 columnas, mucho más que el anillo entero del jugador. El tope evita radios
/// absurdos en la API pública (`add_anchor` los rechaza) y que `r + 2` desborde `i32`.
pub const MAX_ANCHOR_RADIUS_COLS: u32 = 64;

/// F8-P3: ancla de **máquina** vista por el streamer (columnas, no punto fijo).
///
/// El ancla del jugador es la cámara; las de máquina son las que mantienen su zona cargada
/// aunque la cámara se aleje (ADR-003 §3). El radio va en columnas y el objetivo de cada una
/// es su disco `radio + 2`; se descarga solo fuera de `radio + 3`.
#[derive(Clone, Copy, Debug)]
struct MachineAnchor {
    col: Coord2,
    radius_cols: u32,
    /// El ancla tal cual se registró (punto fijo exacto): es la que viaja al hilo de
    /// simulación, que decide los niveles con la posición y no con la columna.
    #[allow(dead_code)]
    anchor: Anchor,
}

/// F8-P3: estado de la zona de un ancla de máquina (para el log).
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AnchorZoneStats {
    /// Id del ancla.
    pub id: u64,
    /// Columna central.
    pub col: Coord2,
    /// Radio en columnas.
    pub radius_cols: u32,
    /// Columnas de su zona ya cargadas (todas sus secciones).
    pub loaded: usize,
    /// Columnas que pide su zona (disco `radio + 2`).
    pub total: usize,
    /// De las cargadas, las que están en modo **solo datos** (cargadas pero sin malla ni
    /// GPU porque la cámara no las ve).
    pub data_only: usize,
}

pub struct Streamer {
    remesh: remesh::RemeshState,
    blocks: blocks::BlockMirror,
    /// Confirmaciones (secuencia, aceptada) de ediciones del jugador ya resueltas por la
    /// autoridad. El inventario las recoge con `take_confirmed_edits` para aplicar o
    /// descartar su cambio sin duplicar ni perder objetos.
    confirmed_edits: Vec<(u64, bool)>,
    edits: vx_core::boxels::BoxelEdits,
    mesh_revisions: HashMap<Coord3, u64>,
    edit_serial: u64,
    jobs: JobSystem,
    horizon: Option<Box<horizon::HorizonStream>>,
    /// Tabla de capas, inmutable: se comparte con los workers, que convierten las mallas en
    /// vértices de GPU (F5).
    tilemap: Arc<TileMap>,
    /// F5: tiempo máximo por frame para el trabajo de streaming del hilo principal
    /// (despachar generación, luz y mallas, y aplicar resultados). `None` = solo los topes
    /// por cantidad de `update` (el comportamiento de siempre).
    stream_budget: Option<Duration>,
    /// Fin del presupuesto de **despacho** del frame en curso (lo fija `update` al empezar).
    /// F13-P8b: el despacho dispone de una parte del presupuesto y aplicar resultados del
    /// resto, para que recoger resultados no se quede sin tiempo cuando el despacho agota
    /// el suyo (si no se recogen, el cupo no se libera y el despacho se bloquea).
    dispatch_deadline: Option<Instant>,
    /// Fin del presupuesto de **aplicar resultados**: el presupuesto completo del frame.
    apply_deadline: Option<Instant>,
    /// F8-P7: tope de ticks de simulación (`--sim-ticks N`). El drenado de [`Streamer::sim_update`]
    /// corta al llegar a él: si llegan varios frames de golpe (un frame fusionado en el
    /// portátil), drenarlos todos se pasaría de N y el checksum de la corrida dejaría de ser
    /// comparable entre dos corridas.
    tick_limit: Option<u64>,
    loaded: HashMap<Coord3, Arc<Section>>,
    /// F13-P8b: columnas **completas** (todas sus secciones de `sy_min..=sy_max` cargadas).
    ///
    /// `loaded` solo cambia por columna entera: `ColumnGenerated` inserta la columna completa
    /// y la descarga la quita completa. Por eso esta pertenencia responde en O(1) la pregunta
    /// que `light_column_loaded` hacía con 33 búsquedas por columna y por frame.
    loaded_cols: HashSet<Coord2>,
    /// Identidad vigente de cada columna viva (cargada o en vuelo). Se borra al descargar.
    versions: HashMap<Coord2, u64>,
    /// Última identidad de petición emitida. Secuencia por `Streamer` (no por columna):
    /// nunca se reinicia ni se envuelve. Si se agotara (imposible en la práctica) se deja
    /// de encolar generación, en vez de reutilizar una identidad y aceptar datos viejos.
    next_request_id: u64,
    target: HashSet<Coord2>,
    /// F8-P3: anclas de máquina registradas (id → columna y radio), en orden estable por id.
    ///
    /// El objetivo de columnas es la unión del disco de la cámara (`radio + 2`) y de los
    /// discos de estas anclas; una columna solo se descarga si queda fuera del radio de
    /// descarga (`radio + 3`) de **todas**. Sin anclas de máquina el comportamiento es
    /// exactamente el de antes.
    anchors: BTreeMap<u64, MachineAnchor>,
    /// Volumen de las piezas físicas de F11, separado del terreno guardado.
    pub(crate) machine_solids: weather::MachineSolids,
    /// Corredor de las vías. Se puede cruzar a pie pero no construir dentro.
    pub(crate) machine_tracks: HashSet<[i32; 3]>,
    /// F8-P3: el conjunto de anclas cambió; el objetivo y la descarga se recalculan en el
    /// siguiente `refresh_target` aunque la cámara no se haya movido.
    anchors_dirty: bool,
    /// El radio de detalle o la ventana vertical cambiaron en caliente: hay que rehacer el
    /// objetivo aunque la cámara siga en la misma columna.
    target_dirty: bool,
    pending_mesh: HashSet<Coord3>,
    /// F13-P8b: índice de `pending_mesh` por prioridad (distancia² en columnas, desempate
    /// estable por `(x, sy, z)`). Contiene solo lo que se puede despachar ya: falta una
    /// vecina o la luz y está en `mesh_waiting`. La varita se recalcula cuando cambia la
    /// columna central o cuando el índice deja de cuadrar con `pending_mesh`.
    mesh_ready: BTreeSet<(u64, i32, i32, i32)>,
    /// F13-P8b: secciones de `pending_mesh` que aún no se pueden despachar (les falta una
    /// vecina horizontal o su luz). Es la mitad no recorrida de la cola: no cuesta por frame.
    mesh_waiting: HashSet<Coord3>,
    /// F13-P8b: columna central con la que están calculadas las distancias de `mesh_ready`.
    mesh_center: Coord2,
    /// Dirección de vista pedida por el llamador (`set_view_direction`), cuantizada.
    wanted_view: Option<view::ViewHint>,
    /// Vista con la que está ordenada la cola de malla. Solo cambia en `update`, justo antes
    /// de reordenarla, para que las claves de inserción y de borrado cuadren.
    order_view: Option<view::ViewOrder>,
    /// F13-P8b: columnas del objetivo que aún no se han pedido, de cerca a lejos, y cursor.
    /// Se recalcula solo cuando cambia la columna central, no en cada frame.
    missing_cols: Vec<Coord2>,
    missing_at: usize,
    center_col: Coord2,
    radius: i32,
    kind: WorldKind,
    world_key: vx_core::world::WorldKey,
    column_height: i32,
    /// Primera y última sección vertical de una columna (0 y `column_height - 1` salvo en
    /// los mundos verticales, donde empiezan en -8).
    sy_min: i32,
    sy_max: i32,
    /// F13-P3: ¿mundo de rango vertical? Solo entonces se mallan las secciones de una
    /// **ventana** alrededor de la cámara; en el resto la ventana es la columna entera.
    vertical: bool,
    /// Semi-ancho de la ventana de malla, en secciones (M = 2·half + 1).
    mesh_half: i32,
    /// Sección vertical de la cámara (clamp al rango del mundo).
    center_sy: i32,
    /// Intervalo de secciones **residentes** (con malla pedida o subida), `None` hasta el
    /// primer frame. Se descarga con histéresis de una sección sobre la ventana.
    resident: Option<(i32, i32)>,
    /// F13-P4: banda de secciones con luz vigente por columna (solo se rellena en la ruta lit).
    light_band: HashMap<Coord2, (i32, i32)>,
    stats: StreamStats,
    /// P0-3: destino de los resultados recogidos, por familia de trabajo. Lo despachado sale
    /// del pool (`JobSystem::submitted`); aquí solo lo que pasó al recogerlo.
    job_tally: [JobTally; JobKind::COUNT],

    // --- F7-P4: ruta iluminada opt-in ---
    /// Si es false, nada de lo siguiente se ejecuta y el camino legacy queda idéntico.
    lit: bool,
    /// Luz de cielo por sección (solo se asigna en modo lit).
    light: LightStore,
    /// Columnas cuya luz hay que (re)calcular.
    light_pending: BTreeSet<Coord2>,
    /// F13-P8b: índice de `light_pending` por cercanía a la columna central (distancia²,
    /// desempate `(x, z)`). El despacho recorre solo el principio; se recalcula cuando
    /// cambia el centro o cuando el índice deja de cuadrar con `light_pending`.
    light_order: BTreeSet<(u32, i32, i32)>,
    /// Columna central con la que están calculadas las distancias de `light_order`.
    light_center: Coord2,
    /// F13-P4: columnas cuya luz guardada puede estar vieja (cambiaron bloques, formas o
    /// vecinas). Se recalculan enteras; el resto solo extiende su banda cuando la ventana
    /// se mueve.
    light_dirty: BTreeSet<Coord2>,
    /// Columnas con un trabajo de luz en vuelo (evita duplicados).
    light_inflight: BTreeSet<Coord2>,
    /// Secciones con una malla iluminada en vuelo y la identidad de su petición.
    /// Un resultado/fallo solo libera el slot si su `request` coincide.
    mesh_inflight: HashMap<Coord3, u64>,
    /// Siguiente identidad de petición de malla (checked, sin reutilización).
    mesh_serial: u64,
    /// Sección de luz virtual sobre el techo físico del mundo (cielo 15), compartida por
    /// todos los trabajos de la ruta lit. Distingue «fuera del mundo» de «vecino
    /// desconocido»: solo se usa encima de columnas cargadas conocidas. Su canal block es
    /// **0**: cielo conocido 15 no significa luz de bloque 15 (frontera física de P4).
    sky_ceiling: Option<Arc<LightSection>>,
    /// F7-P5: tabla material→nivel de emisión, fija durante la sesión. Vacía o ausente en
    /// las rutas sin emisores; nunca se cambia a mitad de streaming.
    emissions: Option<Arc<EmissionTable>>,
    /// F8-P5.3: celdas editadas cuyo coste de transmisión cambió y cuyo efecto en el cielo
    /// aún no está en `light`. Ordenadas: el despacho y los resultados no dependen de hashes.
    relight_sky: BTreeSet<[i32; 3]>,
    /// F8-P5.3: ídem para el canal block (coste, emisión o emisión por caras).
    relight_block: BTreeSet<[i32; 3]>,
    /// F8-P5.3: ¿hay un trabajo de luz incremental en vuelo? Solo uno a la vez.
    relight_inflight: bool,
    /// F8-P5.3: secciones cuya malla espera a la luz incremental pendiente.
    relight_hold: BTreeSet<Coord3>,
    relight_stats: RelightStats,
    /// F8-P5.3: marcado con frontera y luz incremental en las ediciones (ver
    /// `set_incremental_edits`). Encendido por defecto; apagado vuelve al marcado de antes.
    incremental_edits: bool,
    /// F7-P5: secciones de luz **residentes** con algún nivel de bloque > 0. Es un estado
    /// actual (no acumulado): al retirar la última fuente y recalcular, vuelve a 0. Se
    /// mantiene al insertar/reemplazar/quitar luz sin recorrer el almacén en cada frame.
    light_with_block: usize,
    /// PR 1 (LOD): radio en columnas del anillo con AO completo (`None` = apagado, todo
    /// `Full` byte a byte igual que antes). Más allá de `N + 1` se pide [`AoMode::Flat`] y
    /// se vuelve a [`AoMode::Full`] al entrar en `d <= N`.
    far_no_ao_radius: Option<u32>,
    /// Modo de AO con el que se subió cada sección iluminada residente. Acotado por las
    /// secciones residentes no triviales; se limpia en `forget_remesh` y `resolve_trivial`.
    uploaded_ao: HashMap<Coord3, AoMode>,
    /// Remallados disparados por cambio de modo de AO al cruzar el borde del anillo.
    ao_mode_remeshes: u64,
    /// PR 4 (LOD): anillo intermedio volumétrico (`×2` y `×4`), opt-in (`--lod-volumetric`).
    /// `None` = apagado, sin asignaciones ni coste.
    macro_ring: Option<macro_ring::MacroRingState>,

    /// F13-P8a: secciones resueltas como trivialmente vacías. Estar aquí significa «no
    /// puede producir geometría»; el predicado se reevalúa cuando la sección se reencola.
    trivial: HashSet<Coord3>,
    /// F13-P8a: la regla está activa. Solo las pruebas la apagan, para comparar las mallas
    /// subidas con y sin ella.
    trivial_rule: bool,

    /// F9: agua opt-in (malla aparte y pase transparente, espejo de lo que simula el hilo).
    /// `None` = sin coste.
    water: Option<water::WaterState>,
    /// F8-P6.2: espejo de los cultivos publicados por `vx-sim`, por sección.
    crops: farm::CropMirror,

    /// F8-P3 (cierre): hilo de simulación `vx-sim`, con el agua y/o las entidades. `None` =
    /// no hay hilo y no se paga nada.
    sim: Option<simulation::SimHost>,

    /// F8-P3 (cierre): columnas **cargadas pero sin malla ni GPU** (zonas de ancla de máquina
    /// que la cámara no ve). Sus datos están (la simulación los usa); su malla se pide
    /// cuando la cámara se acerca y se retira cuando se aleja. Vacío sin anclas de máquina,
    /// que es el comportamiento de siempre.
    data_only: HashSet<Coord2>,

    /// ADR-007: volumen de oclusión de las luces móviles. `None` = sin coste.
    occlusion: Option<occlusion::OcclusionState>,

    /// P6b: secciones cuyas formas salieron **solo** del generador (ramas finas) y nadie ha
    /// editado. Se retiran de `edits` al descargar la sección y vuelven al regenerarla; al
    /// editarlas pasan a ser del jugador y se conservan como cualquier edición.
    generated_shapes: HashSet<Coord3>,

    /// F8-P4.3: sin flag no hay hilo, canales, relojes ni conjuntos de guardado.
    save: Option<save::SaveState>,

    /// F8-P4.4: medición pasiva de la materialización de columnas (log `[mat]`).
    mat: mat::MatStats,

    /// F8-P4.6a: sistemas sintéticos con fecha límite por columna para el avance en bloque
    /// al materializar columnas dormidas.
    dormant: BTreeMap<Coord2, vx_core::sim::dormant::FurnaceSystem>,

    /// F8-P4.6a: tick de juego hasta el que ya se sincronizó el avance en bloque de cada
    /// columna en esta sesión.
    ///
    /// `save.loaded_ticks` conserva el `last_tick` leído del disco en la primera importación
    /// (las recargas en la misma sesión no reimportan desde `regions`, y las pruebas de P4.4
    /// consultan `column_last_tick`). Guardar aquí el último tick avanzado evita que una
    /// recarga de la misma columna vuelva a avanzar y recortar desde el `last_tick` viejo.
    /// Cuando llegue la simulación despierta de contenido real (P6), este tick sincronizado
    /// tendrá que avanzar también mientras la columna permanece cargada.
    dormant_synced: BTreeMap<Coord2, u64>,

    /// F8-P4.6b: columnas cuyo sistema dormido cambió o avanzó y debe volcarse al registro
    /// en el próximo checkpoint, descarga o cierre.
    dormant_dirty: BTreeSet<Coord2>,

    /// F8-P4.4: reloj de juego de reserva cuando no hay hilo `vx-sim` (solo para `[mat]`).
    game_clock: mat::GameClock,

    /// F13-P8b: contadores de planificación (solo en las pruebas).
    #[cfg(test)]
    probe: ScheduleProbe,
}

impl Streamer {
    /// Camino legacy: geometría de 8 B y ningún trabajo de luz.
    #[cfg(test)]
    pub fn new(workers: usize, kind: WorldKind, seed: u32, radius: i32) -> Self {
        Self::new_with_hydro(workers, kind, seed, radius, None)
    }

    /// Camino legacy con capa de hidrografía opcional (F9).
    #[cfg(test)]
    pub fn new_with_hydro(
        workers: usize,
        kind: WorldKind,
        seed: u32,
        radius: i32,
        hydro: Option<Arc<dyn vx_core::gen::HydroLayer>>,
    ) -> Self {
        Self::build(workers, kind, seed, radius, false, None, hydro)
    }

    /// Ruta iluminada opt-in (F7-P4): propaga cielo en workers y sube LitVertex de 12 B.
    #[cfg(test)]
    pub fn new_lit(workers: usize, kind: WorldKind, seed: u32, radius: i32) -> Self {
        Self::new_lit_with_hydro(workers, kind, seed, radius, None)
    }

    /// Ruta iluminada opt-in (F7-P4) con capa de hidrografía opcional (F9).
    #[cfg(test)]
    pub fn new_lit_with_hydro(
        workers: usize,
        kind: WorldKind,
        seed: u32,
        radius: i32,
        hydro: Option<Arc<dyn vx_core::gen::HydroLayer>>,
    ) -> Self {
        Self::build(workers, kind, seed, radius, true, None, hydro)
    }

    /// Ruta iluminada con emisores estáticos (F7-P5): además del cielo, propaga el canal
    /// block de la tabla. La tabla se instala aquí y no cambia: no hay estado mutable que
    /// pueda invalidar trabajos a mitad de vuelo por una configuración distinta.
    #[cfg(test)]
    pub fn new_lit_with_emissions(
        workers: usize,
        kind: WorldKind,
        seed: u32,
        radius: i32,
        emissions: EmissionTable,
    ) -> Self {
        Self::new_lit_with_emissions_and_hydro(workers, kind, seed, radius, emissions, None)
    }

    /// Ruta iluminada con emisores estáticos (F7-P5) y capa de hidrografía opcional (F9).
    pub fn new_lit_with_emissions_and_hydro(
        workers: usize,
        kind: WorldKind,
        seed: u32,
        radius: i32,
        emissions: EmissionTable,
        hydro: Option<Arc<dyn vx_core::gen::HydroLayer>>,
    ) -> Self {
        Self::build(
            workers,
            kind,
            seed,
            radius,
            true,
            Some(Arc::new(emissions)),
            hydro,
        )
    }

    fn build(
        workers: usize,
        kind: WorldKind,
        seed: u32,
        radius: i32,
        lit: bool,
        emissions: Option<Arc<EmissionTable>>,
        hydro: Option<Arc<dyn vx_core::gen::HydroLayer>>,
    ) -> Self {
        let tilemap = Arc::new(TileMap::new());
        let world = vx_core::world::WorldSpec::with_hydro(kind, seed, hydro.as_deref()).key();
        Self {
            // F13-P2: el mundo vertical tiene un fondo no minable. En los mundos existentes
            // `unbreakable_floor()` es None y esto es exactamente `Default` (sin coste).
            edits: vx_core::boxels::BoxelEdits::with_floor(kind.unbreakable_floor()),
            remesh: remesh::RemeshState::default(),
            blocks: blocks::BlockMirror::new(world),
            confirmed_edits: Vec::new(),
            mesh_revisions: HashMap::default(),
            edit_serial: 0,
            jobs: JobSystem::with_tilemap_and_hydro(
                workers.max(1),
                kind,
                seed,
                Some(Arc::clone(&tilemap)),
                hydro,
            ),
            tilemap,
            stream_budget: None,
            dispatch_deadline: None,
            apply_deadline: None,
            horizon: None,
            tick_limit: None,
            loaded: HashMap::default(),
            loaded_cols: HashSet::default(),
            versions: HashMap::default(),
            next_request_id: 0,
            target: HashSet::default(),
            anchors: BTreeMap::new(),
            machine_solids: weather::MachineSolids::default(),
            machine_tracks: HashSet::default(),
            anchors_dirty: false,
            target_dirty: false,
            pending_mesh: HashSet::default(),
            mesh_ready: BTreeSet::new(),
            mesh_waiting: HashSet::default(),
            mesh_center: [i32::MIN, i32::MIN],
            wanted_view: None,
            order_view: None,
            missing_cols: Vec::new(),
            missing_at: 0,
            center_col: [i32::MIN, i32::MIN],
            radius: radius.max(1),
            kind,
            world_key: world,
            column_height: kind.sections_high(),
            sy_min: kind.sy_min(),
            sy_max: kind.sy_max(),
            vertical: kind.is_vertical(),
            mesh_half: DEFAULT_MESH_HALF,
            center_sy: i32::MIN,
            resident: None,
            light_band: HashMap::default(),
            job_tally: Default::default(),
            stats: StreamStats {
                columns: 0,
                sections: 0,
                sections_meshed: 0,
                columns_loaded: 0,
                columns_unloaded: 0,
                jobs_done: 0,
                busy_us: 0,
                pending: 0,
                light_columns: 0,
                light_sections: 0,
                light_volume_sections: 0,
                block_lit_cells: 0,
                block_emitters: 0,
                sections_trivial: 0,
                sections_trivial_solid: 0,
                view_reorders: 0,
                view_reorder_us_max: 0,
            },
            lit,
            light: LightStore::new(),
            light_pending: BTreeSet::new(),
            light_order: BTreeSet::new(),
            light_center: [i32::MIN, i32::MIN],
            light_dirty: BTreeSet::new(),
            light_inflight: BTreeSet::new(),
            mesh_inflight: HashMap::default(),
            mesh_serial: 0,
            sky_ceiling: lit.then(|| {
                // 0x0F = cielo 15 en el nibble bajo y bloque 0 en el alto (LightCell).
                // 0x0F: cielo 15 en el nibble bajo, bloque 0 en el alto.
                Arc::new(
                    LightSection::from_bytes(&[0x0F; vx_core::light::LIGHT_BYTES])
                        .expect("payload de luz virtual válido"),
                )
            }),
            emissions: lit.then_some(emissions).flatten(),
            light_with_block: 0,
            far_no_ao_radius: None,
            uploaded_ao: HashMap::default(),
            ao_mode_remeshes: 0,
            macro_ring: None,
            relight_sky: BTreeSet::new(),
            relight_block: BTreeSet::new(),
            relight_inflight: false,
            relight_hold: BTreeSet::new(),
            relight_stats: RelightStats::default(),
            incremental_edits: true,
            trivial: HashSet::default(),
            trivial_rule: true,
            water: None,
            crops: farm::CropMirror::default(),
            sim: None,
            data_only: HashSet::default(),
            occlusion: None,
            generated_shapes: HashSet::default(),
            save: None,
            mat: mat::MatStats::default(),
            dormant: BTreeMap::new(),
            dormant_synced: BTreeMap::new(),
            dormant_dirty: BTreeSet::new(),
            game_clock: mat::GameClock::new(),
            #[cfg(test)]
            probe: ScheduleProbe::default(),
        }
    }

    /// F8-P3: registra un ancla de máquina (posición en punto fijo, radio en columnas).
    ///
    /// El ancla del **jugador** es la cámara y no se registra aquí (devuelve `false`). Las
    /// de tipo `Vehicle` se tratan como un punto fijo: su lógica es F11.
    ///
    /// Insertar un id que ya existe **mueve** esa ancla (el `BTreeMap` sustituye): así se
    /// reutiliza para mover una máquina. Devuelve `false` si el ancla es del jugador o si
    /// el radio no es válido ([MAX_ANCHOR_RADIUS_COLS]): radios mayores no caben en el
    /// presupuesto y harían desbordar el disco en `i32`.
    ///
    /// El objetivo y la descarga se recalculan en el siguiente `update`, aunque la cámara
    /// no se haya movido: basta con marcar el conjunto como cambiado.
    pub fn add_anchor(&mut self, anchor: Anchor) -> bool {
        if anchor.kind == AnchorKind::Player || anchor.radius_cols > MAX_ANCHOR_RADIUS_COLS {
            return false;
        }
        let col = [
            column_of_fixed(anchor.pos[0]),
            column_of_fixed(anchor.pos[2]),
        ];
        // `u64::MAX` es el ancla del jugador en el hilo de simulación.
        if anchor.id == simulation::PLAYER_ANCHOR_ID {
            return false;
        }
        self.anchors.insert(
            anchor.id,
            MachineAnchor {
                col,
                radius_cols: anchor.radius_cols,
                anchor,
            },
        );
        self.anchors_dirty = true;
        self.sim_anchor_upsert(anchor);
        true
    }

    /// F8-P3: quita un ancla de máquina. Devuelve `false` si no estaba.
    ///
    /// F11 la retira al desmontar la pieza. El siguiente ciclo actualiza la descarga.
    pub fn remove_anchor(&mut self, id: u64) -> bool {
        if self.anchors.remove(&id).is_some() {
            self.anchors_dirty = true;
            self.sim_anchor_removed(id);
            true
        } else {
            false
        }
    }

    /// F8-P3: número de anclas de máquina registradas.
    #[allow(dead_code)]
    pub fn anchor_count(&self) -> usize {
        self.anchors.len()
    }

    /// F8-P3: estado de la zona de cada ancla de máquina, en orden de id.
    ///
    /// Para el log: cuántas columnas del disco que pide el ancla (su radio + 2) están
    /// cargadas del todo. Se calcula solo al imprimir, no por frame.
    #[allow(dead_code)]
    pub fn anchor_zones(&self) -> Vec<AnchorZoneStats> {
        let mut zones = Vec::with_capacity(self.anchors.len());
        for (id, anchor) in &self.anchors {
            let r = anchor.radius_cols as i32 + 2;
            let mut total = 0usize;
            let mut loaded = 0usize;
            let mut data_only = 0usize;
            for dz in -r..=r {
                for dx in -r..=r {
                    if dx * dx + dz * dz > r * r {
                        continue;
                    }
                    total += 1;
                    let col = [anchor.col[0] + dx, anchor.col[1] + dz];
                    if self.loaded_cols.contains(&col) {
                        loaded += 1;
                        if self.data_only.contains(&col) {
                            data_only += 1;
                        }
                    }
                }
            }
            zones.push(AnchorZoneStats {
                id: *id,
                col: anchor.col,
                radius_cols: anchor.radius_cols,
                loaded,
                total,
                data_only,
            });
        }
        zones
    }

    /// Ancho de la ventana vertical de malla en secciones (impar, 1..=15). Solo afecta a los
    /// mundos verticales; en el resto la ventana es la columna completa.
    pub fn with_vertical_window(mut self, sections: i32) -> Self {
        self.mesh_half = (sections.clamp(1, 15) - 1) / 2;
        self
    }

    /// Cambia el radio de detalle y la ventana vertical **sin recrear el streamer**.
    ///
    /// El siguiente `update` recalcula el objetivo, descarga lo que quede fuera y ajusta la
    /// ventana residente. Las ediciones, la luz y los guardados ya cargados se conservan.
    pub fn set_radius(&mut self, radius: i32, vertical_sections: i32) {
        let radius = radius.max(1);
        let mesh_half = (vertical_sections.clamp(1, 15) - 1) / 2;
        if self.radius == radius && self.mesh_half == mesh_half {
            return;
        }
        self.radius = radius;
        self.mesh_half = mesh_half;
        self.resident = None;
        self.target_dirty = true;
    }

    /// F13-P8a: apaga la regla de secciones triviales. Solo para las pruebas que comparan
    /// las mallas subidas con y sin ella; el juego no la apaga nunca.
    #[cfg(test)]
    pub(super) fn with_trivial_rule(mut self, enabled: bool) -> Self {
        self.trivial_rule = enabled;
        self
    }

    /// Semi-ancho de la ventana de malla en secciones. `update_window` mantiene
    /// `resident = centro ± mesh_half` (con histéresis de una sección), así que con la
    /// cámara en su sección el corte vertical está a `(mesh_half + offset) · 32` bloques,
    /// `offset ∈ [0, 32)`. La niebla vertical de P8c usa `mesh_half · 32` como inicio.
    #[cfg(test)]
    pub fn mesh_half(&self) -> i32 {
        self.mesh_half
    }

    /// Intervalo de secciones con malla residente (`None` antes del primer `update`).
    pub fn resident_range(&self) -> Option<(i32, i32)> {
        self.resident
    }

    /// Secciones de luz residentes con algún nivel de bloque mayor que 0.
    pub fn light_sections_with_block(&self) -> usize {
        self.light_with_block
    }

    /// Tabla de emisión instalada, si la ruta tiene emisores (para logs y pruebas).
    pub fn emission_table(&self) -> Option<&EmissionTable> {
        self.emissions.as_deref()
    }

    /// Asigna una identidad nueva a una petición de malla. Si el contador se agota, no
    /// se despacha nada (no se reutiliza una identidad viva).
    fn next_mesh_request(&mut self) -> Option<u64> {
        let request = self.mesh_serial.checked_add(1)?;
        self.mesh_serial = request;
        Some(request)
    }

    /// ¿Está activa la ruta iluminada? (para logs y pruebas)
    pub fn is_lit(&self) -> bool {
        self.lit
    }

    /// Clave del mundo de esta sesión (semilla, tipo, ríos y rango vertical).
    pub fn world_key(&self) -> vx_core::world::WorldKey {
        self.blocks.world
    }

    /// Configura el radio del anillo exterior sin partición de AO (`None` = apagado).
    ///
    /// Solo tiene efecto en la ruta iluminada (`--skylight`). Un valor `Some(0)` se normaliza
    /// a `None` porque el radio mínimo válido es 1 columna. Si cambia con secciones ya subidas,
    /// reencola únicamente las residentes cuyo modo deseado dejó de coincidir.
    pub fn set_far_no_ao_radius(&mut self, radius: Option<u32>) {
        let next = radius.filter(|&r| r >= 1);
        if self.far_no_ao_radius == next {
            return;
        }
        self.far_no_ao_radius = next;
        if self.lit {
            self.requeue_ao_mode_changes();
        }
    }

    /// Estadísticas del anillo exterior sin AO para el informe periódico (`[lod]`).
    pub fn lod_ao_stats(&self) -> LodAoStats {
        let mut sections_full = 0usize;
        let mut sections_flat = 0usize;
        for &mode in self.uploaded_ao.values() {
            match mode {
                AoMode::Full => sections_full += 1,
                AoMode::Flat => sections_flat += 1,
            }
        }
        LodAoStats {
            radius: self.far_no_ao_radius,
            sections_full,
            sections_flat,
            mode_remeshes: self.ao_mode_remeshes,
        }
    }

    /// Modo de AO deseado para una sección iluminada según su distancia² en columnas a la
    /// cámara, con histéresis de 1 columna en el borde:
    /// * Sin radio configurado (`None`): siempre [`AoMode::Full`].
    /// * `d <= N`: [`AoMode::Full`].
    /// * `d > N + 1`: [`AoMode::Flat`].
    /// * Banda de histéresis (`N < d <= N + 1`): conserva el modo ya subido (o `Full` si la
    ///   sección aún no se ha subido).
    pub(super) fn desired_ao_mode(&self, coord: Coord3) -> AoMode {
        let Some(radius) = self.far_no_ao_radius else {
            return AoMode::Full;
        };
        let n = u64::from(radius);
        let near_sq = n.saturating_mul(n);
        let far_sq = (n + 1).saturating_mul(n + 1);
        let d2 = u64::from(Self::column_distance([coord[0], coord[2]], self.center_col));
        if d2 <= near_sq {
            AoMode::Full
        } else if d2 > far_sq {
            AoMode::Flat
        } else {
            self.uploaded_ao
                .get(&coord)
                .copied()
                .unwrap_or(AoMode::Full)
        }
    }

    /// Reencola solo las secciones residentes cuya malla subida ya no coincide con el modo
    /// de AO deseado para el centro actual. Se llama solo al cambiar la columna central o al
    /// cambiar el radio configurado (`O(residentes)` únicamente en ese evento).
    fn requeue_ao_mode_changes(&mut self) {
        if !self.lit || self.uploaded_ao.is_empty() {
            return;
        }
        let mut to_requeue = Vec::new();
        for (&coord, &uploaded) in &self.uploaded_ao {
            if !self.in_resident(coord)
                || !self.loaded.contains_key(&coord)
                || self.trivial.contains(&coord)
                || self.data_only.contains(&[coord[0], coord[2]])
            {
                continue;
            }
            if self.desired_ao_mode(coord) != uploaded {
                to_requeue.push(coord);
            }
        }
        // Orden estable (AGENTS.md (determinismo): nunca depender del orden del mapa).
        to_requeue.sort_unstable();
        for coord in to_requeue {
            let already_pending =
                self.pending_mesh.contains(&coord) || self.remesh.again.contains(&coord);
            self.queue_mesh(coord);
            if !already_pending {
                self.ao_mode_remeshes = self.ao_mode_remeshes.saturating_add(1);
            }
        }
    }

    pub fn workers(&self) -> usize {
        self.jobs.workers
    }

    pub fn set_inflight_mult(&self, mult: u64) {
        self.jobs.set_inflight_mult(mult);
    }

    /// F5: resultados que pueden esperar sin recoger además del cupo (ver
    /// [`JobSystem::set_result_slack`]). 0 = el comportamiento de siempre.
    pub fn set_result_slack(&self, slack: u64) {
        self.jobs.set_result_slack(slack);
    }

    /// F5: huecos del cupo reservados para mallas (ver [`JobSystem::set_mesh_reserve`]).
    pub fn set_mesh_reserve(&self, reserve: u64) {
        self.jobs.set_mesh_reserve(reserve);
    }

    /// F5: tiempo máximo por frame para el trabajo de streaming del hilo principal.
    ///
    /// Cada bucle de `update` (generación, luz, mallas y resultados) se detiene cuando el
    /// presupuesto se agota, pero siempre procesa **al menos un** elemento: nada se queda sin
    /// avanzar aunque un frame vaya justo. Lo que no cabe espera al siguiente frame (los
    /// resultados, en el canal, acotados por el margen del pool).
    ///
    /// F13-P8b: el presupuesto se reparte en **dos fases con reloj propio** y el techo por
    /// frame no cambia:
    /// * despacho (luz, generación y mallas) hasta 3/4 del presupuesto, contando desde el
    ///   principio de `update` y sin incluir la preparación de candidatos (que ahora es
    ///   acotada, no un recorrido de la cola);
    /// * aplicar resultados hasta el final del presupuesto. Así el despacho no puede dejar
    ///   sin tiempo a la recogida: si se queda sin recoger, el cupo del pool no se libera y
    ///   el propio despacho se bloquea (era el atasco medido a radio 10).
    pub fn set_stream_budget(&mut self, budget: Option<Duration>) {
        self.stream_budget = budget;
    }

    /// F8-P7: fija la parada por ticks de simulación (`--sim-ticks N`); `None` = sin tope.
    ///
    /// Se aplica al drenado ([Streamer::sim_update]) y no al bucle de frames: si llegan varios
    /// frames juntos, drenarlos todos se pasaría del tick pedido y el checksum dejaría de ser
    /// comparable entre dos corridas.
    pub fn set_tick_limit(&mut self, limit: Option<u64>) {
        self.tick_limit = limit;
    }

    /// ¿Se agotó la parte del presupuesto del frame dedicada a **despachar**?
    ///
    /// F13-P8b: el presupuesto se reparte en dos fases (ver `set_stream_budget`). Los bucles
    /// de despacho (luz, generación y mallas) gastan la primera; aplicar resultados gasta la
    /// segunda, que empieza a contar cuando el despacho termina.
    fn over_budget(&self) -> bool {
        self.dispatch_deadline
            .is_some_and(|deadline| Instant::now() >= deadline)
    }

    /// ¿Se agotó el presupuesto del frame para **aplicar resultados**?
    fn over_apply_budget(&self) -> bool {
        self.apply_deadline
            .is_some_and(|deadline| Instant::now() >= deadline)
    }

    /// Cupo de ejecución del pool (workers × multiplicador), para logs.
    pub fn max_inflight(&self) -> u64 {
        self.jobs.max_inflight()
    }

    pub fn stats(&self) -> &StreamStats {
        &self.stats
    }

    /// P0-3: qué se despachó y qué pasó con ello, por familia de trabajo.
    ///
    /// `stale` y `stale_us` son el trabajo desperdiciado: resultados completos que no
    /// llegaron al mapa ni a la GPU. En estado estable deben ser 0; al volar, no.
    pub fn job_tally(&self, kind: JobKind) -> JobTally {
        JobTally {
            submitted: self.jobs.submitted(kind),
            ..self.job_tally[kind.index()]
        }
    }

    /// Anota el destino de un resultado recogido (lo llama `collect_results`).
    pub(super) fn note_job_outcome(&mut self, kind: JobKind, failed: bool, applied: bool, us: u64) {
        let tally = &mut self.job_tally[kind.index()];
        if failed {
            tally.failed += 1;
        } else if applied {
            tally.applied += 1;
        } else {
            tally.stale += 1;
            tally.stale_us += us;
        }
    }

    pub fn busy_us(&self) -> u64 {
        self.jobs.busy_us()
    }

    /// Tabla de materiales del streamer (lectura).
    #[cfg(test)]
    pub fn tilemap(&self) -> &TileMap {
        &self.tilemap
    }

    /// Bloque bajo el centro de la pantalla: rayo desde la cámara contra lo cargado (F4-P9).
    ///
    /// La distancia máxima es la envolvente cargada (radio + 3 columnas): más allá no hay
    /// datos que consultar. Devuelve el primer bloque **con geometría** (el agua no genera
    /// caras y se atraviesa). Ver [`Streamer::select_block_within`] para el presupuesto de
    /// cruces y las guardas de entradas.
    pub fn select_block(&self, origin: [f32; 3], direction: [f32; 3]) -> Option<BlockHit> {
        let max_distance = ((i64::from(self.radius) + 3) * 32) as f32;
        self.select_block_within(origin, direction, max_distance)
    }

    /// Rayo (DDA) contra las secciones cargadas, con distancia máxima explícita.
    ///
    /// * El rayo se normaliza y avanza de vóxel en vóxel; devuelve el primer bloque **con
    ///   geometría** con la cara por la que entra (orden del mesher), que es la que elige la
    ///   capa a recargar.
    /// * El agua **no** intercepta: hoy no genera geometría (`is_opaque(WATER)` es falso y el
    ///   mesher no emite sus caras), así que el rayo la atraviesa. Si no se saltara, F6
    ///   recargaría una capa invisible por delante del bloque que sí se ve.
    /// * El vóxel de origen no se comprueba: la cámara está en el aire y el rayo empieza a
    ///   mirar lo que hay delante.
    /// * Si el rayo llega a una sección **no cargada**, se detiene y devuelve `None`: más
    ///   allá el mundo es desconocido y devolver un bloque detrás de un hueco sería inventarlo.
    /// * Entradas no finitas, dirección nula, `max_distance` no finito, negativo o tan grande
    ///   que el número de cruces no se puede acotar devuelven `None`: ni pánico ni bucle sin
    ///   cota. Los extremos de `i32` se comprueban con `checked_add`.
    ///
    /// # Presupuesto de cruces (no es la distancia)
    ///
    /// Cada iteración cruza **un** plano de eje. Para una dirección unitaria, el número de
    /// cruces con `t <= max_distance` es como mucho `max_distance * (|dx| + |dy| + |dz|)`;
    /// en una diagonal exacta ese factor es `sqrt(3)`, no 1. Por eso el presupuesto es ese
    /// producto (más 3 de holgura), no `ceil(max_distance) + 2`: con el tope antiguo un rayo
    /// diagonal a 26 bloques se quedaba a mitad de camino (regresión
    /// `el_presupuesto_de_cruces_cubre_la_diagonal_a_26_bloques`).
    pub fn select_block_within(
        &self,
        origin: [f32; 3],
        direction: [f32; 3],
        max_distance: f32,
    ) -> Option<BlockHit> {
        if !self.edits.is_empty() {
            let hit = self.select_shape_within(origin, direction, f64::from(max_distance))?;
            return Some(BlockHit {
                section: SectionKey(hit.voxel.map(|v| v.div_euclid(32))),
                block: hit.block,
                voxel: hit.voxel,
                normal: hit.normal,
            });
        }
        // 1) Entradas: nada de NaN/infinitos y una distancia acotada.
        if !origin.iter().chain(direction.iter()).all(|v| v.is_finite()) {
            return None;
        }
        if !max_distance.is_finite() || max_distance < 0.0 {
            return None;
        }
        let mut dir = [0f64; 3];
        let mut len2 = 0f64;
        for (axis, value) in dir.iter_mut().enumerate() {
            *value = f64::from(direction[axis]);
            len2 += *value * *value;
        }
        if len2 <= 1e-12 {
            return None;
        }
        let len = len2.sqrt();
        for value in &mut dir {
            *value /= len;
        }

        // 2) Presupuesto de cruces: una iteración = un plano de eje cruzado. La suma de
        //    |d_i| vale 1 en un rayo de eje y hasta sqrt(3) en la diagonal exacta; +3 cubre
        //    los cruces iniciales parciales y la iteración que descubre t > límite.
        let limit = f64::from(max_distance);
        let crossings = limit * (dir[0].abs() + dir[1].abs() + dir[2].abs()) + 3.0;
        if !crossings.is_finite() || crossings > MAX_CROSSINGS as f64 {
            return None;
        }
        let max_steps = crossings.ceil() as usize;

        let mut voxel = [0i32; 3];
        let mut step = [0i32; 3];
        let mut t_delta = [f64::INFINITY; 3];
        let mut t_max = [f64::INFINITY; 3];
        for axis in 0..3 {
            let o = f64::from(origin[axis]);
            let cell = o.floor();
            // Rechazar antes del cast: la saturación podría inventar un impacto
            // en una sección extrema cuando el rayo avanza por otro eje.
            if cell < f64::from(i32::MIN) || cell > f64::from(i32::MAX) {
                return None;
            }
            voxel[axis] = cell as i32;
            if dir[axis] > 1e-9 {
                step[axis] = 1;
                t_delta[axis] = 1.0 / dir[axis];
                t_max[axis] = (f64::from(voxel[axis]) + 1.0 - o) * t_delta[axis];
            } else if dir[axis] < -1e-9 {
                step[axis] = -1;
                t_delta[axis] = -1.0 / dir[axis];
                t_max[axis] = (o - f64::from(voxel[axis])) * t_delta[axis];
            }
        }

        for _ in 0..max_steps {
            let axis = if t_max[0] <= t_max[1] && t_max[0] <= t_max[2] {
                0
            } else if t_max[1] <= t_max[2] {
                1
            } else {
                2
            };
            if !t_max[axis].is_finite() || t_max[axis] > limit {
                return None;
            }
            // Extremos de i32: un rayo que sale del espacio de coordenadas no se inventa.
            voxel[axis] = voxel[axis].checked_add(step[axis])?;
            t_max[axis] += t_delta[axis];
            let normal = match (axis, step[axis]) {
                (0, 1) => vx_core::tex::FACE_NEG_X,
                (0, _) => vx_core::tex::FACE_POS_X,
                (1, 1) => vx_core::tex::FACE_NEG_Y,
                (1, _) => vx_core::tex::FACE_POS_Y,
                (2, 1) => vx_core::tex::FACE_NEG_Z,
                _ => vx_core::tex::FACE_POS_Z,
            };
            let section = SectionKey([voxel[0] >> 5, voxel[1] >> 5, voxel[2] >> 5]);
            let local = [voxel[0] & 31, voxel[1] & 31, voxel[2] & 31];
            // Si el rayo llega a una sección no cargada, se detiene: más allá no hay datos.
            let loaded = self.loaded.get(&section.0)?;
            let block = loaded.get(local[0] as usize, local[1] as usize, local[2] as usize);
            // Solo bloques con geometría: el agua no tiene caras hoy y no debe tapar lo visible.
            if vx_core::is_opaque(block) {
                return Some(BlockHit {
                    section,
                    block,
                    voxel,
                    normal,
                });
            }
        }
        None
    }

    /// Capa que corresponde a la cara golpeada (solo en pruebas; F6 está diferida en vx-game).
    #[cfg(test)]
    pub fn layer_of_hit(&self, hit: &BlockHit) -> Option<u16> {
        self.tilemap.try_layer(hit.block, hit.normal)
    }

    /// ¿Está la columna cargada pero en modo **solo datos** (sin malla ni GPU)?
    ///
    /// Con el conjunto vacío (siempre, sin anclas de máquina) es una comprobación de longitud:
    /// no cuesta una búsqueda hash.
    fn is_data_only(&self, col: Coord2) -> bool {
        !self.data_only.is_empty() && self.data_only.contains(&col)
    }

    /// ¿Se puede mallar la sección ahora? Dentro del intervalo residente (sin ventana
    /// aplicada, sí) **y** con la columna a la vista de la cámara (F8-P3, cierre: las
    /// columnas de solo datos no se mallan, no se aceptan sus resultados y no se suben).
    fn in_resident(&self, coord: Coord3) -> bool {
        let col = [coord[0], coord[2]];
        if self.is_data_only(col) {
            return false;
        }
        if self.macro_ring.is_some() && !self.is_detail_column(col) {
            return false;
        }
        match self.resident {
            Some((lo, hi)) => coord[1] >= lo && coord[1] <= hi,
            None => true,
        }
    }

    /// Aplica la ventana vertical de la cámara (F13-P3).
    ///
    /// El intervalo residente es `(anterior ∩ [ventana±1]) ∪ ventana`: crece al instante
    /// hacia donde se mueve la cámara y solo suelta una sección cuando queda a más de una
    /// sección de la ventana (histéresis: sin esto, subir y bajar despacio encola y
    /// descarga lo mismo en bucle). Lo que sale se retira de la GPU; lo que entra se
    /// encola para mallar. En los mundos no verticales la ventana es la columna entera y
    /// esto no hace nada.
    fn update_window(&mut self, backend: &mut dyn RenderBackend) {
        if !self.vertical {
            self.resident.get_or_insert((self.sy_min, self.sy_max));
            return;
        }
        let half = self.mesh_half;
        let center = self.center_sy;
        let want_lo = (center - half).max(self.sy_min);
        let want_hi = (center + half).min(self.sy_max);
        let keep_lo = (center - half - 1).max(self.sy_min);
        let keep_hi = (center + half + 1).min(self.sy_max);
        let new = match self.resident {
            None => (want_lo, want_hi),
            Some((old_lo, old_hi)) => {
                let lo = old_lo.max(keep_lo);
                let hi = old_hi.min(keep_hi);
                if lo <= hi && hi + 1 >= want_lo && lo - 1 <= want_hi {
                    (lo.min(want_lo), hi.max(want_hi))
                } else {
                    (want_lo, want_hi)
                }
            }
        };
        if self.resident == Some(new) {
            return;
        }
        // Lo que la luz necesita antes de mover la ventana (para detectar que encoge).
        let need_antes = self.light_need();
        let old = self.resident;
        self.resident = Some(new);
        let need_ahora = self.light_need();
        let was = |sy: i32| old.is_some_and(|(lo, hi)| sy >= lo && sy <= hi);
        let columns: Vec<Coord2> = self.versions.keys().copied().collect();
        for sy in self.sy_min..=self.sy_max {
            let now = sy >= new.0 && sy <= new.1;
            if was(sy) && !now {
                for col in &columns {
                    let coord = Self::coord3(*col, sy);
                    self.dequeue_mesh(coord);
                    self.cancel_mesh_slot(coord);
                    self.trivial.remove(&coord);
                    // PR 5: una malla retenida por un relevo sigue visible hasta que
                    // `macro_publish_handoffs` la retire con su reemplazo.
                    if !self.macro_retains_detail(coord) {
                        if self.loaded.contains_key(&coord) {
                            backend.remove_section(SectionKey(coord));
                        }
                        // El agua sigue la ventana igual que el terreno: sin esto, volando
                        // alto quedaba el mar dibujado sin la tierra de alrededor.
                        self.water_section_left_window(backend, coord);
                        self.crops_section_gone(backend, coord);
                    }
                }
            } else if now && !was(sy) {
                for col in &columns {
                    let coord = Self::coord3(*col, sy);
                    if self.loaded.contains_key(&coord) {
                        self.queue_mesh(coord);
                        self.water_section_entered_window(coord);
                        self.crops_section_entered(coord);
                    }
                }
            }
        }
        if self.lit {
            // F13-P8b: si lo necesario encoge (ventana recortada por el borde del mundo) hay
            // columnas que pasan a cubrir sin que llegue ningún resultado de luz; lo que estaba
            // esperando por ellas se reevalúa aquí.
            if need_ahora.0 > need_antes.0 || need_ahora.1 < need_antes.1 {
                self.reclassify_waiting();
            }
            // La banda de luz de cada columna debe seguir cubriendo la ventana; lo que se
            // aleja se suelta ya (memoria) y lo que falta se pide (solo eso).
            for col in columns {
                self.trim_light_band(col);
                if !self.light_covers(col) {
                    self.queue_light(col);
                }
            }
        }
    }

    fn coord3(col: Coord2, sy: i32) -> Coord3 {
        [col[0], sy, col[1]]
    }

    // --- F13-P8b: planificación acotada (orden de la cola de malla, de la cola de luz y de
    // las columnas que faltan). Nada de esto recorre la cola entera por frame.

    /// Distancia² en columnas entre dos columnas, acotada a `u32::MAX`.
    ///
    /// La cuenta va en `i128`: dos coordenadas `i32` opuestas (que aparecen en las pruebas
    /// de los límites del dominio) necesitan 128 bits al elevarse al cuadrado. Solo el orden
    /// importa, así que saturar por encima de `u32::MAX` es exactamente lo que se quiere.
    fn column_distance(a: Coord2, b: Coord2) -> u32 {
        let dx = i128::from(a[0]) - i128::from(b[0]);
        let dz = i128::from(a[1]) - i128::from(b[1]);
        (dx * dx + dz * dz).min(i128::from(u32::MAX)) as u32
    }

    /// Prioridad estable: edición y su luz, anillo cercano sin malla, resto.
    /// El agua usa la misma clave con clase 2 en el planificador común.
    fn mesh_key(&self, coord: Coord3) -> remesh::MeshKey {
        self.remesh_key(coord, false)
    }

    /// Intervalo de secciones verticales que puede mallarse ahora.
    fn resident_span(&self) -> (i32, i32) {
        self.resident.unwrap_or((self.sy_min, self.sy_max))
    }

    /// ¿Tienen las columnas cargadas del 3×3 de la sección su banda de luz vigente?
    ///
    /// Es la condición de luz que `lit_job` comprueba con 27 snapshots del almacén, en
    /// versión barata (nueve consultas de banda): todas las secciones que un trabajo
    /// iluminado necesita caen en `ventana ± 1`, y si la banda de una columna cubre lo
    /// necesario su luz ya está insertada. Conservadora: si no cubre, se espera.
    fn light_ready(&self, coord: Coord3) -> bool {
        if !self.lit {
            return true;
        }
        // F8-P5.3: una edición con luz pendiente retiene las mallas que la leerían.
        if self.relight_hold.contains(&coord) {
            return false;
        }
        for dz in -1..=1i32 {
            for dx in -1..=1i32 {
                let (Some(cx), Some(cz)) = (coord[0].checked_add(dx), coord[2].checked_add(dz))
                else {
                    return false;
                };
                let col = [cx, cz];
                // Una columna no cargada no aporta luz (el trabajo manda cielo 0): su
                // ausencia no bloquea. Una cargada sin banda vigente, sí.
                if self.loaded_cols.contains(&col) && !self.light_covers(col) {
                    return false;
                }
            }
        }
        true
    }

    /// ¿Se puede convertir ya en un trabajo de malla? Vecinas horizontales cargadas, sin otro
    /// trabajo suyo en vuelo y con la luz que necesita.
    ///
    /// Una sección **trivial** (F13-P8a) se resuelve sin trabajo de malla, así que no espera
    /// luz: es la misma precedencia que tiene en el bucle de despacho.
    fn mesh_dispatchable(&self, coord: Coord3) -> bool {
        if self.mesh_inflight.contains_key(&coord) || !self.is_mesh_ready(coord) {
            return false;
        }
        if !self.lit {
            return true;
        }
        if self.trivial_rule && self.trivial_kind(coord).is_some() {
            return true;
        }
        self.light_ready(coord)
    }

    /// Mete una sección en la cola de malla y la clasifica. Idempotente, sin duplicados.
    ///
    /// Solo entra lo que está en la ventana residente y cargado. Antes entraban las 33
    /// secciones de cada columna y el bucle de despacho descartaba unas 26 por frame por no
    /// estar en la ventana: ese era el grueso de la cola que se recorría cada frame.
    fn queue_mesh(&mut self, coord: Coord3) {
        if !self.in_resident(coord) || !self.loaded.contains_key(&coord) {
            return;
        }
        // Conserva un aviso explícito mientras está en vuelo: aunque los inputs vuelvan
        // al mismo estado, el aviso debe producir otro despacho después de terminar.
        if self.mesh_inflight.contains_key(&coord) {
            self.remesh.again.insert(coord);
            return;
        }
        self.pending_mesh.insert(coord);
        if self.mesh_dispatchable(coord) {
            self.mesh_waiting.remove(&coord);
            self.mesh_ready.insert(self.mesh_key(coord));
        } else {
            self.mesh_ready.remove(&self.mesh_key(coord));
            self.mesh_waiting.insert(coord);
        }
    }

    /// Reevalúa las secciones **en espera** de las nueve columnas alrededor de `col`.
    ///
    /// F13-P8b: `light_ready` deja de ser falso cuando una columna sale de `light_dirty` o su
    /// banda pasa a cubrir lo necesario, y eso **no siempre inserta luz**: un recálculo idéntico
    /// no cambia ninguna sección y `apply_sky_result` se salta el aviso a los 27 vecinos. Con la
    /// cola recorrida entera de cada frame eso daba igual; ahora hay que reevaluar expresamente lo
    /// que estaba esperando o se quedaría esperando hasta el próximo cambio de columna central.
    ///
    /// Solo mira `mesh_waiting` (lo que ya está listo o en vuelo no se toca) y cuesta nueve
    /// columnas por sección residente.
    pub(super) fn requeue_waiting_around(&mut self, col: Coord2) {
        if self.mesh_waiting.is_empty() {
            return;
        }
        let (lo, hi) = self.resident_span();
        for dz in -1..=1i32 {
            for dx in -1..=1i32 {
                let (Some(cx), Some(cz)) = (col[0].checked_add(dx), col[1].checked_add(dz)) else {
                    continue;
                };
                for sy in lo..=hi {
                    let coord = [cx, sy, cz];
                    if self.mesh_waiting.contains(&coord) {
                        self.queue_mesh(coord);
                    }
                }
            }
        }
    }

    /// Reevalúa **toda** la cola de espera.
    ///
    /// Solo se llama cuando lo necesario para la luz **encoge** (ventana recortada por el borde
    /// del mundo): ahí `light_covers` puede pasar a verdadero en muchas columnas a la vez sin que
    /// llegue ningún resultado de luz. Es raro, así que el recorrido completo se paga sin pena.
    fn reclassify_waiting(&mut self) {
        let en_espera: Vec<Coord3> = self.mesh_waiting.iter().copied().collect();
        for coord in en_espera {
            if self.mesh_dispatchable(coord) {
                self.queue_mesh(coord);
            }
        }
    }

    /// Saca una sección de la cola de malla (no toca el backend).
    fn dequeue_mesh(&mut self, coord: Coord3) {
        self.pending_mesh.remove(&coord);
        self.mesh_ready.remove(&self.mesh_key(coord));
        self.mesh_waiting.remove(&coord);
    }

    /// Encola las secciones mallables de una columna (todas las de la ventana residente).
    fn queue_mesh_column(&mut self, col: Coord2) {
        let (lo, hi) = self.resident_span();
        for sy in lo..=hi {
            self.queue_mesh([col[0], sy, col[1]]);
        }
    }

    /// Reclasifica la cola entera con el centro actual.
    ///
    /// Cuesta `O(cola · log cola)` y por eso solo se llama cuando cambia la columna central
    /// (la distancia cambia para todas las secciones) o cuando el índice deja de cuadrar con
    /// `pending_mesh` porque alguien tocó la cola por fuera (solo lo hacen las pruebas).
    fn rebuild_mesh_order(&mut self) {
        #[cfg(test)]
        bump(&self.probe.mesh_rebuilds);
        self.mesh_ready.clear();
        self.mesh_waiting.clear();
        self.mesh_center = self.center_col;
        let coords: Vec<Coord3> = self.pending_mesh.iter().copied().collect();
        for coord in coords {
            if self.mesh_dispatchable(coord) {
                self.mesh_ready.insert(self.mesh_key(coord));
            } else {
                self.mesh_waiting.insert(coord);
            }
        }
    }

    /// Reconstruye el índice de la cola de luz con el centro actual.
    fn rebuild_light_order(&mut self) {
        #[cfg(test)]
        bump(&self.probe.light_rebuilds);
        self.light_order.clear();
        self.light_center = self.center_col;
        for col in &self.light_pending {
            let key = (Self::column_distance(*col, self.center_col), col[0], col[1]);
            self.light_order.insert(key);
        }
    }

    /// Reconstruye la lista de columnas del objetivo que faltan, de cerca a lejos, y reinicia
    /// el cursor. Solo cambia al cambiar la columna central: una columna generada deja de
    /// faltar y una descargada nunca vuelve a estar en el objetivo (el radio de descarga es
    /// mayor que el de generación), así que entre dos reconstrucciones la lista solo pierde
    /// elementos.
    fn rebuild_missing(&mut self) {
        self.missing_cols.clear();
        self.missing_cols.extend(self.target.iter().copied());
        self.missing_cols
            .sort_by_key(|col| (Self::column_distance(*col, self.center_col), col[0], col[1]));
        self.missing_at = 0;
    }

    /// Recalcula el conjunto objetivo si cambió la columna de la cámara **o** el conjunto
    /// de anclas de máquina (F8-P3).
    fn refresh_target(&mut self, center: [f32; 3]) -> bool {
        let c = [
            (center[0] / 32.0).floor() as i32,
            (center[2] / 32.0).floor() as i32,
        ];
        let sy = if self.vertical {
            ((center[1] / 32.0).floor() as i32).clamp(self.sy_min, self.sy_max)
        } else {
            self.sy_min
        };
        self.center_sy = sy;
        let anchors_changed = std::mem::take(&mut self.anchors_dirty);
        let target_changed = std::mem::take(&mut self.target_dirty);
        let macro_uninit = self.macro_needs_init();
        if c == self.center_col && !anchors_changed && !target_changed && !macro_uninit {
            return false;
        }
        // F8-P3 (cierre): el ancla del jugador en el hilo de simulación solo se actualiza
        // cuando cambia la **columna** de la cámara, no en cada frame.
        let column_changed = c != self.center_col;
        self.center_col = c;
        if column_changed {
            self.sim_player_moved(c);
        }
        self.target.clear();
        if self.macro_ring.is_some() {
            // PR 4 (LOD): con `--lod-volumetric`, el objetivo `×1` es la unión de celdas `2×2`
            // que tocan `disc(c, R)` más su halo de 1 columna (8 vecinas) para luz/AO.
            self.macro_prepare_target_in_refresh(c);
        } else {
            // Se generan 2 anillos de más: una sección solo se meshea si tiene sus 4 vecinas
            // horizontales. Sin este margen, el anillo exterior nunca se meshea y además
            // queda para siempre en pending_mesh.
            let r = self.radius + 2;
            Self::insert_disc(&mut self.target, c, r);
        }
        // F8-P3: la zona de cada ancla de máquina también entra en el objetivo, con su
        // mismo margen de 2 columnas. El objetivo es la **unión** de los discos (ADR-003
        // §3: el streamer pregunta «¿qué anclas lo piden?», no solo la cámara).
        for anchor in self.anchors.values() {
            Self::insert_disc(&mut self.target, anchor.col, anchor.radius_cols as i32 + 2);
        }
        // F13-P8b: al mover la columna central cambia la distancia de **todas** las
        // secciones y columnas. Es el único momento en que se reordena y se rehace la lista
        // de lo que falta; el resto de los frames solo avanzan cursores.
        self.rebuild_missing();
        self.rebuild_mesh_order();
        self.rebuild_light_order();
        true
    }

    /// Mete en `target` el disco (en columnas) de radio `r` alrededor de `center`.
    fn insert_disc(target: &mut HashSet<Coord2>, center: Coord2, r: i32) {
        for dz in -r..=r {
            for dx in -r..=r {
                if dx * dx + dz * dz <= r * r {
                    target.insert([center[0] + dx, center[1] + dz]);
                }
            }
        }
    }

    /// ¿Esta columna sigue viva? La mantiene la cámara si está dentro de su radio de
    /// descarga (`radio + 3`) o cualquier ancla de máquina si está dentro del suyo.
    fn column_kept(&self, col: Coord2, camera: Coord2, camera_unload_r: i32) -> bool {
        if self.macro_ring.is_some() && self.target.contains(&col) {
            return true;
        }
        let camera_r = camera_unload_r.max(0) as u32;
        if Self::column_distance(col, camera) <= camera_r * camera_r {
            return true;
        }
        self.anchors.values().any(|anchor| {
            let r = anchor.radius_cols + 3;
            Self::column_distance(col, anchor.col) <= r * r
        })
    }

    /// Un paso de streaming: encola lo que falta, recoge resultados y sube a GPU.
    pub fn update(
        &mut self,
        backend: &mut dyn RenderBackend,
        center: [f32; 3],
        max_dispatch: usize,
        max_results: usize,
    ) {
        self.remesh.begin_frame(max_dispatch);
        // P5.0: el frame lógico de las pruebas avanza al empezar el paso de streaming.
        #[cfg(test)]
        self.probe.frame.set(self.probe.frame.get() + 1);

        // F8-P4.4: reloj de juego de reserva. Con hilo `vx-sim` el tick lo publica el hilo
        // (D-8); sin él, este `Pacer` de F8-P2 mantiene el mismo tiempo de juego para `[mat]`.
        if self.sim.is_none() {
            self.game_clock.advance();
        }

        self.save_poll(backend);

        // F13-P8b: dos presupuestos con reloj propio y el mismo techo por frame: el despacho
        // gasta 3/4 y aplicar resultados el resto (ver `set_stream_budget`).
        match self.stream_budget {
            Some(budget) => {
                let start = Instant::now();
                self.dispatch_deadline = Some(start + budget / 4 * 3);
                self.apply_deadline = Some(start + budget);
            }
            None => {
                self.dispatch_deadline = None;
                self.apply_deadline = None;
            }
        }
        // PR 3 (distancia con detalle): la vista nueva se adopta antes de que nadie inserte o
        // borre con la clave vieja. Si cambia el centro, `refresh_target` rehace la cola
        // entera con las dos cosas nuevas; si no, basta con rehacer las claves de lo listo.
        // `refresh_target` no toca `mesh_ready` antes de rehacerla.
        let view_changed = self.adopt_view(center);
        let prev_center = self.center_col;
        let prev_sy = self.center_sy;
        let macro_was_uninit = self.macro_needs_init();
        let moved = self.refresh_target(center);
        if view_changed && !moved {
            self.reorder_for_view();
            if self.macro_ring.is_some() {
                self.macro_reorder_for_view();
            }
        }
        self.update_window(backend);

        // 1) Descargar lo que quedó fuera (radio + 1 de margen).
        let c = self.center_col;
        // IMPORTANTE: el radio de descarga debe ser MAYOR que el de generación (radio + 2),
        // o se genera y se descarga lo mismo en bucle (thrashing). Deja 1 anillo de histéresis:
        // se genera hasta r+2 y solo se descarga más allá de r+3.
        //
        // F13-P8b: solo puede haber columnas fuera del radio de descarga si la columna central
        // se ha movido; las que se piden están siempre dentro (radio + 2). Mirar la tabla de
        // columnas vivas en cada frame era un coste que crecía con lo cargado.
        //
        // F8-P3: una columna solo se descarga si queda fuera del radio de descarga de
        // **todas** las anclas (la cámara y las de máquina). Con anclas, `moved` también es
        // cierto cuando cambió el conjunto, así que la descarga se revisa en ese caso.
        let unload_r = if self.macro_ring.is_some() {
            self.radius + 4
        } else {
            self.radius + 3
        };
        if moved {
            let mut to_remove: Vec<Coord2> = self
                .versions
                .keys()
                .copied()
                .filter(|k| !self.column_kept(*k, c, unload_r))
                .collect();
            to_remove.sort_unstable();
            for col in to_remove {
                self.save_unloading(col);
                self.mat_column_unloaded(col);
                self.versions.remove(&col);
                for sy in self.sy_min..=self.sy_max {
                    let coord = Self::coord3(col, sy);
                    // F8-P4.2: al descargar solo se retira la capa **generada**; las celdas
                    // del jugador son el registro de la sesión y se conservan.
                    self.generated_shapes.remove(&coord);
                    self.edits.remove_generated(coord);
                    if self.loaded.remove(&coord).is_some() {
                        self.send_block_command(blocks::BlockCommand::Unload(coord));
                        self.occlusion_section_unloaded(coord);
                        self.dequeue_mesh(coord);
                        self.trivial.remove(&coord);
                        // PR 5: si hay un relevo pendiente, su malla sigue visible y residente
                        // hasta que `macro_publish_handoffs` la retire con su reemplazo.
                        if !self.macro_retains_detail(coord) {
                            backend.remove_section(SectionKey(coord));
                            self.water_section_unloaded(backend, coord);
                            self.crops_section_gone(backend, coord);
                        }
                    }
                }
                self.loaded_cols.remove(&col);
                self.data_only.remove(&col);
                if self.macro_ring.is_some() {
                    self.macro_note_column_unloaded(col);
                }
                if self.lit {
                    // La columna descargada deja de aportar bloques a sus vecinas: su luz y
                    // la de las 3x3 columnas de alrededor se recalculan.
                    self.remove_light_column(col);
                    self.invalidate_light_columns_around(col);
                }
                // Avisar a las columnas vecinas: su borde cambia al desaparecer esta. Va
                // DESPUES de quitar sus secciones, para que el 3x3 se reevalúe ya sin ella y
                // las que se quedaban sin vecina pasen a esperar en vez de a la cola lista.
                for (dx, dz) in [(-1, 0), (1, 0), (0, -1), (0, 1)] {
                    if let (Some(x), Some(z)) = (col[0].checked_add(dx), col[1].checked_add(dz)) {
                        self.queue_mesh_column([x, z]);
                    }
                }
                self.stats.columns_unloaded += 1;
            }
            // F8-P3 (cierre): con la cámara en otra columna (o con otras anclas), unas
            // columnas pasan a verse y otras dejan de verse. Solo cuando algo se movió, y
            // solo si hay anclas de máquina o columnas de solo datos que revisar.
            if !self.anchors.is_empty() || !self.data_only.is_empty() {
                self.refresh_data_only(backend);
            }
            // PR 1 (LOD): solo al cambiar de columna central, tras descargar lo lejano y
            // retirar lo de solo datos, reencola las secciones residentes cuyo modo de AO
            // cambió al cruzar el borde del anillo.
            if self.center_col != prev_center && self.lit && self.far_no_ao_radius.is_some() {
                self.requeue_ao_mode_changes();
            }
        }
        // PR 4 (LOD): sincroniza el anillo intermedio (`×2`/`×4` y fronteras `×1 ↔ ×2`) solo
        // cuando cambia la columna central, la sección vertical o en la inicialización.
        if self.macro_ring.is_some() {
            let col_changed = self.center_col != prev_center || macro_was_uninit;
            let sy_changed = self.center_sy != prev_sy;
            if col_changed || sy_changed {
                self.macro_sync(backend, col_changed, sy_changed);
            }
        }

        // Recoger antes de despachar elimina un frame de espera entre luz y malla.
        // Ambas recogidas comparten el mismo tope de resultados y el reloj del frame.
        let mut applied = 0;
        self.collect_results(backend, max_results, &mut applied);
        self.sim_update();
        self.prepare_water_meshes();
        // F8-P6.3: malla de cultivos, aparte del terreno y con su propio tope por frame.
        self.crops_update_meshes(backend);

        // 1b) F7-P4: propagación de cielo. Va ANTES de la generación y con presupuesto
        // propio (al menos uno por frame) para que el streaming no la deje sin slots.
        //
        // F13-P8b: ya no hay poda que recorra la cola. Una columna solo entra si está
        // cargada (`queue_light`) y sale al descargarse (`remove_light_column`), así que la
        // cola no puede llenarse de columnas que ya no existen ni de columnas sin datos: eso
        // era `prune_light_pending`, que costaba 33 búsquedas por columna y por frame.
        // F13-P8b: si el índice de la luz dejó de cuadrar con su cola (alguien tocó la cola
        // por fuera: solo lo hacen las pruebas) se rehace una vez. En producción no pasa.
        if self.light_order.len() != self.light_pending.len() {
            self.rebuild_light_order();
        }
        if self.lit && max_dispatch > 0 {
            // F8-P5.3: la luz de una edición va antes que la de columnas enteras.
            self.dispatch_relight();
            let light_budget = max_dispatch.div_ceil(3).max(1);
            self.dispatch_light(light_budget);
        }

        // 3) Mallado: se recorre el **principio** del índice de prioridad (más cerca
        //    primero), no la cola entera. Lo que no se puede despachar se aparta a
        //    `mesh_waiting` y solo vuelve al índice cuando cambia algo suyo (una vecina, su
        //    luz), así que el coste por frame depende de lo que se examina y se despacha, no
        //    del tamaño de la cola.
        // F13-P8b: el índice de malla se rehace si dejó de cuadrar con la cola (alguien
        // insertó o quitó secciones a mano: solo lo hacen las pruebas).
        if self.mesh_ready.len() + self.mesh_waiting.len() != self.pending_mesh.len() {
            self.rebuild_mesh_order();
        }
        self.dispatch_remeshes(backend, max_dispatch);
        if self.horizon.is_some() {
            self.pump_horizon(backend, max_dispatch);
        }

        // 2) Pedir las columnas del objetivo que faltan. La lista ya está ordenada de cerca a
        //    lejos y solo se recalcula al mover la columna central: aquí avanza un cursor, así
        //    que el coste no depende del radio.
        let mut dispatched_gen = 0usize;
        while self.missing_at < self.missing_cols.len() {
            let col = self.missing_cols[self.missing_at];
            // Ya pedida (o en vuelo): entre dos reconstrucciones la lista solo pierde
            // elementos, así que avanzar el cursor es definitivo.
            if self.versions.contains_key(&col) {
                self.missing_at += 1;
                continue;
            }
            // Presupuestos SEPARADOS: si comparten contador, la generación se come todos los
            // slots y el meshing no arranca (el dial --dispatch quedaría inerte).
            if dispatched_gen >= max_dispatch
                || self.save_generation_full()
                || !self.jobs.can_accept_bulk()
                || (dispatched_gen > 0 && self.over_budget())
            {
                break;
            }
            self.missing_at += 1;
            // Identidad nueva por petición, tomada de una secuencia global y monótona:
            // reentrar en una columna no repite el número de la vida anterior. No hay
            // wrapping: si el contador se agotara, se deja de encolar generación.
            let Some(version) = self.next_request_id.checked_add(1) else {
                break;
            };
            self.next_request_id = version;
            self.versions.insert(col, version);
            // F8-P4.4: la materialización empieza aquí, cuando el streamer pide la columna
            // (generación y lectura de su región en paralelo).
            self.mat_dispatched(col);
            self.save_request(col);
            if self.jobs.submit(Job::GenerateColumn {
                col,
                version,
                priority: Self::column_distance(col, c),
            }) {
                dispatched_gen += 1;
            }
        }
        // PR 4 (LOD): el anillo intermedio despacha DESPUÉS del detalle ×1, con prioridad
        // estrictamente menor y solo sobre el cupo bulk del mismo pool.
        if self.macro_ring.is_some() {
            self.macro_dispatch(max_dispatch);
        }

        self.collect_results(backend, max_results, &mut applied);
        // Una luz terminada durante este update puede desbloquear una edición ahora.
        // Conserva cupo, reloj y conjunto de secciones ya seleccionadas del primer pase.
        self.dispatch_remeshes(backend, max_dispatch);
        self.collect_results(backend, max_results, &mut applied);
        // PR 5 (LOD sin huecos): publica una vez por frame los relevos ya completos, después
        // de aplicar los resultados de este update (lo nuevo visible y lo viejo retirado juntos).
        if self.macro_ring.is_some() {
            self.macro_publish_handoffs(backend);
        }

        self.stats.columns = self.versions.len();
        self.stats.sections = self.loaded.len();
        self.stats.pending = self.pending_mesh.len();
        self.stats.busy_us = self.jobs.busy_us();
        self.sim_update();
        self.finish_remesh_frame();
        self.save_poll(backend);
        // F8-P4.4: con el reloj ya drenado, cierra las columnas que terminaron de mallarse.
        self.mat_update();
    }

    /// Radio², en columnas, a partir del cual una columna deja de estar «a la vista» de la
    /// cámara para el mallado: el de su **objetivo** (`radio + 2`) para empezar a mallarla.
    fn mesh_enter_r2(&self) -> u32 {
        let r = (self.radius + 2).max(0) as u32;
        r.saturating_mul(r)
    }

    /// Radio², en columnas, más allá del cual una columna se retira de la GPU: el de
    /// **descarga** de la cámara (`radio + 3`). Entre los dos radios una columna conserva el
    /// estado que tenía (histéresis: sin ella, una cámara quieta en una frontera mallaría y
    /// retiraría la misma columna en bucle).
    fn mesh_leave_r2(&self) -> u32 {
        let r = (self.radius + 3).max(0) as u32;
        r.saturating_mul(r)
    }

    /// Decide si una columna recién cargada se malla o se queda en solo datos.
    ///
    /// Sin anclas de máquina todo lo cargado está dentro del objetivo de la cámara y se
    /// malla como siempre. Con anclas, lo que cae fuera del radio de entrada de la cámara
    /// solo lo mantiene un ancla: se queda sin malla.
    fn classify_new_column(&mut self, col: Coord2) {
        if self.anchors.is_empty() {
            return;
        }
        if Self::column_distance(col, self.center_col) > self.mesh_enter_r2() {
            self.data_only.insert(col);
        }
    }

    /// Revisa qué columnas deben mallarse y cuáles quedarse solo con datos (F8-P3, cierre).
    ///
    /// Solo se llama cuando cambió la columna de la cámara o el conjunto de anclas, y recorre
    /// `data_only` y `loaded_cols` (nunca en cada frame, F13-P8b):
    ///
    /// * una columna de solo datos que **entra** en el radio de malla de la cámara (o que ya
    ///   no tiene anclas) pasa a mallarse como siempre;
    /// * una columna mallada que queda **fuera** del radio de descarga de la cámara (solo la
    ///   mantiene un ancla) retira sus mallas de la GPU y conserva sus datos.
    ///
    /// La luz se conserva: la simulación la necesita y quitarla bloquearía el mallado de las
    /// columnas vecinas (3×3) o dejaría costuras oscuras.
    fn refresh_data_only(&mut self, backend: &mut dyn RenderBackend) {
        let enter = self.mesh_enter_r2();
        let leave = self.mesh_leave_r2();
        let center = self.center_col;
        let no_anchors = self.anchors.is_empty();
        let mut entering: Vec<Coord2> = self
            .data_only
            .iter()
            .copied()
            .filter(|col| no_anchors || Self::column_distance(*col, center) <= enter)
            .collect();
        entering.sort_unstable();
        for col in entering {
            self.data_only.remove(&col);
            if !self.loaded_cols.contains(&col) {
                continue;
            }
            self.queue_mesh_column(col);
            let (lo, hi) = self.resident_span();
            for sy in lo..=hi {
                self.water_section_entered_window(Self::coord3(col, sy));
                self.crops_section_entered(Self::coord3(col, sy));
            }
        }
        if no_anchors {
            return;
        }
        let mut leaving: Vec<Coord2> = self
            .loaded_cols
            .iter()
            .copied()
            .filter(|col| {
                !self.data_only.contains(col) && Self::column_distance(*col, center) > leave
            })
            .collect();
        leaving.sort_unstable();
        for col in leaving {
            self.data_only.insert(col);
            for sy in self.sy_min..=self.sy_max {
                let coord = Self::coord3(col, sy);
                if !self.loaded.contains_key(&coord) {
                    continue;
                }
                self.dequeue_mesh(coord);
                self.cancel_mesh_slot(coord);
                self.trivial.remove(&coord);
                // PR 5: una malla retenida por un relevo sigue visible hasta su reemplazo.
                if !self.macro_retains_detail(coord) {
                    backend.remove_section(SectionKey(coord));
                    self.water_section_left_window(backend, coord);
                    self.crops_section_gone(backend, coord);
                }
            }
        }
    }

    /// Convierte una sección en trabajo de malla y lo envía al pool.
    ///
    /// Es la preparación cara (reunir las 27 secciones, sus formas, sus luces y sus stamps)
    /// y solo se llama para el primer candidato del índice de prioridad, nunca para toda la
    /// cola. F13-P8b: si no se puede preparar, la sección se aparta de la cola en vez de
    /// volver a examinarse en cada frame.
    fn dispatch_mesh(&mut self, coord: Coord3) -> MeshAttempt {
        if self.mesh_inflight.contains_key(&coord) {
            return MeshAttempt::Waiting;
        }
        let Some(version) = self.versions.get(&[coord[0], coord[2]]).copied() else {
            return MeshAttempt::Waiting;
        };
        let priority = if self.remesh.urgent.contains(&coord) {
            0
        } else {
            self.section_rank(coord).saturating_add(1)
        };
        let mut request = None;
        let job = if self.lit {
            #[cfg(test)]
            bump(&self.probe.lit_job_calls);
            let Some(next) = self.next_mesh_request() else {
                eprintln!("[sky] identidades de malla agotadas; no se despacha {coord:?}");
                return MeshAttempt::Waiting;
            };
            let Some(job) = self.lit_job(coord, version, priority, next) else {
                // Falta la luz de alguna vecina cargada: se reintenta cuando llegue.
                return MeshAttempt::Waiting;
            };
            request = Some(next);
            job
        } else {
            let Some((center_sec, nb)) = self.neighbors_of(coord) else {
                return MeshAttempt::Waiting;
            };
            let shapes = self.shape_snapshots(coord);
            let revision = self.mesh_revision(coord);
            if revision != 0 || shapes.iter().any(Option::is_some) {
                Job::MeshBoxels {
                    coord,
                    version,
                    revision,
                    priority,
                    center: center_sec,
                    neighbors: nb,
                    shapes,
                }
            } else {
                Job::MeshSection {
                    coord,
                    version,
                    priority,
                    center: center_sec,
                    neighbors: nb,
                }
            }
        };
        if !self.jobs.submit(job) {
            return MeshAttempt::Full;
        }
        self.mesh_inflight.insert(coord, request.unwrap_or(0));
        if let Some(req) = request.filter(|_| self.macro_ring.is_some()) {
            let mask = self.x1_transition_faces(coord);
            self.record_x1_sent_transition(req, mask);
        }
        // F13-P8a: la sección vuelve a tener trabajo real; se suelta la marca de trivial
        // (deja de bloquear sus resultados) y sale de la cola.
        self.trivial.remove(&coord);
        self.dequeue_mesh(coord);
        #[cfg(test)]
        self.probe
            .dispatch_log
            .borrow_mut()
            .push((self.probe.frame.get(), coord));
        MeshAttempt::Started
    }

    /// Acepta o descarta un resultado del pool.
    ///
    /// Es la única ruta por la que un resultado llega al mapa o a la GPU: `update` la usa
    /// para todos los resultados recibidos. Devuelve `true` si el resultado pertenecía a la
    /// petición vigente y se aplicó. Un resultado de una vida anterior de la columna (misma
    /// coordenada, identidad vieja) se descarta sin tocar el mapa ni el backend.
    fn apply_result(&mut self, backend: &mut dyn RenderBackend, result: JobResult) -> bool {
        let Some(result) = self.save_prepare(result) else {
            return true;
        };
        match result {
            JobResult::BoxelsMeshed {
                coord,
                version,
                revision,
                mesh,
                ..
            } => {
                if !self.accept_boxels(coord, version, revision) {
                    return false;
                }
                let buffers = match mesh.build_buffers(&self.tilemap) {
                    Ok(buffers) => buffers,
                    Err(error) => {
                        eprintln!("[boxels] sección {coord:?}: {error}");
                        return false;
                    }
                };
                let vertices: Vec<_> = buffers
                    .verts
                    .iter()
                    .map(|(p, n, l)| MeshVertex::new(*p, *n, *l))
                    .collect();
                self.upload_boxels(backend, coord, &vertices, &buffers.indices)
            }
            JobResult::ColumnGeneratedShaped {
                col,
                version,
                sections,
                shapes,
                ..
            } => {
                if self.versions.get(&col).copied() != Some(version) {
                    return false;
                }
                for (sy, shape) in shapes.into_iter().enumerate() {
                    let Some(shape) = shape else {
                        continue;
                    };
                    let coord = Self::coord3(col, self.sy_min + sy as i32);
                    if self.edits.install_generated(coord, shape) && !self.edits.has_edits(coord) {
                        // Solo cuenta como «solo generada» si el jugador no tiene celdas ahí:
                        // con ediciones, la sección se conserva y la marca no aplica.
                        self.generated_shapes.insert(coord);
                    }
                }
                self.apply_result(
                    backend,
                    JobResult::ColumnGenerated {
                        col,
                        version,
                        sections,
                        elapsed_us: 0,
                    },
                )
            }
            JobResult::ColumnGenerated {
                col,
                version,
                sections,
                ..
            } => {
                if self.versions.get(&col).copied() != Some(version) {
                    return false;
                }
                for (sy, sec) in sections.into_iter().enumerate() {
                    let coord = Self::coord3(col, self.sy_min + sy as i32);
                    self.loaded.insert(coord, sec);
                    // Importar agua guardada antes de `BlockCommand::Load` para que en `Inputs`
                    // el agua preceda al terreno y la degradación en bordes vea la capa real.
                    self.water_section_updated(coord, false);
                    self.send_block_load(coord);
                    self.occlusion_section_changed(coord);
                }
                // La columna entra completa de una vez: la pertenencia O(1) que usan la luz
                // y el 3x3 de cada malla se actualiza aquí y solo aquí.
                self.loaded_cols.insert(col);
                // F8-P4.4: la columna ya está instalada con su registro importado.
                self.mat_loaded(col);
                // F8-P3 (cierre): una columna que solo mantiene un ancla de máquina (la
                // cámara no la ve) se queda con sus datos y sin malla.
                self.classify_new_column(col);
                self.queue_mesh_column(col);
                // Los bordes de las columnas vecinas cambian: hay que re-meshearlas.
                for (dx, dz) in [(-1, 0), (1, 0), (0, -1), (0, 1)] {
                    if let (Some(x), Some(z)) = (col[0].checked_add(dx), col[1].checked_add(dz)) {
                        self.queue_mesh_column([x, z]);
                    }
                }
                if self.lit {
                    // Los bloques nuevos cambian la propagación de las columnas vecinas.
                    self.invalidate_light_columns_around(col);
                }
                self.stats.columns_loaded += 1;
                true
            }
            JobResult::SkyColumnPropagated { work, result, .. } => {
                self.apply_sky_result(work, *result)
            }
            JobResult::Relit {
                work,
                result,
                elapsed_us,
            } => self.apply_relight_result(work, *result, elapsed_us),
            JobResult::LitMeshed { work, mesh, .. } => self.apply_lit_mesh(backend, work, mesh),
            JobResult::MeshBuilt { origin, mesh, .. } => self.apply_built(backend, origin, mesh),
            JobResult::WaterMeshed {
                coord,
                request,
                built,
                ..
            } => self.apply_water_mesh(backend, coord, request, built),
            result @ (JobResult::HorizonMeshed { .. }
            | JobResult::Failed {
                tag: vx_jobs::FailTag::Horizon { .. },
                ..
            }) => self
                .horizon
                .as_mut()
                .is_some_and(|h| h.builder.accept(result)),
            JobResult::MacroMeshed {
                key,
                request,
                epoch,
                transition_faces,
                edit_serial,
                section,
                extra_sections,
                mesh,
                ..
            } => self.apply_macro_result(
                backend,
                key,
                request,
                epoch,
                transition_faces,
                edit_serial,
                section,
                extra_sections,
                mesh,
            ),
            JobResult::Failed { tag, .. } => {
                // Un trabajo falló: se libera el slot (ya lo hizo el pool) y se sigue.
                // En la ruta iluminada se reencola la sección/columna concreta para que
                // un pánico no la deje pendiente para siempre.
                self.retry_failed(tag);
                false
            }
            JobResult::SectionMeshed {
                coord,
                version,
                quads,
                ..
            } => {
                if !self.accept_section(coord, version) {
                    return false;
                }
                let bufs = match build_buffers_vegetated(&quads, &self.tilemap) {
                    Ok(bufs) => bufs,
                    Err(error) => {
                        eprintln!("[tex] sección {coord:?} omitida: {error}");
                        return false;
                    }
                };
                let verts: Vec<MeshVertex> = bufs
                    .verts
                    .iter()
                    .map(|(p, n, layer)| MeshVertex::new(*p, *n, *layer))
                    .collect();
                debug_assert_eq!(verts.len() * MeshVertex::SIZE, quads.len() * 32);
                self.upload_plain_section(backend, coord, &verts, &bufs.indices)
            }
        }
    }

    /// F5: acepta una malla que el worker ya convirtió en vértices de GPU.
    ///
    /// Hace exactamente las mismas comprobaciones de vigencia que las variantes de malla
    /// sin convertir (`accept_*`) y la misma subida; solo se ahorra la conversión en el
    /// hilo principal. Los mensajes de error son los de siempre.
    fn apply_built(
        &mut self,
        backend: &mut dyn RenderBackend,
        origin: BuiltOrigin,
        mesh: Result<BuiltMesh, String>,
    ) -> bool {
        match origin {
            BuiltOrigin::Section { coord, version } => {
                if !self.accept_section(coord, version) {
                    return false;
                }
                match mesh {
                    Ok(BuiltMesh {
                        vertices: BuiltVertices::Plain(vertices),
                        indices,
                    }) => self.upload_plain_section(backend, coord, &vertices, &indices),
                    Ok(_) => {
                        eprintln!("[tex] sección {coord:?} omitida: vértices de otra ruta");
                        false
                    }
                    Err(error) => {
                        eprintln!("[tex] sección {coord:?} omitida: {error}");
                        false
                    }
                }
            }
            BuiltOrigin::Boxels {
                coord,
                version,
                revision,
            } => {
                if !self.accept_boxels(coord, version, revision) {
                    return false;
                }
                match mesh {
                    Ok(BuiltMesh {
                        vertices: BuiltVertices::Plain(vertices),
                        indices,
                    }) => self.upload_boxels(backend, coord, &vertices, &indices),
                    Ok(_) => {
                        eprintln!("[boxels] sección {coord:?}: vértices de otra ruta");
                        false
                    }
                    Err(error) => {
                        eprintln!("[boxels] sección {coord:?}: {error}");
                        false
                    }
                }
            }
            BuiltOrigin::Lit(work) => {
                let coord = work.coord;
                let ao = work.ao;
                if !self.accept_lit(&work) {
                    return false;
                }
                match mesh {
                    Ok(BuiltMesh {
                        vertices: BuiltVertices::Lit(vertices),
                        indices,
                    }) => self.upload_lit(backend, coord, &vertices, &indices, ao),
                    Ok(_) => {
                        eprintln!("[sky] sección {coord:?}: vértices de otra ruta");
                        false
                    }
                    Err(error) => {
                        eprintln!("[sky] sección {coord:?}: {error}");
                        false
                    }
                }
            }
        }
    }

    /// ¿Sigue vigente una malla legacy (con follaje)? Un resultado anterior a una edición
    /// nunca debe restaurar la malla vieja.
    fn accept_section(&mut self, coord: Coord3, version: u64) -> bool {
        self.finish_legacy_slot(coord, version);
        if self.versions.get(&[coord[0], coord[2]]).copied() != Some(version) {
            return false;
        }
        if !self.in_resident(coord) {
            return false;
        }
        if self.discard_trivial_result(coord) {
            return false;
        }
        self.cancel_mesh_slot(coord);
        if self.remesh.again.remove(&coord) || self.mesh_revision(coord) != 0 {
            self.queue_mesh(coord);
            return false;
        }
        true
    }

    /// Sube una malla legacy. Como siempre en esta ruta, un fallo de subida no reencola.
    fn upload_plain_section(
        &mut self,
        backend: &mut dyn RenderBackend,
        coord: Coord3,
        vertices: &[MeshVertex],
        indices: &[u32],
    ) -> bool {
        let _ = backend.upload_section(SectionKey(coord), vertices, indices);
        self.mat_note_upload(coord);
        self.remesh_uploaded(coord);
        self.stats.sections_meshed += 1;
        self.dequeue_mesh(coord);
        true
    }

    /// F6: ¿sigue vigente una malla con piezas? Una revisión vieja se reencola.
    fn accept_boxels(&mut self, coord: Coord3, version: u64, revision: u64) -> bool {
        self.finish_legacy_slot(coord, version);
        if self.versions.get(&[coord[0], coord[2]]).copied() != Some(version) {
            return false;
        }
        if !self.in_resident(coord) {
            return false;
        }
        if self.discard_trivial_result(coord) {
            return false;
        }
        self.cancel_mesh_slot(coord);
        if self.remesh.again.remove(&coord) || revision != self.mesh_revision(coord) {
            self.queue_mesh(coord);
            return false;
        }
        true
    }

    /// F6: sube una malla con piezas; si la subida falla, la sección se reencola.
    fn upload_boxels(
        &mut self,
        backend: &mut dyn RenderBackend,
        coord: Coord3,
        vertices: &[MeshVertex],
        indices: &[u32],
    ) -> bool {
        if let Err(error) = backend.upload_section(SectionKey(coord), vertices, indices) {
            eprintln!("[boxels] subida {coord:?}: {error}");
            self.queue_mesh(coord);
            return false;
        }
        self.mat_note_upload(coord);
        self.remesh_uploaded(coord);
        self.stats.sections_meshed += 1;
        // La malla queda vigente para la revision aceptada: si algo suyo cambia, la marca
        // de edicion o la validacion del resultado la vuelven a encolar.
        self.dequeue_mesh(coord);
        true
    }

    /// Centro y cuatro vecinos horizontales presentes; los verticales son opcionales.
    /// Conserva el predicado de `neighbors_of` sin clonar sus `Arc`: aquí solo hace falta
    /// saber si existen, y al despachar se vuelven a pedir las referencias que usa el job.
    fn is_mesh_ready(&self, coord: Coord3) -> bool {
        #[cfg(test)]
        bump(&self.probe.mesh_ready_evals);
        // Mismo orden que `neighbors_of`: primero el centro. Si falta, no se evalúa ningún
        // desplazamiento y no puede haber desbordamiento.
        if !self.loaded.contains_key(&coord) {
            return false;
        }
        let present = |dx: i32, dy: i32, dz: i32| {
            self.loaded
                .contains_key(&[coord[0] + dx, coord[1] + dy, coord[2] + dz])
        };
        let neg_x = present(-1, 0, 0);
        let pos_x = present(1, 0, 0);
        // Los verticales son opcionales, pero se evalúan en el mismo punto que en
        // `neighbors_of` para conservar el orden de sus sumas (desbordan en debug).
        let _vertical_neighbors = (present(0, -1, 0), present(0, 1, 0));
        let neg_z = present(0, 0, -1);
        let pos_z = present(0, 0, 1);
        // Solo los horizontales son obligatorios: sin ellos se verían paredes.
        neg_x && pos_x && neg_z && pos_z
    }

    /// Devuelve el centro y los 6 vecinos, si todos están cargados.
    fn neighbors_of(&self, coord: Coord3) -> Option<SectionWithNeighbors> {
        let center = self.loaded.get(&coord)?.clone();
        let get = |dx: i32, dy: i32, dz: i32| {
            self.loaded
                .get(&[coord[0] + dx, coord[1] + dy, coord[2] + dz])
                .cloned()
        };
        let neg_x = get(-1, 0, 0);
        let pos_x = get(1, 0, 0);
        let neg_y = get(0, -1, 0);
        let pos_y = get(0, 1, 0);
        let neg_z = get(0, 0, -1);
        let pos_z = get(0, 0, 1);
        // Los vecinos horizontales son obligatorios: sin ellos se verían paredes.
        if neg_x.is_none() || pos_x.is_none() || neg_z.is_none() || pos_z.is_none() {
            return None;
        }
        Some((center, [neg_x, pos_x, neg_y, pos_y, neg_z, pos_z]))
    }
}

#[cfg(test)]
mod coordinate_domain_tests;
#[cfg(test)]
mod data_only_tests;
#[cfg(test)]
mod lod_ao_tests;
#[cfg(test)]
mod macro_ring_tests;
#[cfg(test)]
mod p4_tests;
#[cfg(test)]
mod p52_measure;
#[cfg(test)]
mod p5_0_measure;
#[cfg(test)]
mod p6_tests;
#[cfg(test)]
mod p6b_tests;
#[cfg(test)]
mod p9_tests;
#[cfg(test)]
mod pool_tests;
#[cfg(test)]
mod relight_tests;
#[cfg(test)]
mod schedule_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod trivial_tests;
#[cfg(test)]
mod vertical_tests;

#[cfg(test)]
mod p54_image;

#[cfg(test)]
mod p54_tests;

#[cfg(test)]
mod p63_gpu_tests;

#[cfg(test)]
mod p63_tests;
#[cfg(test)]
mod player_terrain_tests;

#[cfg(test)]
mod p55_tests;

#[cfg(test)]
mod river_tests;

/// La física del jugador (z_JUEGO) lee el mundo cargado en el hilo principal: las secciones
/// de `loaded` y las piezas de `edits` (las del jugador y las generadas, como las ramas).
///
/// - Una columna sin cargar entera es [`Cell::Unloaded`](crate::player::Cell::Unloaded): el
///   jugador espera en vez de caer.
/// - Las columnas entran y salen completas, así que una sección ausente en una columna
///   cargada está fuera del rango vertical: debajo es sólido y encima, aire.
/// - [`Terrain::cell`](crate::player::Terrain::cell) resume una celda con piezas como sólida
///   si alguna lo es; la colisión fina consulta `visit_solid`, que devuelve los cuboides
///   exactos de las celdas cinceladas y microbloques.
/// - El agua es el bloque `WATER` del terreno o una celda con nivel de agua de F9.
impl crate::player::Terrain for Streamer {
    fn cell(&self, cell: [i32; 3]) -> crate::player::Cell {
        use crate::player::Cell;
        if self.machine_solids.contains(&cell) {
            return Cell::Solid;
        }
        let column = [cell[0].div_euclid(32), cell[2].div_euclid(32)];
        if !self.loaded_cols.contains(&column) {
            return Cell::Unloaded;
        }
        if let Some(parts) = self.edits.cell(cell) {
            let solid = parts
                .pieces()
                .iter()
                .any(|piece| vx_core::boxels::is_solid(piece.block));
            if solid {
                return Cell::Solid;
            }
            if !parts.pieces().is_empty() || self.water_at(cell) == 0 {
                return Cell::Air;
            }
            return Cell::Water;
        }
        let coord = cell.map(|v| v.div_euclid(32));
        let Some(section) = self.loaded.get(&coord) else {
            return if coord[1] < self.sy_min {
                Cell::Solid
            } else {
                Cell::Air
            };
        };
        let local = cell.map(|v| v.rem_euclid(32) as usize);
        let block = section.get(local[0], local[1], local[2]);
        if vx_core::boxels::is_solid(block) {
            Cell::Solid
        } else if vx_core::material_id(block) == vx_core::WATER || self.water_at(cell) > 0 {
            Cell::Water
        } else {
            Cell::Air
        }
    }

    fn visit_solid(&self, cell: [i32; 3], visit: &mut dyn FnMut([f64; 3], [f64; 3])) {
        let full = |visit: &mut dyn FnMut([f64; 3], [f64; 3])| {
            let lo = cell.map(f64::from);
            visit(lo, lo.map(|value| value + 1.0));
        };
        let column = [cell[0].div_euclid(32), cell[2].div_euclid(32)];
        if self.machine_solids.contains(&cell) || !self.loaded_cols.contains(&column) {
            full(visit);
            return;
        }
        if let Some(parts) = self.edits.cell(cell) {
            let base = cell.map(f64::from);
            let units = f64::from(vx_core::boxels::UNITS);
            for piece in parts.pieces() {
                if !vx_core::boxels::is_solid(piece.block) {
                    continue;
                }
                let min = piece.bounds.min();
                let max = piece.bounds.max();
                let lo = [
                    base[0] + f64::from(min[0]) / units,
                    base[1] + f64::from(min[1]) / units,
                    base[2] + f64::from(min[2]) / units,
                ];
                let hi = [
                    base[0] + f64::from(max[0]) / units,
                    base[1] + f64::from(max[1]) / units,
                    base[2] + f64::from(max[2]) / units,
                ];
                visit(lo, hi);
            }
            return;
        }
        let coord = cell.map(|value| value.div_euclid(32));
        let Some(section) = self.loaded.get(&coord) else {
            if coord[1] < self.sy_min {
                full(visit);
            }
            return;
        };
        let local = cell.map(|value| value.rem_euclid(32) as usize);
        let block = section.get(local[0], local[1], local[2]);
        if vx_core::boxels::is_solid(block) {
            full(visit);
        }
    }
}
