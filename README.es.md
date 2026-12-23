# Voxelcraft

[English](README.md) · **Español**

![Río con islotes entre bosques y montañas](docs/imagenes/rio.jpg)

**Voxelcraft es un motor de vóxeles de código abierto y un juego de construcción, escritos en Rust con `wgpu`.** Además de bloques de un metro, el mundo admite piezas finas de hasta `1/8` de bloque, con iluminación por cielo y por bloque, agua, ríos y carga multihilo por streaming.

| | |
|---|---|
| ![Tormenta sobre la costa](docs/imagenes/tormenta.jpg) | ![Conejos con tres pelajes](docs/imagenes/fauna.jpg) |
| Clima con lluvia, nieve y tormentas | Fauna con poblaciones persistentes |
| ![Molino con motor, ejes, cinta y cofre](docs/imagenes/taller.jpg) | ![Visitantes de varias estaturas](docs/imagenes/personajes.jpg) |
| Máquinas y transporte | Personajes, vestuario y estaturas |

## Qué se puede hacer hoy

- **Menú y mundos persistentes:** pantalla de inicio con lista de mundos en `mundos/`, creación de partidas con semilla numérica, de texto o aleatoria, guardado automático y detección de mundos incompatibles.
- **Dos tipos de mundo y dos modos de juego:** *Paisaje* (20 biomas) y *Clásico* (14 biomas), con ríos opcionales activos por defecto. Cada mundo puede ser *clásico* (bloques finitos) o *creativo* (bloques ilimitados e inventario visual con `I`).
- **Construcción y luz:** romper y colocar bloques enteros, tallar y colocar piezas finas con el Cincel, antorchas en la mano y colocadas con luz cálida, y efectos de sonido sintetizados en memoria.
- **Terreno lejano y atmósfera:** streaming en hilos de trabajo, anillos de nivel de detalle (`×2`, `×4`) y horizonte lejano, ciclo de día y noche, nubes 2D o volumétricas y niebla por bioma.
- **Clima y fauna (en Mundo Clásico):** frentes regionales de lluvia, nieve y tormentas con rayos, audio estéreo y manto visual de nieve; poblaciones persistentes de conejos, lobos y linces con simulación regional.
- **Mecanismos y personajes:** taller de máquinas, núcleos, anclas, herramientas, carros y trenes rectos mediante `/maq`; avatar de huesos rígidos en primera y tercera persona, vestuario, visitantes y conversor glTF/GLB offline (`vx-import`).

