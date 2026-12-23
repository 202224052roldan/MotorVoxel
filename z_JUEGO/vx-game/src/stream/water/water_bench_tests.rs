//! Banco de medida del mallado de agua (fase de rendimiento, sin GPU).
//!
//! Separa las tres fases de CPU que el streamer ejecuta en el hilo principal en
//! water_mesh_section: DenseField::build, mesh_water y to_lit. La subida real a GPU
//! se mide aparte con vx-render-wgpu y un dispositivo real (no con un backend no-op).
//!
//! Se ejecuta a mano:
//!
//!   cargo test --release -p vx-game water_bench -- --ignored --nocapture
//!
//! Escenarios: lago somero (agua generada hasta y=8), oceano profundo (agua hasta y=31 y
//! seccion inferior entera de agua) y una capa de agua simulada sobre una seccion con
//! escalones y huecos (lateral/halo inferior). Los tiempos son de pared de la CPU; no
//! incluyen la subida a GPU.

use std::collections::BTreeMap;
use std::hint::black_box;
use std::sync::Arc;
use std::time::Instant;
use vx_core::fasthash::FastMap as HashMap;

use vx_core::light::{LightSection, LightStore, LIGHT_BYTES};
use vx_core::{idx, Section, AIR, SEC_VOLUME, STONE, WATER};
use vx_mesh::water::{mesh_water, WaterMesh};

use super::*;

const REPETICIONES: usize = 30;
const CALENTAMIENTO: usize = 3;
const COORD: Coord3 = [0, 0, 0];

fn seccion_agua(top: usize, suelo: vx_core::BlockId) -> Arc<Section> {
    let mut raw = vec![AIR; SEC_VOLUME];
    for y in 0..32 {
        for z in 0..32 {
            for x in 0..32 {
                let i = idx(x, y, z);
                if y == 0 {
                    raw[i] = suelo;
                } else if y <= top {
                    raw[i] = WATER;
                }
            }
        }
    }
    Arc::new(Section::from_raw(&raw))
}

fn seccion_escalones() -> Arc<Section> {
    let mut raw = vec![AIR; SEC_VOLUME];
    for y in 0..32 {
        for z in 0..32 {
            for x in 0..32 {
                let i = idx(x, y, z);
                if y == 0 {
                    raw[i] = STONE;
                } else if (x < 16 && y <= 8) || (x >= 16 && y <= 4) {
                    raw[i] = WATER;
                }
            }
        }
    }
    for y in 3..=7 {
        for z in 6..=10 {
            for x in 3..=7 {
                raw[idx(x, y, z)] = AIR;
            }
        }
    }
    Arc::new(Section::from_raw(&raw))
}

struct Escenario {
    loaded: HashMap<Coord3, Arc<Section>>,
    layers: LayerMirror,
    lights: LightStore,
}

fn escenario_lago_somero() -> Escenario {
    let mut loaded = HashMap::default();
    let centro = seccion_agua(8, STONE);
    for dx in -1..=1 {
        for dz in -1..=1 {
            loaded.insert([dx, 0, dz], Arc::clone(&centro));
            loaded.insert([dx, 1, dz], Arc::new(Section::uniform(AIR)));
            loaded.insert([dx, -1, dz], Arc::new(Section::uniform(STONE)));
        }
    }
    Escenario {
        loaded,
        layers: LayerMirror::default(),
        lights: luz_uniforme(),
    }
}

fn escenario_oceano_profundo() -> Escenario {
    let mut loaded = HashMap::default();
    let centro = seccion_agua(31, STONE);
    for dx in -1..=1 {
        for dz in -1..=1 {
            loaded.insert([dx, 0, dz], Arc::clone(&centro));
            loaded.insert([dx, 1, dz], Arc::new(Section::uniform(AIR)));
            loaded.insert([dx, -1, dz], Arc::new(Section::uniform(WATER)));
        }
    }
    Escenario {
        loaded,
        layers: LayerMirror::default(),
        lights: luz_uniforme(),
    }
}

