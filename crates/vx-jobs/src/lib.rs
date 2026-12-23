//! Pool de trabajo para generación y meshing de secciones.
//!
//! Diseño:
//! * Hilos del sistema (no async): el trabajo es CPU pura y de milisegundos.
//! * Cola de prioridad por distancia al jugador: lo que está debajo de los pies primero.
//! * Los workers NO tocan la GPU: devuelven datos por un canal al hilo principal.
//! * Sin locks en el camino caliente: cada trabajo de meshing recibe Arc<Section> ya resueltos.
//! * Limitación de trabajos en vuelo (workers + 1): mantiene la CPU por debajo del 100 %,
//!   lo que reduce throttling térmico y varianza de frame.
//! * F5 (revisión): el cupo puede contar solo lo **encolado o en ejecución** y dejar aparte
//!   un margen para resultados sin recoger ([`JobSystem::set_result_slack`]). Sin margen (el
//!   valor por defecto) se comporta exactamente como antes: el hueco se libera al recoger.
//!   Con margen, un worker que termina deja su hueco libre sin esperar al siguiente frame.
//! * F5: una reserva de huecos para mallas ([`JobSystem::set_mesh_reserve`]) impide que la
//!   generación y la luz llenen el cupo y dejen el mallado sin turno.
//! * F5: con [`JobSystem::with_tilemap`] el worker también convierte la malla en vértices de
//!   GPU ([`JobResult::MeshBuilt`]); el hilo principal solo valida y sube.
#![forbid(unsafe_code)]

use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::Instant;

// Las pruebas comparan contra la generación directa (`generate_column` y `generate_column_shaped`).
#[cfg(test)]
use vx_core::gen::{generate_column, generate_column_shaped};
use vx_core::gen::{generate_column_shaped_with, HydroLayer, WorldKind};
use vx_core::mesh_input::{Neighbors, Padded};
use vx_core::tex::TileMap;
use vx_core::Section;
pub use vx_mesh::lit::AoMode;
use vx_mesh::{foliage::mesh_vegetated, Quad};
use vx_render::lit_vertex::{LitVertex, VertexLight};
use vx_render::MeshVertex;

pub mod crops;
pub mod horizon;
pub mod macro_lod;
pub mod water;

pub use macro_lod::{MacroMeshPayload, MacroWork};

pub type Coord2 = [i32; 2];
pub type Coord3 = [i32; 3];

/// Identidad mínima de un trabajo que falló, para devolver su slot y reencolarlo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailTag {
    /// Trabajo sin sección asociada (generación de columna o el pánico de prueba).
    Other,
    /// Trabajo de malla de esta sección, con la identidad de la petición. El hilo
    /// principal solo toca el slot si sigue siendo el de esta petición.
    Mesh { coord: Coord3, request: u64 },
    /// Trabajo de luz de esta columna.
    Light(Coord2),
    /// F8-P5.3: actualización incremental de la luz tras una edición.
    Relight,
    /// F9-P2: malla de agua de esta sección, con la identidad de la petición.
    Water { coord: Coord3, request: u64 },
    /// PR 4 (LOD): generación y malla de macro-sección (`×2` o `×4`).
    Macro {
        key: vx_core::lod::MacroKey,
        request: u64,
    },
    /// Trabajo de un tile del horizonte.
    Horizon {
        key: vx_mesh::horizon::TileKey,
        epoch: u64,
    },
}

/// Altura clásica (Plain, Caves, City). Para cada mundo usar `WorldKind::sections_high`.
pub const COLUMN_HEIGHT: i32 = 3;

/// Rejilla 3x3x3 de slots: centro + 26 vecinos. Índice [x+1][y+1][z+1].
pub type Slots<T> = [[[T; 3]; 3]; 3];

/// Entrada de un trabajo de propagación de cielo (F7-P4).
///
/// Lleva las nueve columnas inmutables y la identidad de petición de cada una. El
/// streamer compara esas identidades y los Arc al recibir el resultado; el worker no
/// toca el mapa del hilo principal.
pub struct SkyWork {
    pub col: Coord2,
    pub version: u64,
    pub source: vx_core::sky::SkyColumnSource,
    /// Versión vigente de cada columna al despachar; None si no estaba cargada.
    pub column_versions: [[Option<u64>; 3]; 3],
    /// Tabla de emisión de F7-P5, compartida e inmutable. `None` = solo cielo (P4).
    pub emissions: Option<Arc<vx_core::block_light::EmissionTable>>,
    /// F13-P4: propagación por banda vertical. `None` = columna completa (todas las
    /// secciones, cielo abierto por arriba): el camino de siempre.
    pub band: Option<SkyBand>,
}

/// Entrada de una actualización **incremental** de la luz (F8-P5.3).
///
/// Lleva la ventana de secciones (geometría, formas y luz guardada) y las celdas editadas.
/// El streamer compara los `Arc` de la ventana con los vigentes al recibir el resultado: si
/// algo cambió, el resultado se descarta entero.
pub struct RelightWork {
    pub input: vx_core::relight::RelightInput,
}

/// Una banda vertical de una columna (F13-P4).
///
/// El volumen propagado son las secciones `sy_lo..` de `source`; solo `core_lo..=core_hi`
/// son resultado (el resto es halo de una sección, que da el alcance de un nivel 15).
/// Lo que hay **encima** del volumen viaja en `above` y el worker lo reduce al plano de
/// entrada de cielo: así la banda da los mismos niveles que la columna completa.
pub struct SkyBand {
    /// Primera sección vertical del volumen (`source` empieza ahí).
    pub sy_lo: i32,
    pub core_lo: i32,
    pub core_hi: i32,
    /// Serie de ediciones al despachar: si cambia, el plano de entrada puede estar viejo.
    pub edit_serial: u64,
    /// Secciones por encima del volumen, por columna (centro + 8 vecinas).
    pub above: Box<[[Option<vx_core::sky::AboveColumn>; 3]; 3]>,
}

/// Entrada de un trabajo de malla iluminada (F7-P4): todo lo que el worker va a leer.
///
/// Incluye las 27 secciones de geometría y luz, las 27 formas y los stamps por sección
/// de la luz. El resultado los devuelve tal cual para que el hilo principal demuestre
/// que TODOS los inputs siguen vigentes, no solo el centro.
pub struct LitWork {
    pub coord: Coord3,
    pub version: u64,
    pub revision: u64,
    /// Identidad única de la petición de malla (sin reutilización); el streamer solo
    /// libera el slot si coincide. Evita que un resultado/fallo viejo limpie el trabajo
    /// nuevo de la misma sección tras descargar y recargar.
    pub request: u64,
    pub sections: Slots<Option<Arc<Section>>>,
    pub shapes: Slots<Option<Arc<vx_core::boxels::ShapeSection>>>,
    pub lights: Slots<Option<Arc<vx_core::light::LightSection>>>,
    pub light_stamps: Slots<Option<vx_core::light::LightSectionStamp>>,
    /// Modo de AO pedido (`Full` por defecto; `Flat` en el anillo exterior sin AO).
    /// Se devuelve dentro del resultado para descartar mallas cuyo modo cambió en vuelo.
    pub ao: AoMode,
}

/// Familia de un trabajo, para contar lo despachado y lo desperdiciado por tipo (P0-3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobKind {
    /// Generación de columnas.
    Generate,
    /// Mallas de terreno (legacy, piezas F6 e iluminada).
    Mesh,
    /// Propagación de luz de columna completa (cielo y bloque).
    Light,
    /// Luz incremental tras una edición.
    Relight,
    /// F9-P2: mallas de agua.
    Water,
    /// PR 4 (LOD): macro-secciones volumétricas (`×2` y `×4`).
    Macro,
    /// PR 5 (LOD): tiles CPU del horizonte.
    Horizon,
}

