# Mapa de funciones de Voxelcraft

Índice práctico para ubicar código, shaders, datos configurables y pruebas en el repositorio.
Para cambiar o entender algo, consulta primero la tabla rápida y luego abre la sección del tema.
Los nombres de archivos se enlazan con rutas relativas desde la raíz; los símbolos se citan tal cual aparecen en el código.

## Mapa de crates

Workspace definido en [Cargo.toml](Cargo.toml) (edición 2021, `rust-version` declarada `1.87`, sin verificar; la CI usa 1.99.1, licencia `MIT OR Apache-2.0`).

| Crate | Ruta | Qué hace | Depende de (workspace) | Dependencias externas |
|---|---|---|---|---|
| `vx-core` | [crates/vx-core/Cargo.toml](crates/vx-core/Cargo.toml) | Bloques, paleta 32³, generación, biomas, ríos, luz, guardado, simulación, cielo y recetas de texturas | Ninguna | Ninguna |
| `vx-character` | [crates/vx-character/Cargo.toml](crates/vx-character/Cargo.toml) | Esqueleto rígido, clips, validación de modelos/prendas/skins y horneado a malla | Ninguna | `glam`, `serde`, `serde-json-core`, `png`, `bytemuck` |
| `vx-mesh` | [crates/vx-mesh/Cargo.toml](crates/vx-mesh/Cargo.toml) | Mallado de secciones, AO, piezas finas, vegetación, agua, LOD macro y tiles del horizonte | `vx-core` | Ninguna |
| `vx-render` | [crates/vx-render/Cargo.toml](crates/vx-render/Cargo.toml) | Trait `RenderBackend`, formatos de vértice, atmósfera, nubes, luces, oclusión y overlay 2D | `vx-character` | `bytemuck`, `font8x8` |
| `vx-jobs` | [crates/vx-jobs/Cargo.toml](crates/vx-jobs/Cargo.toml) | Pool de hilos CPU para generación, luz, reluz, mallado, agua, LOD macro y horizonte | `vx-core`, `vx-mesh`, `vx-render` | Ninguna |
| `vx-render-wgpu` | [crates/vx-render-wgpu/Cargo.toml](crates/vx-render-wgpu/Cargo.toml) | Backend `wgpu`, pipelines, shaders WGSL, atlas de texturas, agua, nubes, fauna y personajes | `vx-core`, `vx-render` | `wgpu`, `pollster`, `bytemuck` |
| `vx-game` | [z_JUEGO/vx-game/Cargo.toml](z_JUEGO/vx-game/Cargo.toml) | Binario del juego: ventana, bucle, jugador, menús, consola, streaming, máquinas, clima y audio | Los 6 crates anteriores | `wgpu`, `pollster`, `winit`, `glam`, `toml_edit`, `rodio` (opcional en Linux: `audio-linux`) |
| `vx-import` | [tools/vx-import/Cargo.toml](tools/vx-import/Cargo.toml) | Herramienta CLI que convierte modelos glTF 2.0/GLB rígidos al formato JSON de `vx-character` | `vx-character` | `glam`, `serde_json` |

---

## Tabla rápida: Quiero… → Empieza por

| Quiero… | Empieza por |
|---|---|
| Añadir o cambiar un flag de arranque | [z_JUEGO/vx-game/src/main.rs](z_JUEGO/vx-game/src/main.rs) (`Args`, `parse_args_with`) |
| Entender el bucle de ventana y frame | [z_JUEGO/vx-game/src/main.rs](z_JUEGO/vx-game/src/main.rs) (`App`, `about_to_wait`) |
| Añadir un bloque nuevo | [crates/vx-core/src/lib.rs](crates/vx-core/src/lib.rs) (`block_id`), [crates/vx-core/src/tex/mod.rs](crates/vx-core/src/tex/mod.rs) (`TileId`, `TileMap`), [z_JUEGO/vx-game/src/inventory.rs](z_JUEGO/vx-game/src/inventory.rs) (`BLOCK_CATALOG`) |
| Cambiar texturas procedurales o estilos | [crates/vx-core/src/tex/recipes.rs](crates/vx-core/src/tex/recipes.rs), [crates/vx-core/src/tex/minefast.rs](crates/vx-core/src/tex/minefast.rs) (`render_layer`) |
| Usar o exportar un pack de texturas TGA | [crates/vx-render-wgpu/src/texture_source.rs](crates/vx-render-wgpu/src/texture_source.rs) (`TextureSource`), [crates/vx-render-wgpu/examples/texture_pack.rs](crates/vx-render-wgpu/examples/texture_pack.rs) |
| Añadir un bloque emisivo (brillo propio) | [z_JUEGO/vx-game/src/emissive.rs](z_JUEGO/vx-game/src/emissive.rs) (`materials`, `table`) |
| Añadir una receta de máquina | Crear un `.toml` en `assets/maquinas/` (ejemplo: [assets/maquinas/trituradora.toml](assets/maquinas/trituradora.toml)); se carga en [z_JUEGO/vx-game/src/machines/catalog.rs](z_JUEGO/vx-game/src/machines/catalog.rs) |
| Añadir un comando de consola | [z_JUEGO/vx-game/src/console.rs](z_JUEGO/vx-game/src/console.rs) (`Command`, `parse`), [z_JUEGO/vx-game/src/console/exec.rs](z_JUEGO/vx-game/src/console/exec.rs) (`run_command`) |
| Cambiar controles o sensibilidad de ratón | [z_JUEGO/vx-game/src/first_person.rs](z_JUEGO/vx-game/src/first_person.rs) (`FirstPerson`, `MOUSE_SENSITIVITY`) |
| Ajustar física, salto, vuelo o colisión | [z_JUEGO/vx-game/src/player.rs](z_JUEGO/vx-game/src/player.rs) (`Player`, `STEP`) |
| Cambiar cámara en tercera persona | [z_JUEGO/vx-game/src/perspective.rs](z_JUEGO/vx-game/src/perspective.rs) (`Perspective`, `clearance`) |
| Modificar construcción o el cincel 1/16 | [z_JUEGO/vx-game/src/building.rs](z_JUEGO/vx-game/src/building.rs) (`BuildTool`, `building_key`) |
| Cambiar pestañas o búsqueda del creativo | [z_JUEGO/vx-game/src/catalog.rs](z_JUEGO/vx-game/src/catalog.rs) (`Catalog`, `TABS`), [z_JUEGO/vx-game/src/ui/creative.rs](z_JUEGO/vx-game/src/ui/creative.rs) |
| Añadir un sonido o efecto de audio | [z_JUEGO/vx-game/src/audio.rs](z_JUEGO/vx-game/src/audio.rs) (`Cue`, `cue_for`) |
| Cambiar presets gráficos (`bajo`..`ultra`) | [z_JUEGO/vx-game/src/graphics.rs](z_JUEGO/vx-game/src/graphics.rs) (`GraphicsPreset`, `PresetSettings`) |
| Añadir un ajuste persistente al menú | [z_JUEGO/vx-game/src/settings.rs](z_JUEGO/vx-game/src/settings.rs) (`Settings`), [z_JUEGO/vx-game/src/ui/screens.rs](z_JUEGO/vx-game/src/ui/screens.rs) (`Screen`) |
| Cambiar el HUD, la mira o el panel F3 | [z_JUEGO/vx-game/src/hud.rs](z_JUEGO/vx-game/src/hud.rs) (`Hud`, `build_with`) |
| Añadir un widget o pantalla modal | [z_JUEGO/vx-game/src/ui/widgets.rs](z_JUEGO/vx-game/src/ui/widgets.rs) (`Row`), [z_JUEGO/vx-game/src/ui/menu.rs](z_JUEGO/vx-game/src/ui/menu.rs) (`Menu`) |
| Cambiar el formato de guardado de terreno | [crates/vx-core/src/save/mod.rs](crates/vx-core/src/save/mod.rs) (`SectionBody`), [crates/vx-core/src/save/store.rs](crates/vx-core/src/save/store.rs) (`RegionStore`) |
| Cambiar guardado de jugador o mundos | [z_JUEGO/vx-game/src/player_save.rs](z_JUEGO/vx-game/src/player_save.rs) (`load`, `save_with_machines`), [z_JUEGO/vx-game/src/worlds.rs](z_JUEGO/vx-game/src/worlds.rs) (`WorldMeta`) |
| Tocar el relieve o tipos de mundo | [crates/vx-core/src/gen.rs](crates/vx-core/src/gen.rs) (`WorldKind`), [crates/vx-core/src/gen/scenic/biomes.rs](crates/vx-core/src/gen/scenic/biomes.rs) (`ColumnPlan`) |
| Tocar un bioma o su niebla | [crates/vx-core/src/gen/biome.rs](crates/vx-core/src/gen/biome.rs) (`BiomeId`, `ScenicBiome`), [z_JUEGO/vx-game/src/biome_fog.rs](z_JUEGO/vx-game/src/biome_fog.rs) (`profile`) |
| Modificar ríos o simulación del agua | [crates/vx-core/src/gen/hydro/network.rs](crates/vx-core/src/gen/hydro/network.rs) (`RiverNetwork`), [crates/vx-core/src/water.rs](crates/vx-core/src/water.rs) (`WaterSim`) |
| Cambiar la luz de cielo o de bloque | [crates/vx-core/src/sky.rs](crates/vx-core/src/sky.rs) (`SkyColumnSource`), [crates/vx-core/src/block_light.rs](crates/vx-core/src/block_light.rs) (`EmissionTable`), [crates/vx-core/src/relight.rs](crates/vx-core/src/relight.rs) (`relight`) |
| Ajustar mallado o oclusión ambiental (AO) | [crates/vx-mesh/src/lib.rs](crates/vx-mesh/src/lib.rs) (`mesh_binary`), [crates/vx-mesh/src/lit.rs](crates/vx-mesh/src/lit.rs) (`LitMesh`), [crates/vx-mesh/src/ao.rs](crates/vx-mesh/src/ao.rs) (`AoHalo`) |
| Cambiar colas o cupos de hilos CPU | [crates/vx-jobs/src/lib.rs](crates/vx-jobs/src/lib.rs) (`JobSystem`, `Job`) |
| Ajustar streaming, vista o anillos LOD | [z_JUEGO/vx-game/src/stream.rs](z_JUEGO/vx-game/src/stream.rs) (`Streamer`), [z_JUEGO/vx-game/src/stream/macro_ring.rs](z_JUEGO/vx-game/src/stream/macro_ring.rs) (`MacroRingsMode`) |
| Cambiar el horizonte lejano y estratos | [crates/vx-mesh/src/horizon.rs](crates/vx-mesh/src/horizon.rs) (`TileMesh`), [crates/vx-render-wgpu/src/horizon.rs](crates/vx-render-wgpu/src/horizon.rs) (`Horizon`), [crates/vx-render-wgpu/src/horizon.wgsl](crates/vx-render-wgpu/src/horizon.wgsl) |
| Modificar shaders de terreno o agua | [crates/vx-render-wgpu/src/world_pipeline.rs](crates/vx-render-wgpu/src/world_pipeline.rs), [crates/vx-render-wgpu/src/atmosphere_common.wgsl](crates/vx-render-wgpu/src/atmosphere_common.wgsl), [crates/vx-render-wgpu/src/water.wgsl](crates/vx-render-wgpu/src/water.wgsl) |
| Cambiar el ciclo día/noche o estrellas | [crates/vx-core/src/sim/daytime.rs](crates/vx-core/src/sim/daytime.rs) (`Daytime`), [crates/vx-render/src/atmosphere/daylight.rs](crates/vx-render/src/atmosphere/daylight.rs) (`sky_state`) |
| Cambiar el clima, frentes o nieve visual | [assets/clima.toml](assets/clima.toml), [z_JUEGO/vx-game/src/weather.rs](z_JUEGO/vx-game/src/weather.rs) (`LocalWeather`), [crates/vx-core/src/sim/weather/front.rs](crates/vx-core/src/sim/weather/front.rs) (`Front`) |
| Añadir o ajustar un animal | [entidades/perfiles.toml](entidades/perfiles.toml), [z_JUEGO/vx-game/src/stream/profiles.rs](z_JUEGO/vx-game/src/stream/profiles.rs), [crates/vx-render-wgpu/src/rabbits.rs](crates/vx-render-wgpu/src/rabbits.rs) |
| Ajustar crecimiento o texturas de cultivos | [crates/vx-core/src/sim/plants.rs](crates/vx-core/src/sim/plants.rs) (`Species`, `Crop`), [crates/vx-core/src/tex/crop.rs](crates/vx-core/src/tex/crop.rs) |
| Cambiar el avatar o su vestuario | [crates/vx-character/src/asset.rs](crates/vx-character/src/asset.rs) (`Model`, `Layer`), [z_JUEGO/vx-game/src/avatar.rs](z_JUEGO/vx-game/src/avatar.rs) (`Avatar`) |
| Importar un modelo glTF/GLB rígido | [tools/vx-import/src/main.rs](tools/vx-import/src/main.rs) (`parse_args`, `run_cli`) |

