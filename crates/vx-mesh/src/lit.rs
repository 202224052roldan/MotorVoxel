//! Malla iluminada de F7-P4/P5: AO, cielo y bloque por vértice, ruta aditiva.
//!
//! Reutiliza el cálculo de AO de la ruta P3 (AoHalo, AoVolume, oclusión fina de 1/8) y le
//! añade el muestreo de los dos canales de luz de las 27 secciones de la vecindad. La fusión
//! es todavía más conservadora que la de AO: un rectángulo solo se fusiona si coinciden el
//! material, las cuatro muestras de AO y las cuatro de **cada** canal. Así ninguna
//! discontinuidad de luz queda escondida dentro de un quad grande; a cambio, la luz no
//! uniforme subdivide quads.
//!
//! **Los dos canales se muestrean con el mismo código** (`Channel`): misma política de
//! celdas que tocan el vértice, misma supresión de la diagonal entre paredes y mismo
//! tratamiento de piezas F6. Lo único que cambia es el nibble que se lee, así que una
//! corrección de muestreo vale para cielo y bloque a la vez y no hay dos políticas que se
//! puedan separar con el tiempo.
//!
//! Muestreo (política explícita y probada):
//!
//! * Para un vértice de cara se toman las celdas de bloque de la **capa de aire** que
//!   tocan ese vértice (1 si está dentro de un bloque, 2 en una arista y 4 en una esquina)
//!   y se promedian. Es la misma idea que el suavizado clásico de luz, pero con muestra
//!   entera: no se inventa ninguna rejilla subcelda.
//! * Una celda opaca aporta 0 a la media (su payload no guarda luz); es coherente con el
//!   AO, que ya oscurece la esquina, y se documenta como doble oscurecimiento leve.
//! * Si la sección de una celda no está en el halo (vecina ausente o no cargada), aporta 0.
//!   Es conservador: nunca se lee cielo libre de una columna desconocida.
//! * Las plantas usan la luz de su propia celda para los cuatro vértices; su AO es
//!   abierto porque no son superficies sólidas.
//!
//! Las piezas finas filtrantes leen su propia luz. En las celdas parciales opacas,
//! el mallado fino resuelve el aire conectado de cada hueco (módulo `cavity`).
//! La propagación y el almacenamiento del mundo siguen siendo por bloque.
//!
//! Esta ruta no toca mesh_greedy, mesh_binary, mesh_boxels ni mesh_ao. Construye staging
//! de CPU con pos/normal/capa/AO/cielo; el llamante lo convierte en LitVertex de 12 B (P2).
//!
//! ## Variante sin partición por AO (`AoMode::Flat` / [`mesh_lit_flat_ao`])
//!
//! Para secciones lejanas donde el AO por esquina de un bloque es subpíxel, [`mesh_lit_flat_ao`]
//! fija `AO_OPEN` (`3`) en todos los vértices y muestrea la luz de cielo y de bloque **por cara
//! exterior** sin el promediado de vecinas opacas en esquinas (`channel_vertex`, que en terreno
//! soleado introduce una partición equivalente al AO). Así el greedy fusiona rectángulos más
//! grandes partiendo solo por material y por cambios reales de luz de celda.

mod cavity;
mod surface;

use cavity::CavityLight;
use vx_core::boxels::POSITION_FLAG;
use vx_core::light::{LightCell, LightSection};
use vx_core::mesh_input::Padded;
use vx_core::tex::TileMap;
use vx_core::{BlockId, AIR, SEC};

use crate::ao::{self, AoError, AoHalo, AO_OPEN};
use crate::{foliage, plane_to_xyz, Quad};

/// Offset de una celda de luz dentro del volumen de la sección.
#[inline]
fn light_cell_offset(cell: [i32; 3]) -> ([i8; 3], [usize; 3]) {
    let mut offset = [0i8; 3];
    let mut local = [0usize; 3];
    for axis in 0..3 {
        let value = cell[axis];
        if value < 0 {
            offset[axis] = -1;
            local[axis] = (value + SEC as i32) as usize;
        } else if value >= SEC as i32 {
            offset[axis] = 1;
            local[axis] = (value - SEC as i32) as usize;
        } else {
            local[axis] = value as usize;
        }
    }
    (offset, local)
}

