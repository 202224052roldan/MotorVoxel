//! Pruebas de la ruta aditiva de AO (F7-P3).
//!
//! Los oráculos de superficie y oclusión son independientes del mesher: expanden la escena
//! a microcubos explícitos y aplican la tabla de las ocho combinaciones escrita a mano. No
//! reutilizan `quad_ao` ni `corner_ao` para calcular lo esperado.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use super::*;
use vx_core::boxels::{BoxelEdits, Shape, ShapeSection};
use vx_core::gen::{generate_section, WorldKind};
use vx_core::mesh_input::Neighbors;
use vx_core::tex::{foliage as tile, TileMap};
use vx_core::{GRASS, STONE, WATER, WOOD};

/// Todos los desplazamientos de la vecindad completa (centro incluido).
fn all_offsets() -> Vec<[i8; 3]> {
    let mut offsets = Vec::with_capacity(SLOTS);
    for x in -1..=1 {
        for y in -1..=1 {
            for z in -1..=1 {
                offsets.push([x, y, z]);
            }
        }
    }
    offsets
}

fn build_sections(
    center: [i32; 3],
    base: &BTreeMap<[i32; 3], BlockId>,
) -> BTreeMap<[i8; 3], Section> {
    let mut sections = BTreeMap::new();
    for offset in all_offsets() {
        let key = [
            center[0] + i32::from(offset[0]),
            center[1] + i32::from(offset[1]),
            center[2] + i32::from(offset[2]),
        ];
        let mut raw = vec![AIR; SEC_VOLUME];
        for (&cell, &block) in base {
            if cell[0].div_euclid(SEC as i32) == key[0]
                && cell[1].div_euclid(SEC as i32) == key[1]
                && cell[2].div_euclid(SEC as i32) == key[2]
            {
                let local = [
                    cell[0].rem_euclid(SEC as i32) as usize,
                    cell[1].rem_euclid(SEC as i32) as usize,
                    cell[2].rem_euclid(SEC as i32) as usize,
                ];
                raw[vx_core::idx(local[0], local[1], local[2])] = block;
            }
        }
        sections.insert(offset, Section::from_raw(&raw));
    }
    sections
}

/// Escena de prueba: bloques base y ediciones F6 en las 27 secciones de un centro.
struct Fixture {
    center: [i32; 3],
    base: BTreeMap<[i32; 3], BlockId>,
    edits: BoxelEdits,
    sections: BTreeMap<[i8; 3], Section>,
}

impl Fixture {
    fn new(center: [i32; 3], base: BTreeMap<[i32; 3], BlockId>, edits: BoxelEdits) -> Self {
        let sections = build_sections(center, &base);
        Self {
            center,
            base,
            edits,
            sections,
        }
    }

    fn section(&self, offset: [i8; 3]) -> &Section {
        &self.sections[&offset]
    }

    fn padded(&self) -> Padded {
        Padded::new(
            self.section([0, 0, 0]),
            &Neighbors {
                neg_x: Some(self.section([-1, 0, 0])),
                pos_x: Some(self.section([1, 0, 0])),
                neg_y: Some(self.section([0, -1, 0])),
                pos_y: Some(self.section([0, 1, 0])),
                neg_z: Some(self.section([0, 0, -1])),
                pos_z: Some(self.section([0, 0, 1])),
            },
        )
    }

    fn halo_excluding(&self, skipped: &[[i8; 3]]) -> AoHalo<'_> {
        let mut halo = AoHalo::new();
        for offset in all_offsets() {
            if offset.iter().filter(|&&value| value != 0).count() < 2 || skipped.contains(&offset) {
                continue;
            }
            halo.set_diagonal_section(offset, self.section(offset))
                .unwrap();
        }
        for offset in all_offsets() {
            let key = [
                self.center[0] + i32::from(offset[0]),
                self.center[1] + i32::from(offset[1]),
                self.center[2] + i32::from(offset[2]),
            ];
            if let Some(snapshot) = self.edits.snapshot(key) {
                halo.set_shape(offset, snapshot).unwrap();
            }
        }
        halo
    }

    fn mesh_with(&self, skipped: &[[i8; 3]]) -> AoMesh {
        let padded = self.padded();
        let halo = self.halo_excluding(skipped);
        mesh_ao(&padded, self.center, &halo)
    }

    fn mesh(&self) -> AoMesh {
        self.mesh_with(&[])
    }

    /// Microcubos sólidos de la escena, en coordenadas absolutas de 1/8.
    fn micro_world(&self) -> BTreeMap<[i32; 3], BlockId> {
        let mut edited = BTreeSet::new();
        let mut micro = BTreeMap::new();
        for offset in all_offsets() {
            let key = [
                self.center[0] + i32::from(offset[0]),
                self.center[1] + i32::from(offset[1]),
                self.center[2] + i32::from(offset[2]),
            ];
            let Some(snapshot) = self.edits.snapshot(key) else {
                continue;
            };
            for (local, parts) in snapshot.cells() {
                let cell = [
                    key[0] * SEC as i32 + i32::from(local[0]),
                    key[1] * SEC as i32 + i32::from(local[1]),
                    key[2] * SEC as i32 + i32::from(local[2]),
                ];
                edited.insert(cell);
                for piece in parts.pieces() {
                    let lo = piece.bounds.min().map(|value| i32::from(value / 2));
                    let hi = piece.bounds.max().map(|value| i32::from(value / 2));
                    for my in lo[1]..hi[1] {
                        for mz in lo[2]..hi[2] {
                            for mx in lo[0]..hi[0] {
                                micro.insert(
                                    [cell[0] * 8 + mx, cell[1] * 8 + my, cell[2] * 8 + mz],
                                    piece.block,
                                );
                            }
                        }
                    }
                }
            }
        }
        for (&cell, &block) in &self.base {
            if edited.contains(&cell) || !is_solid(block) {
                continue;
            }
            for my in 0..8 {
                for mz in 0..8 {
                    for mx in 0..8 {
                        micro.insert(
                            [cell[0] * 8 + mx, cell[1] * 8 + my, cell[2] * 8 + mz],
                            block,
                        );
                    }
                }
            }
        }
        micro
    }
}

