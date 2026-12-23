//! Malla de agua (F9 adelantada, pase transparente independiente del terreno).
//!
//! Es una ruta **aparte** del terreno: el terreno sigue sin dibujar agua y esta malla se
//! dibuja después, con transparencia. Produce una superficie suave (alturas promediadas en
//! las esquinas), caras laterales solo donde el vecino no es agua ni sólido y ninguna cara
//! interna entre celdas de agua.
//!
//! Cada vértice lleva, además de posición y luz, la **profundidad de columna** (cuánta agua
//! hay bajo ese punto, en octavos de bloque), la dirección de flujo y una marca de orilla.
//! Con eso el shader calcula la transparencia por espesor sin leer la profundidad de escena.
//!
//! Coordenadas: **octavos de bloque** locales a la sección (0..=256), el mismo espacio fino
//! del terreno F6; el llamante marca el bit fino al convertir a `LitVertex`.

use vx_core::water::{FALLING, LEVEL_MASK, SOURCE};

/// Octavos por bloque.
pub const UNIT: i32 = 8;
/// Profundidad máxima codificable (octavos): 255 → 31,875 bloques.
pub const MAX_DEPTH: i32 = 255;
/// Cuántas celdas hacia abajo se cuentan para la profundidad de columna.
const MAX_COLUMN: i32 = 32;
/// Columnas de halo del campo (x y z en -1..=32).
const DEPTH_PAD: usize = 34;
/// Capas de profundidad precalculadas: y en -MAX_COLUMN..=31.
///
/// El mallador solo pide profundidad para las capas 0..32 (exclusivo); la capa 32 no se
/// usa, así que no se calcula y no se consulta y=33, que queda fuera del contrato del halo.
const DEPTH_Y_LAST: i32 = 31;
const DEPTH_Y_COUNT: usize = (MAX_COLUMN * 2 + 1) as usize;
/// A partir de cuántas capas con agua compensa precalcular la profundidad de columna.
///
/// Por debajo de este umbral el recorrido directo (O(profundidad) por celda) es más
/// barato que el pase único de 34x34x65. El océano profundo (32 capas) está muy por encima.
const DEPTH_CACHE_MIN_LAYERS: usize = 12;
/// Además de las capas, la primera capa mojada debe tener suficiente agua para que el
/// pase único compense. Una columna estrecha de 32 capas solo tiene 1 celda por capa.
const DEPTH_CACHE_MIN_WET_CELLS: usize = 256;
/// A partir de cuántas celdas mojadas de una capa compensa cachear esquinas/flujo/luz.
/// Por debajo, el camino directo evita preparar 34x34 esquinas para una gota aislada.
const LAYER_CACHE_MIN_WET_CELLS: usize = 256;
/// Solo se intenta omitir una capa interna si tiene suficientes celdas mojadas; así el
/// chequeo no se paga en capas dispersas.
const INTERIOR_MIN_WET_CELLS: usize = 256;

/// Lectura del entorno de una sección, en coordenadas locales; los vecinos de -1 y 32 forman el
/// halo de una celda.
pub trait WaterField {
    /// Byte de agua de la celda (ver `vx_core::water`); 0 = sin agua.
    fn water(&self, x: i32, y: i32, z: i32) -> u8;
    /// ¿La celda es sólida (no deja pasar agua)?
    fn solid(&self, x: i32, y: i32, z: i32) -> bool;
    /// Luz `(cielo, bloque)` de la celda, 0..=15.
    fn light(&self, x: i32, y: i32, z: i32) -> (u8, u8);
    /// Corriente de fondo de la celda, con los códigos de [`WaterVertexCpu::flow`]; 0 = ninguna.
    ///
    /// Solo se consulta cuando los niveles de agua no marcan dirección (agua en reposo): es la
    /// corriente de un río generado, que está lleno y quieto pero corre aguas abajo.
    fn current(&self, _x: i32, _y: i32, _z: i32) -> u8 {
        0
    }
}