/// Las 27 secciones de luz que puede consultar una malla (centro + 26 vecinas).
///
/// Es un halo **prestado**: el llamante conserva los Arc y este tipo solo guarda
/// referencias. Un hueco significa vecino ausente y se muestrea como 0.
#[derive(Default)]
pub struct LightHalo<'a> {
    slots: [[[Option<&'a LightSection>; 3]; 3]; 3],
}

impl<'a> LightHalo<'a> {
    pub fn new() -> Self {
        Self::default()
    }

    /// Construye el halo a partir de la rejilla 3x3x3 de slots.
    pub fn from_slots(slots: [[[Option<&'a LightSection>; 3]; 3]; 3]) -> Self {
        Self { slots }
    }

    /// Registra una sección de luz. El centro y las 26 vecinas son válidos.
    pub fn set(&mut self, offset: [i8; 3], light: &'a LightSection) -> Result<(), AoError> {
        if offset.iter().any(|value| !(-1..=1).contains(value)) {
            return Err(AoError::Offset(offset));
        }
        let index = |value: i8| (value + 1) as usize;
        self.slots[index(offset[0])][index(offset[1])][index(offset[2])] = Some(light);
        Ok(())
    }

    /// Secciones presentes (0..=27).
    pub fn present(&self) -> usize {
        self.slots
            .iter()
            .flatten()
            .flatten()
            .filter(|slot| slot.is_some())
            .count()
    }

    /// Secciones de luz ausentes (0..=27).
    pub fn absent(&self) -> usize {
        27 - self.present()
    }

    /// ¿Alguna sección del halo tiene algún nivel de bloque mayor que 0?
    ///
    /// Si no, todas las muestras del canal block valdrían 0 por construcción y el mesher
    /// se ahorra ese segundo recorrido de muestreo (el coste de P4). Es una comprobación
    /// **exacta**, no una aproximación: no cambia ningún valor, solo evita calcular ceros.
    pub fn has_block_light(&self) -> bool {
        self.slots
            .iter()
            .flatten()
            .flatten()
            .flatten()
            .any(|section| section.has_block())
    }

    /// El halo ausente se mantiene oscuro, también en las bocas de los huecos.
    #[inline]
    fn cell_at(&self, cell: [i32; 3]) -> LightCell {
        let (offset, local) = light_cell_offset(cell);
        let index = |value: i8| (value + 1) as usize;
        self.slots[index(offset[0])][index(offset[1])][index(offset[2])]
            .and_then(|section| section.get(local[0], local[1], local[2]).ok())
            .unwrap_or(LightCell::DARK)
    }

    #[inline]
    fn level_at(&self, cell: [i32; 3], channel: Channel) -> u8 {
        channel.of(self.cell_at(cell))
    }

    /// Cielo de una celda de bloque.
    #[inline]
    pub fn sky_at(&self, cell: [i32; 3]) -> u8 {
        self.level_at(cell, Channel::Sky)
    }

    /// Luz de bloque de una celda de bloque.
    #[inline]
    pub fn block_at(&self, cell: [i32; 3]) -> u8 {
        self.level_at(cell, Channel::Block)
    }

    /// Una cara entera conserva las mismas cuatro muestras aunque una edición
    /// vecina la haya trasladado a la lista de geometría fina.
    #[inline]
    fn face_light(
        &self,
        volume: &ao::AoVolume<'_, '_>,
        dir: u8,
        plane: [i32; 3],
        size: [i32; 2],
        mode: AoMode,
        sample_block: bool,
    ) -> ([u8; 4], [u8; 4], [u8; 4]) {
        if mode == AoMode::Flat {
            // Las caras se muestrean antes de la fusión, siempre dentro de una celda.
            let mut outside = plane;
            outside[usize::from(dir / 2)] -= i32::from(!dir.is_multiple_of(2));
            let light = self.cell_at(outside.map(|v| v.div_euclid(8)));
            return ([AO_OPEN; 4], [light.sky(); 4], [light.block(); 4]);
        }
        let ao = volume.quad_ao(dir, plane, size);
        let sky = self.channel_vertex(volume, dir, plane, size, Channel::Sky);
        let block = if sample_block {
            self.channel_vertex(volume, dir, plane, size, Channel::Block)
        } else {
            [0; 4]
        };
        (ao, sky, block)
    }

    /// Muestreo de un canal en un vértice de cara.
    ///
    /// Reúne las celdas de bloque de la capa de aire que tocan el vértice y las promedia,
    /// pero **no promedia a través de dos paredes que cierran una esquina**: la celda
    /// diagonal solo entra si al menos uno de sus dos lados no es opaco.
    ///
    /// Todas las caras que miran al interior de una celda parcial opaca se
    /// resuelven antes, en `mesh_lit_fine`. Aquí la muestra propia siempre
    /// tiene luz de rejilla, incluso si corresponde a una pieza filtrante.
    fn channel_vertex(
        &self,
        volume: &ao::AoVolume<'_, '_>,
        dir: u8,
        plane: [i32; 3],
        size: [i32; 2],
        channel: Channel,
    ) -> [u8; 4] {
        let normal = (dir / 2) as usize;
        let positive = dir.is_multiple_of(2);
        let outside = if positive {
            plane[normal]
        } else {
            plane[normal] - 1
        };
        let normal_cell = outside.div_euclid(8);
        let (u_axis, v_axis) = ao::tangent_axes(dir);
        let mut result = [0u8; 4];
        for (corner, (du, dv)) in ao::corner_pattern(dir).into_iter().enumerate() {
            let u = plane[u_axis] + if du < 0 { 0 } else { size[0] };
            let v = plane[v_axis] + if dv < 0 { 0 } else { size[1] };
            let (u_cells, u_count) = touching_cells(u);
            let (v_cells, v_count) = touching_cells(v);
            let inside_u = if du < 0 {
                plane[u_axis].div_euclid(8)
            } else {
                (plane[u_axis] + size[0] - 1).div_euclid(8)
            };
            let inside_v = if dv < 0 {
                plane[v_axis].div_euclid(8)
            } else {
                (plane[v_axis] + size[1] - 1).div_euclid(8)
            };
            let outside_u = inside_u + if du < 0 { -1 } else { 1 };
            let outside_v = inside_v + if dv < 0 { -1 } else { 1 };
            let has_outside_u = u_cells[..u_count].contains(&outside_u);
            let has_outside_v = v_cells[..v_count].contains(&outside_v);
            let cell_at = |cu: i32, cv: i32| {
                let mut cell = [0i32; 3];
                cell[normal] = normal_cell;
                cell[u_axis] = cu;
                cell[v_axis] = cv;
                cell
            };
            let own = cell_at(inside_u, inside_v);
            let mut sum = u32::from(self.level_at(own, channel));
            let mut count = 1u32;

            let side_u = has_outside_u.then(|| cell_at(outside_u, inside_v));
            let side_v = has_outside_v.then(|| cell_at(inside_u, outside_v));
            let mut blockers = 0u32;
            for side in [side_u, side_v].into_iter().flatten() {
                // Una pared llena aporta 0 (oscurece); una celda parcial opaca para la
                // luz no se inventa iluminada desde el otro lado.
                let opaque = volume.cell_light_opaque(side);
                if opaque {
                    blockers += 1;
                }
                let value = if opaque {
                    0
                } else {
                    self.level_at(side, channel)
                };
                sum += u32::from(value);
                count += 1;
            }
            if has_outside_u && has_outside_v && blockers < 2 {
                let diagonal = cell_at(outside_u, outside_v);
                let value = if volume.cell_light_opaque(diagonal) {
                    0
                } else {
                    self.level_at(diagonal, channel)
                };
                sum += u32::from(value);
                count += 1;
            }
            result[corner] = ((sum + count / 2) / count) as u8;
        }
        result
    }
}

/// Canal de luz que se muestrea y se empaqueta en el vértice.
///
/// Los dos canales usan **el mismo** muestreo; solo cambia el nibble leído del payload.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Channel {
    Sky,
    Block,
}

impl Channel {
    #[inline]
    fn of(self, cell: LightCell) -> u8 {
        match self {
            Self::Sky => cell.sky(),
            Self::Block => cell.block(),
        }
    }
}

/// Celdas de bloque que toca una coordenada de vértice en microcubos: una si el vértice
/// cae dentro de un bloque, dos si cae exactamente en su frontera.
#[inline]
fn touching_cells(micro: i32) -> ([i32; 2], usize) {
    let a = micro.div_euclid(8);
    let b = (micro - 1).div_euclid(8);
    if a == b {
        ([a, a], 1)
    } else {
        ([a, b], 2)
    }
}

/// Una cara iluminada. Los planos y tamaños siguen el convenio de ao::AoQuad.
///
/// `material` es el bloque que se dibuja (de ahí sale la capa del TileMap); `sky` y
/// `block` son los **dos canales de luz** por vértice, en el orden de las cuatro esquinas
/// de `ao`. Los nombres de los canales coinciden con los del vértice de 12 B (P2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LitQuad {
    pub plane: [u16; 3],
    pub size: [u16; 2],
    pub dir: u8,
    pub material: BlockId,
    pub ao: [u8; 4],
    pub sky: [u8; 4],
    pub block: [u8; 4],
}

impl LitQuad {
    pub fn area(&self) -> u32 {
        u32::from(self.size[0]) * u32::from(self.size[1])
    }
}

/// Planta cutout con los dos canales de luz muestreados en la celda que la contiene.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LitPlant {
    pub quad: Quad,
    pub sky: u8,
    pub block: u8,
}

/// Resultado del meshing iluminado. No sustituye a AoMesh ni a BoxelMesh.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LitMesh {
    pub coarse: Vec<LitQuad>,
    /// Flags opcionales por quad de `coarse` (6 bits de `VertexLight::flags`).
    ///
    /// El mallador `×1` nunca rellena este vector (queda vacío y todos los vértices emiten `0`);
    /// las macro-secciones LOD guardan aquí el cubo de profundidad del agua (`0..=7`) para
    /// propagarlo sin tocar `LitQuad` ni las rutas `×1`.
    pub coarse_flags: Vec<u8>,
    pub fine: Vec<LitQuad>,
    /// Octavos de cielo, bloque y AO por esquina de las caras recortadas.
    /// Las entradas ausentes valen cero, igual que en `coarse_flags`.
    pub fine_fractions: Vec<[u16; 4]>,
    pub plants: Vec<LitPlant>,
}

impl LitMesh {
    pub fn quad_count(&self) -> usize {
        self.coarse.len() + self.fine.len() + self.plants.len()
    }

    /// Flags asociados al quad `quad_index` de `coarse` (`0` si no hay anotaciones).
    #[inline]
    pub fn coarse_flags(&self, quad_index: usize) -> u8 {
        self.coarse_flags.get(quad_index).copied().unwrap_or(0)
    }
}

/// Vértice de staging de CPU con lo necesario para LitVertex (12 B de GPU en P2).
///
/// pos conserva el encoding legacy/F6 (octavos + marca en X para caras finas); `sky`,
/// `block`, `ao` y `flags` son por vértice y la capa viene del TileMap.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LitVertexCpu {
    pub pos: [u16; 3],
    pub normal: u8,
    pub ao: u8,
    pub sky: u8,
    pub block: u8,
    pub flags: u8,
    pub layer: u16,
    /// Fracciones en octavos (3 bits por canal) para el último u16 de LitVertex.
    pub fractions: u16,
}

