//! Arte voxel procedural y preparación de lotes instanciados para piezas F11.
//!
//! Cada variante de [`Kind`] hornea su [`CharacterMesh`] una única vez al primer uso visible
//! y reutiliza [`vx_render::RenderBackend::set_characters`] mediante matrices de huesos.
//! Las coordenadas de vértice están en 1/32 de bloque centradas en el bloque (`-16..=16`),
//! con `+X` como frente a `yaw = 0`.

use glam::{Mat4, Vec3};
use std::{array, f32::consts::TAU, sync::Arc};
use vx_core::sim::machines::Kind;
use vx_render::{
    aabb_culled, frustum_planes, Camera, CharacterBatch, CharacterMesh, CharacterVertex, Plane,
};

/// Distancia máxima de dibujo de mecanismos desde el ojo de la cámara, en bloques.
const MAX_DRAW_DISTANCE: f32 = 128.0;
const MAX_DRAW_DISTANCE_SQ: f32 = MAX_DRAW_DISTANCE * MAX_DRAW_DISTANCE;

/// Escala de una unidad entera de vértice en bloques (`1/32`, fijada por `characters.wgsl`).
const VOXEL_UNIT: f32 = 1.0 / 32.0;

/// Número fijo de variantes de [`Kind`] para indexación directa y orden estable.
const KIND_COUNT: usize = 18;

// Paleta mecánica compartida (sRGB, alfa opaco).
const WOOD_DARK: [u8; 4] = [88, 56, 36, 255];
const WOOD_MID: [u8; 4] = [122, 82, 50, 255];
const WOOD_LIGHT: [u8; 4] = [156, 112, 70, 255];
const BRASS: [u8; 4] = [206, 158, 72, 255];
const COPPER: [u8; 4] = [184, 102, 62, 255];
const BRONZE_DARK: [u8; 4] = [128, 86, 48, 255];
const STEEL_DARK: [u8; 4] = [64, 70, 78, 255];
const STEEL_MID: [u8; 4] = [118, 126, 136, 255];
const STEEL_LIGHT: [u8; 4] = [176, 184, 194, 255];
const TURQUOISE: [u8; 4] = [46, 196, 192, 255];
const TURQUOISE_DEEP: [u8; 4] = [26, 128, 136, 255];
const STONE_MILL: [u8; 4] = [152, 146, 136, 255];
const BELT_RUBBER: [u8; 4] = [52, 54, 58, 255];
const BELT_SLAT: [u8; 4] = [84, 88, 94, 255];

/// Definición compacta de un cuboide: `(min, max, hueso, color)`.
type BoxSpec = ([i16; 3], [i16; 3], i16, [u8; 4]);

/// Caché de mallas horneadas y acumulador por frame de instancias visibles de mecanismos F11.
pub(super) struct Visuals {
    batches: [CharacterBatch; KIND_COUNT],
    baked: [bool; KIND_COUNT],
    planes: [Plane; 6],
    eye: Vec3,
}

impl Default for Visuals {
    fn default() -> Self {
        let camera = Camera::identity();
        Self {
            batches: array::from_fn(|_| CharacterBatch::default()),
            baked: [false; KIND_COUNT],
            planes: frustum_planes(&camera.view_proj),
            eye: Vec3::from(camera.eye),
        }
    }
}

impl Visuals {
    /// Limpia las matrices del frame anterior conservando la caché de mallas horneadas
    /// y prepara el frustum y el ojo de la cámara.
    pub(super) fn begin(&mut self, camera: &Camera) {
        for batch in &mut self.batches {
            batch.matrices.clear();
        }
        self.planes = frustum_planes(&camera.view_proj);
        self.eye = Vec3::from(camera.eye);
    }

    /// Añade una pieza visible al lote de su [`Kind`].
    ///
    /// Descarta por distancia (> 128 bloques) y frustum antes de hornear la malla o construir
    /// matrices de huesos. `origin` es la esquina mínima del bloque en mundo; el modelo se centra
    /// en `origin + 0.5`, orientado con `Mat4::from_rotation_y(yaw)` (`+X` en `yaw = 0`) y
    /// animado con `phase` en `0..1`.
    pub(super) fn piece(&mut self, kind: Kind, origin: Vec3, yaw: f32, phase: f32) {
        let center = origin + Vec3::splat(0.5);
        let dist_sq = (center - self.eye).length_squared();
        if !dist_sq.is_finite() || dist_sq > MAX_DRAW_DISTANCE_SQ {
            return;
        }

        let yaw = if yaw.is_finite() { yaw } else { 0.0 };
        let (sin_y, cos_y) = yaw.sin_cos();
        let half_xz = 0.5 * (cos_y.abs() + sin_y.abs());
        let min = [center.x - half_xz, center.y - 0.5, center.z - half_xz];
        let max = [center.x + half_xz, center.y + 0.5, center.z + half_xz];
        if aabb_culled(&self.planes, min, max) {
            return;
        }

        let idx = kind_index(kind);
        if !self.baked[idx] {
            let (mesh, bones) = bake_kind(kind);
            self.batches[idx].mesh = Arc::new(mesh);
            self.batches[idx].bones = bones;
            self.baked[idx] = true;
        }

        let root = Mat4::from_translation(center) * Mat4::from_rotation_y(yaw);
        let root = if kind == Kind::Drill {
            root * Mat4::from_rotation_z(-std::f32::consts::FRAC_PI_2)
        } else {
            root
        };
        let phase = if phase.is_finite() {
            phase.rem_euclid(1.0)
        } else {
            0.0
        };
        push_bones(kind, root, phase, &mut self.batches[idx].matrices);
    }

    /// Devuelve todos los lotes en orden estable de [`Kind`] para combinarlos en `set_characters`.
    pub(super) fn batches(&self) -> &[CharacterBatch] {
        &self.batches
    }
}

/// Índice estable por variante de [`Kind`].
const fn kind_index(kind: Kind) -> usize {
    match kind {
        Kind::Motor => 0,
        Kind::Shaft => 1,
        Kind::Gear => 2,
        Kind::Mill => 3,
        Kind::Belt => 4,
        Kind::Chest => 5,
        Kind::Core => 6,
        Kind::Anchor => 7,
        Kind::Piston => 8,
        Kind::Drill => 9,
        Kind::Harvester => 10,
        Kind::Platform => 11,
        Kind::Wheel => 12,
        Kind::Cab => 13,
        Kind::Rail => 14,
        Kind::Station => 15,
        Kind::Engine => 16,
        Kind::Wagon => 17,
    }
}