/// Vértice de CPU de la malla de agua.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WaterVertexCpu {
    /// Posición en octavos de bloque locales a la sección.
    pub pos: [u16; 3],
    /// Normal 0..=5 como en el terreno (2 = +Y).
    pub normal: u8,
    pub sky: u8,
    pub block: u8,
    /// Profundidad de columna bajo el vértice, en octavos (0..=255).
    pub depth: u8,
    /// Dirección de flujo: 0 ninguna, 1 +x, 2 -x, 3 +z, 4 -z. Las diagonales (5 +x+z,
    /// 6 -x+z, 7 -x-z, 8 +x-z) solo salen de [`WaterField::current`].
    pub flow: u8,
    /// El vértice toca un sólido (franja de espuma).
    pub shore: bool,
}

/// Malla de agua de una sección.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WaterMesh {
    pub verts: Vec<WaterVertexCpu>,
    pub indices: Vec<u32>,
}

impl WaterMesh {
    pub fn quad_count(&self) -> usize {
        self.indices.len() / 6
    }

    pub fn is_empty(&self) -> bool {
        self.indices.is_empty()
    }

    pub fn tris(&self) -> u32 {
        (self.indices.len() / 3) as u32
    }

    pub fn vertex_bytes(&self) -> usize {
        self.verts.len() * 12
    }

    pub fn index_bytes(&self) -> usize {
        self.indices.len() * 4
    }
}

#[inline]
fn has(cell: u8) -> bool {
    cell & LEVEL_MASK != 0 || cell & SOURCE != 0
}

/// Altura de la superficie de una celda de agua en octavos (1..=8): 8 si hay agua encima o
/// cae; si no, el nivel (el agua quieta llena llega a 7/8, como un cubo con el borde bajo).
fn height<F: WaterField>(f: &F, x: i32, y: i32, z: i32) -> i32 {
    height_cell(f, x, y, z, f.water(x, y, z))
}

/// Igual que height, pero recibe ya el byte de la celda para no volver a pedirlo.
fn height_cell<F: WaterField>(f: &F, x: i32, y: i32, z: i32, cell: u8) -> i32 {
    let up = f.water(x, y + 1, z);
    if up != 0 && has(up) || cell & FALLING != 0 {
        return UNIT;
    }
    i32::from(cell & LEVEL_MASK).clamp(1, UNIT - 1)
}

/// Agua continua bajo la celda, en octavos, incluida su propia altura.
fn column_depth<F: WaterField>(f: &F, x: i32, y: i32, z: i32) -> i32 {
    let mut total = height(f, x, y, z);
    let mut yy = y - 1;
    while total < MAX_DEPTH && y - yy <= MAX_COLUMN && has(f.water(x, yy, z)) {
        total += UNIT;
        yy -= 1;
    }
    total.min(MAX_DEPTH)
}

/// Profundidad de columna precalculada para las 34x34 columnas del halo y las 65 capas
/// (y en -32..=32). Evita repetir el recorrido descendente por cada capa y celda.
///
/// La fórmula es la misma que column_depth: altura de la celda más 8 octavos por cada
/// celda de agua consecutiva debajo, con tope de 32 celdas y 255 octavos.
struct DepthCache {
    values: Vec<u8>,
}

impl DepthCache {
    #[inline]
    fn index(x: i32, y: i32, z: i32) -> usize {
        ((y + MAX_COLUMN) as usize * DEPTH_PAD + (z + 1) as usize) * DEPTH_PAD + (x + 1) as usize
    }

    #[inline]
    fn get(&self, x: i32, y: i32, z: i32) -> i32 {
        i32::from(self.values[Self::index(x, y, z)])
    }

    fn build<F: WaterField>(f: &F) -> Self {
        let mut values = vec![0u8; DEPTH_PAD * DEPTH_PAD * DEPTH_Y_COUNT];
        for z in -1..=32 {
            for x in -1..=32 {
                let mut below = 0i32;
                for y in -MAX_COLUMN..=DEPTH_Y_LAST {
                    let cell = f.water(x, y, z);
                    if has(cell) {
                        let total = (height_cell(f, x, y, z, cell) + UNIT * below).min(MAX_DEPTH);
                        values[Self::index(x, y, z)] = total as u8;
                    }
                    below = if has(cell) {
                        (below + 1).min(MAX_COLUMN)
                    } else {
                        0
                    };
                }
            }
        }
        Self { values }
    }
}

