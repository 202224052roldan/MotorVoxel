# Arquitectura de Voxelcraft

Resumen de la estructura real del código en el workspace. Las decisiones de diseño y su estado se recogen en [decisiones.md](decisiones.md); las reglas de contribución, en [../AGENTS.md](../AGENTS.md).

## 1. Crates y dependencias

Workspace Rust (edición `2021`, `rust-version` declarada `1.87`, sin verificar; la CI usa 1.99.1, licencia `MIT OR Apache-2.0`, manifiesto en [../Cargo.toml](../Cargo.toml)).

| Crate / paquete | Ruta | Dependencias internas | Dependencias externas principales | Responsabilidad |
|---|---|---|---|---|
| `vx-core` | [../crates/vx-core/src/lib.rs](../crates/vx-core/src/lib.rs) | Ninguna | Ninguna | Bloques, secciones `32³`, paletas, `BoxelEdits`, generación, hidrología, luz, LOD macro, simulación, guardado binario y texturas procedurales. |
| `vx-character` | [../crates/vx-character/src/lib.rs](../crates/vx-character/src/lib.rs) | Ninguna | `glam`, `serde`, `serde-json-core`, `png`, `bytemuck` | Esqueletos rígidos, clips de animación, mallas y movimiento de personajes. |
| `vx-mesh` | [../crates/vx-mesh/src/lib.rs](../crates/vx-mesh/src/lib.rs) | `vx-core` | Ninguna | Malladores (`naive`, `greedy`, `binary`), AO, malla iluminada, piezas finas, follaje, agua, macro-secciones LOD y tiles de horizonte. |
| `vx-render` | [../crates/vx-render/src/lib.rs](../crates/vx-render/src/lib.rs) | `vx-character` | `bytemuck`, `font8x8` | Trait `RenderBackend`, `MeshVertex` (8 B), `LitVertex` (12 B), parámetros de atmósfera/nubes, oclusión CPU y overlay. |
| `vx-jobs` | [../crates/vx-jobs/src/lib.rs](../crates/vx-jobs/src/lib.rs) | `vx-core`, `vx-mesh`, `vx-render` | Ninguna | Pool `JobSystem` con cola por prioridad, reservas de cupo, cancelación por época y conversión opcional de mallas a vértices GPU. |
| `vx-render-wgpu` | [../crates/vx-render-wgpu/src/lib.rs](../crates/vx-render-wgpu/src/lib.rs) | `vx-core`, `vx-render` | `wgpu` 30, `pollster`, `bytemuck` | Único backend gráfico implementado: pipelines WGSL, atlas, arena residente, cielo, nubes, agua, clima, fauna, personajes y horizonte. |
| `vx-game` | [../z_JUEGO/vx-game/src/main.rs](../z_JUEGO/vx-game/src/main.rs) | Todos los `vx-*` | `wgpu`, `pollster`, `winit` 0.30, `glam` 0.34, `toml_edit`, `rodio` 0.22 (opcional en Linux con `audio-linux`) | Binario del juego: ventana, menú, mundos, creativo/clásico, consola, streamer, jugador, máquinas, clima y audio. |
| `vx-import` | [../tools/vx-import/src/main.rs](../tools/vx-import/src/main.rs) | `vx-character` | `glam`, `serde_json` | Utilidad offline que convierte modelos glTF 2.0 / GLB rígidos al formato JSON `vxchar` v1. |

`vx-core`, `vx-mesh`, `vx-jobs`, `vx-render`, `vx-render-wgpu`, `vx-game` y `vx-import` prohíben `unsafe` mediante `#![forbid(unsafe_code)]`. No existe ningún crate de red ni otro backend gráfico distinto de `wgpu`.

## 2. Recorrido de un cuadro

En `WindowEvent::RedrawRequested` ([../z_JUEGO/vx-game/src/main.rs](../z_JUEGO/vx-game/src/main.rs)):

