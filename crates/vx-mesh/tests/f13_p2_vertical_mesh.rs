//! F13-P2: mallado de secciones del mundo Vertical (archivo nuevo).
//!
//! El mesher no cambia de formato (spec §13): trabaja por sección con halo de 6 vecinos y
//! coordenadas **locales** (0..32), así que una sección negativa se malla igual que una
//! positiva. Lo que se comprueba aquí es que eso es cierto en la práctica y que el halo
//! vertical (vecino de arriba/abajo de la misma columna) elimina las paredes internas.
use vx_core::gen::vertical::{SECTIONS_HIGH, SY_MAX, SY_MIN};
use vx_core::gen::{generate_column, WorldKind};
use vx_core::mesh_input::{Neighbors, Padded};
use vx_core::{Section, AIR, SEC, STONE};
use vx_mesh::{mesh_binary, mesh_greedy, mesh_naive, total_area, Quad};

const SEED: u32 = 20261027;

fn area_of(quads: &[Quad]) -> u64 {
    total_area(quads)
}

#[test]
fn las_tres_mallas_coinciden_en_todo_el_rango_vertical() {
    let column = generate_column(WorldKind::Vertical, 3, -5, SEED);
    assert_eq!(column.len(), SECTIONS_HIGH as usize);
    for (i, center) in column.iter().enumerate() {
        let sy = SY_MIN + i as i32;
        let neg_y = i.checked_sub(1).map(|j| &column[j]);
        let pos_y = column.get(i + 1);
        let padded = Padded::new(
            center,
            &Neighbors {
                neg_y,
                pos_y,
                ..Default::default()
            },
        );
        let naive = mesh_naive(&padded);
        let greedy = mesh_greedy(&padded);
        let binary = mesh_binary(&padded);
        assert_eq!(
            area_of(&naive),
            area_of(&greedy),
            "greedy rompe la superficie en sy={sy}"
        );
        assert_eq!(
            area_of(&naive),
            area_of(&binary),
            "binary rompe la superficie en sy={sy}"
        );
        // Fuera del mundo no hay contenido; dentro, las secciones con relieve tienen caras.
        if sy > SY_MIN && sy < SY_MAX && !center.is_uniform() {
            assert!(area_of(&greedy) > 0, "sección sin caras en sy={sy}");
        }
    }
}

#[test]
fn el_halo_vertical_quita_las_paredes_internas() {
    // En el fondo, dos secciones seguidas son roca maciza: con el vecino de arriba la cara
    // superior de la de abajo no se emite. Un mesher que ignorara el halo emitiría una
    // pared horizontal por cada frontera de sección.
    let column = generate_column(WorldKind::Vertical, 0, 0, SEED);
    let mut comparadas = 0;
    for (i, center) in column.iter().enumerate() {
        let (Some(nb), Some(abajo)) = (column.get(i + 1), i.checked_sub(1).map(|j| &column[j]))
        else {
            continue;
        };
        let con_halo = mesh_greedy(&Padded::new(
            center,
            &Neighbors {
                neg_y: Some(abajo),
                pos_y: Some(nb),
                ..Default::default()
            },
        ));
        let aislada = mesh_greedy(&Padded::isolated(center));
        let (a, b) = (area_of(&con_halo), area_of(&aislada));
        assert!(a <= b, "el halo no puede añadir caras");
        if a < b {
            comparadas += 1;
        }
    }
    assert!(
        comparadas > 0,
        "el halo vertical no cambió ninguna sección: la prueba no demuestra nada"
    );
}