impl JobKind {
    pub const COUNT: usize = 7;
    pub const ALL: [JobKind; JobKind::COUNT] = [
        JobKind::Generate,
        JobKind::Mesh,
        JobKind::Light,
        JobKind::Relight,
        JobKind::Water,
        JobKind::Macro,
        JobKind::Horizon,
    ];

    #[inline]
    pub fn index(self) -> usize {
        self as usize
    }

    /// Nombre corto para los logs.
    pub fn name(self) -> &'static str {
        match self {
            JobKind::Generate => "gen",
            JobKind::Mesh => "malla",
            JobKind::Light => "luz",
            JobKind::Relight => "reluz",
            JobKind::Water => "agua",
            JobKind::Macro => "macro",
            JobKind::Horizon => "horizonte",
        }
    }
}

/// Qué pasó con los resultados de un tipo de trabajo, desde que arrancó el pool.
///
/// `applied` + `stale` + `failed` son resultados ya recogidos; lo despachado que aún no
/// aparece ahí sigue en el pool o esperando en el canal. «Descartado» (`stale`) es un
/// resultado completo que **no llegó al mapa ni a la GPU**: llegó con una identidad vieja,
/// de una columna ya descargada o de una sección que salió de la ventana. Su coste de worker
/// (`stale_us`) es CPU gastada sin producir nada.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct JobTally {
    /// Trabajos aceptados por el pool.
    pub submitted: u64,
    /// Resultados que el streamer aplicó.
    pub applied: u64,
    /// Resultados que el streamer descartó.
    pub stale: u64,
    /// Trabajos que fallaron en el worker (pánico).
    pub failed: u64,
    /// Microsegundos de worker gastados en los resultados descartados.
    pub stale_us: u64,
}

impl JobTally {
    /// Trabajos despachados cuyo resultado aún no se recogió.
    pub fn in_flight(&self) -> u64 {
        self.submitted
            .saturating_sub(self.applied + self.stale + self.failed)
    }
}

/// Trabajo a ejecutar por un worker.
pub enum Job {
    /// Inyección de fallo exclusiva de los tests: ejercita el worker y su catch_unwind.
    #[cfg(test)]
    Panic { priority: u32 },
    /// Genera una columna completa según su mundo; comparte el plan 2D en Paisaje.
    GenerateColumn {
        col: Coord2,
        version: u64,
        priority: u32,
    },
    /// Meshea una sección que ya tiene sus 7 vecinas resueltas.
    MeshSection {
        coord: Coord3,
        version: u64,
        priority: u32,
        center: Arc<Section>,
        neighbors: [Option<Arc<Section>>; 6],
    },
    /// F6: snapshots de piezas y revisión de edición; las variantes legacy no cambian.
    MeshBoxels {
        coord: Coord3,
        version: u64,
        revision: u64,
        priority: u32,
        center: Arc<Section>,
        neighbors: [Option<Arc<Section>>; 6],
        shapes: vx_mesh::boxels::ShapeSnapshots,
    },
    /// F7-P4: propaga la luz de cielo de una columna completa.
    SkyColumn { priority: u32, work: Box<SkyWork> },
    /// F7-P4: malla aditiva con AO y cielo por vértice.
    MeshLit { priority: u32, work: Box<LitWork> },
    /// PR 4 (LOD): malla iluminada ×1 en frontera `×1 ↔ ×2` con caras de transición forzadas.
    MeshLitTransition {
        priority: u32,
        work: Box<LitWork>,
        transition_faces: u8,
    },
    /// F8-P5.3: luz incremental acotada tras una edición (decremento + incremento).
    Relight {
        priority: u32,
        work: Box<RelightWork>,
    },
    /// F9-P2: malla de agua de una sección (campo denso, `mesh_water` y vértices de 12 B).
    MeshWater {
        priority: u32,
        work: Box<water::WaterWork>,
    },
    /// PR 4 (LOD): generación directa y mallado de una macro-sección (`×2` o `×4`).
    MacroMesh { priority: u32, work: Box<MacroWork> },
    /// Muestreo y mallado CPU de un tile del horizonte.
    HorizonMesh {
        priority: u32,
        work: horizon::HorizonWork,
    },
}

impl Job {
    fn priority(&self) -> u32 {
        match self {
            #[cfg(test)]
            Job::Panic { priority } => *priority,
            Job::GenerateColumn { priority, .. } => *priority,
            Job::MeshSection { priority, .. } => *priority,
            Job::MeshBoxels { priority, .. } => *priority,
            Job::SkyColumn { priority, .. } => *priority,
            Job::MeshLit { priority, .. } | Job::MeshLitTransition { priority, .. } => *priority,
            Job::Relight { priority, .. } => *priority,
            Job::MeshWater { priority, .. } => *priority,
            Job::MacroMesh { priority, .. } | Job::HorizonMesh { priority, .. } => *priority,
        }
    }

    /// Familia del trabajo (para los contadores).
    pub fn kind(&self) -> JobKind {
        match self {
            #[cfg(test)]
            Job::Panic { .. } => JobKind::Generate,
            Job::GenerateColumn { .. } => JobKind::Generate,
            Job::MeshSection { .. }
            | Job::MeshBoxels { .. }
            | Job::MeshLit { .. }
            | Job::MeshLitTransition { .. } => JobKind::Mesh,
            Job::SkyColumn { .. } => JobKind::Light,
            Job::Relight { .. } => JobKind::Relight,
            Job::MeshWater { .. } => JobKind::Water,
            Job::MacroMesh { .. } => JobKind::Macro,
            Job::HorizonMesh { .. } => JobKind::Horizon,
        }
    }

    /// ¿Usa el cupo de las mallas? Las mallas ×1 y la luz incremental de una edición son lo que
    /// el jugador ve de cerca, así que comparten el cupo reservado; la generación, la luz de
    /// columna completa y las macro-secciones LOD (`MacroMesh`) usan solo el cupo bulk.
    fn uses_mesh_quota(&self) -> bool {
        self.is_mesh() || matches!(self, Job::Relight { .. } | Job::MeshWater { .. })
    }

    pub fn is_mesh(&self) -> bool {
        matches!(
            self,
            Job::MeshSection { .. }
                | Job::MeshBoxels { .. }
                | Job::MeshLit { .. }
                | Job::MeshLitTransition { .. }
        )
    }

    /// Identidad que el hilo principal usa para liberar el slot y reencolar tras un fallo.
    pub fn fail_tag(&self) -> FailTag {
        match self {
            #[cfg(test)]
            Job::Panic { .. } => FailTag::Other,
            Job::GenerateColumn { .. } => FailTag::Other,
            Job::SkyColumn { work, .. } => FailTag::Light(work.col),
            Job::Relight { .. } => FailTag::Relight,
            Job::MeshSection { coord, .. } | Job::MeshBoxels { coord, .. } => FailTag::Mesh {
                coord: *coord,
                request: 0,
            },
            Job::MeshLit { work, .. } | Job::MeshLitTransition { work, .. } => FailTag::Mesh {
                coord: work.coord,
                request: work.request,
            },
            Job::MeshWater { work, .. } => FailTag::Water {
                coord: work.coord,
                request: work.request,
            },
            Job::HorizonMesh { work, .. } => FailTag::Horizon {
                key: work.leaf.key,
                epoch: work.epoch,
            },
            Job::MacroMesh { work, .. } => FailTag::Macro {
                key: work.key,
                request: work.request,
            },
        }
    }
}