/// Buffers de CPU de la ruta iluminada.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LitMeshBuffers {
    pub verts: Vec<LitVertexCpu>,
    pub indices: Vec<u32>,
}

impl LitMeshBuffers {
    pub fn quad_count(&self) -> usize {
        self.indices.len() / 6
    }

    pub fn tris(&self) -> u32 {
        (self.indices.len() / 3) as u32
    }

    /// Bytes del staging de CPU (no es el formato de GPU).
    pub fn vertex_bytes(&self) -> usize {
        self.verts.len() * std::mem::size_of::<LitVertexCpu>()
    }

    pub fn index_bytes(&self) -> usize {
        self.indices.len() * std::mem::size_of::<u32>()
    }
}

impl LitMesh {
    /// Expande las caras a staging con posición/normal/capa/AO/cielo/bloque.
    ///
    /// Valida direcciones, tamaños, planos, AO (0..=3) y los dos canales de luz
    /// (0..=15) antes de emitir.
    /// La diagonal se elige con la misma regla determinista que la ruta AO.
    pub fn build_buffers(&self, map: &TileMap) -> Result<LitMeshBuffers, AoError> {
        let mut out = LitMeshBuffers::default();
        let mut quad_index = 0usize;
        for (i, quad) in self.coarse.iter().enumerate() {
            let flags = self.coarse_flags(i);
            push_solid(&mut out, quad, quad_index, false, flags, [0; 4], map)?;
            quad_index += 1;
        }
        for (i, quad) in self.fine.iter().enumerate() {
            let fractions = self.fine_fractions.get(i).copied().unwrap_or_default();
            push_solid(&mut out, quad, quad_index, true, 0, fractions, map)?;
            quad_index += 1;
        }
        let plant_quads: Vec<Quad> = self.plants.iter().map(|plant| plant.quad).collect();
        let plants = foliage::build_buffers_vegetated(&plant_quads, map).map_err(|error| {
            AoError::Layer {
                quad: quad_index + error.quad,
                block: error.block,
                dir: error.dir,
            }
        })?;
        let plant_base = out.verts.len() as u32;
        for (index, vertex) in plants.verts.into_iter().enumerate() {
            let plant = &self.plants[index / 4];
            out.verts.push(LitVertexCpu {
                pos: vertex.0,
                normal: vertex.1,
                ao: AO_OPEN,
                sky: plant.sky,
                block: plant.block,
                flags: 0,
                layer: vertex.2,
                fractions: 0,
            });
        }
        out.indices
            .extend(plants.indices.into_iter().map(|index| index + plant_base));
        Ok(out)
    }
}