---

## Secciones por tema

### Arranque y argumentos

Interpreta los flags de CLI, carga `ajustes.txt`, resuelve presets gráficos y arranca la ventana o el menú de inicio.

- **Archivos:** [z_JUEGO/vx-game/src/main.rs](z_JUEGO/vx-game/src/main.rs), [z_JUEGO/vx-game/src/graphics.rs](z_JUEGO/vx-game/src/graphics.rs), [z_JUEGO/vx-game/src/settings.rs](z_JUEGO/vx-game/src/settings.rs), [z_JUEGO/vx-game/src/report_output.rs](z_JUEGO/vx-game/src/report_output.rs)
- **Tipos y funciones:** `Args`, `HorizonArgs`, `parse_args_with`, `resolve_settings`, `apply_graphics`, `apply_preset`, `relaunch_argv`, `GraphicsPreset`, `GraphicsChoice`, `PresetSettings`, `Settings`, `ReportOutput`
- **Tests:** [z_JUEGO/vx-game/src/tests/p6_cli_tests.rs](z_JUEGO/vx-game/src/tests/p6_cli_tests.rs), [z_JUEGO/vx-game/src/tests/p8_cli_tests.rs](z_JUEGO/vx-game/src/tests/p8_cli_tests.rs), [z_JUEGO/vx-game/src/tests/p9_cli_tests.rs](z_JUEGO/vx-game/src/tests/p9_cli_tests.rs), [z_JUEGO/vx-game/src/tests/relaunch_tests.rs](z_JUEGO/vx-game/src/tests/relaunch_tests.rs), [z_JUEGO/vx-game/src/tests/rivers_cli_tests.rs](z_JUEGO/vx-game/src/tests/rivers_cli_tests.rs), [z_JUEGO/vx-game/src/horizon_options_tests.rs](z_JUEGO/vx-game/src/horizon_options_tests.rs), [z_JUEGO/vx-game/src/lod_preset_tests.rs](z_JUEGO/vx-game/src/lod_preset_tests.rs), [z_JUEGO/vx-game/src/settings/tests.rs](z_JUEGO/vx-game/src/settings/tests.rs)
- **Datos:** `ajustes.txt` (en `--save-dir` o en el directorio de trabajo; se lee y escribe desde [z_JUEGO/vx-game/src/settings.rs](z_JUEGO/vx-game/src/settings.rs))

### Bucle principal

Gestiona el ciclo de eventos de `winit`, entrada de teclado y ratón, tick de streaming/simulación, actualización de cámara/clima/entidades y llamada a `render`.

- **Archivos:** [z_JUEGO/vx-game/src/main.rs](z_JUEGO/vx-game/src/main.rs), [z_JUEGO/vx-game/src/quality.rs](z_JUEGO/vx-game/src/quality.rs), [z_JUEGO/vx-game/src/report_output.rs](z_JUEGO/vx-game/src/report_output.rs)
- **Tipos y funciones:** `App`, `ApplicationHandler`, `resumed`, `window_event`, `device_event`, `about_to_wait`, `main`, `QualityController`, `QualityConfig`, `ReportOutput`
- **Tests:** [z_JUEGO/vx-game/src/quality.rs](z_JUEGO/vx-game/src/quality.rs) (módulo `tests`), [z_JUEGO/vx-game/src/tests/relaunch_tests.rs](z_JUEGO/vx-game/src/tests/relaunch_tests.rs)

### Jugador y cámara

Simula la física a paso fijo (60 Hz) contra cajas y microcubos, procesa controles en primera persona y calcula la cámara en primera o tercera persona.

- **Archivos:** [z_JUEGO/vx-game/src/player.rs](z_JUEGO/vx-game/src/player.rs), [z_JUEGO/vx-game/src/first_person.rs](z_JUEGO/vx-game/src/first_person.rs), [z_JUEGO/vx-game/src/perspective.rs](z_JUEGO/vx-game/src/perspective.rs)
- **Tipos y funciones:** `Player`, `Terrain`, `Cell`, `Input`, `STEP`, `FirstPerson`, `MOUSE_SENSITIVITY`, `spawn_point`, `spawn_yaw`, `Perspective`, `clearance`
- **Tests:** [z_JUEGO/vx-game/src/player/tests.rs](z_JUEGO/vx-game/src/player/tests.rs), [z_JUEGO/vx-game/src/player/size_tests.rs](z_JUEGO/vx-game/src/player/size_tests.rs), [z_JUEGO/vx-game/src/perspective.rs](z_JUEGO/vx-game/src/perspective.rs) (módulo `tests`), [z_JUEGO/vx-game/src/stream/player_terrain_tests.rs](z_JUEGO/vx-game/src/stream/player_terrain_tests.rs)

### Construcción y cincel

Permite quitar y colocar bloques completos, tallar o añadir piezas en rejilla `1/16`, lanzar rayos exactos contra microcubos y confirmar cambios con la autoridad.

- **Archivos:** [crates/vx-core/src/boxels.rs](crates/vx-core/src/boxels.rs), [crates/vx-core/src/boxels/ray.rs](crates/vx-core/src/boxels/ray.rs), [z_JUEGO/vx-game/src/building.rs](z_JUEGO/vx-game/src/building.rs), [z_JUEGO/vx-game/src/stream/blocks.rs](z_JUEGO/vx-game/src/stream/blocks.rs), [z_JUEGO/vx-game/src/stream/boxels.rs](z_JUEGO/vx-game/src/stream/boxels.rs)
- **Tipos y funciones:** `Shape`, `Cuboid`, `ShapeError`, `ShapeHit`, `cast`, `BuildTool`, `REACH_BLOCKS`, `full_block_shape`, `micro_cube_shape`, `torch_shape`, `overlaps_body`, `hotbar_digit_key`, `BlockCommand`
- **Tests:** [crates/vx-core/src/boxels/tests.rs](crates/vx-core/src/boxels/tests.rs), [z_JUEGO/vx-game/src/stream/boxels/tests.rs](z_JUEGO/vx-game/src/stream/boxels/tests.rs), [z_JUEGO/vx-game/src/stream/blocks/tests.rs](z_JUEGO/vx-game/src/stream/blocks/tests.rs), [z_JUEGO/vx-game/src/stream/blocks/memo_tests.rs](z_JUEGO/vx-game/src/stream/blocks/memo_tests.rs)

### Inventario y creativo

