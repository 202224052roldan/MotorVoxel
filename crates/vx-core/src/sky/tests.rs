//! Pruebas de propagación de cielo contra un oráculo independiente.
//!
//! El oráculo no usa la cola por niveles ni la misma formulación: construye su propio
//! volumen de costes y relaja por pasadas completas hasta punto fijo. Así una prueba no
//! puede pasar solo porque las dos implementaciones compartan el mismo error.

use std::sync::Arc;

use super::*;
use crate::boxels::{BoxelEdits, Shape};
use crate::tex::foliage;
use crate::{DIRT, GRASS, STONE};

/// Coste independiente del oráculo: no llama a transmission_cost.
fn oracle_cost(block: BlockId) -> u8 {
    // El oráculo razona con NÚMEROS DE MATERIAL (la identidad de F4, transcrita aquí a
    // mano); desde F13-P5 el id lleva el material desplazado, así que se enmascara. Sigue
    // sin llamar a transmission_cost.
    match crate::material_of(block) {
        0 => 0,  // AIR
        5 => 1,  // WATER
        7 => 1,  // LEAVES
        16 => 0, // hierba alta (cutout)
        _ => OPAQUE_COST,
    }
}

fn source_from_fill<F: Fn(i32, i32, i32) -> BlockId>(height: usize, fill: F) -> SkyColumnSource {
    let mut source = SkyColumnSource::new(height).expect("altura válida");
    let high = height / SEC;
    for dz in -1..=1i8 {
        for dx in -1..=1i8 {
            let sections = (0..high)
                .map(|sy| {
                    Arc::new(Section::from_fn(|lx, ly, lz| {
                        fill(
                            i32::from(dx) * SEC as i32 + lx as i32,
                            sy as i32 * SEC as i32 + ly as i32,
                            i32::from(dz) * SEC as i32 + lz as i32,
                        )
                    }))
                })
                .collect();
            source
                .set_column([dx, dz], sections, vec![None; high])
                .expect("columna válida");
        }
    }
    source
}

fn source_with_edits<F: Fn(i32, i32, i32) -> BlockId>(
    height: usize,
    fill: F,
    edits: &BoxelEdits,
) -> SkyColumnSource {
    let mut source = SkyColumnSource::new(height).expect("altura válida");
    let high = height / SEC;
    for dz in -1..=1i8 {
        for dx in -1..=1i8 {
            let sections = (0..high)
                .map(|sy| {
                    Arc::new(Section::from_fn(|lx, ly, lz| {
                        fill(
                            i32::from(dx) * SEC as i32 + lx as i32,
                            sy as i32 * SEC as i32 + ly as i32,
                            i32::from(dz) * SEC as i32 + lz as i32,
                        )
                    }))
                })
                .collect();
            let shapes = (0..high)
                .map(|sy| edits.snapshot([i32::from(dx), sy as i32, i32::from(dz)]))
                .collect();
            source
                .set_column([dx, dz], sections, shapes)
                .expect("columna válida");
        }
    }
    source
}

/// Coste de cada celda del volumen tal como lo ve el oráculo (incluye el halo y las
/// columnas ausentes como opacas). No usa classify().
fn oracle_cost_volume(source: &SkyColumnSource) -> Vec<u8> {
    let height = source.height;
    let mut cost = vec![OPAQUE_COST; SKY_SPAN * SKY_SPAN * height];
    for dz in -1..=1i8 {
        for dx in -1..=1i8 {
            let (x0, x1, local_x0) = column_span(dx);
            let (z0, z1, local_z0) = column_span(dz);
            let Some(column) = &source.columns[(dx + 1) as usize][(dz + 1) as usize] else {
                continue;
            };
            for (sy, section) in column.sections.iter().enumerate() {
                let shapes = column.shapes[sy].as_deref();
                for ly in 0..SEC {
                    for (vz, lz) in (z0..z1).zip(local_z0..) {
                        for (vx, lx) in (x0..x1).zip(local_x0..) {
                            let block = match shapes {
                                Some(shapes) => match shapes.get([lx as u8, ly as u8, lz as u8]) {
                                    Some(parts) if !parts.pieces().is_empty() => OPAQUE_COST,
                                    Some(_) => 0,
                                    None => oracle_cost(section.get(lx as usize, ly, lz as usize)),
                                },
                                None => oracle_cost(section.get(lx as usize, ly, lz as usize)),
                            };
                            cost[(sy * SEC + ly) * SKY_SPAN * SKY_SPAN + vz * SKY_SPAN + vx] =
                                block;
                        }
                    }
                }
            }
        }
    }
    cost
}