fn validate(quad: &LitQuad, index: usize, fine: bool) -> Result<(), AoError> {
    if quad.dir >= 6 {
        return Err(AoError::QuadDir {
            quad: index,
            dir: quad.dir,
        });
    }
    if quad.size[0] == 0 || quad.size[1] == 0 {
        return Err(AoError::QuadSize { quad: index });
    }
    if let Some(ao) = quad.ao.into_iter().find(|&value| value > AO_OPEN) {
        return Err(AoError::QuadAo { quad: index, ao });
    }
    if let Some(sky) = quad.sky.into_iter().find(|&value| value > 15) {
        return Err(AoError::QuadSky { quad: index, sky });
    }
    if let Some(block) = quad.block.into_iter().find(|&value| value > 15) {
        return Err(AoError::QuadBlock { quad: index, block });
    }
    let limit = if fine { 256u16 } else { 32u16 };
    let normal = (quad.dir / 2) as usize;
    let positive = quad.dir.is_multiple_of(2);
    let normal_limit = if fine {
        if positive {
            256u16
        } else {
            255u16
        }
    } else {
        31u16
    };
    let (u_axis, v_axis) = ao::tangent_axes(quad.dir);
    let plane_ok = quad.plane[normal] <= normal_limit
        && quad.plane.iter().all(|&value| value <= limit)
        && u32::from(quad.plane[u_axis]) + u32::from(quad.size[0]) <= u32::from(limit)
        && u32::from(quad.plane[v_axis]) + u32::from(quad.size[1]) <= u32::from(limit);
    if !plane_ok {
        return Err(AoError::QuadPlane {
            quad: index,
            plane: quad.plane,
            size: quad.size,
        });
    }
    Ok(())
}

fn solid_corners(quad: &LitQuad, fine: bool) -> [[u16; 3]; 4] {
    let normal = (quad.dir / 2) as usize;
    let positive = quad.dir.is_multiple_of(2);
    let (u_axis, v_axis) = ao::tangent_axes(quad.dir);
    let mut plane = quad.plane;
    if !fine && positive {
        plane[normal] += 1;
    }
    let [w, h] = quad.size;
    let mut corner = [[0u16; 3]; 4];
    for (index, (du, dv)) in ao::corner_pattern(quad.dir).into_iter().enumerate() {
        let mut position = plane;
        position[u_axis] = if du < 0 {
            plane[u_axis]
        } else {
            plane[u_axis] + w
        };
        position[v_axis] = if dv < 0 {
            plane[v_axis]
        } else {
            plane[v_axis] + h
        };
        if fine {
            corner[index] = position;
            corner[index][0] |= POSITION_FLAG;
        } else {
            corner[index] = position;
        }
    }
    corner
}