Define el catálogo de bloques colocables, la barra rápida de 10 ranuras, las reservas pendientes de confirmación y el catálogo buscable del modo creativo.

- **Archivos:** [z_JUEGO/vx-game/src/inventory.rs](z_JUEGO/vx-game/src/inventory.rs), [z_JUEGO/vx-game/src/catalog.rs](z_JUEGO/vx-game/src/catalog.rs), [z_JUEGO/vx-game/src/ui/creative.rs](z_JUEGO/vx-game/src/ui/creative.rs), [z_JUEGO/vx-game/src/ui/creative/draw.rs](z_JUEGO/vx-game/src/ui/creative/draw.rs)
- **Tipos y funciones:** `BLOCK_CATALOG`, `BlockEntry`, `HOTBAR_SLOTS`, `BLOCK_MAX_STACK`, `PLANKS`, `BRICK`, `GLASS`, `Catalog`, `COLS`, `PAGE_SIZE`, `TABS`, `icon`
- **Tests:** [z_JUEGO/vx-game/src/inventory/tests.rs](z_JUEGO/vx-game/src/inventory/tests.rs), [z_JUEGO/vx-game/src/ui/creative/tests.rs](z_JUEGO/vx-game/src/ui/creative/tests.rs)

### Interfaz y menús

Construye el HUD (mira, F3, barra rápida, avisos y consola) y las pantallas modales (inicio, mundos, creación, pausa, ajustes y progreso de ríos) sobre un overlay 2D.

- **Archivos:** [crates/vx-render/src/overlay.rs](crates/vx-render/src/overlay.rs), [crates/vx-render-wgpu/src/overlay.rs](crates/vx-render-wgpu/src/overlay.rs), [crates/vx-render-wgpu/src/overlay.wgsl](crates/vx-render-wgpu/src/overlay.wgsl), [z_JUEGO/vx-game/src/hud.rs](z_JUEGO/vx-game/src/hud.rs), [z_JUEGO/vx-game/src/ui/mod.rs](z_JUEGO/vx-game/src/ui/mod.rs), [z_JUEGO/vx-game/src/ui/menu.rs](z_JUEGO/vx-game/src/ui/menu.rs), [z_JUEGO/vx-game/src/ui/widgets.rs](z_JUEGO/vx-game/src/ui/widgets.rs), [z_JUEGO/vx-game/src/ui/screens.rs](z_JUEGO/vx-game/src/ui/screens.rs)
- **Tipos y funciones:** `Overlay`, `OverlayVertex`, `OverlayPass`, `vs_overlay`, `fs_overlay`, `Hud`, `HudExtras`, `text_scale`, `scale_for`, `Menu`, `NavKey`, `Action`, `Row`, `Id`, `Screen`, `Draft`, `Field`
- **Tests:** [crates/vx-render/src/overlay/tests.rs](crates/vx-render/src/overlay/tests.rs), [z_JUEGO/vx-game/src/ui/tests.rs](z_JUEGO/vx-game/src/ui/tests.rs), [z_JUEGO/vx-game/src/tests/menu_tests.rs](z_JUEGO/vx-game/src/tests/menu_tests.rs), [z_JUEGO/vx-game/src/tests/menu_inicio_tests.rs](z_JUEGO/vx-game/src/tests/menu_inicio_tests.rs)

### Consola

Gestiona la edición de línea, historial, análisis sintáctico de órdenes y ejecución sobre el mundo, el reloj, el clima, las entidades, las máquinas y el LOD.

- **Archivos:** [z_JUEGO/vx-game/src/console.rs](z_JUEGO/vx-game/src/console.rs), [z_JUEGO/vx-game/src/console/exec.rs](z_JUEGO/vx-game/src/console/exec.rs), [z_JUEGO/vx-game/src/console/entity.rs](z_JUEGO/vx-game/src/console/entity.rs), [z_JUEGO/vx-game/src/locate.rs](z_JUEGO/vx-game/src/locate.rs)
- **Tipos y funciones:** `Command`, `HELP`, `parse`, `run_command`, `LodCommand`, `FogCommand`, `TimeOfDay`, `TpCoord`, `Request`, `find_biome_interior`, `find_nearest_river`
- **Tests:** [z_JUEGO/vx-game/src/console/tests.rs](z_JUEGO/vx-game/src/console/tests.rs), [z_JUEGO/vx-game/src/tests/console_v2_tests.rs](z_JUEGO/vx-game/src/tests/console_v2_tests.rs), [z_JUEGO/vx-game/src/tests/biome_command_tests.rs](z_JUEGO/vx-game/src/tests/biome_command_tests.rs)

### Mundos y guardado

Gestiona carpetas y metadatos de mundos (`mundo.txt`), estado del jugador (`jugador.txt`), regiones binarias en disco, registro de ediciones, agua guardada e hilo de E/S dedicado.

- **Archivos:** [crates/vx-core/src/world.rs](crates/vx-core/src/world.rs), [crates/vx-core/src/save/mod.rs](crates/vx-core/src/save/mod.rs), [crates/vx-core/src/save/bytes.rs](crates/vx-core/src/save/bytes.rs), [crates/vx-core/src/save/capture.rs](crates/vx-core/src/save/capture.rs), [crates/vx-core/src/save/io.rs](crates/vx-core/src/save/io.rs), [crates/vx-core/src/save/store.rs](crates/vx-core/src/save/store.rs), [crates/vx-core/src/save/water_codec.rs](crates/vx-core/src/save/water_codec.rs), [z_JUEGO/vx-game/src/worlds.rs](z_JUEGO/vx-game/src/worlds.rs), [z_JUEGO/vx-game/src/player_save.rs](z_JUEGO/vx-game/src/player_save.rs), [z_JUEGO/vx-game/src/atomic_write.rs](z_JUEGO/vx-game/src/atomic_write.rs), [z_JUEGO/vx-game/src/stream/save.rs](z_JUEGO/vx-game/src/stream/save.rs), [z_JUEGO/vx-game/src/stream/edit_log.rs](z_JUEGO/vx-game/src/stream/edit_log.rs)
- **Tipos y funciones:** `WorldSpec`, `WorldKey`, `SaveError`, `SectionBody`, `ColumnEdits`, `ColumnCapture`, `IoWorker`, `RegionStore`, `RegionCoord`, `WaterSection`, `WorldType`, `WorldMode`, `WorldMeta`, `Entry`, `SavedPlayer`, `SavedClock`, `save_with_machines`, `write`
- **Tests:** [crates/vx-core/src/save/tests.rs](crates/vx-core/src/save/tests.rs), [crates/vx-core/src/save/store/tests.rs](crates/vx-core/src/save/store/tests.rs), [crates/vx-core/src/save/water_tests.rs](crates/vx-core/src/save/water_tests.rs), [z_JUEGO/vx-game/src/worlds/tests.rs](z_JUEGO/vx-game/src/worlds/tests.rs), [z_JUEGO/vx-game/src/stream/save/tests.rs](z_JUEGO/vx-game/src/stream/save/tests.rs), [z_JUEGO/vx-game/src/stream/save/incremental_tests.rs](z_JUEGO/vx-game/src/stream/save/incremental_tests.rs), [z_JUEGO/vx-game/src/stream/save/water_tests.rs](z_JUEGO/vx-game/src/stream/save/water_tests.rs), [z_JUEGO/vx-game/src/stream/save/rivers_tests.rs](z_JUEGO/vx-game/src/stream/save/rivers_tests.rs)
- **Datos:** `mundos/<carpeta>/mundo.txt`, `jugador.txt`, `personaje.txt` y `ajustes.txt` (todo bajo el directorio de trabajo o `--save-dir`)

### Generación de terreno

Genera de forma determinista las secciones `32³` paletizadas de cada tipo de mundo, incluidos relieve vertical, estratos, cuevas y árboles en partes.

- **Archivos:** [crates/vx-core/src/lib.rs](crates/vx-core/src/lib.rs), [crates/vx-core/src/gen.rs](crates/vx-core/src/gen.rs), [crates/vx-core/src/gen/scenic.rs](crates/vx-core/src/gen/scenic.rs), [crates/vx-core/src/gen/scenic/vertical.rs](crates/vx-core/src/gen/scenic/vertical.rs), [crates/vx-core/src/gen/scenic/biomes.rs](crates/vx-core/src/gen/scenic/biomes.rs), [crates/vx-core/src/gen/scenic/biomes/regions.rs](crates/vx-core/src/gen/scenic/biomes/regions.rs), [crates/vx-core/src/gen/scenic/biomes/trees.rs](crates/vx-core/src/gen/scenic/biomes/trees.rs), [crates/vx-core/src/gen/strata.rs](crates/vx-core/src/gen/strata.rs)
- **Tipos y funciones:** `BlockId`, `Section`, `PackedIndices`, `block_id`, `material_of`, `state_of`, `WorldKind`, `height_at`, `ColumnPlan`, `CaveField`, `LakeBasin`, `TreeBlueprint`, `StrataTable`, `strata_for`
- **Tests:** [crates/vx-core/tests/contrato_paleta.rs](crates/vx-core/tests/contrato_paleta.rs), [crates/vx-core/tests/contrato_mundo_vertical.rs](crates/vx-core/tests/contrato_mundo_vertical.rs), [crates/vx-core/tests/paisaje.rs](crates/vx-core/tests/paisaje.rs), [crates/vx-core/tests/vertical_paisaje.rs](crates/vx-core/tests/vertical_paisaje.rs), [crates/vx-core/tests/f13_p2_vertical.rs](crates/vx-core/tests/f13_p2_vertical.rs), [crates/vx-core/tests/p6b_ramas_finas.rs](crates/vx-core/tests/p6b_ramas_finas.rs)

### Biomas