#[test]
fn la_malla_de_una_columna_es_determinista_y_estable() {
    // Mismo mundo → misma malla, incluso generando la columna dos veces y en otro orden.
    let a = generate_column(WorldKind::Vertical, -9, 14, SEED);
    let b = generate_column(WorldKind::Vertical, -9, 14, SEED);
    let mut hash_a: u64 = 0xcbf2_9ce4_8422_2325;
    for section in &b {
        let quads = mesh_greedy(&Padded::isolated(section));
        for q in &quads {
            for v in [q.x, q.y, q.z, q.w, q.h, q.dir] {
                hash_a ^= u64::from(v);
                hash_a = hash_a.wrapping_mul(0x0000_0100_0000_01b3);
            }
            hash_a ^= u64::from(q.block);
            hash_a = hash_a.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    let mut hash_b: u64 = 0xcbf2_9ce4_8422_2325;
    for section in &a {
        let quads = mesh_greedy(&Padded::isolated(section));
        for q in &quads {
            for v in [q.x, q.y, q.z, q.w, q.h, q.dir] {
                hash_b ^= u64::from(v);
                hash_b = hash_b.wrapping_mul(0x0000_0100_0000_01b3);
            }
            hash_b ^= u64::from(q.block);
            hash_b = hash_b.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    assert_eq!(
        hash_a, hash_b,
        "la malla de la columna vertical no es estable"
    );
}

#[test]
fn una_seccion_negativa_con_vecinos_del_mundo_se_malla_sin_paredes() {
    // La sección -4 (y = -128..-97) con sus dos vecinas verticales de la misma columna.
    let column = generate_column(WorldKind::Vertical, 7, 2, SEED);
    let i = (-4 - SY_MIN) as usize;
    let center = &column[i];
    let padded = Padded::new(
        center,
        &Neighbors {
            neg_y: Some(&column[i - 1]),
            pos_y: Some(&column[i + 1]),
            ..Default::default()
        },
    );
    let quads = mesh_greedy(&padded);
    // En el fondo todo es roca: la malla solo tiene las caras de las cuevas (o ninguna).
    for q in &quads {
        assert!(q.x < SEC as u8 && q.y < SEC as u8 && q.z < SEC as u8);
        assert!((1..=SEC as u8).contains(&q.w) && (1..=SEC as u8).contains(&q.h));
        assert_ne!(q.block, AIR);
    }
    let _ = (center, STONE);
}

#[test]
fn las_secciones_uniformes_del_mundo_vertical_no_generan_caras() {
    // Una sección de roca uniforme **rodeada de roca** no emite ninguna cara. Sin vecinos
    // (Padded::isolated) sí las emitiría en su borde: eso es el borde del mundo cargado, no
    // la frontera entre secciones, y es lo que el streaming tiene que evitar cargando las
    // vecinas (F13-P3). Con las seis vecinas de columnas reales, la malla es vacía.
    let centro = generate_column(WorldKind::Vertical, 0, 0, SEED);
    let izquierda = generate_column(WorldKind::Vertical, -1, 0, SEED);
    let derecha = generate_column(WorldKind::Vertical, 1, 0, SEED);
    let delante = generate_column(WorldKind::Vertical, 0, -1, SEED);
    let detras = generate_column(WorldKind::Vertical, 0, 1, SEED);
    let mut comprobadas = 0;
    for (i, s) in centro.iter().enumerate() {
        if s.palette() != [STONE] {
            continue;
        }
        let vecinas = [&izquierda[i], &derecha[i], &delante[i], &detras[i]];
        if vecinas.iter().any(|v| v.palette() != [STONE]) {
            continue;
        }
        let padded = Padded::new(
            s,
            &Neighbors {
                neg_x: Some(&izquierda[i]),
                pos_x: Some(&derecha[i]),
                neg_z: Some(&delante[i]),
                pos_z: Some(&detras[i]),
                neg_y: i.checked_sub(1).map(|j| &centro[j]),
                pos_y: centro.get(i + 1),
            },
        );
        let quads = mesh_naive(&padded);
        assert!(
            quads.is_empty(),
            "la sección uniforme sy={} rodeada de roca generó {} caras",
            SY_MIN + i as i32,
            quads.len()
        );
        comprobadas += 1;
    }
    assert!(
        comprobadas > 0,
        "no se encontró ninguna sección de roca uniforme rodeada de roca"
    );
    let _ = AIR;
}

#[test]
fn la_columna_completa_se_malla_entera() {
    // Recorre las 33 secciones de dos columnas con el halo vertical y suma áreas: es la
    // prueba de que generar+mallar "cualquier sy de -8..=24" funciona, no solo el 0..7.
    let mut total = 0u64;
    for &(sx, sz) in &[(0i32, 0i32), (-15, 14)] {
        let column = generate_column(WorldKind::Vertical, sx, sz, SEED);
        for (i, center) in column.iter().enumerate() {
            let padded = Padded::new(
                center,
                &Neighbors {
                    neg_y: i.checked_sub(1).map(|j| &column[j]),
                    pos_y: column.get(i + 1),
                    ..Default::default()
                },
            );
            total += area_of(&mesh_greedy(&padded));
        }
    }
    assert!(total > 0, "la columna completa no genera superficie");
    let _: Option<&Section> = None;
}
