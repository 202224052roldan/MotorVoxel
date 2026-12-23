## Qué cambia y por qué

<!-- Si es un error, explica cómo se reproduce. -->

## Pruebas

- [ ] `cargo fmt --all --check`
- [ ] `cargo clippy --locked --workspace --all-targets -- -D warnings`
- [ ] `cargo test --locked --workspace`
- [ ] `cargo build --locked --release --workspace`
- [ ] Probado en el juego, si cambia algo visible (sistema, GPU y backend):

## Rendimiento

<!-- Solo si el cambio busca mejorarlo: comando y números de antes y después. -->

## Riesgos

<!-- Qué puede romperse. Indica si afecta a mundos guardados o al terreno generado. -->

## Lista final

- [ ] La PR trata un solo tema
- [ ] `FUNCIONES.md` está al día si se añadieron, movieron o quitaron funciones
- [ ] Sin `unsafe`, dependencias ni rutas absolutas nuevas, o están justificados arriba
- [ ] No cambia ningún `contrato_*.rs`, o se acordó antes en una issue
