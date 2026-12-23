# Fauna y perfiles de especies

La población silvestre (conejos, lobos y linces) solo está disponible en **Mundo Clásico** (14 biomas) y se activa por defecto al entrar en un mundo clásico sin las opciones de demostración. Es independiente de los visitantes de `--personajes`.

## Especies incluidas

| Especie | Hábitat natural | Caja física adulta (bloques) | Pelajes | Comportamiento |
|---|---|---|---|---|
| Conejo (`rabbit`) | Hierba, pradera, fría y selva | `0.375 × 0.50 × 0.375` | `canela`, `gris`, `crema` | Herbívoro; pasta sobre hierba y huye de peligros |
| Lobo (`wolf`) | Bosque caducifolio (cerca de colonias) | `0.75 × 1.00 × 0.75` | Ceniza, pardo, blanco, negro | Patrulla en grupo y caza por persecución |
| Lince (`lynx`) | Taiga (cerca de colonias) | `0.50 × 0.75 × 0.50` | Ocre, gris, rojizo, crema | Solitario; acecha y salta en emboscada |

También están predefinidos los perfiles `companion` (sigue al jugador y puede nadar) y `manual` (solo responde a órdenes de consola).

## Opciones de arranque

| Opción | Uso |
|---|---|
| `--sin-fauna` | Desactiva la población silvestre de Mundo Clásico en esa sesión |
| `--conejos` | Crea tres conejos manuales de prueba frente al jugador (IDs `1`, `2` y `3`) |
| `--conejos-ia` | Crea los mismos tres conejos con los perfiles `rabbit` (`1`), `companion` (`2`) y `manual` (`3`) |
| `--bench-fauna N` | Escena de carga en Mundo Clásico sin guardado (`N` = `200`, `256`, `512` o `1024`) |

Las demostraciones (`--conejos` y `--conejos-ia`) sustituyen la aparición automática durante esa sesión y no se guardan en disco.

## Comandos de consola (`entidad`)

Abre la consola con `T` o `/`. Escribe `entidad` sin argumentos para ver la ayuda.

| Orden | Efecto |
|---|---|
| `entidad fauna` | Muestra el recuento local, niveles regionales y algunos IDs cercanos |
| `entidad conejo ID [auto\|canela\|gris\|crema] [x y z]` | Crea un conejo visible (pies en las coordenadas o delante del jugador) |
| `entidad perfil ID nombre` | Asigna un perfil (`rabbit`, `companion`, `manual` o uno propio) |
| `entidad hambre ID 0..100` | Ajusta el hambre (los herbívoros buscan pasto desde `30`) |
| `entidad atacar ID` | Reproduce la animación defensiva del conejo (sin causar daño) |
| `entidad crear ID lado [x y z]` | Crea un cuerpo invisible de prueba de lado `1..128` octavos de bloque (por defecto en `~ ~2 ~`) |
| `entidad mover ID vx vz` | Control manual horizontal (`-60..60` bloques/s; `0 0` detiene) |
| `entidad saltar ID altura` | Ordena un salto de hasta `56` bloques si tiene apoyo |
| `entidad ver ID` | Muestra posición, apoyo, agua, perfil, estado y hambre |
| `entidad quitar ID` | Elimina el cuerpo en el siguiente tick |
| `entidad gravedad 0..255` | Cambia la gravedad vertical de las entidades en bloques/s² |

Las órdenes de coordenadas admiten `~` relativo como `tp`. Los IDs altos reservados a la población silvestre no se pueden reutilizar manualmente mientras la fauna esté activa.

## Simulación regional y guardado

Los animales silvestres se organizan por parcelas de `32 × 32` bloques y cambian de nivel según la distancia al jugador:

| Nivel | Entra hasta | Sale al superar | Actualización |
|---|---:|---:|---|
| `L0` | 48 bloques (3D) | 56 bloques | 20 Hz, cuerpos completos y navegación local (tope inicial: 256 activos) |
| `L1` | 128 bloques (XZ) | 144 bloques | 5 Hz, movimiento y comportamiento aproximados dentro de la parcela |
| `L2` | 512 bloques (XZ) | 544 bloques | 1 Hz, cohortes con estado vital común (conserva IDs y posiciones) |
| `L3` | Más allá | Al acercarse | Congelado sin consumo periódico |

- Con `--save-dir`, la fauna silvestre se guarda en `fauna.v1` (junto con raciones agotadas y estados regionales). Los cuerpos creados por consola se descartan al salir.
- Si modificas la gravedad con `entidad gravedad`, se guarda en `gravedad-entidades.txt` dentro de la carpeta del mundo.

## Configurar especies en `entidades/perfiles.toml`

Edita [entidades/perfiles.toml](../entidades/perfiles.toml) y vuelve a abrir el mundo. Si el archivo falta junto al directorio de ejecución, el juego usa la copia integrada en el ejecutable.

Cada especie se define bajo `[entity.nombre]` (hasta 32 caracteres ASCII: letras, números, `_`, `-`, `.`):

| Clave | Uso y rango |
|---|---|
| `model` | Opcional: `rabbit`, `wolf` o `lynx` (`rabbit` por defecto) |
| `hunt` | Opcional: `pursuit` o `ambush` |
| `habitat` | Opcional: `deciduous_forest`, `taiga` o `meadow` |
| `health` | Vida máxima (`1..=65535`) |
| `speed` | Velocidad (`0..=60` bloques/s) |
| `jump_height` | Altura de salto de referencia (`0..=56` bloques) |
| `detection_radius`, `flee_radius` | Radios en bloques (`0..=512`; `flee_radius < detection_radius`) |
| `can_swim` | Booleano; si es `false`, la IA evita entrar al agua |
| `behavior` | Nombre de una tabla `[behavior.nombre]` o `"none"` |
| `keep_simulation_active` | Booleano; mantiene la lógica regional activa en torno a la especie |
| `simulation_radius` | Opcional: radio de ancla (`1..=512`, por defecto `64`) |
| `simulation_budget` | Opcional: parcelas por ancla (`1..=32`, por defecto `8`) |

- **Aparición natural (`[entity.nombre.population]`):** solo las especies con esta tabla aparecen de forma espontánea. Incluye `surfaces` (`"grass"`, `"meadow"`, `"cold"`, `"jungle"`, `"dry"`), `group_min`, `group_max`, `min_food`, `limit`, `maturity`, `lifespan`, `breeding_interval`, `litter_max` y `starvation_damage` (tiempos en segundos).
- **Máquina de estados (`[behavior.nombre]`):** define `initial`, el mapa `states` (acciones admitidas: `Idle`, `Wander`, `Patrol`, `Sniff`, `MoveTo`, `Eat`, `Follow`, `Flee`) y la lista `transitions` con `{ from, when, to }` (más `value` opcional). Las reglas con `from = "*"` tienen prioridad global. Condiciones admitidas: `danger`, `safe`, `player_visible`, `player_lost`, `food_here`, `food_gone`, `fed`, `in_water`, `hungry` (`1..=100`) y `elapsed` (ticks a 20 Hz). Hasta 32 estados y 64 reglas por máquina.
- **Anclas regionales:** con `keep_simulation_active = true`, el sistema atiende hasta 16 anclas y 64 parcelas únicas en total, manteniendo al menos el nivel `L2` en las poblaciones conocidas sin cargar terreno.

## Limitaciones actuales

- La fauna silvestre solo existe en **Mundo Clásico**; no está activada en *Paisaje*.
- El pastoreo consume raciones virtuales sobre bloques de hierba (se reponen a los 90 segundos) sin convertir tierra en hierba visiblemente.
- No hay colisiones entre animales entre sí, ni daño hacia el jugador.
- `entidad atacar` solo reproduce la animación defensiva.