/// Oráculo: escena completa en una rejilla ancha (x0..x0+width, z0..z0+depth).
/// Devuelve la luz de todas las celdas; el llamante recorta el núcleo que quiera.
struct Oracle {
    x0: i32,
    z0: i32,
    width: usize,
    depth: usize,
    height: usize,
    cost: Vec<u8>,
    light: Vec<u8>,
}

impl Oracle {
    fn from_fill<F: Fn(i32, i32, i32) -> BlockId>(
        x0: i32,
        z0: i32,
        width: usize,
        depth: usize,
        height: usize,
        fill: F,
    ) -> Self {
        let mut cost = vec![OPAQUE_COST; width * depth * height];
        for y in 0..height {
            for z in 0..depth {
                for x in 0..width {
                    cost[(y * depth + z) * width + x] =
                        oracle_cost(fill(x0 + x as i32, y as i32, z0 + z as i32));
                }
            }
        }
        let mut oracle = Self {
            x0,
            z0,
            width,
            depth,
            height,
            cost,
            light: vec![0; width * depth * height],
        };
        oracle.solve();
        oracle
    }

    fn from_source(source: &SkyColumnSource) -> Self {
        let height = source.height;
        let mut oracle = Self {
            x0: -15,
            z0: -15,
            width: SKY_SPAN,
            depth: SKY_SPAN,
            height,
            cost: oracle_cost_volume(source),
            light: vec![0; SKY_SPAN * SKY_SPAN * height],
        };
        oracle.solve();
        oracle
    }

    fn index(&self, x: usize, y: usize, z: usize) -> usize {
        (y * self.depth + z) * self.width + x
    }

    /// Relajación por pasadas completas hasta punto fijo (Bellman-Ford en 6 vecinos).
    /// Es una formulación distinta de la cola por niveles que se prueba.
    fn solve(&mut self) {
        for z in 0..self.depth {
            for x in 0..self.width {
                let mut level = MAX_LIGHT;
                for y in (0..self.height).rev() {
                    let index = self.index(x, y, z);
                    let cost = self.cost[index] & 0x0F;
                    if cost == OPAQUE_COST {
                        break;
                    }
                    level = level.saturating_sub(cost);
                    if level == 0 {
                        break;
                    }
                    self.light[index] = level;
                }
            }
        }
        let max_passes = 4 * (self.width + self.depth + self.height);
        for _ in 0..max_passes {
            let mut changed = false;
            // De arriba abajo: los pasos hacia abajo (coste 0) se propagan dentro de la
            // misma pasada, que es lo que hace comparable este oráculo.
            for y in (0..self.height).rev() {
                for z in 0..self.depth {
                    for x in 0..self.width {
                        let index = self.index(x, y, z);
                        let level = self.light[index];
                        if level == 0 {
                            continue;
                        }
                        let mut neighbors = [(usize::MAX, false); 6];
                        let mut count = 0;
                        if y > 0 {
                            neighbors[count] = (self.index(x, y - 1, z), true);
                            count += 1;
                        }
                        if y + 1 < self.height {
                            neighbors[count] = (self.index(x, y + 1, z), false);
                            count += 1;
                        }
                        if x > 0 {
                            neighbors[count] = (self.index(x - 1, y, z), false);
                            count += 1;
                        }
                        if x + 1 < self.width {
                            neighbors[count] = (self.index(x + 1, y, z), false);
                            count += 1;
                        }
                        if z > 0 {
                            neighbors[count] = (self.index(x, y, z - 1), false);
                            count += 1;
                        }
                        if z + 1 < self.depth {
                            neighbors[count] = (self.index(x, y, z + 1), false);
                            count += 1;
                        }
                        for &(neighbor, down) in &neighbors[..count] {
                            let cost = self.cost[neighbor] & 0x0F;
                            if cost == OPAQUE_COST {
                                continue;
                            }
                            let candidate = if down {
                                level.saturating_sub(cost)
                            } else {
                                level.saturating_sub(1 + cost)
                            };
                            if candidate > self.light[neighbor] {
                                self.light[neighbor] = candidate;
                                changed = true;
                            }
                        }
                    }
                }
            }
            if !changed {
                break;
            }
        }
    }

    fn at(&self, x: i32, y: i32, z: i32) -> u8 {
        if y < 0 || y as usize >= self.height {
            return 0;
        }
        let x = x - self.x0;
        let z = z - self.z0;
        if x < 0 || z < 0 || x as usize >= self.width || z as usize >= self.depth {
            return 0;
        }
        self.light[self.index(x as usize, y as usize, z as usize)]
    }
}

