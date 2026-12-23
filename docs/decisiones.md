# Decisiones de arquitectura (ADR-001 a ADR-011)

Resumen de las decisiones vigentes, contrastadas con el código actual del repositorio. Se conservan los identificadores `ADR-001` a `ADR-011` porque el código los referencia. Para la vista global del sistema, consulta [arquitectura.md](arquitectura.md).

| ADR | Estado | Relación |
|---|---|---|
| ADR-001 | Aceptada | Base de agua, ríos y degradación local |
| ADR-002 | Aceptada | Alcance general y compromisos de diseño |
| ADR-003 | Aceptada | Criterio de materialización modificado por ADR-008 |
| ADR-004 | Aceptada | Modelo de dos anillos revisado por ADR-009 |
| ADR-005 | **Propuesta** | Protocolo de excepción sobre formato y lints de contratos |
| ADR-006 | Aceptada | Rango vertical, estado en `BlockId` y luz por bandas |
| ADR-007 | Aceptada | Reabre la política sin sombras de ADR-002 solo para luces móviles |
| ADR-008 | Aceptada | Modifica el criterio de materialización de ADR-003 |
| ADR-009 | Aceptada | Revisa el LOD lejano de ADR-004 (tres anillos) |
| ADR-010 | Aceptada | Nubes híbridas por preset y cielo analítico |
| ADR-011 | Aceptada | Reemplazo del terreno/biomas/ríos v2 y herramientas de consola |

## ADR-001 · Agua y ríos

**Estado:** Aceptada.

- **Decisión:** los ríos se hornean durante la generación (no se erosiona el terreno en tiempo de ejecución) y se simulan localmente solo cuando algo los altera. Los bloques se degradan mediante eventos locales deterministas y no por barrido de volumen. El estado volátil del agua va en capas `u8` paralelas, no en el id de bloque.
- **Motivo:** la erosión continua obliga a remallar y reescribir terreno constantemente; el enfoque local mantiene coste casi nulo en reposo y determinismo total.
- **Consecuencia en el código:** `RiverNetwork` en [../crates/vx-core/src/gen/hydro/network.rs](../crates/vx-core/src/gen/hydro/network.rs), `WaterSim` en [../crates/vx-core/src/water.rs](../crates/vx-core/src/water.rs) (capa `u8` dispersa y paso Jacobi ordenado por `(y, z, x)`), y `degrade.rs` en [../crates/vx-core/src/sim/degrade.rs](../crates/vx-core/src/sim/degrade.rs) (límite de 2 secciones por tick).
- **No implementado:** degradaciones adicionales más allá de `CLAY → SAND` (tierra a barro, piedra gastada, cultivos ahogados), barcas navegables y empuje de corriente sobre jugador/objetos. La erosión en tiempo de ejecución sigue rechazada.

## ADR-002 · Cuestionario y alcance

**Estado:** Aceptada (la política sin sombras queda matizada por ADR-007 solo para luces móviles).

- **Decisión:** fijó el alcance inicial (explorar, construir, texturas y luz), un pack de texturas fijo por partida, cámara en 1.ª y 3.ª persona desde el inicio, LOD lejano, capa de ediciones persistente, simulación por anillos, micro-bloques progresivos y un presupuesto de memoria estricto en GPU integrada.
- **Motivo:** ordenar el desarrollo por mecánicas de juego y escalonar las peticiones más costosas para no bloquear el proyecto.
- **Consecuencia en el código:** `EditLog`/`RegionStore` en [../crates/vx-core/src/save/mod.rs](../crates/vx-core/src/save/mod.rs), atlas `texture_2d_array` único, cámara 1.ª/3.ª persona y personaje rígido (`vx-character`), cincel a `1/8`, luces dinámicas configurables por preset y v1 sin mapas de sombras solares.
- **No implementado:** multijugador (LAN, dedicado o transporte QUIC), aceleración del tick hasta 60–200 Hz (fijo en `20 Hz`), física rígida y aerodinámica, tamaño ilimitado de vehículos, raíles curvos Bézier con pendientes, micro-bloques de `1/16`, agrupamiento (*clustering*) por encima de 32 luces por sección, animación con *skinning* y empuje por corriente de río.

## ADR-003 · Simulación global