fn push_solid(
    out: &mut LitMeshBuffers,
    quad: &LitQuad,
    index: usize,
    fine: bool,
    flags: u8,
    fractions: [u16; 4],
    map: &TileMap,
) -> Result<(), AoError> {
    validate(quad, index, fine)?;
    let layer = map
        .try_layer(quad.material, quad.dir)
        .ok_or(AoError::Layer {
            quad: index,
            block: quad.material,
            dir: quad.dir,
        })?;
    let corners = solid_corners(quad, fine);
    let base = out.verts.len() as u32;
    for (i, corner) in corners.into_iter().enumerate() {
        out.verts.push(LitVertexCpu {
            pos: corner,
            normal: quad.dir,
            ao: quad.ao[i],
            sky: quad.sky[i],
            block: quad.block[i],
            flags,
            layer,
            fractions: fractions[i],
        });
    }
    let ao = |i: usize| (quad.ao[i] << 3) | ((fractions[i] >> 6) & 7) as u8;
    if ao(1) + ao(3) > ao(0) + ao(2) {
        out.indices
            .extend_from_slice(&[base, base + 1, base + 3, base + 1, base + 2, base + 3]);
    } else {
        out.indices
            .extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }
    Ok(())
}

/// Fusión conservadora con AO y los dos canales de luz: solo se fusiona una región si
/// coinciden material, cuádruple de AO, cuádruple de cielo y cuádruple de bloque.
/// Cualquier discrepancia emite 1x1.
///
/// Con el canal block a cero en todas partes (ruta sin emisores) las condiciones nuevas
/// son siempre ciertas y la geometría resultante es **idéntica** a la de P4; el banco lit
/// lo comprueba con los conteos de quads.
fn merge_lit(
    mask: &mut [BlockId],
    channels: LitChannels<'_>,
    width: usize,
    height: usize,
    dir: u8,
    mut emit: impl FnMut(usize, usize, usize, usize, BlockId, [u8; 4], [u8; 4], [u8; 4]),
) {
    let LitChannels { ao, sky, block } = channels;
    for v in 0..height {
        for u in 0..width {
            let index = v * width + u;
            let material = mask[index];
            if material == AIR {
                continue;
            }
            let ao_values = ao[index];
            let sky_values = sky[index];
            let block_values = block[index];
            if uniform(&ao_values) && uniform(&sky_values) && uniform(&block_values) {
                let ao_value = ao_values[0];
                let sky_value = sky_values[0];
                let block_value = block_values[0];
                let mut w = 1;
                while u + w < width {
                    let next = index + w;
                    if mask[next] != material
                        || !uniform(&ao[next])
                        || ao[next][0] != ao_value
                        || !uniform(&sky[next])
                        || sky[next][0] != sky_value
                        || !uniform(&block[next])
                        || block[next][0] != block_value
                    {
                        break;
                    }
                    w += 1;
                }
                let mut h = 1;
                'grow: while v + h < height {
                    let row = (v + h) * width + u;
                    for k in 0..w {
                        if mask[row + k] != material
                            || !uniform(&ao[row + k])
                            || ao[row + k][0] != ao_value
                            || !uniform(&sky[row + k])
                            || sky[row + k][0] != sky_value
                            || !uniform(&block[row + k])
                            || block[row + k][0] != block_value
                        {
                            break 'grow;
                        }
                    }
                    h += 1;
                }
                for y in v..v + h {
                    let row = y * width + u;
                    mask[row..row + w].fill(AIR);
                }
                emit(
                    u,
                    v,
                    w,
                    h,
                    material,
                    [ao_value; 4],
                    [sky_value; 4],
                    [block_value; 4],
                );
                continue;
            }
            if horizontal_constant(&ao_values, dir)
                && horizontal_constant(&sky_values, dir)
                && horizontal_constant(&block_values, dir)
            {
                let mut w = 1;
                while u + w < width {
                    let next = index + w;
                    if mask[next] != material
                        || ao[next] != ao_values
                        || sky[next] != sky_values
                        || block[next] != block_values
                    {
                        break;
                    }
                    w += 1;
                }
                mask[index..index + w].fill(AIR);
                emit(u, v, w, 1, material, ao_values, sky_values, block_values);
                continue;
            }
            if vertical_constant(&ao_values, dir)
                && vertical_constant(&sky_values, dir)
                && vertical_constant(&block_values, dir)
            {
                let mut h = 1;
                while v + h < height {
                    let next = (v + h) * width + u;
                    if mask[next] != material
                        || ao[next] != ao_values
                        || sky[next] != sky_values
                        || block[next] != block_values
                    {
                        break;
                    }
                    h += 1;
                }
                for k in 0..h {
                    mask[(v + k) * width + u] = AIR;
                }
                emit(u, v, 1, h, material, ao_values, sky_values, block_values);
                continue;
            }
            mask[index] = AIR;
            emit(u, v, 1, 1, material, ao_values, sky_values, block_values);
        }
    }
}

/// Las tres muestras por celda que decide la fusión: AO y los dos canales de luz.
struct LitChannels<'a> {
    ao: &'a [[u8; 4]],
    sky: &'a [[u8; 4]],
    block: &'a [[u8; 4]],
}

#[inline]
fn uniform(values: &[u8; 4]) -> bool {
    values[0] == values[1] && values[1] == values[2] && values[2] == values[3]
}

#[inline]
fn horizontal_constant(values: &[u8; 4], dir: u8) -> bool {
    match dir {
        0 | 2 | 5 => values[0] == values[1] && values[3] == values[2],
        _ => values[0] == values[3] && values[1] == values[2],
    }
}

#[inline]
fn vertical_constant(values: &[u8; 4], dir: u8) -> bool {
    match dir {
        0 | 2 | 5 => values[0] == values[3] && values[1] == values[2],
        _ => values[0] == values[1] && values[3] == values[2],
    }
}