Clasifica clima y biomas de superficie/subterráneos con aritmética entera determinista y adapta el tono y la densidad de niebla del cliente al bioma actual.

- **Archivos:** [crates/vx-core/src/gen/biome.rs](crates/vx-core/src/gen/biome.rs), [crates/vx-core/src/gen/scenic/biomes/regions.rs](crates/vx-core/src/gen/scenic/biomes/regions.rs), [z_JUEGO/vx-game/src/biome_fog.rs](z_JUEGO/vx-game/src/biome_fog.rs), [z_JUEGO/vx-game/src/locate.rs](z_JUEGO/vx-game/src/locate.rs)
- **Tipos y funciones:** `BiomeId`, `ScenicBiome`, `WorldBiome`, `catalog`, `world_biome_at`, `surface_biome_at`, `find_biome`, `Features`, `BiomeFog`, `BiomeFogState`, `profile`, `sample`, `find_biome_interior`
- **Tests:** [crates/vx-core/src/gen/biome/tests.rs](crates/vx-core/src/gen/biome/tests.rs), [crates/vx-core/tests/contrato_biomas.rs](crates/vx-core/tests/contrato_biomas.rs), [crates/vx-core/tests/pulido_biomas.rs](crates/vx-core/tests/pulido_biomas.rs), [crates/vx-core/tests/vertical_biomes_sin_cambios.rs](crates/vx-core/tests/vertical_biomes_sin_cambios.rs)

### Ríos y agua

Hornea y cachea en disco la red global de ríos, simula flujo local en el hilo de simulación y malla y dibuja el agua transparente aparte del terreno.

- **Archivos:** [crates/vx-core/src/gen/hydro.rs](crates/vx-core/src/gen/hydro.rs), [crates/vx-core/src/gen/hydro/grid.rs](crates/vx-core/src/gen/hydro/grid.rs), [crates/vx-core/src/gen/hydro/network.rs](crates/vx-core/src/gen/hydro/network.rs), [crates/vx-core/src/gen/hydro/network/classic.rs](crates/vx-core/src/gen/hydro/network/classic.rs), [crates/vx-core/src/gen/hydro/network/features.rs](crates/vx-core/src/gen/hydro/network/features.rs), [crates/vx-core/src/gen/hydro/cache.rs](crates/vx-core/src/gen/hydro/cache.rs), [crates/vx-core/src/water.rs](crates/vx-core/src/water.rs), [crates/vx-core/src/sim/degrade.rs](crates/vx-core/src/sim/degrade.rs), [crates/vx-core/src/cell_key.rs](crates/vx-core/src/cell_key.rs), [crates/vx-mesh/src/water.rs](crates/vx-mesh/src/water.rs), [crates/vx-jobs/src/water.rs](crates/vx-jobs/src/water.rs), [crates/vx-render-wgpu/src/water_render.rs](crates/vx-render-wgpu/src/water_render.rs), [crates/vx-render-wgpu/src/water.wgsl](crates/vx-render-wgpu/src/water.wgsl), [crates/vx-render-wgpu/src/water_quality.wgsl](crates/vx-render-wgpu/src/water_quality.wgsl), [z_JUEGO/vx-game/src/stream/water.rs](z_JUEGO/vx-game/src/stream/water.rs), [z_JUEGO/vx-game/src/stream/sim.rs](z_JUEGO/vx-game/src/stream/sim.rs), [z_JUEGO/vx-game/src/stream/degrade.rs](z_JUEGO/vx-game/src/stream/degrade.rs)
- **Tipos y funciones:** `HydroLayer`, `HydroGrid`, `RiverNetwork`, `terrain_id`, `terrain_layer`, `RiverBakeHandle`, `BakeProgress`, `WaterSim`, `WaterTerrain`, `DegradeField`, `WaterField`, `mesh_water`, `WaterWork`, `WaterRuntime`, `water_surface`, `fs_quality`, `SimCommand`
- **Tests:** [crates/vx-core/src/water/tests.rs](crates/vx-core/src/water/tests.rs), [crates/vx-core/src/water/incremental_tests.rs](crates/vx-core/src/water/incremental_tests.rs), [crates/vx-core/tests/f9_rios.rs](crates/vx-core/tests/f9_rios.rs), [crates/vx-core/tests/f9_rios_agua.rs](crates/vx-core/tests/f9_rios_agua.rs), [crates/vx-core/tests/f9_rios_cache.rs](crates/vx-core/tests/f9_rios_cache.rs), [crates/vx-core/tests/g4_rios.rs](crates/vx-core/tests/g4_rios.rs), [crates/vx-mesh/src/water/tests.rs](crates/vx-mesh/src/water/tests.rs), [crates/vx-mesh/tests/water_seam.rs](crates/vx-mesh/tests/water_seam.rs), [crates/vx-render-wgpu/src/f9_water_tests.rs](crates/vx-render-wgpu/src/f9_water_tests.rs), [z_JUEGO/vx-game/src/stream/river_tests.rs](z_JUEGO/vx-game/src/stream/river_tests.rs), [z_JUEGO/vx-game/src/stream/simulation/water_tests.rs](z_JUEGO/vx-game/src/stream/simulation/water_tests.rs)

### Luz

Propaga luz de cielo y de bloque por columna o de forma incremental tras editar, añade luces dinámicas móviles con oclusión volumétrica opcional y marca capas emisivas.

- **Archivos:** [crates/vx-core/src/light.rs](crates/vx-core/src/light.rs), [crates/vx-core/src/sky.rs](crates/vx-core/src/sky.rs), [crates/vx-core/src/block_light.rs](crates/vx-core/src/block_light.rs), [crates/vx-core/src/relight.rs](crates/vx-core/src/relight.rs), [crates/vx-render/src/lit_vertex.rs](crates/vx-render/src/lit_vertex.rs), [crates/vx-render/src/lights.rs](crates/vx-render/src/lights.rs), [crates/vx-render/src/occlusion.rs](crates/vx-render/src/occlusion.rs), [crates/vx-render/src/emissive.rs](crates/vx-render/src/emissive.rs), [crates/vx-render-wgpu/src/lights.rs](crates/vx-render-wgpu/src/lights.rs), [crates/vx-render-wgpu/src/occlusion.wgsl](crates/vx-render-wgpu/src/occlusion.wgsl), [crates/vx-render-wgpu/src/emissive.wgsl](crates/vx-render-wgpu/src/emissive.wgsl), [crates/vx-render-wgpu/src/surface_light.wgsl](crates/vx-render-wgpu/src/surface_light.wgsl), [z_JUEGO/vx-game/src/scene_lights.rs](z_JUEGO/vx-game/src/scene_lights.rs), [z_JUEGO/vx-game/src/emissive.rs](z_JUEGO/vx-game/src/emissive.rs), [z_JUEGO/vx-game/src/stream/light.rs](z_JUEGO/vx-game/src/stream/light.rs), [z_JUEGO/vx-game/src/stream/relight.rs](z_JUEGO/vx-game/src/stream/relight.rs), [z_JUEGO/vx-game/src/stream/occlusion.rs](z_JUEGO/vx-game/src/stream/occlusion.rs)
- **Tipos y funciones:** `LightSection`, `LightCell`, `SkyColumnSource`, `transmission_cost`, `EmissionTable`, `propagate`, `RelightInput`, `relight`, `LitVertex`, `VertexLight`, `DynamicLight`, `OcclusionVolume`, `EmissiveTable`, `LightsRuntime`, `light_visibility`, `apply_emissive`, `surface_light`, `SceneLights`, `CRYSTAL_GLOW`, `GOLD_GLOW`
- **Tests:** [crates/vx-core/src/light/tests.rs](crates/vx-core/src/light/tests.rs), [crates/vx-core/src/sky/tests.rs](crates/vx-core/src/sky/tests.rs), [crates/vx-core/src/sky/band_tests.rs](crates/vx-core/src/sky/band_tests.rs), [crates/vx-core/src/block_light/tests.rs](crates/vx-core/src/block_light/tests.rs), [crates/vx-core/src/relight/tests.rs](crates/vx-core/src/relight/tests.rs), [crates/vx-render/src/lights/tests.rs](crates/vx-render/src/lights/tests.rs), [crates/vx-render/src/occlusion/tests.rs](crates/vx-render/src/occlusion/tests.rs), [crates/vx-render-wgpu/src/lit_tests.rs](crates/vx-render-wgpu/src/lit_tests.rs), [crates/vx-render-wgpu/src/emissive_tests.rs](crates/vx-render-wgpu/src/emissive_tests.rs), [crates/vx-render-wgpu/src/rn5_lights_tests.rs](crates/vx-render-wgpu/src/rn5_lights_tests.rs), [z_JUEGO/vx-game/src/stream/light/tests.rs](z_JUEGO/vx-game/src/stream/light/tests.rs), [z_JUEGO/vx-game/src/stream/relight_tests.rs](z_JUEGO/vx-game/src/stream/relight_tests.rs), [z_JUEGO/vx-game/src/stream/occlusion/tests.rs](z_JUEGO/vx-game/src/stream/occlusion/tests.rs)

### Mallado

Convierte secciones `32³` con halo en quads fusionados, vértices iluminados con AO, piezas cinceladas, plantas diagonales y macro-secciones LOD.