1. Aplica confirmaciones de edición pendientes (`flush_pending_edits`), evalúa luz de mano y herramienta activa, y avanza el reloj visual del juego y el suavizado de FPS.
2. Si está en el menú inicial o esperando el horneado asíncrono de ríos, dibuja esa pantalla y termina el cuadro.
3. Si no hay pantalla abierta, actualiza avatar, máquinas (conducción/demo), física del jugador (`play.update`) y cámara de 1.ª o 3.ª persona (`play.perspective.follow`).
4. Actualiza dirección de vista, ancla del jugador y reloj de guardado en el `Streamer`, y llama a `streamer.update(...)` para recoger resultados de workers/simulación/E/S y despachar trabajo dentro del presupuesto. Sincroniza luego el volumen de oclusión de luces.
5. Configura cámara, fauna (`sync_rabbits`), avance de máquinas (`self.machines.tick`), render del avatar/máquinas, niebla de bioma, modo subacuático, luces dinámicas, clima local (rayos, frentes, precipitación y manto de nieve), atmósfera y nubes.
6. Construye la geometría del overlay (inventario creativo o HUD/consola/menú) y llama a `backend.set_overlay`.
7. Ejecuta `WgpuBackend::render(t)`:
   - Comprueba en depuración que corre en el hilo dueño de la GPU (`ThreadGuard`).
   - Actualiza uniforms (cámara, luces, atmósfera, nubes, cielo nocturno) y la cobertura 3D del horizonte.
   - Graba el pase `world`: terreno opaco/recorte de cerca a lejos (por lotes indirectos en la arena residente o por sección) → cultivos → personajes/máquinas → fauna → horizonte → cielo (o cielo con nubes 2D si la cámara está debajo) → estrellas y luna → agua transparente → disco 2D de nubes si la cámara está encima.
   - Fuera del pase principal: nubes volumétricas (si están activas), pase meteorológico (manto de nieve → rayo → precipitación) y overlay final.

## 3. Hilos y responsabilidades

| Hilo | Dónde se crea | Qué hace |
|---|---|---|
| Principal | Proceso (`winit`) | Bucle de eventos, entrada, jugador, propietario del mapa del `Streamer` y único hilo autorizado para tocar la GPU (`ThreadGuard` en debug). |
| `vx-sim` | [../crates/vx-core/src/sim/runner.rs](../crates/vx-core/src/sim/runner.rs) | Posee el mundo de simulación a 20 Hz con `Pacer` de deadline absoluto. Recibe comandos por `mpsc` y publica resultados por un `sync_channel` acotado con fusión (`Coalesce`). |
| `vx-worker-<id>` | [../crates/vx-jobs/src/lib.rs](../crates/vx-jobs/src/lib.rs) | Por defecto `available_parallelism - 1` (mínimo 1). Ejecuta generación, mallado, luz, agua, macro-secciones LOD, tiles de horizonte y `prebuild` de vértices GPU. Usa `catch_unwind` y devuelve `JobResult::Failed` para no bloquear el cupo. |
| `vx-save` | [../crates/vx-core/src/save/io.rs](../crates/vx-core/src/save/io.rs) | Único hilo de E/S regional (`QUEUE_CAPACITY = 4`). Abre `RegionStore`, codifica `ColumnSave` fuera del tick y del frame, y lee/escribe `.vxrg` y `world.vxed`. |
| `vx-report` | [../z_JUEGO/vx-game/src/report_output.rs](../z_JUEGO/vx-game/src/report_output.rs) | Imprime informes periódicos a salida estándar por `sync_channel(1)` para no frenar el cuadro. |
| Temporales | [../crates/vx-core/src/gen/hydro/cache.rs](../crates/vx-core/src/gen/hydro/cache.rs) y [../z_JUEGO/vx-game/src/stream/wildlife/storage.rs](../z_JUEGO/vx-game/src/stream/wildlife/storage.rs) | Horneado/carga de ríos con cancelación cooperativa (`RiverBakeHandle`) y guardado asíncrono de instantáneas `fauna.v1`. |

## 4. Modelo del mundo

- **Secciones:** cubos de `32³` (`SEC = 32`, `SEC_VOLUME = 32 768`). Orden lineal contiguo en X, luego Z, luego Y: `(y << 10) | (z << 5) | x` ([../crates/vx-core/src/lib.rs](../crates/vx-core/src/lib.rs)).
- **Columnas por tipo de mundo (`WorldKind`):**
  - `Plain`, `Caves`, `City`: 3 secciones (`y = 0..=95`, mar en `40`).
  - `Scenic`: 8 secciones (`y = 0..=255`, mar en `62`).
  - `Vertical`, `VerticalBiomes`, `VerticalScenic`: 33 secciones (`sy = -8..=24`, `y = -256..=799`, mar en `384`, fondo no editable de 2 capas en `-256..=-255`).
