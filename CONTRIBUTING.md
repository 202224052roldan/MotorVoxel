# Cómo contribuir

Gracias por querer mejorar Voxelcraft. Antes de empezar, mira [FUNCIONES.md](FUNCIONES.md) para
localizar el código y [AGENTS.md](AGENTS.md) para conocer las reglas.

## Preparar el entorno

1. Instala Rust con [rustup](https://rustup.rs/). La CI usa la versión 1.99.1.
2. Arranca el juego desde la raíz del repositorio.

```sh
cargo run --release -p vx-game
```

En Linux el sonido es opcional. Instala las cabeceras de ALSA (`libasound2-dev` en Debian y
Ubuntu) y añade `--features audio-linux`.

## Hacer un cambio

1. Para cambios grandes, abre primero una issue y explica qué quieres resolver.
2. Crea una rama, por ejemplo `feat/nuevo-bloque` o `fix/agua-orilla`.
3. Añade un test si corriges un error o cambias un comportamiento.
4. Pasa las comprobaciones y abre la Pull Request con la plantilla.

```sh
cargo fmt --all --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
cargo build --locked --release --workspace
```

Los tests marcados con `#[ignore]` miden rendimiento o necesitan una GPU. No hacen falta para
una PR normal. Si tu cambio afecta al render, pruébalo en el juego e indica la GPU y el backend.

En Windows, si los tests de guardado fallan con `PermissionDenied`, apunta `TMP` y `TEMP` a una
carpeta sin espacios en la ruta en la que puedas escribir.

## Informar de un error

Incluye el sistema operativo, la GPU, el comando de arranque, la semilla y los pasos para
reproducirlo. Revisa las capturas y los registros antes de subirlos, porque pueden contener
rutas personales.

## Licencia de las contribuciones

Salvo que indiques lo contrario, el código que envíes se publica bajo `MIT OR Apache-2.0`, igual
que el resto del proyecto. Los recursos gráficos y de audio deben ser CC0 o de dominio público.