/// Compara las secciones producidas con el núcleo del oráculo para la misma entrada.
fn assert_matches_oracle(source: &SkyColumnSource) {
    let oracle = Oracle::from_source(source);
    let light = propagate(source).expect("propagación válida");
    assert_eq!(light.sections.len(), source.sections_high());
    for (sy, section) in light.sections.iter().enumerate() {
        for ly in 0..SEC {
            for z in 0..SEC {
                for x in 0..SEC {
                    let got = section.get(x, ly, z).expect("coordenada válida").sky();
                    let expected = oracle.at(x as i32, (sy * SEC + ly) as i32, z as i32);
                    assert_eq!(
                        got, expected,
                        "sección {sy} celda ({x},{ly},{z}): propagate={got} oráculo={expected}"
                    );
                }
            }
        }
    }
}

fn sky(light: &SkyColumnLight, x: usize, y: usize, z: usize) -> u8 {
    let sy = y / SEC;
    light.sections[sy]
        .get(x, y % SEC, z)
        .expect("coordenada válida")
        .sky()
}

#[test]
fn transmission_table_matches_real_materials() {
    assert_eq!(transmission_cost(AIR), 0);
    assert_eq!(
        transmission_cost(foliage::BLOCK),
        0,
        "planta cutout no filtra"
    );
    assert_eq!(transmission_cost(WATER), 1);
    assert_eq!(transmission_cost(LEAVES), 1);
    assert_eq!(transmission_cost(STONE), OPAQUE_COST);
    assert_eq!(transmission_cost(GRASS), OPAQUE_COST);
    assert_eq!(transmission_cost(DIRT), OPAQUE_COST);
    // Un material no opaco sin regla declarada no se inventa: opaco.
    assert_eq!(transmission_cost(8191), OPAQUE_COST);
}

#[test]
fn open_air_column_is_fifteen_at_all_depths() {
    for height in [96, 256] {
        let source = source_from_fill(height, |_x, _y, _z| AIR);
        assert_matches_oracle(&source);
        let light = propagate(&source).expect("propagación válida");
        for (sy, section) in light.sections.iter().enumerate() {
            assert!(
                section.as_bytes().iter().all(|&byte| byte == 15),
                "sección {sy}"
            );
        }
        assert_eq!(light.stats.volume_cells, SKY_SPAN * SKY_SPAN * height);
        assert!(light.stats.direct_cells > 0);
    }
}

#[test]
fn opaque_roof_blocks_and_a_hole_carries_fifteen_down() {
    let height = 96;
    // Techo sólido en y=50 con un hueco de 2x2 en el centro; cielo abierto encima.
    let fill = |x: i32, y: i32, z: i32| {
        if y == 50 && !((-1..1).contains(&x) && (-1..1).contains(&z)) {
            STONE
        } else {
            AIR
        }
    };
    let source = source_from_fill(height, fill);
    assert_matches_oracle(&source);
    let light = propagate(&source).expect("propagación válida");
    // Política explícita: el descenso por el hueco no atenúa ni siquiera en niveles
    // indirectos; aquí el nivel es 15 hasta el fondo.
    for y in 0..50 {
        assert_eq!(sky(&light, 0, y, 0), 15, "bajo el hueco, y={y}");
    }
    // Bajo el techo opaco, lejos del hueco: sin cielo directo. La luz lateral llega
    // hasta 15 bloques; a 20 del borde la celda es oscura.
    assert_eq!(sky(&light, 20, 49, 20), 0);
    // El techo es opaco: no guarda luz.
    assert_eq!(sky(&light, 20, 50, 20), 0);
}

#[test]
fn indirect_levels_descend_without_vertical_loss() {
    let height = 96;
    // Pozo desde el cielo en x=0; túnel horizontal a y=40 hasta x=10; pozo hacia abajo
    // en x=10. El nivel que llega al túnel es 5: si el descenso sin pérdida solo se
    // aplicara al 15 directo, el pozo inferior estaría a 0. La política es general.
    let fill = |x: i32, y: i32, z: i32| {
        if y >= 80 {
            return AIR;
        }
        let shaft = x == 0 && z == 0 && (40..80).contains(&y);
        let tunnel = z == 0 && y == 40 && (0..=10).contains(&x);
        let well = x == 10 && z == 0 && (10..=40).contains(&y);
        if shaft || tunnel || well {
            AIR
        } else {
            STONE
        }
    };
    let source = source_from_fill(height, fill);
    assert_matches_oracle(&source);
    let light = propagate(&source).expect("propagación válida");
    assert_eq!(sky(&light, 0, 40, 0), 15, "pozo directo");
    assert_eq!(
        sky(&light, 10, 40, 0),
        5,
        "10 pasos horizontales desde el pozo"
    );
    assert_eq!(sky(&light, 10, 39, 0), 5, "baja sin perder el nivel 5");
    assert_eq!(sky(&light, 10, 20, 0), 5);
    assert_eq!(sky(&light, 10, 10, 0), 5);
    assert_eq!(sky(&light, 11, 40, 0), 0, "la roca no deja pasar la luz");
}