- **Paleta:** cada `Section` guarda una paleta local y `PackedIndices` (anchos `0, 1, 2, 4, 8` y `9..=13` si una sección supera 256 ids distintos; `MAX_PALETTE = 8 192`). Una sección uniforme usa ancho `0`. `Section::set` parchea en sitio solo si el id ya está en la paleta.
- **Identificadores y estado:** `BlockId` es `u16` empaquetado como `(material: u8) << 5 | (estado: u5)` (`ID_SPACE = 8 192`). El estado `0` representa el material puro; el estado volátil (nivel de agua, temporizadores) vive en capas paralelas, nunca en el id.
- **Piezas finas del cincel:** `BoxelEdits` y `ShapeSection` ([../crates/vx-core/src/boxels.rs](../crates/vx-core/src/boxels.rs)) almacenan solo celdas editadas o con ramas generadas como cajas disjuntas sobre una rejilla de `1/16` en pasos pares (efectiva `8³` microcubos). Mantiene separada la capa `sections` (efectiva) de `generated` (copia intacta de ramas del generador) para exportar únicamente los cambios del jugador. En el vértice, `POSITION_FLAG` (bit 15 de `pos.x`) marca coordenadas en octavos.

## 5. Generación y ríos

- **Modos jugables** ([../z_JUEGO/vx-game/src/worlds.rs](../z_JUEGO/vx-game/src/worlds.rs)): **Paisaje** (`VerticalScenic`, 20 biomas: 14 base + 6 de Paisaje) y **Clásico** (`VerticalBiomes`, 14 biomas). El núcleo conserva además `Plain`, `Caves`, `City`, `Scenic` y `Vertical` (referencia).
- **Identidad y versiones (`gen_version`):** `WorldKey` reúne semilla, tipo, `gen_version`, rango vertical y número de secciones ([../crates/vx-core/src/world.rs](../crates/vx-core/src/world.rs)). Valores vigentes:
  - Sin ríos: `GEN_VERSION_LEGACY = 1`, `GEN_VERSION_VERTICAL = 2`, `GEN_VERSION_BIOMES = 9`, `GEN_VERSION_VERTICAL_SCENIC = 10`.
  - Con ríos: `base + HydroId`, usando `GEN_VERSION_HYDRO_BASE = 0x0900` (Clásico) y `GEN_VERSION_SCENIC_HYDRO_BASE = 0x0A00` (Paisaje). `GEN_VERSION_HYDRO_MIN = 0x0400` separa mundos con ríos de mundos sin ríos incluso de versiones antiguas.
- **Biomas:** el clima es entero (`u16`) con ruido de borde y jitter determinista ([../crates/vx-core/src/gen/biome.rs](../crates/vx-core/src/gen/biome.rs)), con celdas ampliadas (`TEMP_CELL = 2 560`, `HUM_CELL = 2 048`) en los mundos de biomas vigentes.
- **Red de ríos (`RiverNetwork`, `NETWORK_ID = 6`):** se hornea sobre `HydroGrid` (por defecto `1 024 × 1 024` celdas de `64` bloques, centrada en el origen) mediante sumideros en borde y océano, priority-flood determinista, direcciones D8 y acumulación ([../crates/vx-core/src/gen/hydro/grid.rs](../crates/vx-core/src/gen/hydro/grid.rs)). Traza curvas Catmull-Rom en punto fijo `1/16`, cabeceras por encima del mar (`MIN_SOURCE_ELEV = 10`), semiancho `2..=17`, incisión máxima `60`, talud de ribera (`BANK_WIDTH = 24`), lagos fluviales (`RiverLake`), islotes (`RiverIsland`) y bifurcaciones/deltas (`RiverFork`).
- **Caché de ríos (`.vxrn` v2):** formato binario little-endian con magia `VXRN`, cabecera de 68 B (incluye `NETWORK_ID`, `WorldKind`, `gen_version`, semilla y parámetros), datos de rejilla, puntos, rasgos e índices espaciales, más checksum `u64`. Se guarda en `--rivers-cache` o `<save_dir>/cache` con nombre `rivers-v{fmt}-g{gen}-n{net}-{kind}-s{seed}-p{params}.vxrn`.

## 6. Streaming y anillos LOD

El `Streamer` ([../z_JUEGO/vx-game/src/stream.rs](../z_JUEGO/vx-game/src/stream.rs)) gestiona la carga/descarga alrededor del centro y las anclas, priorizando por distancia y dirección de vista, con ventana vertical por defecto de `5` secciones (`DEFAULT_MESH_HALF = 2`). Resuelve como triviales las secciones uniformes vacías o macizas sin despachar mallado. En mundos de biomas verticales soporta tres anillos visuales:

