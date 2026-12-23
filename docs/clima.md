# Clima en Mundo Clásico

El sistema de clima dinámico solo está activo en mundos de tipo **Clásico** (14 biomas), tanto en modo clásico como en creativo. Los mundos **Paisaje** conservan su cielo anterior.

## Probar y controlar el clima

Abre la consola con `T` o `/` y usa `/clima`:

```text
clima                                  # muestra el estado actual
clima lluvia 3                         # fija lluvia de intensidad 3/5
clima nieve 5                          # fija ventisca (nieve 5/5)
clima auto                             # vuelve al ciclo automático
```

También se puede elegir el estado desde el arranque usando dos puntos para la intensidad:

```sh
cargo run --release -p vx-game -- --no-menu --vertical-classic --graphics alto --clouds volumetric --clima lluvia:5 --time 12:00 --seed 20261027 --no-rivers
```

Si fijaste manualmente la cobertura con `/clouds coverage <0..1>`, ejecuta `/clouds coverage auto` para devolver el control al clima.

## Estados, intensidades y alturas

| Nivel | Intensidad | Lluvia | Nieve |
|---:|---:|---|---|
| `1` | 10 % | Llovizna, gotas sueltas | Copos dispersos |
| `2` | 28 % | Ligera | Ligera |
| `3` | 50 % | Moderada | Moderada |
| `4` | 78 % | Aguacero | Nevada intensa |
| `5` | 100 % | Tormenta eléctrica | Ventisca |

Atajos disponibles: `llovizna` (`lluvia 1`), `ventisca` (`nieve 5`) y `tormenta`. Sin número, `lluvia` y `nieve` conservan sus intensidades base (80 % y 75 %).

Alturas de referencia sobre el nivel del mar de Mundo Clásico (`Y = 384`):

| Argumento | Familia de nube | Base sobre el mar | Rango Y |
|---|---|---:|---:|
| `despejado` | Cielo limpio | — | — |
| `cubierto` | Estratos | 250 m | 634–884 |
| `lluvia` | Nimboestratos | 650 m | 1034–2234 |
| `nieve` | Nimboestratos | 650 m | 1034–2134 |
| `nublado` | Estratocúmulos | 700 m | 1084–1484 |
| `tormenta` | Cumulonimbos | 800 m | 1184–4384 |
| `cumulos` | Cúmulos | 1000 m | 1384–1834 |
| `altoestratos` | Velo intermedio | 3000 m | 3384 |
| `cirros` | Filamentos altos | 8000 m | 8384 |

## Qué se muestra según la calidad gráfica

| Calidad efectiva | Efectos |
|---|---|
| `bajo` | Cobertura, cielo gris, sonido y truenos; sin mapa regional ni manto de nieve |
| `medio` | Calendario largo, frentes regionales, nubes 2D, sonido y nieve en el suelo |
| `alto` y `ultra` con nubes volumétricas | Todo lo anterior más relieve, luz directa y difusa, halo, estrellas, bruma, viento, gotas, copos y rayos ramificados |
| `alto` y `ultra` con nubes 2D (incluido OpenGL) | Misma representación que `medio` |
| Nubes apagadas (`off`) | Se ocultan cielo climático, precipitación, manto y rayos; el sonido se desvanece |

## Frentes, nieve y sonido

- **Frentes regionales (`medio`, `alto`, `ultra`):** cada ciclo dura por defecto 5 días de simulación (1 despejado, 1 de lluvia prolongada con tormenta central y 3 variables). El frente avanza con el reloj a 20 Hz, de modo que regiones separadas pueden tener tiempo distinto a la vez. La humedad limita la lluvia en zonas áridas y la temperatura y altitud deciden la proporción de nieve.
- **Manto de nieve:** es únicamente visual, se dibuja en una cuadrícula de `32 × 32` bloques sobre superficies sólidas expuestas (excluye agua, piezas cinceladas y columnas descargadas) y no altera bloques ni colisiones. Los techos protegen el suelo inferior.
- **Precipitación:** se recorta con un mapa local de `32 × 32` columnas cargadas (cuevas, vidrio, hojas sólidas y agua detienen la caída) y se omite bajo el agua.
- **Rayos y audio:** el rayo se ancla al terreno cargado y no causa daño ni incendios. El trueno suena desde la dirección del impacto con retardo a `343 m/s`; bajo techo se atenúan volumen y agudos. En Windows y macOS el audio está activo por defecto; en Linux requiere `--features audio-linux` y `libasound2-dev`.
- **Tiempo cerrado:** el tiempo con el juego cerrado no afecta al frente. Al reabrir, el guardado aporta la época inicial.

## Configurar `assets/clima.toml`

Edita [assets/clima.toml](../assets/clima.toml) y vuelve a entrar al mundo. El juego busca el archivo en `assets/clima.toml` relativo al directorio de trabajo o junto al ejecutable (y hasta dos directorios por encima). Si falta o contiene errores o claves desconocidas, avisa en la terminal y usa los valores predeterminados.

Todos los valores son enteros opcionales:

| Sección | Clave | Rango | Valor por defecto | Significado |
|---|---|---:|---:|---|
| `[calendario]` | `dias_por_ciclo` | `1..=32` | `5` | Días totales del ciclo |
| `[calendario]` | `dias_soleados` | `0..=32` | `1` | Días despejados (`soleados + lluviosos <= ciclo`) |
| `[calendario]` | `dias_lluviosos` | `0..=32` | `1` | Días con frente húmedo prolongado |
| `[calendario]` | `lluvia_segundos` | `1..=14400` | `900` | Duración de la lluvia prolongada |
| `[calendario]` | `tormenta_segundos` | `0..=14400` | `120` | Fase eléctrica incluida en la lluvia (`<= lluvia_segundos`; `0` la desactiva) |
| `[calendario]` | `transicion_segundos` | `1..=7200` | `90` | Duración de las rampas de transición |
| `[frentes]` | `rumbo_grados` | `0..=359` | `25` | Dirección (`0` = `+X`, `90` = `+Z`) |
| `[frentes]` | `velocidad_cm_s` | `25..=10000` | `400` | Velocidad del frente (`400 cm/s` = `4 bloques/s`) |
| `[frentes]` | `ancho_bloques` | `64..=65536` | `3200` | Escala lateral de curvatura del frente |
| `[nieve]` | `acumulacion_segundos` | `1..=3600` | `120` | Tiempo para alcanzar espesor máximo |
| `[nieve]` | `deshielo_segundos` | `1..=3600` | `300` | Tiempo de deshielo en seco |
| `[nieve]` | `espesor_mm` | `0..=185` | `160` | Espesor máximo visual (`0` desactiva la capa) |

Si acortas la duración del día con `--day-length` o `/time day_length`, los intervalos se acotan automáticamente al día disponible. Para ver acumulación y deshielo rápidos en pruebas, puedes usar `acumulacion_segundos = 10` y `deshielo_segundos = 15`.
