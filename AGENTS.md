# Guía para agentes y colaboradores

> **¿Buscas dónde está algo? Empieza por [FUNCIONES.md](FUNCIONES.md).** Es el mapa de
> funciones del repositorio: qué hace cada parte, en qué archivos vive y qué tests la cubren.

| Necesitas | Documento |
|---|---|
| Encontrar el código de una función | [FUNCIONES.md](FUNCIONES.md) |
| Entender cómo encajan las piezas | [docs/arquitectura.md](docs/arquitectura.md) |
| Saber por qué algo es así (ADR) | [docs/decisiones.md](docs/decisiones.md) |
| Compilar, probar y abrir una PR | [CONTRIBUTING.md](CONTRIBUTING.md) |
| Jugar y ver los controles | [docs/jugar.md](docs/jugar.md) |

## Reglas

1. **Trabaja en una rama y abre una Pull Request.** No hagas push directo a `main`.
2. **Una PR, un tema.** Toca solo los archivos necesarios.
3. **Los tests son la especificación.** Si uno falla, revisa primero tu cambio. No lo edites para
   que pase.
4. **Los contratos están protegidos.** `crates/*/tests/contrato_*.rs` congelan la malla y el
   terreno generado. Si necesitas cambiarlos, explícalo en una issue antes de programar.
5. **Sin `unsafe` nuevo** y sin dependencias nuevas sin justificar en la PR.
6. **Rutas portables.** Usa `std::path` y rutas relativas. Linux distingue mayúsculas.
7. **Sin secretos ni datos personales** en código, documentos o capturas.
8. **Actualiza `FUNCIONES.md` en la misma PR** si añades, mueves o eliminas una función.

## Comprobaciones obligatorias

```sh
cargo fmt --all --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
cargo build --locked --release --workspace
```

## Determinismo

La misma semilla y los mismos ticks deben dar el mismo mundo.

- Recorre las colecciones en orden estable. No dependas del orden de un `HashMap`.
- Usa generadores aleatorios con semilla explícita. Nada de `thread_rng` en la simulación.
- Usa enteros o punto fijo en los contadores de simulación.
- Si cambias el terreno generado, sube la versión del generador (`gen_version`). Si no, las
  partidas guardadas quedarían mezcladas con un terreno distinto.

## Convenciones

- Documentación y comentarios en **español**, identificadores en **inglés**.
- Evita `unwrap()` y `expect()` con datos del usuario.
- Los assets deben ser CC0 o de dominio público, con su procedencia en
  [docs/ASSETS.md](docs/ASSETS.md).
- Si dices que algo es más rápido, incluye el comando y los números de antes y después.