/// Ejes (u, v) reimplementados en el test, sin llamar al helper vigilado.
fn test_tangent_axes(dir: u8) -> (usize, usize) {
    match dir / 2 {
        0 => (2, 1),
        1 => (0, 2),
        _ => (0, 1),
    }
}

/// Patrón de esquinas reimplementado en el test.
fn test_corner_pattern(dir: u8) -> [(i32, i32); 4] {
    match dir {
        0 | 2 | 5 => [(-1, -1), (1, -1), (1, 1), (-1, 1)],
        _ => [(-1, -1), (-1, 1), (1, 1), (1, -1)],
    }
}

/// Tabla de las ocho combinaciones, escrita a mano (sin derivar del helper).
fn oracle_ao(side1: bool, side2: bool, corner: bool) -> u8 {
    match (side1, side2, corner) {
        (true, true, _) => 0,
        (false, false, false) => 3,
        (false, false, true) => 2,
        (true, false, false) => 2,
        (false, true, false) => 2,
        (true, false, true) => 1,
        (false, true, true) => 1,
    }
}

/// AO esperado de una celda unidad de cara, calculado sobre los microcubos explícitos.
fn oracle_cell_ao(
    micro: &BTreeMap<[i32; 3], BlockId>,
    dir: u8,
    cell_min: [i32; 3],
    unit: i32,
) -> [u8; 4] {
    let normal = (dir / 2) as usize;
    let positive = dir.is_multiple_of(2);
    let (u_axis, v_axis) = test_tangent_axes(dir);
    let face_normal = cell_min[normal] + if positive { unit } else { 0 };
    let outside = if positive {
        face_normal
    } else {
        face_normal - 1
    };
    let mut result = [0u8; 4];
    for (index, (du, dv)) in test_corner_pattern(dir).into_iter().enumerate() {
        let cu = cell_min[u_axis] + if du < 0 { 0 } else { unit - 1 };
        let cv = cell_min[v_axis] + if dv < 0 { 0 } else { unit - 1 };
        let mut side1 = cell_min;
        side1[normal] = outside;
        side1[u_axis] = cu + du;
        side1[v_axis] = cv;
        let mut side2 = cell_min;
        side2[normal] = outside;
        side2[u_axis] = cu;
        side2[v_axis] = cv + dv;
        let mut diagonal = cell_min;
        diagonal[normal] = outside;
        diagonal[u_axis] = cu + du;
        diagonal[v_axis] = cv + dv;
        result[index] = oracle_ao(
            micro.contains_key(&side1),
            micro.contains_key(&side2),
            micro.contains_key(&diagonal),
        );
    }
    result
}

/// Caras unitarias (dir, plano en microcubos, material) que produce el mesh AO.
fn mesh_faces(mesh: &AoMesh, center: [i32; 3]) -> BTreeSet<(u8, [i32; 3], BlockId)> {
    let mut faces = BTreeSet::new();
    let shift = [center[0] * 256, center[1] * 256, center[2] * 256];
    for quad in &mesh.coarse {
        let normal = (quad.dir / 2) as usize;
        let positive = quad.dir.is_multiple_of(2);
        let (u_axis, v_axis) = test_tangent_axes(quad.dir);
        for a in 0..quad.size[0] {
            for b in 0..quad.size[1] {
                for mu in 0..8 {
                    for mv in 0..8 {
                        let mut position = [0i32; 3];
                        position[normal] =
                            (i32::from(quad.plane[normal]) + if positive { 1 } else { 0 }) * 8;
                        position[u_axis] = (i32::from(quad.plane[u_axis]) + i32::from(a)) * 8 + mu;
                        position[v_axis] = (i32::from(quad.plane[v_axis]) + i32::from(b)) * 8 + mv;
                        faces.insert((
                            quad.dir,
                            [
                                position[0] + shift[0],
                                position[1] + shift[1],
                                position[2] + shift[2],
                            ],
                            quad.block,
                        ));
                    }
                }
            }
        }
    }
    for quad in &mesh.fine {
        let normal = (quad.dir / 2) as usize;
        let (u_axis, v_axis) = test_tangent_axes(quad.dir);
        for a in 0..quad.size[0] {
            for b in 0..quad.size[1] {
                let mut position = [
                    i32::from(quad.plane[0]),
                    i32::from(quad.plane[1]),
                    i32::from(quad.plane[2]),
                ];
                position[u_axis] += i32::from(a);
                position[v_axis] += i32::from(b);
                let _ = normal;
                faces.insert((
                    quad.dir,
                    [
                        position[0] + shift[0],
                        position[1] + shift[1],
                        position[2] + shift[2],
                    ],
                    quad.block,
                ));
            }
        }
    }
    faces
}

/// Caras unitarias esperadas a partir de los microcubos explícitos.
fn oracle_faces(
    micro: &BTreeMap<[i32; 3], BlockId>,
    center: [i32; 3],
) -> BTreeSet<(u8, [i32; 3], BlockId)> {
    let mut faces = BTreeSet::new();
    for (&position, &block) in micro {
        if position.map(|value| value.div_euclid(256)) != center {
            continue;
        }
        for dir in 0..6u8 {
            let (dx, dy, dz) = crate::dir_offset(dir);
            let neighbor = [position[0] + dx, position[1] + dy, position[2] + dz];
            if micro.contains_key(&neighbor) {
                continue;
            }
            let mut plane = position;
            if dir.is_multiple_of(2) {
                plane[dir as usize / 2] += 1;
            }
            faces.insert((dir, plane, block));
        }
    }
    faces
}

