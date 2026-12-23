# Importar modelos glTF 2.0 / GLB

`vx-import` ([tools/vx-import/src/main.rs](../tools/vx-import/src/main.rs)) es una herramienta de línea de comandos offline que convierte modelos glTF 2.0 (`.gltf` + `.bin` o `data:`) y binarios (`.glb`) de piezas cúbicas rígidas al formato JSON de personaje que carga `vx-game`.

Para flujos de Blockbench o MagicaVoxel, conserva tu archivo fuente (`.bbmodel` o `.vox`) y exporta primero a glTF 2.0 cumpliendo las restricciones de esta guía; no hay lector directo de `.bbmodel` ni de `.vox`.

## Uso

```sh
cargo run -p vx-import -- <entrada.glb|gltf> <salida.json> [opciones]
```

| Opción | Por defecto | Descripción |
|---|---|---|
| `--forward <+z\|-z\|+x\|-x>` | `+z` | Eje frontal del modelo en el archivo origen (se rota alrededor de `+Y` hacia `+X`) |
| `--origin <feet\|root>` | `feet` | Origen horizontal X/Z (`feet` centra la caja envolvente; `root` usa el pivote raíz). `Y = 0` queda siempre en la base |
| `--scale <factor>` | automático | Vóxeles por unidad (finito, `> 0` y `<= 1000000`). Si se omite, escala para una altura total de `48` |
| `--rig <rig.json>` | ninguno | Rig externo en el formato de [rig.json](../crates/vx-character/assets/rig.json) (1 a 64 huesos); valida nombres y jerarquía |
| `--pretty` | compacto | Emite el JSON indentado |
| `-h`, `--help` | — | Muestra la ayuda y sale con código `0` |

Ejemplo usando el rig humanoide incluido y prueba en el juego:

```sh
cargo run -p vx-import -- personaje.glb personaje.json --rig crates/vx-character/assets/rig.json --pretty
cargo run --release -p vx-game -- --no-menu --modelo personaje.json --tercera-persona
```

## Formato de salida

El JSON generado contiene:

- `version`: siempre `1`.
- `resolution`: altura de referencia (`48`).
- `bones`: lista de huesos (`name`, `parent`, `pivot`), con una sola raíz en el índice `0`.
- `clips`: animaciones con `name`, `duration`, `tracks` (`bone`, `step`, `keys` con `time`, `rotation` XYZW unitario y `translation`) y `events` vacío.
- `palette`: colores únicos `[r, g, b]` en sRGB (0..=255), convertidos desde `baseColorFactor` lineal.
- `boxes`: cajas enteras (`bone`, `min`, `size`, `color`, `layer: "body"`).

## Convenciones de ejes y animación

- **Ejes de destino:** `+X` frente, `+Y` arriba, `+Z` derecha (mano derecha, igual que glTF 2.0).
- **Normalización:** la base inferior queda en `Y = 0` y las esquinas se redondean al vóxel entero más cercano. Si una caja colapsa a grosor `0`, la conversión falla.
- **Raíz única:** si no se pasa `--rig` y el archivo tiene varias raíces, el importador usa `skin.skeleton` (si es ancestro común) o crea una raíz `root`.
- **Pistas de animación:** los canales `rotation` y `translation` de cada hueso se fusionan en orden temporal y se almacenan relativos a la pose de reposo.

## Qué se admite, qué se ignora y qué se rechaza

**Se importa:**
- Contenedores `.glb` v2 y `.gltf` v2 con buffers locales relativos o embebidos en base64 (`data:application/octet-stream;base64,` o `data:application/gltf-buffer;base64,`).
- Jerarquías rígidas de nodos o un único `skin` activo con una sola influencia por vértice (`JOINTS_0`/`WEIGHTS_0`).
- Primitivas `TRIANGLES` con cajas cerradas alineadas a los ejes en reposo y devanado exterior CCW.
- Color plano `pbrMetallicRoughness.baseColorFactor` (blanco opaco por defecto).
- Animaciones de `rotation` (`LINEAR` o `STEP`) y `translation` (`LINEAR` o `STEP`).

**Se ignora sin error:**
- Cámaras y luces hoja sin malla ni descendientes.
- Atributos `NORMAL`, `TANGENT` y `TEXCOORD_*` sin texturas.
- Factores escalares PBR (`metallicFactor`, `roughnessFactor`, `emissiveFactor`, `doubleSided`) y `alphaCutoff` en modo `OPAQUE`.
- Entradas en `extensionsUsed` que no estén en `extensionsRequired` (salvo compresión o cuantización de malla).

**Se rechaza (código de salida `1` y mensaje en `stderr`):**
- Versiones distintas de glTF `2.0`, extensiones en `extensionsRequired`, `KHR_draco_mesh_compression` o `KHR_mesh_quantization`.
- URIs remotas, absolutas, con `\`, `..`, `?`, `#`, enlaces simbólicos o rutas que salgan del directorio del `.gltf`.
- Accessors `sparse`, más de un `skin` activo, más de 64 huesos o discrepancias con `--rig`.
- Skinning suave, escalas no uniformes/negativas/nulas, cizalla, reflexión o morph targets.
- Piezas no alineadas a los ejes (rotadas, esferas, cuñas), cajas abiertas o en L, normales invertidas, caras internas fusionadas en una misma primitiva o cajas colapsadas a grosor `0`.
- Cualquier textura en el material, `COLOR_*`, `alphaMode != "OPAQUE"` o transparencia en `baseColorFactor`.
- Pistas de `scale` o `weights`, interpolación `CUBICSPLINE`, mezcla de `LINEAR` y `STEP` en el mismo hueso, tiempos negativos/no crecientes/`> 600 s`, duración `<= 0` o `> 600 s` o cuaterniones no unitarios.

## Límites de seguridad

| Recurso | Límite |
|---|---:|
| Archivo individual (`.glb`, `.gltf`, `.bin`, `--rig`) | 16 MiB |
| Total acumulado de buffers decodificados | 32 MiB |
| JSON `.gltf`, chunk JSON de GLB o `--rig` | 4 MiB |
| `buffers` / `bufferViews` / `accessors` | `32` / `256` / `512` |
| `nodes` / `meshes` / `materials` / `skins` | `512` / `256` / `256` / `16` (1 activo) |
| Huesos por rig / longitud de nombre de hueso | `64` / `64` bytes UTF-8 |
| Primitivas instanciadas / cajas / colores de paleta | `1 024` / `2 048` / `256` |
| Vértices / índices totales | `65 536` / `196 608` |
| Animaciones / canales / samplers por animación | `128` / `512` / `512` |
| Claves por pista / duración / coordenada absoluta | `4 096` / `600 s` / `±4 096` |

Antes de escribir la salida, `vx-import` verifica que el JSON resultante cumpla los límites de carga del juego (incluido el máximo de 1 MiB de JSON).

## Limitaciones conocidas

- **Sin texturas ni UV:** cada caja almacena un color plano; divide los modelos texturizados en nodos o primitivas por color con `baseColorFactor`.
- **Caras internas fusionadas:** si unes dos cajas del mismo hueso y material dejando caras interiores compartidas en la misma primitiva, el conversor la rechazará; sepáralas en primitivas o nodos distintos.
- **Redondeo a `48`:** las medidas que no sean múltiplos exactos de `altura / 48` se redondean al entero más cercano.
- **Clips de un solo fotograma en `t = 0`:** se rechazan porque se exige `duration > 0`.
- **Escalas no uniformes:** aplícalas en tu editor (por ejemplo, Blender o Blockbench) antes de exportar.