/// Dirección de flujo de una celda: hacia el vecino con menos agua (o hacia un hueco). Si los
/// niveles no marcan ninguna, la corriente de fondo del campo.
fn flow_dir<F: WaterField>(f: &F, x: i32, y: i32, z: i32) -> u8 {
    let level = |cell: u8| -> i32 {
        if cell & FALLING != 0 || cell & SOURCE != 0 {
            7
        } else {
            i32::from(cell & LEVEL_MASK)
        }
    };
    let own = level(f.water(x, y, z));
    let mut best = (own, 0u8);
    for (code, (dx, dz)) in [(1u8, (1, 0)), (2, (-1, 0)), (3, (0, 1)), (4, (0, -1))] {
        let (nx, nz) = (x + dx, z + dz);
        if f.solid(nx, y, nz) {
            continue;
        }
        let here = level(f.water(nx, y, nz));
        // Un vecino sin agua cuyo suelo está libre es una caída: atrae el flujo.
        let candidate = if here == 0 && !f.solid(nx, y - 1, nz) {
            -1
        } else {
            here
        };
        if candidate < best.0 {
            best = (candidate, code);
        }
    }
    if best.1 != 0 {
        best.1
    } else {
        f.current(x, y, z)
    }
}

/// Esquina de la superficie: altura, profundidad de columna y contacto con un sólido.
type Corner = (i32, i32, bool);

/// Cara lateral: `(dx, dz, normal, esquina A, esquina B, datos A, datos B)`.
type Side = (i32, i32, u8, [i32; 2], [i32; 2], Corner, Corner);

/// Datos por celda de una capa horizontal, calculados una sola vez (el mallador los consulta
/// varias veces por celda y la profundidad de columna recorre el agua hacia abajo).
#[derive(Clone, Copy, Default)]
struct Info {
    solid: bool,
    wet: bool,
    above_wet: bool,
    height: i32,
    depth: i32,
}

/// Capa `y` con halo (índices `[z + 1][x + 1]`, x y z en -1..=32).
struct Layer {
    info: [[Info; 34]; 34],
    /// Celdas mojadas reales (agua no sólida), para elegir el camino de preparación.
    wet: usize,
}

fn layer_info<F: WaterField>(f: &F, y: i32, depths: Option<&DepthCache>) -> Box<Layer> {
    let mut layer = Box::new(Layer {
        info: [[Info::default(); 34]; 34],
        wet: 0,
    });
    for z in -1..=32 {
        for x in -1..=32 {
            let solid = f.solid(x, y, z);
            let cell = f.water(x, y, z);
            let wet = !solid && has(cell);
            let info = &mut layer.info[(z + 1) as usize][(x + 1) as usize];
            info.solid = solid;
            info.wet = wet;
            if wet {
                layer.wet += 1;
                info.above_wet = has(f.water(x, y + 1, z));
                info.height = height_cell(f, x, y, z, cell);
                info.depth =
                    depths.map_or_else(|| column_depth(f, x, y, z), |cache| cache.get(x, y, z));
            }
        }
    }
    layer
}

/// Esquina `(cx, cz)`: altura y profundidad promedio de las celdas de agua que la comparten,
/// y si toca un sólido.
fn corner(layer: &Layer, cx: i32, cz: i32) -> Corner {
    let mut height_sum = 0;
    let mut depth_sum = 0;
    let mut count = 0;
    let mut shore = false;
    let mut full = false;
    for (ox, oz) in [(-1, -1), (0, -1), (-1, 0), (0, 0)] {
        let info = &layer.info[(cz + oz + 1) as usize][(cx + ox + 1) as usize];
        if info.solid {
            shore = true;
            continue;
        }
        if !info.wet {
            continue;
        }
        if info.above_wet {
            full = true;
        }
        height_sum += info.height;
        depth_sum += info.depth;
        count += 1;
    }
    if count == 0 {
        return (1, 0, shore);
    }
    let h = if full { UNIT } else { height_sum / count };
    (h, depth_sum / count, shore)
}