fn assert_quad_ao(quad: &AoQuad, unit: i32, micro: &BTreeMap<[i32; 3], BlockId>) {
    let normal = (quad.dir / 2) as usize;
    let positive = quad.dir.is_multiple_of(2);
    let (u_axis, v_axis) = test_tangent_axes(quad.dir);
    for a in 0..quad.size[0] {
        for b in 0..quad.size[1] {
            let mut cell_min = if unit == 8 {
                [
                    i32::from(quad.plane[0]) * 8,
                    i32::from(quad.plane[1]) * 8,
                    i32::from(quad.plane[2]) * 8,
                ]
            } else {
                [
                    i32::from(quad.plane[0]),
                    i32::from(quad.plane[1]),
                    i32::from(quad.plane[2]),
                ]
            };
            if unit == 1 {
                cell_min[normal] -= if positive { 1 } else { 0 };
            }
            cell_min[u_axis] += i32::from(a) * unit;
            cell_min[v_axis] += i32::from(b) * unit;
            let expected = oracle_cell_ao(micro, quad.dir, cell_min, unit);
            assert_eq!(
                expected, quad.ao,
                "quad {quad:?} no conserva las muestras de la celda {cell_min:?}"
            );
        }
    }
}

fn check_winding(mesh: &AoMesh, buffers: &AoMeshBuffers) {
    let mut quad = 0usize;
    for list in [&mesh.coarse, &mesh.fine] {
        for face in list {
            for index in buffers.indices[quad * 6..quad * 6 + 6].chunks(3) {
                let positions: Vec<[i32; 3]> = index
                    .iter()
                    .map(|&i| {
                        let vertex = buffers.verts[i as usize];
                        [
                            i32::from(vertex.pos[0] & !POSITION_FLAG),
                            i32::from(vertex.pos[1]),
                            i32::from(vertex.pos[2]),
                        ]
                    })
                    .collect();
                let u = [
                    positions[1][0] - positions[0][0],
                    positions[1][1] - positions[0][1],
                    positions[1][2] - positions[0][2],
                ];
                let v = [
                    positions[2][0] - positions[0][0],
                    positions[2][1] - positions[0][1],
                    positions[2][2] - positions[0][2],
                ];
                let cross = [
                    u[1] * v[2] - u[2] * v[1],
                    u[2] * v[0] - u[0] * v[2],
                    u[0] * v[1] - u[1] * v[0],
                ];
                let (dx, dy, dz) = crate::dir_offset(face.dir);
                let dot = cross[0] * dx + cross[1] * dy + cross[2] * dz;
                assert!(
                    dot < 0,
                    "triángulo invertido en el quad {quad} dir {} pos {:?} cross {cross:?}",
                    face.dir,
                    positions
                );
            }
            quad += 1;
        }
    }
}

fn check_mesh(fixture: &Fixture) -> AoMesh {
    let mesh = fixture.mesh();
    let micro = fixture.micro_world();
    assert_eq!(
        mesh_faces(&mesh, fixture.center),
        oracle_faces(&micro, fixture.center),
        "la superficie de la ruta AO no coincide con el oráculo de microcubos"
    );
    for quad in &mesh.coarse {
        assert_quad_ao(quad, 8, &micro);
    }
    for quad in &mesh.fine {
        assert_quad_ao(quad, 1, &micro);
    }
    let map = TileMap::new();
    let buffers = mesh.build_buffers(&map).unwrap();
    assert_eq!(
        buffers.indices.len(),
        mesh.quad_count() * 6,
        "índices incompletos"
    );
    assert!(buffers
        .indices
        .iter()
        .all(|&index| (index as usize) < buffers.verts.len()));
    check_winding(&mesh, &buffers);
    mesh
}

fn check_ao_table_combination(side1: bool, side2: bool, corner: bool, expected: u8) {
    assert_eq!(
        corner_ao(side1, side2, corner),
        expected,
        "combinación ({side1},{side2},{corner})"
    );
    assert_eq!(oracle_ao(side1, side2, corner), expected);
}

#[test]
fn all_eight_occlusion_combinations_have_explicit_expected_values() {
    assert_eq!(AO_OPEN, 3);
    assert_eq!(AO_OCCLUDED, 0);
    check_ao_table_combination(false, false, false, 3);
    check_ao_table_combination(false, false, true, 2);
    check_ao_table_combination(false, true, false, 2);
    check_ao_table_combination(true, false, false, 2);
    check_ao_table_combination(false, true, true, 1);
    check_ao_table_combination(true, false, true, 1);
    check_ao_table_combination(true, true, false, 0);
    check_ao_table_combination(true, true, true, 0);
    assert_eq!(corner_ao(true, false, false), corner_ao(false, true, false));
}

