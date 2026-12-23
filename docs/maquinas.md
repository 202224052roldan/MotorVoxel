# Taller de mecanismos

El juego incluye un sistema de mecanismos industriales, herramientas sobre el terreno, carros y trenes rectos que se construyen y operan mediante `/maq` (en la consola, abierta con `T` o `/`) y la tecla **`R`**.

## Probar el taller rápido

Para abrir una escena temporal con un molino ya montado, piedra y combustible para 64 ciclos:

```sh
cargo run --release -p vx-game -- --no-menu --taller --graphics bajo
```

La escena de demostración solo se activa sin `--save-dir`. Apunta a una pieza para leer su estado. Cada 5 segundos de simulación (100 ticks a 20 Hz), el molino base convierte 1 piedra y 1 unidad de energía en 1 arena. Pulsa **`R`** sobre el cofre para recoger el producto (sin el Cincel seleccionado, porque con el Cincel `R` rota la pieza fina).

## Construir una fábrica y otros mecanismos

Apunta a una cara con espacio libre y usa los comandos `/maq`:

- **Fábrica completa:** `/maq fabrica` coloca una fila de 6 piezas en la dirección cardinal de tu mirada (`motor`, `eje`, `engranaje`, `molino`, `cinta`, `cofre`) y un núcleo encima del motor.
- **Fábrica pieza a pieza:** empieza con `/maq motor`, une piezas contiguas con `/maq eje`, `/maq engranaje`, `/maq molino`, `/maq cinta` y `/maq cofre`. Las caras deben tocarse.
  - Una red admite un motor, un procesador, un cofre y hasta 16 384 piezas en total.
  - El molino básico admite 1 440 unidades por reserva.
  - Para alimentarla, selecciona piedra en la barra y usa `/maq cargar 8`. Selecciona madera y pulsa **`R`** en el motor (o usa `/maq quemar N`): cada madera aporta 8 unidades de energía.
- **Núcleos de zona (`/maq nucleo R`):** radio de `1` a `16` columnas de 32 bloques (`1` por defecto). Mantienen activas las fábricas cercanas aunque el terreno esté descargado y reparten la madera entregada entre los motores con espacio en orden determinista.
- **Anclas (`/maq ancla 1` o `/maq ancla 2`):** mantienen cargado el terreno alrededor donde una herramienta lo necesita. Máximo 4 anclas por mundo.
- **Herramientas (alimentadas con madera):**
  - `/maq piston`: empuja el bloque entero de enfrente una celda si hay hueco.
  - `/maq taladro`: excava hasta 32 bloques hacia abajo y se detiene al cambiar de material hasta que retires lo extraído.
  - `/maq segadora`: siembra trigo delante sobre suelo apto, cosecha y replanta; `/maq retirar` convierte el grano en energía local.
- **Carros (`/maq carro 2..8`):** ensambla ruedas, plataformas y cabina (por defecto `3`). Ajusta entre 2 y 8 módulos con `/maq ampliar` y `/maq acortar`. Sube con `R` (o `/maq montar`), conduce con `W`/`S`/`A`/`D` y baja con `Espacio` o `/maq montar`. Necesita suelo continuo y espacio para el piloto.
- **Trenes rectos (`/maq tren 4..128`):** coloca dos estaciones separadas por esa distancia (por defecto `8`) y la vía recta entre ellas. Carga arena en la primera estación con `/maq cargar 16` y recógela en la segunda con `R`. El vagón transporta hasta 16 unidades por viaje.

## Referencia de `/maq`