- **Archivos:** [crates/vx-core/src/mesh_input.rs](crates/vx-core/src/mesh_input.rs), [crates/vx-mesh/src/lib.rs](crates/vx-mesh/src/lib.rs), [crates/vx-mesh/src/ao.rs](crates/vx-mesh/src/ao.rs), [crates/vx-mesh/src/lit.rs](crates/vx-mesh/src/lit.rs), [crates/vx-mesh/src/lit/cavity.rs](crates/vx-mesh/src/lit/cavity.rs), [crates/vx-mesh/src/lit/surface.rs](crates/vx-mesh/src/lit/surface.rs), [crates/vx-mesh/src/boxels.rs](crates/vx-mesh/src/boxels.rs), [crates/vx-mesh/src/foliage.rs](crates/vx-mesh/src/foliage.rs), [crates/vx-mesh/src/lod.rs](crates/vx-mesh/src/lod.rs)
- **Tipos y funciones:** `Padded`, `Neighbors`, `Quad`, `mesh_naive`, `mesh_greedy`, `mesh_binary`, `build_buffers`, `build_buffers_textured`, `AoHalo`, `corner_ao`, `LightHalo`, `LitMesh`, `BoxelMesh`, `mesh_boxels`, `mesh_vegetated`, `mesh_macro_scaled`
- **Tests:** [crates/vx-mesh/tests/contrato_mesher.rs](crates/vx-mesh/tests/contrato_mesher.rs), [crates/vx-mesh/tests/contrato_vertices.rs](crates/vx-mesh/tests/contrato_vertices.rs), [crates/vx-mesh/src/ao/tests.rs](crates/vx-mesh/src/ao/tests.rs), [crates/vx-mesh/src/lit/tests.rs](crates/vx-mesh/src/lit/tests.rs), [crates/vx-mesh/src/boxels/tests.rs](crates/vx-mesh/src/boxels/tests.rs), [crates/vx-mesh/src/foliage/tests.rs](crates/vx-mesh/src/foliage/tests.rs), [crates/vx-mesh/src/lod/tests.rs](crates/vx-mesh/src/lod/tests.rs), [crates/vx-mesh/src/textured_tests.rs](crates/vx-mesh/src/textured_tests.rs), [crates/vx-mesh/tests/luz_piezas_finas.rs](crates/vx-mesh/tests/luz_piezas_finas.rs)

### Trabajo en hilos

Ejecuta en workers CPU la generación, la propagación de luz, la reluz, los mallados, las macro-secciones y el horizonte; separa la simulación determinista en su propio hilo.

- **Archivos:** [crates/vx-jobs/src/lib.rs](crates/vx-jobs/src/lib.rs), [crates/vx-jobs/src/macro_lod.rs](crates/vx-jobs/src/macro_lod.rs), [crates/vx-jobs/src/water.rs](crates/vx-jobs/src/water.rs), [crates/vx-jobs/src/horizon.rs](crates/vx-jobs/src/horizon.rs), [crates/vx-core/src/sim/mod.rs](crates/vx-core/src/sim/mod.rs), [crates/vx-core/src/sim/clock.rs](crates/vx-core/src/sim/clock.rs), [crates/vx-core/src/sim/runner.rs](crates/vx-core/src/sim/runner.rs), [crates/vx-core/src/sim/frames.rs](crates/vx-core/src/sim/frames.rs), [crates/vx-core/src/sim/schedule/scheduler.rs](crates/vx-core/src/sim/schedule/scheduler.rs), [z_JUEGO/vx-game/src/stream/simulation.rs](z_JUEGO/vx-game/src/stream/simulation.rs)
- **Tipos y funciones:** `JobSystem`, `Job`, `JobKind`, `JobResult`, `JobTally`, `LitWork`, `SkyWork`, `RelightWork`, `MacroWork`, `HorizonBuilder`, `Phase`, `TickWorld`, `run_tick`, `TickClock`, `SimRunner`, `FrameOutbox`, `Scheduler`, `SimulationCommand`
- **Tests:** [crates/vx-jobs/src/pool_tests.rs](crates/vx-jobs/src/pool_tests.rs), [z_JUEGO/vx-game/src/stream/pool_tests.rs](z_JUEGO/vx-game/src/stream/pool_tests.rs), [z_JUEGO/vx-game/src/stream/schedule_tests.rs](z_JUEGO/vx-game/src/stream/schedule_tests.rs), [z_JUEGO/vx-game/src/stream/simulation/tests.rs](z_JUEGO/vx-game/src/stream/simulation/tests.rs)

### Streaming y LOD

Decide qué columnas y anillos (`×1`, `×2`, `×4`) viven alrededor del jugador y las anclas de máquinas, prioriza la vista, salta secciones triviales y coordina relevos sin huecos.

- **Archivos:** [crates/vx-core/src/lod/mod.rs](crates/vx-core/src/lod/mod.rs), [crates/vx-core/src/lod/generate.rs](crates/vx-core/src/lod/generate.rs), [crates/vx-core/src/lod/edits.rs](crates/vx-core/src/lod/edits.rs), [z_JUEGO/vx-game/src/stream.rs](z_JUEGO/vx-game/src/stream.rs), [z_JUEGO/vx-game/src/stream/macro_ring.rs](z_JUEGO/vx-game/src/stream/macro_ring.rs), [z_JUEGO/vx-game/src/stream/macro_ring/handoff.rs](z_JUEGO/vx-game/src/stream/macro_ring/handoff.rs), [z_JUEGO/vx-game/src/stream/remesh.rs](z_JUEGO/vx-game/src/stream/remesh.rs), [z_JUEGO/vx-game/src/stream/trivial.rs](z_JUEGO/vx-game/src/stream/trivial.rs), [z_JUEGO/vx-game/src/stream/view.rs](z_JUEGO/vx-game/src/stream/view.rs), [z_JUEGO/vx-game/src/stream/mat.rs](z_JUEGO/vx-game/src/stream/mat.rs)
- **Tipos y funciones:** `MacroLevel`, `MacroKey`, `generate_macro_section_with`, `apply_macro_edits`, `Streamer`, `StreamStats`, `LodAoStats`, `MacroRingsMode`, `LodMacroStats`, `RemeshState`, `TRIVIAL_PER_FRAME`
- **Tests:** [crates/vx-core/src/lod/tests.rs](crates/vx-core/src/lod/tests.rs), [crates/vx-core/src/lod/rios_tests.rs](crates/vx-core/src/lod/rios_tests.rs), [z_JUEGO/vx-game/src/stream/tests.rs](z_JUEGO/vx-game/src/stream/tests.rs), [z_JUEGO/vx-game/src/stream/macro_ring_tests.rs](z_JUEGO/vx-game/src/stream/macro_ring_tests.rs), [z_JUEGO/vx-game/src/stream/lod_ao_tests.rs](z_JUEGO/vx-game/src/stream/lod_ao_tests.rs), [z_JUEGO/vx-game/src/stream/trivial_tests.rs](z_JUEGO/vx-game/src/stream/trivial_tests.rs), [z_JUEGO/vx-game/src/stream/view_tests.rs](z_JUEGO/vx-game/src/stream/view_tests.rs), [z_JUEGO/vx-game/src/stream/readiness_tests.rs](z_JUEGO/vx-game/src/stream/readiness_tests.rs)

### Horizonte

Genera una malla de alturas con costuras `2:1` fuera del terreno volumétrico y la publica por tandas en GPU usando colores de estratos derivados del atlas.

- **Archivos:** [crates/vx-mesh/src/horizon.rs](crates/vx-mesh/src/horizon.rs), [crates/vx-mesh/src/horizon/layout.rs](crates/vx-mesh/src/horizon/layout.rs), [crates/vx-jobs/src/horizon.rs](crates/vx-jobs/src/horizon.rs), [crates/vx-render/src/horizon.rs](crates/vx-render/src/horizon.rs), [crates/vx-render-wgpu/src/horizon.rs](crates/vx-render-wgpu/src/horizon.rs), [crates/vx-render-wgpu/src/horizon/strata.rs](crates/vx-render-wgpu/src/horizon/strata.rs), [crates/vx-render-wgpu/src/horizon.wgsl](crates/vx-render-wgpu/src/horizon.wgsl), [z_JUEGO/vx-game/src/stream/horizon.rs](z_JUEGO/vx-game/src/stream/horizon.rs)
- **Tipos y funciones:** `HorizonVertex`, `RawTile`, `TileMesh`, `TileKey`, `HorizonConfig`, `Resolution`, `HorizonWork`, `HorizonSnapshot`, `HorizonBuilder`, `Depth`, `Vertex`, `Horizon`, `Coverage`, `GpuStrata`, `vs_main`, `fs_main`
- **Tests:** [crates/vx-mesh/tests/horizon_tiles.rs](crates/vx-mesh/tests/horizon_tiles.rs), [crates/vx-jobs/tests/horizon_snapshots.rs](crates/vx-jobs/tests/horizon_snapshots.rs), [crates/vx-render-wgpu/src/horizon/tests.rs](crates/vx-render-wgpu/src/horizon/tests.rs), [crates/vx-render-wgpu/src/horizon/strata/tests.rs](crates/vx-render-wgpu/src/horizon/strata/tests.rs), [z_JUEGO/vx-game/src/stream/horizon/tests.rs](z_JUEGO/vx-game/src/stream/horizon/tests.rs)

### Render y shaders WGSL

Define la interfaz independiente del backend y la implementación `wgpu` con frustum culling por regiones, arenas de terreno, orígenes dinámicos, medición GPU y render fuera de pantalla.

