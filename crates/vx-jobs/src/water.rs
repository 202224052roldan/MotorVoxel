//! Mallado de agua en el worker (F9-P2).
//!
//! Hasta F9-P1 el streamer mallaba el agua en el hilo principal: construía el campo denso de
//! la sección (`DenseField`), llamaba a `mesh_water` y convertía a vértices de 12 B dentro del
//! presupuesto del frame. Esta unidad de trabajo mueve exactamente esas tres fases al pool:
//!
//! * el hilo principal solo reúne `Arc` (27 secciones de terreno, 27 capas de agua y la luz de
//!   la sección) y el worker hace todo lo demás;
//! * el resultado lleva la identidad de la petición (`request`) para que el streamer descarte
//!   lo rancio sin tocar el mapa ni la GPU;
//! * es el **mismo** código de campo, mallador y conversión que antes: la malla no cambia.

use std::sync::Arc;

use vx_core::boxels::is_solid;
use vx_core::gen::HydroLayer;
use vx_core::light::LightSection;
use vx_core::{Section, WATER};
use vx_mesh::water::{mesh_water, WaterField, WaterMesh};
use vx_render::lit_vertex::{LitVertex, VertexLight};
use vx_render::MeshVertex;

use crate::{Coord3, Slots};

/// Lado del cubo con halo: 32 + una celda a cada lado.
const PAD: usize = 34;
/// Capas por debajo de la sección: la profundidad de columna del mallador baja hasta 32
/// celdas (`MAX_COLUMN` de `vx_mesh::water`), así que hace falta la sección de abajo entera.
pub const BELOW: i32 = 32;
/// Capas en Y: `-BELOW..=32`.
const PAD_Y: usize = BELOW as usize + 33;

/// Entrada de un trabajo de mallado de agua: todo lo que el worker va a leer.
///
/// Los `Slots` se indexan `[dx + 1][dy + 1][dz + 1]` respecto a `coord`, como los de las
/// mallas iluminadas.
pub struct WaterWork {
    pub coord: Coord3,
    /// Identidad única de la petición (sin reutilización): el streamer solo acepta el
    /// resultado si coincide con la que ocupa el slot de esa sección.
    pub request: u64,
    /// Capa de textura del agua (de la tabla de baldosas).
    pub layer: u16,
    /// Terreno que ve el agua (incluidas las ediciones de bloque entero).
    pub sections: Slots<Option<Arc<Section>>>,
    /// Capas de agua simulada publicadas por `vx-sim`.
    pub layers: Slots<Option<Arc<[u8]>>>,
    /// Luz de la sección central, si el almacén ya la tiene.
    pub light: Option<Arc<LightSection>>,
}

/// Malla de agua lista para subir a la GPU (vacía = `None` en el resultado).
pub struct WaterBuilt {
    pub vertices: Vec<LitVertex>,
    pub indices: Vec<u32>,
    pub tris: u32,
}

/// Campo denso de una sección para el mallador de agua (X/Z en -1..=32, Y en -32..=32).
///
/// Se rellena **una vez** por sección leyendo directamente las 27 secciones vecinas y sus
/// capas de agua: el mallador consulta cada celda varias veces y con mapas hash por celda era
/// el cuello de botella (decenas de ms por sección de mar).
pub struct DenseField {
    water: Vec<u8>,
    solid: Vec<bool>,
    /// Cielo (nibble bajo) y bloque (nibble alto) de las 32³ celdas de la sección.
    light: Vec<u8>,
    /// Corriente de río por columna de la sección (32×32, códigos de flujo del mallador);
    /// vacío si no hay capa de ríos.
    current: Vec<u8>,
}

/// Código de flujo del mallador para cada dirección D8 (E, SE, S, SO, O, NO, N, NE).
const D8_TO_FLOW: [u8; 8] = [1, 5, 3, 6, 2, 7, 4, 8];