**Estado:** Aceptada (el criterio de materialización fue dividido por ADR-008).

- **Decisión:** separar el estado simulado de los bloques cargados mediante cuatro niveles de actividad (`L0`–`L3`), anclas (`Anchor`), un hilo dedicado (`vx-sim`) y una única regla determinista de avance aplicable tanto cerca como en diferido al cargar una zona dormida.
- **Motivo:** la simulación en GPU no encaja con lógica ramificada de pocos datos y un proceso separado añade serialización innecesaria; el hilo dedicado acota el coste sin bloquear el render.
- **Consecuencia en el código:** [../crates/vx-core/src/sim/runner.rs](../crates/vx-core/src/sim/runner.rs) posee el mundo a 20 Hz; `Scheduler` y `AnchorSet` en [../crates/vx-core/src/sim/schedule/mod.rs](../crates/vx-core/src/sim/schedule/mod.rs) aplican histéresis (`48/56`, `128/144`, `512/544` bloques); cultivos, fábricas y fauna usan funciones enteras equivalentes cerca y lejos.
- **No implementado:** multijugador y múltiples anclas de jugadores remotos, trenes sobre grafos globales arbitrarios y consolidación automática de zonas dormidas con reloj dedicado más allá del guardado periódico de 30 s.

## ADR-004 · Trenes y LOD lejano

**Estado:** Aceptada (el diseño de dos anillos visuales fue revisado por ADR-009).

- **Decisión:** parametrizar las vías de tren por longitud de arco con integración exacta por tramos (para evitar deriva de Euler entre simulación cercana y saltos lejanos) y reemplazar mallas lejanas fijas por un árbol de tiles de alturas con guarda 2:1, costura por máscara y publicación atómica, usando el pool único `vx-jobs` y sin limitar índices a `u16`.
- **Motivo:** la integración exacta mantiene determinismo entre saltos y ticks; el quadtree evita costuras y evita duplicar pools de trabajo.
- **Consecuencia en el código:** el horizonte actual en [../crates/vx-mesh/src/horizon.rs](../crates/vx-mesh/src/horizon.rs) y [../crates/vx-render-wgpu/src/horizon.rs](../crates/vx-render-wgpu/src/horizon.rs) implementa el quadtree 2:1, publicación atómica por snapshot e índices `u32` dentro de `vx-jobs`, ya integrado en el modelo de tres anillos de ADR-009.
- **No implementado:** curvas Bézier con LUT de longitud de arco, aceleración/frenado exacto por tramos, consumo de combustible en trenes (hoy `Shuttle` en [../crates/vx-core/src/sim/machines/transit.rs](../crates/vx-core/src/sim/machines/transit.rs) es cinemático y recto), múltiples anclas de jugadores remotos y mallas de árboles/rocas en el horizonte.

## ADR-005 · Formato y lints en contratos

**Estado:** **Propuesta** (pendiente de revisión bajo el protocolo de excepción de [../AGENTS.md](../AGENTS.md); no altera decisiones aceptadas).

- **Decisión propuesta:** aplicar `rustfmt` a los contratos protegidos y hacer dos ajustes mecánicos de Clippy (nombrar el tipo de tabla `GoldenEntry` y sustituir indexado por rango por `iter().enumerate()`) sin cambiar valores esperados, goldens, semillas ni aserciones.
- **Motivo:** permitir pasar los controles obligatorios de formato y lints sin desactivar reglas ni alterar la red de seguridad de los contratos.
- **Consecuencia en el código:** afecta solo a la legibilidad y comprobación estática de archivos `crates/*/tests/contrato_*.rs`, sin impacto en datos guardados ni en comportamiento observable.
- **Situación:** los contratos actuales pasan `cargo fmt --check` y Clippy en la CI. Falta cerrar formalmente la propuesta.

## ADR-006 · Mundo vertical

**Estado:** Aceptada.