- **Detalle (`×1`):** secciones completas con luz horneada. Permite una franja exterior sin partición por AO (`--far-no-ao-radius`, `AoMode::Flat`).
- **Intermedio volumétrico (`×2` y `×4`):** macro-secciones de `32³` celdas que cubren `64³` y `128³` bloques ([../crates/vx-core/src/lod/mod.rs](../crates/vx-core/src/lod/mod.rs), [../z_JUEGO/vx-game/src/stream/macro_ring.rs](../z_JUEGO/vx-game/src/stream/macro_ring.rs)). Se generan directamente sin pasar por `×1`, agregan ediciones por mayoría, sellan fronteras (`×1 ↔ ×2`, `×2 ↔ ×4`) con `transition_faces` y se cancelan por época (`macro_epoch`). En modo `Auto`, `×2` llega a `2·R` y `×4` a `3·R`; también admite radios personalizados desde consola.
- **Horizonte:** quadtree de tiles de altura con guarda 2:1 y costura por máscara de bordes ([../crates/vx-mesh/src/horizon.rs](../crates/vx-mesh/src/horizon.rs), [../z_JUEGO/vx-game/src/stream/horizon.rs](../z_JUEGO/vx-game/src/stream/horizon.rs)). Usa `32×32` celdas por hoja con profundidad invertida o `16×16` con profundidad estándar (OpenGL). Se publica de forma atómica por snapshot/época con subida por tandas acotada y cobertura 3D desde el terreno residente.

## 7. Mallado e iluminación

- **Meshers (`vx-mesh`):** `mesh_naive`, `mesh_greedy` y `mesh_binary` mantienen invariante de área total; además existen malladores de follaje, piezas finas (`boxels`), malla iluminada (`lit` con `AoMode::Full` y `AoMode::Flat`, y resolución de cavidades en piezas parciales), agua, macro-secciones (`lod`) y tiles de horizonte (`HorizonVertex` de 12 B).
- **Luz horneada:** `LightSection` ocupa `32 KiB` por sección (`sky` nibble bajo, `block` nibble alto, `0..=15`).
- **Propagación CPU:** `sky` y `block_light` operan sobre un volumen horizontal de `62×62` (32 núcleo + 15 halo) y admiten bandas verticales con plano superior (`AboveColumn`, `entry_plane`). Comparten criterio de transmisión (`0` aire/hierba, `1` agua/hojas/piezas finas, `15` opaco; una celda con piezas finas es opaca solo si tapa una cara `8×8` completa). `relight` recalcula de forma incremental tras ediciones.
- **Formatos de vértice:** `MeshVertex` (8 B legacy: posición `3×u16`, normal 3 bits, capa de textura 13 bits) y `LitVertex` (12 B: `MeshVertex` + `sky` 4 b, `block` 4 b, `ao` 2 b, flags 6 b + `pad` de 16 b para fracciones o agua).
- **Luces dinámicas y oclusión:** hasta `64` luces globales en UBO con selección por sección. La oclusión opcional frente a la rejilla usa un volumen toroidal `R8Uint` de `128×64×128` (1 MiB) centrado en la cámara, con factor de filtro `0.75` para agua/hojas/piezas finas y recorrido DDA tanto en shader como en la referencia CPU ([../crates/vx-render/src/occlusion.rs](../crates/vx-render/src/occlusion.rs)).

## 8. Render (`wgpu`, backends, arena residente, presets)