/// ¿La capa no puede emitir ninguna cara? Ocurre en las capas internas de un océano:
/// todas las celdas de agua tienen agua encima (ninguna cara superior) y todos sus vecinos
/// laterales son agua con la misma altura (ninguna cara lateral). Los vecinos sólidos no
/// emiten cara y tampoco rompen la condición.
fn layer_is_interior<F: WaterField>(f: &F, layer: &Layer, y: i32) -> bool {
    // Si todas las celdas de agua de la capa tienen la misma altura, las esquinas que
    // promedian sus alturas también dan esa altura. Así una cara lateral contra otra celda
    // de agua no puede sobresalir (high == low) y basta con exigir que el vecino sea agua.
    let mut altura: Option<i32> = None;
    for z in 0..32 {
        for x in 0..32 {
            let info = &layer.info[(z + 1) as usize][(x + 1) as usize];
            if !info.wet {
                continue;
            }
            if !info.above_wet {
                return false;
            }
            match altura {
                Some(h) if h != info.height => return false,
                Some(_) => {}
                None => altura = Some(info.height),
            }
            for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                let (nx, nz) = (x + dx, z + dz);
                if f.solid(nx, y, nz) {
                    continue;
                }
                let neighbor = &layer.info[(nz + 1) as usize][(nx + 1) as usize];
                if !neighbor.wet || neighbor.height != info.height {
                    return false;
                }
            }
        }
    }
    true
}

/// Datos de una capa que el mallador consulta muchas veces: esquinas, flujo y luz.
/// Se calculan una sola vez por capa para no repetir corner/flow_dir/light por celda.
struct LayerCaches {
    corners: Option<[[Corner; 34]; 34]>,
    flow: Option<[[u8; 32]; 32]>,
    light: Option<[[(u8, u8); 32]; 32]>,
}

impl LayerCaches {
    #[inline]
    fn corner(&self, layer: &Layer, x: i32, z: i32) -> Corner {
        self.corners
            .as_ref()
            .map_or_else(|| corner(layer, x, z), |c| c[z as usize][x as usize])
    }

    #[inline]
    fn flow<F: WaterField>(&self, f: &F, x: i32, y: i32, z: i32) -> u8 {
        self.flow
            .as_ref()
            .map_or_else(|| flow_dir(f, x, y, z), |c| c[z as usize][x as usize])
    }

    #[inline]
    fn light<F: WaterField>(&self, f: &F, x: i32, y: i32, z: i32) -> (u8, u8) {
        self.light
            .as_ref()
            .map_or_else(|| f.light(x, y, z), |c| c[z as usize][x as usize])
    }

    fn build<F: WaterField>(f: &F, layer: &Layer, y: i32) -> Self {
        // En una capa dispersa (una gota, una columna estrecha) preparar 34x34 esquinas y
        // 32x32 flujos/luces cuesta más que calcularlos al vuelo para las pocas celdas.
        if layer.wet < LAYER_CACHE_MIN_WET_CELLS {
            return Self {
                corners: None,
                flow: None,
                light: None,
            };
        }
        let mut corners = [[(1, 0, false); 34]; 34];
        for cz in 0..=32 {
            for cx in 0..=32 {
                corners[cz as usize][cx as usize] = corner(layer, cx, cz);
            }
        }
        let mut flow = [[0u8; 32]; 32];
        let mut light = [[(15u8, 0u8); 32]; 32];
        for z in 0..32 {
            for x in 0..32 {
                flow[z as usize][x as usize] = flow_dir(f, x, y, z);
                light[z as usize][x as usize] = f.light(x, y, z);
            }
        }
        Self {
            corners: Some(corners),
            flow: Some(flow),
            light: Some(light),
        }
    }
}