#[test]
fn water_and_leaves_filter_one_extra_and_plants_do_not() {
    let height = 64;
    // Pozo central aislado por roca: 10 de agua (y=34..43), aire, 2 de hojas
    // (y=30..31) y aire debajo. Al estar rodeado de roca, la única luz es la vertical
    // directa; así el filtro se mide sin que la luz lateral lo enmascare.
    let fill = |x: i32, y: i32, z: i32| {
        if !(x == 0 && z == 0) {
            return STONE;
        }
        match y {
            34..=43 => WATER,
            30..=31 => LEAVES,
            _ => AIR,
        }
    };
    let source = source_from_fill(height, fill);
    assert_matches_oracle(&source);
    let light = propagate(&source).expect("propagación válida");
    assert_eq!(sky(&light, 0, 44, 0), 15);
    for (depth, y) in (34..=43).enumerate() {
        // y=43 es la primera agua (15-1); cada bloque hacia abajo suma un filtro.
        let expected = 5 + depth as u8;
        assert_eq!(sky(&light, 0, y, 0), expected, "agua a profundidad {depth}");
    }
    assert_eq!(
        sky(&light, 0, 33, 0),
        5,
        "bajo el agua sigue sin perder por bajar"
    );
    assert_eq!(sky(&light, 0, 32, 0), 5);
    assert_eq!(sky(&light, 0, 31, 0), 4, "hojas filtran");
    assert_eq!(sky(&light, 0, 30, 0), 3);
    assert_eq!(sky(&light, 0, 29, 0), 3);
    // Techo opaco: la roca lateral y cualquier techo cortan la luz.
    assert_eq!(sky(&light, 1, 20, 0), 0);
    // Planta cutout: no filtra ni se oscurece la columna.
    let plant = source_from_fill(32, |x, y, z| {
        if (x, y, z) == (0, 20, 0) {
            foliage::BLOCK
        } else {
            AIR
        }
    });
    let light = propagate(&plant).expect("propagación válida");
    assert_eq!(sky(&light, 0, 20, 0), 15);
    assert_eq!(sky(&light, 0, 19, 0), 15);
}

/// Techo de losas parciales: la celda entera se trata como opaca, igual que un bloque
/// lleno. Sin fugas por la mitad vacía; el borrado de F6 sí deja pasar la luz.
#[test]
fn partial_cells_are_conservative_and_erasures_open_the_light() {
    let height = 32;
    let mut edits = BoxelEdits::default();
    let slab = Shape::rectangular([16, 8, 16]).expect("losa válida");
    for z in 0..8 {
        for x in 0..8 {
            edits
                .place([x * 16, 20 * 16, z * 16], &slab, STONE, |_| Some(AIR))
                .expect("colocación válida");
        }
    }
    let source = source_with_edits(height, |_x, _y, _z| AIR, &edits);
    assert_matches_oracle(&source);
    let light = propagate(&source).expect("propagación válida");
    assert!(
        sky(&light, 4, 19, 4) < 15,
        "la losa no deja pasar el cielo directo"
    );
    // La misma escena con bloques llenos debe dar exactamente la misma luz: la política
    // conservadora no filtra ni más ni menos que un bloque entero.
    let full = source_from_fill(height, |x, y, z| {
        if y == 20 && (0..8).contains(&x) && (0..8).contains(&z) {
            STONE
        } else {
            AIR
        }
    });
    let light_full = propagate(&full).expect("propagación válida");
    for y in 0..32 {
        for z in 0..32 {
            for x in 0..32 {
                assert_eq!(
                    sky(&light, x, y, z),
                    sky(&light_full, x, y, z),
                    "losa vs bloque lleno en ({x},{y},{z})"
                );
            }
        }
    }
    // Borrar el techo con CellParts vacío lo convierte en aire: la luz vuelve a bajar.
    let mut erased = edits;
    let erase = Shape::rectangular([16, 16, 16]).expect("cubo válido");
    for z in 0..8 {
        for x in 0..8 {
            erased
                .erase([x * 16, 20 * 16, z * 16], &erase, |_| Some(STONE))
                .expect("borrado válido");
        }
    }
    let source = source_with_edits(height, |_x, _y, _z| AIR, &erased);
    let light = propagate(&source).expect("propagación válida");
    assert_eq!(sky(&light, 4, 19, 4), 15, "la celda vacía es aire");
    assert_eq!(sky(&light, 4, 0, 4), 15);
}

