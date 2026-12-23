use super::*;

fn args(line: &str) -> Vec<String> {
    line.split_whitespace().map(str::to_owned).collect()
}

#[test]
fn el_reinicio_quita_los_flags_con_sus_valores_y_deja_el_resto() {
    let original = args(
        "--vertical --graphics alto --at 1 2 3 4 5 --water --time 07:00 --freeze-time --radius 8",
    );
    let kept = without_flags(
        &original,
        &[
            ("--graphics", 1),
            ("--radius", 1),
            ("--at", 5),
            ("--time", 1),
            ("--freeze-time", 0),
        ],
    );
    assert_eq!(kept, args("--vertical --water"));
}

#[test]
fn el_reinicio_lee_bien_lo_que_escribe() {
    // `--at` vuelve a leerse como lo escribió el reinicio.
    let (parsed, _) = parse_args(args(
        "vx-game --vertical --at 136.500 449.010 80.500 180.000 -11.459",
    ));
    assert_eq!(parsed.spawn_at, Some([136.5, 449.01, 80.5, 180.0, -11.459]));
}
