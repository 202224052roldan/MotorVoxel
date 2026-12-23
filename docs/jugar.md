# Jugar con Voxelcraft

Guía del menú, la gestión de mundos, los controles, la consola, los presets gráficos y las opciones de arranque de `vx-game`.

## Arranque

Desde la raíz del repositorio:

```sh
cargo run --release -p vx-game
```

Sin argumentos se abre la **pantalla de inicio**. Para entrar directamente en un mundo temporal sin menú:

```sh
cargo run --release -p vx-game -- --no-menu
```

Para abrir directamente una partida guardada:

```sh
cargo run --release -p vx-game -- --save-dir mundos/mi-mundo
```

En Linux, añade `--features audio-linux` si tienes instaladas las cabeceras de ALSA (`libasound2-dev` en Debian y Ubuntu) y quieres activar el sonido. En Windows y macOS el audio se compila por defecto; si no hay salida disponible, el juego continúa en silencio.

## Pantalla de inicio y menú

```text
Inicio ─ «Jugar» ──────► Tus mundos ─ Intro ─► Entrar / Borrar / Volver
   │                       │                       │
   │                       └─ rueda, flechas,      └─ «Borrar» pide confirmación:
   │                          Av/Re Pág               «Borrar para siempre» / «Cancelar»
   ├─ «Crear mundo» ───► Modo de juego, Nombre, Semilla, Tipo de mundo, Ríos ─► «Crear»
   ├─ «Ajustes» ───────► Calidad, distancia, FOV, sensibilidad, nubes, niebla y HUD
   └─ «Salir»
```

| Tecla en menús | Efecto |
|---|---|
| Flechas, `Tab` / `Mayús+Tab` | Mover el foco |
| `Intro` o `Espacio` | Activar botón, alternar opción o editar campo |
| `Esc` | Volver atrás (en Inicio no cierra: usa «Salir») |
| Rueda, `Re Pág` / `Av Pág` | Desplazar la lista de mundos |

- En los campos de texto («Nombre» y «Semilla»), `Intro` confirma la edición y `Esc` descarta lo escrito. El valor también se conserva al cambiar de campo o pulsar «Crear».
- Al pulsar «Entrar» o «Crear» con ríos activados la primera vez, aparece la pantalla **«Preparando ríos»** (cancelable con `Esc` o «Cancelar»). Las siguientes cargas usan la caché en disco.
- Durante la partida, `Esc` abre el menú de **Pausa**: «Volver al juego», «Inventario creativo (I)» (solo en creativo), «Ajustes» y **«Guardar y volver al inicio»** (si el mundo se abrió desde el menú) o **«Guardar y salir»** (si se lanzó con `--save-dir` o `--no-menu`).

## Mundos y carpeta `mundos/`

Los mundos creados desde el menú viven en `mundos/<carpeta>/` (relativa al directorio de trabajo). Cada carpeta guarda los datos de la partida y sus metadatos:

| Archivo o carpeta | Contenido |
|---|---|
| `mundo.txt` | Metadatos (`formato`, `nombre`, `semilla`, `tipo`, `rios`, `modo`, `creado`) |
| `ajustes.txt` | Ajustes gráficos y de interfaz propios de ese mundo |
| `jugador.txt` | Posición, mirada, vuelo, barra rápida, reloj y estado de mecanismos |
| `personaje.txt` | Perfil cosmético de `F6` (estatura, capas visibles y distancia de cámara) |
| `fauna.v1` | Poblaciones silvestres, edades y raciones de pasto (solo en Mundo Clásico) |
| `gravedad-entidades.txt` | Gravedad personalizada de entidades si se modificó con `entidad gravedad` |
| `cache/` | Caché de la red de ríos (`.vxrn`) |

Ejemplo de `mundo.txt`:

```text
# Mundo de Voxelcraft. Formato: clave = valor; las líneas con # se ignoran.
# tipo: paisaje | clasico. rios: si | no. modo: clasico | creativo.
formato = 1
nombre = Aldea del río
semilla = 1234
tipo = clasico
rios = si
modo = clasico
creado = 2026-12-23 12:00
```