#[test]
fn opening_and_refilling_a_shaft_changes_the_light_below_the_roof() {
    let height = 96;
    // Losa opaca de 6 bloques (y=50..=55) sobre una sala abierta; un pozo de 1x1 la
    // atraviesa. La luz baja sin pérdida por el pozo y se reparte por la sala con -1/paso.
    let open_shaft = |x: i32, y: i32, z: i32| {
        if (50..=55).contains(&y) && !(x == 0 && z == 0) {
            STONE
        } else {
            AIR
        }
    };
    let source = source_from_fill(height, open_shaft);
    assert_matches_oracle(&source);
    let light = propagate(&source).expect("propagación válida");
    assert_eq!(sky(&light, 0, 49, 0), 15, "el pozo lleva el 15 a la sala");
    assert_eq!(sky(&light, 0, 10, 0), 15, "bajar en la sala no atenúa");
    assert_eq!(sky(&light, 10, 49, 0), 5, "10 pasos laterales: 15-10");
    assert_eq!(sky(&light, 30, 49, 0), 0, "más allá de 15 no llega");
    assert_eq!(sky(&light, 2, 50, 0), 0, "la losa no guarda luz");

    // Edición: rellenar el pozo dentro de la losa. La sala vuelve a quedar a oscuras,
    // incluidas las secciones bajas, sin que el techo de cada sección reinicie la luz.
    let refilled = |_x: i32, y: i32, _z: i32| {
        if (50..=55).contains(&y) {
            STONE
        } else {
            AIR
        }
    };
    let source = source_from_fill(height, refilled);
    assert_matches_oracle(&source);
    let light = propagate(&source).expect("propagación válida");
    for y in [49, 40, 32, 20, 0] {
        assert_eq!(sky(&light, 0, y, 0), 0, "sala a oscuras en y={y}");
    }
    assert_eq!(
        sky(&light, 0, 56, 0),
        15,
        "encima de la losa sigue el cielo"
    );
}

#[test]
fn absent_columns_are_opaque_and_never_brighter() {
    // La columna central está techada por completo a y=20..31 y solo puede recibir luz
    // lateral de las columnas vecinas. Sin la vecina -X (desconocida), el lado izquierdo
    // se oscurece: la ausencia no se convierte en cielo libre.
    let fill = |x: i32, y: i32, _z: i32| {
        if (20..32).contains(&y) && (0..32).contains(&x) {
            STONE
        } else {
            AIR
        }
    };
    let full = source_from_fill(32, fill);
    let mut partial = SkyColumnSource::new(32).expect("altura válida");
    partial
        .set_column(
            [0, 0],
            full.columns[1][1]
                .as_ref()
                .expect("centro presente")
                .sections
                .clone(),
            vec![None],
        )
        .expect("columna válida");
    let light_full = propagate(&full).expect("propagación válida");
    let light_absent = propagate(&partial).expect("propagación válida");
    assert_eq!(
        light_absent.stats.unknown_cells,
        (SKY_SPAN * SKY_SPAN - SEC * SEC) * 32
    );
    let mut strictly_darker = 0;
    for y in 0..32 {
        for z in 0..32 {
            for x in 0..32 {
                let absent = sky(&light_absent, x, y, z);
                let complete = sky(&light_full, x, y, z);
                assert!(
                    absent <= complete,
                    "la ausencia no puede aumentar la luz en ({x},{y},{z}): {absent} > {complete}"
                );
                strictly_darker += usize::from(absent < complete);
            }
        }
    }
    assert!(
        strictly_darker > 0,
        "la vecina presente debe iluminar de verdad"
    );
    // La celda bajo la plataforma (x=0, y=19) sigue oscura sin la vecina: no se trata
    // una columna desconocida como cielo libre.
    assert_eq!(sky(&light_absent, 0, 19, 0), 0);
    assert_matches_oracle(&full);
    assert_matches_oracle(&partial);
}