fn escenario_escalones() -> Escenario {
    let mut loaded = HashMap::default();
    let centro = seccion_escalones();
    for dx in -1..=1 {
        for dz in -1..=1 {
            loaded.insert([dx, 0, dz], Arc::clone(&centro));
            loaded.insert([dx, 1, dz], Arc::new(Section::uniform(AIR)));
            loaded.insert([dx, -1, dz], Arc::new(Section::uniform(STONE)));
        }
    }
    let mut layer = vec![0u8; vx_core::SEC_VOLUME];
    for y in 1..=8 {
        for z in 0..32 {
            for x in 0..32 {
                if (x < 16 && y <= 8) || (x >= 16 && y <= 4) {
                    layer[idx(x, y, z)] = vx_core::water::SOURCE | vx_core::water::MAX_LEVEL;
                }
            }
        }
    }
    let mut layers = BTreeMap::new();
    layers.insert(COORD, Arc::from(layer.into_boxed_slice()));
    Escenario {
        loaded,
        layers: LayerMirror { layers },
        lights: luz_uniforme(),
    }
}

fn escenario_seco() -> Escenario {
    let mut loaded = HashMap::default();
    for dx in -1..=1 {
        for dy in -1..=1 {
            for dz in -1..=1 {
                loaded.insert([dx, dy, dz], Arc::new(Section::uniform(AIR)));
            }
        }
    }
    Escenario {
        loaded,
        layers: LayerMirror::default(),
        lights: luz_uniforme(),
    }
}

fn escenario_gota_aislada() -> Escenario {
    let mut loaded = HashMap::default();
    let mut raw = vec![AIR; SEC_VOLUME];
    raw[idx(16, 0, 16)] = WATER;
    let centro = Arc::new(Section::from_raw(&raw));
    for dx in -1..=1 {
        for dz in -1..=1 {
            loaded.insert([dx, 0, dz], Arc::clone(&centro));
            loaded.insert([dx, 1, dz], Arc::new(Section::uniform(AIR)));
            loaded.insert([dx, -1, dz], Arc::new(Section::uniform(AIR)));
        }
    }
    Escenario {
        loaded,
        layers: LayerMirror::default(),
        lights: luz_uniforme(),
    }
}

fn escenario_columna_falling(capas: i32) -> Escenario {
    let mut loaded = HashMap::default();
    for dx in -1..=1 {
        for dz in -1..=1 {
            loaded.insert([dx, 0, dz], Arc::new(Section::uniform(AIR)));
            loaded.insert([dx, 1, dz], Arc::new(Section::uniform(AIR)));
            loaded.insert([dx, -1, dz], Arc::new(Section::uniform(AIR)));
        }
    }
    let mut layer = vec![0u8; vx_core::SEC_VOLUME];
    for y in 0..capas {
        layer[idx(16, y as usize, 16)] = vx_core::water::FALLING | 7;
    }
    let mut layers = BTreeMap::new();
    layers.insert(COORD, Arc::from(layer.into_boxed_slice()));
    Escenario {
        loaded,
        layers: LayerMirror { layers },
        lights: luz_uniforme(),
    }
}

fn luz_uniforme() -> LightStore {
    let mut lights = LightStore::new();
    for dx in -1..=1 {
        for dy in -1..=1 {
            for dz in -1..=1 {
                let payload = [0x0Fu8; LIGHT_BYTES];
                lights
                    .insert(
                        [dx, dy, dz],
                        LightSection::from_bytes(&payload).expect("payload de luz uniforme"),
                    )
                    .expect("insertar luz");
            }
        }
    }
    lights
}