/// Índice en el campo, o `None` fuera de él (el mallador nunca debe pedirlo; si lo hace,
/// se responde como sólido seco en vez de hacer pánico).
#[inline]
fn pad_index(x: i32, y: i32, z: i32) -> Option<usize> {
    let inside = (-1..=32).contains(&x) && (-BELOW..=32).contains(&y) && (-1..=32).contains(&z);
    inside.then(|| ((y + BELOW) as usize * PAD + (z + 1) as usize) * PAD + (x + 1) as usize)
}

impl DenseField {
    /// Construye el campo de la sección `coord`.
    ///
    /// `section_at` y `layer_at` responden por coordenadas absolutas de sección (solo se
    /// piden las 27 del entorno de `coord`); `light` es la luz de la sección central.
    pub fn build<'a>(
        coord: Coord3,
        section_at: impl Fn(Coord3) -> Option<&'a Section>,
        layer_at: impl Fn(Coord3) -> Option<&'a [u8]>,
        light_section: Option<&LightSection>,
    ) -> Self {
        let mut water = vec![0u8; PAD * PAD * PAD_Y];
        let mut solid = vec![false; PAD * PAD * PAD_Y];
        // Rango local por eje y desplazamiento de sección: -1 → celda 31 de la vecina, etc.
        let spans = |d: i32| -> (std::ops::Range<i32>, i32) {
            match d {
                -1 => (31..32, -32),
                0 => (0..32, 0),
                _ => (0..1, 32),
            }
        };
        // En Y, la sección de abajo entra entera (profundidad de columna).
        let spans_y = |d: i32| -> (std::ops::Range<i32>, i32) {
            match d {
                -1 => (32 - BELOW..32, -32),
                _ => spans(d),
            }
        };
        for dy in -1..=1 {
            for dz in -1..=1 {
                for dx in -1..=1 {
                    let key = [coord[0] + dx, coord[1] + dy, coord[2] + dz];
                    let section = section_at(key);
                    let layer = layer_at(key);
                    let (ys, oy) = spans_y(dy);
                    let (zs, oz) = spans(dz);
                    let (xs, ox) = spans(dx);
                    for ly in ys.clone() {
                        for lz in zs.clone() {
                            for lx in xs.clone() {
                                let Some(i) = pad_index(lx + ox, ly + oy, lz + oz) else {
                                    continue;
                                };
                                let Some(section) = section else {
                                    // Lo no cargado frena el agua como un sólido.
                                    solid[i] = true;
                                    continue;
                                };
                                let block = section.get(lx as usize, ly as usize, lz as usize);
                                solid[i] = is_solid(block);
                                let over = layer.map_or(0, |cells| {
                                    cells[vx_core::idx(lx as usize, ly as usize, lz as usize)]
                                });
                                water[i] = if over != 0 {
                                    over
                                } else if vx_core::material_of(block) == vx_core::material_of(WATER)
                                {
                                    vx_core::water::SOURCE | vx_core::water::MAX_LEVEL
                                } else {
                                    0
                                };
                            }
                        }
                    }
                }
            }
        }
        let mut light = vec![0x0Fu8; 32 * 32 * 32];
        if let Some(section) = light_section {
            for y in 0..32usize {
                for z in 0..32usize {
                    for x in 0..32usize {
                        if let Ok(cell) = section.get(x, y, z) {
                            light[vx_core::idx(x, y, z)] = cell.sky() | (cell.block() << 4);
                        }
                    }
                }
            }
        }
        Self {
            water,
            solid,
            light,
            current: Vec::new(),
        }
    }

    /// Añade la corriente de los ríos de `hydro` a las columnas de la sección `coord`.
    ///
    /// El agua generada de un río está llena y en reposo, así que el mallador no le saca
    /// dirección de los niveles; la red sí sabe hacia dónde corre cada tramo. Es solo dibujo.
    pub fn with_current(mut self, coord: Coord3, hydro: &dyn HydroLayer) -> Self {
        let mut current = vec![0u8; 32 * 32];
        let mut any = false;
        for z in 0..32 {
            for x in 0..32 {
                if let Some(sample) = hydro.river_at(coord[0] * 32 + x, coord[2] * 32 + z) {
                    current[(z * 32 + x) as usize] = D8_TO_FLOW[usize::from(sample.flow & 7)];
                    any = true;
                }
            }
        }
        if any {
            self.current = current;
        }
        self
    }

    /// Campo de un trabajo: lee solo los `Arc` que el hilo principal reunió.
    pub fn from_work(work: &WaterWork) -> Self {
        let slot = |key: Coord3| -> Option<[usize; 3]> {
            let d = [
                key[0] - work.coord[0] + 1,
                key[1] - work.coord[1] + 1,
                key[2] - work.coord[2] + 1,
            ];
            d.iter()
                .all(|v| (0..3).contains(v))
                .then(|| [d[0] as usize, d[1] as usize, d[2] as usize])
        };
        Self::build(
            work.coord,
            |key| {
                let [x, y, z] = slot(key)?;
                work.sections[x][y][z].as_deref()
            },
            |key| {
                let [x, y, z] = slot(key)?;
                work.layers[x][y][z].as_deref()
            },
            work.light.as_deref(),
        )
    }
}