/// Resultado devuelto al hilo principal.
pub enum JobResult {
    BoxelsMeshed {
        coord: Coord3,
        version: u64,
        revision: u64,
        mesh: vx_mesh::boxels::BoxelMesh,
        elapsed_us: u64,
    },
    ColumnGenerated {
        col: Coord2,
        version: u64,
        sections: Vec<Arc<Section>>,
        elapsed_us: u64,
    },
    /// P6b: columna con **formas generadas** (ramas finas y pie de los troncos). Solo se
    /// emite cuando alguna sección trae formas; si no, el resultado es `ColumnGenerated` tal
    /// cual. `shapes[i]` corresponde a `sections[i]`.
    ColumnGeneratedShaped {
        col: Coord2,
        version: u64,
        sections: Vec<Arc<Section>>,
        shapes: Vec<Option<Arc<vx_core::boxels::ShapeSection>>>,
        elapsed_us: u64,
    },
    SectionMeshed {
        coord: Coord3,
        version: u64,
        quads: Vec<Quad>,
        elapsed_us: u64,
    },
    /// Resultado de una columna de cielo; incluye la entrada para validarla.
    SkyColumnPropagated {
        work: Box<SkyWork>,
        /// En caja: `SkyColumnLight` lleva contadores de cola y no debe engordar todas
        /// las variantes de `JobResult`.
        result: Box<Result<vx_core::sky::SkyColumnLight, vx_core::sky::SkyError>>,
        elapsed_us: u64,
    },
    /// F8-P5.3: resultado de la luz incremental, con su entrada para validarla.
    Relit {
        work: Box<RelightWork>,
        result: Box<Result<vx_core::relight::RelightOutput, vx_core::relight::RelightError>>,
        elapsed_us: u64,
    },
    /// Resultado de una malla iluminada; incluye la entrada para validarla.
    LitMeshed {
        work: Box<LitWork>,
        mesh: vx_mesh::lit::LitMesh,
        elapsed_us: u64,
    },
    /// F5: malla ya convertida en vértices de GPU dentro del worker. Lleva el origen (las
    /// mismas identidades que las variantes de malla) para que el hilo principal haga las
    /// mismas comprobaciones de vigencia antes de subirla. `mesh` es `Err` con el mensaje
    /// si la conversión falló (capa de textura o luz de vértice fuera de rango).
    MeshBuilt {
        origin: BuiltOrigin,
        mesh: Result<BuiltMesh, String>,
        elapsed_us: u64,
    },
    /// F9-P2: malla de agua hecha en el worker. `built` es `None` si salió vacía. Lleva la
    /// identidad de la petición para que el hilo principal descarte lo rancio.
    WaterMeshed {
        coord: Coord3,
        request: u64,
        built: Option<water::WaterBuilt>,
        elapsed_us: u64,
    },
    /// PR 4 (LOD): resultado de generación y mallado de una macro-sección (`×2` o `×4`).
    MacroMeshed {
        key: vx_core::lod::MacroKey,
        request: u64,
        epoch: u64,
        transition_faces: u8,
        edit_serial: u64,
        section: Option<Arc<Section>>,
        extra_sections: Vec<(vx_core::lod::MacroKey, Arc<Section>)>,
        mesh: MacroMeshPayload,
        elapsed_us: u64,
    },
    /// Tile CPU listo, o vacío si el worker observó el cambio de época.
    HorizonMeshed {
        epoch: u64,
        mesh: Option<Arc<vx_mesh::horizon::TileMesh>>,
        elapsed_us: u64,
    },
    /// Un trabajo falló (pánico en un worker). Existe para DEVOLVER EL SLOT DE INFLIGHT:
    /// sin esto, un solo pánico dejaría can_accept() en false para siempre y el streaming
    /// se congelaría sin ningún error visible. El tag permite además reencolar la malla o
    /// la columna de luz concreta (F7-P4) en vez de dejarla pendiente para siempre.
    Failed { elapsed_us: u64, tag: FailTag },
}

impl JobResult {
    /// Familia del trabajo que produjo este resultado.
    pub fn kind(&self) -> JobKind {
        match self {
            JobResult::BoxelsMeshed { .. }
            | JobResult::SectionMeshed { .. }
            | JobResult::LitMeshed { .. }
            | JobResult::MeshBuilt { .. } => JobKind::Mesh,
            JobResult::ColumnGenerated { .. } | JobResult::ColumnGeneratedShaped { .. } => {
                JobKind::Generate
            }
            JobResult::SkyColumnPropagated { .. } => JobKind::Light,
            JobResult::Relit { .. } => JobKind::Relight,
            JobResult::WaterMeshed { .. } => JobKind::Water,
            JobResult::MacroMeshed { .. } => JobKind::Macro,
            JobResult::HorizonMeshed { .. } => JobKind::Horizon,
            JobResult::Failed { tag, .. } => match tag {
                FailTag::Other => JobKind::Generate,
                FailTag::Mesh { .. } => JobKind::Mesh,
                FailTag::Light(_) => JobKind::Light,
                FailTag::Relight => JobKind::Relight,
                FailTag::Water { .. } => JobKind::Water,
                FailTag::Macro { .. } => JobKind::Macro,
                FailTag::Horizon { .. } => JobKind::Horizon,
            },
        }
    }

    /// Tiempo de worker que costó producir el resultado.
    pub fn elapsed_us(&self) -> u64 {
        match self {
            JobResult::BoxelsMeshed { elapsed_us, .. }
            | JobResult::ColumnGenerated { elapsed_us, .. }
            | JobResult::ColumnGeneratedShaped { elapsed_us, .. }
            | JobResult::SectionMeshed { elapsed_us, .. }
            | JobResult::SkyColumnPropagated { elapsed_us, .. }
            | JobResult::Relit { elapsed_us, .. }
            | JobResult::LitMeshed { elapsed_us, .. }
            | JobResult::MeshBuilt { elapsed_us, .. }
            | JobResult::WaterMeshed { elapsed_us, .. }
            | JobResult::MacroMeshed { elapsed_us, .. }
            | JobResult::HorizonMeshed { elapsed_us, .. }
            | JobResult::Failed { elapsed_us, .. } => *elapsed_us,
        }
    }
}

/// De qué trabajo de malla viene un [`JobResult::MeshBuilt`] (F5).
pub enum BuiltOrigin {
    /// Malla legacy con follaje (`Job::MeshSection`).
    Section { coord: Coord3, version: u64 },
    /// Malla con piezas F6 (`Job::MeshBoxels`).
    Boxels {
        coord: Coord3,
        version: u64,
        revision: u64,
    },
    /// Malla iluminada (`Job::MeshLit`), con todas sus entradas para validarla.
    Lit(Box<LitWork>),
}

/// Vértices listos para subir: 8 B en la ruta legacy, 12 B en la iluminada.
pub enum BuiltVertices {
    Plain(Vec<MeshVertex>),
    Lit(Vec<LitVertex>),
}

/// Malla convertida en el worker (F5): vértices de GPU e índices.
pub struct BuiltMesh {
    pub vertices: BuiltVertices,
    pub indices: Vec<u32>,
}

