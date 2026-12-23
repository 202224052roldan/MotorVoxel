//! Capa 3D local de nieve acumulada sobre superficies expuestas (rejilla 32×32).
//!
//! Emite únicamente tapas superiores y laterales visibles en un solo draw instanciado,
//! con buffer de vértices de 16 B por cara, un uniform de 48 B y una textura de ruido
//! `R8Unorm` 128×128 repetible, sin SSBO, para funcionar igual en Vulkan, DX12, Metal y
//! GL 4.3 (tanto con nubes volumétricas como en modo 2D). Todos los recursos de CPU y GPU
//! se reservan de forma perezosa.

use std::ops::Range;

use vx_render::clouds::SnowCoverFrame;
use vx_render::horizon::Depth;
use wgpu::util::DeviceExt;
use wgpu::*;

#[cfg(test)]
use crate::precipitation::encode_weather_pass;
use crate::precipitation::{DrawTarget, WeatherDraw};
use crate::DEPTH_FORMAT;

/// Lado de la rejilla local de nieve en bloques.
const GRID_SIDE: usize = 32;
/// Máscara para envolver coordenadas de mundo módulo 32.
const GRID_MASK: usize = GRID_SIDE - 1;
/// Total de celdas por fila-columna (32×32 = 1024).
const GRID_CELLS: usize = GRID_SIDE * GRID_SIDE;
/// Caras posibles por celda (tapa superior y 4 laterales).
const FACE_COUNT: usize = 5;
/// Entradas del índice inverso `cara -> instancia` (`5 × 32 × 32 = 5120`).
const FACE_SLOTS: usize = FACE_COUNT * GRID_CELLS;
/// Marca de ausencia en el índice inverso (`MAX_INSTANCES = 3008 < u16::MAX`).
const INVALID_INSTANCE: u16 = u16::MAX;
/// Espesor máximo de la capa de nieve en bloques.
const MAX_THICKNESS: f32 = 0.185;
/// Elevación mínima sobre la cara del bloque para evitar z-fighting con nieve muy fina.
const MIN_RENDER_LIFT: f32 = 0.004;
/// Espesor a partir del cual la cobertura es plena (sincronizado con `snow_cover.wgsl`).
const SOLID_THICKNESS: f32 = 0.055;
/// Altura mínima de pared lateral emitida para evitar franjas submilimétricas.
const MIN_WALL_HEIGHT: f32 = 0.001;
/// Identificadores de cara compartidos con `snow_cover.wgsl`.
const FACE_TOP: u32 = 0;
const FACE_POS_X: u32 = 1;
const FACE_NEG_X: u32 = 2;
const FACE_POS_Z: u32 = 3;
const FACE_NEG_Z: u32 = 4;
const SIDE_FACES: [(u32, isize, isize); 4] = [
    (FACE_POS_X, 1, 0),
    (FACE_NEG_X, -1, 0),
    (FACE_POS_Z, 0, 1),
    (FACE_NEG_Z, 0, -1),
];
/// Máximo exacto de quads: 1024 tapas + a lo sumo 1 lateral por cada arista interna (2 × 32 × 31).
const MAX_INSTANCES: usize = GRID_CELLS + 2 * GRID_SIDE * (GRID_SIDE - 1);
/// Palabras de 64 bits para rastrear instancias sucias (`3008 / 64 = 47` exacto).
const DIRTY_WORDS: usize = MAX_INSTANCES.div_ceil(64);
/// Distancia máxima entre dos índices sucios agrupados en una escritura GPU.
const MERGE_GAP: usize = 8;
/// Tope de escrituras parciales antes de caer a una única subida completa.
const MAX_UPLOAD_RANGES: usize = 8;
/// Lado de la textura de ruido `R8Unorm` repetible muestreada por `snow_cover.wgsl`.
const NOISE_SIZE: usize = 128;
const NOISE_SIZE_U32: u32 = NOISE_SIZE as u32;
const NOISE_TEXELS: usize = NOISE_SIZE * NOISE_SIZE;

/// Uniform de 48 B compartido con `snow_cover.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
struct SnowParams {
    light: [f32; 4],
    origin_f: [f32; 4],
    origin_i: [u32; 4],
}

/// Instancia GPU de 16 B: una cara visible (tapa o lateral) de una celda de la rejilla.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
struct SnowInstance {
    /// `[bottom_y, top_y, thickness, code]`, donde `code = sx | (sz << 5) | (face << 10)`
    /// con `sx`/`sz` en coordenadas de mundo módulo 32 (≤ 5119).
    geom: [f32; 4],
}

impl SnowInstance {
    fn same_bits(self, other: Self) -> bool {
        self.geom[0].to_bits() == other.geom[0].to_bits()
            && self.geom[1].to_bits() == other.geom[1].to_bits()
            && self.geom[2].to_bits() == other.geom[2].to_bits()
            && self.geom[3].to_bits() == other.geom[3].to_bits()
    }
}

const _: () = assert!(size_of::<SnowParams>() == 48);
const _: () = assert!(size_of::<SnowInstance>() == 16);

const INSTANCE_ATTRIBUTES: [VertexAttribute; 1] = [VertexAttribute {
    offset: 0,
    shader_location: 0,
    format: VertexFormat::Float32x4,
}];

/// Estado saneado de una columna de la rejilla 32×32.
#[derive(Clone, Copy, Debug, PartialEq)]
struct SnowCell {
    /// Y de la superficie superior del bloque (`f32::NEG_INFINITY` si no hay columna).
    surface_y: f32,
    /// Espesor acotado en `0.0..=MAX_THICKNESS`.
    thickness: f32,
}

impl SnowCell {
    const EMPTY: Self = Self {
        surface_y: f32::NEG_INFINITY,
        thickness: 0.0,
    };

    fn has_snow(self) -> bool {
        self.surface_y.is_finite() && self.thickness > 0.0
    }

    fn top_y(self) -> f32 {
        self.surface_y + effective_height(self.thickness)
    }

    fn same_bits(self, other: Self) -> bool {
        self.surface_y.to_bits() == other.surface_y.to_bits()
            && self.thickness.to_bits() == other.thickness.to_bits()
    }
}

struct GpuResources {
    pipeline: RenderPipeline,
    params_buf: Buffer,
    instances_buf: Buffer,
    bind_group: BindGroup,
    format: TextureFormat,
    depth: Depth,
    quality: bool,
}

/// Estado CPU cacheado y recursos GPU perezosos para la nieve acumulada local.
#[derive(Default)]
pub(crate) struct SnowCover {
    active: bool,
    has_cells: bool,
    origin: [i32; 2],
    light: [f32; 3],
    cells: Option<Box<[SnowCell; GRID_CELLS]>>,
    face_index: Option<Box<[u16; FACE_SLOTS]>>,
    instances: Vec<SnowInstance>,
    instance_count: u32,
    mesh_dirty: bool,
    full_upload: bool,
    dirty_instances: DirtyInstances,
    last_params: Option<SnowParams>,
    gpu: Option<GpuResources>,
}

impl SnowCover {
    fn deactivate(&mut self) {
        self.active = false;
        self.has_cells = false;
        self.instance_count = 0;
        self.mesh_dirty = false;
        self.full_upload = false;
        self.dirty_instances.clear();
    }

    fn upload_plan(&self, force_full: bool) -> UploadPlan {
        self.dirty_instances
            .plan(self.instance_count as usize, self.full_upload || force_full)
    }

    /// Actualiza la rejilla de nieve acumulada.
    ///
    /// `None` apaga el dibujo sin liberar los buffers cacheados; el siguiente `Some`
    /// traerá celdas nuevas. Cuando `frame.cells` es `None`, reutiliza la rejilla y el
    /// origen previos y solo actualiza la iluminación.
    pub(crate) fn update(&mut self, frame: Option<SnowCoverFrame<'_>>) {
        let Some(frame) = frame else {
            self.deactivate();
            return;
        };

        self.light = frame.light.map(sanitize_light);

        if let Some(incoming) = frame.cells {
            if incoming.len() != GRID_CELLS {
                self.active = self.has_cells && self.instance_count > 0;
                return;
            }
            let dx = i64::from(frame.origin[0]) - i64::from(self.origin[0]);
            let dz = i64::from(frame.origin[1]) - i64::from(self.origin[1]);
            let mut full_rebuild =
                !self.has_cells || dx.abs() >= GRID_SIDE as i64 || dz.abs() >= GRID_SIDE as i64;
            let (has_any, dirty_cells) = if let Some(target) = self.cells.as_deref_mut() {
                scan_cells(target, incoming, frame.origin, dx, dz, full_rebuild)
            } else {
                // Buffer en pila para sanear una sola vez y no reservar heap si no hay nieve.
                let mut stage = [SnowCell::EMPTY; GRID_CELLS];
                let (has_any, _) = scan_cells(&mut stage, incoming, frame.origin, 0, 0, true);
                if !has_any {
                    self.deactivate();
                    return;
                }
                self.cells = Some(Box::new(stage));
                full_rebuild = true;
                (true, [0u32; GRID_SIDE])
            };
            if !has_any {
                self.deactivate();
                return;
            }
            let Some(target) = self.cells.as_deref() else {
                return;
            };
            let index = self
                .face_index
                .get_or_insert_with(|| Box::new([INVALID_INSTANCE; FACE_SLOTS]));
            // Un cambio de espesor en todo el manto invalida las tapas a la vez.
            // En ese caso una sola pasada evita reconciliar cada cara dos veces.
            full_rebuild |= dx == 0 && dz == 0 && dirty_cells.iter().all(|&row| row == u32::MAX);
            if full_rebuild {
                build_instances_for_origin(target, frame.origin, &mut self.instances, Some(index));
                self.dirty_instances.clear();
                self.full_upload = true;
                self.mesh_dirty = true;
            } else {
                let mut instances_changed = false;
                // Dos pasadas (bajas/ediciones, luego altas) evitan superar MAX_INSTANCES al invertir aristas.
                for pass in [ReconcilePass::RemoveOrUpdate, ReconcilePass::Insert] {
                    for (lz, &row_bits) in dirty_cells.iter().enumerate() {
                        let mut bits = row_bits;
                        while bits != 0 {
                            let lx = bits.trailing_zeros() as usize;
                            bits &= bits - 1;
                            for_each_cell_face(target, frame.origin, lx, lz, |code, desired| {
                                if reconcile_face(
                                    &mut self.instances,
                                    index,
                                    &mut self.dirty_instances,
                                    code,
                                    desired,
                                    pass,
                                ) {
                                    instances_changed = true;
                                }
                            });
                        }
                    }
                }
                if instances_changed {
                    self.mesh_dirty = true;
                }
            }
            self.origin = frame.origin;
            self.has_cells = true;
            self.instance_count = self.instances.len() as u32;
        }

        self.active = self.has_cells && self.instance_count > 0;
    }