- **Nombre de carpeta:** se deriva del nombre visible en minúsculas ASCII (tildes, diéresis y `ñ` transliteradas), números y guiones. Si la carpeta ya existe se añade `-2`, `-3`… Los nombres sin caracteres utilizables se guardan como `mundo`, y los nombres reservados de Windows llevan el sufijo `-mundo`.
- **Semilla:** si es un entero de 32 bits se usa tal cual; si está vacía se sortea con el reloj y se escribe en `mundo.txt`; si es texto se deriva de forma determinista con FNV-1a de 32 bits y mezcla final fmix32.
- **Tipo de mundo y modo de juego:** son independientes. «Crear mundo» preselecciona *Clásico* con ríos activados; puedes cambiar a *Paisaje* o desactivar los ríos antes de crear. El modo (*Clásico* o *Creativo*) queda fijado en `mundo.txt`.
- **Borrado:** la opción «Borrar» verifica que la carpeta canónica esté dentro de `mundos/` y la elimina directamente, sin pasar por la papelera.

### Ajustes persistentes (`ajustes.txt`)

Al salir de «Ajustes» se guarda `ajustes.txt` en la carpeta del mundo (si hay `--save-dir`) o en el directorio de trabajo. Al crear un mundo desde el menú se copian los ajustes actuales del menú a la nueva carpeta. Los flags de la línea de órdenes siempre mandan sobre `ajustes.txt`.

| Clave | Valores | Notas |
|---|---|---|
| `calidad` | `bajo`, `medio`, `alto`, `ultra` | Se aplica al reiniciar el render |
| `distancia` | `2`–`16` | Columnas de streaming ×1 |
| `campo_vision` | `60`–`110` | Grados verticales (por defecto `80`) |
| `sensibilidad` | `0.2`–`3.0` | Multiplicador del ratón (por defecto `1.0`) |
| `nubes` | `off`, `2d`, `volumetric` | También admite `apagadas`, `capa`, `volumétricas` |
| `niebla` | `si` / `no` | Requiere atmósfera |
| `hud` | `si` / `no` | Visibilidad de HUD y barra rápida |

## Mundos de versión antigua o incompatibles

Al leer la lista de `mundos/`, el juego compara la cabecera de `world.vxed` con `mundo.txt` (tipo, semilla, ríos y versión del generador) sin abrir la partida completa:

| Etiqueta en la lista | Motivo |
|---|---|
| `versión antigua` | Guardado con una versión anterior del generador; se puede borrar, pero no abrir |
| `versión nueva` | Guardado con una versión más reciente del generador o un `mundo.txt` de formato superior |
| `no coincide` | La semilla, el tipo de mundo o el ajuste de ríos no coinciden con `mundo.txt` |
| `otro modo` | Se pidió `--creativo` sobre una partida clásica existente |
| `dañado` | Metadatos o cabecera ilegibles |

En el menú, pulsar «Entrar» sobre un mundo incompatible no cierra el juego: muestra el motivo y permite seguir usando «Borrar». Desde la terminal (`--save-dir`), el mensaje sale por `stderr` y el proceso termina con código `1`. Las carpetas sin `mundo.txt` válido o con `rios` ilegible se omiten en la lista con un aviso en la terminal.

## Controles completos