/// Modo de AO y muestreo de luz del mallador iluminado.
///
/// * [`AoMode::Full`]: calcula AO y suavizado de luz en las cuatro esquinas (comportamiento
///   estándar de [`mesh_lit`]).
/// * [`AoMode::Flat`]: fija `AO_OPEN` (`3`) en todos los vértices y muestrea la luz de cielo
///   y de bloque por celda exterior de cara, evitando que la oclusión de esquina parta quads.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum AoMode {
    #[default]
    Full,
    Flat,
}

/// Meshing aditivo con AO y luz de cielo. No modifica ninguna ruta existente.
pub fn mesh_lit(
    padded: &Padded,
    coord: [i32; 3],
    halo: &AoHalo<'_>,
    lights: &LightHalo<'_>,
) -> LitMesh {
    mesh_lit_with_ao(padded, coord, halo, lights, AoMode::Full)
}

/// Meshing aditivo con luz de cielo y bloque por celda, pero con AO plano (`AO_OPEN = 3`).
///
/// Comparte toda la generación de caras, piezas finas F6 y plantas con [`mesh_lit`], pero
/// evita partir quads por oclusión de esquina para reducir triángulos en secciones lejanas.
pub fn mesh_lit_flat_ao(
    padded: &Padded,
    coord: [i32; 3],
    halo: &AoHalo<'_>,
    lights: &LightHalo<'_>,
) -> LitMesh {
    mesh_lit_with_ao(padded, coord, halo, lights, AoMode::Flat)
}

/// Meshing iluminado parametrizado por [`AoMode`].
pub fn mesh_lit_with_ao(
    padded: &Padded,
    coord: [i32; 3],
    halo: &AoHalo<'_>,
    lights: &LightHalo<'_>,
    ao_mode: AoMode,
) -> LitMesh {
    mesh_lit_with_ao_and_transition(padded, coord, halo, lights, ao_mode, 0)
}

/// Meshing iluminado parametrizado por [`AoMode`] y una máscara opcional de caras de transición
/// (`transition_faces: u8`, bits `1 << dir` para `0..6`).
///
/// Con `transition_faces == 0` coincide byte a byte con [`mesh_lit_with_ao`]. En cada dirección
/// marcada, toda celda sólida del plano exterior (`n = 31` en caras pares, `n = 0` en impares)
/// emite su cara aunque el vecino en `padded` sea sólido, sellando la frontera entre el detalle
/// `×1` y las macro-secciones LOD.
pub fn mesh_lit_with_ao_and_transition(
    padded: &Padded,
    coord: [i32; 3],
    halo: &AoHalo<'_>,
    lights: &LightHalo<'_>,
    ao_mode: AoMode,
    transition_faces: u8,
) -> LitMesh {
    let affected = ao::affected_cells(halo);
    let volume = ao::AoVolume::new(padded, halo);
    let mut out = LitMesh::default();
    mesh_lit_coarse(
        &volume,
        padded,
        &affected,
        coord,
        lights,
        ao_mode,
        transition_faces,
        &mut out,
    );
    if affected.iter().any(|&cell| cell) {
        mesh_lit_fine(&volume, &affected, lights, ao_mode, &mut out);
    }
    let mut plants = Vec::new();
    ao::push_plants(padded, coord, &affected, &mut plants);
    for quad in plants {
        let cell = [i32::from(quad.x), i32::from(quad.y), i32::from(quad.z)];
        out.plants.push(LitPlant {
            quad,
            sky: lights.sky_at(cell),
            block: lights.block_at(cell),
        });
    }
    out
}

/// Rellena la máscara gruesa de una cara de transición: emite toda celda sólida del plano
/// exterior sin ocultar contra el vecino (que en ese lado pertenece a otro nivel LOD).
fn fill_coarse_mask_forced(
    data: &[BlockId],
    cur0: usize,
    row_step: usize,
    col_step: usize,
    mask: &mut [BlockId; SEC * SEC],
) -> bool {
    let mut any = false;
    for v in 0..SEC {
        let row = v * SEC;
        let current_base = cur0 + v * row_step;
        for u in 0..SEC {
            let cell = data[current_base + u * col_step];
            let solid = vx_core::boxels::is_solid(cell);
            mask[row + u] = if solid { cell } else { AIR };
            any |= solid;
        }
    }
    any
}