    /// Prepara recursos GPU y subidas parciales, devolviendo el draw si hay nieve visible.
    ///
    /// Si no hay nieve visible no crea recursos GPU.
    pub(crate) fn prepare(
        &mut self,
        device: &Device,
        queue: &Queue,
        target: DrawTarget<'_>,
    ) -> Option<WeatherDraw<'_>> {
        if !self.active || self.instance_count == 0 {
            return None;
        }
        let mut upload_params = false;
        let recreated = self.gpu.as_ref().is_none_or(|gpu| {
            gpu.format != target.format
                || gpu.depth != target.depth
                || gpu.quality != target.quality
        });
        if recreated {
            let created = create_gpu(
                device,
                queue,
                target.camera_layout,
                target.format,
                target.depth,
                target.quality,
            );
            self.gpu = Some(created);
            upload_params = true;
        }
        // Calculamos y limpiamos el estado CPU antes de retener el préstamo de `self.gpu`.
        let params = self.build_params();
        let params_changed = upload_params || self.last_params != Some(params);
        if params_changed {
            self.last_params = Some(params);
        }
        let upload_plan = if recreated || self.mesh_dirty {
            let plan = self.upload_plan(recreated);
            self.dirty_instances.clear();
            self.full_upload = false;
            self.mesh_dirty = false;
            plan
        } else {
            UploadPlan::None
        };
        let gpu = self.gpu.as_ref()?;
        match upload_plan {
            UploadPlan::None => {}
            UploadPlan::Full => {
                let count = self.instance_count as usize;
                queue.write_buffer(
                    &gpu.instances_buf,
                    0,
                    bytemuck::cast_slice(&self.instances[..count]),
                );
            }
            UploadPlan::Ranges {
                ranges,
                count: range_count,
            } => {
                for range in &ranges[..range_count] {
                    let offset = (range.start * size_of::<SnowInstance>()) as u64;
                    queue.write_buffer(
                        &gpu.instances_buf,
                        offset,
                        bytemuck::cast_slice(&self.instances[range.start..range.end]),
                    );
                }
            }
        }
        if params_changed {
            queue.write_buffer(&gpu.params_buf, 0, bytemuck::bytes_of(&params));
        }

        let byte_len = u64::from(self.instance_count) * size_of::<SnowInstance>() as u64;
        Some(WeatherDraw {
            pipeline: &gpu.pipeline,
            bind_group: &gpu.bind_group,
            vertex_buffer: Some(gpu.instances_buf.slice(..byte_len)),
            vertex_count: 6,
            instance_count: self.instance_count,
        })
    }

    /// Graba un único draw instanciado respetando la profundidad del terreno.
    ///
    /// Si no hay nieve visible no crea recursos GPU ni abre ningún pase de render.
    #[cfg(test)]
    pub(crate) fn draw(
        &mut self,
        device: &Device,
        queue: &Queue,
        encoder: &mut CommandEncoder,
        target: DrawTarget<'_>,
    ) {
        let draw = self.prepare(device, queue, target);
        encode_weather_pass(encoder, target, &[draw]);
    }

    #[cfg(test)]
    pub(crate) fn has_gpu(&self) -> bool {
        self.gpu.is_some()
    }

    fn build_params(&self) -> SnowParams {
        SnowParams {
            light: [self.light[0], self.light[1], self.light[2], 0.0],
            origin_f: [self.origin[0] as f32, self.origin[1] as f32, 0.0, 0.0],
            origin_i: [self.origin[0] as u32, self.origin[1] as u32, 0, 0],
        }
    }
}

fn normalize_zero(value: f32) -> f32 {
    if value == 0.0 {
        0.0
    } else {
        value
    }
}

fn sanitize_light(value: f32) -> f32 {
    if value.is_finite() && value > 0.0 {
        value
    } else {
        0.0
    }
}

fn sanitize_cell(raw: [f32; 2]) -> SnowCell {
    let surface_y = raw[0];
    let thickness = raw[1];
    if !surface_y.is_finite() {
        return SnowCell::EMPTY;
    }
    let clean_t = if thickness.is_finite() && thickness > 0.0 {
        thickness.min(MAX_THICKNESS)
    } else {
        0.0
    };
    SnowCell {
        surface_y: normalize_zero(surface_y),
        thickness: clean_t,
    }
}

/// Mapea `(0.0, MAX_THICKNESS]` de forma monótona a `(MIN_RENDER_LIFT, MAX_THICKNESS]`.
fn effective_height(thickness: f32) -> f32 {
    let t = (thickness / MAX_THICKNESS).clamp(0.0, 1.0);
    MIN_RENDER_LIFT + (MAX_THICKNESS - MIN_RENDER_LIFT) * t
}

/// Bitset compacto de instancias pendientes de subir a la GPU sin reservar heap.
struct DirtyInstances([u64; DIRTY_WORDS]);

impl Default for DirtyInstances {
    fn default() -> Self {
        Self([0; DIRTY_WORDS])
    }
}

impl DirtyInstances {
    fn clear(&mut self) {
        self.0 = [0; DIRTY_WORDS];
    }

    fn mark(&mut self, index: usize) {
        debug_assert!(
            index < MAX_INSTANCES,
            "índice de instancia sucia fuera de rango: {} >= {}",
            index,
            MAX_INSTANCES
        );
        self.0[index / 64] |= 1u64 << (index % 64);
    }

    fn plan(&self, len: usize, full: bool) -> UploadPlan {
        if len == 0 {
            return UploadPlan::None;
        }
        if full {
            return UploadPlan::Full;
        }
        let mut ranges = std::array::from_fn(|_| 0..0);
        let mut count = 0usize;
        let mut uploaded = 0usize;
        let mut current: Option<(usize, usize)> = None;

        for (word_idx, &word) in self.0.iter().enumerate() {
            let base = word_idx * 64;
            if base >= len {
                break;
            }
            let mut bits = word;
            let valid = len - base;
            if valid < 64 {
                bits &= (1u64 << valid) - 1;
            }
            while bits != 0 {
                let tz = bits.trailing_zeros() as usize;
                let idx = base + tz;
                let shifted = bits >> tz;
                let run_end = tz + (!shifted).trailing_zeros() as usize;
                let end = (base + run_end).min(len);
                bits = if run_end == 64 {
                    0
                } else {
                    bits & !((1u64 << run_end) - 1)
                };

                if let Some((start, cur_end)) = current {
                    // cur_end es exclusivo, el último índice sucio es cur_end - 1.
                    if idx < cur_end + MERGE_GAP {
                        current = Some((start, end));
                        continue;
                    }
                    uploaded += cur_end - start;
                    if count == MAX_UPLOAD_RANGES {
                        return UploadPlan::Full;
                    }
                    ranges[count] = start..cur_end;
                    count += 1;
                }
                current = Some((idx, end));
            }
        }

        if let Some((start, cur_end)) = current {
            uploaded += cur_end - start;
            if count == MAX_UPLOAD_RANGES {
                return UploadPlan::Full;
            }
            ranges[count] = start..cur_end;
            count += 1;
        }

        if count == 0 {
            UploadPlan::None
        } else if uploaded * 2 >= len {
            UploadPlan::Full
        } else {
            UploadPlan::Ranges { ranges, count }
        }
    }
}

enum UploadPlan {
    None,
    Full,
    Ranges {
        ranges: [Range<usize>; MAX_UPLOAD_RANGES],
        count: usize,
    },
}

#[derive(Clone, Copy)]
enum ReconcilePass {
    RemoveOrUpdate,
    Insert,
}

fn world_coords(origin: [i32; 2], lx: usize, lz: usize) -> (usize, usize) {
    (
        (origin[0] as u32).wrapping_add(lx as u32) as usize & GRID_MASK,
        (origin[1] as u32).wrapping_add(lz as u32) as usize & GRID_MASK,
    )
}

fn mark_dirty_with_neighbors(dirty: &mut [u32; GRID_SIDE], lx: usize, lz: usize) {
    dirty[lz] |= 1u32 << lx;
    if lx > 0 {
        dirty[lz] |= 1u32 << (lx - 1);
    }
    if lx + 1 < GRID_SIDE {
        dirty[lz] |= 1u32 << (lx + 1);
    }
    if lz > 0 {
        dirty[lz - 1] |= 1u32 << lx;
    }
    if lz + 1 < GRID_SIDE {
        dirty[lz + 1] |= 1u32 << lx;
    }
}

/// Sanea cada celda entrante una sola vez, la almacena en su slot circular y marca las celdas sucias.
fn scan_cells(
    target: &mut [SnowCell; GRID_CELLS],
    incoming: &[[f32; 2]],
    origin: [i32; 2],
    dx: i64,
    dz: i64,
    full_rebuild: bool,
) -> (bool, [u32; GRID_SIDE]) {
    let mut has_any = false;
    let mut dirty_cells = [0u32; GRID_SIDE];
    for lz in 0..GRID_SIDE {
        let row = lz * GRID_SIDE;
        for lx in 0..GRID_SIDE {
            let clean = sanitize_cell(incoming[row + lx]);
            has_any |= clean.has_snow();
            let (sx, sz) = world_coords(origin, lx, lz);
            let dst = &mut target[sz * GRID_SIDE + sx];
            if full_rebuild {
                *dst = clean;
                continue;
            }
            let changed = !dst.same_bits(clean);
            if changed {
                *dst = clean;
            }
            let old_lx = lx as i64 + dx;
            let old_lz = lz as i64 + dz;
            let in_old =
                (0..GRID_SIDE as i64).contains(&old_lx) && (0..GRID_SIDE as i64).contains(&old_lz);
            if changed || !in_old {
                mark_dirty_with_neighbors(&mut dirty_cells, lx, lz);
            } else if (old_lx > 0) != (lx > 0)
                || (old_lx + 1 < GRID_SIDE as i64) != (lx + 1 < GRID_SIDE)
                || (old_lz > 0) != (lz > 0)
                || (old_lz + 1 < GRID_SIDE as i64) != (lz + 1 < GRID_SIDE)
            {
                // El valor coincide, pero la celda ganó o perdió un borde exterior.
                dirty_cells[lz] |= 1u32 << lx;
            }
        }
    }
    (has_any, dirty_cells)
}