| Tecla o botón | Acción |
|---|---|
| Clic en la ventana | Capturar el ratón (al perder el foco se suelta) |
| `Esc` | Abrir o cerrar la pausa |
| `W` `A` `S` `D` | Desplazamiento horizontal |
| Ratón | Girar la vista (hasta ±89° en vertical) |
| `Espacio` | Saltar; subir volando o nadando |
| `Mayús` izq. | Correr |
| `F` | Alternar vuelo |
| `Ctrl` izq. o `C` | Agacharse en tierra o bajar en vuelo |
| `X` (sin Cincel) | Mantener pulsada para avanzar al 20 % de velocidad (tiene prioridad sobre `Mayús`) |
| `1`–`9`, `0` o rueda | Seleccionar ranura de la barra rápida (`0` es la décima, donde empieza el Cincel) |
| Clic izquierdo | Quitar bloque entero; con Cincel, retirar un microcubo `2×2×2/16` |
| Clic derecho | Colocar bloque (o antorcha); con Cincel, colocar la pieza fina |
| Clic central | Copiar el bloque apuntado (finito en clásico, ilimitado en creativo) |
| `G` (con Cincel) | Cambiar forma preajustada: bloque entero, losa, escalera o poste `4×10×4/16` |
| `X`, `Y`, `Z` (con Cincel) | Cambiar el tamaño de la pieza en ese eje |
| `R` (con Cincel) | Rotar la pieza fina sobre el eje vertical |
| `M` (con Cincel) | Recorrer el material de la pieza fina |
| `R` (sin Cincel) | Usar el mecanismo apuntado (recoger, cargar, montar…) |
| `I` | Abrir o cerrar el inventario creativo (solo en modo creativo) |
| `F3` | Mostrar u ocultar el panel de diagnóstico |
| `T` o `/` | Abrir la consola (`/` añade la barra inicial) |
| `F5` | Alternar primera y tercera persona |
| `F6` | Abrir o cerrar el vestuario del personaje |
| `E` | Saludar al visitante apuntado (con `--personajes`) |
| `N` | Ciclar niebla: normal, poca, sin niebla (con atmósfera) |
| `U` | Verter una fuente de agua (con `--water`) |

Mientras el Cincel está seleccionado en cualquier ranura, `X` y `R` editan la pieza tanto en modo clásico como en creativo. Con cualquier otra ranura (incluida vacía), `X` activa el paso lento y `R` actúa sobre mecanismos.

Para iluminar, obtén una antorcha con `give antorcha`, selecciónala para alumbrar con la mano y colócala con clic derecho.

## Consola de comandos

Abre la consola con `T` o `/`. Admite `/` inicial opcional, mayúsculas o minúsculas indistintas, historial con flechas arriba/abajo (50 entradas), `Retroceso`, `Intro` para ejecutar y `Esc` para cerrar.

| Orden | Descripción |
|---|---|
| `help` o `?` | Lista resumida de órdenes |
| `time set <hh:mm\|tick\|amanecer\|mediodia\|atardecer\|noche>` | Cambia la hora del día |
| `time freeze <on\|off\|toggle>` | Pausa, reanuda o alterna el reloj solar |
| `time speed <0..100>` | Multiplicador de velocidad del ciclo día/noche |
| `time day_length <1..240>` | Duración del día en minutos reales |
| `preset [bajo\|medio\|alto\|ultra]` | Muestra o cambia el preset gráfico (remonta el render en la misma ventana) |
| `radius <2..16>` | Cambia el radio de streaming `×1` en columnas |
| `clouds <off\|2d\|volumetric>` | Cambia el modo de nubes en caliente |
| `clouds coverage <auto\|0..1>` | Fija la cobertura o la devuelve al clima |
| `clima [auto\|despejado\|cirros\|altoestratos\|cumulos\|nublado\|cubierto\|lluvia\|nieve\|tormenta\|llovizna\|ventisca] [1-5]` | Consulta o fuerza el tiempo en Mundo Clásico (ver [clima.md](clima.md)) |
| `fog <on\|off\|biome <on\|off>\|margin <0..512>\|scale <0..4>>` | Ajusta la niebla en caliente |
| `lod` | Muestra el estado de `×1`, `×2`, `×4`, horizonte y vista |
| `lod x2 <1..48\|auto\|off>` / `lod x4 <1..64\|auto\|off>` | Ajusta los anillos intermedios sin mover `radius` |
| `lod horizonte <1024..8192\|off\|recargar>` | Ajusta o reconstruye el horizonte lejano |
| `lod vista <96..16384\|auto>` / `lod recargar` / `lod auto` | Ajusta el radio visual o recarga/restaura anillos |
| `hud <on\|off\|f3>` | Muestra/oculta el HUD o alterna el panel `F3` |
| `fly <on\|off>` | Activa o desactiva el vuelo |
| `tp <x> <y> <z>` | Teletransporta al jugador (admite `~` relativo, p. ej. `tp ~ ~50 ~`) |
| `pos` | Muestra coordenadas, columna, rumbo y mirada |
| `biome` | Indica el bioma de superficie actual |
| `locate <bioma>` | Busca un parche amplio del bioma (radio 4096 bloques) y sugiere un `tp` |
| `locate rio [radio] [ancho mínimo]` | Busca el tramo de río más cercano (radio por defecto 4096, máx. 16384) |
| `give <material> [cantidad]` | Añade bloques u objetos a la barra rápida (p. ej. `give arcilla 5`) |
| `entidad …` | Física de prueba, fauna y gravedad (ver [fauna.md](fauna.md)) |
| `maq …` | Taller de mecanismos, carros y trenes (ver [maquinas.md](maquinas.md)) |