fn fnv(mut h: u64, bytes: &[u8]) -> u64 {
    for b in bytes {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

fn hash_malla(mesh: &WaterMesh) -> u64 {
    let mut h = 0xcbf29ce484222325u64;
    for v in &mesh.verts {
        for p in v.pos {
            h = fnv(h, &p.to_le_bytes());
        }
        h = fnv(h, &[v.normal]);
        h = fnv(h, &[v.sky, v.block, v.depth, v.flow, u8::from(v.shore)]);
    }
    for i in &mesh.indices {
        h = fnv(h, &i.to_le_bytes());
    }
    h
}

fn hash_vertices(vertices: &[vx_render::lit_vertex::LitVertex], indices: &[u32]) -> u64 {
    let mut h = 0xcbf29ce484222325u64;
    for v in vertices {
        let mesh = v.mesh();
        for p in mesh.pos {
            h = fnv(h, &p.to_le_bytes());
        }
        h = fnv(h, &mesh.meta.to_le_bytes());
        h = fnv(h, &v.light_bits().to_le_bytes());
        h = fnv(h, &v.pad().to_le_bytes());
    }
    for i in indices {
        h = fnv(h, &i.to_le_bytes());
    }
    h
}

fn percentil(ordenados: &[f64], p: f64) -> f64 {
    let i = ((ordenados.len() as f64 * p).ceil() as usize).saturating_sub(1);
    ordenados[i.min(ordenados.len() - 1)]
}

fn imprimir(nombre: &str, fase: &str, mut tiempos: Vec<f64>) {
    tiempos.sort_by(f64::total_cmp);
    println!(
        "[agua-bench] {nombre:14} {fase:12} p50 {:8.3} p95 {:8.3} p99 {:8.3} ms (n={})",
        percentil(&tiempos, 0.50),
        percentil(&tiempos, 0.95),
        percentil(&tiempos, 0.99),
        tiempos.len()
    );
}

fn medir(nombre: &str, escenario: &Escenario) {
    let mut build = Vec::with_capacity(REPETICIONES);
    let mut mesh_t = Vec::with_capacity(REPETICIONES);
    let mut conv = Vec::with_capacity(REPETICIONES);
    let mut total = Vec::with_capacity(REPETICIONES);
    let mut quads = 0;
    let mut verts = 0;
    let mut indices = 0;
    let mut hash = 0;
    let mut hash_lit = 0;

    for i in 0..(CALENTAMIENTO + REPETICIONES) {
        let t = Instant::now();
        let field = DenseField::build(
            &escenario.loaded,
            &escenario.layers,
            &escenario.lights,
            COORD,
        );
        let d_build = t.elapsed().as_secs_f64() * 1000.0;
        let t = Instant::now();
        let mesh = mesh_water(&field);
        let d_mesh = t.elapsed().as_secs_f64() * 1000.0;
        let t = Instant::now();
        let (vertices, indices_lit) = to_lit(&mesh, 3);
        let d_conv = t.elapsed().as_secs_f64() * 1000.0;
        black_box((&vertices, &indices_lit, &mesh));
        if i >= CALENTAMIENTO {
            build.push(d_build);
            mesh_t.push(d_mesh);
            conv.push(d_conv);
            quads = mesh.quad_count();
            verts = vertices.len();
            indices = indices_lit.len();
            hash = hash_malla(&mesh);
            hash_lit = hash_vertices(&vertices, &indices_lit);
        }
    }
    for i in 0..(CALENTAMIENTO + REPETICIONES) {
        let t = Instant::now();
        let field = DenseField::build(
            &escenario.loaded,
            &escenario.layers,
            &escenario.lights,
            COORD,
        );
        let mesh = mesh_water(&field);
        let (vertices, indices_lit) = to_lit(&mesh, 3);
        black_box((&vertices, &indices_lit));
        if i >= CALENTAMIENTO {
            total.push(t.elapsed().as_secs_f64() * 1000.0);
        }
    }
    println!(
        "[agua-bench] {nombre:14} quads={quads} verts={verts} indices={indices} hash={hash:016x} hash_lit={hash_lit:016x}"
    );
    imprimir(nombre, "DenseField", build);
    imprimir(nombre, "mesh_water", mesh_t);
    imprimir(nombre, "to_lit", conv);
    imprimir(nombre, "total", total);
}

#[test]
#[ignore = "banco manual de CPU; ejecutar con --ignored --nocapture"]
fn bench_mallado_agua() {
    let lago = escenario_lago_somero();
    let oceano = escenario_oceano_profundo();
    let escalones = escenario_escalones();
    medir("lago_somero", &lago);
    medir("oceano_profundo", &oceano);
    medir("escalones_capa", &escalones);
    let seco = escenario_seco();
    let gota = escenario_gota_aislada();
    let columna12 = escenario_columna_falling(12);
    let columna32 = escenario_columna_falling(32);
    medir("seco", &seco);
    medir("gota_aislada", &gota);
    medir("columna_12_falling", &columna12);
    medir("columna_32_falling", &columna32);
}