/// Rotación rígida alrededor de un pivote en unidades de 1/32 de bloque.
fn pivot_rotation(pivot_units: [f32; 3], rotation: Mat4) -> Mat4 {
    let pivot = Vec3::from(pivot_units) * VOXEL_UNIT;
    Mat4::from_translation(pivot) * rotation * Mat4::from_translation(-pivot)
}

/// Emite las matrices de huesos de una instancia para `kind` en orden `0..bones`.
fn push_bones(kind: Kind, root: Mat4, phase: f32, out: &mut Vec<[[f32; 4]; 4]>) {
    let angle = phase * TAU;
    out.push(root.to_cols_array_2d());
    match kind {
        Kind::Chest | Kind::Platform | Kind::Rail => {}
        Kind::Motor | Kind::Shaft | Kind::Drill => {
            out.push((root * Mat4::from_rotation_x(angle)).to_cols_array_2d());
        }
        Kind::Gear | Kind::Mill | Kind::Anchor => {
            out.push((root * Mat4::from_rotation_y(angle)).to_cols_array_2d());
        }
        Kind::Core => {
            let bob = angle.sin() * (1.5 * VOXEL_UNIT);
            let crystal = Mat4::from_translation(Vec3::Y * bob) * Mat4::from_rotation_y(angle);
            out.push((root * crystal).to_cols_array_2d());
        }
        Kind::Belt => {
            let cleat_dx = (phase - 0.5) * (8.0 * VOXEL_UNIT);
            let cargo_dx = (phase - 0.5) * (20.0 * VOXEL_UNIT);
            out.push((root * Mat4::from_translation(Vec3::X * cleat_dx)).to_cols_array_2d());
            out.push((root * Mat4::from_translation(Vec3::X * cargo_dx)).to_cols_array_2d());
        }
        Kind::Piston => {
            let stroke = (0.5 - 0.5 * angle.cos()) * (11.0 * VOXEL_UNIT);
            out.push((root * Mat4::from_translation(Vec3::X * stroke)).to_cols_array_2d());
        }
        Kind::Harvester => {
            let drum = pivot_rotation([5.0, -2.0, 0.0], Mat4::from_rotation_z(-angle));
            out.push((root * drum).to_cols_array_2d());
        }
        Kind::Wheel => {
            out.push((root * Mat4::from_rotation_z(-angle)).to_cols_array_2d());
        }
        Kind::Cab => {
            let lever = pivot_rotation([6.0, 6.0, 0.0], Mat4::from_rotation_z(angle.sin() * 0.25));
            out.push((root * lever).to_cols_array_2d());
        }
        Kind::Station => {
            let arm = pivot_rotation([3.0, 7.0, 0.0], Mat4::from_rotation_z(angle.sin() * 0.45));
            out.push((root * arm).to_cols_array_2d());
        }
        Kind::Engine => {
            let front = pivot_rotation([7.0, -12.0, 0.0], Mat4::from_rotation_z(-angle));
            let rear = pivot_rotation([-9.0, -12.0, 0.0], Mat4::from_rotation_z(-angle));
            out.push((root * front).to_cols_array_2d());
            out.push((root * rear).to_cols_array_2d());
        }
        Kind::Wagon => {
            let front = pivot_rotation([8.0, -12.0, 0.0], Mat4::from_rotation_z(-angle));
            let rear = pivot_rotation([-8.0, -12.0, 0.0], Mat4::from_rotation_z(-angle));
            out.push((root * front).to_cols_array_2d());
            out.push((root * rear).to_cols_array_2d());
        }
    }
}

/// Añade un cuboide eje-alineado en unidades 1/32 con winding CCW hacia fuera.
fn push_box(mesh: &mut CharacterMesh, min: [i16; 3], max: [i16; 3], bone: i16, color: [u8; 4]) {
    debug_assert!(min[0] < max[0] && min[1] < max[1] && min[2] < max[2]);
    let [x0, y0, z0] = min;
    let [x1, y1, z1] = max;
    let faces: [([i8; 4], [[i16; 3]; 4]); 6] = [
        (
            [1, 0, 0, 0],
            [[x1, y0, z0], [x1, y1, z0], [x1, y1, z1], [x1, y0, z1]],
        ),
        (
            [-1, 0, 0, 0],
            [[x0, y0, z1], [x0, y1, z1], [x0, y1, z0], [x0, y0, z0]],
        ),
        (
            [0, 1, 0, 0],
            [[x0, y1, z0], [x0, y1, z1], [x1, y1, z1], [x1, y1, z0]],
        ),
        (
            [0, -1, 0, 0],
            [[x0, y0, z1], [x0, y0, z0], [x1, y0, z0], [x1, y0, z1]],
        ),
        (
            [0, 0, 1, 0],
            [[x0, y0, z1], [x1, y0, z1], [x1, y1, z1], [x0, y1, z1]],
        ),
        (
            [0, 0, -1, 0],
            [[x1, y0, z0], [x0, y0, z0], [x0, y1, z0], [x1, y1, z0]],
        ),
    ];
    for (normal, corners) in faces {
        let base = mesh.vertices.len() as u32;
        for [x, y, z] in corners {
            mesh.vertices.push(CharacterVertex {
                position: [x, y, z, bone],
                color,
                normal,
            });
        }
        mesh.indices
            .extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }
}

fn push_boxes(mesh: &mut CharacterMesh, specs: &[BoxSpec]) {
    for &(min, max, bone, color) in specs {
        push_box(mesh, min, max, bone, color);
    }
}

/// Par de ruedas ferroviarias alineadas con la trocha de [`Kind::Rail`] (`z = ±8..±11`).
fn push_wheelset(mesh: &mut CharacterMesh, cx: i16, bone: i16) {
    push_boxes(
        mesh,
        &[
            ([cx - 4, -16, -11], [cx + 4, -8, -8], bone, STEEL_LIGHT),
            ([cx - 2, -14, -12], [cx + 2, -10, -11], bone, BRASS),
            ([cx - 4, -16, 8], [cx + 4, -8, 11], bone, STEEL_LIGHT),
            ([cx - 2, -14, 11], [cx + 2, -10, 12], bone, BRASS),
            ([cx - 1, -13, -8], [cx + 1, -11, 8], bone, STEEL_MID),
        ],
    );
}