## Presets gráficos

Los presets se eligen desde «Ajustes», con `--graphics` o con `preset` en consola. Cualquier opción explícita pasada en línea de comandos prevalece sobre el preset.

| Preset | Radio `×1` | Horizonte | Mejoras de luz | Perspectiva aérea | Luces/sección | Oclusión de luces | Anillo sin AO | Presupuesto streaming |
|---|---:|---:|---|---|---|---|---:|---:|
| `bajo` | 4 | — | Ninguna | No | 4 | No | — | 2 ms |
| `medio` | 6 | — | Básicas | Sí | 8 | No | — | 2 ms |
| `alto` | 8 | 4096 | Todas | Sí | 16 | No | 4 | 8 ms |
| `ultra` | 10 (`12` sin LOD) | 8192 | Todas | Sí | 32 | Sí | 4 | 8 ms |

`--graphics auto` elige automáticamente según el adaptador que expone `wgpu`: GPU dedicada → `alto`; integrada o virtual con Vulkan, DX12 o Metal → `medio`; integrada con OpenGL, CPU o desconocida → `bajo`.

En los mundos de biomas verticales, todos los presets activan los anillos intermedios (`×2` y `×4`) salvo si se pasa `--no-lod`. En `alto` y `ultra`, las nubes volumétricas permiten ver precipitación y rayos en Mundo Clásico; OpenGL utiliza nubes 2D y limita el horizonte a 2048 bloques.

## Opciones de arranque útiles

Consulta la lista exhaustiva con `cargo run --release -p vx-game -- --help`.

### Sesión, mundo y guardado

| Opción | Uso |
|---|---|
| `--no-menu` | Entra directo al mundo sin pantalla de inicio |
| `--save-dir RUTA` | Guarda la partida en disco (checkpoint cada 30 s y al salir) |
| `--creativo` | Arranca en modo creativo (no convierte partidas clásicas existentes) |
| `--vertical-classic` | Genera Mundo Clásico (14 biomas) en lugar de Paisaje (20 biomas) |
| `--vertical` | Aceptado por compatibilidad (Paisaje es el mundo por defecto) |
| `--seed N` | Semilla `0..4294967295` (por defecto `20261027`) |
| `--water` | Activa agua transparente con flujo a 20 Hz y tecla `U` |
| `--rivers` / `--no-rivers` | Activa o desactiva ríos (activos por defecto en mundos nuevos; implican `--water`) |
| `--rivers-cache RUTA` | Carpeta explícita de caché `.vxrn` (con `--save-dir` se usa `<carpeta>/cache`) |
| `--sim-blocks` | Activa caída de arena y grava en la simulación |

### Jugador, ventana e interfaz

