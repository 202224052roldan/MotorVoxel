# Modo creativo

El modo creativo permite construir sin consumir materiales y acceder a todo el catálogo desde el inventario visual.

## Crear o abrir un mundo creativo

Desde la pantalla de inicio:

1. Pulsa **«Crear mundo»**.
2. Cambia **«Modo de juego»** a **Creativo**.
3. Elige el nombre, la semilla, el **Tipo de mundo** (*Clásico* o *Paisaje*) y si quieres ríos.
4. Pulsa **«Crear»**.

El tipo de mundo define el terreno y el modo de juego define las reglas de construcción; son independientes, así que puedes crear mundos creativos tanto en *Clásico* como en *Paisaje*.

Para probarlo en una partida temporal desde la terminal:

```sh
cargo run --release -p vx-game -- --creativo
```

Para guardar la partida en una carpeta nueva:

```sh
cargo run --release -p vx-game -- --creativo --save-dir mundos/taller
```

El modo se guarda en `mundo.txt` (`modo = creativo`) y la barra rápida —incluidos los huecos vacíos y la ranura activa— se guarda en `jugador.txt`. Los mundos creados anteriormente sin clave `modo` siguen siendo clásicos, y el juego rechaza abrir una partida clásica existente con `--creativo`.

## Inventario creativo

Pulsa **`I`** durante la partida (o el botón **«Inventario creativo (I)»** en el menú de pausa).

El catálogo reúne **42 objetos**: **41 bloques** (incluida la antorcha) y el **Cincel**. Está dividido en cinco pestañas: `Todo`, `Terreno`, `Naturaleza`, `Construcción` y `Equipo`. La pestaña `Todo` muestra dos páginas de 21 objetos (`7 × 3`).

| Acción | Control |
|---|---|
| Ver nombre y miniatura ampliada | Pasar el ratón o mover el foco con las flechas |
| Cambiar de página | Rueda del ratón, botones laterales del contador, `Re Pág` o `Av Pág` |
| Cambiar de pestaña | Clic en la pestaña, `Tab` o `Mayús+Tab` |
| Buscar dentro de la pestaña | Clic en la caja de búsqueda o `/` |
| Confirmar o borrar la búsqueda | `Intro` mantiene el filtro; `Esc` durante la edición borra el texto |
| Asignar a una ranura concreta | Apuntar al objeto y pulsar `1`–`9` o `0` |
| Equipar en la ranura activa | Clic en el objeto, botón **Equipar**, `Intro` o `Espacio` |
| Seleccionar o vaciar una ranura de la barra | Clic en la ranura de abajo y `Supr` para vaciarla |
| Cerrar y volver al mundo | `I`, `Esc` (fuera de la búsqueda) o el botón de cierre |

La búsqueda admite hasta 22 caracteres, no distingue mayúsculas ni tildes y reconoce alias en español y en inglés (por ejemplo, `pasto` o `grass` para hierba, `cesped` o `madera`).

## Reglas de construcción en creativo

- Colocar bloques no gasta unidades y romper bloques con la barra llena funciona sin mostrar aviso ni alterar las ranuras.
- El **clic central** copia cualquier bloque al que apuntes con cantidad ilimitada.
- El **Cincel** empieza en la tecla `0`; si lo sustituyes, puedes volver a encontrarlo en la pestaña **Equipo**. Con el Cincel seleccionado, `G`, `X`, `Y`, `Z`, `R` y `M` funcionan igual que en modo clásico.
- **`F`** activa y desactiva el vuelo.
- Se mantienen las comprobaciones de alcance, colisión y validez de edición.

## Alcance actual

Esta versión no incluye modo supervivencia ni gestión de salud o hambre del jugador.