- **Decisión:** mantener secciones de `32³`, codificar estado estable dentro de `BlockId` (`material << 5 | estado`, 13 bits en `u16`), ampliar el rango vertical a `-256..=+799` (33 secciones, `sy = -8..=24`, nivel del mar en `384`, fondo no editable de 2 capas en `-256..=-255`), introducir `WorldSpec`/`WorldKey` con `gen_version` y propagar la luz por bandas verticales con perfil superior.
- **Motivo:** desbloquear exploración vertical y estado por bloque con memoria acotada, sin multiplicar draw calls ni romper los formatos de vértice.
- **Consecuencia en el código:** [../crates/vx-core/src/lib.rs](../crates/vx-core/src/lib.rs) define `BlockId` y paletas hasta `8 192` entradas; [../crates/vx-core/src/world.rs](../crates/vx-core/src/world.rs) define `WorldSpec`/`WorldKey`; [../crates/vx-core/src/sky.rs](../crates/vx-core/src/sky.rs) incorpora `AboveColumn` y `entry_plane` para propagación por bandas.
- **No implementado:** canales de luz de 3 bits (se mantienen en 4 bits por canal) y eliminación del tope de altura (`1 024` bloques) para una sola llamada sin banda en `SkyColumnSource`.

## ADR-007 · Oclusión de luces móviles

**Estado:** Aceptada (reabre la decisión sin sombras de ADR-002 únicamente para las luces móviles; no afecta a sombras solares ni mapas de sombras).

- **Decisión:** añadir, de forma opcional (`--light-occlusion`), un volumen toroidal `R8Uint` de `128×64×128` (1 MiB) alrededor de la cámara con los costes de transmisión de la luz de cielo, y recorrer la rejilla mediante DDA en el fragment shader (y en una referencia CPU) aplicando factor `0.75` para agua, hojas y piezas finas.
- **Motivo:** evitar que las antorchas y luces móviles atraviesen paredes, suelos y techos sin reenviar geometría adicional.
- **Consecuencia en el código:** referencia CPU en [../crates/vx-render/src/occlusion.rs](../crates/vx-render/src/occlusion.rs), sincronización en el streamer, shaders separados y activación por defecto solo en el preset `ultra` ([../z_JUEGO/vx-game/src/graphics.rs](../z_JUEGO/vx-game/src/graphics.rs)).
- **No implementado:** sombras del sol, shadow maps, cubemaps, sombras suaves y oclusión fuera del volumen de `128×64×128` alrededor de la cámara.

## ADR-008 · Criterio de materialización

**Estado:** Aceptada (modifica el criterio de materialización y llegada a pantalla de ADR-003).

- **Decisión:** dividir el antiguo requisito único en dos métricas independientes: (a) materialización (nunca mostrar el mundo antiguo sin ediciones y sin añadir latencia frente a una columna nueva) y (b) latencia de streaming hasta pantalla en el anillo cercano, sin huecos ni tirones.
- **Motivo:** al mover la cámara, la cola de mallado domina el tiempo total; separar ambos criterios permite validar la persistencia sin atribuirle costes del streamer.
- **Consecuencia en el código:** las columnas con ediciones importan su estado antes de mallarse y `z_JUEGO/vx-game/src/stream/mat.rs` instrumenta la materialización en el streamer.
- **No implementado / sin verificar:** las mediciones de percentil de latencia en ambos perfiles de GPU (dedicada e integrada) siguen pendientes.

## ADR-009 · LOD en tres anillos

**Estado:** Aceptada (revisa el modelo de dos anillos visuales de ADR-004).

- **Decisión:** organizar el terreno visible en tres anillos: (1) detalle `×1` (con franja exterior opcional sin partición de AO), (2) intermedio volumétrico con macro-secciones `32³` a paso `×2` y `×4` generadas directamente, ediciones agregadas por mayoría y caras de transición, y (3) horizonte de alturas con cobertura 3D y cancelación por época en `vx-jobs`.
- **Motivo:** en mundos verticales con volúmenes suspendidos un campo de alturas a media distancia pierde pilares y acantilados; el anillo volumétrico sella la geometría 3D y reduce triángulos y draws.
- **Consecuencia en el código:** [../crates/vx-core/src/lod/mod.rs](../crates/vx-core/src/lod/mod.rs), [../crates/vx-mesh/src/lod.rs](../crates/vx-mesh/src/lod.rs), [../z_JUEGO/vx-game/src/stream/macro_ring.rs](../z_JUEGO/vx-game/src/stream/macro_ring.rs) y [../z_JUEGO/vx-game/src/stream/horizon.rs](../z_JUEGO/vx-game/src/stream/horizon.rs), más presets en `graphics.rs`.
- **No implementado:** vegetación/features en el horizonte y validación de presupuestos de memoria/fps en GPU integrada con OpenGL (el horizonte sigue apagado por defecto en `bajo` y `medio`).