| Opción | Uso |
|---|---|
| `--at X Y Z RUMBO MIRADA` | Posición y ángulos iniciales en grados |
| `--fly` | Empieza en modo vuelo |
| `--pitch G` | Inclinación inicial de la mirada (`-85..=85`) |
| `--fov G` | Campo de visión vertical (`60..=110`, por defecto `80`) |
| `--sensitivity X` | Multiplicador de sensibilidad del ratón (`0.2..=3.0`) |
| `--hud on\|off` | Muestra u oculta el HUD al arrancar |
| `--width W --height H` | Resolución inicial (por defecto `1280×720`) |

### Gráficos, LOD, atmósfera, tiempo y texturas

| Opción | Uso |
|---|---|
| `--graphics bajo\|medio\|alto\|ultra\|auto` | Preset gráfico |
| `--radius N` | Radio de streaming `×1` en columnas (por defecto `6` sin preset) |
| `--view-radius B` | Radio visual en bloques (entre `(radius+1)*32` y `16384`) |
| `--lod-volumetric` | Activa anillos `×2` y `×4` |
| `--lod-horizon B` | Activa horizonte lejano (`1024..=8192`, implica `--lod-volumetric`) |
| `--no-lod` | Desactiva los anillos y el horizonte del preset |
| `--far-no-ao-radius N` / `--full-ao` | Configura o elimina el anillo sin oclusión ambiental |
| `--clouds off\|2d\|volumetric` | Modo de nubes |
| `--cloud-coverage 0..1` | Cobertura fija de nubes |
| `--cloud-dmax B` | Distancia máxima del raymarch volumétrico |
| `--fog-off`, `--fog-scale X`, `--fog-margin N`, `--fog-start N`, `--fog-density K` | Ajustes de niebla |
| `--no-aerial`, `--no-emissive`, `--no-biome-fog` | Desactivan perspectiva aérea, texturas emisivas o niebla por bioma |
| `--time HH:MM` | Hora inicial |
| `--day-length MIN` | Duración del día en minutos reales (`1..=240`) |
| `--freeze-time` / `--time-speed X` | Congelar reloj o fijar velocidad (`0..=100`) |
| `--day-night` / `--no-day-night` | Activar o fijar mediodía sin ciclo |
| `--texture-style classic\|minefast` | Elegir estilo procedural integrado |
| `--texture-pack DIRECTORIO_TGA` | Cargar un pack TGA externo |
| `--skylight`, `--blocklight`, `--hand-light` | Opciones de iluminación |
| `--lights N`, `--lights-per-section N`, `--light-occlusion` | Luces dinámicas y su oclusión |
| `--lighting-preset full` | Activa pila completa de iluminación y atmósfera |
| `--lighting-quality off\|high`, `--lighting-quality-features LISTA` | Activa mejoras (`ambient,tonemap,dither,sundisc,fogheight,inscatter,torch`) |

### Funciones específicas y pruebas

| Opción | Uso |
|---|---|
| `--clima <estado>` | Estado inicial en Clásico (`lluvia:5`, `nieve:2`, `tormenta`, etc.; ver [clima.md](clima.md)) |
| `--sin-fauna`, `--conejos`, `--conejos-ia` | Control de fauna y demostraciones (ver [fauna.md](fauna.md)) |
| `--taller`, `--maquinas DIRECTORIO` | Escena de prueba y perfiles TOML de mecanismos (ver [maquinas.md](maquinas.md)) |
| `--personajes`, `--tercera-persona`, `--estatura`, `--rejilla-personaje`, `--modelo`, `--skin`, `--prenda` | Opciones de avatar y visitantes (ver [personajes.md](personajes.md)) |
| `--workers N`, `--dispatch N`, `--inflight N`, `--stream-budget-ms X`, `--no-view-priority`, `--vertical-window N` | Ajuste fino del pool y el streaming |
| `--frames N`, `--sim-ticks N` | Parada automática tras `N` frames o ticks (`--sim-ticks` requiere `--water`, `--save-dir` o `--sim-blocks`) |
| `--bench-maquinas`, `--bench-personajes 30\|100\|256`, `--bench-fauna 200\|256\|512\|1024` | Escenas de carga integradas |