impl WaterField for DenseField {
    fn water(&self, x: i32, y: i32, z: i32) -> u8 {
        pad_index(x, y, z).map_or(0, |i| self.water[i])
    }

    fn solid(&self, x: i32, y: i32, z: i32) -> bool {
        pad_index(x, y, z).is_none_or(|i| self.solid[i])
    }

    fn light(&self, x: i32, y: i32, z: i32) -> (u8, u8) {
        let packed = self.light[vx_core::idx(x as usize, y as usize, z as usize)];
        (packed & 15, packed >> 4)
    }

    fn current(&self, x: i32, _y: i32, z: i32) -> u8 {
        if self.current.is_empty() || !(0..32).contains(&x) || !(0..32).contains(&z) {
            return 0;
        }
        self.current[(z * 32 + x) as usize]
    }
}

/// Convierte la malla de CPU en vértices de 12 B listos para subir.
///
/// Pad del vértice: bits 0-7 espesor en octavos, 8-10 dirección de flujo, 11 orilla y 12 el
/// bit alto de la dirección (solo la diagonal 8; sin capa de ríos siempre es 0).
pub fn to_lit(mesh: &WaterMesh, layer: u16) -> (Vec<LitVertex>, Vec<u32>) {
    let vertices = mesh
        .verts
        .iter()
        .map(|v| {
            // Bit 15 de x: coordenadas finas (octavos de bloque).
            let position = [v.pos[0] | 0x8000, v.pos[1], v.pos[2]];
            let light =
                VertexLight::new(v.sky.min(15), v.block.min(15), 3, 0).unwrap_or(VertexLight::DARK);
            let pad = u16::from(v.depth)
                | (u16::from(v.flow & 7) << 8)
                | (u16::from(v.shore) << 11)
                | (u16::from((v.flow >> 3) & 1) << 12);
            LitVertex::with_pad(MeshVertex::new(position, v.normal, layer), light, pad)
        })
        .collect();
    (vertices, mesh.indices.clone())
}

/// Hace todo el trabajo de una sección de agua: campo, malla y conversión.
///
/// `None` si la malla sale vacía (el streamer retira entonces la que hubiera subida).
pub fn mesh_work(work: &WaterWork) -> Option<WaterBuilt> {
    mesh_work_with(work, None)
}