/// Convierte una malla de CPU en vértices de GPU con la tabla de capas (F5).
///
/// Es exactamente la conversión que antes hacía el hilo principal al recibir el
/// resultado; aquí corre en el worker. Los resultados que no son de malla pasan tal cual.
fn prebuild(result: JobResult, map: &TileMap, started: Instant) -> JobResult {
    let elapsed = || started.elapsed().as_micros() as u64;
    match result {
        JobResult::SectionMeshed {
            coord,
            version,
            quads,
            ..
        } => {
            let mesh = vx_mesh::foliage::build_buffers_vegetated(&quads, map)
                .map(|bufs| {
                    let vertices: Vec<MeshVertex> = bufs
                        .verts
                        .iter()
                        .map(|(p, n, layer)| MeshVertex::new(*p, *n, *layer))
                        .collect();
                    debug_assert_eq!(vertices.len() * MeshVertex::SIZE, quads.len() * 32);
                    BuiltMesh {
                        vertices: BuiltVertices::Plain(vertices),
                        indices: bufs.indices,
                    }
                })
                .map_err(|error| error.to_string());
            JobResult::MeshBuilt {
                origin: BuiltOrigin::Section { coord, version },
                mesh,
                elapsed_us: elapsed(),
            }
        }
        JobResult::BoxelsMeshed {
            coord,
            version,
            revision,
            mesh,
            ..
        } => {
            let mesh = mesh
                .build_buffers(map)
                .map(|bufs| BuiltMesh {
                    vertices: BuiltVertices::Plain(
                        bufs.verts
                            .iter()
                            .map(|(p, n, l)| MeshVertex::new(*p, *n, *l))
                            .collect(),
                    ),
                    indices: bufs.indices,
                })
                .map_err(|error| error.to_string());
            JobResult::MeshBuilt {
                origin: BuiltOrigin::Boxels {
                    coord,
                    version,
                    revision,
                },
                mesh,
                elapsed_us: elapsed(),
            }
        }
        JobResult::LitMeshed { work, mesh, .. } => {
            let mesh = build_lit(&mesh, map);
            JobResult::MeshBuilt {
                origin: BuiltOrigin::Lit(work),
                mesh,
                elapsed_us: elapsed(),
            }
        }
        JobResult::MacroMeshed {
            key,
            request,
            epoch,
            transition_faces,
            edit_serial,
            section,
            extra_sections,
            mesh: MacroMeshPayload::Lit(lit),
            ..
        } => JobResult::MacroMeshed {
            key,
            request,
            epoch,
            transition_faces,
            edit_serial,
            section,
            extra_sections,
            mesh: MacroMeshPayload::Built(build_lit(&lit, map)),
            elapsed_us: elapsed(),
        },
        other => other,
    }
}

/// Ejecuta el mallado iluminado de un [`LitWork`] con máscara opcional de caras de transición.
fn run_mesh_lit(work: &LitWork, transition_faces: u8) -> vx_mesh::lit::LitMesh {
    // El streamer no despacha malla iluminada sin centro ni sin sus formas/luces: el expect es
    // una invariante de construcción, no una entrada del usuario.
    let center = work.sections[1][1][1]
        .clone()
        .expect("trabajo lit sin sección central");
    let faces = [
        work.sections[0][1][1].clone(),
        work.sections[2][1][1].clone(),
        work.sections[1][0][1].clone(),
        work.sections[1][2][1].clone(),
        work.sections[1][1][0].clone(),
        work.sections[1][1][2].clone(),
    ];
    let neighbors = Neighbors {
        neg_x: faces[0].as_deref(),
        pos_x: faces[1].as_deref(),
        neg_y: faces[2].as_deref(),
        pos_y: faces[3].as_deref(),
        neg_z: faces[4].as_deref(),
        pos_z: faces[5].as_deref(),
    };
    let padded = Padded::new(&center, &neighbors);
    let mut ao_halo = vx_mesh::ao::AoHalo::new();
    let mut light_halo = vx_mesh::lit::LightHalo::new();
    for x in 0..3usize {
        for y in 0..3usize {
            for z in 0..3usize {
                let offset = [x as i8 - 1, y as i8 - 1, z as i8 - 1];
                let axes = offset.iter().filter(|value| **value != 0).count();
                if axes >= 2 {
                    if let Some(section) = &work.sections[x][y][z] {
                        ao_halo
                            .set_diagonal_section(offset, section.as_ref())
                            .expect("offset de halo válido");
                    }
                }
                if let Some(shape) = &work.shapes[x][y][z] {
                    ao_halo
                        .set_shape(offset, shape.clone())
                        .expect("offset de halo válido");
                }
                if let Some(light) = &work.lights[x][y][z] {
                    light_halo
                        .set(offset, light.as_ref())
                        .expect("offset de halo válido");
                }
            }
        }
    }
    vx_mesh::lit::mesh_lit_with_ao_and_transition(
        &padded,
        work.coord,
        &ao_halo,
        &light_halo,
        work.ao,
        transition_faces,
    )
}

/// Malla iluminada a `LitVertex` (cielo, bloque y AO por vértice), como hacía el streamer.
fn build_lit(mesh: &vx_mesh::lit::LitMesh, map: &TileMap) -> Result<BuiltMesh, String> {
    let buffers = mesh.build_buffers(map).map_err(|error| error.to_string())?;
    let mut vertices = Vec::with_capacity(buffers.verts.len());
    for vertex in &buffers.verts {
        let light = VertexLight::new(vertex.sky, vertex.block, vertex.ao, vertex.flags)
            .map_err(|error| error.to_string())?;
        vertices.push(LitVertex::with_pad(
            MeshVertex::new(vertex.pos, vertex.normal, vertex.layer),
            light,
            vertex.fractions,
        ));
    }
    Ok(BuiltMesh {
        vertices: BuiltVertices::Lit(vertices),
        indices: buffers.indices,
    })
}

/// Estado del cupo del pool en un instante (F5). Son números puros para poder probar las
/// reglas de aceptación sin depender de lo rápido que terminen los workers.
#[derive(Clone, Copy, Debug)]
struct Quota {
    /// Encolados o en ejecución.
    active: u64,
    /// Enviados y sin recoger (incluye los resultados que esperan en el canal).
    inflight: u64,
    /// Cupo de ejecución: workers × multiplicador.
    max: u64,
    /// Resultados que pueden esperar sin recoger además del cupo.
    slack: u64,
    /// Huecos del cupo reservados para mallas.
    reserve: u64,
}

impl Quota {
    /// Una malla cabe si hay hueco de ejecución y el canal no supera su margen. Con margen
    /// 0 es exactamente la regla de siempre: `inflight < max` (y `active <= inflight`).
    fn fits_mesh(self) -> bool {
        self.active < self.max && self.inflight < self.max.saturating_add(self.slack)
    }

    /// La generación y la luz, además, dejan libre la reserva de mallas. La reserva nunca
    /// se come el cupo entero: siempre queda al menos un hueco para ellas.
    fn fits_bulk(self) -> bool {
        let reserve = self.reserve.min(self.max.saturating_sub(1));
        self.fits_mesh() && self.active < self.max - reserve
    }
}

struct Entry {
    priority: u32,
    seq: u64,
    job: Job,
}