Hay un ejecutable para Windows listo para usar en la página de [Releases](https://github.com/202224052roldan/MotorVoxel/releases).

## Requisitos

- **Rust:** la integración continua compila y prueba el workspace con **Rust 1.99.1** (ver `.github/workflows/ci.yml`).
- **GPU compatible con `wgpu`:** Vulkan, Direct3D 12, Metal u OpenGL.
- **Linux con sonido (opcional):** cabeceras de ALSA (`libasound2-dev` en Debian y Ubuntu) al activar `--features audio-linux`. En Windows y macOS el sonido entra por defecto; si no hay dispositivo de salida, el juego sigue en silencio.

## Compilar y jugar

Desde la raíz del repositorio:

```sh
cargo run --release -p vx-game
```

En Linux, para compilar con salida de sonido:

```sh
cargo run --release -p vx-game --features audio-linux
```

Arranques rápidos útiles:

```sh
# Entrar directo al mundo sin pasar por el menú (partida temporal)
cargo run --release -p vx-game -- --no-menu

# Abrir o crear una partida en una carpeta concreta
cargo run --release -p vx-game -- --save-dir mundos/mi-mundo

# Probar el modo creativo en una partida temporal
cargo run --release -p vx-game -- --creativo

# Ver todas las opciones de línea de comandos
cargo run --release -p vx-game -- --help
```

## Controles esenciales

| Tecla | Acción |
|---|---|
| Clic en la ventana | Capturar el ratón |
| `Esc` | Pausa y soltar el ratón (otra vez vuelve al juego) |
| `W` `A` `S` `D` / Ratón | Moverse y mirar |
| `Espacio` / `Mayús` | Saltar (subir volando o nadando) / correr |
| `F` | Activar o desactivar el vuelo |
| `Ctrl` o `C` | Agacharse en tierra o bajar en vuelo |
| `1`–`9`, `0` o rueda | Elegir ranura de la barra rápida (el Cincel empieza en `0`) |
| Clic izq. / der. / central | Quitar bloque / colocar / copiar bloque apuntado |
| `G`, `X`, `Y`, `Z`, `R`, `M` | Con el Cincel: forma, tamaño, rotar y material |
| `X` (sin Cincel) | Mantener para paso lento |
| `R` (sin Cincel) | Usar el mecanismo apuntado |
| `I` | Inventario creativo (solo en modo creativo) |
| `F3` / `T` o `/` | Panel de diagnóstico / consola de comandos |
| `F5` / `F6` / `E` | Tercera persona / vestuario / saludar visitantes (`--personajes`) |

La lista completa de controles, comandos de consola y presets está en [docs/jugar.md](docs/jugar.md).

## Estructura del repositorio

| Ruta | Contenido |
|---|---|
| `z_JUEGO/vx-game/` | Ejecutable del juego (`vx-game`): menú, jugador, consola, clima, fauna, mecanismos, creativo y audio |
| `crates/vx-core/` | Bloques, paletas, formas *boxel*, generación de mundo, biomas, ríos, texturas y núcleos de simulación |
| `crates/vx-mesh/` | Malladores (*meshers*) de secciones y geometría de vértices |
| `crates/vx-jobs/` | Pool de hilos de trabajo con prioridades |
| `crates/vx-render/` | Interfaz abstracta de render, atmósfera, nubes, interfaz superpuesta y fuente 8×8 |
| `crates/vx-render-wgpu/` | Backend gráfico `wgpu`, animales, personajes y ejemplo `texture_pack` |
| `crates/vx-character/` | Esqueleto, clips, composición de capas y avatar base (`assets/`) |
| `tools/vx-import/` | Importador offline de modelos glTF 2.0 / GLB al formato JSON de personajes |
| `assets/` | Configuración del clima (`clima.toml`), perfiles de máquinas (`maquinas/`) y pack de texturas `minefast-rust/` |
| `entidades/` | Perfiles y máquinas de comportamiento de fauna (`perfiles.toml`) |
| `docs/` | Guías de uso, documentación técnica y procedencia de recursos |

## Documentación

- **¿Dónde está cada cosa en el código?** [FUNCIONES.md](FUNCIONES.md)
- **Guías de uso:**
  - [Jugar, menú, controles y consola](docs/jugar.md)
  - [Modo creativo](docs/creativo.md)
  - [Taller de mecanismos](docs/maquinas.md)
  - [Clima en Mundo Clásico](docs/clima.md)
  - [Personajes, vestuario y cámara](docs/personajes.md)
  - [Fauna y perfiles de especies](docs/fauna.md)
  - [Importar modelos glTF/GLB](docs/importar-modelos.md)
- **Técnica y contribución:** [docs/arquitectura.md](docs/arquitectura.md), [docs/decisiones.md](docs/decisiones.md), [CONTRIBUTING.md](CONTRIBUTING.md) y [AGENTS.md](AGENTS.md)
- **Recursos y licencias:** [docs/ASSETS.md](docs/ASSETS.md)

## Origen

Este repositorio es la edición de código abierto del **Voxelcraft** original, un repositorio privado con más de 700 commits. Parte de una copia limpia de ese código, así que el historial anterior no está incluido aquí.

## Estado y limitaciones

- No hay modo supervivencia ni multijugador en esta versión.
- La fauna silvestre y el clima dinámico solo existen en **Mundo Clásico**; el tipo *Paisaje* conserva el cielo anterior.
- Los ríos pueden presentar cortes puntuales junto a orillas con desnivel pronunciado.
- En mecanismos, los carros avanzan en línea recta por cada eje y los trenes recorren tramos rectos entre dos estaciones (sin curvas, cruces ni montaje libre de vehículos).
- El menú de mundos no ofrece vista previa ni renombrado, y borrar un mundo elimina su carpeta directamente sin pasar por la papelera.

## Licencia

- **Código:** doble licencia `MIT OR Apache-2.0` ([LICENSE-MIT](LICENSE-MIT) y [LICENSE-APACHE](LICENSE-APACHE)).
- **Recursos gráficos, de personaje y de audio:** CC0-1.0, salvo la fuente `font8x8` (crate MIT con glifos en dominio público). Detalle completo en [docs/ASSETS.md](docs/ASSETS.md).
