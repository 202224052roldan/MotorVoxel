//! Pruebas de la luz de bloque contra un **oráculo independiente**.
//!
//! El oráculo no usa la cola por niveles ni el mismo recorrido: parte de las emisiones,
//! lee los materiales con su propia tabla de costes y relaja por **pasadas completas hasta
//! punto fijo** (Bellman-Ford en seis vecinos, peso 1 + filtro en todas las direcciones).
//! Así una prueba no pasa solo porque las dos implementaciones compartan el mismo error.
//!
//! Los escenarios son sintéticos y explícitos (aire, agua, hojas, sólidos, lámparas) para
//! poder afirmar niveles exactos, no solo «hay luz». También se usa un mundo generado real
//! para comprobar que la tabla vacía reproduce P4 byte a byte.
//!
//! Para las celdas F6, la exposición por cara del oráculo se calcula con una rejilla local
//! 8³ y **pasadas completas** hasta punto fijo, y se siembra como puertos en las vecinas;
//! no comparte la cola por niveles ni la tabla de caras del productivo, así que la
//! regresión de la fuente encerrada no se valida con el mismo mecanismo que vigila.

use std::sync::Arc;

use super::*;
use crate::boxels::{BoxelEdits, CellParts, Shape};
use crate::gen::{generate_column, WorldKind};
use crate::light::LightCell;
use crate::sky::{propagate as propagate_sky, SkyColumnSource};
use crate::tex::foliage;
use crate::{AIR, DIRT, LEAVES, STONE, WATER, WOOD};

/// Coste independiente del oráculo: no llama a `transmission_cost`.
fn oracle_cost(block: BlockId) -> u8 {
    // Números de material de F4 (transcritos a mano), enmascarando el estado del id
    // (F13-P5). El oráculo sigue sin llamar a transmission_cost.
    match crate::material_of(block) {
        0 => 0,  // AIR
        5 => 1,  // WATER
        7 => 1,  // LEAVES
        16 => 0, // hierba alta (cutout sin espesor)
        _ => OPAQUE_COST,
    }
}

/// Emisión independiente del oráculo: búsqueda lineal en la misma tabla explícita.
fn oracle_emission(entries: &[(BlockId, u8)], block: BlockId) -> u8 {
    entries
        .iter()
        .find(|(material, _)| *material == block)
        .map_or(0, |(_, level)| *level)
}

/// Vecino de una celda del volumen del oráculo en la dirección de una cara.
///
/// Orden de caras: `[-X, +X, -Y, +Y, -Z, +Z]`.
fn neighbour_of(
    cell: [usize; 3],
    face: usize,
    width: usize,
    depth: usize,
    height: usize,
) -> Option<[usize; 3]> {
    let mut out = cell;
    let (axis, positive) = (face / 2, face % 2 == 1);
    if positive {
        if out[axis] + 1 >= [width, height, depth][axis] {
            return None;
        }
        out[axis] += 1;
    } else {
        if out[axis] == 0 {
            return None;
        }
        out[axis] -= 1;
    }
    Some(out)
}