impl PartialEq for Entry {
    fn eq(&self, o: &Self) -> bool {
        self.priority == o.priority && self.seq == o.seq
    }
}
impl Eq for Entry {}
impl PartialOrd for Entry {
    fn partial_cmp(&self, o: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for Entry {
    fn cmp(&self, o: &Self) -> std::cmp::Ordering {
        // BinaryHeap es max-heap: se invierte para que salga primero la prioridad MAS BAJA
        // (prioridad = distancia al jugador).
        Reverse(self.priority)
            .cmp(&Reverse(o.priority))
            .then_with(|| Reverse(self.seq).cmp(&Reverse(o.seq)))
    }
}

pub struct JobSystem {
    queue: Arc<(Mutex<BinaryHeap<Entry>>, Condvar)>,
    tx: Sender<JobResult>,
    rx: Receiver<JobResult>,
    stop: Arc<AtomicBool>,
    handles: Vec<thread::JoinHandle<()>>,
    seq: AtomicU64,
    /// Enviados y aún no recogidos por el hilo principal (encolados, en ejecución o con el
    /// resultado esperando en el canal).
    inflight: AtomicU64,
    /// F5: encolados o en ejecución. El worker lo baja al terminar, antes de enviar.
    active: Arc<AtomicU64>,
    busy_us: AtomicU64,
    /// P0-3: trabajos aceptados, por familia.
    submitted: [AtomicU64; JobKind::COUNT],
    inflight_mult: AtomicU64,
    /// F5: resultados que pueden esperar sin recoger por encima del cupo. 0 = como antes.
    result_slack: AtomicU64,
    /// F5: huecos del cupo que solo pueden usar las mallas. 0 = sin reserva.
    mesh_reserve: AtomicU64,
    /// PR 4 (LOD): época compartida del anillo intermedio para cancelación cooperativa.
    macro_epoch: Arc<AtomicU64>,
    horizon_epoch: Arc<AtomicU64>,
    pub workers: usize,
}

impl JobSystem {
    pub fn new(workers: usize, kind: WorldKind, seed: u32) -> Self {
        Self::with_tilemap_and_hydro(workers, kind, seed, None, None)
    }

    /// Como [`JobSystem::new`], y con tabla de capas el worker entrega las mallas ya
    /// convertidas en vértices de GPU ([`JobResult::MeshBuilt`]). La tabla es inmutable y
    /// se comparte por `Arc`.
    pub fn with_tilemap(
        workers: usize,
        kind: WorldKind,
        seed: u32,
        tilemap: Option<Arc<TileMap>>,
    ) -> Self {
        Self::with_tilemap_and_hydro(workers, kind, seed, tilemap, None)
    }

    /// Como [`JobSystem::new`], fijando una capa de hidrografía opcional para
    /// [`Job::GenerateColumn`] (F9). La capa se comparte inmutable por `Arc`.
    pub fn with_hydro(
        workers: usize,
        kind: WorldKind,
        seed: u32,
        hydro: Option<Arc<dyn HydroLayer>>,
    ) -> Self {
        Self::with_tilemap_and_hydro(workers, kind, seed, None, hydro)
    }

    /// Como [`JobSystem::with_tilemap`], añadiendo además una capa de hidrografía opcional
    /// compartida por `Arc` con los workers de generación de columnas.
    pub fn with_tilemap_and_hydro(
        workers: usize,
        kind: WorldKind,
        seed: u32,
        tilemap: Option<Arc<TileMap>>,
        hydro: Option<Arc<dyn HydroLayer>>,
    ) -> Self {
        let queue = Arc::new((Mutex::new(BinaryHeap::<Entry>::new()), Condvar::new()));
        let (tx, rx) = channel();
        let stop = Arc::new(AtomicBool::new(false));
        let active = Arc::new(AtomicU64::new(0));
        let macro_epoch = Arc::new(AtomicU64::new(0));
        let horizon_epoch = Arc::new(AtomicU64::new(0));
        let mut handles = Vec::with_capacity(workers);

        for id in 0..workers {
            let q = Arc::clone(&queue);
            let tx = tx.clone();
            let stop = Arc::clone(&stop);
            let active = Arc::clone(&active);
            let macro_epoch = Arc::clone(&macro_epoch);
            let horizon_epoch = Arc::clone(&horizon_epoch);
            let tilemap = tilemap.clone();
            let hydro = hydro.clone();
            let h = thread::Builder::new()
                .name(format!("vx-worker-{id}"))
                .stack_size(2 * 1024 * 1024)
                .spawn(move || loop {
                    let job = {
                        let (lock, cv) = &*q;
                        let mut guard = lock.lock().unwrap();
                        while guard.is_empty() && !stop.load(Ordering::Relaxed) {
                            guard = cv.wait(guard).unwrap();
                        }
                        if guard.is_empty() && stop.load(Ordering::Relaxed) {
                            break;
                        }
                        guard.pop().map(|e| e.job)
                    };
                    let Some(job) = job else { break };
                    let fail_tag = job.fail_tag();
                    let t = Instant::now();
                    let done =
                        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> JobResult {
                            match job {
                                Job::MeshBoxels {
                                    coord,
                                    version,
                                    revision,
                                    center,
                                    neighbors,
                                    shapes,
                                    ..
                                } => {
                                    let n = Neighbors {
                                        neg_x: neighbors[0].as_deref(),
                                        pos_x: neighbors[1].as_deref(),
                                        neg_y: neighbors[2].as_deref(),
                                        pos_y: neighbors[3].as_deref(),
                                        neg_z: neighbors[4].as_deref(),
                                        pos_z: neighbors[5].as_deref(),
                                    };
                                    let padded = Padded::new(&center, &n);
                                    let mesh =
                                        vx_mesh::boxels::mesh_boxels(&padded, coord, &shapes);
                                    JobResult::BoxelsMeshed {
                                        coord,
                                        version,
                                        revision,
                                        mesh,
                                        elapsed_us: t.elapsed().as_micros() as u64,
                                    }
                                }
                                #[cfg(test)]
                                Job::Panic { .. } => {
                                    panic!("fallo controlado del worker en una prueba")
                                }
                                Job::GenerateColumn { col, version, .. } => {
                                    let (sections, shapes) = generate_column_shaped_with(
                                        kind,
                                        col[0],
                                        col[1],
                                        seed,
                                        hydro.as_deref(),
                                    );
                                    let sections = sections.into_iter().map(Arc::new).collect();
                                    let elapsed_us = t.elapsed().as_micros() as u64;
                                    if shapes.iter().any(Option::is_some) {
                                        JobResult::ColumnGeneratedShaped {
                                            col,
                                            version,
                                            sections,
                                            shapes,
                                            elapsed_us,
                                        }
                                    } else {
                                        JobResult::ColumnGenerated {
                                            col,
                                            version,
                                            sections,
                                            elapsed_us,
                                        }
                                    }
                                }
                                Job::MeshSection {
                                    coord,
                                    version,
                                    center,
                                    neighbors,
                                    ..
                                } => {
                                    let n = Neighbors {
                                        neg_x: neighbors[0].as_deref(),
                                        pos_x: neighbors[1].as_deref(),
                                        neg_y: neighbors[2].as_deref(),
                                        pos_y: neighbors[3].as_deref(),
                                        neg_z: neighbors[4].as_deref(),
                                        pos_z: neighbors[5].as_deref(),
                                    };
                                    let padded = Padded::new(&center, &n);
                                    let quads = mesh_vegetated(&padded, coord);
                                    JobResult::SectionMeshed {
                                        coord,
                                        version,
                                        quads,
                                        elapsed_us: t.elapsed().as_micros() as u64,
                                    }
                                }
                                Job::SkyColumn { work, .. } => {
                                    // Con tabla de emisión se propaga cielo y bloque en la
                                    // misma unidad de trabajo; sin ella, la ruta P4 intacta.
                                    // El plano de entrada de una banda se calcula aquí, en
                                    // el worker (recorrer lo que hay encima no es gratis), y
                                    // se instala en la propia fuente: sin clonarla.
                                    let mut work = work;
                                    let entry = match &work.band {
                                        Some(band) => work.source.set_entry(Arc::new(
                                            vx_core::sky::entry_plane(&band.above),
                                        )),
                                        None => Ok(()),
                                    };
                                    let result = entry.and_then(|()| match &work.emissions {
                                        Some(table) => {
                                            vx_core::block_light::propagate(&work.source, table)
                                        }
                                        None => vx_core::sky::propagate(&work.source),
                                    });
                                    JobResult::SkyColumnPropagated {
                                        work,
                                        result: Box::new(result),
                                        elapsed_us: t.elapsed().as_micros() as u64,
                                    }
                                }
                                Job::Relight { work, .. } => {
                                    let result = vx_core::relight::relight(&work.input);
                                    JobResult::Relit {
                                        work,
                                        result: Box::new(result),
                                        elapsed_us: t.elapsed().as_micros() as u64,
                                    }
                                }
                                Job::MeshWater { work, .. } => {
                                    let built = water::mesh_work_with(&work, hydro.as_deref());
                                    JobResult::WaterMeshed {
                                        coord: work.coord,
                                        request: work.request,
                                        built,
                                        elapsed_us: t.elapsed().as_micros() as u64,
                                    }
                                }
                                Job::MeshLit { work, .. } => {
                                    let mesh = run_mesh_lit(&work, 0);
                                    JobResult::LitMeshed {
                                        work,
                                        mesh,
                                        elapsed_us: t.elapsed().as_micros() as u64,
                                    }
                                }
                                Job::MeshLitTransition {
                                    work,
                                    transition_faces,
                                    ..
                                } => {
                                    let mesh = run_mesh_lit(&work, transition_faces);
                                    JobResult::LitMeshed {
                                        work,
                                        mesh,
                                        elapsed_us: t.elapsed().as_micros() as u64,
                                    }
                                }
                                Job::HorizonMesh { work, .. } => {
                                    let epoch = work.epoch;
                                    let mesh = work
                                        .run(kind, seed, hydro.as_deref(), &horizon_epoch)
                                        .map(Arc::new);
                                    JobResult::HorizonMeshed {
                                        epoch,
                                        mesh,
                                        elapsed_us: t.elapsed().as_micros() as u64,
                                    }
                                }
                                Job::MacroMesh { work, .. } => {
                                    let out = macro_lod::execute_macro_work(
                                        &work,
                                        kind,
                                        seed,
                                        hydro.as_deref(),
                                        macro_epoch.as_ref(),
                                    );
                                    JobResult::MacroMeshed {
                                        key: work.key,
                                        request: work.request,
                                        epoch: work.epoch,
                                        transition_faces: work.transition_faces,
                                        edit_serial: work.edit_serial,
                                        section: out.section,
                                        extra_sections: out.extra_sections,
                                        mesh: out.mesh,
                                        elapsed_us: t.elapsed().as_micros() as u64,
                                    }
                                }
                            }
                        }));
                    // F5: con tabla de capas, la conversión a vértices también se hace aquí.
                    let done = match (done, &tilemap) {
                        (Ok(r), Some(map)) => {
                            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                prebuild(r, map, t)
                            }))
                        }
                        (done, _) => done,
                    };
                    let result = match done {
                        Ok(r) => r,
                        Err(_) => {
                            eprintln!(
                                "[vx-jobs] panic en un trabajo ({:?}, hilo {}): se descarta y se libera el slot",
                                fail_tag,
                                thread::current().name().unwrap_or("sin nombre")
                            );
                            JobResult::Failed {
                                elapsed_us: t.elapsed().as_micros() as u64,
                                tag: fail_tag,
                            }
                        }
                    };
                    // Primero se libera el hueco de ejecución y después se entrega: así el
                    // cupo nunca cuenta un trabajo ya terminado como si siguiera en marcha.
                    active.fetch_sub(1, Ordering::Relaxed);
                    let _ = tx.send(result);
                })
                .expect("hilo worker");
            handles.push(h);
        }

        Self {
            queue,
            tx,
            rx,
            stop,
            handles,
            seq: AtomicU64::new(0),
            inflight: AtomicU64::new(0),
            active,
            busy_us: AtomicU64::new(0),
            submitted: Default::default(),
            inflight_mult: AtomicU64::new(1),
            result_slack: AtomicU64::new(0),
            mesh_reserve: AtomicU64::new(0),
            macro_epoch,
            horizon_epoch,
            workers,
        }
    }

    /// PR 4 (LOD): actualiza la época compartida del anillo intermedio; los workers que estén
    /// ejecutando trabajos de una época anterior abortan cooperativamente.
    pub fn set_macro_epoch(&self, epoch: u64) {
        self.macro_epoch.store(epoch, Ordering::Relaxed);
    }

    /// PR 4 (LOD): consulta la época actual del anillo intermedio.
    pub fn macro_epoch(&self) -> u64 {
        self.macro_epoch.load(Ordering::Relaxed)
    }

    /// F5: cuántos resultados pueden esperar sin recoger además del cupo de ejecución.
    ///
    /// Con 0 (por defecto) un hueco solo se libera cuando el hilo principal recoge el
    /// resultado, como siempre. Con más, el hueco se libera cuando el worker termina y los
    /// resultados esperan en el canal hasta este tope (memoria acotada).
    pub fn set_result_slack(&self, slack: u64) {
        self.result_slack.store(slack, Ordering::Relaxed);
    }

    /// F5: huecos del cupo reservados para mallas. La generación y la luz solo se aceptan
    /// mientras quede libre al menos esta reserva. Se acota para dejar siempre un hueco a
    /// los demás trabajos.
    pub fn set_mesh_reserve(&self, reserve: u64) {
        self.mesh_reserve.store(reserve, Ordering::Relaxed);
    }

    /// Trabajos encolados o en ejecución (sin contar resultados esperando en el canal).
    pub fn active(&self) -> u64 {
        self.active.load(Ordering::Relaxed)
    }

    /// Multiplicador de trabajos en vuelo por worker. 1 = conservador (CPU en reposo),
    /// 4-8 = exprimir los núcleos mientras el hilo de render respira.
    pub fn set_inflight_mult(&self, mult: u64) {
        self.inflight_mult.store(mult.max(1), Ordering::Relaxed);
    }

    /// Trabajos máximos en vuelo: mantiene la CPU por debajo del 100 % a proposito.
    pub fn max_inflight(&self) -> u64 {
        (self.workers as u64) * self.inflight_mult.load(Ordering::Relaxed)
    }

    pub fn inflight(&self) -> u64 {
        self.inflight.load(Ordering::Relaxed)
    }

    /// ¿Cabe un trabajo de malla? Con margen 0 es exactamente `inflight < cupo`.
    pub fn can_accept(&self) -> bool {
        self.quota().fits_mesh()
    }

    /// ¿Cabe un trabajo de generación o de luz? Además de [`Self::can_accept`], deja libre
    /// la reserva de mallas.
    pub fn can_accept_bulk(&self) -> bool {
        self.quota().fits_bulk()
    }

    /// Foto del cupo en este instante.
    fn quota(&self) -> Quota {
        Quota {
            active: self.active(),
            inflight: self.inflight(),
            max: self.max_inflight(),
            slack: self.result_slack.load(Ordering::Relaxed),
            reserve: self.mesh_reserve.load(Ordering::Relaxed),
        }
    }

    /// Encola un trabajo. Devuelve false si la cola está saturada (o, para generación y
    /// luz, si solo queda la reserva de mallas).
    pub fn submit(&self, job: Job) -> bool {
        let fits = if job.uses_mesh_quota() {
            self.can_accept()
        } else {
            self.can_accept_bulk()
        };
        if !fits {
            return false;
        }
        self.submitted[job.kind().index()].fetch_add(1, Ordering::Relaxed);
        let seq = self.seq.fetch_add(1, Ordering::Relaxed);
        let entry = Entry {
            priority: job.priority(),
            seq,
            job,
        };
        {
            let (lock, cv) = &*self.queue;
            let mut guard = lock.lock().unwrap();
            guard.push(entry);
            self.inflight.fetch_add(1, Ordering::Relaxed);
            self.active.fetch_add(1, Ordering::Relaxed);
            cv.notify_one();
        }
        true
    }

    pub fn try_recv(&self) -> Option<JobResult> {
        match self.rx.try_recv() {
            Ok(r) => {
                self.inflight.fetch_sub(1, Ordering::Relaxed);
                let us = r.elapsed_us();
                self.busy_us.fetch_add(us, Ordering::Relaxed);
                Some(r)
            }
            Err(_) => None,
        }
    }

    /// Trabajos aceptados por el pool de esta familia desde que arrancó (P0-3).
    pub fn submitted(&self, kind: JobKind) -> u64 {
        self.submitted[kind.index()].load(Ordering::Relaxed)
    }

    /// Microsegundos de trabajo acumulados por los workers (para medir utilización).
    pub fn busy_us(&self) -> u64 {
        self.busy_us.load(Ordering::Relaxed)
    }

    pub fn pending_in_queue(&self) -> usize {
        let (lock, _) = &*self.queue;
        lock.lock().unwrap().len()
    }
}