#[test]
fn columns_share_the_same_boundary_as_a_joint_scene() {
    // Muro en x=64 con una puerta de 2 de alto; columnas 1 y 2 lo comparten. Cada una
    // se calcula con sus nueve vecinas y se compara con la escena ancha calculada junta.
    let height = 64;
    let fill = |x: i32, y: i32, _z: i32| {
        if x == 64 && !(10..12).contains(&y) {
            STONE
        } else {
            AIR
        }
    };
    let wide = Oracle::from_fill(-47, -47, 254, 94, height, fill);
    for center in [1i32, 2] {
        let mut source = SkyColumnSource::new(height).expect("altura válida");
        for dz in -1..=1i32 {
            for dx in -1..=1i32 {
                let col_x = center + dx;
                let col_z = dz;
                let sections = (0..height / SEC)
                    .map(|sy| {
                        Arc::new(Section::from_fn(|lx, ly, lz| {
                            fill(
                                col_x * SEC as i32 + lx as i32,
                                sy as i32 * SEC as i32 + ly as i32,
                                col_z * SEC as i32 + lz as i32,
                            )
                        }))
                    })
                    .collect();
                source
                    .set_column([dx as i8, dz as i8], sections, vec![None; height / SEC])
                    .expect("columna válida");
            }
        }
        let light = propagate(&source).expect("propagación válida");
        for sy in 0..height / SEC {
            for ly in 0..SEC {
                for z in 0..SEC {
                    for x in 0..SEC {
                        let got = light.sections[sy].get(x, ly, z).expect("coordenada").sky();
                        let expected =
                            wide.at(center * 32 + x as i32, (sy * SEC + ly) as i32, z as i32);
                        assert_eq!(
                            got, expected,
                            "columna {center} sección {sy} celda ({x},{ly},{z})"
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn high_columns_are_not_lit_from_section_ceilings() {
    // Paisaje: techo sólido en y=240..254 con un hueco 2x2 en (10..12); cavidad debajo
    // que cruza la frontera de sección en y=224. La luz no puede reiniciarse a 15 en el
    // techo de cada sección.
    let height = 256;
    // El techo cubre TODO el volumen de propagación (núcleo y halo): si solo cubriera el
    // núcleo, la luz entraría por los lados del halo y la prueba no aislaría el reinicio
    // por sección. La cavidad queda sellada salvo por el hueco de 2x2.
    let fill = |x: i32, y: i32, z: i32| {
        if (240..=254).contains(&y) {
            if (10..12).contains(&x) && (10..12).contains(&z) {
                AIR
            } else {
                STONE
            }
        } else if (0..240).contains(&y) && y >= 200 {
            AIR
        } else if (0..200).contains(&y) {
            STONE
        } else {
            AIR
        }
    };
    let source = source_from_fill(height, fill);
    assert_matches_oracle(&source);
    let light = propagate(&source).expect("propagación válida");
    assert_eq!(sky(&light, 10, 200, 10), 15, "bajo el hueco");
    assert_eq!(sky(&light, 20, 200, 20), 0, "cavidad lejos del hueco");
    assert_eq!(sky(&light, 20, 239, 20), 0, "justo bajo el techo");
    assert_eq!(
        sky(&light, 20, 224, 20),
        0,
        "no se reinicia en el techo de sección"
    );
    assert_eq!(sky(&light, 20, 199, 20), 0, "sótano bajo el suelo sellado");
}

#[test]
fn lights_have_zero_block_channel_and_are_deterministic() {
    let source = source_from_fill(64, |x, y, z| {
        if y == 30 && (x + z) % 3 == 0 {
            STONE
        } else {
            AIR
        }
    });
    let first = propagate(&source).expect("propagación válida");
    let second = propagate(&source).expect("propagación válida");
    assert_eq!(first, second, "misma entrada, mismo resultado");
    for section in &first.sections {
        for &byte in section.as_bytes() {
            assert_eq!(byte >> 4, 0, "P4 no escribe el canal block");
        }
    }
    assert!(first.stats.peak_queue > 0);
    assert!(first.stats.peak_queue <= 16 * first.stats.volume_cells);
}

#[test]
fn invalid_inputs_are_rejected_without_panicking() {
    assert!(matches!(SkyColumnSource::new(0), Err(SkyError::Height(0))));
    assert!(matches!(
        SkyColumnSource::new(33),
        Err(SkyError::Height(33))
    ));
    let mut source = SkyColumnSource::new(32).expect("altura válida");
    assert_eq!(
        source.set_column([2, 0], vec![], vec![]),
        Err(SkyError::Offset([2, 0]))
    );
    assert_eq!(
        source.set_column([0, 0], vec![], vec![None]),
        Err(SkyError::Sections {
            offset: [0, 0],
            expected: 1,
            found: 0,
        })
    );
    let section = Arc::new(Section::uniform(AIR));
    assert_eq!(
        source.set_column([0, 0], vec![section], vec![]),
        Err(SkyError::Shapes {
            offset: [0, 0],
            expected: 1,
            found: 0,
        })
    );
    assert_eq!(propagate(&source), Err(SkyError::MissingCenter));
}

#[test]
fn source_construction_rejects_invalid_and_oversized_heights_without_panicking() {
    assert!(matches!(SkyColumnSource::new(0), Err(SkyError::Height(0))));
    assert!(matches!(
        SkyColumnSource::new(33),
        Err(SkyError::Height(33))
    ));
    // Un múltiplo de 32 enorme se rechaza por límite, no desborda al calcular celdas.
    assert!(matches!(
        SkyColumnSource::new(usize::MAX - 31),
        Err(SkyError::HeightLimit { .. })
    ));
    assert!(matches!(
        SkyColumnSource::new(MAX_COLUMN_HEIGHT + SEC),
        Err(SkyError::HeightLimit { .. })
    ));
    for height in [SEC, 96, 256, MAX_COLUMN_HEIGHT] {
        let source = SkyColumnSource::new(height).expect("altura admitida");
        assert_eq!(source.height(), height);
        assert_eq!(source.volume_cells(), SKY_SPAN * SKY_SPAN * height);
        assert!(source.volume_cells() <= u32::MAX as usize);
    }

    // Default es una entrada válida de una sección, no una entrada vacía propagable.
    let mut default = SkyColumnSource::default();
    assert_eq!(default.height(), SEC);
    assert_eq!(
        default.set_column([0, 0], vec![], vec![]),
        Err(SkyError::Sections {
            offset: [0, 0],
            expected: 1,
            found: 0,
        })
    );
    assert_eq!(propagate(&default), Err(SkyError::MissingCenter));
}

#[test]
fn output_sections_put_sky_in_the_low_nibble_and_zero_block_everywhere() {
    // Escena con niveles distintos: aire, agua, hojas y roca.
    let height = 96;
    let fill = |x: i32, y: i32, z: i32| {
        if !(x == 0 && z == 0) {
            return STONE;
        }
        match y {
            20..=24 => WATER,
            10..=11 => LEAVES,
            _ => AIR,
        }
    };
    let source = source_from_fill(height, fill);
    let light = propagate(&source).expect("propagación válida");
    let mut seen_intermediate = false;
    for section in &light.sections {
        for (index, &byte) in section.as_bytes().iter().enumerate() {
            assert!(byte >> 4 == 0, "el canal block debe ser 0, byte {index}");
            let sky = section
                .get(index % SEC, index / (SEC * SEC), (index / SEC) % SEC)
                .expect("coordenada válida")
                .sky();
            assert_eq!(sky, byte & 0x0F);
            assert_eq!(sky, LightCellView::unpack(byte).0);
            assert_eq!(LightCellView::unpack(byte).1, 0);
            if sky > 0 && sky < 15 {
                seen_intermediate = true;
            }
        }
    }
    assert!(
        seen_intermediate,
        "la escena debe tener niveles intermedios"
    );
}

#[test]
fn relaxation_closes_every_core_edge_and_reports_bucket_capacity() {
    let height = 96;
    // Pozo, túnel lateral y pozo ciego: la luz indirecta recorre peso 1/2 y deja niveles
    // intermedios; es el mismo escenario que ya usa la prueba de descenso indirecto.
    let fill = |x: i32, y: i32, z: i32| {
        if y >= 80 {
            return AIR;
        }
        let shaft = x == 0 && z == 0 && (40..80).contains(&y);
        let tunnel = z == 0 && y == 40 && (0..=10).contains(&x);
        let well = x == 10 && z == 0 && (10..=40).contains(&y);
        if shaft || tunnel || well {
            AIR
        } else {
            STONE
        }
    };
    let source = source_from_fill(height, fill);
    let light = propagate(&source).expect("propagación válida");
    let costs = oracle_cost_volume(&source);
    let mut edges = 0usize;
    for y in 0..height {
        for z in 0..SEC {
            for x in 0..SEC {
                let level = sky(&light, x, y, z) as i32;
                for (axis, delta) in [(0, -1), (0, 1), (1, -1), (1, 1), (2, -1), (2, 1)] {
                    let mut neighbor = [x as i32, y as i32, z as i32];
                    neighbor[axis] += delta;
                    if neighbor[0] < 0
                        || neighbor[0] >= SEC as i32
                        || neighbor[1] < 0
                        || neighbor[1] >= height as i32
                        || neighbor[2] < 0
                        || neighbor[2] >= SEC as i32
                    {
                        continue;
                    }
                    let cost_index = (neighbor[1] as usize * SKY_SPAN
                        + (neighbor[2] as usize + SKY_HALO))
                        * SKY_SPAN
                        + (neighbor[0] as usize + SKY_HALO);
                    let cost = i32::from(costs[cost_index] & 0x0F);
                    if cost == i32::from(OPAQUE_COST) {
                        continue;
                    }
                    let candidate = if axis == 1 && delta < 0 {
                        level.saturating_sub(cost)
                    } else {
                        level.saturating_sub(1 + cost)
                    };
                    let neighbor_level = sky(
                        &light,
                        neighbor[0] as usize,
                        neighbor[1] as usize,
                        neighbor[2] as usize,
                    ) as i32;
                    assert!(
                        neighbor_level >= candidate,
                        "arista sin cerrar en {neighbor:?}: nivel {neighbor_level} < {candidate}"
                    );
                    edges += 1;
                }
            }
        }
    }
    assert!(edges > 10_000, "la comprobación debe cubrir muchas aristas");
    // La cola queda vacía (debug_assert interno) y la memoria retenida es finita y cabe
    // en lo que el mejor caso por celda permitiría: no se afirma una cota universal.
    assert!(light.stats.queued > 0);
    assert!(light.stats.queued <= 15 * light.stats.volume_cells as u64);
    assert!(light.stats.bucket_capacity.iter().sum::<usize>() > 0);
    assert!(
        light.stats.bucket_capacity.iter().sum::<usize>() >= light.stats.peak_queue,
        "la capacidad total no puede ser menor que el pico de entradas vivas"
    );
    assert_eq!(
        light.stats.queue_capacity_bytes(),
        light.stats.queue_capacity_cells() * 4
    );
}

/// Vista mínima para comprobar el empaquetado sin depender de métodos privados.
struct LightCellView;

impl LightCellView {
    fn unpack(byte: u8) -> (u8, u8) {
        (byte & 0x0F, byte >> 4)
    }
}

// ---------------------------------------------------------------------------------------
// Costes por sección para la oclusión de luces móviles (ADR-007, O1)
// ---------------------------------------------------------------------------------------

#[test]
fn section_costs_uses_the_sky_rule_in_texture_order() {
    let uniform = section_costs(&Section::uniform(AIR), None);
    assert_eq!(uniform.len(), SEC_VOLUME);
    assert!(uniform.iter().all(|&c| c == 0));
    assert!(section_costs(&Section::uniform(STONE), None)
        .iter()
        .all(|&c| c == OPAQUE_COST));

    // Material distinto en (1,0,0), (0,1,0) y (0,0,1): x es el eje más rápido, luego y.
    let section = Section::from_fn(|x, y, z| match (x, y, z) {
        (1, 0, 0) => LEAVES,
        (0, 1, 0) => WATER,
        (0, 0, 1) => STONE,
        _ => AIR,
    });
    let costs = section_costs(&section, None);
    assert_eq!(costs[1], 1, "hojas en x=1");
    assert_eq!(costs[SEC], 1, "agua en y=1");
    assert_eq!(costs[SEC * SEC], OPAQUE_COST, "piedra en z=1");
    assert_eq!(costs[0], 0);

    // Celdas F6: rama fina filtra, losa corta, borrado es aire (aunque la base sea piedra).
    let mut edits = BoxelEdits::default();
    let base = |_: [i32; 3]| Some(AIR);
    edits
        .place(
            [2 * 16, 6, 6],
            &Shape::rectangular([16, 4, 4]).unwrap(),
            STONE,
            base,
        )
        .unwrap();
    edits
        .place(
            [3 * 16, 0, 0],
            &Shape::rectangular([16, 8, 16]).unwrap(),
            STONE,
            base,
        )
        .unwrap();
    edits
        .erase(
            [4 * 16, 0, 0],
            &Shape::rectangular([16, 16, 16]).unwrap(),
            |_| Some(STONE),
        )
        .unwrap();
    let shapes = edits.snapshot([0, 0, 0]).unwrap();
    let stone_floor = Section::from_fn(|_, _, _| STONE);
    let costs = section_costs(&stone_floor, Some(&shapes));
    assert_eq!(costs[2], PARTIAL_COST, "rama fina");
    assert_eq!(costs[3], OPAQUE_COST, "losa");
    assert_eq!(costs[4], 0, "borrado");
    assert_eq!(
        costs[5], OPAQUE_COST,
        "sin edición: la piedra de la sección"
    );
}