- **Archivos:** [crates/vx-render/src/lib.rs](crates/vx-render/src/lib.rs), [crates/vx-render-wgpu/src/lib.rs](crates/vx-render-wgpu/src/lib.rs), [crates/vx-render-wgpu/src/world_pipeline.rs](crates/vx-render-wgpu/src/world_pipeline.rs), [crates/vx-render-wgpu/src/frustum.rs](crates/vx-render-wgpu/src/frustum.rs), [crates/vx-render-wgpu/src/origins.rs](crates/vx-render-wgpu/src/origins.rs), [crates/vx-render-wgpu/src/resident.rs](crates/vx-render-wgpu/src/resident.rs), [crates/vx-render-wgpu/src/terrain_batch.rs](crates/vx-render-wgpu/src/terrain_batch.rs), [crates/vx-render-wgpu/src/directional_ranges.rs](crates/vx-render-wgpu/src/directional_ranges.rs), [crates/vx-render-wgpu/src/gpu_timing.rs](crates/vx-render-wgpu/src/gpu_timing.rs), [crates/vx-render-wgpu/src/offscreen.rs](crates/vx-render-wgpu/src/offscreen.rs)
- **Shaders del mundo:** [crates/vx-render-wgpu/src/world.wgsl](crates/vx-render-wgpu/src/world.wgsl), [crates/vx-render-wgpu/src/world_lit.wgsl](crates/vx-render-wgpu/src/world_lit.wgsl), [crates/vx-render-wgpu/src/world_lit_lights.wgsl](crates/vx-render-wgpu/src/world_lit_lights.wgsl), [crates/vx-render-wgpu/src/world_lit_atmosphere_body.wgsl](crates/vx-render-wgpu/src/world_lit_atmosphere_body.wgsl), [crates/vx-render-wgpu/src/world_lit_atmosphere_quality_body.wgsl](crates/vx-render-wgpu/src/world_lit_atmosphere_quality_body.wgsl), [crates/vx-render-wgpu/src/world_lit_lights_atmosphere_body.wgsl](crates/vx-render-wgpu/src/world_lit_lights_atmosphere_body.wgsl), [crates/vx-render-wgpu/src/world_lit_lights_atmosphere_quality_body.wgsl](crates/vx-render-wgpu/src/world_lit_lights_atmosphere_quality_body.wgsl), [crates/vx-render-wgpu/src/occlusion_off.wgsl](crates/vx-render-wgpu/src/occlusion_off.wgsl)
- **Tipos y funciones:** `RenderBackend`, `FrameStats`, `MeshVertex`, `SectionKey`, `Camera`, `WgpuBackend`, `ThreadGuard`, `WorldPipeline`, `TerrainSections`, `Origins`, `ResidentGeometry`, `TerrainBatch`, `DirectionalRanges`, `GpuTimer`, `render_lit`
- **Tests:** [crates/vx-render-wgpu/src/world_pipeline/tests.rs](crates/vx-render-wgpu/src/world_pipeline/tests.rs), [crates/vx-render-wgpu/src/origins/tests.rs](crates/vx-render-wgpu/src/origins/tests.rs), [crates/vx-render-wgpu/src/lod_scale_tests.rs](crates/vx-render-wgpu/src/lod_scale_tests.rs), [crates/vx-render-wgpu/src/niebla_tests.rs](crates/vx-render-wgpu/src/niebla_tests.rs), [crates/vx-render-wgpu/src/test_gpu.rs](crates/vx-render-wgpu/src/test_gpu.rs)

### Nubes y atmósfera

Calcula el cielo procedural, la niebla y la perspectiva aérea, además de la capa 2D de nubes y el raymarch volumétrico con ruido 3D, reproyección temporal y composición bilateral.

- **Archivos:** [crates/vx-render/src/atmosphere.rs](crates/vx-render/src/atmosphere.rs), [crates/vx-render/src/clouds.rs](crates/vx-render/src/clouds.rs), [crates/vx-render/src/clouds/noise.rs](crates/vx-render/src/clouds/noise.rs), [crates/vx-render/src/clouds/volume.rs](crates/vx-render/src/clouds/volume.rs), [crates/vx-render/src/clouds/volumetric.rs](crates/vx-render/src/clouds/volumetric.rs), [crates/vx-render-wgpu/src/atmosphere.rs](crates/vx-render-wgpu/src/atmosphere.rs), [crates/vx-render-wgpu/src/clouds.rs](crates/vx-render-wgpu/src/clouds.rs), [crates/vx-render-wgpu/src/clouds_volume.rs](crates/vx-render-wgpu/src/clouds_volume.rs)
- **Shaders:** [crates/vx-render-wgpu/src/atmosphere_common.wgsl](crates/vx-render-wgpu/src/atmosphere_common.wgsl), [crates/vx-render-wgpu/src/quality.wgsl](crates/vx-render-wgpu/src/quality.wgsl), [crates/vx-render-wgpu/src/sky_atmosphere.wgsl](crates/vx-render-wgpu/src/sky_atmosphere.wgsl), [crates/vx-render-wgpu/src/sky_atmosphere_quality.wgsl](crates/vx-render-wgpu/src/sky_atmosphere_quality.wgsl), [crates/vx-render-wgpu/src/clouds_common.wgsl](crates/vx-render-wgpu/src/clouds_common.wgsl), [crates/vx-render-wgpu/src/clouds_layer.wgsl](crates/vx-render-wgpu/src/clouds_layer.wgsl), [crates/vx-render-wgpu/src/clouds_high.wgsl](crates/vx-render-wgpu/src/clouds_high.wgsl), [crates/vx-render-wgpu/src/clouds_noise3d.wgsl](crates/vx-render-wgpu/src/clouds_noise3d.wgsl), [crates/vx-render-wgpu/src/clouds_volumetric.wgsl](crates/vx-render-wgpu/src/clouds_volumetric.wgsl), [crates/vx-render-wgpu/src/clouds_composite.wgsl](crates/vx-render-wgpu/src/clouds_composite.wgsl)
- **Tipos y funciones:** `AtmosphereConfig`, `AtmosphereRuntime`, `CloudMode`, `CloudConfig`, `CloudFrame`, `WeatherMap`, `weather_map`, `VolumetricUniform`, `CloudsRuntime`, `VolumetricClouds`, `sky_color`, `tonemap_shoulder`, `cs_main`, `fs_high_only`
- **Tests:** [crates/vx-render/src/clouds/tests.rs](crates/vx-render/src/clouds/tests.rs), [crates/vx-render-wgpu/src/clouds/tests.rs](crates/vx-render-wgpu/src/clouds/tests.rs), [crates/vx-render-wgpu/src/clouds_volume/tests.rs](crates/vx-render-wgpu/src/clouds_volume/tests.rs), [crates/vx-render-wgpu/src/clouds_volume/tests/perf.rs](crates/vx-render-wgpu/src/clouds_volume/tests/perf.rs)

### Día y noche

Mantiene el reloj virtual entero del día, calcula la posición del sol y la luna, la paleta de cielo y luz ambiental, y dibuja estrellas y luna durante la noche.

- **Archivos:** [crates/vx-core/src/sim/daytime.rs](crates/vx-core/src/sim/daytime.rs), [crates/vx-render/src/atmosphere/daylight.rs](crates/vx-render/src/atmosphere/daylight.rs), [crates/vx-render/src/atmosphere/stars.rs](crates/vx-render/src/atmosphere/stars.rs), [crates/vx-render-wgpu/src/night_sky.rs](crates/vx-render-wgpu/src/night_sky.rs), [crates/vx-render-wgpu/src/night_sky.wgsl](crates/vx-render-wgpu/src/night_sky.wgsl), [z_JUEGO/vx-game/src/day_clock.rs](z_JUEGO/vx-game/src/day_clock.rs)
- **Tipos y funciones:** `Daytime`, `parse_clock`, `format_clock`, `SkyState`, `sky_state`, `sun_direction_at`, `moon_direction_at`, `StarInstance`, `star_catalog`, `NightSky`, `vs_star`, `fs_star`, `GameClock`
- **Tests:** [z_JUEGO/vx-game/src/day_clock/tests.rs](z_JUEGO/vx-game/src/day_clock/tests.rs), [crates/vx-render-wgpu/src/daylight_tests.rs](crates/vx-render-wgpu/src/daylight_tests.rs)

### Clima

Evalúa frentes meteorológicos regionales deterministas en Mundo Clásico, ajusta altura de nubes y nieve acumulada visual, y dibuja precipitación y relámpagos en GPU.

- **Archivos:** [crates/vx-core/src/sim/weather.rs](crates/vx-core/src/sim/weather.rs), [crates/vx-core/src/sim/weather/front.rs](crates/vx-core/src/sim/weather/front.rs), [crates/vx-core/src/sim/weather/front/calendar.rs](crates/vx-core/src/sim/weather/front/calendar.rs), [crates/vx-core/src/sim/weather/front/regional.rs](crates/vx-core/src/sim/weather/front/regional.rs), [z_JUEGO/vx-game/src/weather.rs](z_JUEGO/vx-game/src/weather.rs), [z_JUEGO/vx-game/src/weather/config.rs](z_JUEGO/vx-game/src/weather/config.rs), [z_JUEGO/vx-game/src/weather/deck.rs](z_JUEGO/vx-game/src/weather/deck.rs), [z_JUEGO/vx-game/src/weather/effects.rs](z_JUEGO/vx-game/src/weather/effects.rs), [z_JUEGO/vx-game/src/weather/map.rs](z_JUEGO/vx-game/src/weather/map.rs), [z_JUEGO/vx-game/src/weather/snow.rs](z_JUEGO/vx-game/src/weather/snow.rs), [z_JUEGO/vx-game/src/stream/weather.rs](z_JUEGO/vx-game/src/stream/weather.rs), [crates/vx-render-wgpu/src/precipitation.rs](crates/vx-render-wgpu/src/precipitation.rs), [crates/vx-render-wgpu/src/precipitation.wgsl](crates/vx-render-wgpu/src/precipitation.wgsl), [crates/vx-render-wgpu/src/snow_cover.rs](crates/vx-render-wgpu/src/snow_cover.rs), [crates/vx-render-wgpu/src/snow_cover.wgsl](crates/vx-render-wgpu/src/snow_cover.wgsl), [crates/vx-render-wgpu/src/lightning.rs](crates/vx-render-wgpu/src/lightning.rs), [crates/vx-render-wgpu/src/lightning.wgsl](crates/vx-render-wgpu/src/lightning.wgsl)
- **Tipos y funciones:** `Weather`, `WeatherKind`, `Front`, `Calendar`, `Regional`, `LocalWeather`, `Request`, `Deck`, `Effects`, `RoofMap`, `Precipitation`, `SnowCover`, `Lightning`, `vs_precipitation`, `vs_snow_cover`, `vs_lightning`
- **Tests:** [z_JUEGO/vx-game/src/weather/tests.rs](z_JUEGO/vx-game/src/weather/tests.rs), [z_JUEGO/vx-game/src/weather/intensity_tests.rs](z_JUEGO/vx-game/src/weather/intensity_tests.rs), [z_JUEGO/vx-game/src/weather/regional_tests.rs](z_JUEGO/vx-game/src/weather/regional_tests.rs)
- **Datos:** [assets/clima.toml](assets/clima.toml) (`[calendario]`, `[frentes]`, `[nieve]`; leído por [z_JUEGO/vx-game/src/weather/config.rs](z_JUEGO/vx-game/src/weather/config.rs))