#[allow(clippy::too_many_arguments)]
fn mesh_lit_coarse(
    volume: &ao::AoVolume<'_, '_>,
    padded: &Padded,
    affected: &[bool],
    coord: [i32; 3],
    lights: &LightHalo<'_>,
    ao_mode: AoMode,
    transition_faces: u8,
    out: &mut LitMesh,
) {
    let data = padded.raw_data();
    let mut mask = [AIR; SEC * SEC];
    let mut ao = [[AO_OPEN; 4]; SEC * SEC];
    let mut sky = [[0u8; 4]; SEC * SEC];
    let mut block_light = [[0u8; 4]; SEC * SEC];
    // Con el canal de bloque a cero en todo el halo, muestrearlo daría exactamente 0 en
    // todas las esquinas: se omite el recorrido y se conserva el coste de la ruta P4.
    let sample_block = lights.has_block_light();
    for dir in 0..6u8 {
        let (dx, dy, dz) = crate::dir_offset(dir);
        let normal_face = if dir.is_multiple_of(2) { 8 } else { 0 };
        let boundary_n = if dir.is_multiple_of(2) { SEC - 1 } else { 0 };
        let has_transition = (transition_faces & (1u8 << dir)) != 0;
        for n in 0..SEC {
            let force_emit = has_transition && n == boundary_n;
            let (cur0, nb0, row_step, col_step) = crate::plane_walk(dir, n);
            let filled = if force_emit {
                fill_coarse_mask_forced(data, cur0, row_step, col_step, &mut mask)
            } else {
                ao::fill_coarse_mask(data, cur0, nb0, row_step, col_step, &mut mask)
            };
            if !filled {
                continue;
            }
            if dir == crate::DIR_POS_Y {
                for v in 0..SEC {
                    for u in 0..SEC {
                        let index = v * SEC + u;
                        if !vx_core::is_grass_top(mask[index]) {
                            continue;
                        }
                        let (x, y, z) = plane_to_xyz(dir, u, v, n);
                        if y + 1 >= SEC
                            || padded.at(x as i32, y as i32 + 1, z as i32) != AIR
                            || !foliage::selected(coord, x, y + 1, z)
                            || affected[vx_core::idx(x, y + 1, z)]
                        {
                            continue;
                        }
                        let cell = [x as i32, y as i32 + 1, z as i32];
                        for plant_dir in [foliage::CROSS_A, foliage::CROSS_B] {
                            out.plants.push(LitPlant {
                                quad: Quad {
                                    x: x as u8,
                                    y: y as u8 + 1,
                                    z: z as u8,
                                    w: 1,
                                    h: 1,
                                    dir: plant_dir,
                                    block: vx_core::tex::foliage::BLOCK,
                                },
                                sky: lights.sky_at(cell),
                                block: lights.block_at(cell),
                            });
                        }
                    }
                }
            }
            let mut any = false;
            for v in 0..SEC {
                for u in 0..SEC {
                    let index = v * SEC + u;
                    if mask[index] == AIR {
                        continue;
                    }
                    let (x, y, z) = plane_to_xyz(dir, u, v, n);
                    if affected[vx_core::idx(x, y, z)] {
                        mask[index] = AIR;
                        continue;
                    }
                    let forced_occluded = force_emit
                        && vx_core::boxels::is_solid(padded.at(
                            x as i32 + dx,
                            y as i32 + dy,
                            z as i32 + dz,
                        ));
                    if forced_occluded {
                        // Cara forzada contra un vecino sólido fuera del anillo de detalle:
                        // su payload de luz vale 0, así que toma la luz superior/propia para
                        // no pintar una franja negra en la costura.
                        let above = [x as i32, y as i32 + 1, z as i32];
                        let own = [x as i32, y as i32, z as i32];
                        ao[index] = [AO_OPEN; 4];
                        sky[index] = [lights.sky_at(above).max(lights.sky_at(own)); 4];
                        if sample_block {
                            block_light[index] =
                                [lights.block_at(above).max(lights.block_at(own)); 4];
                        }
                        any = true;
                        continue;
                    }
                    let mut plane = [x as i32 * 8, y as i32 * 8, z as i32 * 8];
                    plane[dir as usize / 2] += normal_face;
                    (ao[index], sky[index], block_light[index]) =
                        lights.face_light(volume, dir, plane, [8, 8], ao_mode, sample_block);
                    any = true;
                }
            }
            if !any {
                continue;
            }
            merge_lit(
                &mut mask,
                LitChannels {
                    ao: &ao,
                    sky: &sky,
                    block: &block_light,
                },
                SEC,
                SEC,
                dir,
                |u, v, w, h, material, ao, sky, block| {
                    let (x, y, z) = plane_to_xyz(dir, u, v, n);
                    out.coarse.push(LitQuad {
                        plane: [x as u16, y as u16, z as u16],
                        size: [w as u16, h as u16],
                        dir,
                        material,
                        ao,
                        sky,
                        block,
                    });
                },
            );
        }
    }
}