## ADR-010 · Nubes híbridas

**Estado:** Aceptada.

- **Decisión:** mantener un cielo analítico y un mapa de clima único para todos los presets; usar capa 2D en `y = 800` en `bajo`, `medio` y en OpenGL, y nubes volumétricas en la banda `y = 600..=780` (con transición a capa lejana a partir de `D_max`) en `alto` y `ultra`. El desplazamiento por viento se calcula en enteros.
- **Motivo:** las nubes volumétricas permiten montañas asomando sobre el mar de nubes en GPU dedicada sin penalizar a GPU integrada ni a OpenGL.
- **Consecuencia en el código:** [../crates/vx-core/src/sim/weather.rs](../crates/vx-core/src/sim/weather.rs) (enteros Q16.16), [../crates/vx-render/src/clouds.rs](../crates/vx-render/src/clouds.rs), [../crates/vx-render/src/clouds/volumetric.rs](../crates/vx-render/src/clouds/volumetric.rs) y [../crates/vx-render-wgpu/src/clouds_volume.rs](../crates/vx-render-wgpu/src/clouds_volume.rs). La capa 2D lejana del raymarch se sitúa en `y = 690` (`CLOUD_BAND_MID`) con `CLOUD_D_MAX = 3 200` para suavizar el horizonte; el cielo nocturno analítico acompaña en `night_sky.rs`.
- **No implementado:** modelo atmosférico físico con LUT (descartado expresamente) y nubes volumétricas en OpenGL (se fuerza la capa 2D).

## ADR-011 · Generación v2

**Estado:** Aceptada (incluye las ampliaciones de ríos y de consola de exploración/LOD).

- **Decisión:** reemplazar el terreno anterior de Clásico y Paisaje por un relieve con régimen de llanuras/colinas/cordilleras, biomas mucho más amplios, regiones especiales de Paisaje más grandes y escasas, ríos con cabecera alta y salida 100 % marina (con lagos fluviales, islotes, bifurcaciones/deltas, clases de anchura mayores y caché `.vxrn` v2), rechazo explícito de mundos antiguos sin migración y comandos de consola para `locate` avanzado (`locate rio`, interior de parches) y control independiente de anillos LOD.
- **Motivo:** obtener llanuras amplias, menos microbiomas fragmentados, ríos encajados en el terreno y herramientas cómodas de inspección.
- **Consecuencia en el código:** `GEN_VERSION_BIOMES = 9`, `GEN_VERSION_VERTICAL_SCENIC = 10` (`0x0900`/`0x0A00` con ríos) en [../crates/vx-core/src/world.rs](../crates/vx-core/src/world.rs); clima ampliado en [../crates/vx-core/src/gen/biome.rs](../crates/vx-core/src/gen/biome.rs); `NETWORK_ID = 6`, `MIN_SOURCE_ELEV = 10`, `MAX_HALF_WIDTH = 17`, `RiverLake`, `RiverIsland`, `RiverFork` y `.vxrn` v2 en [../crates/vx-core/src/gen/hydro/cache.rs](../crates/vx-core/src/gen/hydro/cache.rs) y `network.rs`; aviso «versión antigua» en [../z_JUEGO/vx-game/src/worlds.rs](../z_JUEGO/vx-game/src/worlds.rs); `find_biome_interior` y comandos `locate rio`/`lod` en [../z_JUEGO/vx-game/src/locate.rs](../z_JUEGO/vx-game/src/locate.rs) y [../z_JUEGO/vx-game/src/console/exec.rs](../z_JUEGO/vx-game/src/console/exec.rs); ejemplos `terreno_medida` y `rios_encaje` en `crates/vx-core/examples/`.
- **No implementado / sin verificar:** en [../crates/vx-core/src/gen/scenic/biomes/regions.rs](../crates/vx-core/src/gen/scenic/biomes/regions.rs) la celda de regiones especiales de Paisaje sigue en `256` bloques (no ampliada al rango propuesto de `768–1 024`).