### Fauna

Simula cuerpos físicos en punto fijo, navegación A*, máquinas de estado de comportamiento, ecología regional y población silvestre, y renderiza conejos, lobos y linces instanciados.

- **Archivos:** [crates/vx-core/src/sim/body.rs](crates/vx-core/src/sim/body.rs), [crates/vx-core/src/sim/body/sweep.rs](crates/vx-core/src/sim/body/sweep.rs), [crates/vx-core/src/sim/body/navigation.rs](crates/vx-core/src/sim/body/navigation.rs), [crates/vx-core/src/sim/behavior.rs](crates/vx-core/src/sim/behavior.rs), [crates/vx-render/src/lib.rs](crates/vx-render/src/lib.rs), [crates/vx-render-wgpu/src/rabbits.rs](crates/vx-render-wgpu/src/rabbits.rs), [crates/vx-render-wgpu/src/rabbits/mesh.rs](crates/vx-render-wgpu/src/rabbits/mesh.rs), [crates/vx-render-wgpu/src/rabbits/skin.rs](crates/vx-render-wgpu/src/rabbits/skin.rs), [crates/vx-render-wgpu/src/rabbits/wolf.rs](crates/vx-render-wgpu/src/rabbits/wolf.rs), [crates/vx-render-wgpu/src/rabbits/lynx.rs](crates/vx-render-wgpu/src/rabbits/lynx.rs), [crates/vx-render-wgpu/src/rabbits/rabbit.wgsl](crates/vx-render-wgpu/src/rabbits/rabbit.wgsl), [crates/vx-render-wgpu/src/rabbits/wolf.wgsl](crates/vx-render-wgpu/src/rabbits/wolf.wgsl), [crates/vx-render-wgpu/src/rabbits/lynx.wgsl](crates/vx-render-wgpu/src/rabbits/lynx.wgsl), [crates/vx-render-wgpu/src/rabbits/common.wgsl](crates/vx-render-wgpu/src/rabbits/common.wgsl), [crates/vx-render-wgpu/src/rabbits/surface.wgsl](crates/vx-render-wgpu/src/rabbits/surface.wgsl), [z_JUEGO/vx-game/src/stream/bodies.rs](z_JUEGO/vx-game/src/stream/bodies.rs), [z_JUEGO/vx-game/src/stream/behavior.rs](z_JUEGO/vx-game/src/stream/behavior.rs), [z_JUEGO/vx-game/src/stream/profiles.rs](z_JUEGO/vx-game/src/stream/profiles.rs), [z_JUEGO/vx-game/src/stream/rabbits.rs](z_JUEGO/vx-game/src/stream/rabbits.rs), [z_JUEGO/vx-game/src/stream/wildlife.rs](z_JUEGO/vx-game/src/stream/wildlife.rs), [z_JUEGO/vx-game/src/stream/wildlife/regional.rs](z_JUEGO/vx-game/src/stream/wildlife/regional.rs), [z_JUEGO/vx-game/src/stream/wildlife/hunt.rs](z_JUEGO/vx-game/src/stream/wildlife/hunt.rs), [z_JUEGO/vx-game/src/stream/wildlife/population.rs](z_JUEGO/vx-game/src/stream/wildlife/population.rs), [z_JUEGO/vx-game/src/stream/wildlife/pasture.rs](z_JUEGO/vx-game/src/stream/wildlife/pasture.rs), [z_JUEGO/vx-game/src/stream/wildlife/roam.rs](z_JUEGO/vx-game/src/stream/wildlife/roam.rs), [z_JUEGO/vx-game/src/stream/wildlife/anchors.rs](z_JUEGO/vx-game/src/stream/wildlife/anchors.rs), [z_JUEGO/vx-game/src/stream/wildlife/storage.rs](z_JUEGO/vx-game/src/stream/wildlife/storage.rs)
- **Tipos y funciones:** `Body`, `Navigation`, `Machine`, `Mind`, `Species`, `AnimalModel`, `RabbitInstance`, `Rabbits`, `Profile`, `PopulationRules`, `WILD`, `Life`, `Pasture`, `Roam`, `Host`
- **Tests:** [crates/vx-core/tests/f10_bodies.rs](crates/vx-core/tests/f10_bodies.rs), [crates/vx-core/tests/f10_behavior.rs](crates/vx-core/tests/f10_behavior.rs), [crates/vx-core/tests/f10_navigation.rs](crates/vx-core/tests/f10_navigation.rs), [crates/vx-render-wgpu/src/rabbits/tests.rs](crates/vx-render-wgpu/src/rabbits/tests.rs), [z_JUEGO/vx-game/src/stream/behavior/tests.rs](z_JUEGO/vx-game/src/stream/behavior/tests.rs), [z_JUEGO/vx-game/src/stream/wildlife/tests.rs](z_JUEGO/vx-game/src/stream/wildlife/tests.rs), [z_JUEGO/vx-game/src/stream/wildlife/hunt/tests.rs](z_JUEGO/vx-game/src/stream/wildlife/hunt/tests.rs), [z_JUEGO/vx-game/src/stream/wildlife/tests/regions.rs](z_JUEGO/vx-game/src/stream/wildlife/tests/regions.rs), [z_JUEGO/vx-game/src/stream/wildlife/tests/walks.rs](z_JUEGO/vx-game/src/stream/wildlife/tests/walks.rs), [z_JUEGO/vx-game/src/stream/wildlife/tests/load.rs](z_JUEGO/vx-game/src/stream/wildlife/tests/load.rs)
- **Datos:** [entidades/perfiles.toml](entidades/perfiles.toml) (embebido en [z_JUEGO/vx-game/src/stream/profiles.rs](z_JUEGO/vx-game/src/stream/profiles.rs))

### Máquinas

Implementa fábricas con recetas configurables, anclas, carros, trenes, herramientas de terreno, persistencia en `jugador.txt`, órdenes `/maq` y modelos voxel instanciados.

- **Archivos:** [crates/vx-core/src/sim/machines.rs](crates/vx-core/src/sim/machines.rs), [crates/vx-core/src/sim/machines/factory.rs](crates/vx-core/src/sim/machines/factory.rs), [crates/vx-core/src/sim/machines/calendar.rs](crates/vx-core/src/sim/machines/calendar.rs), [crates/vx-core/src/sim/machines/transit.rs](crates/vx-core/src/sim/machines/transit.rs), [z_JUEGO/vx-game/src/machines.rs](z_JUEGO/vx-game/src/machines.rs), [z_JUEGO/vx-game/src/machines/catalog.rs](z_JUEGO/vx-game/src/machines/catalog.rs), [z_JUEGO/vx-game/src/machines/commands.rs](z_JUEGO/vx-game/src/machines/commands.rs), [z_JUEGO/vx-game/src/machines/industry.rs](z_JUEGO/vx-game/src/machines/industry.rs), [z_JUEGO/vx-game/src/machines/persistence.rs](z_JUEGO/vx-game/src/machines/persistence.rs), [z_JUEGO/vx-game/src/machines/tools.rs](z_JUEGO/vx-game/src/machines/tools.rs), [z_JUEGO/vx-game/src/machines/vehicle.rs](z_JUEGO/vx-game/src/machines/vehicle.rs), [z_JUEGO/vx-game/src/machines/visual.rs](z_JUEGO/vx-game/src/machines/visual.rs)
- **Tipos y funciones:** `Kind`, `Behavior`, `Factory`, `Recipe`, `Calendar`, `Shuttle`, `Axis`, `Machines`, `Catalog`, `Profile`, `Request`, `machine_command`, `append_save`, `parse_records`
- **Tests:** [crates/vx-core/src/sim/machines/factory/recipe_tests.rs](crates/vx-core/src/sim/machines/factory/recipe_tests.rs), [z_JUEGO/vx-game/src/machines/tests.rs](z_JUEGO/vx-game/src/machines/tests.rs), [z_JUEGO/vx-game/src/machines/industry_tests.rs](z_JUEGO/vx-game/src/machines/industry_tests.rs)
- **Datos:** [assets/maquinas/trituradora.toml](assets/maquinas/trituradora.toml) (cualquier `.toml` en `assets/maquinas/` o en `--maquinas <dir>`)

### Cultivos

Simula el crecimiento por eventos programados, valida soporte y suelo en la autoridad, genera texturas cutout y malla/dibuja los cultivos en un buffer separado del terreno.