impl Drop for JobSystem {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        {
            let (lock, cv) = &*self.queue;
            let mut guard = lock.lock().unwrap();
            guard.clear();
            cv.notify_all();
        }
        for h in self.handles.drain(..) {
            let _ = h.join();
        }
        drop(self.tx.clone());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn receive_result(jobs: &JobSystem) -> JobResult {
        let deadline = Instant::now() + std::time::Duration::from_secs(15);
        loop {
            if let Some(result) = jobs.try_recv() {
                return result;
            }
            assert!(
                Instant::now() < deadline,
                "el pool no devolvió el resultado"
            );
            thread::sleep(std::time::Duration::from_millis(1));
        }
    }

    #[test]
    fn paisaje_entrega_ocho_secciones_con_la_semilla_del_pool() {
        let jobs = JobSystem::new(1, WorldKind::Scenic, 7);
        assert!(jobs.submit(Job::GenerateColumn {
            col: [-2, 1],
            version: 9,
            priority: 0
        }));
        let JobResult::ColumnGenerated {
            col,
            version,
            sections,
            ..
        } = receive_result(&jobs)
        else {
            panic!("se esperaba una columna de Paisaje");
        };
        assert_eq!((col, version, sections.len()), ([-2, 1], 9, 8));
        let expected = generate_column(WorldKind::Scenic, -2, 1, 7);
        for (actual, expected) in sections.iter().zip(expected) {
            for y in 0..vx_core::SEC {
                for z in 0..vx_core::SEC {
                    for x in 0..vx_core::SEC {
                        assert_eq!(actual.get(x, y, z), expected.get(x, y, z));
                    }
                }
            }
        }
    }