/// Hornea la geometría y el número de huesos de una pieza F11.
fn bake_kind(kind: Kind) -> (CharacterMesh, usize) {
    let mut m = CharacterMesh::default();
    let bones = match kind {
        Kind::Motor => {
            // Carcasa con bobinas de cobre, núcleo turquesa y rotor con aspas en +X.
            push_boxes(
                &mut m,
                &[
                    ([-15, -16, -15], [15, -11, 15], 0, STEEL_DARK),
                    ([-13, -11, -12], [6, 11, 12], 0, WOOD_DARK),
                    ([-11, -9, -14], [-6, 9, -12], 0, COPPER),
                    ([-11, -9, 12], [-6, 9, 14], 0, COPPER),
                    ([-11, 11, -12], [-6, 13, 12], 0, COPPER),
                    ([-2, -9, -14], [3, 9, -12], 0, COPPER),
                    ([-2, -9, 12], [3, 9, 14], 0, COPPER),
                    ([-2, 11, -12], [3, 13, 12], 0, COPPER),
                    ([-6, 11, -6], [-2, 15, 6], 0, TURQUOISE),
                    ([6, -6, -6], [9, 6, 6], 0, BRASS),
                    ([-14, -5, -5], [-13, 5, 5], 0, BRASS),
                    ([9, -3, -3], [16, 3, 3], 1, STEEL_MID),
                    ([10, 3, -2], [13, 11, 2], 1, BRASS),
                    ([10, -11, -2], [13, -3, 2], 1, BRASS),
                    ([10, -2, 3], [13, 2, 11], 1, BRASS),
                    ([10, -2, -11], [13, 2, -3], 1, BRASS),
                    ([-16, -3, -3], [-14, 3, 3], 1, STEEL_MID),
                    ([-16, 3, -1], [-14, 8, 1], 1, STEEL_LIGHT),
                    ([-16, -8, -1], [-14, -3, 1], 1, STEEL_LIGHT),
                    ([-16, -1, 3], [-14, 1, 8], 1, STEEL_LIGHT),
                    ([-16, -1, -8], [-14, 1, -3], 1, STEEL_LIGHT),
                ],
            );
            2
        }
        Kind::Shaft => {
            // Cojinete central fijo y eje horizontal con chavetas y manguitos de bronce.
            push_boxes(
                &mut m,
                &[
                    ([-3, -6, -6], [3, 6, 6], 0, WOOD_DARK),
                    ([-4, -5, -5], [-3, 5, 5], 0, BRASS),
                    ([3, -5, -5], [4, 5, 5], 0, BRASS),
                    ([-16, -3, -3], [-14, 3, 3], 1, STEEL_MID),
                    ([-14, -4, -4], [-12, 4, 4], 1, BRASS),
                    ([-12, -3, -3], [-4, 3, 3], 1, STEEL_MID),
                    ([4, -3, -3], [12, 3, 3], 1, STEEL_MID),
                    ([12, -4, -4], [14, 4, 4], 1, BRASS),
                    ([14, -3, -3], [16, 3, 3], 1, STEEL_MID),
                    ([-11, 3, -1], [-5, 4, 1], 1, STEEL_LIGHT),
                    ([-11, -4, -1], [-5, -3, 1], 1, STEEL_LIGHT),
                    ([5, -1, 3], [11, 1, 4], 1, STEEL_LIGHT),
                    ([5, -1, -4], [11, 1, -3], 1, STEEL_LIGHT),
                ],
            );
            2
        }
        Kind::Gear => {
            // Rueda dentada giratoria en +Y con cuerpo de madera y 8 dientes simétricos.
            push_boxes(
                &mut m,
                &[
                    ([-5, -16, -5], [5, -12, 5], 0, STEEL_DARK),
                    ([-4, -12, -4], [4, -10, 4], 0, BRASS),
                    ([-3, -10, -3], [3, -4, 3], 1, STEEL_MID),
                    ([-3, 4, -3], [3, 16, 3], 1, STEEL_MID),
                    ([-6, -4, -6], [6, 4, 6], 1, BRASS),
                    ([6, -3, -6], [12, 3, 6], 1, WOOD_MID),
                    ([-12, -3, -6], [-6, 3, 6], 1, WOOD_MID),
                    ([-6, -3, 6], [6, 3, 12], 1, WOOD_MID),
                    ([-6, -3, -12], [6, 3, -6], 1, WOOD_MID),
                    ([6, -3, 6], [10, 3, 10], 1, WOOD_DARK),
                    ([-10, -3, 6], [-6, 3, 10], 1, WOOD_DARK),
                    ([6, -3, -10], [10, 3, -6], 1, WOOD_DARK),
                    ([-10, -3, -10], [-6, 3, -6], 1, WOOD_DARK),
                    ([12, -2, -2], [16, 2, 2], 1, BRASS),
                    ([-16, -2, -2], [-12, 2, 2], 1, BRASS),
                    ([-2, -2, 12], [2, 2, 16], 1, BRASS),
                    ([-2, -2, -16], [2, 2, -12], 1, BRASS),
                    ([8, -2, 10], [12, 2, 14], 1, COPPER),
                    ([-14, -2, 8], [-10, 2, 12], 1, COPPER),
                    ([-12, -2, -14], [-8, 2, -10], 1, COPPER),
                    ([10, -2, -12], [14, 2, -8], 1, COPPER),
                ],
            );
            2
        }
        Kind::Mill => {
            // Pedestal con zuncho de bronce, canaleta (+X) y muela de piedra giratoria.
            push_boxes(
                &mut m,
                &[
                    ([-14, -16, -14], [14, -3, 14], 0, WOOD_DARK),
                    ([-15, -11, -14], [-14, -8, 14], 0, BRASS),
                    ([14, -11, -14], [15, -8, 14], 0, BRASS),
                    ([-15, -11, -15], [15, -8, -14], 0, BRASS),
                    ([-15, -11, 14], [15, -8, 15], 0, BRASS),
                    ([14, -15, -5], [16, -13, 5], 0, WOOD_LIGHT),
                    ([14, -13, -5], [16, -11, -3], 0, WOOD_LIGHT),
                    ([14, -13, 3], [16, -11, 5], 0, WOOD_LIGHT),
                    ([-14, -3, -8], [14, 9, 8], 1, STONE_MILL),
                    ([-8, -3, -14], [8, 9, -8], 1, STONE_MILL),
                    ([-8, -3, 8], [8, 9, 14], 1, STONE_MILL),
                    ([8, -3, 8], [12, 9, 12], 1, STONE_MILL),
                    ([-12, -3, 8], [-8, 9, 12], 1, STONE_MILL),
                    ([8, -3, -12], [12, 9, -8], 1, STONE_MILL),
                    ([-12, -3, -12], [-8, 9, -8], 1, STONE_MILL),
                    ([-5, 9, -5], [5, 13, 5], 1, BRASS),
                    ([5, 9, -2], [13, 12, 2], 1, WOOD_DARK),
                    ([-13, 9, -2], [-5, 12, 2], 1, WOOD_DARK),
                    ([-2, 13, -2], [2, 16, 2], 1, TURQUOISE),
                ],
            );
            2
        }
        Kind::Belt => {
            // Cinta transportadora (+X) con listones cíclicos (hueso 1) y paquete (hueso 2).
            push_boxes(
                &mut m,
                &[
                    ([-15, -16, -14], [-11, -14, -11], 0, STEEL_DARK),
                    ([11, -16, -14], [15, -14, -11], 0, STEEL_DARK),
                    ([-15, -16, 11], [-11, -14, 14], 0, STEEL_DARK),
                    ([11, -16, 11], [15, -14, 14], 0, STEEL_DARK),
                    ([-16, -14, -15], [16, -6, -12], 0, WOOD_DARK),
                    ([-16, -14, 12], [16, -6, 15], 0, WOOD_DARK),
                    ([-16, -13, -12], [16, -7, 12], 0, BELT_RUBBER),
                    ([-15, -11, -16], [-12, -8, -15], 0, BRASS),
                    ([-15, -11, 15], [-12, -8, 16], 0, BRASS),
                    ([12, -11, -16], [15, -8, -15], 0, BRASS),
                    ([12, -11, 15], [15, -8, 16], 0, BRASS),
                    ([-9, -7, -11], [-7, -6, 11], 1, BELT_SLAT),
                    ([-1, -7, -11], [1, -6, 11], 1, BELT_SLAT),
                    ([7, -7, -11], [9, -6, 11], 1, BELT_SLAT),
                    ([-5, -6, -5], [5, 3, 5], 2, WOOD_LIGHT),
                    ([-2, 3, -5], [2, 4, 5], 2, BRASS),
                    ([-2, -6, -6], [2, 4, -5], 2, BRASS),
                    ([-2, -6, 5], [2, 4, 6], 2, BRASS),
                ],
            );
            3
        }
        Kind::Chest => {
            // Cofre de madera con tapa escalonada, flejes metálicos y cierre turquesa (+X).
            push_boxes(
                &mut m,
                &[
                    ([-13, -16, -14], [13, 1, 14], 0, WOOD_MID),
                    ([-14, 1, -15], [14, 10, 15], 0, WOOD_DARK),
                    ([-11, 10, -12], [11, 13, 12], 0, WOOD_MID),
                    ([-11, 13, -10], [11, 14, -7], 0, BRASS),
                    ([-11, 13, 7], [11, 14, 10], 0, BRASS),
                    ([13, -16, -10], [14, 1, -7], 0, STEEL_DARK),
                    ([13, -16, 7], [14, 1, 10], 0, STEEL_DARK),
                    ([-14, -16, -10], [-13, 1, -7], 0, STEEL_DARK),
                    ([-14, -16, 7], [-13, 1, 10], 0, STEEL_DARK),
                    ([13, -4, -3], [14, 1, 3], 0, BRASS),
                    ([14, -4, -3], [15, 4, 3], 0, BRASS),
                    ([15, -2, -1], [16, 2, 1], 0, TURQUOISE),
                ],
            );
            1
        }
        Kind::Core => {
            // Jaula abierta de acero/cobre con cristal turquesa flotante y giratorio.
            push_boxes(
                &mut m,
                &[
                    ([-15, -16, -15], [15, -12, 15], 0, STEEL_DARK),
                    ([-15, 12, -15], [15, 16, 15], 0, STEEL_DARK),
                    ([-10, -12, -10], [10, -10, 10], 0, BRASS),
                    ([-10, 10, -10], [10, 12, 10], 0, BRASS),
                    ([-6, -6, -6], [6, 6, 6], 1, TURQUOISE),
                    ([-4, 6, -4], [4, 8, 4], 1, TURQUOISE_DEEP),
                    ([-4, -8, -4], [4, -6, 4], 1, TURQUOISE_DEEP),
                    ([6, -2, -2], [8, 2, 2], 1, BRASS),
                    ([-8, -2, -2], [-6, 2, 2], 1, BRASS),
                    ([-2, -2, 6], [2, 2, 8], 1, BRASS),
                    ([-2, -2, -8], [2, 2, -6], 1, BRASS),
                ],
            );
            for [x0, x1] in [[-15, -11], [11, 15]] {
                for [z0, z1] in [[-15, -11], [11, 15]] {
                    push_box(&mut m, [x0, -12, z0], [x1, -2, z1], 0, COPPER);
                    push_box(&mut m, [x0, -2, z0], [x1, 2, z1], 0, BRASS);
                    push_box(&mut m, [x0, 2, z0], [x1, 12, z1], 0, COPPER);
                }
            }
            2
        }
        Kind::Anchor => {
            // Pedestal pesado de anclaje con garras de bronce y plato giratorio superior.
            push_boxes(
                &mut m,
                &[
                    ([-16, -16, -16], [16, -10, 16], 0, STEEL_DARK),
                    ([-11, -10, -11], [11, 6, 11], 0, STEEL_MID),
                    ([11, -10, -4], [15, 1, 4], 0, BRONZE_DARK),
                    ([-15, -10, -4], [-11, 1, 4], 0, BRONZE_DARK),
                    ([-4, -10, 11], [4, 1, 15], 0, BRONZE_DARK),
                    ([-4, -10, -15], [4, 1, -11], 0, BRONZE_DARK),
                    ([11, 1, -2], [13, 5, 2], 0, TURQUOISE),
                    ([-13, 1, -2], [-11, 5, 2], 0, TURQUOISE),
                    ([-2, 1, 11], [2, 5, 13], 0, TURQUOISE),
                    ([-2, 1, -13], [2, 5, -11], 0, TURQUOISE),
                    ([-13, 6, -8], [13, 12, 8], 1, BRASS),
                    ([-8, 6, -13], [8, 12, -8], 1, BRASS),
                    ([-8, 6, 8], [8, 12, 13], 1, BRASS),
                    ([-5, 12, -5], [5, 16, 5], 1, WOOD_DARK),
                    ([5, 12, -2], [11, 15, 2], 1, STEEL_LIGHT),
                ],
            );
            2
        }
        Kind::Piston => {
            // Cilindro con camisa de cobre y émbolo/vástago extensible en +X.
            push_boxes(
                &mut m,
                &[
                    ([-16, -16, -12], [0, -12, 12], 0, STEEL_DARK),
                    ([-16, -12, -12], [-3, 12, 12], 0, WOOD_DARK),
                    ([-14, -8, -14], [-5, 8, -12], 0, COPPER),
                    ([-14, -8, 12], [-5, 8, 14], 0, COPPER),
                    ([-14, 12, -8], [-5, 14, 8], 0, COPPER),
                    ([-3, -9, -9], [0, 9, 9], 0, BRASS),
                    ([-12, -3, -3], [0, 3, 3], 1, STEEL_MID),
                    ([0, -11, -11], [4, 11, 11], 1, WOOD_MID),
                    ([4, -10, -10], [5, 10, 10], 1, STEEL_LIGHT),
                ],
            );
            2
        }
        Kind::Drill => {
            // Caja reductora trasera y barrena cónica escalonada girando en +X.
            push_boxes(
                &mut m,
                &[
                    ([-15, -16, -12], [-4, -13, 12], 0, STEEL_DARK),
                    ([-16, -13, -13], [-4, 13, 13], 0, WOOD_DARK),
                    ([-14, 13, -8], [-6, 15, 8], 0, COPPER),
                    ([-4, -10, -10], [-1, 10, 10], 0, BRASS),
                    ([-1, -9, -9], [4, 9, 9], 1, STEEL_MID),
                    ([0, 9, -2], [3, 12, 2], 1, STEEL_LIGHT),
                    ([0, -12, -2], [3, -9, 2], 1, STEEL_LIGHT),
                    ([4, -6, -6], [9, 6, 6], 1, STEEL_DARK),
                    ([5, -2, 6], [8, 2, 9], 1, STEEL_LIGHT),
                    ([5, -2, -9], [8, 2, -6], 1, STEEL_LIGHT),
                    ([9, -3, -3], [13, 3, 3], 1, STEEL_LIGHT),
                    ([13, -1, -1], [16, 1, 1], 1, BRASS),
                ],
            );
            2
        }
        Kind::Harvester => {
            // Bastidor en U con capota de cobre y rodillo segador con 4 cuchillas.
            push_boxes(
                &mut m,
                &[
                    ([-16, -13, -15], [-9, 10, 15], 0, WOOD_DARK),
                    ([-9, 8, -14], [3, 12, 14], 0, COPPER),
                    ([-9, -6, -15], [8, 2, -13], 0, STEEL_DARK),
                    ([-9, -6, 13], [8, 2, 15], 0, STEEL_DARK),
                    ([3, -4, -16], [7, 0, -15], 0, BRASS),
                    ([3, -4, 15], [7, 0, 16], 0, BRASS),
                    ([2, -5, -12], [8, 1, 12], 1, WOOD_MID),
                    ([1, -6, -13], [9, 2, -12], 1, BRASS),
                    ([1, -6, 12], [9, 2, 13], 1, BRASS),
                    ([4, 1, -12], [6, 8, 12], 1, STEEL_LIGHT),
                    ([4, -12, -12], [6, -5, 12], 1, STEEL_LIGHT),
                    ([8, -3, -12], [15, -1, 12], 1, STEEL_LIGHT),
                    ([-5, -3, -12], [2, -1, 12], 1, STEEL_LIGHT),
                ],
            );
            2
        }
        Kind::Platform => {
            // Tablero transitable enrasado arriba (+16) sobre celosía metálica abierta.
            push_boxes(
                &mut m,
                &[
                    ([-14, 10, -14], [14, 16, 14], 0, WOOD_MID),
                    ([-16, 9, -16], [-14, 16, 16], 0, STEEL_MID),
                    ([14, 9, -16], [16, 16, 16], 0, STEEL_MID),
                    ([-14, 9, -16], [14, 16, -14], 0, STEEL_MID),
                    ([-14, 9, 14], [14, 16, 16], 0, STEEL_MID),
                    ([-13, 5, -3], [13, 10, 3], 0, BRONZE_DARK),
                    ([-3, 5, -13], [3, 10, -3], 0, BRONZE_DARK),
                    ([-3, 5, 3], [3, 10, 13], 0, BRONZE_DARK),
                    ([-13, -16, -16], [13, -13, -14], 0, STEEL_DARK),
                    ([-13, -16, 14], [13, -13, 16], 0, STEEL_DARK),
                    ([-16, -16, -13], [-14, -13, 13], 0, STEEL_DARK),
                    ([14, -16, -13], [16, -13, 13], 0, STEEL_DARK),
                ],
            );
            for [x0, x1] in [[-16, -13], [13, 16]] {
                for [z0, z1] in [[-16, -13], [13, 16]] {
                    push_box(&mut m, [x0, -16, z0], [x1, 6, z1], 0, STEEL_DARK);
                    push_box(&mut m, [x0, 6, z0], [x1, 9, z1], 0, BRASS);
                }
            }
            1
        }
        Kind::Wheel => {
            // Rueda de llanta de acero, radios de madera y cubo de bronce girando en Z.
            push_boxes(
                &mut m,
                &[
                    ([-4, -4, -11], [4, 4, -8], 0, STEEL_DARK),
                    ([-4, -4, 8], [4, 4, 11], 0, STEEL_DARK),
                    ([-8, 12, -6], [8, 16, 6], 1, STEEL_DARK),
                    ([-8, -16, -6], [8, -12, 6], 1, STEEL_DARK),
                    ([12, -8, -6], [16, 8, 6], 1, STEEL_DARK),
                    ([-16, -8, -6], [-12, 8, 6], 1, STEEL_DARK),
                    ([8, 8, -6], [13, 13, 6], 1, STEEL_DARK),
                    ([-13, 8, -6], [-8, 13, 6], 1, STEEL_DARK),
                    ([8, -13, -6], [13, -8, 6], 1, STEEL_DARK),
                    ([-13, -13, -6], [-8, -8, 6], 1, STEEL_DARK),
                    ([-12, -2, -3], [12, 2, 3], 1, WOOD_MID),
                    ([-2, 2, -3], [2, 12, 3], 1, WOOD_MID),
                    ([-2, -12, -3], [2, -2, 3], 1, WOOD_MID),
                    ([-5, -5, -7], [5, 5, -3], 1, BRASS),
                    ([-5, -5, 3], [5, 5, 7], 1, BRASS),
                    ([-2, -2, -8], [2, 2, -7], 1, STEEL_LIGHT),
                    ([-2, -2, 7], [2, 2, 8], 1, STEEL_LIGHT),
                ],
            );
            2
        }
        Kind::Cab => {
            // Cabina de mando (+X) con asiento, consola turquesa, parabrisas y palanca móvil.
            push_boxes(
                &mut m,
                &[
                    ([-15, -16, -15], [15, -12, 15], 0, STEEL_DARK),
                    ([-13, -12, -8], [-5, -4, 8], 0, WOOD_MID),
                    ([-14, -4, -8], [-11, 5, 8], 0, WOOD_DARK),
                    ([3, -12, -12], [14, 2, 12], 0, WOOD_DARK),
                    ([3, 2, -9], [11, 6, 9], 0, TURQUOISE),
                    ([12, 2, -12], [15, 13, -9], 0, BRASS),
                    ([12, 2, 9], [15, 13, 12], 0, BRASS),
                    ([12, 13, -12], [15, 16, 12], 0, COPPER),
                    ([13, 2, -9], [14, 13, 9], 0, TURQUOISE_DEEP),
                    ([5, 6, -1], [7, 12, 1], 1, BRASS),
                    ([4, 12, -4], [8, 14, 4], 1, COPPER),
                ],
            );
            2
        }
        Kind::Rail => {
            // Vía horizontal muy baja sobre el suelo (altura 4/32 = 0.125 bloques) en +X.
            for x0 in [-14, -6, 2, 10] {
                push_box(&mut m, [x0, -16, -15], [x0 + 4, -14, 15], 0, WOOD_DARK);
            }
            push_boxes(
                &mut m,
                &[
                    ([-16, -14, -11], [16, -12, -8], 0, STEEL_LIGHT),
                    ([-16, -14, 8], [16, -12, 11], 0, STEEL_LIGHT),
                    ([-13, -14, -12], [-11, -13, -11], 0, BRASS),
                    ([-13, -14, 11], [-11, -13, 12], 0, BRASS),
                    ([11, -14, -12], [13, -13, -11], 0, BRASS),
                    ([11, -14, 11], [13, -13, 12], 0, BRASS),
                ],
            );
            1
        }
        Kind::Station => {
            // Andén bajo, mástil vertical con baliza turquesa y brazo semafórico oscilante.
            push_boxes(
                &mut m,
                &[
                    ([-15, -16, -15], [15, -10, 15], 0, WOOD_MID),
                    ([13, -10, -15], [15, -9, 15], 0, STEEL_MID),
                    ([-6, -10, -6], [6, -4, 6], 0, STEEL_DARK),
                    ([-3, -4, -3], [3, 11, 3], 0, STEEL_MID),
                    ([-5, 11, -5], [5, 12, 5], 0, BRASS),
                    ([-4, 12, -4], [4, 15, 4], 0, TURQUOISE),
                    ([-5, 15, -5], [5, 16, 5], 0, BRASS),
                    ([-4, -2, -11], [4, 4, -3], 0, WOOD_DARK),
                    ([-3, -1, -12], [3, 3, -11], 0, BRASS),
                    ([3, 5, -2], [12, 9, 2], 1, COPPER),
                    ([12, 5, -2], [16, 9, 2], 1, BRASS),
                ],
            );
            2
        }
        Kind::Engine => {
            // Locomotora (+X) con caldera, chimenea, quitapiedras, cabina y 2 ejes motrices.
            push_boxes(
                &mut m,
                &[
                    ([-15, -11, -7], [13, -8, 7], 0, STEEL_DARK),
                    ([-15, -8, -12], [13, -6, 12], 0, STEEL_DARK),
                    ([-16, -9, -3], [-15, -7, 3], 0, STEEL_MID),
                    ([13, -14, -9], [16, -11, 9], 0, STEEL_MID),
                    ([13, -11, -7], [15, -8, 7], 0, BRASS),
                    ([-2, -6, -8], [12, 7, 8], 0, STEEL_DARK),
                    ([-2, -3, -10], [12, 4, -8], 0, STEEL_DARK),
                    ([-2, -3, 8], [12, 4, 10], 0, STEEL_DARK),
                    ([3, -3, -11], [5, 4, -10], 0, BRASS),
                    ([3, -3, 10], [5, 4, 11], 0, BRASS),
                    ([3, 7, -8], [5, 8, 8], 0, BRASS),
                    ([12, -2, -3], [14, 3, 3], 0, TURQUOISE),
                    ([7, 7, -3], [11, 14, 3], 0, STEEL_MID),
                    ([6, 14, -4], [12, 16, 4], 0, BRASS),
                    ([-15, -6, -12], [-2, 4, 12], 0, WOOD_DARK),
                    ([-13, 4, -10], [-4, 12, 10], 0, TURQUOISE_DEEP),
                    ([-16, 12, -13], [-1, 15, 13], 0, COPPER),
                ],
            );
            for [x0, x1] in [[-15, -13], [-4, -2]] {
                for [z0, z1] in [[-12, -10], [10, 12]] {
                    push_box(&mut m, [x0, 4, z0], [x1, 12, z1], 0, COPPER);
                }
            }
            push_wheelset(&mut m, 7, 1);
            push_wheelset(&mut m, -9, 2);
            3
        }
        Kind::Wagon => {
            // Vagón de carga abierto (+X) con topes, caja de madera, carga interior y 2 ejes.
            push_boxes(
                &mut m,
                &[
                    ([-14, -11, -7], [14, -8, 7], 0, STEEL_DARK),
                    ([-14, -8, -12], [14, -6, 12], 0, STEEL_DARK),
                    ([14, -9, -3], [16, -7, 3], 0, STEEL_MID),
                    ([-16, -9, -3], [-14, -7, 3], 0, STEEL_MID),
                    ([-14, -6, -12], [14, 6, -10], 0, WOOD_MID),
                    ([-14, -6, 10], [14, 6, 12], 0, WOOD_MID),
                    ([12, -6, -10], [14, 6, 10], 0, WOOD_DARK),
                    ([-14, -6, -10], [-12, 6, 10], 0, WOOD_DARK),
                    ([-14, -6, -13], [-11, 7, -12], 0, BRASS),
                    ([11, -6, -13], [14, 7, -12], 0, BRASS),
                    ([-14, -6, 12], [-11, 7, 13], 0, BRASS),
                    ([11, -6, 12], [14, 7, 13], 0, BRASS),
                    ([-10, -6, -8], [-1, 3, 2], 0, WOOD_LIGHT),
                    ([2, -6, -6], [10, 2, 7], 0, TURQUOISE_DEEP),
                    ([2, 2, -6], [10, 4, 7], 0, BRASS),
                ],
            );
            push_wheelset(&mut m, 8, 1);
            push_wheelset(&mut m, -8, 2);
            3
        }
    };
    (m, bones)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::FRAC_PI_2;
    use vx_render::horizon::Depth;

    const ALL_KINDS: [Kind; KIND_COUNT] = [
        Kind::Motor,
        Kind::Shaft,
        Kind::Gear,
        Kind::Mill,
        Kind::Belt,
        Kind::Chest,
        Kind::Core,
        Kind::Anchor,
        Kind::Piston,
        Kind::Drill,
        Kind::Harvester,
        Kind::Platform,
        Kind::Wheel,
        Kind::Cab,
        Kind::Rail,
        Kind::Station,
        Kind::Engine,
        Kind::Wagon,
    ];

    fn camera_looking_neg_z(eye: Vec3, depth: Depth) -> Camera {
        let f = 1.0 / (1.2_f32 * 0.5).tan();
        let (aspect, near, far) = (16.0 / 9.0, 0.1_f32, 500.0_f32);
        let proj = Mat4::from_cols_array(&[
            f / aspect,
            0.0,
            0.0,
            0.0,
            0.0,
            f,
            0.0,
            0.0,
            0.0,
            0.0,
            far / (near - far),
            -1.0,
            0.0,
            0.0,
            (near * far) / (near - far),
            0.0,
        ]);
        let base = Camera {
            view_proj: (proj * Mat4::from_translation(-eye)).to_cols_array_2d(),
            eye: eye.to_array(),
        };
        depth.perspective(base, near, far)
    }

    #[test]
    fn all_meshes_have_valid_ccw_winding_bounds_and_bones() {
        for kind in ALL_KINDS {
            let (mesh, bones) = bake_kind(kind);
            assert!((1..=256).contains(&bones), "{kind:?}: huesos {bones}");
            assert!(!mesh.vertices.is_empty() && !mesh.indices.is_empty());
            assert_eq!(
                mesh.indices.len() % 3,
                0,
                "{kind:?}: índices no múltiplos de 3"
            );

            for (vi, v) in mesh.vertices.iter().enumerate() {
                for axis in 0..3 {
                    assert!(
                        (-16..=16).contains(&v.position[axis]),
                        "{kind:?} v[{vi}] eje {axis} fuera de [-16, 16]: {}",
                        v.position[axis]
                    );
                }
                assert!(
                    v.position[3] >= 0 && (v.position[3] as usize) < bones,
                    "{kind:?} v[{vi}] hueso inválido: {} (bones={bones})",
                    v.position[3]
                );
                let n = Vec3::new(v.normal[0].into(), v.normal[1].into(), v.normal[2].into());
                assert!(n.length_squared() > 0.0, "{kind:?} v[{vi}] normal nula");
            }

            for i in (0..mesh.indices.len()).step_by(3) {
                let to_vec = |idx: u32| {
                    let p = mesh.vertices[idx as usize].position;
                    Vec3::new(f32::from(p[0]), f32::from(p[1]), f32::from(p[2]))
                };
                let (v0, v1, v2) = (
                    to_vec(mesh.indices[i]),
                    to_vec(mesh.indices[i + 1]),
                    to_vec(mesh.indices[i + 2]),
                );
                let n0 = mesh.vertices[mesh.indices[i] as usize].normal;
                let normal = Vec3::new(f32::from(n0[0]), f32::from(n0[1]), f32::from(n0[2]));
                assert!(
                    (v1 - v0).cross(v2 - v0).dot(normal) > 0.0,
                    "{kind:?}: winding incorrecto en triángulo {i}"
                );
            }
        }
    }

    #[test]
    fn rail_is_low_profile_and_train_wheels_rest_on_bottom() {
        let (rail, _) = bake_kind(Kind::Rail);
        let min_y = rail.vertices.iter().map(|v| v.position[1]).min().unwrap();
        let max_y = rail.vertices.iter().map(|v| v.position[1]).max().unwrap();
        assert_eq!(min_y, -16, "la vía debe apoyar en el suelo");
        assert!(max_y <= -12, "la vía debe ser muy baja (max_y={max_y})");

        for kind in [Kind::Engine, Kind::Wagon] {
            let (mesh, bones) = bake_kind(kind);
            assert_eq!(bones, 3, "{kind:?}: chasis + 2 ejes de ruedas");
            let wheel_min_y = mesh
                .vertices
                .iter()
                .filter(|v| v.position[3] > 0)
                .map(|v| v.position[1])
                .min()
                .unwrap();
            assert_eq!(wheel_min_y, -16, "{kind:?}: ruedas apoyadas en y = -16");
        }
    }

    #[test]
    fn culling_discards_before_baking_by_frustum_and_distance() {
        for depth in [Depth::Standard, Depth::Reverse] {
            let cam = camera_looking_neg_z(Vec3::ZERO, depth);
            let mut visuals = Visuals::default();
            visuals.begin(&cam);

            visuals.piece(Kind::Motor, Vec3::new(0.0, 0.0, 10.0), 0.0, 0.0);
            visuals.piece(Kind::Shaft, Vec3::new(80.0, 0.0, -10.0), 0.0, 0.0);
            visuals.piece(Kind::Gear, Vec3::new(0.0, 0.0, -140.0), 0.0, 0.0);
            visuals.piece(Kind::Chest, Vec3::new(f32::NAN, 0.0, -10.0), 0.0, 0.0);

            for kind in [Kind::Motor, Kind::Shaft, Kind::Gear, Kind::Chest] {
                let batch = &visuals.batches()[kind_index(kind)];
                assert!(
                    batch.matrices.is_empty(),
                    "{kind:?} debió descartarse ({depth:?})"
                );
                assert!(
                    batch.mesh.indices.is_empty(),
                    "{kind:?} no debe hornearse si no se ve"
                );
            }

            visuals.piece(Kind::Motor, Vec3::new(-0.5, -0.5, -12.0), 0.3, 0.25);
            let motor = &visuals.batches()[kind_index(Kind::Motor)];
            assert_eq!((motor.bones, motor.matrices.len()), (2, 2));
            assert!(!motor.mesh.indices.is_empty());
        }
    }

    #[test]
    fn begin_clears_matrices_and_preserves_baked_mesh_cache() {
        let cam = camera_looking_neg_z(Vec3::ZERO, Depth::Standard);
        let mut visuals = Visuals::default();

        visuals.begin(&cam);
        visuals.piece(Kind::Wagon, Vec3::new(-0.5, -0.5, -8.0), 0.0, 0.0);
        visuals.piece(Kind::Gear, Vec3::new(-0.5, -0.5, -10.0), 0.0, 0.5);
        assert_eq!(visuals.batches().len(), KIND_COUNT);

        let gear_ptr = Arc::as_ptr(&visuals.batches()[kind_index(Kind::Gear)].mesh);
        let wagon_ptr = Arc::as_ptr(&visuals.batches()[kind_index(Kind::Wagon)].mesh);

        visuals.begin(&cam);
        assert!(visuals.batches().iter().all(|b| b.matrices.is_empty()));
        assert_eq!(
            Arc::as_ptr(&visuals.batches()[kind_index(Kind::Gear)].mesh),
            gear_ptr
        );

        visuals.piece(Kind::Gear, Vec3::new(-0.5, -0.5, -10.0), FRAC_PI_2, 0.1);
        assert_eq!(
            Arc::as_ptr(&visuals.batches()[kind_index(Kind::Gear)].mesh),
            gear_ptr
        );
        assert_eq!(
            Arc::as_ptr(&visuals.batches()[kind_index(Kind::Wagon)].mesh),
            wagon_ptr
        );
        assert_eq!(visuals.batches()[kind_index(Kind::Gear)].matrices.len(), 2);
    }

    #[test]
    fn animations_origin_centering_and_yaw_behave_deterministically() {
        let cam = camera_looking_neg_z(Vec3::ZERO, Depth::Standard);
        let mut visuals = Visuals::default();
        let origin = Vec3::new(0.0, 0.0, -10.0);

        // Pistón: retraído en 0, extendido en +X en 0.5, cerrado en 1.0.
        visuals.begin(&cam);
        for phase in [0.0, 0.5, 1.0] {
            visuals.piece(Kind::Piston, origin, 0.0, phase);
        }
        let mats = &visuals.batches()[kind_index(Kind::Piston)].matrices;
        let p0 = Mat4::from_cols_array_2d(&mats[0]).transform_point3(Vec3::ZERO);
        assert!((p0 - (origin + Vec3::splat(0.5))).length() < 1e-5);
        let h0 = Mat4::from_cols_array_2d(&mats[1]).transform_point3(Vec3::ZERO);
        let h_half = Mat4::from_cols_array_2d(&mats[3]).transform_point3(Vec3::ZERO);
        let h1 = Mat4::from_cols_array_2d(&mats[5]).transform_point3(Vec3::ZERO);
        assert!((h_half.x - h0.x - 11.0 * VOXEL_UNIT).abs() < 1e-5);
        assert!((h1 - h0).length() < 1e-5);

        // Cinta: el paquete avanza en +X con yaw = 0 y hacia -Z con yaw = PI/2.
        visuals.begin(&cam);
        visuals.piece(Kind::Belt, origin, 0.0, 0.0);
        visuals.piece(Kind::Belt, origin, 0.0, 0.75);
        visuals.piece(Kind::Belt, origin, FRAC_PI_2, 0.75);
        let belt = &visuals.batches()[kind_index(Kind::Belt)].matrices;
        let c0 = Mat4::from_cols_array_2d(&belt[2]).transform_point3(Vec3::ZERO);
        let c1 = Mat4::from_cols_array_2d(&belt[5]).transform_point3(Vec3::ZERO);
        let crot = Mat4::from_cols_array_2d(&belt[8]).transform_point3(Vec3::ZERO);
        assert!(c1.x > c0.x + 0.4 && crot.z < (origin.z + 0.5) - 0.1);

        // Todas las piezas con huesos móviles responden a `phase` y envuelven en 1.0.
        for kind in ALL_KINDS {
            visuals.begin(&cam);
            for phase in [0.0, 0.25, 1.0] {
                visuals.piece(kind, origin, 0.0, phase);
            }
            let b = &visuals.batches()[kind_index(kind)];
            assert_eq!(b.matrices.len(), b.bones * 3);
            if b.bones > 1 {
                let m0 = Mat4::from_cols_array_2d(&b.matrices[1]);
                let mq = Mat4::from_cols_array_2d(&b.matrices[b.bones + 1]);
                let m1 = Mat4::from_cols_array_2d(&b.matrices[b.bones * 2 + 1]);
                assert!(
                    (m0 - mq).to_cols_array().iter().any(|d| d.abs() > 1e-3),
                    "{kind:?}"
                );
                assert!(
                    (m0 - m1).to_cols_array().iter().all(|d| d.abs() < 1e-5),
                    "{kind:?}"
                );
            }
        }
    }
}