fn face_code(sx: usize, sz: usize, face: u32) -> usize {
    sx | (sz << 5) | ((face as usize) << 10)
}

fn decode_code_index(code: f32) -> usize {
    (code + 0.5) as usize
}

#[cfg(test)]
fn pack_cell_face(lx: usize, lz: usize, face: u32) -> f32 {
    face_code(lx, lz, face) as f32
}

/// Devuelve la base visible de una pared lateral hacia `neighbor`, o `None` si queda oculta.
fn side_wall_bottom(cell: SnowCell, top_y: f32, neighbor: SnowCell) -> Option<f32> {
    if neighbor.surface_y.is_finite() && neighbor.surface_y >= top_y {
        return None;
    }
    let bottom_y = if neighbor.has_snow() {
        let nb_top = neighbor.top_y();
        if nb_top >= top_y - MIN_WALL_HEIGHT {
            return None;
        }
        // Mientras la nieve vecina siga siendo parcial, la pared baja hasta el bloque para no flotar.
        if neighbor.thickness >= SOLID_THICKNESS {
            nb_top.max(cell.surface_y)
        } else {
            cell.surface_y
        }
    } else if neighbor.surface_y.is_finite() {
        neighbor.surface_y.max(cell.surface_y)
    } else {
        cell.surface_y
    };
    if top_y - bottom_y < MIN_WALL_HEIGHT {
        return None;
    }
    Some(bottom_y)
}

/// Genera en orden estable las 5 caras posibles de la celda local `(lx, lz)` usando slots `mundo & 31`.
fn for_each_cell_face(
    cells: &[SnowCell; GRID_CELLS],
    origin: [i32; 2],
    lx: usize,
    lz: usize,
    mut emit: impl FnMut(usize, Option<SnowInstance>),
) {
    let (sx, sz) = world_coords(origin, lx, lz);
    let cell = cells[sz * GRID_SIDE + sx];
    let has_snow = cell.has_snow();
    let top_y = if has_snow { cell.top_y() } else { 0.0 };

    let top_code = face_code(sx, sz, FACE_TOP);
    emit(
        top_code,
        has_snow.then_some(SnowInstance {
            geom: [cell.surface_y, top_y, cell.thickness, top_code as f32],
        }),
    );

    // En el borde exterior de la rejilla `edge_fade` es 0.0 exacto: no hacen falta paredes.
    for (face, dx, dz) in SIDE_FACES {
        let code = face_code(sx, sz, face);
        let nx = lx as isize + dx;
        let nz = lz as isize + dz;
        let inst = if has_snow
            && (0..GRID_SIDE as isize).contains(&nx)
            && (0..GRID_SIDE as isize).contains(&nz)
        {
            let nsx = sx.wrapping_add_signed(dx) & GRID_MASK;
            let nsz = sz.wrapping_add_signed(dz) & GRID_MASK;
            side_wall_bottom(cell, top_y, cells[nsz * GRID_SIDE + nsx]).map(|bottom_y| {
                SnowInstance {
                    geom: [bottom_y, top_y, cell.thickness, code as f32],
                }
            })
        } else {
            None
        };
        emit(code, inst);
    }
}

fn reconcile_face(
    instances: &mut Vec<SnowInstance>,
    face_index: &mut [u16; FACE_SLOTS],
    dirty: &mut DirtyInstances,
    code: usize,
    desired: Option<SnowInstance>,
    pass: ReconcilePass,
) -> bool {
    let slot = face_index[code];
    match (pass, desired, slot) {
        (ReconcilePass::RemoveOrUpdate, Some(inst), pos) if pos != INVALID_INSTANCE => {
            let pos = pos as usize;
            if instances[pos].same_bits(inst) {
                false
            } else {
                instances[pos] = inst;
                dirty.mark(pos);
                true
            }
        }
        (ReconcilePass::RemoveOrUpdate, None, pos) if pos != INVALID_INSTANCE => {
            let pos = pos as usize;
            face_index[code] = INVALID_INSTANCE;
            instances.swap_remove(pos);
            if let Some(moved) = instances.get(pos) {
                face_index[decode_code_index(moved.geom[3])] = pos as u16;
                dirty.mark(pos);
            }
            true
        }
        (ReconcilePass::Insert, Some(inst), INVALID_INSTANCE) => {
            let pos = instances.len();
            debug_assert!(
                pos < MAX_INSTANCES,
                "exceso de instancias de nieve: {} >= {}",
                pos,
                MAX_INSTANCES
            );
            face_index[code] = pos as u16;
            instances.push(inst);
            dirty.mark(pos);
            true
        }
        _ => false,
    }
}

/// Reconstruye tapas y laterales visibles reutilizando la capacidad de `out` y opcionalmente `face_index`.
fn build_instances_for_origin(
    cells: &[SnowCell; GRID_CELLS],
    origin: [i32; 2],
    out: &mut Vec<SnowInstance>,
    mut face_index: Option<&mut [u16; FACE_SLOTS]>,
) {
    out.clear();
    out.reserve(MAX_INSTANCES);
    if let Some(index) = face_index.as_deref_mut() {
        index.fill(INVALID_INSTANCE);
    }
    for lz in 0..GRID_SIDE {
        for lx in 0..GRID_SIDE {
            for_each_cell_face(cells, origin, lx, lz, |code, inst| {
                if let Some(inst) = inst {
                    if let Some(index) = face_index.as_deref_mut() {
                        index[code] = out.len() as u16;
                    }
                    out.push(inst);
                }
            });
        }
    }
    debug_assert!(
        out.len() <= MAX_INSTANCES,
        "exceso de instancias de nieve: {} > {}",
        out.len(),
        MAX_INSTANCES
    );
}

#[cfg(test)]
fn build_instances(cells: &[SnowCell; GRID_CELLS], out: &mut Vec<SnowInstance>) {
    build_instances_for_origin(cells, [0, 0], out, None);
}

fn is_hdr_format(format: TextureFormat) -> bool {
    matches!(
        format,
        TextureFormat::Rgba16Float | TextureFormat::Rgba32Float | TextureFormat::Rg11b10Ufloat
    )
}

fn build_shader_source(format: TextureFormat, quality: bool) -> String {
    if is_hdr_format(format) {
        format!(
            "fn finish_snow(rgb: vec3<f32>, pixel: vec2<f32>) -> vec3<f32> {{\n    let _unused = pixel;\n    return max(rgb, vec3<f32>(0.0));\n}}\n{}",
            include_str!("snow_cover.wgsl"),
        )
    } else if quality {
        format!(
            "{}\n{}\nfn finish_snow(rgb: vec3<f32>, pixel: vec2<f32>) -> vec3<f32> {{\n    var color = max(rgb, vec3<f32>(0.0));\n    if quality_on(QUALITY_TONEMAP) {{ color = tonemap_shoulder(color); }}\n    if quality_on(QUALITY_DITHER) {{ color = apply_dither_fast(color, pixel); }}\n    return color;\n}}\n{}",
            include_str!("atmosphere_common.wgsl"),
            include_str!("quality.wgsl"),
            include_str!("snow_cover.wgsl"),
        )
    } else {
        // Mismo hombro suave y dither IGN que `precipitation.rs` y `lightning.rs` en SDR.
        format!(
            "fn finish_snow(rgb: vec3<f32>, pixel: vec2<f32>) -> vec3<f32> {{\n    let knee = 0.6;\n    let span = 0.4;\n    let xr = max(rgb.r, 0.0);\n    let xg = max(rgb.g, 0.0);\n    let xb = max(rgb.b, 0.0);\n    let color = vec3<f32>(\n        select(knee + span * (1.0 - exp(-(xr - knee) / span)), xr, xr <= knee),\n        select(knee + span * (1.0 - exp(-(xg - knee) / span)), xg, xg <= knee),\n        select(knee + span * (1.0 - exp(-(xb - knee) / span)), xb, xb <= knee),\n    );\n    let inner = fract(dot(pixel, vec2<f32>(0.06711056, 0.00583715)));\n    let noise = (fract(52.982919 * inner) - 0.5) / 255.0;\n    let slope = 2.0 * max(sqrt(max(color, vec3<f32>(0.0))), vec3<f32>(0.0387));\n    return max(color + slope * noise, vec3<f32>(0.0));\n}}\n{}",
            include_str!("snow_cover.wgsl"),
        )
    }
}

/// Hash entero determinista para poblar cada texel de la tabla repetible 128×128.
fn noise_texel(x: u32, z: u32) -> u8 {
    let mut h = x.wrapping_mul(0x9e37_79b1) ^ z.wrapping_mul(0x85eb_ca77) ^ 0x27d4_eb2d;
    h ^= h >> 16;
    h = h.wrapping_mul(0x7feb_352d);
    h ^= h >> 15;
    h = h.wrapping_mul(0x846c_a68b);
    h ^= h >> 16;
    (h >> 24) as u8
}

/// Genera los texeles `R8Unorm` (128×128, fila-mayor) usados por las dos octavas del manto.
fn build_noise_texture() -> Vec<u8> {
    let mut texels = Vec::with_capacity(NOISE_TEXELS);
    for z in 0..NOISE_SIZE_U32 {
        for x in 0..NOISE_SIZE_U32 {
            texels.push(noise_texel(x, z));
        }
    }
    texels
}

fn create_noise_resources(device: &Device, queue: &Queue) -> (TextureView, Sampler) {
    let texels = build_noise_texture();
    let size = Extent3d {
        width: NOISE_SIZE_U32,
        height: NOISE_SIZE_U32,
        depth_or_array_layers: 1,
    };
    let texture = device.create_texture(&TextureDescriptor {
        label: Some("snow_cover noise"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: TextureFormat::R8Unorm,
        usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
        view_formats: &[],
    });
    queue.write_texture(
        TexelCopyTextureInfo {
            texture: &texture,
            mip_level: 0,
            origin: Origin3d::ZERO,
            aspect: TextureAspect::All,
        },
        &texels,
        TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(NOISE_SIZE_U32),
            rows_per_image: None,
        },
        size,
    );
    let view = texture.create_view(&TextureViewDescriptor::default());
    let sampler = device.create_sampler(&SamplerDescriptor {
        label: Some("snow_cover noise"),
        address_mode_u: AddressMode::Repeat,
        address_mode_v: AddressMode::Repeat,
        address_mode_w: AddressMode::Repeat,
        mag_filter: FilterMode::Linear,
        min_filter: FilterMode::Linear,
        mipmap_filter: MipmapFilterMode::Nearest,
        lod_min_clamp: 0.0,
        lod_max_clamp: 0.0,
        ..Default::default()
    });
    (view, sampler)
}

