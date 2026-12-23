# Procedencia de recursos gráficos y de audio

Este documento registra la autoría, procedencia y licencia de los recursos incluidos o generados por el repositorio.

Las láminas PNG de referencia del conejo, del lobo y del lince ya no están en el repositorio.

## Lobo y lince

- Gemini generó para Voxelcraft las láminas originales de trabajo del lobo y sus pelajes, y del lince y sus pelajes, usadas como guía de diseño. El ejecutable construye en memoria las mallas y las cuatro variantes de color por especie; las referencias PNG no se incluyen ni se distribuyen.
- Los recursos procedurales del [lobo](../crates/vx-render-wgpu/src/rabbits/wolf.rs) y del [lince](../crates/vx-render-wgpu/src/rabbits/lynx.rs) se ofrecen bajo [CC0-1.0](https://creativecommons.org/publicdomain/zero/1.0/legalcode.en).
- El código fuente conserva la licencia del proyecto (`MIT OR Apache-2.0`).

## Conejo

- Se usaron vistas de referencia y pelajes del proyecto como guía de proporciones y color. El ejecutable no carga ni distribuye esas láminas.
- La [malla](../crates/vx-render-wgpu/src/rabbits/mesh.rs) y los [tres mapas de pelaje](../crates/vx-render-wgpu/src/rabbits/skin.rs) son diseños procedurales de Voxelcraft. Los recursos generados se ofrecen bajo [CC0-1.0](https://creativecommons.org/publicdomain/zero/1.0/legalcode.en) y el código mantiene la licencia del proyecto (`MIT OR Apache-2.0`).

## Pack procedural Minefast/Rust para Voxelcraft

- **Ruta:** `assets/textures/minefast-rust/`.
- **Licencia de las imágenes:** [CC0-1.0](https://creativecommons.org/publicdomain/zero/1.0/legalcode.en); la dedicación acompaña al pack en [LICENSE](../assets/textures/minefast-rust/LICENSE).
- **Autoría y procedencia:** equipo de Minefast y Voxelcraft (ambos son proyectos propios del mismo equipo). Se adaptan sus paletas y motivos a una implementación Rust propia.
- **Referencia:** `src/render/atlas_recipes.cpp` y `src/render/material_detail.hpp` de Minefast. No se afirma equivalencia de píxeles entre su pintor C++ y esta variante.
- **Generador reproducible:** [crates/vx-core/src/tex/minefast.rs](../crates/vx-core/src/tex/minefast.rs), junto con las recetas clásicas y el recorte (*cutout*) auxiliar de `crates/vx-core/src/tex/`. El código conserva la licencia `MIT OR Apache-2.0` del workspace; las imágenes generadas se ofrecen bajo CC0-1.0.
- **Contenido:** ocho materiales existentes tienen una variante artística Minefast, que cambia once capas (piedra, tierra, hierba, arena, tronco, hojas, grava y arenisca); no añade materiales ni IDs de bloque.
- El pack distribuido contiene **41 materiales únicos y 55 capas semánticas** en **56 imágenes TGA RGBA8 de 32²**: `layer-00.tga`..`layer-54.tga` para el catálogo y `layer-55.tga` para la auxiliar *cutout* (más [manifest.tsv](../assets/textures/minefast-rust/manifest.tsv) y [LICENSE](../assets/textures/minefast-rust/LICENSE)). Cada TGA ocupa 4 114 B (230 384 B en total).
- Al abrir el pack distribuido, el juego genera en memoria las capas añadidas posteriormente (arcilla y antorcha) y conserva la hierba auxiliar del pack.

El generador de texturas está en [crates/vx-render-wgpu/examples/texture_pack.rs](../crates/vx-render-wgpu/examples/texture_pack.rs). Para reproducir o comparar el pack:

```sh
cargo run --release -p vx-render-wgpu --example texture_pack -- export minefast target/pack-reproducido
cargo run --release -p vx-render-wgpu --example texture_pack -- compare minefast assets/textures/minefast-rust
```

También admite `check pack DIRECTORIO`. `compare` comprueba el atlas cargado y sus niveles de mip, incluido el alfa de la hierba auxiliar. Los packs de prueba adicionales se generan bajo `target/` y no se distribuyen como assets.

## Fuente 8×8 de la interfaz (`font8x8`)

- **Uso:** texto de la interfaz superpuesta ([crates/vx-render/src/overlay.rs](../crates/vx-render/src/overlay.rs)): menús, panel `F3`, barra rápida y consola de `vx-game`.
- **Procedencia:** crate [`font8x8`](https://crates.io/crates/font8x8) 0.3.1, dependencia de `vx-render` sin `std` ni `unicode` (solo las tablas `legacy`: ASCII y Latin-1).
- **Licencia:** el crate es MIT; los glifos vienen de la fuente 8×8 de dominio público de Daniel Hepper (`dhepper/font8x8`), extraída a su vez de un archivo `asm` de dominio público.
- No se distribuye ninguna imagen: el atlas de 128×104 texels se monta en memoria al crear el pase de la interfaz.

## Antorcha procedural

- **Uso:** material 43 (`vx_core::TORCH`), colocado como un palo fino de `4×14×4/16` visible en la barra rápida y en el mundo.
- **Procedencia:** receta original de Voxelcraft (`torch_pixel` en [crates/vx-core/src/tex/recipes.rs](../crates/vx-core/src/tex/recipes.rs)). No hay imagen externa ni descarga: el atlas la genera en memoria con paleta propia (madera oscura y llama cálida).
- **Licencia:** la imagen generada se ofrece bajo [CC0-1.0](https://creativecommons.org/publicdomain/zero/1.0/legalcode.en); el código conserva la licencia del workspace (`MIT OR Apache-2.0`).
- **Geometría:** la forma fina se define en [z_JUEGO/vx-game/src/building.rs](../z_JUEGO/vx-game/src/building.rs); no añade una entidad ni un modelo aparte.

## Efectos de audio

- Los efectos de romper y colocar bloques, así como la síntesis ambiental del clima (lluvia, nieve, ventisca y truenos), son diseños originales de Voxelcraft ofrecidos bajo [CC0-1.0](https://creativecommons.org/publicdomain/zero/1.0/legalcode.en).
- El juego los sintetiza en memoria a partir de las recetas de [z_JUEGO/vx-game/src/audio.rs](../z_JUEGO/vx-game/src/audio.rs) y [z_JUEGO/vx-game/src/audio/weather.rs](../z_JUEGO/vx-game/src/audio/weather.rs).
- El código de los generadores conserva la licencia del workspace (`MIT OR Apache-2.0`).

## Topógrafo (personaje base)

- El archivo [crates/vx-character/assets/surveyor.json](../crates/vx-character/assets/surveyor.json) contiene las piezas originales de obsidiana, cobre y turquesa.
- Se desarrolló con ayuda de Gemini 4 Neon a partir de referencias generadas para su diseño.
- Se ofrece bajo [CC0-1.0](https://creativecommons.org/publicdomain/zero/1.0/legalcode.en) junto con [crates/vx-character/assets/rig.json](../crates/vx-character/assets/rig.json) y [crates/vx-character/assets/clips.json](../crates/vx-character/assets/clips.json).
- Las láminas de referencia no se distribuyen en el repositorio.

## Capturas de pantalla

- Las imágenes de `docs/imagenes/` son capturas del propio juego, recortadas y sin otros retoques. Se ofrecen bajo [CC0-1.0](https://creativecommons.org/publicdomain/zero/1.0/legalcode.en).
