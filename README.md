# Voxelcraft

**English** · [Español](README.es.md)

![A river with small islands running between forests and mountains](docs/imagenes/rio.jpg)

**Voxelcraft is an open-source voxel engine and sandbox building game written in Rust with `wgpu`.** Besides one-metre blocks, the world supports fine pieces down to `1/8` of a block, with sky and block lighting, flowing water, rivers and multithreaded chunk streaming.

| | |
|---|---|
| ![Thunderstorm over the coast](docs/imagenes/tormenta.jpg) | ![Rabbits with three different coats](docs/imagenes/fauna.jpg) |
| Weather with rain, snow and thunderstorms | Wildlife with persistent populations |
| ![Mill with a motor, shafts, a belt and a chest](docs/imagenes/taller.jpg) | ![Visitors of different heights](docs/imagenes/personajes.jpg) |
| Machines and transport | Characters, outfits and body sizes |

## Features

- **Procedural worlds:** two world types, *Paisaje* (landscape, 20 biomes) and *Clásico* (classic, 14 biomes), with rivers that run to the sea.
- **Building:** place and break whole blocks, or carve fine pieces with the Chisel. Creative mode adds a searchable inventory with unlimited blocks.
- **Long view distance:** binary greedy meshing, `×2` and `×4` level-of-detail rings and a far horizon of up to 8192 blocks.
- **Lighting and sky:** sky light, block light, ambient occlusion, dynamic lights, a day and night cycle, and 2D or volumetric clouds.
- **Water:** rivers, lakes and a flowing-water simulation at 20 ticks per second.
- **Weather and wildlife (classic worlds only):** regional rain, snow and thunderstorm fronts; rabbits, wolves and lynxes that hunt, breed and keep living far from the player.
- **Machines:** motors, mills, belts, drills, cars and straight railways, with recipes you can add in TOML.
- **Characters:** first and third person, outfits, and an offline glTF/GLB importer.
- **Saved worlds:** deterministic generation from a seed, with autosave.

A ready-to-run Windows executable is available on the [Releases page](https://github.com/202224052roldan/MotorVoxel/releases).

## Requirements

- **Rust.** CI uses version 1.99.1.
- **A GPU supported by `wgpu`:** Vulkan, Direct3D 12, Metal or OpenGL.
- **Sound on Linux (optional):** ALSA headers (`libasound2-dev` on Debian and Ubuntu).

Development and play-testing happen on Windows with Vulkan. Reports from other systems are welcome.

## Build and play

```sh
git clone https://github.com/202224052roldan/MotorVoxel.git
cd MotorVoxel
cargo run --release -p vx-game
```

On Linux, add `--features audio-linux` to enable sound. A few useful ways to start:

```sh
# Skip the menu and enter a temporary world
cargo run --release -p vx-game -- --no-menu

# Try creative mode in a temporary world
cargo run --release -p vx-game -- --creativo

# Open the machine workshop
cargo run --release -p vx-game -- --no-menu --taller

# List every option
cargo run --release -p vx-game -- --help
```

## Controls

| Key | Action |
|---|---|
| Click the window / `Esc` | Capture the mouse / pause |
| `W` `A` `S` `D` and mouse | Move and look |
| `Space` / `Shift` | Jump, or go up when flying or swimming / run |
| `F` | Toggle flying |
| `Ctrl` or `C` | Crouch, or go down when flying |
| `1`–`9`, `0` or wheel | Pick a hotbar slot (the Chisel starts in `0`) |
| Left / right / middle click | Break / place / copy the block you are looking at |
| `G`, `X`, `Y`, `Z`, `R`, `M` | With the Chisel: shape, size, rotation and material |
| `R` (without the Chisel) | Use the machine you are looking at |
| `I` | Creative inventory (creative worlds only) |
| `T` or `/` | Console |
| `F3` / `F5` / `F6` | Debug panel / third person / outfits |

## Find your way around the code

The game interface, code comments and detailed guides are in Spanish; identifiers are in English. Contributions and issues in either language are welcome.

| Path | Contents |
|---|---|
| [FUNCIONES.md](FUNCIONES.md) | **Feature map: which file to open for each feature** |
| `z_JUEGO/vx-game/` | The game: menus, player, console, weather, machines and audio |
| `crates/vx-core/` | Blocks, world generation, rivers, light, saves and simulation |
| `crates/vx-mesh/` | Section, water and horizon meshers |
| `crates/vx-jobs/` | Worker thread pool |
| `crates/vx-render/`, `crates/vx-render-wgpu/` | Render interface and its `wgpu` backend with WGSL shaders |
| `crates/vx-character/`, `tools/vx-import/` | Characters and the glTF importer |
| `assets/`, `entidades/` | Textures, weather, machine recipes and animal profiles |

More reading: [how to play](docs/jugar.md), [architecture](docs/arquitectura.md), [design decisions](docs/decisiones.md), [creative mode](docs/creativo.md), [machines](docs/maquinas.md), [weather](docs/clima.md), [wildlife](docs/fauna.md), [characters](docs/personajes.md) and [importing models](docs/importar-modelos.md).

## Origin

This repository is the open-source edition of the original **Voxelcraft**, a private repository with more than 700 commits. It starts from a clean copy of that code, so the earlier history is not included here.

## Status and limitations

- There is no survival mode or multiplayer yet.
- Wildlife and dynamic weather only exist in classic worlds.
- Rivers can show small gaps next to steep banks.
- Railways are straight lines between two stations.
- Worlds from older generator versions cannot be opened.

## Contributing

Read [CONTRIBUTING.md](CONTRIBUTING.md) to set up the project and [AGENTS.md](AGENTS.md) for the rules that people and AI agents follow.

## License

Code is available under either [MIT](LICENSE-MIT) or [Apache 2.0](LICENSE-APACHE), at your option. Game assets are CC0, except for the `font8x8` font (MIT crate with public-domain glyphs). See [docs/ASSETS.md](docs/ASSETS.md) for details.