/// Exposición por cara de las piezas emisoras de una celda F6.
///
/// Oráculo independiente del productivo: rasteriza la celda 8³ con `CellParts::at`,
/// siembra las celdas de aire adyacentes a cada pieza emisora y propaga el máximo por
/// **pasadas completas hasta punto fijo**, en lugar de la cola y la tabla de caras que usa
/// el productivo. Una cara sale al nivel máximo de las piezas emisoras que la alcanzan
/// (directamente o por aire dentro de la celda); una pieza encerrada por otras piezas no
/// aporta a ninguna cara.
fn oracle_face_levels(parts: &CellParts, entries: &[(BlockId, u8)]) -> [u8; 6] {
    const MICRO: usize = 8;
    const CELL: usize = MICRO * MICRO * MICRO;
    const DIRS: [[i32; 3]; 6] = [
        [-1, 0, 0],
        [1, 0, 0],
        [0, -1, 0],
        [0, 1, 0],
        [0, 0, -1],
        [0, 0, 1],
    ];
    let index = |point: [usize; 3]| (point[1] * MICRO + point[2]) * MICRO + point[0];
    let mut block = [AIR; CELL];
    for y in 0..MICRO {
        for z in 0..MICRO {
            for x in 0..MICRO {
                block[index([x, y, z])] = parts.at([x as u8, y as u8, z as u8]);
            }
        }
    }
    let mut emission = [0u8; CELL];
    for (slot, material) in block.iter().enumerate() {
        emission[slot] = oracle_emission(entries, *material);
    }
    let mut reach = [0u8; CELL];
    let mut faces = [0u8; 6];
    for y in 0..MICRO {
        for z in 0..MICRO {
            for x in 0..MICRO {
                let level = emission[index([x, y, z])];
                if level == 0 {
                    continue;
                }
                for (face, delta) in DIRS.iter().enumerate() {
                    let Some(next) = step([x, y, z], *delta) else {
                        faces[face] = faces[face].max(level);
                        continue;
                    };
                    let next = index(next);
                    if block[next] == AIR && reach[next] < level {
                        reach[next] = level;
                    }
                }
            }
        }
    }
    loop {
        let mut changed = false;
        for y in 0..MICRO {
            for z in 0..MICRO {
                for x in 0..MICRO {
                    let value = reach[index([x, y, z])];
                    if value == 0 {
                        continue;
                    }
                    for delta in DIRS {
                        let Some(next) = step([x, y, z], delta) else {
                            continue;
                        };
                        let next = index(next);
                        if block[next] == AIR && reach[next] < value {
                            reach[next] = value;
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
    for y in 0..MICRO {
        for z in 0..MICRO {
            for x in 0..MICRO {
                let value = reach[index([x, y, z])];
                if value == 0 {
                    continue;
                }
                for (face, delta) in DIRS.iter().enumerate() {
                    if step([x, y, z], *delta).is_none() {
                        faces[face] = faces[face].max(value);
                    }
                }
            }
        }
    }
    faces
}

fn step(point: [usize; 3], delta: [i32; 3]) -> Option<[usize; 3]> {
    let mut out = point;
    for axis in 0..3 {
        let value = out[axis] as i32 + delta[axis];
        if !(0..8).contains(&value) {
            return None;
        }
        out[axis] = value as usize;
    }
    Some(out)
}

const LAMP: BlockId = crate::GOLD_ORE;
const LAMP_ENTRIES: [(BlockId, u8); 1] = [(LAMP, 15)];

fn table() -> EmissionTable {
    EmissionTable::new(LAMP_ENTRIES).expect("tabla de prueba válida")
}

/// Construye las nueve columnas de una escena a partir de una función de material.
fn source_from_fill<F>(center: [i32; 2], height: usize, fill: F) -> SkyColumnSource
where
    F: Fn(i32, i32, i32) -> BlockId,
{
    let mut source = SkyColumnSource::new(height).expect("altura válida");
    let high = height / SEC;
    for dz in -1..=1i8 {
        for dx in -1..=1i8 {
            let sections = (0..high)
                .map(|sy| {
                    Arc::new(crate::Section::from_fn(|lx, ly, lz| {
                        fill(
                            (center[0] + i32::from(dx)) * SEC as i32 + lx as i32,
                            sy as i32 * SEC as i32 + ly as i32,
                            (center[1] + i32::from(dz)) * SEC as i32 + lz as i32,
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

/// Construye las nueve columnas de una escena con ediciones F6.
fn source_with_edits<F>(
    center: [i32; 2],
    height: usize,
    fill: F,
    edits: &BoxelEdits,
) -> SkyColumnSource
where
    F: Fn(i32, i32, i32) -> BlockId,
{
    let mut source = SkyColumnSource::new(height).expect("altura válida");
    let high = height / SEC;
    for dz in -1..=1i8 {
        for dx in -1..=1i8 {
            let sections = (0..high)
                .map(|sy| {
                    Arc::new(crate::Section::from_fn(|lx, ly, lz| {
                        fill(
                            (center[0] + i32::from(dx)) * SEC as i32 + lx as i32,
                            sy as i32 * SEC as i32 + ly as i32,
                            (center[1] + i32::from(dz)) * SEC as i32 + lz as i32,
                        )
                    }))
                })
                .collect();
            let shapes = (0..high)
                .map(|sy| {
                    edits.snapshot([
                        center[0] + i32::from(dx),
                        sy as i32,
                        center[1] + i32::from(dz),
                    ])
                })
                .collect();
            source
                .set_column([dx, dz], sections, shapes)
                .expect("columna válida");
        }
    }
    source
}

/// Oráculo de luz de bloque: coste y emisión propios, relajación por pasadas completas.
struct BlockOracle {
    x0: i32,
    z0: i32,
    width: usize,
    depth: usize,
    height: usize,
    cost: Vec<u8>,
    light: Vec<u8>,
    /// Celdas F6 emisoras que se siembran como puertos en sus vecinas y no se relajan
    /// como una fuente de celda completa. El oráculo usa este mecanismo distinto del
    /// productivo (que limita la salida por cara) para no compartir su mismo error.
    source_only: Vec<bool>,
}

impl BlockOracle {
    fn from_fill<F>(center: [i32; 2], height: usize, fill: F, entries: &[(BlockId, u8)]) -> Self
    where
        F: Fn(i32, i32, i32) -> BlockId,
    {
        let width = SKY_SPAN;
        let depth = SKY_SPAN;
        let x0 = center[0] * SEC as i32 - SKY_HALO as i32;
        let z0 = center[1] * SEC as i32 - SKY_HALO as i32;
        let mut cost = vec![OPAQUE_COST; width * depth * height];
        let mut light = vec![0u8; width * depth * height];
        for y in 0..height {
            for z in 0..depth {
                for x in 0..width {
                    let index = (y * depth + z) * width + x;
                    let block = fill(x0 + x as i32, y as i32, z0 + z as i32);
                    cost[index] = oracle_cost(block);
                    light[index] = oracle_emission(entries, block);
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
            light,
            source_only: vec![false; width * depth * height],
        };
        oracle.solve();
        oracle
    }

    fn from_source(source: &SkyColumnSource, center: [i32; 2], entries: &[(BlockId, u8)]) -> Self {
        let height = source.height();
        let width = SKY_SPAN;
        let depth = SKY_SPAN;
        let x0 = center[0] * SEC as i32 - SKY_HALO as i32;
        let z0 = center[1] * SEC as i32 - SKY_HALO as i32;
        let mut cost = vec![OPAQUE_COST; width * depth * height];
        let mut light = vec![0u8; width * depth * height];
        let mut source_only = vec![false; width * depth * height];
        // Puertos por cara de las celdas F6 emisoras: se siembran en las vecinas al
        // terminar de leer la escena. Es un mecanismo distinto del productivo, que
        // limita la salida durante la relajación.
        let mut ports: Vec<([usize; 3], [u8; 6])> = Vec::new();
        for dz in -1..=1i8 {
            for dx in -1..=1i8 {
                let (xs, xe, local_x0) = column_span(dx);
                let (zs, ze, local_z0) = column_span(dz);
                let Some(sections) = source.column_sections([dx, dz]) else {
                    continue;
                };
                let shapes = source.column_shapes([dx, dz]);
                for (sy, section) in sections.iter().enumerate() {
                    let shape = shapes
                        .and_then(|slots| slots.get(sy))
                        .and_then(|slot| slot.as_deref());
                    for ly in 0..SEC {
                        for (vz, lz) in (zs..ze).zip(local_z0..) {
                            for (vx, lx) in (xs..xe).zip(local_x0..) {
                                let index = (sy * SEC + ly) * depth * width + vz * width + vx;
                                let material = match shape {
                                    Some(shape) => {
                                        match shape.get([lx as u8, ly as u8, lz as u8]) {
                                            Some(parts) if !parts.pieces().is_empty() => {
                                                cost[index] = OPAQUE_COST;
                                                let level = parts
                                                    .pieces()
                                                    .iter()
                                                    .map(|piece| {
                                                        oracle_emission(entries, piece.block)
                                                    })
                                                    .max()
                                                    .unwrap_or(0);
                                                light[index] = level;
                                                if level > 0 {
                                                    source_only[index] = true;
                                                    ports.push((
                                                        [vx, sy * SEC + ly, vz],
                                                        oracle_face_levels(parts, entries),
                                                    ));
                                                }
                                                continue;
                                            }
                                            Some(_) => {
                                                cost[index] = 0;
                                                light[index] = 0;
                                                continue;
                                            }
                                            None => section.get(lx as usize, ly, lz as usize),
                                        }
                                    }
                                    None => section.get(lx as usize, ly, lz as usize),
                                };
                                cost[index] = oracle_cost(material);
                                light[index] = oracle_emission(entries, material);
                            }
                        }
                    }
                }
            }
        }
        for (cell, faces) in ports {
            for (face, level) in faces.into_iter().enumerate() {
                if level == 0 {
                    continue;
                }
                let Some(neighbour) = neighbour_of(cell, face, width, depth, height) else {
                    continue;
                };
                let index = (neighbour[1] * depth + neighbour[2]) * width + neighbour[0];
                let cost = cost[index];
                if cost == OPAQUE_COST {
                    continue;
                }
                let candidate = level.saturating_sub(1 + cost);
                if candidate > light[index] {
                    light[index] = candidate;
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
            light,
            source_only,
        };
        oracle.solve();
        oracle
    }

    #[inline]
    fn index(&self, x: usize, y: usize, z: usize) -> usize {
        (y * self.depth + z) * self.width + x
    }

    /// Pasadas completas hasta punto fijo. Cada arista impone
    /// `nivel(destino) >= nivel(origen) - 1 - filtro(destino)`; ninguna dirección es gratis.
    fn solve(&mut self) {
        let passes = 4 * (self.width + self.depth + self.height);
        for _ in 0..passes {
            let mut changed = false;
            for y in 0..self.height {
                for z in 0..self.depth {
                    for x in 0..self.width {
                        let index = self.index(x, y, z);
                        let level = self.light[index];
                        if level == 0 || self.source_only[index] {
                            continue;
                        }
                        let mut candidates = [usize::MAX; 6];
                        let mut count = 0;
                        if y > 0 {
                            candidates[count] = self.index(x, y - 1, z);
                            count += 1;
                        }
                        if y + 1 < self.height {
                            candidates[count] = self.index(x, y + 1, z);
                            count += 1;
                        }
                        if x > 0 {
                            candidates[count] = self.index(x - 1, y, z);
                            count += 1;
                        }
                        if x + 1 < self.width {
                            candidates[count] = self.index(x + 1, y, z);
                            count += 1;
                        }
                        if z > 0 {
                            candidates[count] = self.index(x, y, z - 1);
                            count += 1;
                        }
                        if z + 1 < self.depth {
                            candidates[count] = self.index(x, y, z + 1);
                            count += 1;
                        }
                        for &neighbor in &candidates[..count] {
                            let cost = self.cost[neighbor];
                            if cost == OPAQUE_COST {
                                continue;
                            }
                            let candidate = level.saturating_sub(1 + cost);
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

fn block(light: &SkyColumnLight, x: usize, y: usize, z: usize) -> u8 {
    let sy = y / SEC;
    light.sections[sy]
        .get(x, y % SEC, z)
        .expect("coordenada válida")
        .block()
}

/// Compara **toda** la sección producida con el oráculo para la misma entrada.
fn assert_matches_oracle_at(source: &SkyColumnSource, center: [i32; 2], entries: &[(BlockId, u8)]) {
    let oracle = BlockOracle::from_source(source, center, entries);
    let table = EmissionTable::new(entries.iter().copied()).expect("tabla");
    let light = propagate(source, &table).expect("propagación");
    assert_eq!(light.sections.len(), source.sections_high());
    assert!(light.block_stats.is_some());
    for (sy, section) in light.sections.iter().enumerate() {
        for ly in 0..SEC {
            for z in 0..SEC {
                for x in 0..SEC {
                    let got = section.get(x, ly, z).expect("coordenada").block();
                    let expected = oracle.at(
                        center[0] * SEC as i32 + x as i32,
                        (sy * SEC + ly) as i32,
                        center[1] * SEC as i32 + z as i32,
                    );
                    assert_eq!(
                        got, expected,
                        "sección {sy} celda ({x},{ly},{z}): propagate={got} oráculo={expected}"
                    );
                }
            }
        }
    }
}

fn assert_matches_oracle(source: &SkyColumnSource, entries: &[(BlockId, u8)]) {
    assert_matches_oracle_at(source, [0, 0], entries);
}

/// El oráculo lee la escena por dos caminos independientes (la función de relleno y el
/// snapshot de columnas/secciones). Si no coinciden, la comparación de más arriba estaría
/// midiendo la traducción de la escena, no la propagación.
#[test]
fn oracle_scene_tracing_agrees_with_its_own_fill() {
    let height = 32usize;
    let fill = |x: i32, y: i32, z: i32| {
        if x == 10 && y == 8 && z == 10 {
            LAMP
        } else if (12..=16).contains(&x) && (6..=10).contains(&y) && z >= 4 {
            STONE
        } else if (2..=4).contains(&x) && z == 20 {
            WATER
        } else {
            AIR
        }
    };
    let source = source_from_fill([0, 0], height, fill);
    let traced = BlockOracle::from_source(&source, [0, 0], &LAMP_ENTRIES);
    let filled = BlockOracle::from_fill([0, 0], height, fill, &LAMP_ENTRIES);
    for y in 0..height as i32 {
        for z in 0..SKY_SPAN as i32 {
            for x in 0..SKY_SPAN as i32 {
                let world_x = traced.x0 + x;
                let world_z = traced.z0 + z;
                assert_eq!(
                    traced.at(world_x, y, world_z),
                    filled.at(world_x, y, world_z),
                    "({world_x},{y},{world_z})"
                );
            }
        }
    }
}

// ---------------------------------------------------------------------------------------
// Tabla de emisión y compatibilidad con P4
// ---------------------------------------------------------------------------------------

#[test]
fn default_table_is_empty_and_reproduces_p4_byte_by_byte() {
    let entries: [(BlockId, u8); 0] = [];
    let table = EmissionTable::new(entries).expect("tabla vacía válida");
    assert!(table.is_empty());
    assert_eq!(table.len(), 0);
    assert_eq!(table.emission(LAMP), 0);
    assert_eq!(EmissionTable::default(), table);

    let mut source = SkyColumnSource::new(96).expect("altura");
    for dz in -1..=1i32 {
        for dx in -1..=1i32 {
            let sections: Vec<Arc<crate::Section>> =
                generate_column(WorldKind::Plain, dx, dz, 20261027)
                    .into_iter()
                    .map(Arc::new)
                    .collect();
            source
                .set_column([dx as i8, dz as i8], sections, vec![None; 3])
                .expect("columna");
        }
    }
    let sky = propagate_sky(&source).expect("cielo");
    let combined = propagate(&source, &EmissionTable::default()).expect("sin emisores");
    assert_eq!(
        combined.sections, sky.sections,
        "la tabla vacía no cambia un byte"
    );
    assert_eq!(combined.stats, sky.stats);
    assert_eq!(combined.block_stats, None);
    for section in &combined.sections {
        assert!(
            section.as_bytes().iter().all(|byte| byte & 0xF0 == 0),
            "sin emisores el nibble de bloque debe quedar a 0"
        );
    }
}

#[test]
fn emission_table_is_validated_and_not_derived_from_alpha() {
    assert_eq!(
        EmissionTable::new([(STONE, 0)]),
        Err(EmissionError::Level {
            block: STONE,
            level: 0
        })
    );
    assert_eq!(
        EmissionTable::new([(STONE, 16)]),
        Err(EmissionError::Level {
            block: STONE,
            level: 16
        })
    );
    for material in [AIR, WATER, foliage::BLOCK] {
        assert_eq!(
            EmissionTable::new([(material, 15)]),
            Err(EmissionError::Material(material)),
            "un material no sólido no puede representar un emisor"
        );
    }
    assert_eq!(
        EmissionTable::new([(STONE, 15), (STONE, 7)]),
        Err(EmissionError::Duplicate(STONE))
    );

    let table = EmissionTable::new([(STONE, 7), (LAMP, 15)]).expect("tabla válida");
    assert_eq!(table.entries(), [(STONE, 7), (LAMP, 15)]);
    assert_eq!(table.emission(STONE), 7);
    assert_eq!(table.emission(LAMP), 15);
    assert_eq!(table.emission(DIRT), 0);
    // El material no aparece en ningún generador: comprobarlo en un mundo real.
    for kind in [
        WorldKind::Plain,
        WorldKind::Caves,
        WorldKind::City,
        WorldKind::Scenic,
    ] {
        let generated = generate_column(kind, 0, 0, 20261027);
        for section in generated {
            for y in 0..SEC {
                for z in 0..SEC {
                    for x in 0..SEC {
                        assert_ne!(
                            section.get(x, y, z),
                            LAMP,
                            "{kind:?} no debe generar el material de prueba"
                        );
                    }
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------------------
// Niveles exactos, obstáculos y filtros
// ---------------------------------------------------------------------------------------

#[test]
fn a_lamp_in_open_air_decays_one_per_step_without_a_free_vertical_hint() {
    let height = 64usize;
    let fill = |x: i32, y: i32, z: i32| {
        if x == 16 && y == 40 && z == 16 {
            LAMP
        } else {
            AIR
        }
    };
    let source = source_from_fill([0, 0], height, fill);
    let light = propagate(&source, &table()).expect("propagación");

    assert_eq!(block(&light, 16, 40, 16), 15, "la celda emisora lleva 15");
    assert_eq!(block(&light, 17, 40, 16), 14, "+X resta 1");
    assert_eq!(block(&light, 15, 40, 16), 14, "−X resta 1");
    assert_eq!(block(&light, 16, 40, 17), 14, "+Z resta 1");
    assert_eq!(
        block(&light, 16, 41, 16),
        14,
        "+Y resta 1 (no hay descenso gratis)"
    );
    assert_eq!(
        block(&light, 16, 39, 16),
        14,
        "−Y resta 1 (no hay descenso gratis)"
    );
    assert_eq!(block(&light, 17, 40, 17), 13, "diagonal taxicab 2");
    assert_eq!(block(&light, 16 + 2, 40, 16), 13, "distancia 2");
    assert_eq!(block(&light, 16 + 9, 40, 16), 6, "distancia 9");
    assert_eq!(block(&light, 16 + 14, 40, 16), 1, "distancia 14");
    assert_eq!(block(&light, 16 + 15, 40, 16), 0, "distancia 15 no alcanza");
    assert_matches_oracle(&source, &LAMP_ENTRIES);
}

#[test]
fn walls_block_the_light_and_it_wraps_around_the_edges() {
    let height = 64usize;
    let wall = |x: i32, y: i32, z: i32| x == 16 && (39..=40).contains(&y) && (13..=19).contains(&z);
    let fill = move |x: i32, y: i32, z: i32| {
        if x == 8 && y == 40 && z == 16 {
            LAMP
        } else if wall(x, y, z) {
            STONE
        } else {
            AIR
        }
    };
    let source = source_from_fill([0, 0], height, fill);
    let light = propagate(&source, &table()).expect("propagación");

    // Justo detrás de la pared el camino recto está cortado: la luz rodea por arriba.
    assert_eq!(block(&light, 16, 40, 16), 0, "la pared no emite ni conduce");
    assert_eq!(block(&light, 17, 40, 16), 4, "rodeadura de 11 pasos");
    assert_eq!(
        block(&light, 18, 41, 16),
        4,
        "un paso por encima de la pared"
    );
    assert_eq!(
        block(&light, 18, 38, 16),
        3,
        "rodeadura inferior de 12 pasos"
    );
    assert_eq!(block(&light, 18, 45, 16), 0, "lejos de la rodadura");
    assert_matches_oracle(&source, &LAMP_ENTRIES);
}

#[test]
fn water_and_leaves_filter_one_extra_step_each() {
    let height = 32usize;
    // Túnel recto de un bloque rodeado de roca: la única ruta es la línea del túnel, así
    // que el filtro del agua/hojas no se puede esquivar por arriba ni por los lados.
    let fill = |x: i32, y: i32, z: i32| {
        if x == 8 && y == 16 && z == 16 {
            LAMP
        } else if y != 16 || z != 16 {
            STONE
        } else if (12..=13).contains(&x) {
            WATER
        } else if (14..=15).contains(&x) {
            LEAVES
        } else {
            AIR
        }
    };
    let source = source_from_fill([0, 0], height, fill);
    let light = propagate(&source, &table()).expect("propagación");

    assert_eq!(block(&light, 9, 16, 16), 14);
    assert_eq!(block(&light, 11, 16, 16), 12, "aire antes del filtro");
    assert_eq!(
        block(&light, 12, 16, 16),
        10,
        "agua: 1 de distancia + 1 de filtro"
    );
    assert_eq!(block(&light, 13, 16, 16), 8, "segunda agua");
    assert_eq!(block(&light, 14, 16, 16), 6, "hojas: 1 + 1");
    assert_eq!(block(&light, 15, 16, 16), 4, "segundas hojas");
    assert_eq!(block(&light, 16, 16, 16), 3, "aire tras el filtro");
    assert_matches_oracle(&source, &LAMP_ENTRIES);
}

#[test]
fn a_tunnel_carries_the_light_around_a_corner() {
    let height = 32usize;
    // Túnel de un bloque de ancho: (x 8..=24, y=16, z=16) y un codo en z=17..=22.
    let tunnel = |x: i32, y: i32, z: i32| {
        y == 16 && ((8..=24).contains(&x) && z == 16 || x == 24 && (16..=22).contains(&z))
    };
    let fill = move |x: i32, y: i32, z: i32| {
        if x == 8 && y == 16 && z == 16 {
            LAMP
        } else if tunnel(x, y, z) {
            AIR
        } else {
            STONE
        }
    };
    let source = source_from_fill([0, 0], height, fill);
    let light = propagate(&source, &table()).expect("propagación");

    assert_eq!(block(&light, 8, 16, 16), 15);
    assert_eq!(block(&light, 16, 16, 16), 7, "8 pasos de túnel");
    assert_eq!(block(&light, 24, 16, 16), 0, "16 pasos: fuera de alcance");
    // El codo está a 23 pasos; no recibe luz, pero el túnel no la filtra.
    assert_matches_oracle(&source, &LAMP_ENTRIES);
}

// ---------------------------------------------------------------------------------------
// Varias fuentes, máximo y retirada sin luz fantasma
// ---------------------------------------------------------------------------------------

#[test]
fn two_sources_combine_by_maximum_and_removing_one_or_both_leaves_no_ghost() {
    let height = 32usize;
    // Dos niveles distintos: A = 15 (mineral de oro), B = 10 (piedra). Las dos celdas son
    // opacas (materiales sólidos), así que este caso también cubre «fuente en celda opaca».
    let entries: [(BlockId, u8); 2] = [(LAMP, 15), (STONE, 10)];
    let two = EmissionTable::new(entries).expect("tabla de dos filas");
    let scene = |a: bool, b: bool| {
        move |x: i32, y: i32, z: i32| {
            if a && x == 12 && y == 16 && z == 16 {
                LAMP
            } else if b && x == 20 && y == 16 && z == 16 {
                STONE
            } else {
                AIR
            }
        }
    };

    let both = source_from_fill([0, 0], height, scene(true, true));
    let light_both = propagate(&both, &two).expect("dos fuentes");
    assert_eq!(
        block(&light_both, 16, 16, 16),
        11,
        "máximo 11 (suma sería 17)"
    );
    assert_eq!(
        block(&light_both, 18, 16, 16),
        9,
        "A (15−6) domina a B (10−2)"
    );
    assert_matches_oracle(&both, &entries);

    let only_a = source_from_fill([0, 0], height, scene(true, false));
    let light_a = propagate(&only_a, &two).expect("solo A");
    assert_eq!(block(&light_a, 16, 16, 16), 11);
    assert_eq!(
        block(&light_a, 20, 16, 16),
        7,
        "B ya no está; queda A a 8 pasos"
    );
    assert_matches_oracle(&only_a, &entries);

    let only_b = source_from_fill([0, 0], height, scene(false, true));
    let light_b = propagate(&only_b, &two).expect("solo B");
    assert_eq!(block(&light_b, 18, 16, 16), 8, "B: 10 − 2, sin resto de A");
    assert_matches_oracle(&only_b, &entries);

    let neither = source_from_fill([0, 0], height, scene(false, false));
    let light_none = propagate(&neither, &two).expect("sin fuentes");
    for (sy, section) in light_none.sections.iter().enumerate() {
        for ly in 0..SEC {
            for z in 0..SEC {
                for x in 0..SEC {
                    assert_eq!(
                        section.get(x, ly, z).expect("celda").block(),
                        0,
                        "luz fantasma en sección {sy} celda ({x},{ly},{z})"
                    );
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------------------
// Fronteras de sección y de columna, vecino ausente y carga posterior
// ---------------------------------------------------------------------------------------

#[test]
fn vertical_and_horizontal_boundaries_match_a_joint_scene() {
    let height = 64usize;
    let fill = |x: i32, y: i32, z: i32| {
        if x == 31 && y == 31 && z == 16 {
            LAMP
        } else {
            AIR
        }
    };
    let source = source_from_fill([0, 0], height, fill);
    let light = propagate(&source, &table()).expect("propagación");
    assert_eq!(block(&light, 31, 31, 16), 15);
    assert_eq!(block(&light, 30, 31, 16), 14);
    assert_eq!(block(&light, 0, 31, 16), 0, "31 pasos: fuera de alcance");
    assert_eq!(
        block(&light, 31, 32, 16),
        14,
        "cruza la frontera de sección"
    );
    assert_eq!(block(&light, 31, 63, 16), 0);
    assert_matches_oracle(&source, &LAMP_ENTRIES);

    // La misma escena calculada desde la columna vecina: la luz entra en su núcleo con
    // exactamente el nivel del oráculo ancho.
    let shifted = source_from_fill([1, 0], height, fill);
    assert_matches_oracle_at(&shifted, [1, 0], &LAMP_ENTRIES);
}

#[test]
fn absent_neighbour_is_opaque_and_loading_it_lights_the_border() {
    let height = 32usize;
    // Fuente 3 bloques fuera del núcleo de la columna [0,0] (x = 34).
    let fill = |x: i32, y: i32, z: i32| {
        if x == 34 && y == 16 && z == 16 {
            LAMP
        } else {
            AIR
        }
    };
    let complete = source_from_fill([0, 0], height, fill);
    let light_complete = propagate(&complete, &table()).expect("escena completa");
    assert_eq!(block(&light_complete, 31, 16, 16), 12, "15 − 3");
    assert_eq!(block(&light_complete, 30, 16, 16), 11);

    // Sin la columna +X: su hueco es opaco y el borde no recibe luz desconocida.
    let mut missing = SkyColumnSource::new(height).expect("altura");
    for dz in -1..=1i8 {
        for dx in -1..=1i8 {
            if dx == 1 {
                continue;
            }
            let sections: Vec<Arc<crate::Section>> = (0..(height / SEC))
                .map(|_| Arc::new(crate::Section::uniform(AIR)))
                .collect();
            missing
                .set_column([dx, dz], sections, vec![None; height / SEC])
                .expect("columna");
        }
    }
    let light_missing = propagate(&missing, &table()).expect("vecino ausente");
    assert_eq!(
        block(&light_missing, 31, 16, 16),
        0,
        "sin datos no se inventa luz"
    );
    assert_eq!(block(&light_missing, 30, 16, 16), 0);
    for sy in 0..(height / SEC) {
        for ly in 0..SEC {
            for z in 0..SEC {
                for x in 0..SEC {
                    assert!(
                        block(&light_missing, x, sy * SEC + ly, z)
                            <= block(&light_complete, x, sy * SEC + ly, z),
                        "la ausencia nunca puede aumentar la luz"
                    );
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------------------
// Formas F6
// ---------------------------------------------------------------------------------------

#[test]
fn partial_cells_emit_from_their_pieces_and_erasures_are_air() {
    let height = 32usize;
    let mut edits = BoxelEdits::default();
    // Pieza parcial de 4×4×4 en la celda (16,16,16): la celda es opaca entera, pero emite.
    edits
        .place(
            [16 * 16, 16 * 16, 16 * 16],
            &Shape::rectangular([4, 4, 4]).expect("pieza"),
            LAMP,
            |_| Some(AIR),
        )
        .expect("colocación");
    let source = source_with_edits([0, 0], height, |_, _, _| AIR, &edits);
    let light = propagate(&source, &table()).expect("propagación con F6");
    assert_eq!(
        block(&light, 16, 16, 16),
        15,
        "la celda parcial emite su nivel"
    );
    assert_eq!(block(&light, 17, 16, 16), 14, "sale a la celda de al lado");
    assert_eq!(block(&light, 16, 17, 16), 14);
    assert_matches_oracle(&source, &LAMP_ENTRIES);

    // Borrar la pieza deja la celda como aire explícito: sin emisión y sin bloqueo.
    let mut erased = edits.clone();
    erased
        .erase(
            [16 * 16, 16 * 16, 16 * 16],
            &Shape::rectangular([4, 4, 4]).expect("pieza"),
            |_| Some(AIR),
        )
        .expect("borrado");
    let source = source_with_edits([0, 0], height, |_, _, _| AIR, &erased);
    let light = propagate(&source, &table()).expect("propagación tras borrar");
    for sy in 0..(height / SEC) {
        for ly in 0..SEC {
            for z in 0..SEC {
                for x in 0..SEC {
                    assert_eq!(block(&light, x, sy * SEC + ly, z), 0);
                }
            }
        }
    }
}

/// Origen en unidades de 1/16 de una celda de bloque.
fn cell_origin(cell: [i32; 3]) -> [i64; 3] {
    std::array::from_fn(|axis| i64::from(cell[axis]) * 16)
}

fn place_in_cell(
    edits: &mut BoxelEdits,
    cell: [i32; 3],
    offset: [i64; 3],
    size: [u8; 3],
    block: BlockId,
) {
    let origin = cell_origin(cell);
    edits
        .place(
            [
                origin[0] + offset[0],
                origin[1] + offset[1],
                origin[2] + offset[2],
            ],
            &Shape::rectangular(size).expect("forma"),
            block,
            |_| Some(AIR),
        )
        .expect("colocación");
}

fn erase_in_cell(edits: &mut BoxelEdits, cell: [i32; 3], offset: [i64; 3], size: [u8; 3]) {
    let origin = cell_origin(cell);
    edits
        .erase(
            [
                origin[0] + offset[0],
                origin[1] + offset[1],
                origin[2] + offset[2],
            ],
            &Shape::rectangular(size).expect("forma"),
            |_| Some(AIR),
        )
        .expect("borrado");
}

/// Seis piezas que sellan por completo una cavidad central de 12×8×12 unidades, la misma
/// geometría que reproduce la revisión: suelo y techo completos, cuatro paredes laterales.
const CAVITY: [([i64; 3], [u8; 3]); 6] = [
    ([0, 0, 0], [16, 4, 16]),
    ([0, 12, 0], [16, 4, 16]),
    ([0, 4, 0], [2, 8, 16]),
    ([14, 4, 0], [2, 8, 16]),
    ([2, 4, 0], [12, 8, 2]),
    ([2, 4, 14], [12, 8, 2]),
];

fn seal_cell(edits: &mut BoxelEdits, cell: [i32; 3]) {
    for (offset, size) in CAVITY {
        place_in_cell(edits, cell, offset, size, STONE);
    }
}

/// Las seis celdas vecinas de una celda, en orden `[-X, +X, -Y, +Y, -Z, +Z]`.
fn boundary_cells(cell: [i32; 3]) -> [[i32; 3]; 6] {
    [
        [cell[0] - 1, cell[1], cell[2]],
        [cell[0] + 1, cell[1], cell[2]],
        [cell[0], cell[1] - 1, cell[2]],
        [cell[0], cell[1] + 1, cell[2]],
        [cell[0], cell[1], cell[2] - 1],
        [cell[0], cell[1], cell[2] + 1],
    ]
}

fn boundary_levels(light: &SkyColumnLight, cell: [i32; 3]) -> [u8; 6] {
    boundary_cells(cell).map(|point| {
        block(
            light,
            point[0] as usize,
            point[1] as usize,
            point[2] as usize,
        )
    })
}

#[test]
fn a_source_inside_solid_rock_does_not_turn_other_solids_into_conductors() {
    let height = 32usize;
    // Roca maciza en x 12..=20 (todo y, todo z) con la lámpara dentro en x=16.
    let fill = |x: i32, y: i32, z: i32| {
        if (12..=20).contains(&x) {
            if x == 16 && y == 16 && z == 16 {
                LAMP
            } else {
                STONE
            }
        } else {
            AIR
        }
    };
    let source = source_from_fill([0, 0], height, fill);
    let light = propagate(&source, &table()).expect("propagación");
    assert_eq!(block(&light, 16, 16, 16), 15, "la fuente está dentro");
    assert_eq!(
        block(&light, 11, 16, 16),
        0,
        "el aire exterior no recibe luz"
    );
    assert_eq!(block(&light, 21, 16, 16), 0);
    assert_matches_oracle(&source, &LAMP_ENTRIES);
}

/// Regresión de la revisión: la celda gruesa F6 no puede considerar que una pieza
/// emisora sale por una cara si otras piezas de la MISMA celda la encierran. El control
/// sin envolvente debe seguir iluminando la vecina inmediata.
#[test]
fn f6_emitter_sealed_by_pieces_of_its_own_cell_does_not_light_the_boundary() {
    let height = 32usize;
    let cell = [4, 4, 4];

    let mut edits = BoxelEdits::default();
    place_in_cell(&mut edits, cell, [6, 6, 6], [2, 2, 2], LAMP);
    let bare = source_with_edits([0, 0], height, |_, _, _| AIR, &edits);
    let bare_light = propagate(&bare, &table()).expect("control aislado");
    assert_eq!(
        boundary_levels(&bare_light, cell),
        [14; 6],
        "una pieza aislada sin envolvente sí ilumina sus seis vecinas inmediatas"
    );
    assert_matches_oracle(&bare, &LAMP_ENTRIES);

    seal_cell(&mut edits, cell);
    let sealed = source_with_edits([0, 0], height, |_, _, _| AIR, &edits);
    let sealed_light = propagate(&sealed, &table()).expect("fuente encerrada");
    assert_eq!(
        block(&sealed_light, 4, 4, 4),
        15,
        "la celda emisora conserva el nivel máximo en su propio nibble"
    );
    assert_eq!(
        boundary_levels(&sealed_light, cell),
        [0; 6],
        "una fuente totalmente encerrada por piezas de su misma celda no sale por ninguna cara"
    );
    assert_matches_oracle(&sealed, &LAMP_ENTRIES);
}

/// La exposición por cara no se salta el filtro del material de destino: agua y hojas
/// siguen costando 1 extra al entrar desde una celda F6.
#[test]
fn f6_partial_emitter_keeps_the_destination_filter() {
    let height = 32usize;
    let cell = [4, 4, 4];
    let mut edits = BoxelEdits::default();
    place_in_cell(&mut edits, cell, [6, 6, 6], [2, 2, 2], LAMP);
    let source = source_with_edits(
        [0, 0],
        height,
        |x, y, z| {
            if [x, y, z] == [5, 4, 4] {
                WATER
            } else if [x, y, z] == [3, 4, 4] {
                LEAVES
            } else {
                AIR
            }
        },
        &edits,
    );
    let light = propagate(&source, &table()).expect("filtros junto a F6");
    assert_eq!(block(&light, 5, 4, 4), 13, "agua: 1 paso + 1 filtro");
    assert_eq!(block(&light, 3, 4, 4), 13, "hojas: 1 paso + 1 filtro");
    assert_eq!(block(&light, 4, 5, 4), 14, "aire: solo el paso");
    assert_matches_oracle(&source, &LAMP_ENTRIES);
}

/// Una pared interior que cubre solo la cara +X no apaga la celda entera: las otras
/// cinco caras siguen emitiendo y la luz rodea por fuera hasta la vecina +X (nivel 12,
/// no 14). Rodeo legítimo, no atravesar la pared.
#[test]
fn f6_emitter_wall_blocks_only_its_face_and_light_goes_around_outside() {
    let height = 32usize;
    let cell = [4, 4, 4];
    let mut edits = BoxelEdits::default();
    place_in_cell(&mut edits, cell, [6, 6, 6], [2, 2, 2], LAMP);
    place_in_cell(&mut edits, cell, [14, 0, 0], [2, 16, 16], STONE);

    let source = source_with_edits([0, 0], height, |_, _, _| AIR, &edits);
    let light = propagate(&source, &table()).expect("pared interior");
    assert_eq!(
        boundary_levels(&light, cell),
        [14, 12, 14, 14, 14, 14],
        "la pared tapa la salida directa +X; la luz llega a esa vecina rodeando por fuera"
    );
    assert_matches_oracle(&source, &LAMP_ENTRIES);
}

/// Fuente fuerte escondida y fuente débil visible en la misma celda: el máximo global no
/// puede salir por la cara de la fuente fuerte porque esa fuente no tiene acceso a ella.
/// Una cavidad sellada con un solo hueco en la cara +Y: la celda emite solo por esa
/// cara, y las demás vecinas se iluminan rodeando por el aire exterior (no atravesando).
#[test]
fn f6_emitter_with_one_gap_emits_only_through_the_gap() {
    let height = 32usize;
    let cell = [4, 4, 4];
    let mut edits = BoxelEdits::default();
    place_in_cell(&mut edits, cell, [6, 6, 6], [2, 2, 2], LAMP);
    seal_cell(&mut edits, cell);
    // Hacer un hueco de 4×4 unidades en el techo de la cavidad (cara +Y).
    erase_in_cell(&mut edits, cell, [6, 12, 6], [4, 4, 4]);

    let source = source_with_edits([0, 0], height, |_, _, _| AIR, &edits);
    let light = propagate(&source, &table()).expect("cavidad con un hueco");
    assert_eq!(
        boundary_levels(&light, cell),
        [12, 12, 10, 14, 12, 12],
        "solo +Y recibe el chorro directo; el resto rodea por fuera alrededor de la celda"
    );
    assert_matches_oracle(&source, &LAMP_ENTRIES);
}

#[test]
fn hidden_strong_emitter_does_not_leak_through_a_visible_weak_emitter() {
    let height = 32usize;
    let cell = [4, 4, 4];
    let mut edits = BoxelEdits::default();
    place_in_cell(&mut edits, cell, [6, 6, 6], [2, 2, 2], LAMP);
    seal_cell(&mut edits, cell);
    // La pieza débil ocupa un hueco de la pared +X: es la única salida de la celda.
    erase_in_cell(&mut edits, cell, [14, 6, 6], [2, 2, 2]);
    place_in_cell(&mut edits, cell, [14, 6, 6], [2, 2, 2], WOOD);
    let parts = edits.cell(cell).expect("celda editada");
    assert_eq!(
        parts.at([3, 3, 3]),
        LAMP,
        "la fuerte sigue dentro de la cavidad"
    );
    assert_eq!(parts.at([7, 3, 3]), WOOD, "la débil está en la cara +X");

    let entries: [(BlockId, u8); 2] = [(LAMP, 15), (WOOD, 10)];
    let two = EmissionTable::new(entries).expect("tabla de dos emisores");
    let source = source_with_edits([0, 0], height, |_, _, _| AIR, &edits);
    let light = propagate(&source, &two).expect("fuerte escondida + débil visible");
    assert_eq!(
        block(&light, 4, 4, 4),
        15,
        "la celda conserva el máximo de sus piezas"
    );
    assert_eq!(
        boundary_levels(&light, cell),
        [5, 9, 7, 7, 7, 7],
        "solo la débil sale por +X; la fuerte no se filtra por caras que no alcanza"
    );
    assert_matches_oracle(&source, &entries);
}

/// Cambiar las piezas de la celda y retirarlas no deja luz residual: abrir, sellar y
/// volver a abrir la misma celda devuelve exactamente el campo abierto.
#[test]
fn sealing_and_unsealing_emitter_pieces_inside_one_cell_is_reversible() {
    let height = 32usize;
    let cell = [4, 4, 4];
    let mut edits = BoxelEdits::default();
    place_in_cell(&mut edits, cell, [6, 6, 6], [2, 2, 2], LAMP);

    let open = source_with_edits([0, 0], height, |_, _, _| AIR, &edits);
    let open_light = propagate(&open, &table()).expect("celda abierta");
    assert_eq!(boundary_levels(&open_light, cell), [14; 6]);

    seal_cell(&mut edits, cell);
    let sealed = source_with_edits([0, 0], height, |_, _, _| AIR, &edits);
    let sealed_light = propagate(&sealed, &table()).expect("celda sellada");
    assert_eq!(boundary_levels(&sealed_light, cell), [0; 6]);

    for (offset, size) in CAVITY {
        erase_in_cell(&mut edits, cell, offset, size);
    }
    let reopened = source_with_edits([0, 0], height, |_, _, _| AIR, &edits);
    let reopened_light = propagate(&reopened, &table()).expect("celda reabierta");
    assert_eq!(
        boundary_levels(&reopened_light, cell),
        [14; 6],
        "retirar las piezas vuelve al campo abierto sin luz fantasma"
    );
    assert_matches_oracle(&reopened, &LAMP_ENTRIES);
}

/// Caso inverso: una celda F6 sellada que solo recibe (sin emisor propio) sigue opaca a
/// una fuente exterior; no se ilumina su interior por ser una celda parcial.
#[test]
fn sealed_f6_receiver_cell_stays_opaque_to_an_outside_source() {
    let height = 32usize;
    let sealed_cell = [4, 4, 4];
    let source_cell = [10, 4, 4];
    let mut edits = BoxelEdits::default();
    seal_cell(&mut edits, sealed_cell);
    place_in_cell(&mut edits, source_cell, [6, 6, 6], [2, 2, 2], LAMP);

    let source = source_with_edits([0, 0], height, |_, _, _| AIR, &edits);
    let light = propagate(&source, &table()).expect("fuente exterior");
    assert_eq!(
        block(&light, 4, 4, 4),
        0,
        "una celda F6 sin emisor es opaca para la luz que llega de fuera"
    );
    assert!(
        block(&light, 10, 4, 4) == 15,
        "la fuente exterior conserva su propio nivel"
    );
    assert!(
        block(&light, 6, 4, 4) > 0,
        "el aire exterior entre las dos celdas sí recibe luz"
    );
    assert_matches_oracle(&source, &LAMP_ENTRIES);
}

// ---------------------------------------------------------------------------------------
// Estructura del payload, canales y determinismo
// ---------------------------------------------------------------------------------------

#[test]
fn block_is_written_in_the_high_nibble_and_never_erases_sky() {
    let height = 32usize;
    // Pozo abierto al cielo en el centro, fuente en el fondo: conviven cielo y bloque.
    let fill = |x: i32, y: i32, z: i32| {
        if y >= 20 {
            AIR
        } else if x == 16 && y == 2 && z == 16 {
            LAMP
        } else if x == 16 && z == 16 {
            AIR
        } else {
            STONE
        }
    };
    let source = source_from_fill([0, 0], height, fill);
    let sky = propagate_sky(&source).expect("cielo");
    let light = propagate(&source, &table()).expect("cielo + bloque");
    assert!(light.stats.direct_cells > 0);
    assert!(light.block_stats.is_some_and(|stats| stats.emitters == 1));

    for (sky_section, merged) in sky.sections.iter().zip(light.sections.iter()) {
        for y in 0..SEC {
            for z in 0..SEC {
                for x in 0..SEC {
                    let before = sky_section.get(x, y, z).expect("celda");
                    let after = merged.get(x, y, z).expect("celda");
                    assert_eq!(after.sky(), before.sky(), "el canal de cielo no se toca");
                    assert!(after.block() <= 15);
                }
            }
        }
    }
    // El fondo del pozo tiene cielo 15 y bloque 14 (1 paso desde la lámpara).
    let cell = light.sections[0].get(16, 3, 16).expect("celda");
    assert_eq!(cell.sky(), 15);
    assert_eq!(cell.block(), 14);
    assert_eq!(
        LightCell::new(15, 14).expect("celda válida"),
        cell,
        "los dos canales caben en el mismo byte"
    );

    // Determinismo: misma entrada, misma salida.
    let again = propagate(&source, &table()).expect("segunda propagación");
    assert_eq!(light.sections, again.sections);
    assert_eq!(light.block_stats, again.block_stats);
}

#[test]
fn merging_block_never_overwrites_the_sky_nibble() {
    let mut section =
        LightSection::from_bytes(&[0x0F; crate::light::LIGHT_BYTES]).expect("payload");
    let mut block = LightSection::dark();
    block
        .set(0, 0, 0, LightCell::new(0, 9).expect("celda"))
        .expect("set");
    // Un payload hostil con bits de cielo en el nibble bajo no debe pisar sky.
    let hostile = LightSection::from_bytes(&[0xFF; crate::light::LIGHT_BYTES]).expect("payload");
    section.merge_block_from(&block);
    assert_eq!(
        section.get(0, 0, 0).expect("celda"),
        LightCell::new(15, 9).expect("celda")
    );
    assert_eq!(
        section.get(1, 0, 0).expect("celda"),
        LightCell::new(15, 0).expect("celda")
    );
    section.merge_block_from(&hostile);
    assert_eq!(
        section.get(1, 0, 0).expect("celda").sky(),
        15,
        "sky intacto"
    );
    section.merge_block_from(&block);
    assert_eq!(
        section.get(0, 0, 0).expect("celda").block(),
        9,
        "idempotente"
    );
}