#[test]
fn six_faces_expand_with_explicit_vertex_order_and_outward_winding() {
    let block = [10, 10, 10];
    let fixture = Fixture::new(
        [0, 0, 0],
        BTreeMap::from([(block, STONE)]),
        BoxelEdits::default(),
    );
    let mesh = check_mesh(&fixture);
    assert_eq!(mesh.coarse.len(), 6, "un cubo aislado tiene seis caras");
    assert!(mesh.fine.is_empty());
    assert!(mesh.plants.is_empty());
    let expected: [([[u16; 3]; 4], u8); 6] = [
        ([[11, 10, 10], [11, 10, 11], [11, 11, 11], [11, 11, 10]], 0),
        ([[10, 10, 10], [10, 11, 10], [10, 11, 11], [10, 10, 11]], 1),
        ([[10, 11, 10], [11, 11, 10], [11, 11, 11], [10, 11, 11]], 2),
        ([[10, 10, 10], [10, 10, 11], [11, 10, 11], [11, 10, 10]], 3),
        ([[10, 10, 11], [10, 11, 11], [11, 11, 11], [11, 10, 11]], 4),
        ([[10, 10, 10], [11, 10, 10], [11, 11, 10], [10, 11, 10]], 5),
    ];
    let map = TileMap::new();
    let buffers = mesh.build_buffers(&map).unwrap();
    assert_eq!(buffers.verts.len(), 24);
    for (dir, (corners, expected_dir)) in expected.iter().enumerate() {
        assert_eq!(dir as u8, *expected_dir);
        let quad = mesh
            .coarse
            .iter()
            .position(|quad| quad.dir == *expected_dir)
            .expect("cara presente");
        let base = quad * 4;
        for (corner, expected_corner) in corners.iter().enumerate() {
            let vertex = buffers.verts[base + corner];
            assert_eq!(vertex.pos, *expected_corner, "dir {dir} esquina {corner}");
            assert_eq!(vertex.normal, *expected_dir);
            assert_eq!(
                vertex.layer,
                map.try_layer(STONE, *expected_dir).unwrap(),
                "capa de la cara {expected_dir}"
            );
            assert_eq!(vertex.ao, AO_OPEN);
            assert_eq!(
                vertex.pos[0] & POSITION_FLAG,
                0,
                "la ruta gruesa no marca F6"
            );
        }
    }
    // Las posiciones de cada cara coinciden con las del builder legacy (como conjunto).
    let padded = fixture.padded();
    let legacy_quads = crate::mesh_greedy(&padded);
    let legacy = crate::build_buffers_textured(&legacy_quads, &map).unwrap();
    for (dir, (corners, _)) in expected.iter().enumerate() {
        let mut ours: Vec<[u16; 3]> = corners.to_vec();
        let mut legacy_face: Vec<[u16; 3]> = legacy
            .verts
            .chunks_exact(4)
            .zip(&legacy_quads)
            .filter(|(_, quad)| u32::from(quad.dir) == dir as u32)
            .flat_map(|(vertices, _)| vertices.iter().map(|vertex| vertex.0))
            .collect();
        ours.sort_unstable();
        legacy_face.sort_unstable();
        assert_eq!(ours, legacy_face, "caras legacy de dir {dir}");
    }
}

#[test]
fn asymmetric_ao_flips_the_diagonal_without_inverting_triangles() {
    // Cara superior de un bloque con oclusores que dan AO [3,2,1,3]: la diagonal 1-3
    // conecta las esquinas más iluminadas y no arrastra la esquina oscura.
    let base = BTreeMap::from([([5, 5, 5], STONE), ([6, 6, 5], STONE), ([6, 6, 6], STONE)]);
    let fixture = Fixture::new([0, 0, 0], base, BoxelEdits::default());
    let mesh = check_mesh(&fixture);
    let quad = mesh
        .coarse
        .iter()
        .find(|quad| quad.dir == 2 && quad.plane == [5, 5, 5])
        .expect("cara superior del bloque");
    assert_eq!(
        quad.ao,
        [3, 2, 1, 3],
        "la tabla de esquinas debe salir de la ocupación real"
    );
    let buffers = mesh.build_buffers(&TileMap::new()).unwrap();
    let index = mesh
        .coarse
        .iter()
        .position(|candidate| candidate == quad)
        .unwrap();
    let base = index as u32 * 4;
    let relative: Vec<u32> = buffers.indices[index * 6..index * 6 + 6]
        .iter()
        .map(|&value| value - base)
        .collect();
    assert_eq!(
        relative,
        [0, 1, 3, 1, 2, 3],
        "con AO[1]+AO[3] > AO[0]+AO[2] se elige la diagonal 1-3"
    );
    for triangle in buffers.indices[index * 6..index * 6 + 6].chunks(3) {
        let p: Vec<[i32; 3]> = triangle
            .iter()
            .map(|&vertex| {
                let vertex = buffers.verts[vertex as usize];
                [
                    i32::from(vertex.pos[0]),
                    i32::from(vertex.pos[1]),
                    i32::from(vertex.pos[2]),
                ]
            })
            .collect();
        let a = [p[1][0] - p[0][0], p[1][1] - p[0][1], p[1][2] - p[0][2]];
        let b = [p[2][0] - p[0][0], p[2][1] - p[0][1], p[2][2] - p[0][2]];
        let cross = [
            a[1] * b[2] - a[2] * b[1],
            a[2] * b[0] - a[0] * b[2],
            a[0] * b[1] - a[1] * b[0],
        ];
        assert!(cross[1] < 0, "triángulo invertido");
    }
}