    #[test]
    fn un_panico_libera_el_cupo_y_el_worker_continua() {
        let jobs = JobSystem::new(1, WorldKind::Plain, 42);
        assert!(jobs.submit(Job::Panic { priority: 0 }));
        assert!(!jobs.can_accept());
        assert!(matches!(receive_result(&jobs), JobResult::Failed { .. }));
        assert_eq!(jobs.inflight(), 0);
        assert!(jobs.can_accept());

        assert!(jobs.submit(Job::GenerateColumn {
            col: [0, 0],
            version: 7,
            priority: 0,
        }));
        match receive_result(&jobs) {
            JobResult::ColumnGenerated {
                col,
                version,
                sections,
                ..
            } => {
                assert_eq!(col, [0, 0]);
                assert_eq!(version, 7);
                assert_eq!(sections.len(), COLUMN_HEIGHT as usize);
            }
            _ => panic!("el worker debe completar un trabajo válido después del pánico"),
        }
        assert_eq!(jobs.inflight(), 0);
        assert!(jobs.try_recv().is_none());
    }

    #[test]
    fn varios_panicos_se_notifican_una_vez_y_el_pool_se_recupera() {
        let jobs = JobSystem::new(2, WorldKind::Plain, 42);
        jobs.set_inflight_mult(2);
        for priority in 0..4 {
            assert!(jobs.submit(Job::Panic { priority }));
        }
        assert_eq!(jobs.inflight(), 4);
        for _ in 0..4 {
            assert!(matches!(receive_result(&jobs), JobResult::Failed { .. }));
        }
        assert_eq!(jobs.inflight(), 0);
        assert!(jobs.try_recv().is_none(), "no debe haber fallos duplicados");

        for x in 0..2 {
            assert!(jobs.submit(Job::GenerateColumn {
                col: [x, 0],
                version: 9,
                priority: x as u32,
            }));
        }
        let mut columns = Vec::new();
        for _ in 0..2 {
            match receive_result(&jobs) {
                JobResult::ColumnGenerated { col, version, .. } => {
                    assert_eq!(version, 9);
                    columns.push(col);
                }
                _ => panic!("los dos workers deben seguir procesando trabajos"),
            }
        }
        columns.sort_unstable();
        assert_eq!(columns, vec![[0, 0], [1, 0]]);
        assert_eq!(jobs.inflight(), 0);
        assert_eq!(jobs.pending_in_queue(), 0);
    }

    #[test]
    fn columnas_se_generan_en_paralelo() {
        let js = JobSystem::new(2, WorldKind::Plain, 42);
        let mut submitted = 0;
        for i in 0..12 {
            if js.submit(Job::GenerateColumn {
                col: [i, 0],
                version: 1,
                priority: i as u32,
            }) {
                submitted += 1;
            }
        }
        assert!(submitted > 0, "no se pudo encolar nada");
        let mut got = 0;
        let deadline = Instant::now() + std::time::Duration::from_secs(15);
        while got < submitted && Instant::now() < deadline {
            if let Some(JobResult::ColumnGenerated { sections, .. }) = js.try_recv() {
                assert_eq!(sections.len(), COLUMN_HEIGHT as usize);
                got += 1;
            }
        }
        assert_eq!(got, submitted, "faltan resultados: {got}/{submitted}");
    }

    fn assert_column_matches(
        actual_sections: &[Arc<Section>],
        actual_shapes: &[Option<Arc<vx_core::boxels::ShapeSection>>],
        expected_sections: &[Section],
        expected_shapes: &[Option<Arc<vx_core::boxels::ShapeSection>>],
    ) {
        assert_eq!(actual_sections.len(), expected_sections.len());
        assert_eq!(actual_shapes.len(), expected_shapes.len());
        for (actual, expected) in actual_sections.iter().zip(expected_sections) {
            for y in 0..vx_core::SEC {
                for z in 0..vx_core::SEC {
                    for x in 0..vx_core::SEC {
                        assert_eq!(actual.get(x, y, z), expected.get(x, y, z));
                    }
                }
            }
        }
        for (actual, expected) in actual_shapes.iter().zip(expected_shapes) {
            assert_eq!(
                actual.as_ref().map(Arc::as_ref),
                expected.as_ref().map(Arc::as_ref)
            );
        }
    }

    #[test]
    fn pool_sin_hidrografia_es_identico_a_generate_column_shaped() {
        let seed = 20_261_027;
        for jobs in [
            JobSystem::new(1, WorldKind::VerticalBiomes, seed),
            JobSystem::with_hydro(1, WorldKind::VerticalBiomes, seed, None),
        ] {
            assert!(jobs.submit(Job::GenerateColumn {
                col: [0, 0],
                version: 1,
                priority: 0,
            }));
            let (sections, shapes) = match receive_result(&jobs) {
                JobResult::ColumnGeneratedShaped {
                    sections, shapes, ..
                } => (sections, shapes),
                JobResult::ColumnGenerated { sections, .. } => {
                    let len = sections.len();
                    (sections, vec![None; len])
                }
                _ => panic!("resultado inesperado del pool"),
            };
            let (expected_sec, expected_shp) =
                generate_column_shaped(WorldKind::VerticalBiomes, 0, 0, seed);
            assert_column_matches(&sections, &shapes, &expected_sec, &expected_shp);
        }
    }