fn push_quad(mesh: &mut WaterMesh, quad: [WaterVertexCpu; 4]) {
    let base = mesh.verts.len() as u32;
    mesh.verts.extend_from_slice(&quad);
    mesh.indices
        .extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
}

/// Atributos de una celda de superficie plana (todas sus esquinas iguales, sin orilla ni
/// corriente): las celdas contiguas con los mismos atributos se funden en un solo rectángulo.
type FlatKey = (i32, i32, u8, u8);

/// Si la superficie de la celda es plana y uniforme devuelve sus atributos.
fn flat_key<F: WaterField>(
    f: &F,
    layer: &Layer,
    caches: &LayerCaches,
    x: i32,
    y: i32,
    z: i32,
) -> Option<FlatKey> {
    let me = &layer.info[(z + 1) as usize][(x + 1) as usize];
    if !me.wet || me.above_wet {
        return None;
    }
    if caches.flow(f, x, y, z) != 0 {
        return None;
    }
    let c = [
        caches.corner(layer, x, z),
        caches.corner(layer, x + 1, z),
        caches.corner(layer, x + 1, z + 1),
        caches.corner(layer, x, z + 1),
    ];
    if c.iter().any(|k| k.2 || *k != c[0]) {
        return None;
    }
    let (sky, block) = caches.light(f, x, y, z);
    Some((c[0].0, c[0].1, sky, block))
}

/// Funde en rectángulos las superficies planas de una capa `y` y devuelve qué celdas ya
/// quedaron cubiertas (el resto se emite celda a celda).
fn merge_flat_tops<F: WaterField>(
    f: &F,
    layer: &Layer,
    caches: &LayerCaches,
    y: i32,
    mesh: &mut WaterMesh,
) -> [[bool; 32]; 32] {
    let mut keys: [[Option<FlatKey>; 32]; 32] = [[None; 32]; 32];
    for z in 0..32 {
        for x in 0..32 {
            keys[z as usize][x as usize] = flat_key(f, layer, caches, x, y, z);
        }
    }
    let mut done = [[false; 32]; 32];
    for z in 0..32usize {
        for x in 0..32usize {
            let Some(key) = keys[z][x] else { continue };
            if done[z][x] {
                continue;
            }
            let mut w = 1;
            while x + w < 32 && !done[z][x + w] && keys[z][x + w] == Some(key) {
                w += 1;
            }
            let mut d = 1;
            'grow: while z + d < 32 {
                for xx in x..x + w {
                    if done[z + d][xx] || keys[z + d][xx] != Some(key) {
                        break 'grow;
                    }
                }
                d += 1;
            }
            for row in done.iter_mut().skip(z).take(d) {
                for cell in row.iter_mut().skip(x).take(w) {
                    *cell = true;
                }
            }
            let (height, depth, sky, block) = key;
            let vertex = |cx: usize, cz: usize| WaterVertexCpu {
                pos: [
                    (cx as i32 * UNIT).clamp(0, 256) as u16,
                    (y * UNIT + height).clamp(0, 256) as u16,
                    (cz as i32 * UNIT).clamp(0, 256) as u16,
                ],
                normal: 2,
                sky,
                block,
                depth: depth.clamp(0, MAX_DEPTH) as u8,
                flow: 0,
                shore: false,
            };
            push_quad(
                mesh,
                [
                    vertex(x, z),
                    vertex(x + w, z),
                    vertex(x + w, z + d),
                    vertex(x, z + d),
                ],
            );
        }
    }
    done
}

/// Construye la malla de agua de la sección cuyo agua y terreno lee el campo.
pub fn mesh_water<F: WaterField>(field: &F) -> WaterMesh {
    mesh_water_impl(field)
}

/// Referencia original aislada, solo para pruebas de equivalencia.
#[cfg(test)]
fn mesh_water_sin_cache<F: WaterField>(field: &F) -> WaterMesh {
    referencia::mesh_water_original(field)
}

