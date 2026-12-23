//! CONTRATO DEL MESHER — este archivo NO se toca al optimizar.
//!
//! Congela el comportamiento observable de los tres meshers: el **multiconjunto de caras
//! unitarias** que producen. Dos implementaciones distintas de greedy (o una optimización
//! agresiva) son válidas si y solo si cubren exactamente las mismas caras con los mismos
//! materiales. El orden o la descomposición en rectángulos puede cambiar; lo que no puede
//! cambiar es qué se dibuja.
//!
//! Si este test falla tras un cambio, el cambio está mal. No se "actualizan" los goldens
//! para que pase.

use vx_core::gen::{generate_section, WorldKind};
use vx_core::mesh_input::Padded;
use vx_core::Section;
use vx_mesh::{mesh_binary, mesh_greedy, mesh_naive, total_area, Quad};

/// Expansión a caras unitarias, implementada AQUÍ de forma independiente del mesher.
fn caras_unitarias(quads: &[Quad]) -> Vec<(u8, u8, u8, u8, u16)> {
    let mut out = Vec::new();
    for q in quads {
        for v in 0..q.h as u16 {
            for u in 0..q.w as u16 {
                let (x, y, z) = match q.dir {
                    0 | 1 => (q.x, q.y + v as u8, q.z + u as u8),
                    2 | 3 => (q.x + u as u8, q.y, q.z + v as u8),
                    _ => (q.x + u as u8, q.y + v as u8, q.z),
                };
                out.push((x, y, z, q.dir, q.block));
            }
        }
    }
    out
}

fn hash_caras(quads: &[Quad]) -> u64 {
    let mut v = caras_unitarias(quads);
    v.sort_unstable();
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for (x, y, z, d, b) in v {
        for byte in [x, y, z, d] {
            h ^= byte as u64;
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// (mundo, sy) -> (hash greedy, hash binary, hash naive, área)
///
/// **Regenerado en F13-P5** (PR [EXCEPCION] con autorización del dueño, AGENTS §5) con
/// 'cargo run --release -p vx-mesh --example golden'.
///
/// Por qué cambia: 'hash_caras' incluye el id del bloque, y el id pasó a ser
/// 'material << 5 | estado' (D13-1). Las **áreas no cambian** (ni una cara de más ni de
/// menos) y el hash por material del ejemplo reproduce exactamente los valores anteriores
/// (material 0x1281dafbc72249bc, 0xcbf29ce484222325, 0x01dc68e0b45224fb,
/// 0x0a48fb38215edede, 0x5a52f2e77c820e1d, 0xf293672847ee265d). La prueba independiente
/// está en 'crates/vx-mesh/tests/f13_p5_mesher_estado.rs'.
type GoldenEntry = ((&'static str, i32), u64, u64, u64, u64);
const GOLDEN: &[GoldenEntry] = &[
    (
        ("Plain", 1),
        0xd3d158e425423632,
        0xd3d158e425423632,
        0xd3d158e425423632,
        4182,
    ),
    (
        ("Plain", 2),
        0xcbf29ce484222325,
        0xcbf29ce484222325,
        0xcbf29ce484222325,
        0,
    ),
    (
        ("Caves", 1),
        0x07c10fa654fc4cfd,
        0x07c10fa654fc4cfd,
        0x07c10fa654fc4cfd,
        8644,
    ),
    (
        ("Caves", 2),
        0x81d7dfa6ae133c9e,
        0x81d7dfa6ae133c9e,
        0x81d7dfa6ae133c9e,
        2670,
    ),
    (
        ("City", 1),
        0xb4fc809fac1c5705,
        0xb4fc809fac1c5705,
        0xb4fc809fac1c5705,
        9744,
    ),
    (
        ("City", 2),
        0xc489fc62378764dd,
        0xc489fc62378764dd,
        0xc489fc62378764dd,
        10072,
    ),
];

fn kind(name: &str) -> WorldKind {
    match name {
        "Plain" => WorldKind::Plain,
        "Caves" => WorldKind::Caves,
        "City" => WorldKind::City,
        _ => unreachable!(),
    }
}

#[test]
fn los_tres_meshers_cubren_exactamente_las_mismas_caras() {
    for &((name, sy), h_greedy, h_binary, h_naive, area) in GOLDEN {
        let s: Section = generate_section(kind(name), 0, sy, 0, 20261027);
        let p = Padded::isolated(&s);

        let g = mesh_greedy(&p);
        let b = mesh_binary(&p);
        let n = mesh_naive(&p);

        assert_eq!(
            hash_caras(&g),
            h_greedy,
            "{name}/sy={sy}: mesh_greedy cambio el conjunto de caras (¿se perdieron o sobraron?)"
        );
        assert_eq!(
            hash_caras(&b),
            h_binary,
            "{name}/sy={sy}: mesh_binary cambio el conjunto de caras"
        );
        assert_eq!(
            hash_caras(&n),
            h_naive,
            "{name}/sy={sy}: mesh_naive cambio el conjunto de caras"
        );
        assert_eq!(
            total_area(&g),
            area,
            "{name}/sy={sy}: area de greedy distinta"
        );
        assert_eq!(
            total_area(&b),
            area,
            "{name}/sy={sy}: area de binary distinta"
        );
        assert_eq!(
            total_area(&n),
            area,
            "{name}/sy={sy}: area de naive distinta"
        );
    }
}

#[test]
fn greedy_nunca_produce_mas_quads_que_naive() {
    for &((name, sy), ..) in GOLDEN {
        let s: Section = generate_section(kind(name), 0, sy, 0, 20261027);
        let p = Padded::isolated(&s);
        let n = mesh_naive(&p).len();
        let g = mesh_greedy(&p).len();
        assert!(g <= n, "{name}/sy={sy}: greedy={g} quads, naive={n}");
    }
}

#[test]
fn los_quads_estan_dentro_de_la_seccion() {
    for &((name, sy), ..) in GOLDEN {
        let s: Section = generate_section(kind(name), 0, sy, 0, 20261027);
        let p = Padded::isolated(&s);
        for q in mesh_greedy(&p) {
            assert!(q.w >= 1 && q.h >= 1, "quad de tamaño cero: {q:?}");
            // El eje normal es el de la dirección; w y h se extienden por los otros dos:
            //   caras X -> w en Z, h en Y   |  caras Y -> w en X, h en Z  |  caras Z -> w en X, h en Y
            let (w_axis, h_axis, normal) = match q.dir {
                0 | 1 => (q.z as u32 + q.w as u32, q.y as u32 + q.h as u32, q.x as u32),
                2 | 3 => (q.x as u32 + q.w as u32, q.z as u32 + q.h as u32, q.y as u32),
                _ => (q.x as u32 + q.w as u32, q.y as u32 + q.h as u32, q.z as u32),
            };
            assert!(normal < 32, "origen fuera de la seccion: {q:?}");
            assert!(w_axis <= 32, "quad fuera de la seccion (eje w): {q:?}");
            assert!(h_axis <= 32, "quad fuera de la seccion (eje h): {q:?}");
        }
    }
}