| Orden | Efecto |
|---|---|
| `/maq ayuda` | Muestra la lista de órdenes |
| `/maq fabrica` | Coloca una fábrica completa con núcleo integrado |
| `/maq motor\|eje\|engranaje\|molino\|cinta\|cofre` | Coloca esa pieza (las no motoras deben tocar una red) |
| `/maq nucleo [1..16]` | Coloca un núcleo industrial de cobertura remota |
| `/maq ancla [1..2]` | Coloca un ancla de carga de terreno |
| `/maq piston\|taladro\|segadora` | Coloca una herramienta |
| `/maq carro [2..8]` | Ensambla un carro |
| `/maq ampliar` / `/maq acortar` | Añade o quita un módulo del carro apuntado |
| `/maq montar` | Sube o baja del carro apuntado |
| `/maq tren [4..128]` | Tiende dos estaciones y su vía recta |
| `/maq recetas` | Lista el molino base y las recetas TOML cargadas |
| `/maq receta <id>` | Cambia la receta del molino apuntado (requiere fábrica vacía) |
| `/maq cargar [1..16384]` | Introduce en la pieza el material seleccionado en la barra |
| `/maq quemar [1..16384]` | Quema madera de la barra para sumar energía |
| `/maq estado` | Muestra reservas, producción prevista y recurso limitante |
| `/maq usar` | Equivale a pulsar `R` sobre la pieza apuntada |
| `/maq retirar` | Extrae producto hacia la barra (o grano→energía en la segadora) |
| `/maq vaciar` | Recupera los bloques que quepan y descarta energía, avance parcial y grano |
| `/maq quitar` | Retira la pieza apuntada (o todo el conjunto desde el motor, carro o tren) |

## Simulación a distancia, límites y guardado

- Las redes con núcleo y los trenes avanzan según el reloj de simulación aunque su terreno esté descargado. Las fábricas sin núcleo se pausan a más de 128 bloques del jugador.
- Las herramientas solo actúan sobre terreno cargado.
- Límites por mundo: 4 anclas, 131 072 conjuntos y 2 097 152 celdas ocupadas por piezas.
- Con `--save-dir`, las máquinas, inventarios y fases se guardan dentro de `jugador.txt` junto con la barra rápida. El tiempo transcurrido con el juego cerrado no produce nada.

## Recetas personalizadas (TOML)

Los procesadores adicionales se cargan al abrir el mundo desde `assets/maquinas/` (o la carpeta indicada con `--maquinas DIRECTORIO`). El repositorio incluye el ejemplo [assets/maquinas/trituradora.toml](../assets/maquinas/trituradora.toml), que convierte 1 piedra en 2 gravas cada 100 ticks con 2 de energía.

Para probarlo en una fábrica en marcha:

1. Vacía la línea con `/maq vaciar` (libera espacio en la barra si hace falta).
2. Ejecuta `/maq recetas` y luego `/maq receta trituradora`. Para volver al proceso base usa `/maq receta molino`.
3. Selecciona piedra y usa `/maq cargar 4`; selecciona madera y usa `/maq quemar 1`.

Campos admitidos en cada archivo `.toml` (máximo 128 archivos, 64 KiB por archivo):

| Sección y clave | Reglas |
|---|---|
| `machine.id` | 1–32 caracteres ASCII (`a-z`, `0-9`, `_`); no puede ser `molino` |
| `machine.name` | Nombre legible en español (1–48 caracteres) |
| `machine.model` | `molino`, `engranaje` o `taladro` |
| `energy.consumption` | Entero `1..=16384`, menor o igual que `inventory.capacity` |
| `inventory.capacity` | Entero `1..=16384` (capacidad común de los tres depósitos) |
| `production.input` / `output` | Identificador de un bloque colocable válido del inventario |
| `production.input_amount` / `output_amount` | Entero `1..=16384`, menor o igual que `inventory.capacity` |
| `production.duration_ticks` | Entero `1..=65535` (el mundo avanza a 20 ticks por segundo) |
| `animation.speed` | Opcional; porcentaje `0..=400` (por defecto `100`) |
| `simulation.mode` | Opcional; solo `"analytical"` |

Las recetas inválidas avisan por la terminal y mantienen el molino base y las recetas ya guardadas en la partida. La receta, el modelo y la velocidad elegidos se conservan en el guardado aunque cambies o borres el TOML; para aplicar cambios de un perfil, reinicia el mundo y vuelve a elegirlo con la fábrica vacía.

## Prueba de carga y limitaciones

- `--bench-maquinas` ejecuta una simulación sin ventana de 1 000, 10 000 y 100 000 fábricas remotas para comprobar rendimiento y serialización.
- Los carros solo se mueven en línea recta por cada eje horizontal, y los trenes unen dos estaciones rectas. No hay curvas, cruces, redes ferroviarias de varias paradas ni montaje libre de vehículos.