    #[test]
    fn pool_con_hidrografia_coincide_con_generate_column_shaped_with() {
        let seed = 20_261_027;
        let stub = Arc::new(vx_core::gen::ChannelStub::new(seed));
        let jobs = JobSystem::with_hydro(
            1,
            WorldKind::VerticalBiomes,
            seed,
            Some(Arc::clone(&stub) as Arc<dyn HydroLayer>),
        );
        assert!(jobs.submit(Job::GenerateColumn {
            col: [0, 0],
            version: 2,
            priority: 0,
        }));
        let (sections, shapes) = match receive_result(&jobs) {
            JobResult::ColumnGeneratedShaped {
                sections, shapes, ..
            } => (sections, shapes),
            JobResult::ColumnGenerated { sections, .. } => {
                let len = sections.len();
                (sections, vec![None; len])
            }
            _ => panic!("resultado inesperado del pool"),
        };

        let (expected_sec, expected_shp) =
            generate_column_shaped_with(WorldKind::VerticalBiomes, 0, 0, seed, Some(stub.as_ref()));
        assert_column_matches(&sections, &shapes, &expected_sec, &expected_shp);

        let (without_hydro, _) = generate_column_shaped(WorldKind::VerticalBiomes, 0, 0, seed);
        let differs = sections.iter().zip(&without_hydro).any(|(a, b)| {
            (0..vx_core::SEC).any(|y| {
                (0..vx_core::SEC)
                    .any(|z| (0..vx_core::SEC).any(|x| a.get(x, y, z) != b.get(x, y, z)))
            })
        });
        assert!(
            differs,
            "la capa de hidrografía debe afectar a la columna generada por el pool"
        );
    }

    #[test]
    fn macro_mesh_con_hidrografia_talla_el_cauce_y_sin_ella_no() {
        use vx_core::gen::hydro::axis_x;
        use vx_core::gen::surface_height;
        use vx_core::lod::{generate_macro_section_with, MacroKey, MacroLevel};

        let seed = 20_261_027;
        let kind = WorldKind::VerticalBiomes;
        let stub = Arc::new(vx_core::gen::ChannelStub::new(seed));
        // Macro-columna ×2 tierra adentro por la que pasa el meandro de prueba.
        let z = 416;
        let axis = axis_x(z);
        let water = surface_height(kind, axis, z, seed) - 1;
        let key = MacroKey::from_world_block(MacroLevel::Step2, [axis, water, z]);
        let run = |hydro: Option<Arc<dyn HydroLayer>>| {
            let jobs = JobSystem::with_hydro(1, kind, seed, hydro);
            let work = Box::new(MacroWork {
                key,
                request: 1,
                epoch: 0,
                transition_faces: 0,
                edit_serial: 0,
                center: None,
                neighbors: Default::default(),
                edits: None,
            });
            assert!(jobs.submit(Job::MacroMesh {
                priority: 1 << 24,
                work,
            }));
            match receive_result(&jobs) {
                JobResult::MacroMeshed { section, .. } => section.expect("sección central"),
                _ => panic!("resultado inesperado del pool"),
            }
        };
        let with = run(Some(Arc::clone(&stub) as Arc<dyn HydroLayer>));
        let without = run(None);
        let expected = generate_macro_section_with(kind, key, seed, Some(stub.as_ref()))
            .expect("sección esperada");
        let plain = generate_macro_section_with(kind, key, seed, None).expect("sin capa");
        let same = |a: &Section, b: &Section| {
            (0..vx_core::SEC).all(|y| {
                (0..vx_core::SEC)
                    .all(|z| (0..vx_core::SEC).all(|x| a.get(x, y, z) == b.get(x, y, z)))
            })
        };
        assert!(
            same(&with, expected.section()),
            "el worker debe pasar la capa a la generación macro"
        );
        assert!(same(&without, plain.section()));
        assert!(
            !same(&with, &without),
            "con capa la macro-sección debe incluir el cauce"
        );
    }

    #[test]
    fn macro_mesh_construye_vertices_en_worker_y_cancela_por_epoca() {
        use vx_core::lod::{MacroKey, MacroLevel};

        let map = Arc::new(TileMap::new());
        let jobs = JobSystem::with_tilemap(1, WorldKind::VerticalBiomes, 42, Some(map));
        let key = MacroKey::new(MacroLevel::Step2, [1, 0, 1]);
        let floor = Arc::new(Section::from_fn(|_, y, _| {
            if y < 16 {
                vx_core::STONE
            } else {
                vx_core::AIR
            }
        }));
        let work = Box::new(MacroWork {
            key,
            request: 1,
            epoch: 0,
            transition_faces: 0,
            edit_serial: 0,
            center: Some(Arc::clone(&floor)),
            neighbors: Default::default(),
            edits: None,
        });
        assert!(jobs.submit(Job::MacroMesh {
            priority: 1 << 24,
            work,
        }));
        let JobResult::MacroMeshed {
            key: out_key,
            request,
            epoch,
            section,
            mesh,
            ..
        } = receive_result(&jobs)
        else {
            panic!("se esperaba MacroMeshed");
        };
        assert_eq!((out_key, request, epoch), (key, 1, 0));
        assert!(section.is_some());
        let MacroMeshPayload::Built(Ok(built)) = mesh else {
            panic!("con tilemap debe devolver Built(Ok(_))");
        };
        let BuiltVertices::Lit(vertices) = built.vertices else {
            panic!("la macro-malla debe producir LitVertex");
        };
        assert!(!vertices.is_empty());
        assert!(!built.indices.is_empty());

        // Al avanzar la época compartida antes de enviar un trabajo con época vieja, el worker
        // cancela cooperativamente sin mallar.
        jobs.set_macro_epoch(5);
        assert_eq!(jobs.macro_epoch(), 5);
        let stale = Box::new(MacroWork {
            key,
            request: 2,
            epoch: 4,
            transition_faces: 0,
            edit_serial: 0,
            center: Some(floor),
            neighbors: Default::default(),
            edits: None,
        });
        assert!(jobs.submit(Job::MacroMesh {
            priority: 1 << 24,
            work: stale,
        }));
        let JobResult::MacroMeshed {
            request,
            epoch,
            mesh,
            ..
        } = receive_result(&jobs)
        else {
            panic!("se esperaba MacroMeshed cancelado");
        };
        assert_eq!((request, epoch), (2, 4));
        assert!(matches!(mesh, MacroMeshPayload::Cancelled));
        assert_eq!(jobs.submitted(JobKind::Macro), 2);
    }

    #[test]
    fn macro_mesh_usa_cupo_bulk_y_respeta_reserva_de_mallas() {
        use vx_core::lod::{MacroKey, MacroLevel};

        let jobs = JobSystem::new(1, WorldKind::VerticalBiomes, 42);
        jobs.set_inflight_mult(2);
        jobs.set_mesh_reserve(1);
        let job = Job::MacroMesh {
            priority: 1 << 24,
            work: Box::new(MacroWork {
                key: MacroKey::new(MacroLevel::Step2, [0, 0, 0]),
                request: 1,
                epoch: 0,
                transition_faces: 0,
                edit_serial: 0,
                center: None,
                neighbors: Default::default(),
                edits: None,
            }),
        };
        assert!(!job.uses_mesh_quota());
        assert!(!job.is_mesh());
        assert_eq!(job.kind(), JobKind::Macro);
        assert_eq!(
            job.fail_tag(),
            FailTag::Macro {
                key: MacroKey::new(MacroLevel::Step2, [0, 0, 0]),
                request: 1,
            }
        );
    }
}

#[cfg(test)]
mod pool_tests;