fn mesh_water_impl<F: WaterField>(field: &F) -> WaterMesh {
    let mut mesh = WaterMesh::default();
    // Capas con agua, en orden. Las capas sin una gota no cuestan casi nada.
    let mut layers = Vec::with_capacity(32);
    for y in 0..32 {
        if (0..32).any(|z| (0..32).any(|x| has(field.water(x, y, z)))) {
            layers.push(y);
        }
    }
    // En océano profundo el recorrido de profundidad por celda y capa domina el mallado;
    // el pase único del halo lo sustituye. Se decide con la primera capa mojada: si tiene
    // suficiente agua y hay muchas capas, compensa; en una columna estrecha no.
    let num_layers = layers.len();
    let mut depths = None;
    for y in layers {
        let layer = layer_info(field, y, depths.as_ref());
        if depths.is_none()
            && num_layers >= DEPTH_CACHE_MIN_LAYERS
            && layer.wet >= DEPTH_CACHE_MIN_WET_CELLS
        {
            depths = Some(DepthCache::build(field));
        }
        // En un océano, las capas por debajo de la superficie no emiten nada: saltarlas
        // evita construir sus esquinas, flujo y luz y recorrer sus celdas. En capas
        // dispersas el chequeo no compensa.
        if layer.wet >= INTERIOR_MIN_WET_CELLS && layer_is_interior(field, &layer, y) {
            continue;
        }
        let caches = LayerCaches::build(field, &layer, y);
        let merged = merge_flat_tops(field, &layer, &caches, y, &mut mesh);
        for z in 0..32 {
            for x in 0..32 {
                let cell = field.water(x, y, z);
                if !has(cell) || field.solid(x, y, z) {
                    continue;
                }
                let (sky, block) = caches.light(field, x, y, z);
                let flow = caches.flow(field, x, y, z);
                let base = |px: i32, py: i32, pz: i32, normal: u8, depth: i32, shore: bool| {
                    WaterVertexCpu {
                        pos: [
                            (px * UNIT).clamp(0, 256) as u16,
                            py.clamp(0, 256) as u16,
                            (pz * UNIT).clamp(0, 256) as u16,
                        ],
                        normal,
                        sky,
                        block,
                        depth: depth.clamp(0, MAX_DEPTH) as u8,
                        flow,
                        shore,
                    }
                };

                // Esquinas en el orden (x0,z0), (x1,z0), (x1,z1), (x0,z1).
                let c00 = caches.corner(&layer, x, z);
                let c10 = caches.corner(&layer, x + 1, z);
                let c11 = caches.corner(&layer, x + 1, z + 1);
                let c01 = caches.corner(&layer, x, z + 1);
                let top = |c: Corner| y * UNIT + c.0;

                // Cara superior: solo si no hay agua encima y no la cubrió ya un rectángulo.
                if !has(field.water(x, y + 1, z)) && !merged[z as usize][x as usize] {
                    push_quad(
                        &mut mesh,
                        [
                            base(x, top(c00), z, 2, c00.1, c00.2),
                            base(x + 1, top(c10), z, 2, c10.1, c10.2),
                            base(x + 1, top(c11), z + 1, 2, c11.1, c11.2),
                            base(x, top(c01), z + 1, 2, c01.1, c01.2),
                        ],
                    );
                }

                // Caras laterales: (dx, dz, normal, esquina A, esquina B) con A y B en orden
                // de recorrido del borde.
                let sides: [Side; 4] = [
                    (1, 0, 0, [x + 1, z], [x + 1, z + 1], c10, c11),
                    (-1, 0, 1, [x, z + 1], [x, z], c01, c00),
                    (0, 1, 4, [x + 1, z + 1], [x, z + 1], c11, c01),
                    (0, -1, 5, [x, z], [x + 1, z], c00, c10),
                ];
                for (dx, dz, normal, a, b, ca, cb) in sides {
                    let (nx, nz) = (x + dx, z + dz);
                    if field.solid(nx, y, nz) {
                        continue;
                    }
                    let neighbor = field.water(nx, y, nz);
                    // El borde inferior: el suelo de la celda, o la superficie del vecino.
                    let (low_a, low_b) = if has(neighbor) {
                        let hn = y * UNIT + layer.info[(nz + 1) as usize][(nx + 1) as usize].height;
                        (hn, hn)
                    } else {
                        (y * UNIT, y * UNIT)
                    };
                    let (high_a, high_b) = (top(ca), top(cb));
                    if high_a <= low_a && high_b <= low_b {
                        continue;
                    }
                    let (low_a, low_b) = (low_a.min(high_a), low_b.min(high_b));
                    // Profundidad en los vértices bajos: la del alto menos el tramo que baja.
                    let depth_low = |c: Corner, high: i32, low: i32| c.1 - (high - low);
                    push_quad(
                        &mut mesh,
                        [
                            base(
                                a[0],
                                low_a,
                                a[1],
                                normal,
                                depth_low(ca, high_a, low_a),
                                true,
                            ),
                            base(
                                b[0],
                                low_b,
                                b[1],
                                normal,
                                depth_low(cb, high_b, low_b),
                                true,
                            ),
                            base(b[0], high_b, b[1], normal, cb.1, cb.2),
                            base(a[0], high_a, a[1], normal, ca.1, ca.2),
                        ],
                    );
                }
            }
        }
    }
    mesh
}

