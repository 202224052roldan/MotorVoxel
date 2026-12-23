# Personajes, vestuario y cámara

El avatar del jugador usa un esqueleto rígido de vóxeles con vista en primera y tercera persona, estatura configurable, capas de ropa intercambiables y visitantes de prueba.

## Probar en el juego

```sh
cargo run --release -p vx-game -- --no-menu --personajes --tercera-persona --estatura 2
```

| Tecla | Acción |
|---|---|
| `F5` | Alterna entre primera persona y cámara al hombro (si la pared deja poco espacio, vuelve a los ojos) |
| `F6` | Abre o cierra el vestuario en vista exterior (flechas arriba/abajo eligen fila; izquierda/derecha cambian valor; `F6` o `Esc` cierran) |
| `Mayús` izq. | Correr |
| `X` | Sin el Cincel, mantiene el paso lento (20 % de la velocidad horizontal, con prioridad sobre `Mayús`). Con el Cincel, cambia el tamaño en el eje X |
| `C` o `Ctrl` izq. | Agacharse en tierra o bajar en vuelo |
| `E` | Saludar al visitante apuntado (con `--personajes`, al alcance y sin terreno de por medio) |
| `0` | Equipar el Cincel |

Con `--save-dir`, los cambios hechos en `F6` se guardan en `personaje.txt` dentro de la carpeta del mundo (versión `v1`, estatura, máscara de capas y distancia de la cámara al hombro).

## Opciones de arranque

| Opción | Valores y uso |
|---|---|
| `--personajes` | Añade cinco visitantes de `0.25`, `1`, `2`, `4` y `7` bloques de estatura que responden al saludo con `E` |
| `--tercera-persona` | Arranca con la cámara al hombro |
| `--estatura H` | Altura de pie en bloques (`0.25..=7`, admite fracciones; por defecto `1.8` sin perfil guardado) |
| `--rejilla-personaje N` | Resolución visual de la rejilla: `24`, `48` o `96` |
| `--modelo ARCHIVO` | Carga un personaje JSON personalizado en lugar del topógrafo incluido |
| `--skin PNG` | Aplica un atlas PNG de piel sobre las caras exteriores de cuerpo y piel |
| `--prenda ARCHIVO` | Equipa una prenda JSON en su ranura (puede repetirse varias veces) |
| `--bench-personajes N` | Escena de carga visual con `30`, `100` o `256` personajes |

Las opciones de visitantes (`--personajes`) son independientes de la fauna de Mundo Clásico.

## Estatura, cámara y modelo base

- La altura anatómica va de `0.25` a `7` bloques (sin contar el sombrero). En `F6` cambia en múltiplos de `1/8` de bloque; con `--estatura` admite fracciones.
- El ancho de la caja física es un tercio de la estatura y los ojos están al 90 % de la altura de la postura.
- La distancia de la cámara al hombro se ajusta en `F6` entre `1.2×` y `4.0×` la estatura.
- El origen de las interacciones y el alcance de construcción (7 bloques) se mantienen siempre en el ojo del jugador, también en tercera persona.
- El personaje incluido está en [crates/vx-character/assets/surveyor.json](../crates/vx-character/assets/surveyor.json), junto con su esqueleto ([rig.json](../crates/vx-character/assets/rig.json)) y sus animaciones ([clips.json](../crates/vx-character/assets/clips.json)).

## Capas de ropa y prendas (`--prenda`)

Las 13 capas, en orden de prioridad por hueso (gana la última habilitada), son:

`body`, `skin`, `hair`, `underwear`, `top`, `bottom`, `boots`, `coat`, `hat`, `armor`, `pack`, `accessory`, `tool`.

- `body` es obligatoria.
- Cada prenda reemplaza su ranura entera; puedes repetir `--prenda` para equipar varias ranuras distintas.
- El JSON de una prenda declara la cuadrícula (`grid`), la capa (`layer`), una paleta sRGB (`palette`) y las cajas ancladas a huesos por nombre (`anchor`, `offset`, `size`, `color`). Ejemplo:

```json
{
  "grid": 48,
  "layer": "hat",
  "palette": [[30, 62, 70], [68, 201, 179], [243, 175, 75]],
  "boxes": [
    { "anchor": "head", "offset": [-7, 11, -8], "size": [14, 3, 16], "color": 0 },
    { "anchor": "head", "offset": [-7, 11, -8], "size": [16, 1, 16], "color": 1 },
    { "anchor": "head", "offset": [-6, 14, -6], "size": [12, 1, 12], "color": 2 }
  ]
}
```

Un nombre de hueso desconocido se rechaza antes de aplicar la prenda.

## Atlas de piel (`--skin`)

La imagen PNG admite RGB o RGBA (un alfa menor que 128 conserva el color de la paleta). Tiene **6 columnas** de teselas cuadradas y **una fila por hueso** en el orden del rig (con la raíz en la primera fila). Por ejemplo, con 16 huesos y teselas de 16 px, el PNG mide `96 × 256 px`.

| Columna | Cara | Derecha de la imagen | Abajo de la imagen |
|---:|---|---|---|
| `0` | `+X` | `−Z` | `−Y` |
| `1` | `−X` | `+Z` | `−Y` |
| `2` | `+Y` | `+Z` | `+X` |
| `3` | `−Y` | `+Z` | `−X` |
| `4` | `+Z` | `+X` | `−Y` |
| `5` | `−Z` | `−X` | `−Y` |

## Límites de recursos y modelos propios

El juego valida estos límites al cargar modelos, pieles y prendas:

| Recurso | Límite |
|---|---:|
| Archivo individual | 1 MiB |
| Memoria de trabajo | 32 MiB |
| Huesos / resolución / colores | `64` / `128` / `256` |
| Cajas / volumen acumulado / caras por malla | `2 048` / `500 000` / `16 384` |
| Clips / claves por pista | `128` / `4 096` |

Para crear personajes propios desde herramientas como Blockbench o Blender, expórtalos a glTF 2.0 / GLB y conviértelos con `vx-import`. Consulta [importar-modelos.md](importar-modelos.md). No hay lector directo de `.bbmodel` ni `.vox`, ni sincronización de personajes por red.