fn mesh_lit_fine(
    volume: &ao::AoVolume<'_, '_>,
    affected: &[bool],
    lights: &LightHalo<'_>,
    ao_mode: AoMode,
    out: &mut LitMesh,
) {
    let mut cavities = CavityLight::new(volume, lights);
    let mut mask = [AIR; 8 * 8];
    let mut ao = [[AO_OPEN; 4]; 8 * 8];
    let mut sky = [[0u8; 4]; 8 * 8];
    let mut block_light = [[0u8; 4]; 8 * 8];
    let sample_block = lights.has_block_light();
    for y in 0..SEC {
        for z in 0..SEC {
            for x in 0..SEC {
                if !affected[vx_core::idx(x, y, z)] {
                    continue;
                }
                let cell = [x as i32, y as i32, z as i32];
                let current = volume.cell(cell);
                let material = current.uniform_material();
                if material == Some(AIR) {
                    continue;
                }
                let values = current.raster();
                let full = material.is_some() || values.iter().all(|&block| block != AIR);
                let opaque = full || current.is_light_opaque();
                let emitter = sample_block && opaque && lights.block_at(cell) != 0;
                for dir in 0..6u8 {
                    let (dx, dy, dz) = crate::dir_offset(dir);
                    let adjacent = [cell[0] + dx, cell[1] + dy, cell[2] + dz];
                    let neighbor = volume.cell(adjacent);
                    let facing = neighbor.uniform_material();
                    let boundary = if dir.is_multiple_of(2) { 7 } else { 0 };
                    // Camino directo del terreno intacto junto a aire o cubos enteros.
                    if let (ao::AoCell::Full(block), Some(other)) = (&current, facing) {
                        if other == AIR {
                            let mut plane = cell.map(|v| v * 8);
                            if dir.is_multiple_of(2) {
                                plane[usize::from(dir / 2)] += 8;
                            }
                            let (ao, sky, block_light) = lights.face_light(
                                volume,
                                dir,
                                plane,
                                [8, 8],
                                ao_mode,
                                sample_block,
                            );
                            out.fine.push(LitQuad {
                                plane: plane.map(|v| v as u16),
                                size: [8, 8],
                                dir,
                                material: *block,
                                ao,
                                sky,
                                block: block_light,
                            });
                        }
                        continue;
                    }
                    let neighbor_opaque = facing.is_none() && neighbor.is_light_opaque();
                    let first = if full { boundary } else { 0 };
                    let last = if full { first + 1 } else { 8 };
                    for n in first..last {
                        let internal = n != boundary;
                        if !internal && facing.is_some_and(|block| block != AIR) {
                            continue;
                        }
                        // La superficie exterior hereda la escala de la cara original.
                        // Un emisor conserva el pico de luz en el centro de su cara.
                        // El fondo y las paredes de los huecos se resuelven aparte.
                        let surface = if !internal
                            && opaque
                            && !emitter
                            && !neighbor_opaque
                            && ao_mode == AoMode::Full
                        {
                            let mut plane = cell.map(|v| v * 8);
                            plane[usize::from(dir / 2)] += i32::from(dir.is_multiple_of(2)) * 8;
                            let (ao, sky, block) = lights.face_light(
                                volume,
                                dir,
                                plane,
                                [8, 8],
                                ao_mode,
                                sample_block,
                            );
                            // Sin sombra de contacto, un cubo colocado al aire libre
                            // conserva el muestreo fino de F6.
                            (!full || facing.is_none() || ao != [AO_OPEN; 4])
                                .then_some(surface::Surface { ao, sky, block })
                        } else {
                            None
                        };
                        mask.fill(AIR);
                        let mut any = false;
                        for v in 0..8 {
                            for u in 0..8 {
                                let (cx, cy, cz) = plane_to_xyz(dir, u, v, n);
                                let block = values[(cy * 8 + cz) * 8 + cx];
                                if block == AIR {
                                    continue;
                                }
                                let nb = [cx as i32 + dx, cy as i32 + dy, cz as i32 + dz];
                                let micro = nb.map(|v| v.rem_euclid(8) as u8);
                                let next = if internal {
                                    values
                                        [(nb[1] as usize * 8 + nb[2] as usize) * 8 + nb[0] as usize]
                                } else {
                                    neighbor.at(micro)
                                };
                                if next != AIR {
                                    continue;
                                }
                                let index = v * 8 + u;
                                mask[index] = block;
                                let mut plane = [
                                    x as i32 * 8 + cx as i32,
                                    y as i32 * 8 + cy as i32,
                                    z as i32 * 8 + cz as i32,
                                ];
                                if dir.is_multiple_of(2) {
                                    plane[dir as usize / 2] += 1;
                                }
                                if surface.is_some() {
                                    // Solo la huella de la pieza que pisa la cara
                                    // puede añadir oclusión local al degradado.
                                    ao[index] = if facing.is_none() {
                                        surface::contact(&neighbor, dir, micro)
                                    } else {
                                        [AO_OPEN; 4]
                                    };
                                    sky[index] = [0; 4];
                                    block_light[index] = [0; 4];
                                    any = true;
                                    continue;
                                }
                                // La muestra pertenece al microcubo de aire contiguo a la
                                // cara. Puede estar en la vecina si es el fondo del hueco.
                                if (internal && opaque) || (!internal && neighbor_opaque) {
                                    let air = if internal { cell } else { adjacent };
                                    let light = cavities.sample(air, micro, dir);
                                    if ao_mode == AoMode::Full {
                                        ao[index] = volume.quad_ao(dir, plane, [1, 1]);
                                    }
                                    sky[index] = [light.sky(); 4];
                                    block_light[index] = [light.block(); 4];
                                } else {
                                    (ao[index], sky[index], block_light[index]) = lights
                                        .face_light(
                                            volume,
                                            dir,
                                            plane,
                                            [1, 1],
                                            ao_mode,
                                            sample_block,
                                        );
                                }
                                any = true;
                            }
                        }
                        if !any {
                            continue;
                        }
                        merge_lit(
                            &mut mask,
                            LitChannels {
                                ao: &ao,
                                sky: &sky,
                                block: &block_light,
                            },
                            8,
                            8,
                            dir,
                            |u, v, w, h, material, ao, sky, block| {
                                let (cx, cy, cz) = plane_to_xyz(dir, u, v, n);
                                let mut plane = [
                                    (x * 8 + cx) as u16,
                                    (y * 8 + cy) as u16,
                                    (z * 8 + cz) as u16,
                                ];
                                if dir.is_multiple_of(2) {
                                    plane[dir as usize / 2] += 1;
                                }
                                let quad = LitQuad {
                                    plane,
                                    size: [w as u16, h as u16],
                                    dir,
                                    material,
                                    ao,
                                    sky,
                                    block,
                                };
                                if let Some(surface) = &surface {
                                    surface.emit(out, quad);
                                } else {
                                    out.fine.push(quad);
                                }
                            },
                        );
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