- **Backends:** solo existe `WgpuBackend`, que construye la instancia con `InstanceDescriptor::new_without_display_handle_from_env()` (permite Vulkan, OpenGL, DX12 o Metal según entorno y drivers). Con horizonte, usa profundidad invertida en backends distintos de GL y profundidad estándar en OpenGL.
- **Atlas de bloques:** `texture_2d_array` de `32×32×256` en `Rgba8UnormSrgb` con 6 niveles de mip (capacidad lógica de ~1,33 MiB), subida con `write_texture` y soporte de recarga de capa en caliente.
- **Arena residente (`terrain_batch.rs`):** páginas de 64 MiB de vértices y 32 MiB de índices (hasta 8 páginas) para el terreno `×1`. Solo se activa en Vulkan cuando el adaptador soporta `INDIRECT_FIRST_INSTANCE` e `INDIRECT_EXECUTION`, con horizonte, ruta iluminada y flags de calidad activos; las secciones afectadas por luces dinámicas se apartan y se dibujan con el pipeline de luces. En el resto de casos cada sección usa buffers dedicados.
- **Nubes:** capa 2D en `y = 800` (integrada en el cielo desde abajo o disco de 32 lados desde arriba) y modo volumétrico en la banda `y = 600..=780` con raymarch a `÷4` por eje, historia temporal a `÷2` y capa 2D lejana en `y = 690` a partir de `D_max` (`3 200` por defecto). En OpenGL se fuerza la capa 2D. En Mundo Clásico el clima fija otras alturas ([clima.md](clima.md)).
- **Presets gráficos** ([../z_JUEGO/vx-game/src/graphics.rs](../z_JUEGO/vx-game/src/graphics.rs)):

| Preset | Radio `×1` | Horizonte | Calidad de luz | Persp. aérea | Luces/secc. | Oclusión | Sin AO desde | Presupuesto streaming |
|---|---|---|---|---|---|---|---|---|
| `bajo` | 4 | Apagado | No | No | 4 | No | — | 2 ms (orientativo) |
| `medio` | 6 | Apagado | Parcial | Sí | 8 | No | — | 2 ms (orientativo) |
| `alto` | 8 | 4 096 b | Todas | Sí | 16 | No | r = 4 | 8 ms (orientativo) |
| `ultra` | 10 (12 sin LOD) | 8 192 b | Todas | Sí | 32 | Sí | r = 4 | 8 ms (orientativo) |

`auto` asigna `alto` a GPU dedicada, `medio` a integrada/virtual fuera de OpenGL y `bajo` a integrada en OpenGL, CPU o desconocida.

## 9. Simulación a 20 Hz

El hilo `vx-sim` ejecuta cada tick (`TICK_HZ = 20`, `TICK_US = 50 000`) mediante un único recorrido de `Phase::ALL` ([../crates/vx-core/src/sim/mod.rs](../crates/vx-core/src/sim/mod.rs)):

`Inputs` → `Scheduled` → `RandomTicks` → `Blocks` → `Entities` → `Interaction` → `LightWeather` → `Publish`.

El `Pacer` usa deadline absoluto y limita la recuperación a `MAX_CATCH_UP_TICKS = 3`; el tiempo sobrante se descarta y se contabiliza.

- **Scheduler y eventos:** niveles `L0` (48/56 b, cada tick), `L1` (128/144 b, cada 4), `L2` (512/544 b, cada 20) y `L3` (dormido), con recálculo escalonado cada 20 ticks. `EventQueue` ordena por `(at_tick, seq)` con tope `EVENTS_PER_TICK_CAP = 4 096`.
- **Agua (`WaterSim`):** capa `u8` dispersa por sección (nivel `0..=7`, bit cayendo, bit fuente). El agua generada actúa como fuente implícita (sin reservar capa en reposo). Paso Jacobi ordenado por `(y, z, x)`, periodo `1` tick para agua (`FluidProps::WATER`) y tope `FRAME_STEP_CAP = 4 096` celdas por paso en el juego.
- **Degradación de bloques:** transforma `CLAY` en `SAND` al contacto con agua mediante evento local `kind = 2`, demora determinista `20..=119` ticks y tope de `64` bloques y `2` secciones por tick ([../crates/vx-core/src/sim/degrade.rs](../crates/vx-core/src/sim/degrade.rs)).
- **Cultivos:** viven en `PlantField` (la celda de terreno permanece en aire). Solo existe trigo (`Species::Wheat`), 7 etapas de `1 200..=1 599` ticks, evento `kind = 1` y avance cerrado equivalente cerca/lejos ([../crates/vx-core/src/sim/plants.rs](../crates/vx-core/src/sim/plants.rs)).
- **Fauna:** perfiles en [../entidades/perfiles.toml](../entidades/perfiles.toml) (conejos, lobos y linces) con reloj entero compartido entre individuos activos y cohortes regionales ([../z_JUEGO/vx-game/src/stream/wildlife.rs](../z_JUEGO/vx-game/src/stream/wildlife.rs)).
- **Máquinas:** 18 tipos `Kind` ([../crates/vx-core/src/sim/machines.rs](../crates/vx-core/src/sim/machines.rs)) agrupados en fábrica cinemática (`Factory`, formatos `VXF1`/`VXF2` con calendario perezoso), carros, herramientas (pistón, taladro, segadora), anclas y transporte recto (`Shuttle`).
- **Clima:** deriva y cobertura en enteros Q16.16 cerrados respecto a `(semilla, tick)` ([../crates/vx-core/src/sim/weather.rs](../crates/vx-core/src/sim/weather.rs)); en `VerticalBiomes` se añaden frentes regionales, precipitación, rayos y manto de nieve visual.