- **Archivos:** [crates/vx-core/src/sim/plants.rs](crates/vx-core/src/sim/plants.rs), [crates/vx-core/src/tex/crop.rs](crates/vx-core/src/tex/crop.rs), [crates/vx-jobs/src/crops.rs](crates/vx-jobs/src/crops.rs), [crates/vx-render-wgpu/src/crops_render.rs](crates/vx-render-wgpu/src/crops_render.rs), [z_JUEGO/vx-game/src/stream/farm.rs](z_JUEGO/vx-game/src/stream/farm.rs)
- **Tipos y funciones:** `Species`, `Crop`, `is_soil`, `stage_ticks`, `layer`, `render_stage`, `mesh_section`, `CropRuntime`, `Farm`, `CROP_MESHES_PER_FRAME`
- **Tests:** [crates/vx-core/src/sim/plants/tests.rs](crates/vx-core/src/sim/plants/tests.rs), [z_JUEGO/vx-game/src/stream/simulation/farm_tests.rs](z_JUEGO/vx-game/src/stream/simulation/farm_tests.rs), [z_JUEGO/vx-game/src/stream/p63_tests.rs](z_JUEGO/vx-game/src/stream/p63_tests.rs), [z_JUEGO/vx-game/src/stream/p63_gpu_tests.rs](z_JUEGO/vx-game/src/stream/p63_gpu_tests.rs)

### Personajes

Carga esqueletos, clips, prendas y skins PNG, hornea mallas por hueso con corte de caras internas, anima con IK y mezcla de estados, y dibuja lotes instanciados (avatar y multitud).

- **Archivos:** [crates/vx-character/src/lib.rs](crates/vx-character/src/lib.rs), [crates/vx-character/src/asset.rs](crates/vx-character/src/asset.rs), [crates/vx-character/src/mesh.rs](crates/vx-character/src/mesh.rs), [crates/vx-character/src/motion.rs](crates/vx-character/src/motion.rs), [crates/vx-render-wgpu/src/characters.rs](crates/vx-render-wgpu/src/characters.rs), [crates/vx-render-wgpu/src/characters.wgsl](crates/vx-render-wgpu/src/characters.wgsl), [z_JUEGO/vx-game/src/avatar.rs](z_JUEGO/vx-game/src/avatar.rs), [z_JUEGO/vx-game/src/avatar/wardrobe.rs](z_JUEGO/vx-game/src/avatar/wardrobe.rs), [z_JUEGO/vx-game/src/avatar/crowd.rs](z_JUEGO/vx-game/src/avatar/crowd.rs)
- **Tipos y funciones:** `Skeleton`, `Bone`, `Clip`, `Model`, `Layer`, `Skin`, `Limits`, `Outfit`, `bake`, `bake_arm`, `Animator`, `Action`, `Motion`, `default_clips`, `Characters`, `Avatar`, `Wardrobe`, `Crowd`
- **Tests:** [crates/vx-character/tests/surveyor.rs](crates/vx-character/tests/surveyor.rs), [crates/vx-character/src/lib.rs](crates/vx-character/src/lib.rs) (módulo `tests`), [crates/vx-character/src/mesh.rs](crates/vx-character/src/mesh.rs) (módulo `tests`), [crates/vx-character/src/motion.rs](crates/vx-character/src/motion.rs) (módulo `tests`)
- **Datos:** [crates/vx-character/assets/rig.json](crates/vx-character/assets/rig.json), [crates/vx-character/assets/clips.json](crates/vx-character/assets/clips.json), [crates/vx-character/assets/surveyor.json](crates/vx-character/assets/surveyor.json), y `personaje.txt` en `--save-dir`

### Audio

Sintetiza en memoria los efectos breves de bloques y el ambiente climático estéreo (lluvia, nieve, viento y truenos con atenuación de refugio) sobre un único stream `rodio`.

- **Archivos:** [z_JUEGO/vx-game/src/audio.rs](z_JUEGO/vx-game/src/audio.rs), [z_JUEGO/vx-game/src/audio/weather.rs](z_JUEGO/vx-game/src/audio/weather.rs)
- **Tipos y funciones:** `Cue`, `cue_for`, `Audio`, `SAMPLE_RATE`, `WeatherControl`, `set_weather`, `trigger_thunder`
- **Tests:** módulos `tests` integrados en [z_JUEGO/vx-game/src/audio.rs](z_JUEGO/vx-game/src/audio.rs) y [z_JUEGO/vx-game/src/audio/weather.rs](z_JUEGO/vx-game/src/audio/weather.rs)

### Texturas

Asigna capas del array `32×32`, genera recetas procedurales y cadenas de mips, codifica/decodifica TGA de 32 bits, permite packs en disco y recarga capas en caliente.

- **Archivos:** [crates/vx-core/src/tex/mod.rs](crates/vx-core/src/tex/mod.rs), [crates/vx-core/src/tex/noise.rs](crates/vx-core/src/tex/noise.rs), [crates/vx-core/src/tex/recipes.rs](crates/vx-core/src/tex/recipes.rs), [crates/vx-core/src/tex/minefast.rs](crates/vx-core/src/tex/minefast.rs), [crates/vx-core/src/tex/foliage.rs](crates/vx-core/src/tex/foliage.rs), [crates/vx-core/src/tex/mips.rs](crates/vx-core/src/tex/mips.rs), [crates/vx-core/src/tex/tga.rs](crates/vx-core/src/tex/tga.rs), [crates/vx-render-wgpu/src/texture.rs](crates/vx-render-wgpu/src/texture.rs), [crates/vx-render-wgpu/src/texture_source.rs](crates/vx-render-wgpu/src/texture_source.rs), [crates/vx-render-wgpu/src/foliage.rs](crates/vx-render-wgpu/src/foliage.rs), [crates/vx-render-wgpu/src/reload.rs](crates/vx-render-wgpu/src/reload.rs), [crates/vx-render-wgpu/examples/texture_pack.rs](crates/vx-render-wgpu/examples/texture_pack.rs)
- **Tipos y funciones:** `TileId`, `TileMap`, `TILE`, `MIPS`, `CAP`, `LAYERS`, `render_layer`, `render_cutout`, `TileMips`, `TileMipImages`, `encode`, `decode`, `BlockAtlas`, `TextureSource`, `reload_layer_with_foliage`
- **Tests:** [crates/vx-core/src/tex/tests.rs](crates/vx-core/src/tex/tests.rs), [crates/vx-core/src/tex/mips/tests.rs](crates/vx-core/src/tex/mips/tests.rs), [crates/vx-render-wgpu/src/texture/tests.rs](crates/vx-render-wgpu/src/texture/tests.rs), [crates/vx-render-wgpu/src/texture_source/tests.rs](crates/vx-render-wgpu/src/texture_source/tests.rs), [crates/vx-render-wgpu/src/reload/tests.rs](crates/vx-render-wgpu/src/reload/tests.rs), [crates/vx-render-wgpu/src/reload/foliage_tests.rs](crates/vx-render-wgpu/src/reload/foliage_tests.rs)
- **Datos:** [assets/textures/minefast-rust/manifest.tsv](assets/textures/minefast-rust/manifest.tsv) y capas `layer-00.tga`..`layer-55.tga` en `assets/textures/minefast-rust/`

### Importador

Herramienta offline que valida rutas/URIs, lee `.glb`/`.gltf` rígidos, convierte cajas, paleta, jerarquía y clips al formato JSON de `vx-character` y verifica que sea horneable.

- **Archivos:** [tools/vx-import/src/main.rs](tools/vx-import/src/main.rs)
- **Tipos y funciones:** `Config`, `ForwardAxis`, `OriginMode`, `parse_args`, `run_cli`, `parse_glb`, `resolve_buffer_path`, `decode_data_uri`
- **Tests:** módulo `tests` integrado en [tools/vx-import/src/main.rs](tools/vx-import/src/main.rs)

---

## Tests de contrato

Estos archivos no deben editarse en cambios normales: protegen invariantes observables del núcleo y del mallador.

| Test de contrato | Qué protege |
|---|---|
| [crates/vx-core/tests/contrato_paleta.rs](crates/vx-core/tests/contrato_paleta.rs) | Exactitud y tamaño de `PackedIndices`, coste de `Section::uniform`, ida y vuelta de `Section::from_raw`/`get` y hashes deterministas de `Plain`, `Caves` y `City`. |
| [crates/vx-core/tests/contrato_ids_por_seccion.rs](crates/vx-core/tests/contrato_ids_por_seccion.rs) | Tope de 256 ids distintos en el mundo generado, tabla `bits_for` (9–13 bits sobre 256 ids), manejo de varios estados por material y respaldo del halo sin tabla directa. |
| [crates/vx-core/tests/contrato_mundo_vertical.rs](crates/vx-core/tests/contrato_mundo_vertical.rs) | Rango vertical (`-256..=799`, 33 secciones), clave/versión de `WorldSpec::vertical`, fondo no minable, mínimo de materiales, superficie/aire y 24 hashes de `WorldKind::Vertical`. |
| [crates/vx-core/tests/contrato_biomas.rs](crates/vx-core/tests/contrato_biomas.rs) | Catálogo de 14 biomas (`BiomeId`), hashes de `biome_at`, independencia del orden de lectura e hilos, cobertura, tamaño de parches, continuidad de altura y separación respecto a `WorldKind::Vertical`. |
| [crates/vx-mesh/tests/contrato_mesher.rs](crates/vx-mesh/tests/contrato_mesher.rs) | Equivalencia exacta de caras unitarias y área entre `mesh_naive`, `mesh_greedy` y `mesh_binary`, cota de quads de greedy y límites dentro de `32³`. |
| [crates/vx-mesh/tests/contrato_vertices.rs](crates/vx-mesh/tests/contrato_vertices.rs) | Expansión `build_buffers` (4 vértices y 6 índices por quad), validez de índices, posiciones locales `0..=32` y herencia de dirección y material del quad. |