#[test]
fn section_border_face_edge_and_corner_match_the_interior_scene() {
    // (nombre, objetivo, oclusor, dir, desplazamiento, AO explícito)
    type BorderCase = (&'static str, [i32; 3], [i32; 3], u8, [i32; 3], [u8; 4]);
    let cases: [BorderCase; 3] = [
        ("cara", [31, 5, 5], [32, 6, 5], 2, [-16, 0, 0], [3, 2, 2, 3]),
        (
            "arista",
            [31, 5, 31],
            [32, 6, 32],
            2,
            [-16, 0, -16],
            [3, 3, 2, 3],
        ),
        (
            "esquina",
            [31, 0, 31],
            [32, -1, 32],
            3,
            [-16, 16, -16],
            [3, 3, 2, 3],
        ),
    ];
    for (name, target, other, dir, shift, expected) in cases {
        let border = Fixture::new(
            [0, 0, 0],
            BTreeMap::from([(target, STONE), (other, STONE)]),
            BoxelEdits::default(),
        );
        let border_mesh = check_mesh(&border);
        let interior_target = [
            target[0] + shift[0],
            target[1] + shift[1],
            target[2] + shift[2],
        ];
        let interior_other = [
            other[0] + shift[0],
            other[1] + shift[1],
            other[2] + shift[2],
        ];
        let interior = Fixture::new(
            [0, 0, 0],
            BTreeMap::from([(interior_target, STONE), (interior_other, STONE)]),
            BoxelEdits::default(),
        );
        let interior_mesh = check_mesh(&interior);
        let border_quad = border_mesh
            .coarse
            .iter()
            .find(|quad| quad.dir == dir && quad.plane == target.map(|v| v as u16))
            .unwrap_or_else(|| panic!("{name}: cara de borde ausente"));
        let interior_quad = interior_mesh
            .coarse
            .iter()
            .find(|quad| quad.dir == dir && quad.plane == interior_target.map(|v| v as u16))
            .unwrap_or_else(|| panic!("{name}: cara interior ausente"));
        assert_eq!(border_quad.ao, expected, "{name}: AO de borde");
        assert_eq!(
            interior_quad.ao, expected,
            "{name}: la misma escena en el interior debe dar el mismo AO"
        );
        assert_eq!(border_quad.ao, interior_quad.ao, "{name}");
    }
}

#[test]
fn absent_edge_neighbor_follows_the_documented_air_policy() {
    let target = [31, 5, 31];
    let other = [32, 6, 32];
    let fixture = Fixture::new(
        [0, 0, 0],
        BTreeMap::from([(target, STONE), (other, STONE)]),
        BoxelEdits::default(),
    );
    let padded = fixture.padded();
    let full = fixture.halo_excluding(&[]);
    let full_mesh = mesh_ao(&padded, fixture.center, &full);
    let full_quad = full_mesh
        .coarse
        .iter()
        .find(|quad| quad.dir == 2 && quad.plane == [31, 5, 31])
        .unwrap();
    assert_eq!(full_quad.ao, [3, 3, 2, 3]);
    let absent = fixture.halo_excluding(&[[1, 0, 1]]);
    assert_eq!(absent.absent_diagonals(), 1);
    let absent_mesh = mesh_ao(&padded, fixture.center, &absent);
    let absent_quad = absent_mesh
        .coarse
        .iter()
        .find(|quad| quad.dir == 2 && quad.plane == [31, 5, 31])
        .unwrap();
    assert_eq!(
        absent_quad.ao,
        [3, 3, 3, 3],
        "política provisional: el vecino ausente se trata como aire"
    );
}

#[test]
fn fine_ao_uses_shapes_from_edge_and_corner_neighbors() {
    // Arista +X,+Z: una pieza de 2×2×2 en la esquina de la celda vecina.
    let mut edits = BoxelEdits::default();
    place_shape(
        &mut edits,
        [32, 6, 32],
        [0, 0, 0],
        &Shape::rectangular([2, 2, 2]).unwrap(),
    );
    let border = Fixture::new([0, 0, 0], BTreeMap::from([([31, 5, 31], STONE)]), edits);
    let border_mesh = check_mesh(&border);
    let border_quad = border_mesh
        .coarse
        .iter()
        .find(|quad| quad.dir == 2 && quad.plane == [31, 5, 31])
        .expect("cara superior del borde");
    assert_eq!(border_quad.ao, [3, 3, 2, 3]);

    let mut interior_edits = BoxelEdits::default();
    place_shape(
        &mut interior_edits,
        [16, 6, 16],
        [0, 0, 0],
        &Shape::rectangular([2, 2, 2]).unwrap(),
    );
    let interior = Fixture::new(
        [0, 0, 0],
        BTreeMap::from([([15, 5, 15], STONE)]),
        interior_edits,
    );
    let interior_mesh = check_mesh(&interior);
    let interior_quad = interior_mesh
        .coarse
        .iter()
        .find(|quad| quad.dir == 2 && quad.plane == [15, 5, 15])
        .expect("cara superior interior");
    assert_eq!(interior_quad.ao, [3, 3, 2, 3]);
    assert_eq!(border_quad.ao, interior_quad.ao);

    // Esquina +X,−Y,+Z: la pieza toca la cara inferior del bloque de borde.
    let mut corner_edits = BoxelEdits::default();
    place_shape(
        &mut corner_edits,
        [32, -1, 32],
        [0, 14, 0],
        &Shape::rectangular([2, 2, 2]).unwrap(),
    );
    let corner = Fixture::new(
        [0, 0, 0],
        BTreeMap::from([([31, 0, 31], STONE)]),
        corner_edits,
    );
    let corner_mesh = check_mesh(&corner);
    let corner_quad = corner_mesh
        .coarse
        .iter()
        .find(|quad| quad.dir == 3 && quad.plane == [31, 0, 31])
        .expect("cara inferior del borde");
    assert_eq!(corner_quad.ao, [3, 3, 2, 3]);

    let mut inside_edits = BoxelEdits::default();
    place_shape(
        &mut inside_edits,
        [16, 15, 16],
        [0, 14, 0],
        &Shape::rectangular([2, 2, 2]).unwrap(),
    );
    let inside = Fixture::new(
        [0, 0, 0],
        BTreeMap::from([([15, 16, 15], STONE)]),
        inside_edits,
    );
    let inside_mesh = check_mesh(&inside);
    let inside_quad = inside_mesh
        .coarse
        .iter()
        .find(|quad| quad.dir == 3 && quad.plane == [15, 16, 15])
        .expect("cara inferior interior");
    assert_eq!(inside_quad.ao, [3, 3, 2, 3]);
    assert_eq!(corner_quad.ao, inside_quad.ao);
}

fn place_shape(edits: &mut BoxelEdits, cell: [i32; 3], local: [u8; 3], shape: &Shape) {
    let origin = [
        i64::from(cell[0]) * 16 + i64::from(local[0]),
        i64::from(cell[1]) * 16 + i64::from(local[1]),
        i64::from(cell[2]) * 16 + i64::from(local[2]),
    ];
    edits.place(origin, shape, STONE, |_| Some(AIR)).unwrap();
}

#[test]
fn micro_occluder_only_darkens_the_corner_whose_microcube_it_fills() {
    let base = BTreeMap::from([([5, 5, 5], STONE)]);
    let near = {
        let mut edits = BoxelEdits::default();
        place_shape(
            &mut edits,
            [6, 6, 6],
            [0, 0, 0],
            &Shape::rectangular([2, 2, 2]).unwrap(),
        );
        Fixture::new([0, 0, 0], base.clone(), edits)
    };
    let near_mesh = check_mesh(&near);
    let near_quad = near_mesh
        .coarse
        .iter()
        .find(|quad| quad.dir == 2 && quad.plane == [5, 5, 5])
        .expect("cara superior");
    assert_eq!(near_quad.ao, [3, 3, 2, 3]);

    let far = {
        let mut edits = BoxelEdits::default();
        place_shape(
            &mut edits,
            [6, 6, 6],
            [14, 14, 14],
            &Shape::rectangular([2, 2, 2]).unwrap(),
        );
        Fixture::new([0, 0, 0], base, edits)
    };
    let far_mesh = check_mesh(&far);
    let far_quad = far_mesh
        .coarse
        .iter()
        .find(|quad| quad.dir == 2 && quad.plane == [5, 5, 5])
        .expect("cara superior");
    assert_eq!(
        far_quad.ao,
        [3, 3, 3, 3],
        "el microcubo del vértice está libre; la celda no vacía no basta"
    );
}

#[test]
fn slab_stair_pillar_and_contiguous_pieces_match_the_micro_oracle() {
    let shapes = [
        ("losa", Shape::rectangular([16, 8, 16]).unwrap(), [0, 0, 0]),
        ("escalera", Shape::stairs(), [0, 0, 0]),
        ("pilar", Shape::rectangular([4, 10, 4]).unwrap(), [6, 0, 6]),
    ];
    for (name, shape, local) in shapes {
        let mut edits = BoxelEdits::default();
        place_shape(&mut edits, [0, 0, 0], local, &shape);
        let fixture = Fixture::empty_with_edits(edits);
        let mesh = check_mesh(&fixture);
        assert!(!mesh.fine.is_empty(), "{name}: se esperaban caras finas");
        assert!(
            mesh.fine.iter().any(|quad| quad.block == STONE),
            "{name}: material de la pieza"
        );
    }
    // Dos piezas contiguas que llenan la celda con materiales distintos.
    let mut edits = BoxelEdits::default();
    edits
        .place(
            [0, 0, 0],
            &Shape::rectangular([16, 8, 16]).unwrap(),
            STONE,
            |_| Some(AIR),
        )
        .unwrap();
    edits
        .place(
            [0, 8, 0],
            &Shape::rectangular([16, 8, 16]).unwrap(),
            WOOD,
            |_| Some(AIR),
        )
        .unwrap();
    let fixture = Fixture::empty_with_edits(edits);
    let mesh = check_mesh(&fixture);
    assert!(
        mesh.fine.iter().any(|quad| quad.block == STONE),
        "falta la mitad de piedra"
    );
    assert!(
        mesh.fine.iter().any(|quad| quad.block == WOOD),
        "falta la mitad de madera"
    );
    assert!(
        !mesh
            .fine
            .iter()
            .any(|quad| quad.dir == 2 && quad.plane[1] == 8 && quad.block == STONE),
        "no debe quedar una cara interna en la unión de las dos piezas"
    );
}

impl Fixture {
    fn empty_with_edits(edits: BoxelEdits) -> Self {
        Self::new([0, 0, 0], BTreeMap::new(), edits)
    }
}

#[test]
fn water_and_plants_are_not_occluders() {
    let base = BTreeMap::from([
        ([5, 5, 5], STONE),
        ([6, 6, 5], WATER),
        ([6, 6, 6], tile::BLOCK),
    ]);
    let fixture = Fixture::new([0, 0, 0], base, BoxelEdits::default());
    let mesh = check_mesh(&fixture);
    let top = mesh
        .coarse
        .iter()
        .find(|quad| quad.dir == 2 && quad.plane == [5, 5, 5])
        .expect("cara superior");
    assert_eq!(
        top.ao,
        [3, 3, 3, 3],
        "agua y planta no deben ocluir la esquina"
    );
    assert_eq!(
        mesh.plants.len(),
        2,
        "la planta explícita sigue siendo dos planos"
    );
    let reference = Fixture::new(
        [0, 0, 0],
        BTreeMap::from([([5, 5, 5], STONE)]),
        BoxelEdits::default(),
    );
    let reference_mesh = check_mesh(&reference);
    let reference_top = reference_mesh
        .coarse
        .iter()
        .find(|quad| quad.dir == 2 && quad.plane == [5, 5, 5])
        .unwrap();
    assert_eq!(top.ao, reference_top.ao);
}

#[test]
fn greedy_merges_uniform_regions_and_keeps_internal_discontinuities() {
    let mut base = BTreeMap::new();
    for x in 0..12 {
        for z in 0..12 {
            base.insert([x, 5, z], STONE);
        }
    }
    base.insert([6, 6, 6], STONE);
    let fixture = Fixture::new([0, 0, 0], base, BoxelEdits::default());
    let mesh = check_mesh(&fixture);
    assert!(
        mesh.coarse
            .iter()
            .any(|quad| quad.dir == 2 && quad.area() >= 16 && quad.ao == [AO_OPEN; 4]),
        "una región uniforme debe fusionarse"
    );
    let dark = mesh
        .coarse
        .iter()
        .find(|quad| quad.dir == 2 && quad.ao != [AO_OPEN; 4])
        .expect("el muro debe generar AO no uniforme");
    assert!(
        dark.ao.iter().any(|&ao| ao < AO_OPEN),
        "la discontinuidad no puede perderse"
    );
    let near_wall = mesh
        .coarse
        .iter()
        .find(|quad| {
            quad.dir == 2
                && quad.plane[1] == 5
                && (quad.plane[0]..quad.plane[0] + quad.size[0]).contains(&7)
                && (quad.plane[2]..quad.plane[2] + quad.size[1]).contains(&6)
        })
        .expect("celda de suelo junto al muro");
    assert_ne!(
        near_wall.ao, [AO_OPEN; 4],
        "la fusión no debe cruzar la discontinuidad interior"
    );
}

#[test]
fn unedited_generated_sections_keep_the_legacy_surface_and_plants() {
    for kind in [WorldKind::Plain, WorldKind::Caves] {
        let section = generate_section(kind, 0, 1, 0, 20261027);
        let padded = Padded::isolated(&section);
        let halo = AoHalo::new();
        let mesh = mesh_ao(&padded, [0, 1, 0], &halo);
        let legacy = foliage::mesh_vegetated(&padded, [0, 1, 0]);
        let mut legacy_cells = BTreeSet::new();
        for quad in legacy.iter().filter(|quad| quad.dir < 6) {
            for v in 0..quad.h {
                for u in 0..quad.w {
                    let (x, y, z) = match quad.dir {
                        0 | 1 => (quad.x, quad.y + v, quad.z + u),
                        2 | 3 => (quad.x + u, quad.y, quad.z + v),
                        _ => (quad.x + u, quad.y + v, quad.z),
                    };
                    legacy_cells.insert((quad.dir, [x, y, z], quad.block));
                }
            }
        }
        let mut ao_cells = BTreeSet::new();
        for quad in &mesh.coarse {
            for a in 0..quad.size[0] {
                for b in 0..quad.size[1] {
                    let mut cell = quad.plane;
                    let (u_axis, v_axis) = test_tangent_axes(quad.dir);
                    cell[u_axis] += a;
                    cell[v_axis] += b;
                    ao_cells.insert((
                        quad.dir,
                        [cell[0] as u8, cell[1] as u8, cell[2] as u8],
                        quad.block,
                    ));
                }
            }
        }
        assert_eq!(
            ao_cells, legacy_cells,
            "{kind:?}: la superficie gruesa cambia respecto al builder legacy"
        );
        let mut legacy_plants: Vec<_> = legacy
            .iter()
            .filter(|quad| quad.dir >= 6)
            .map(|quad| (quad.dir, quad.x, quad.y, quad.z, quad.block))
            .collect();
        let mut ao_plants: Vec<_> = mesh
            .plants
            .iter()
            .map(|quad| (quad.dir, quad.x, quad.y, quad.z, quad.block))
            .collect();
        legacy_plants.sort_unstable();
        ao_plants.sort_unstable();
        if ao_plants != legacy_plants {
            let ao_set: BTreeSet<_> = ao_plants.iter().copied().collect();
            let legacy_set: BTreeSet<_> = legacy_plants.iter().copied().collect();
            let only_ao: Vec<_> = ao_set.difference(&legacy_set).take(10).collect();
            let only_legacy: Vec<_> = legacy_set.difference(&ao_set).take(10).collect();
            panic!(
                "{kind:?}: plantas distintas (ao={} legacy={}): solo_ao={only_ao:?} solo_legacy={only_legacy:?}",
                ao_plants.len(),
                legacy_plants.len()
            );
        }
        let buffers = mesh.build_buffers(&TileMap::new()).unwrap();
        assert_eq!(buffers.verts.len(), mesh.quad_count() * 4);
    }
}

#[test]
fn fine_vertices_carry_the_f6_flag_and_the_coarse_ones_do_not() {
    let mut edits = BoxelEdits::default();
    place_shape(
        &mut edits,
        [0, 0, 0],
        [0, 0, 0],
        &Shape::rectangular([16, 10, 16]).unwrap(),
    );
    let fixture = Fixture::empty_with_edits(edits);
    let mesh = check_mesh(&fixture);
    let buffers = mesh.build_buffers(&TileMap::new()).unwrap();
    assert_eq!(buffers.verts.len(), mesh.quad_count() * 4);
    assert_eq!(
        buffers
            .verts
            .iter()
            .filter(|v| v.pos[0] & POSITION_FLAG != 0)
            .count(),
        mesh.fine.len() * 4
    );
    for vertex in &buffers.verts {
        if vertex.pos[0] & POSITION_FLAG != 0 {
            assert!(vertex.pos[0] & !POSITION_FLAG <= 256);
            assert!(vertex.pos[1] <= 256);
            assert!(vertex.pos[2] <= 256);
        } else {
            assert!(vertex.pos.iter().all(|&value| value <= 32));
        }
        assert!(vertex.ao <= AO_OPEN);
        assert!(vertex.normal < 6);
    }
}

#[test]
fn same_input_produces_identical_meshes_and_buffers() {
    let mut edits = BoxelEdits::default();
    place_shape(&mut edits, [3, 3, 3], [0, 0, 0], &Shape::stairs());
    let fixture = Fixture::new(
        [0, 0, 0],
        BTreeMap::from([([4, 5, 4], STONE), ([5, 5, 5], GRASS)]),
        edits,
    );
    let first = fixture.mesh();
    let second = fixture.mesh();
    assert_eq!(first, second, "mismo input debe dar el mismo AoMesh");
    let map = TileMap::new();
    assert_eq!(
        first.build_buffers(&map).unwrap(),
        second.build_buffers(&map).unwrap()
    );
    let section = generate_section(WorldKind::Plain, 0, 1, 0, 20261027);
    let padded = Padded::isolated(&section);
    let halo = AoHalo::new();
    assert_eq!(
        mesh_ao(&padded, [0, 1, 0], &halo),
        mesh_ao(&padded, [0, 1, 0], &halo)
    );
}

#[test]
fn invalid_inputs_return_errors_instead_of_panicking_or_truncating() {
    let section = Section::uniform(AIR);
    let mut halo = AoHalo::new();
    assert_eq!(
        halo.set_diagonal_section([2, 0, 0], &section),
        Err(AoError::Offset([2, 0, 0]))
    );
    assert_eq!(
        halo.set_diagonal_section([0, 0, 0], &section),
        Err(AoError::Offset([0, 0, 0]))
    );
    assert_eq!(halo.absent_diagonals(), 20);
    for offset in center_and_faces().into_iter().skip(1) {
        assert_eq!(
            halo.set_diagonal_section(offset, &section),
            Err(AoError::Offset(offset))
        );
    }
    assert_eq!(
        halo.set_shape([0, -2, 0], Arc::new(ShapeSection::default())),
        Err(AoError::Offset([0, -2, 0]))
    );

    let map = TileMap::new();
    let good = AoQuad {
        plane: [0, 0, 0],
        size: [1, 1],
        dir: 0,
        block: STONE,
        ao: [AO_OPEN; 4],
    };
    let cases = [
        (
            AoQuad { dir: 6, ..good },
            AoError::QuadDir { quad: 0, dir: 6 },
        ),
        (
            AoQuad {
                size: [0, 1],
                ..good
            },
            AoError::QuadSize { quad: 0 },
        ),
        (
            AoQuad {
                ao: [4, 3, 3, 3],
                ..good
            },
            AoError::QuadAo { quad: 0, ao: 4 },
        ),
        (
            AoQuad {
                plane: [32, 0, 0],
                ..good
            },
            AoError::QuadPlane {
                quad: 0,
                plane: [32, 0, 0],
                size: [1, 1],
            },
        ),
        (
            AoQuad {
                block: 65000,
                ..good
            },
            AoError::Layer {
                quad: 0,
                block: 65000,
                dir: 0,
            },
        ),
    ];
    for (quad, expected) in cases {
        let mut mesh = AoMesh::default();
        mesh.coarse.push(quad);
        assert_eq!(mesh.build_buffers(&map), Err(expected), "{quad:?}");
    }
    // Una cara fina negativa no puede estar en el plano 256 (fuera de la sección).
    let mut fine = AoMesh::default();
    fine.fine.push(AoQuad {
        plane: [256, 0, 0],
        size: [1, 1],
        dir: 1,
        block: STONE,
        ao: [AO_OPEN; 4],
    });
    assert!(matches!(
        fine.build_buffers(&map),
        Err(AoError::QuadPlane { quad: 0, .. })
    ));
    let mut empty = AoMesh::default();
    assert_eq!(empty.build_buffers(&map).unwrap().verts.len(), 0);
    empty.coarse.push(good);
    assert_eq!(empty.build_buffers(&map).unwrap().verts.len(), 4);
}

#[test]
fn mixed_coarse_fine_and_foliage_indices_reference_their_own_vertices() {
    let solid = AoQuad {
        plane: [1; 3],
        size: [1; 2],
        dir: 0,
        block: STONE,
        ao: [AO_OPEN; 4],
    };
    let mut mesh = AoMesh::default();
    mesh.coarse.push(solid);
    mesh.fine.push(AoQuad {
        plane: [80; 3],
        size: [8; 2],
        ..solid
    });
    for dir in [foliage::CROSS_A, foliage::CROSS_B] {
        mesh.plants.push(Quad {
            x: 3,
            y: 4,
            z: 5,
            w: 1,
            h: 1,
            dir,
            block: tile::BLOCK,
        });
    }
    let buffers = mesh.build_buffers(&TileMap::new()).unwrap();
    assert_eq!(buffers.verts.len(), 16);
    // Dos sólidos ocupan 0..8; cada planta debe referenciar sus cuatro vértices propios.
    assert_eq!(
        &buffers.indices[12..],
        &[8, 9, 10, 8, 10, 11, 12, 13, 14, 12, 14, 15]
    );
    for &index in &buffers.indices[12..] {
        assert!(buffers.verts[index as usize].normal >= foliage::CROSS_A);
        assert_eq!(buffers.verts[index as usize].ao, AO_OPEN);
    }
    for &index in &buffers.indices[..12] {
        assert!(buffers.verts[index as usize].normal < foliage::CROSS_A);
    }
}

#[test]
fn extreme_quad_extents_are_rejected_without_integer_overflow() {
    let map = TileMap::new();
    for fine in [false, true] {
        for size in [[u16::MAX, 1], [1, u16::MAX]] {
            let quad = AoQuad {
                plane: [1; 3],
                size,
                dir: 0,
                block: STONE,
                ao: [AO_OPEN; 4],
            };
            let mut mesh = AoMesh::default();
            if fine {
                mesh.fine.push(quad);
            } else {
                mesh.coarse.push(quad);
            }
            assert_eq!(
                mesh.build_buffers(&map),
                Err(AoError::QuadPlane {
                    quad: 0,
                    plane: [1; 3],
                    size
                })
            );
        }
    }
}