## 10. Guardado y compatibilidad

Cada mundo en `mundos/<carpeta>/` almacena:

| Archivo | Formato | Contenido |
|---|---|---|
| `mundo.txt` | Texto `clave = valor` (`formato = 1`) | Nombre, semilla, tipo (Paisaje/Clásico), modo (clásico/creativo), ríos y metadatos. |
| `world.vxed` | Binario con checksum | Manifiesto con `WorldKey`, reloj global y resto del reloj del agua. |
| `r.<rx>.<rz>.vxrg` | `VXRG` v1 + `VXED` (v1/v2/v3) + checksum | Regiones de `16×16` columnas. `VXED` emite la versión mínima: v1 ediciones (delta o RLE completo), v2 añade `PendingEvent`, v3 añade capas y frente de agua. |
| `jugador.txt` | Texto `clave = valor` | Posición, mirada, vuelo, barra rápida, reloj de juego y registros de mecanismos (`f11`). |
| `fauna.v1` | Texto versionado | Instantánea de fauna y poblaciones regionales. |
| `ajustes.txt` | Texto `clave = valor` | Preferencias del cliente (en `--save-dir` o en el directorio de trabajo). |
| `cache/rivers-*.vxrn` | `VXRN` v2 + checksum | Caché opcional de la red de ríos. |

La escritura es atómica y al abrir se limpian temporales `.tmp` propios huérfanos. `WorldKey::same_world` exige coincidencia exacta de semilla, tipo, `gen_version` y rango vertical; los mundos de versiones anteriores del generador se listan como «versión antigua» y no se abren (sin migración automática).

## 11. Determinismo

- Colecciones ordenadas (`BTreeMap`/`BTreeSet`) en simulación y guardado; `EventQueue` ordenada por `(at_tick, seq)`. Los mapas con hasher rápido se usan solo para búsquedas por clave, nunca para decidir orden.
- Semillas explícitas y hashes enteros (`mix`, SplitMix64, FNV-1a) en biomas, cultivos, degradación, clima y ríos.
- Aritmética entera o de punto fijo en reloj de ticks (`u64` µs), `alpha`, clima (Q16.16), ríos (`1/16`), cuerpos (`FIXED_ONE`) y máquinas.
- **Matiz:** el relieve heredado de Paisaje/Vertical y las cuevas siguen usando `f32`; su equivalencia bit a bit entre plataformas distintas no está verificada.

## 12. Limitaciones actuales verificables

- **Sin multijugador ni red:** no hay crates de transporte ni sincronización en el workspace.
- **Solo backend `wgpu`:** el backend alternativo en Vulkan puro no existe en el repositorio.
- **Máquinas y física:** no hay física rígida ni aerodinámica; el transporte ferroviario (`Shuttle`) es cinemático en línea recta, sin curvas Bézier, desvíos ni consumo de combustible.
- **Agua y degradación:** la corriente del río (`RiverSample::flow`) no empuja al jugador ni a objetos; la degradación automática solo transforma `CLAY → SAND`.
- **Cultivos y biomas:** solo existe trigo; los frentes de clima, precipitación, rayos y manto de nieve están acotados a `VerticalBiomes`.
- **Regiones especiales de Paisaje:** el tamaño de celda en [../crates/vx-core/src/gen/scenic/biomes/regions.rs](../crates/vx-core/src/gen/scenic/biomes/regions.rs) sigue en `256` bloques.
- **Cincel:** la rejilla efectiva es de `1/8` (`STEPS = 8`, pasos pares sobre `1/16`), no `1/16`.
- **Sombras y oclusión:** no hay sombras del sol, shadow maps ni cubemaps; la oclusión de luces móviles se limita al volumen `128×64×128` alrededor de la cámara.
- **Compatibilidad de mundos:** no hay migración automática para mundos de `gen_version` anteriores.
- **Cobertura de `#![forbid(unsafe_code)]`:** presente en todos los crates salvo `vx-character`, que tampoco usa `unsafe`.