fn create_gpu(
    device: &Device,
    queue: &Queue,
    camera_layout: &BindGroupLayout,
    format: TextureFormat,
    depth: Depth,
    quality: bool,
) -> GpuResources {
    let params_init = SnowParams {
        light: [0.0; 4],
        origin_f: [0.0; 4],
        origin_i: [0; 4],
    };
    let params_buf = device.create_buffer_init(&util::BufferInitDescriptor {
        label: Some("snow_cover params"),
        contents: bytemuck::bytes_of(&params_init),
        usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
    });
    let instances_buf = device.create_buffer(&BufferDescriptor {
        label: Some("snow_cover instances"),
        size: (MAX_INSTANCES * size_of::<SnowInstance>()) as u64,
        usage: BufferUsages::VERTEX | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let (noise_view, noise_sampler) = create_noise_resources(device, queue);
    let layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
        label: Some("snow_cover"),
        entries: &[
            BindGroupLayoutEntry {
                binding: 0,
                visibility: ShaderStages::VERTEX_FRAGMENT,
                count: None,
                ty: BindingType::Buffer {
                    ty: BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: std::num::NonZeroU64::new(size_of::<SnowParams>() as u64),
                },
            },
            BindGroupLayoutEntry {
                binding: 1,
                visibility: ShaderStages::FRAGMENT,
                count: None,
                ty: BindingType::Texture {
                    sample_type: TextureSampleType::Float { filterable: true },
                    view_dimension: TextureViewDimension::D2,
                    multisampled: false,
                },
            },
            BindGroupLayoutEntry {
                binding: 2,
                visibility: ShaderStages::FRAGMENT,
                count: None,
                ty: BindingType::Sampler(SamplerBindingType::Filtering),
            },
        ],
    });
    let bind_group = device.create_bind_group(&BindGroupDescriptor {
        label: Some("snow_cover"),
        layout: &layout,
        entries: &[
            BindGroupEntry {
                binding: 0,
                resource: params_buf.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 1,
                resource: BindingResource::TextureView(&noise_view),
            },
            BindGroupEntry {
                binding: 2,
                resource: BindingResource::Sampler(&noise_sampler),
            },
        ],
    });
    let shader = device.create_shader_module(ShaderModuleDescriptor {
        label: Some("snow_cover.wgsl"),
        source: ShaderSource::Wgsl(build_shader_source(format, quality).into()),
    });
    let pipeline_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
        label: Some("snow_cover"),
        bind_group_layouts: &[Some(camera_layout), Some(&layout)],
        immediate_size: 0,
    });
    let reversed = matches!(depth, Depth::Reverse);
    let pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
        label: Some("snow_cover"),
        layout: Some(&pipeline_layout),
        vertex: VertexState {
            module: &shader,
            entry_point: Some("vs_snow_cover"),
            compilation_options: Default::default(),
            buffers: &[Some(VertexBufferLayout {
                array_stride: size_of::<SnowInstance>() as u64,
                step_mode: VertexStepMode::Instance,
                attributes: &INSTANCE_ATTRIBUTES,
            })],
        },
        primitive: PrimitiveState {
            topology: PrimitiveTopology::TriangleList,
            front_face: FrontFace::Ccw,
            cull_mode: Some(Face::Back),
            ..Default::default()
        },
        depth_stencil: Some(DepthStencilState {
            format: DEPTH_FORMAT,
            depth_write_enabled: Some(false),
            depth_compare: Some(if reversed {
                CompareFunction::GreaterEqual
            } else {
                CompareFunction::LessEqual
            }),
            stencil: StencilState::default(),
            bias: DepthBiasState {
                constant: if reversed { 2 } else { -2 },
                slope_scale: if reversed { 0.5 } else { -0.5 },
                clamp: 0.0,
            },
        }),
        multisample: MultisampleState::default(),
        fragment: Some(FragmentState {
            module: &shader,
            entry_point: Some("fs_snow_cover"),
            compilation_options: Default::default(),
            targets: &[Some(ColorTargetState {
                format,
                blend: Some(BlendState::ALPHA_BLENDING),
                write_mask: ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    });
    GpuResources {
        pipeline,
        params_buf,
        instances_buf,
        bind_group,
        format,
        depth,
        quality,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::atmosphere::AtmosphereRuntime;
    use crate::{create_depth_view, test_gpu as gpu, world_pipeline};
    use vx_render::atmosphere::{AtmosphereConfig, QUALITY_DITHER, QUALITY_TONEMAP};
    use vx_render::Camera;

    fn empty_grid() -> [[f32; 2]; GRID_CELLS] {
        [[f32::NEG_INFINITY, 0.0]; GRID_CELLS]
    }

    fn cell_idx(lx: usize, lz: usize) -> usize {
        lz * GRID_SIDE + lx
    }

    fn decode_code(code: f32) -> (usize, usize, u32) {
        let bits = (code + 0.5) as u32;
        (
            (bits & 31) as usize,
            ((bits >> 5) & 31) as usize,
            bits >> 10,
        )
    }

    fn ortho_rh_reverse(half_extent: f32, near: f32, far: f32) -> [[f32; 4]; 4] {
        let scale = 1.0 / half_extent;
        let m22 = 1.0 / (far - near);
        let m32 = far / (far - near);
        [
            [scale, 0.0, 0.0, 0.0],
            [0.0, scale, 0.0, 0.0],
            [0.0, 0.0, m22, 0.0],
            [0.0, 0.0, m32, 1.0],
        ]
    }

    #[test]
    #[ignore = "medición manual en release, sin GPU"]
    fn coste_clima_cpu_instancias() {
        let mut snow = SnowCover::default();
        let flat = [[64.0, MAX_THICKNESS]; GRID_CELLS];
        let mut uploads = 0;
        let start = std::time::Instant::now();
        for x in 0..5_000 {
            snow.update(Some(SnowCoverFrame {
                origin: [x, -20],
                cells: Some(std::hint::black_box(&flat)),
                light: [1.0; 3],
            }));
            uploads += usize::from(snow.mesh_dirty);
            snow.mesh_dirty = false;
            std::hint::black_box(&snow);
        }
        println!(
            "manto plano en ns por paso {}, cambios de malla {uploads}",
            start.elapsed().as_nanos() / 5_000
        );
    }

    #[test]
    fn estado_perezoso_cache_y_apagado() {
        let mut snow = SnowCover::default();
        assert!(!snow.active);
        assert!(snow.gpu.is_none());
        assert!(snow.cells.is_none());
        assert_eq!(snow.instances.capacity(), 0);

        // Una rejilla sin nieve visible no reserva memoria ni activa el pase.
        let empty = empty_grid();
        snow.update(Some(SnowCoverFrame {
            origin: [0, 0],
            cells: Some(&empty),
            light: [1.0, 1.0, 1.0],
        }));
        assert!(!snow.active);
        assert!(snow.cells.is_none());
        assert_eq!(snow.instances.capacity(), 0);

        // Un slice con tamaño inválido se ignora sin pánico.
        snow.update(Some(SnowCoverFrame {
            origin: [5, -5],
            cells: Some(&[[64.0, 0.1]; 12]),
            light: [1.0, 1.0, 1.0],
        }));
        assert!(!snow.active);

        let mut grid = empty_grid();
        grid[cell_idx(16, 16)] = [64.0, 0.12];
        snow.update(Some(SnowCoverFrame {
            origin: [10, -20],
            cells: Some(&grid),
            light: [0.8, 0.9, 1.0],
        }));
        assert!(snow.active);
        assert!(snow.mesh_dirty);
        assert_eq!(
            snow.instance_count, 5,
            "celda aislada: 1 tapa + 4 laterales"
        );
        assert_eq!(snow.origin, [10, -20]);

        // Si el siguiente frame repite el mismo mapa, no se marca sucio de nuevo.
        snow.mesh_dirty = false;
        snow.update(Some(SnowCoverFrame {
            origin: [10, -20],
            cells: Some(&grid),
            light: [0.5, 0.5, 0.6],
        }));
        assert!(snow.active);
        assert!(!snow.mesh_dirty);
        assert_eq!(snow.light, [0.5, 0.5, 0.6]);

        // `cells: None` reutiliza la rejilla y su origen real.
        snow.update(Some(SnowCoverFrame {
            origin: [99, 99],
            cells: None,
            light: [0.2, 0.25, 0.35],
        }));
        assert!(snow.active);
        assert!(!snow.mesh_dirty);
        assert_eq!(snow.origin, [10, -20]);
        assert_eq!(snow.light, [0.2, 0.25, 0.35]);

        // `None` apaga el pase pero conserva la capacidad ya reservada.
        let cached_cap = snow.instances.capacity();
        snow.update(None);
        assert!(!snow.active);
        assert_eq!(snow.instance_count, 0);
        assert_eq!(snow.instances.capacity(), cached_cap);

        // Un `Some` con `cells: None` tras apagar no resucita datos viejos.
        snow.update(Some(SnowCoverFrame {
            origin: [10, -20],
            cells: None,
            light: [1.0, 1.0, 1.0],
        }));
        assert!(!snow.active);

        // Al volver a llegar celdas se reactiva correctamente.
        snow.update(Some(SnowCoverFrame {
            origin: [10, -20],
            cells: Some(&grid),
            light: [1.0, 1.0, 1.0],
        }));
        assert!(snow.active);
        assert!(snow.mesh_dirty);
        assert_eq!(snow.instance_count, 5);
    }

    #[test]
    fn saneado_y_altura_efectiva() {
        assert!(!sanitize_cell([f32::NEG_INFINITY, 0.18]).has_snow());
        assert!(!sanitize_cell([f32::INFINITY, 0.18]).has_snow());
        assert!(!sanitize_cell([f32::NAN, 0.18]).has_snow());
        assert!(!sanitize_cell([64.0, 0.0]).has_snow());
        assert!(!sanitize_cell([64.0, -0.5]).has_snow());
        assert!(!sanitize_cell([64.0, f32::NAN]).has_snow());

        let capped = sanitize_cell([64.0, 1.5]);
        assert_eq!(capped.thickness, MAX_THICKNESS);
        assert_eq!(capped.top_y(), 64.0 + MAX_THICKNESS);

        let thin = sanitize_cell([64.0, 0.0005]);
        assert!(thin.has_snow());
        assert!(effective_height(thin.thickness) >= MIN_RENDER_LIFT);
        assert!(effective_height(0.05) < effective_height(0.10));
        assert!(effective_height(0.10) < effective_height(MAX_THICKNESS));

        assert_eq!(sanitize_light(f32::NAN), 0.0);
        assert_eq!(sanitize_light(-1.0), 0.0);
        assert_eq!(sanitize_light(-0.0).to_bits(), 0.0_f32.to_bits());
        assert_eq!(sanitize_light(0.75), 0.75);
    }

    #[test]
    fn laterales_solo_donde_hacen_falta_y_tope_de_instancias() {
        let mut out = Vec::new();

        // Campo plano uniforme de 32×32: exactamente 1024 tapas y 0 paredes visibles.
        let flat = [sanitize_cell([64.0, MAX_THICKNESS]); GRID_CELLS];
        build_instances(&flat, &mut out);
        assert_eq!(out.len(), GRID_CELLS);
        assert!(out.iter().all(|it| decode_code(it.geom[3]).2 == FACE_TOP));

        // Desnivel de espesor en suelo plano: solo la celda más alta emite 1 lateral desde el vecino.
        let mut stepped = flat;
        stepped[cell_idx(10, 10)] = sanitize_cell([64.0, 0.10]);
        build_instances(&stepped, &mut out);
        let walls: Vec<_> = out
            .iter()
            .filter(|it| decode_code(it.geom[3]).2 != FACE_TOP)
            .collect();
        assert_eq!(
            walls.len(),
            4,
            "los cuatro vecinos más altos cierran el hueco"
        );
        for wall in walls {
            assert!((wall.geom[0] - (64.0 + effective_height(0.10))).abs() < 1.0e-5);
            assert!((wall.geom[1] - (64.0 + MAX_THICKNESS)).abs() < 1.0e-5);
        }

        // Un bloque sólido vecino más alto (sin nieve) suprime el lateral para evitar z-fighting.
        let mut walled = [SnowCell::EMPTY; GRID_CELLS];
        walled[cell_idx(16, 16)] = sanitize_cell([64.0, MAX_THICKNESS]);
        walled[cell_idx(17, 16)] = sanitize_cell([65.0, 0.0]);
        build_instances(&walled, &mut out);
        let faces: Vec<u32> = out.iter().map(|it| decode_code(it.geom[3]).2).collect();
        assert_eq!(faces.len(), 4, "debe suprimirse la pared +X junto al muro");
        assert!(!faces.contains(&FACE_POS_X));

        // Tablero de ajedrez (peor caso de aristas internas): nunca supera MAX_INSTANCES.
        let mut checker = [SnowCell::EMPTY; GRID_CELLS];
        for lz in 0..GRID_SIDE {
            for lx in 0..GRID_SIDE {
                if (lx + lz) % 2 == 0 {
                    checker[cell_idx(lx, lz)] = sanitize_cell([64.0, MAX_THICKNESS]);
                }
            }
        }
        build_instances(&checker, &mut out);
        assert!(out.len() <= MAX_INSTANCES);
        // La esquina exterior no debe emitir paredes fuera de la rejilla.
        assert!(!out.iter().any(|it| {
            let (lx, lz, face) = decode_code(it.geom[3]);
            (lx == 0 && face == FACE_NEG_X)
                || (lx == GRID_SIDE - 1 && face == FACE_POS_X)
                || (lz == 0 && face == FACE_NEG_Z)
                || (lz == GRID_SIDE - 1 && face == FACE_POS_Z)
        }));

        // Vecino con nieve parcial: la pared baja hasta la base del bloque para no flotar.
        let mut partial_edge = [SnowCell::EMPTY; GRID_CELLS];
        partial_edge[cell_idx(16, 16)] = sanitize_cell([64.0, MAX_THICKNESS]);
        partial_edge[cell_idx(17, 16)] = sanitize_cell([64.0, 0.02]);
        build_instances(&partial_edge, &mut out);
        let pos_x_wall = out
            .iter()
            .find(|it| {
                let (lx, lz, face) = decode_code(it.geom[3]);
                lx == 16 && lz == 16 && face == FACE_POS_X
            })
            .expect("falta lateral hacia celda parcial");
        assert_eq!(pos_x_wall.geom[0], 64.0);
    }

    #[test]
    fn codificacion_paquete_exacta_y_formatos() {
        for face in [FACE_TOP, FACE_POS_X, FACE_NEG_X, FACE_POS_Z, FACE_NEG_Z] {
            for lz in [0, 15, 31] {
                for lx in [0, 16, 31] {
                    let packed = pack_cell_face(lx, lz, face);
                    assert_eq!(decode_code(packed), (lx, lz, face));
                }
            }
        }
        assert!(is_hdr_format(TextureFormat::Rgba16Float));
        assert!(is_hdr_format(TextureFormat::Rgba32Float));
        assert!(is_hdr_format(TextureFormat::Rg11b10Ufloat));
        assert!(!is_hdr_format(TextureFormat::Rgba8UnormSrgb));
        assert!(!is_hdr_format(TextureFormat::Bgra8UnormSrgb));
    }

    fn flush_uploads(snow: &mut SnowCover) {
        snow.dirty_instances.clear();
        snow.full_upload = false;
        snow.mesh_dirty = false;
    }

    fn canonical_face(inst: SnowInstance, origin: [i32; 2]) -> (usize, usize, u32, [u32; 3]) {
        let (sx, sz, face) = decode_code(inst.geom[3]);
        let lx = (sx as u32).wrapping_sub(origin[0] as u32) as usize & GRID_MASK;
        let lz = (sz as u32).wrapping_sub(origin[1] as u32) as usize & GRID_MASK;
        (
            lx,
            lz,
            face,
            [
                inst.geom[0].to_bits(),
                inst.geom[1].to_bits(),
                inst.geom[2].to_bits(),
            ],
        )
    }

    fn assert_matches_full_rebuild(
        snow: &SnowCover,
        grid: &[[f32; 2]; GRID_CELLS],
        origin: [i32; 2],
    ) {
        let count = snow.instance_count as usize;
        assert_eq!(snow.origin, origin);
        assert_eq!(snow.instances.len(), count);
        assert!(count <= MAX_INSTANCES);

        let index = snow.face_index.as_deref().expect("falta índice inverso");
        let mapped = index.iter().filter(|&&pos| pos != INVALID_INSTANCE).count();
        assert_eq!(mapped, count, "desajuste entre face_index e instancias");
        for (pos, &inst) in snow.instances.iter().enumerate() {
            assert_eq!(
                index[decode_code_index(inst.geom[3])],
                pos as u16,
                "índice inverso inconsistente en {pos}"
            );
        }

        let mut local_cells = [SnowCell::EMPTY; GRID_CELLS];
        for (dst, &raw) in local_cells.iter_mut().zip(grid.iter()) {
            *dst = sanitize_cell(raw);
        }
        let mut expected = Vec::new();
        build_instances(&local_cells, &mut expected);

        let mut got_faces: Vec<_> = snow
            .instances
            .iter()
            .copied()
            .map(|inst| canonical_face(inst, origin))
            .collect();
        let mut exp_faces: Vec<_> = expected
            .into_iter()
            .map(|inst| canonical_face(inst, [0, 0]))
            .collect();
        got_faces.sort_unstable();
        exp_faces.sort_unstable();
        assert_eq!(got_faces, exp_faces, "origen {origin:?}");
    }

    fn sample_world_grid(
        origin: [i32; 2],
        sample: impl Fn(i64, i64) -> [f32; 2],
    ) -> [[f32; 2]; GRID_CELLS] {
        let mut grid = empty_grid();
        for lz in 0..GRID_SIDE {
            for lx in 0..GRID_SIDE {
                let wx = i64::from(origin[0]) + lx as i64;
                let wz = i64::from(origin[1]) + lz as i64;
                grid[cell_idx(lx, lz)] = sample(wx, wz);
            }
        }
        grid
    }

    #[test]
    fn paso_terreno_plano_sin_resubir_instancias() {
        let mut snow = SnowCover::default();
        let flat = [[64.0, MAX_THICKNESS]; GRID_CELLS];

        // Terreno finito sin nieve no reserva buffers en heap.
        let bare = [[64.0, 0.0]; GRID_CELLS];
        snow.update(Some(SnowCoverFrame {
            origin: [0, 0],
            cells: Some(&bare),
            light: [1.0, 1.0, 1.0],
        }));
        assert!(!snow.active);
        assert!(snow.cells.is_none());
        assert!(snow.face_index.is_none());
        assert_eq!(snow.instances.capacity(), 0);

        snow.update(Some(SnowCoverFrame {
            origin: [10, -20],
            cells: Some(&flat),
            light: [1.0, 1.0, 1.0],
        }));
        assert!(snow.mesh_dirty);
        assert!(matches!(snow.upload_plan(false), UploadPlan::Full));
        assert_matches_full_rebuild(&snow, &flat, [10, -20]);

        flush_uploads(&mut snow);
        for origin in [
            [11, -20],
            [10, -20],
            [10, -19],
            [10, -21],
            [1, -1],
            [-2, 3],
            [0, 0],
        ] {
            snow.update(Some(SnowCoverFrame {
                origin,
                cells: Some(&flat),
                light: [0.9, 0.95, 1.0],
            }));
            assert!(!snow.mesh_dirty, "origen {origin:?} no debe marcar sucio");
            assert!(
                matches!(snow.upload_plan(false), UploadPlan::None),
                "paso plano en {origin:?} no debe resubir instancias"
            );
            assert_matches_full_rebuild(&snow, &flat, origin);
        }

        // Cambio solo de luz tras limpiar no marca subidas; recrear GPU fuerza subida completa.
        snow.update(Some(SnowCoverFrame {
            origin: [99, 99],
            cells: None,
            light: [0.3, 0.4, 0.5],
        }));
        assert!(!snow.mesh_dirty);
        assert!(matches!(snow.upload_plan(false), UploadPlan::None));
        assert!(matches!(snow.upload_plan(true), UploadPlan::Full));
        assert_eq!(snow.origin, [0, 0]);
        assert_eq!(snow.light, [0.3, 0.4, 0.5]);
    }

    #[test]
    fn equivalencia_incremental_bordes_negativos_y_saltos() {
        let mut snow = SnowCover::default();
        let terrain = |wx: i64, wz: i64| {
            let h = 64 + (wx.wrapping_mul(3) + wz.wrapping_mul(5)).rem_euclid(3);
            match (wx.wrapping_mul(7) ^ wz.wrapping_mul(11)).rem_euclid(6) {
                0 => [f32::NEG_INFINITY, 0.0],
                1 => [h as f32, 0.0],
                2 => [h as f32, 0.02],
                _ => [h as f32, MAX_THICKNESS],
            }
        };

        let start = [-2, -2];
        let mut grid = sample_world_grid(start, terrain);
        snow.update(Some(SnowCoverFrame {
            origin: start,
            cells: Some(&grid),
            light: [1.0, 1.0, 1.0],
        }));
        assert_matches_full_rebuild(&snow, &grid, start);
        flush_uploads(&mut snow);

        // Pasos en ambos ejes cruzando cero y coordenadas negativas.
        for origin in [
            [-1, -2],
            [-1, -1],
            [0, -1],
            [0, 0],
            [-1, 1],
            [-2, 0],
            [-3, -1],
        ] {
            grid = sample_world_grid(origin, terrain);
            snow.update(Some(SnowCoverFrame {
                origin,
                cells: Some(&grid),
                light: [1.0, 1.0, 1.0],
            }));
            assert_matches_full_rebuild(&snow, &grid, origin);
            flush_uploads(&mut snow);
        }

        // Bordes entrantes y salientes con valores idénticos a los slots que reemplazan.
        let mut border = [[64.0, MAX_THICKNESS]; GRID_CELLS];
        border[cell_idx(0, 10)] = [66.0, MAX_THICKNESS];
        border[cell_idx(31, 10)] = [66.0, MAX_THICKNESS];
        border[cell_idx(10, 0)] = [66.0, MAX_THICKNESS];
        border[cell_idx(10, 31)] = [66.0, MAX_THICKNESS];
        border[cell_idx(1, 12)] = [66.0, MAX_THICKNESS];
        border[cell_idx(30, 12)] = [66.0, MAX_THICKNESS];
        border[cell_idx(12, 1)] = [66.0, MAX_THICKNESS];
        border[cell_idx(12, 30)] = [66.0, MAX_THICKNESS];
        let mut origin = [-5, -5];
        snow.update(Some(SnowCoverFrame {
            origin,
            cells: Some(&border),
            light: [1.0, 1.0, 1.0],
        }));
        assert_matches_full_rebuild(&snow, &border, origin);
        flush_uploads(&mut snow);
        for delta in [[1, 0], [-1, 0], [0, 1], [0, -1]] {
            origin = [origin[0] + delta[0], origin[1] + delta[1]];
            snow.update(Some(SnowCoverFrame {
                origin,
                cells: Some(&border),
                light: [1.0, 1.0, 1.0],
            }));
            assert_matches_full_rebuild(&snow, &border, origin);
            flush_uploads(&mut snow);
        }

        // Varias actualizaciones (celdas + solo luz) antes del draw acumulan rangos parciales.
        let mut edited = [[64.0, MAX_THICKNESS]; GRID_CELLS];
        snow.update(Some(SnowCoverFrame {
            origin: [0, 0],
            cells: Some(&edited),
            light: [1.0, 1.0, 1.0],
        }));
        assert_matches_full_rebuild(&snow, &edited, [0, 0]);
        flush_uploads(&mut snow);

        edited[cell_idx(8, 8)] = [64.0, 0.08];
        snow.update(Some(SnowCoverFrame {
            origin: [0, 0],
            cells: Some(&edited),
            light: [1.0, 1.0, 1.0],
        }));
        snow.update(Some(SnowCoverFrame {
            origin: [50, 50],
            cells: None,
            light: [0.4, 0.5, 0.6],
        }));
        edited[cell_idx(20, 20)] = [64.0, 0.12];
        snow.update(Some(SnowCoverFrame {
            origin: [0, 0],
            cells: Some(&edited),
            light: [0.4, 0.5, 0.6],
        }));
        assert!(snow.mesh_dirty);
        assert!(matches!(snow.upload_plan(false), UploadPlan::Ranges { .. }));
        assert_matches_full_rebuild(&snow, &edited, [0, 0]);
        flush_uploads(&mut snow);

        // Salto grande (≥ 32 y extremos i32): reconstrucción y subida completa.
        for jump_origin in [[32, 0], [i32::MIN + 2, -100], [i32::MAX - 35, 100]] {
            grid = sample_world_grid(jump_origin, terrain);
            snow.update(Some(SnowCoverFrame {
                origin: jump_origin,
                cells: Some(&grid),
                light: [1.0, 1.0, 1.0],
            }));
            assert!(snow.full_upload);
            assert!(matches!(snow.upload_plan(false), UploadPlan::Full));
            assert_matches_full_rebuild(&snow, &grid, jump_origin);
            flush_uploads(&mut snow);
        }

        // Inversión en tablero lleno (3008 instancias): no rebasa MAX_INSTANCES durante la actualización.
        let checker = |flip: bool| {
            let mut g = empty_grid();
            for lz in 0..GRID_SIDE {
                for lx in 0..GRID_SIDE {
                    let high = ((lx + lz) % 2 == 0) ^ flip;
                    g[cell_idx(lx, lz)] = [if high { 65.0 } else { 64.0 }, MAX_THICKNESS];
                }
            }
            g
        };
        let mut board = checker(false);
        snow.update(Some(SnowCoverFrame {
            origin: [0, 0],
            cells: Some(&board),
            light: [1.0, 1.0, 1.0],
        }));
        assert_eq!(snow.instance_count as usize, MAX_INSTANCES);
        assert_matches_full_rebuild(&snow, &board, [0, 0]);
        flush_uploads(&mut snow);

        let inverted = checker(true);
        snow.update(Some(SnowCoverFrame {
            origin: [0, 0],
            cells: Some(&inverted),
            light: [1.0, 1.0, 1.0],
        }));
        assert_eq!(snow.instance_count as usize, MAX_INSTANCES);
        assert_matches_full_rebuild(&snow, &inverted, [0, 0]);
        flush_uploads(&mut snow);

        // Intercambio de dos celdas adyacentes sobre tablero lleno (elimina 6 paredes internas).
        board = inverted;
        board[cell_idx(10, 10)] = [65.0, MAX_THICKNESS];
        board[cell_idx(11, 10)] = [64.0, MAX_THICKNESS];
        snow.update(Some(SnowCoverFrame {
            origin: [0, 0],
            cells: Some(&board),
            light: [1.0, 1.0, 1.0],
        }));
        assert_eq!(snow.instance_count as usize, MAX_INSTANCES - 6);
        assert_matches_full_rebuild(&snow, &board, [0, 0]);

        // Apagado por rejilla vacía seguido de reactivación.
        let empty = empty_grid();
        snow.update(Some(SnowCoverFrame {
            origin: [0, 0],
            cells: Some(&empty),
            light: [1.0, 1.0, 1.0],
        }));
        assert!(!snow.active);
        assert_eq!(snow.instance_count, 0);
        assert!(!snow.mesh_dirty);
        snow.update(Some(SnowCoverFrame {
            origin: [-4, 7],
            cells: Some(&board),
            light: [1.0, 1.0, 1.0],
        }));
        assert_matches_full_rebuild(&snow, &board, [-4, 7]);
    }

    #[test]
    fn plan_de_subidas_agrupacion_y_fallback() {
        let dirty = DirtyInstances::default();
        assert!(matches!(dirty.plan(100, false), UploadPlan::None));
        assert!(matches!(dirty.plan(100, true), UploadPlan::Full));
        assert!(matches!(dirty.plan(0, true), UploadPlan::None));

        // Cercanas (≤ MERGE_GAP) se agrupan; lejanas se mantienen separadas; cruza palabra 63->64.
        let mut merged = DirtyInstances::default();
        merged.mark(10);
        merged.mark(10 + MERGE_GAP);
        merged.mark(63);
        merged.mark(64);
        let merged_end = 10 + MERGE_GAP + 1;
        match merged.plan(200, false) {
            UploadPlan::Ranges { ranges, count } => {
                assert_eq!(count, 2);
                assert_eq!(ranges[0], 10..merged_end);
                assert_eq!(ranges[1], 63..65);
            }
            _ => panic!("se esperaban 2 rangos agrupados"),
        }

        // Un hueco de MERGE_GAP + 1 separa dos rangos.
        let mut split = DirtyInstances::default();
        let split_start = 10 + MERGE_GAP + 1;
        split.mark(10);
        split.mark(split_start);
        match split.plan(200, false) {
            UploadPlan::Ranges { ranges, count } => {
                assert_eq!(count, 2);
                assert_eq!(ranges[0], 10..11);
                assert_eq!(ranges[1], split_start..split_start + 1);
            }
            _ => panic!("se esperaban 2 rangos separados"),
        }

        // Palabra llena y bits más allá de `len` (cola recortada por swap_remove) sin desbordar.
        let mut full_word = DirtyInstances::default();
        full_word.0[0] = u64::MAX;
        match full_word.plan(200, false) {
            UploadPlan::Ranges { ranges, count } => {
                assert_eq!(count, 1);
                assert_eq!(ranges[0], 0..64);
            }
            _ => panic!("se esperaba un único rango 0..64"),
        }

        let mut tail = DirtyInstances::default();
        tail.mark(80);
        assert!(matches!(tail.plan(50, false), UploadPlan::None));
        tail.mark(48);
        tail.mark(49);
        match tail.plan(50, false) {
            UploadPlan::Ranges { ranges, count } => {
                assert_eq!(count, 1);
                assert_eq!(ranges[0], 48..50);
            }
            _ => panic!("la racha debe recortarse a len"),
        }

        // Más de MAX_UPLOAD_RANGES rangos disjuntos cae a subida completa.
        let mut many = DirtyInstances::default();
        for i in 0..=MAX_UPLOAD_RANGES {
            many.mark(i * 32);
        }
        assert!(matches!(many.plan(1024, false), UploadPlan::Full));

        // Cobertura >= 50% cae a subida completa.
        let mut half = DirtyInstances::default();
        for i in 0..50 {
            half.mark(i);
        }
        assert!(matches!(half.plan(100, false), UploadPlan::Full));
    }

    #[test]
    #[ignore = "requiere adaptador wgpu"]
    fn validacion_pipeline_profundidad_y_sombreado_gpu() {
        let (device, queue) = gpu::device();
        let legacy_layout = world_pipeline::camera_bind_group_layout(&device);
        let (legacy_cam_buf, legacy_cam_bg) =
            world_pipeline::camera_bind_group(&device, &legacy_layout);
        let quality_layout = world_pipeline::camera_bind_group_layout_atmosphere_quality(&device);
        let atmo = AtmosphereRuntime::new(
            &device,
            AtmosphereConfig {
                quality_flags: QUALITY_TONEMAP | QUALITY_DITHER,
                ..AtmosphereConfig::default()
            },
        )
        .expect("atmósfera");
        let (quality_cam_buf, quality_cam_bg) =
            world_pipeline::camera_bind_group_atmosphere_quality(
                &device,
                &quality_layout,
                atmo.params(),
                atmo.frame(),
                atmo.quality(),
                atmo.emissive(),
            );

        let render_center = |format: TextureFormat,
                             depth: Depth,
                             quality: bool,
                             camera: Camera,
                             light: [f32; 3],
                             depth_clear: f32| {
            let mut snow = SnowCover::default();
            let mut grid = empty_grid();
            grid[cell_idx(16, 16)] = [64.0, MAX_THICKNESS];
            snow.update(Some(SnowCoverFrame {
                origin: [0, 0],
                cells: Some(&grid),
                light,
            }));

            let (cam_buf, cam_bg, cam_layout) = if quality {
                (&quality_cam_buf, &quality_cam_bg, &quality_layout)
            } else {
                (&legacy_cam_buf, &legacy_cam_bg, &legacy_layout)
            };
            queue.write_buffer(cam_buf, 0, bytemuck::cast_slice(&[camera.view_proj]));

            let color = device.create_texture(&TextureDescriptor {
                label: Some("snow test color"),
                size: Extent3d {
                    width: gpu::SMALL,
                    height: gpu::SMALL,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format,
                usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            let color_view = color.create_view(&TextureViewDescriptor::default());
            let depth_view = create_depth_view(&device, gpu::SMALL, gpu::SMALL);
            let readback = (format == gpu::TARGET_FORMAT).then(|| {
                device.create_buffer(&BufferDescriptor {
                    label: Some("snow test readback"),
                    size: u64::from(gpu::SMALL * gpu::SMALL * 4),
                    usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
                    mapped_at_creation: false,
                })
            });

            let mut encoder = device.create_command_encoder(&CommandEncoderDescriptor {
                label: Some("snow test"),
            });
            {
                let _clear = encoder.begin_render_pass(&RenderPassDescriptor {
                    label: Some("snow clear"),
                    color_attachments: &[Some(RenderPassColorAttachment {
                        view: &color_view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: Operations {
                            load: LoadOp::Clear(Color::BLACK),
                            store: StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: Some(RenderPassDepthStencilAttachment {
                        view: &depth_view,
                        depth_ops: Some(Operations {
                            load: LoadOp::Clear(depth_clear),
                            store: StoreOp::Store,
                        }),
                        stencil_ops: None,
                    }),
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
            }
            snow.draw(
                &device,
                &queue,
                &mut encoder,
                DrawTarget {
                    color: &color_view,
                    depth_view: &depth_view,
                    camera_bg: cam_bg,
                    camera_layout: cam_layout,
                    format,
                    depth,
                    quality,
                    camera,
                },
            );
            if let Some(buf) = &readback {
                encoder.copy_texture_to_buffer(
                    TexelCopyTextureInfo {
                        texture: &color,
                        mip_level: 0,
                        origin: Origin3d::ZERO,
                        aspect: TextureAspect::All,
                    },
                    TexelCopyBufferInfo {
                        buffer: buf,
                        layout: TexelCopyBufferLayout {
                            offset: 0,
                            bytes_per_row: Some(gpu::SMALL * 4),
                            rows_per_image: Some(gpu::SMALL),
                        },
                    },
                    Extent3d {
                        width: gpu::SMALL,
                        height: gpu::SMALL,
                        depth_or_array_layers: 1,
                    },
                );
            }
            queue.submit([encoder.finish()]);
            readback.map(|buf| {
                let bytes = gpu::map_read(&device, &buf);
                gpu::pixel(&bytes, gpu::SMALL, gpu::SMALL / 2, gpu::SMALL / 2)
            })
        };

        let top_eye = [16.5, 70.0, 16.5];
        let top_view = gpu::look_at_rh(top_eye, [16.5, 64.185, 16.5], [0.0, 0.0, -1.0]);
        let top_cam_std = Camera {
            view_proj: gpu::mul(gpu::ortho_rh(0.75, 0.1, 20.0), top_view),
            eye: top_eye,
        };
        let top_cam_rev = Camera {
            view_proj: gpu::mul(ortho_rh_reverse(0.75, 0.1, 20.0), top_view),
            eye: top_eye,
        };
        let side_eye = [16.5, 64.09, 20.0];
        let side_cam_std = Camera {
            view_proj: gpu::mul(
                gpu::ortho_rh(0.4, 0.1, 10.0),
                gpu::look_at_rh(side_eye, [16.5, 64.09, 17.0], [0.0, 1.0, 0.0]),
            ),
            eye: side_eye,
        };

        gpu::sin_errores_de_validacion(&device, || {
            // Sin nieve visible no debe abrirse ningún pase ni reservarse recursos GPU.
            let mut idle = SnowCover::default();
            let idle_color = device.create_texture(&TextureDescriptor {
                label: Some("snow idle color"),
                size: Extent3d {
                    width: gpu::SMALL,
                    height: gpu::SMALL,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: gpu::TARGET_FORMAT,
                usage: TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            });
            let idle_view = idle_color.create_view(&TextureViewDescriptor::default());
            let idle_depth = create_depth_view(&device, gpu::SMALL, gpu::SMALL);
            let mut idle_encoder = device.create_command_encoder(&CommandEncoderDescriptor {
                label: Some("snow idle"),
            });
            idle.draw(
                &device,
                &queue,
                &mut idle_encoder,
                DrawTarget {
                    color: &idle_view,
                    depth_view: &idle_depth,
                    camera_bg: &legacy_cam_bg,
                    camera_layout: &legacy_layout,
                    format: gpu::TARGET_FORMAT,
                    depth: Depth::Standard,
                    quality: false,
                    camera: top_cam_std,
                },
            );
            assert!(idle.gpu.is_none());
            let _ = idle_encoder.finish();

            // Valida las 4 combinaciones (SDR/HDR × Z normal/invertido × legado/calidad).
            let cases = [
                (gpu::TARGET_FORMAT, Depth::Standard, false, top_cam_std),
                (gpu::TARGET_FORMAT, Depth::Reverse, true, top_cam_rev),
                (
                    TextureFormat::Rgba16Float,
                    Depth::Standard,
                    false,
                    top_cam_std,
                ),
                (
                    TextureFormat::Rgba16Float,
                    Depth::Reverse,
                    true,
                    top_cam_rev,
                ),
            ];
            for (format, depth, quality, camera) in cases {
                let _ = render_center(
                    format,
                    depth,
                    quality,
                    camera,
                    [1.0, 1.0, 1.0],
                    depth.clear(),
                );
            }

            // Día vs noche y oclusión en profundidad normal y reverse Z.
            let day_top = render_center(
                gpu::TARGET_FORMAT,
                Depth::Standard,
                false,
                top_cam_std,
                [1.0, 1.0, 1.0],
                Depth::Standard.clear(),
            )
            .expect("readback día");
            let night_top = render_center(
                gpu::TARGET_FORMAT,
                Depth::Standard,
                false,
                top_cam_std,
                [0.08, 0.11, 0.18],
                Depth::Standard.clear(),
            )
            .expect("readback noche");
            assert!(
                day_top[0] > 180 && day_top[1] > 180 && day_top[2] > 180,
                "tapa diurna: {day_top:?}"
            );
            assert!(
                night_top[0] < day_top[0] && night_top[2] < day_top[2],
                "noche más oscura: {night_top:?} vs {day_top:?}"
            );

            let rev_top = render_center(
                gpu::TARGET_FORMAT,
                Depth::Reverse,
                true,
                top_cam_rev,
                [1.0, 1.0, 1.0],
                Depth::Reverse.clear(),
            )
            .expect("readback reverse Z");
            assert!(rev_top[0] > 180, "tapa visible en reverse Z: {rev_top:?}");

            let occluded_std = render_center(
                gpu::TARGET_FORMAT,
                Depth::Standard,
                false,
                top_cam_std,
                [1.0, 1.0, 1.0],
                0.01,
            )
            .expect("readback ocluido normal");
            let occluded_rev = render_center(
                gpu::TARGET_FORMAT,
                Depth::Reverse,
                true,
                top_cam_rev,
                [1.0, 1.0, 1.0],
                0.99,
            )
            .expect("readback ocluido reverse Z");
            assert_eq!(
                [occluded_std[0], occluded_std[1], occluded_std[2]],
                [0, 0, 0]
            );
            assert_eq!(
                [occluded_rev[0], occluded_rev[1], occluded_rev[2]],
                [0, 0, 0]
            );

            // El lateral +Z debe dibujarse con tinte azul más marcado que la tapa.
            let side = render_center(
                gpu::TARGET_FORMAT,
                Depth::Standard,
                false,
                side_cam_std,
                [1.0, 1.0, 1.0],
                Depth::Standard.clear(),
            )
            .expect("readback lateral");
            assert!(
                side[2].saturating_sub(side[0]) > 10,
                "lateral sin tinte azul suficiente: {side:?}"
            );
            assert!(
                side[0] < day_top[0],
                "lateral más sombreado que la tapa: {side:?} vs {day_top:?}"
            );
        });
    }

    fn sample_r8_repeat_bilinear(texels: &[u8], u: f32, v: f32) -> f32 {
        let side = NOISE_SIZE as i32;
        let mask = NOISE_SIZE - 1;
        let tx = u * NOISE_SIZE as f32 - 0.5;
        let tz = v * NOISE_SIZE as f32 - 0.5;
        let ix = tx.floor() as i32;
        let iz = tz.floor() as i32;
        let ax = tx - ix as f32;
        let az = tz - iz as f32;
        let x0 = ix.rem_euclid(side) as usize;
        let z0 = iz.rem_euclid(side) as usize;
        let x1 = (x0 + 1) & mask;
        let z1 = (z0 + 1) & mask;
        let texel = |x: usize, z: usize| f32::from(texels[z * NOISE_SIZE + x]) / 255.0;
        let row0 = texel(x0, z0) + (texel(x1, z0) - texel(x0, z0)) * ax;
        let row1 = texel(x0, z1) + (texel(x1, z1) - texel(x0, z1)) * ax;
        row0 + (row1 - row0) * az
    }

    fn cpu_octave_uv(tx: u32, tz: u32, fx: f32, fz: f32) -> (f32, f32) {
        let ux = fx * fx * (3.0 - 2.0 * fx);
        let uz = fz * fz * (3.0 - 2.0 * fz);
        (
            (tx as f32 + ux + 0.5) / NOISE_SIZE as f32,
            (tz as f32 + uz + 0.5) / NOISE_SIZE as f32,
        )
    }

    fn cpu_patch_noise(texels: &[u8], origin: [i32; 2], local: [u32; 2], frac: [f32; 2]) -> f32 {
        let coarse_mask = NOISE_SIZE_U32 * 2 - 1;
        let fine_mask = NOISE_SIZE_U32 / 2 - 1;
        let noise_mask = NOISE_SIZE_U32 - 1;
        let f = [frac[0].clamp(0.0, 1.0), frac[1].clamp(0.0, 1.0)];
        let cx = ((origin[0] as u32 & coarse_mask) + local[0]) & coarse_mask;
        let cz = ((origin[1] as u32 & coarse_mask) + local[1]) & coarse_mask;
        let (cu, cv) = cpu_octave_uv(
            cx >> 1,
            cz >> 1,
            ((cx & 1) as f32 + f[0]) * 0.5,
            ((cz & 1) as f32 + f[1]) * 0.5,
        );
        let coarse = sample_r8_repeat_bilinear(texels, cu, cv);

        let sx = f[0] * 2.0;
        let sz = f[1] * 2.0;
        let sub_x = u32::from(sx >= 1.0);
        let sub_z = u32::from(sz >= 1.0);
        let (fu, fv) = cpu_octave_uv(
            ((cx & fine_mask) * 2 + sub_x) & noise_mask,
            ((cz & fine_mask) * 2 + sub_z) & noise_mask,
            sx - sub_x as f32,
            sz - sub_z as f32,
        );
        let fine = sample_r8_repeat_bilinear(texels, fu, fv);
        let combined = coarse * 0.65 + fine * 0.35;
        ((combined - 0.15) / 0.70).clamp(0.0, 1.0)
    }

    #[test]
    fn textura_ruido_determinista_y_continuidad_en_bordes_y_negativos() {
        let texels = build_noise_texture();
        assert_eq!(texels.len(), NOISE_TEXELS);
        assert_eq!(texels, build_noise_texture());
        let mean = texels.iter().map(|&b| u64::from(b)).sum::<u64>() as f64 / NOISE_TEXELS as f64;
        assert!(
            (100.0..=155.0).contains(&mean),
            "media fuera de rango: {mean}"
        );

        // Continuidad exacta en cruce negativo/cero y en bordes de repetición (256 bloques).
        for (a, fa, b, fb) in [
            ([-1, -1], [1.0, 0.3], [0, -1], [0.0, 0.3]),
            ([-1, -1], [0.3, 1.0], [-1, 0], [0.3, 0.0]),
            ([255, 255], [1.0, 0.4], [0, 255], [0.0, 0.4]),
            ([127, 63], [1.0, 1.0], [128, 64], [0.0, 0.0]),
        ] {
            let va = cpu_patch_noise(&texels, a, [0, 0], fa);
            let vb = cpu_patch_noise(&texels, b, [0, 0], fb);
            assert!(
                (va - vb).abs() <= 1.0e-6,
                "discontinuidad entre ({a:?}, {fa:?})={va} y ({b:?}, {fb:?})={vb}"
            );
        }

        // Invarianza al mover origen incluso cerca de los extremos de i32 y en el borde interno 0.5.
        for origin in [
            [0, 0],
            [-256, 256],
            [i32::MIN + 2, -100],
            [i32::MAX - 35, 100],
        ] {
            let wx = origin[0].wrapping_add(17);
            let wz = origin[1].wrapping_add(9);
            let from_origin = cpu_patch_noise(&texels, origin, [17, 9], [0.5, 0.5]);
            let direct = cpu_patch_noise(&texels, [wx, wz], [0, 0], [0.5, 0.5]);
            assert_eq!(from_origin.to_bits(), direct.to_bits(), "origen {origin:?}");
        }
        let left = cpu_patch_noise(&texels, [-3, 5], [0, 0], [0.5 - 1.0e-5, 0.5]);
        let right = cpu_patch_noise(&texels, [-3, 5], [0, 0], [0.5, 0.5]);
        assert!(
            (left - right).abs() <= 1.0e-4,
            "salto interno: {left} vs {right}"
        );

        // Contrato estático del WGSL: sin `discard`, sin hashes en FS y dos lecturas LOD 0.
        let code: String = include_str!("snow_cover.wgsl")
            .lines()
            .map(|line| line.split("//").next().unwrap_or(""))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            !code.contains("discard"),
            "snow_cover.wgsl no debe usar discard"
        );
        assert!(!code.contains("snow_hash2") && !code.contains("snow_lattice_noise"));
        assert_eq!(code.matches("textureSampleLevel(").count(), 2);
        assert_eq!(code.matches(", 0.0).r").count(), 2);
    }

    #[test]
    #[ignore = "requiere adaptador wgpu"]
    fn continuidad_y_alpha_cero_sin_descarte_gpu() {
        let (device, queue) = gpu::device();
        let cam_layout = world_pipeline::camera_bind_group_layout(&device);
        let (cam_buf, cam_bg) = world_pipeline::camera_bind_group(&device, &cam_layout);
        let texels = build_noise_texture();
        let sample_wx = (0..64)
            .find(|&x| (0.35..0.75).contains(&cpu_patch_noise(&texels, [x, 0], [0, 0], [0.5, 0.5])))
            .unwrap_or(0);

        let render_case = |origin: [i32; 2],
                           cell: (usize, usize),
                           thickness: f32,
                           aim_offset: (f32, f32),
                           half_extent: f32,
                           clear_color: Color,
                           draw_snow: bool| {
            let mut snow = SnowCover::default();
            if draw_snow {
                let mut grid = empty_grid();
                grid[cell_idx(cell.0, cell.1)] = [64.0, thickness];
                snow.update(Some(SnowCoverFrame {
                    origin,
                    cells: Some(&grid),
                    light: [1.0, 1.0, 1.0],
                }));
            }
            let tx = origin[0] as f32 + cell.0 as f32 + aim_offset.0;
            let tz = origin[1] as f32 + cell.1 as f32 + aim_offset.1;
            let eye = [tx, 70.0, tz];
            let camera = Camera {
                view_proj: gpu::mul(
                    gpu::ortho_rh(half_extent, 0.1, 20.0),
                    gpu::look_at_rh(eye, [tx, 64.185, tz], [0.0, 0.0, -1.0]),
                ),
                eye,
            };
            queue.write_buffer(&cam_buf, 0, bytemuck::cast_slice(&[camera.view_proj]));

            let color = device.create_texture(&TextureDescriptor {
                label: Some("snow g5 color"),
                size: Extent3d {
                    width: gpu::SMALL,
                    height: gpu::SMALL,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: gpu::TARGET_FORMAT,
                usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            let color_view = color.create_view(&TextureViewDescriptor::default());
            let depth_view = create_depth_view(&device, gpu::SMALL, gpu::SMALL);
            let readback = device.create_buffer(&BufferDescriptor {
                label: Some("snow g5 readback"),
                size: u64::from(gpu::SMALL * gpu::SMALL * 4),
                usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            let mut encoder = device.create_command_encoder(&CommandEncoderDescriptor {
                label: Some("snow g5"),
            });
            {
                let _clear = encoder.begin_render_pass(&RenderPassDescriptor {
                    label: Some("snow g5 clear"),
                    color_attachments: &[Some(RenderPassColorAttachment {
                        view: &color_view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: Operations {
                            load: LoadOp::Clear(clear_color),
                            store: StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: Some(RenderPassDepthStencilAttachment {
                        view: &depth_view,
                        depth_ops: Some(Operations {
                            load: LoadOp::Clear(Depth::Standard.clear()),
                            store: StoreOp::Store,
                        }),
                        stencil_ops: None,
                    }),
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
            }
            if draw_snow {
                snow.draw(
                    &device,
                    &queue,
                    &mut encoder,
                    DrawTarget {
                        color: &color_view,
                        depth_view: &depth_view,
                        camera_bg: &cam_bg,
                        camera_layout: &cam_layout,
                        format: gpu::TARGET_FORMAT,
                        depth: Depth::Standard,
                        quality: false,
                        camera,
                    },
                );
            }
            encoder.copy_texture_to_buffer(
                TexelCopyTextureInfo {
                    texture: &color,
                    mip_level: 0,
                    origin: Origin3d::ZERO,
                    aspect: TextureAspect::All,
                },
                TexelCopyBufferInfo {
                    buffer: &readback,
                    layout: TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(gpu::SMALL * 4),
                        rows_per_image: Some(gpu::SMALL),
                    },
                },
                Extent3d {
                    width: gpu::SMALL,
                    height: gpu::SMALL,
                    depth_or_array_layers: 1,
                },
            );
            queue.submit([encoder.finish()]);
            let bytes = gpu::map_read(&device, &readback);
            gpu::pixel(&bytes, gpu::SMALL, gpu::SMALL / 2, gpu::SMALL / 2)
        };

        gpu::sin_errores_de_validacion(&device, || {
            // En el borde exterior (`edge_fade <= 0.004`) alpha 0 debe conservar el fondo intacto.
            let sentinel = Color {
                r: 0.25,
                g: 0.5,
                b: 0.75,
                a: 1.0,
            };
            let baseline = render_case(
                [0, 0],
                (0, 0),
                MAX_THICKNESS,
                (0.05, 0.05),
                0.02,
                sentinel,
                false,
            );
            let faded = render_case(
                [0, 0],
                (0, 0),
                MAX_THICKNESS,
                (0.05, 0.05),
                0.02,
                sentinel,
                true,
            );
            assert_eq!(
                faded, baseline,
                "alpha 0 en borde exterior alteró el destino"
            );

            // Misma celda de mundo al desplazar el origen y al envolver el periodo de 256 bloques.
            let base = render_case(
                [sample_wx - 16, -16],
                (16, 16),
                0.03,
                (0.5, 0.5),
                0.75,
                Color::BLACK,
                true,
            );
            let shifted = render_case(
                [sample_wx - 17, -15],
                (17, 15),
                0.03,
                (0.5, 0.5),
                0.75,
                Color::BLACK,
                true,
            );
            let wrapped = render_case(
                [sample_wx + 240, -16],
                (16, 16),
                0.03,
                (0.5, 0.5),
                0.75,
                Color::BLACK,
                true,
            );
            assert!(
                base[0] > 0,
                "cobertura parcial esperada en celda ({sample_wx}, 0): {base:?}"
            );
            for (label, got) in [("desplazado", shifted), ("repetido +256", wrapped)] {
                assert!(
                    (0..4).all(|i| base[i].abs_diff(got[i]) <= 1),
                    "patrón {label} distinto: {base:?} vs {got:?}"
                );
            }
        });
    }
}