/// Referencia aislada del mallador original (add1cc3), solo para pruebas. No usa
/// DepthCache, LayerCaches, flat_key cacheado ni el salto de capas internas.
#[cfg(test)]
mod referencia {
    use super::*;

    fn flat_key_original<F: WaterField>(
        f: &F,
        layer: &Layer,
        x: i32,
        y: i32,
        z: i32,
    ) -> Option<FlatKey> {
        let me = &layer.info[(z + 1) as usize][(x + 1) as usize];
        if !me.wet || me.above_wet {
            return None;
        }
        if flow_dir(f, x, y, z) != 0 {
            return None;
        }
        let c = [
            corner(layer, x, z),
            corner(layer, x + 1, z),
            corner(layer, x + 1, z + 1),
            corner(layer, x, z + 1),
        ];
        if c.iter().any(|k| k.2 || *k != c[0]) {
            return None;
        }
        let (sky, block) = f.light(x, y, z);
        Some((c[0].0, c[0].1, sky, block))
    }

    fn merge_flat_tops_original<F: WaterField>(
        f: &F,
        layer: &Layer,
        y: i32,
        mesh: &mut WaterMesh,
    ) -> [[bool; 32]; 32] {
        let mut keys: [[Option<FlatKey>; 32]; 32] = [[None; 32]; 32];
        for z in 0..32 {
            for x in 0..32 {
                keys[z as usize][x as usize] = flat_key_original(f, layer, x, y, z);
            }
        }
        let mut done = [[false; 32]; 32];
        for z in 0..32usize {
            for x in 0..32usize {
                let Some(key) = keys[z][x] else { continue };
                if done[z][x] {
                    continue;
                }
                let mut w = 1;
                while x + w < 32 && !done[z][x + w] && keys[z][x + w] == Some(key) {
                    w += 1;
                }
                let mut d = 1;
                'grow: while z + d < 32 {
                    for xx in x..x + w {
                        if done[z + d][xx] || keys[z + d][xx] != Some(key) {
                            break 'grow;
                        }
                    }
                    d += 1;
                }
                for row in done.iter_mut().skip(z).take(d) {
                    for cell in row.iter_mut().skip(x).take(w) {
                        *cell = true;
                    }
                }
                let (height, depth, sky, block) = key;
                let vertex = |cx: usize, cz: usize| WaterVertexCpu {
                    pos: [
                        (cx as i32 * UNIT).clamp(0, 256) as u16,
                        (y * UNIT + height).clamp(0, 256) as u16,
                        (cz as i32 * UNIT).clamp(0, 256) as u16,
                    ],
                    normal: 2,
                    sky,
                    block,
                    depth: depth.clamp(0, MAX_DEPTH) as u8,
                    flow: 0,
                    shore: false,
                };
                push_quad(
                    mesh,
                    [
                        vertex(x, z),
                        vertex(x + w, z),
                        vertex(x + w, z + d),
                        vertex(x, z + d),
                    ],
                );
            }
        }
        done
    }

    pub(super) fn mesh_water_original<F: WaterField>(field: &F) -> WaterMesh {
        let mut mesh = WaterMesh::default();
        for y in 0..32 {
            if !(0..32).any(|z| (0..32).any(|x| has(field.water(x, y, z)))) {
                continue;
            }
            let layer = layer_info(field, y, None);
            let merged = merge_flat_tops_original(field, &layer, y, &mut mesh);
            for z in 0..32 {
                for x in 0..32 {
                    let cell = field.water(x, y, z);
                    if !has(cell) || field.solid(x, y, z) {
                        continue;
                    }
                    let (sky, block) = field.light(x, y, z);
                    let flow = flow_dir(field, x, y, z);
                    let base = |px: i32, py: i32, pz: i32, normal: u8, depth: i32, shore: bool| {
                        WaterVertexCpu {
                            pos: [
                                (px * UNIT).clamp(0, 256) as u16,
                                py.clamp(0, 256) as u16,
                                (pz * UNIT).clamp(0, 256) as u16,
                            ],
                            normal,
                            sky,
                            block,
                            depth: depth.clamp(0, MAX_DEPTH) as u8,
                            flow,
                            shore,
                        }
                    };
                    let c00 = corner(&layer, x, z);
                    let c10 = corner(&layer, x + 1, z);
                    let c11 = corner(&layer, x + 1, z + 1);
                    let c01 = corner(&layer, x, z + 1);
                    let top = |c: Corner| y * UNIT + c.0;
                    if !has(field.water(x, y + 1, z)) && !merged[z as usize][x as usize] {
                        push_quad(
                            &mut mesh,
                            [
                                base(x, top(c00), z, 2, c00.1, c00.2),
                                base(x + 1, top(c10), z, 2, c10.1, c10.2),
                                base(x + 1, top(c11), z + 1, 2, c11.1, c11.2),
                                base(x, top(c01), z + 1, 2, c01.1, c01.2),
                            ],
                        );
                    }
                    let sides: [Side; 4] = [
                        (1, 0, 0, [x + 1, z], [x + 1, z + 1], c10, c11),
                        (-1, 0, 1, [x, z + 1], [x, z], c01, c00),
                        (0, 1, 4, [x + 1, z + 1], [x, z + 1], c11, c01),
                        (0, -1, 5, [x, z], [x + 1, z], c00, c10),
                    ];
                    for (dx, dz, normal, a, b, ca, cb) in sides {
                        let (nx, nz) = (x + dx, z + dz);
                        if field.solid(nx, y, nz) {
                            continue;
                        }
                        let neighbor = field.water(nx, y, nz);
                        let (low_a, low_b) = if has(neighbor) {
                            let hn =
                                y * UNIT + layer.info[(nz + 1) as usize][(nx + 1) as usize].height;
                            (hn, hn)
                        } else {
                            (y * UNIT, y * UNIT)
                        };
                        let (high_a, high_b) = (top(ca), top(cb));
                        if high_a <= low_a && high_b <= low_b {
                            continue;
                        }
                        let (low_a, low_b) = (low_a.min(high_a), low_b.min(high_b));
                        let depth_low = |c: Corner, high: i32, low: i32| c.1 - (high - low);
                        push_quad(
                            &mut mesh,
                            [
                                base(
                                    a[0],
                                    low_a,
                                    a[1],
                                    normal,
                                    depth_low(ca, high_a, low_a),
                                    true,
                                ),
                                base(
                                    b[0],
                                    low_b,
                                    b[1],
                                    normal,
                                    depth_low(cb, high_b, low_b),
                                    true,
                                ),
                                base(b[0], high_b, b[1], normal, cb.1, cb.2),
                                base(a[0], high_a, a[1], normal, ca.1, ca.2),
                            ],
                        );
                    }
                }
            }
        }
        mesh
    }
}

#[cfg(test)]
mod tests;