/// Como [`mesh_work`], con la corriente de la capa de ríos si la hay.
pub fn mesh_work_with(work: &WaterWork, hydro: Option<&dyn HydroLayer>) -> Option<WaterBuilt> {
    let mut field = DenseField::from_work(work);
    if let Some(hydro) = hydro {
        field = field.with_current(work.coord, hydro);
    }
    let mesh = mesh_water(&field);
    if mesh.is_empty() {
        return None;
    }
    let tris = mesh.tris();
    let (vertices, indices) = to_lit(&mesh, work.layer);
    Some(WaterBuilt {
        vertices,
        indices,
        tris,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use vx_core::light::LIGHT_BYTES;
    use vx_core::water::{MAX_LEVEL, SOURCE};
    use vx_core::{AIR, SEC_VOLUME, STONE};

    /// Generador congruencial para datos reproducibles.
    struct Lcg(u64);
    impl Lcg {
        fn next(&mut self) -> u32 {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (self.0 >> 33) as u32
        }
    }

    fn seccion(rng: &mut Lcg, agua: bool) -> Arc<Section> {
        let mut raw = vec![AIR; SEC_VOLUME];
        for cell in raw.iter_mut() {
            *cell = match rng.next() % 9 {
                0 | 1 => STONE,
                2..=5 if agua => WATER,
                _ => AIR,
            };
        }
        Arc::new(Section::from_fn(|x, y, z| raw[vx_core::idx(x, y, z)]))
    }

    fn capa(rng: &mut Lcg) -> Arc<[u8]> {
        let cells: Vec<u8> = (0..SEC_VOLUME)
            .map(|_| match rng.next() % 6 {
                0 => ((rng.next() % 7) + 1) as u8,
                1 => SOURCE | MAX_LEVEL,
                _ => 0,
            })
            .collect();
        Arc::from(cells)
    }

    /// El campo del worker, que lee `Slots`, es celda por celda el de la lectura directa
    /// por coordenadas: el indexado `[dx + 1][dy + 1][dz + 1]` no se cruza.
    #[test]
    fn el_campo_del_trabajo_coincide_con_la_lectura_directa() {
        for seed in [1u64, 9, 20261027] {
            let mut rng = Lcg(seed);
            let coord = [3, -2, 7];
            let mut work = WaterWork {
                coord,
                request: 1,
                layer: 3,
                sections: Default::default(),
                layers: Default::default(),
                light: None,
            };
            let mut mapa_s = std::collections::HashMap::new();
            let mut mapa_l = std::collections::HashMap::new();
            for x in 0..3usize {
                for y in 0..3usize {
                    for z in 0..3usize {
                        // Deja algún hueco sin cargar para probar el borde sólido.
                        if matches!(rng.next() % 11, 0) {
                            continue;
                        }
                        let key = [
                            coord[0] + x as i32 - 1,
                            coord[1] + y as i32 - 1,
                            coord[2] + z as i32 - 1,
                        ];
                        let s = seccion(&mut rng, true);
                        work.sections[x][y][z] = Some(Arc::clone(&s));
                        mapa_s.insert(key, s);
                        if matches!(rng.next() % 3, 0) {
                            let l = capa(&mut rng);
                            work.layers[x][y][z] = Some(Arc::clone(&l));
                            mapa_l.insert(key, l);
                        }
                    }
                }
            }
            let bytes: Vec<u8> = (0..LIGHT_BYTES)
                .map(|_| (rng.next() & 0xFF) as u8)
                .collect();
            let luz = LightSection::from_bytes(&bytes).expect("luz válida");
            work.light = Some(Arc::new(luz));

            let del_trabajo = DenseField::from_work(&work);
            let directo = DenseField::build(
                coord,
                |k| mapa_s.get(&k).map(|s| &**s),
                |k| mapa_l.get(&k).map(|l| &**l),
                work.light.as_deref(),
            );
            for z in -1..=32 {
                for y in -BELOW..=32 {
                    for x in -1..=32 {
                        assert_eq!(del_trabajo.water(x, y, z), directo.water(x, y, z));
                        assert_eq!(del_trabajo.solid(x, y, z), directo.solid(x, y, z));
                    }
                }
            }
            for z in 0..32 {
                for y in 0..32 {
                    for x in 0..32 {
                        assert_eq!(del_trabajo.light(x, y, z), directo.light(x, y, z));
                    }
                }
            }
            // Y la malla completa sale igual por las dos vías.
            let a = mesh_work(&work);
            let b = {
                let m = mesh_water(&directo);
                (!m.is_empty()).then(|| to_lit(&m, 3))
            };
            match (a, b) {
                (None, None) => {}
                (Some(a), Some((vertices, indices))) => {
                    assert_eq!(a.vertices.len(), vertices.len());
                    assert_eq!(a.indices, indices);
                }
                _ => panic!("una vía da malla y la otra no (seed {seed})"),
            }
        }
    }

    /// Fuera del entorno 3x3x3 no hay nada que leer: el worker no puede pedir otra cosa.
    #[test]
    fn una_seccion_ausente_cuenta_como_solida() {
        let work = WaterWork {
            coord: [0, 0, 0],
            request: 1,
            layer: 3,
            sections: Default::default(),
            layers: Default::default(),
            light: None,
        };
        let field = DenseField::from_work(&work);
        assert!(field.solid(0, 0, 0));
        assert_eq!(field.water(0, 0, 0), 0);
        assert!(mesh_work(&work).is_none());
    }

    /// Capa de ríos de prueba: un cauce recto en las columnas `x` de 10 a 12 de la sección
    /// de origen, que corre hacia el noreste (D8 = 7).
    struct Cauce;
    impl HydroLayer for Cauce {
        fn id(&self) -> vx_core::gen::hydro::HydroId {
            vx_core::gen::hydro::HydroId::new(99)
        }
        fn river_at(&self, x: i32, _z: i32) -> Option<vx_core::gen::hydro::RiverSample> {
            (10..=12)
                .contains(&x)
                .then_some(vx_core::gen::hydro::RiverSample {
                    bed: 0,
                    water: 1,
                    river: 1,
                    flow: 7,
                })
        }
    }

    /// Un plano de agua en reposo: sin capa de ríos no lleva dirección; con ella, solo las
    /// columnas del cauce llevan la del río (aquí la diagonal 8, que usa el bit 12 del pad).
    #[test]
    fn el_agua_en_reposo_toma_la_corriente_del_rio() {
        let mut work = WaterWork {
            coord: [0, 0, 0],
            request: 1,
            layer: 3,
            sections: Default::default(),
            layers: Default::default(),
            light: None,
        };
        let plano = Arc::new(Section::from_fn(|_, y, _| if y == 4 { WATER } else { AIR }));
        let aire = Arc::new(Section::from_fn(|_, _, _| AIR));
        for x in 0..3usize {
            for y in 0..3usize {
                for z in 0..3usize {
                    work.sections[x][y][z] = Some(Arc::clone(if y == 1 { &plano } else { &aire }));
                }
            }
        }
        let flow_of = |v: &LitVertex| ((v.pad() >> 8) & 7) | (((v.pad() >> 12) & 1) << 3);
        let quieto = mesh_work(&work).expect("hay agua");
        assert!(quieto.vertices.iter().all(|v| flow_of(v) == 0));

        let con_rio = mesh_work_with(&work, Some(&Cauce)).expect("hay agua");
        let mut en_cauce = 0;
        for quad in con_rio.vertices.chunks(4) {
            if quad[0].mesh().meta >> 13 != 2 {
                continue;
            }
            let xs: Vec<u16> = quad
                .iter()
                .map(|v| (v.mesh().pos[0] & 0x7FFF) / 8)
                .collect();
            let (x0, x1) = (*xs.iter().min().unwrap(), *xs.iter().max().unwrap());
            let dentro = x0 >= 10 && x1 <= 13;
            let fuera = x1 <= 10 || x0 >= 13;
            assert!(
                dentro || fuera,
                "una cara cruza el borde del cauce: {x0}..{x1}"
            );
            let esperado = if dentro { 8 } else { 0 };
            assert!(quad.iter().all(|v| flow_of(v) == esperado), "x {x0}..{x1}");
            en_cauce += usize::from(dentro);
        }
        assert_eq!(en_cauce, 3 * 32, "una cara por celda del cauce");
        // El mar de alrededor se sigue fundiendo en rectángulos grandes.
        assert!(con_rio.vertices.len() < quieto.vertices.len() + 4 * (3 * 32 + 8));
    }
}
