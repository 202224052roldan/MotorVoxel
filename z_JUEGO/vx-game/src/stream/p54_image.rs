//! Oráculo nuevo de imagen y banco reproducible, ejecutable también sobre main.
use super::p5_0_measure as measure;
use super::*;
use vx_render::{BackendInfo, Camera, FrameStats, RenderError};

pub(super) struct ImageBackend {
    base: measure::BackendMedida,
    capture: bool,
    pub(super) terrain: BTreeMap<Coord3, (usize, u64)>,
    /// Misma huella de terreno remapeando solo la capa auxiliar de follaje al índice previo a
    /// F9 (`55`) para demostrar identidad bit a bit del resto de vértices respecto a `main`.
    terrain_pre_clay_foliage: BTreeMap<Coord3, (usize, u64)>,
    pub(super) water: BTreeMap<Coord3, (usize, u64)>,
    pub(super) uploads: Vec<Coord3>,
}

fn normalize_pre_clay_foliage(vertices: &[LitVertex]) -> Vec<LitVertex> {
    const PRE_CLAY_FOLIAGE_LAYER: u16 = 55;
    vertices
        .iter()
        .map(|&v| {
            let mut mesh = v.mesh();
            if (mesh.meta & 0x1FFF) == vx_core::tex::foliage::LAYER {
                mesh.meta = (mesh.meta & !0x1FFF) | PRE_CLAY_FOLIAGE_LAYER;
            }
            LitVertex::with_pad(mesh, v.light(), v.pad())
        })
        .collect()
}

fn fingerprint<T: std::fmt::Debug>(vertices: &[T], indices: &[u32]) -> u64 {
    let mut hash = 0xcbf29ce484222325u64;
    for byte in format!("{vertices:?}/{indices:?}").bytes() {
        hash = (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3);
    }
    hash
}

impl RenderBackend for ImageBackend {
    fn info(&self) -> &BackendInfo {
        self.base.info()
    }
    fn size(&self) -> (u32, u32) {
        (1, 1)
    }
    fn resize(&mut self, _: u32, _: u32) {}
    fn upload_section(
        &mut self,
        key: SectionKey,
        vertices: &[MeshVertex],
        indices: &[u32],
    ) -> Result<(), RenderError> {
        self.terrain.insert(
            key.0,
            (
                indices.len() / 6,
                if self.capture {
                    fingerprint(vertices, indices)
                } else {
                    0
                },
            ),
        );
        self.uploads.push(key.0);
        Ok(())
    }
    fn upload_section_lit(
        &mut self,
        key: SectionKey,
        vertices: &[LitVertex],
        indices: &[u32],
    ) -> Result<(), RenderError> {
        self.terrain.insert(
            key.0,
            (
                indices.len() / 6,
                if self.capture {
                    fingerprint(vertices, indices)
                } else {
                    0
                },
            ),
        );
        self.terrain_pre_clay_foliage.insert(
            key.0,
            (
                indices.len() / 6,
                if self.capture {
                    fingerprint(&normalize_pre_clay_foliage(vertices), indices)
                } else {
                    0
                },
            ),
        );
        self.uploads.push(key.0);
        Ok(())
    }
    fn remove_section(&mut self, key: SectionKey) {
        self.terrain.remove(&key.0);
        self.terrain_pre_clay_foliage.remove(&key.0);
    }
    fn resident_sections(&self) -> usize {
        self.terrain.len()
    }
    fn set_camera(&mut self, _: Camera) {}
    fn render(&mut self, _: f32) -> Result<FrameStats, RenderError> {
        Ok(FrameStats::default())
    }
    fn enable_water(&mut self) -> Result<(), RenderError> {
        Ok(())
    }
    fn upload_water_section(
        &mut self,
        key: SectionKey,
        vertices: &[LitVertex],
        indices: &[u32],
    ) -> Result<(), RenderError> {
        self.water.insert(
            key.0,
            (
                indices.len() / 6,
                if self.capture {
                    fingerprint(vertices, indices)
                } else {
                    0
                },
            ),
        );
        Ok(())
    }
    fn remove_water_section(&mut self, key: SectionKey) {
        self.water.remove(&key.0);
    }
}

/// Backend de imagen **vacío**, para montar escenarios propios desde otros bancos (D7).
///
/// `world()` monta el escenario de P5.4 sobre Plain; este constructor deja el lienzo limpio
/// para que D7 (F8-P5.2) compare huellas de malla sobre terreno real de `Scenic`.
pub(super) fn backend() -> ImageBackend {
    ImageBackend {
        base: measure::BackendMedida::nuevo(),
        capture: true,
        terrain: BTreeMap::new(),
        terrain_pre_clay_foliage: BTreeMap::new(),
        water: BTreeMap::new(),
        uploads: Vec::new(),
    }
}

pub(super) fn world() -> (Streamer, ImageBackend) {
    let mut s = Streamer::new_lit(2, WorldKind::Plain, measure::SEED, 2);
    let mut backend = ImageBackend {
        base: measure::BackendMedida::nuevo(),
        capture: true,
        terrain: BTreeMap::new(),
        terrain_pre_clay_foliage: BTreeMap::new(),
        water: BTreeMap::new(),
        uploads: Vec::new(),
    };
    s.set_inflight_mult(3);
    s.set_result_slack(32);
    s.set_mesh_reserve(2);
    measure::congelar_generacion(&mut s, &mut backend.base, measure::camara(1));
    let mut columns: Vec<_> = s.target.iter().copied().collect();
    columns.sort_unstable();
    for col in columns {
        let version = s.versions[&col];
        let sections =
            vx_core::gen::generate_column(WorldKind::Plain, col[0], col[1], measure::SEED)
                .into_iter()
                .map(Arc::new)
                .collect();
        s.apply_result(
            &mut backend,
            JobResult::ColumnGenerated {
                col,
                version,
                sections,
                elapsed_us: 0,
            },
        );
    }
    settle(&mut s, &mut backend, measure::camara(1));
    s.enable_water(&mut backend)
        .expect("backend de prueba con agua");
    // La publicación es guionada: el hilo real no puede añadir entradas entre pasos.
    s.sim = None;
    settle(&mut s, &mut backend, measure::camara(1));
    (s, backend)
}

pub(super) fn settle(s: &mut Streamer, backend: &mut ImageBackend, camera: [f32; 3]) {
    let start = Instant::now();
    let mut quiet = 0;
    while start.elapsed() < Duration::from_secs(30) {
        let before = s.stats.jobs_done;
        s.update(backend, camera, 12, 48);
        if s.jobs.inflight() == 0 && s.stats.jobs_done == before {
            quiet += 1;
        } else {
            quiet = 0;
        }
        if quiet == 4 {
            return;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    panic!("el mundo no se asentó");
}

pub(super) fn publish(s: &mut Streamer, water: &mut vx_core::water::WaterSim) {
    let dirty = water
        .take_dirty_sections()
        .into_iter()
        .map(|coord| sim::DirtyLayer {
            coord,
            cells: water.layer(coord).map(Arc::from),
        })
        .collect();
    s.water_apply_published(sim::PublishedWater {
        dirty,
        ..Default::default()
    });
}

#[test]
fn p54_settled_image_matches_main() {
    let (mut s, mut backend) = world();
    let mut water = vx_core::water::WaterSim::new();
    for x in [15, 31, 32] {
        let cell = [x, 70, 16];
        s.place_shape(
            measure::origen_mundo(cell),
            &measure::bloque(),
            vx_core::ROCK,
        )
        .expect("edición");
        water.place_source(
            &sim::SectionTerrain {
                sections: &s.loaded,
            },
            x,
            75,
            18,
        );
    }
    for _ in 0..12 {
        water.step(&sim::SectionTerrain {
            sections: &s.loaded,
        });
    }
    publish(&mut s, &mut water);
    settle(&mut s, &mut backend, measure::camara(1));
    let terrain_quads: usize = backend.terrain.values().map(|v| v.0).sum();
    let water_quads: usize = backend.water.values().map(|v| v.0).sum();
    let hash = fingerprint(&[(&backend.terrain, &backend.water)], &[]);
    let pre_clay_hash = fingerprint(&[(&backend.terrain_pre_clay_foliage, &backend.water)], &[]);
    println!(
        "P54 imagen: terreno {terrain_quads} quads, agua {water_quads} quads, hash {hash:016x}"
    );
    // F9 añadió `CLAY` y JG-11 `TORCH` al final del catálogo (`LAYERS = 57`), desplazando
    // solo `foliage::LAYER` de 55 a 57. Se fija la huella actual y además se conserva el
    // oráculo histórico de `main` remapeando únicamente `foliage::LAYER -> 55`.
    assert_eq!(
        (terrain_quads, water_quads, hash),
        (15166, 133, 0xd3716e8c64092386)
    );
    assert_eq!(
        pre_clay_hash, 0x6fd7a4bdfdcdef5a,
        "solo debe cambiar el índice de capa de follaje respecto a main"
    );
}

#[test]
#[ignore = "banco release con cámara en movimiento, generación y agua fluyendo"]
fn p54_moving_water_latency() {
    let (mut s, mut backend) = world();
    backend.capture = false;
    s.set_stream_budget(Some(Duration::from_millis(2)));
    let mut water = vx_core::water::WaterSim::new();
    water.place_source(
        &sim::SectionTerrain {
            sections: &s.loaded,
        },
        17,
        75,
        18,
    );
    let mut frames = Vec::new();
    let mut times = Vec::new();
    for edit in 0..30 {
        let camera = [16.0 + edit as f32 * 8.0, 48.0, 16.0];
        let section = [(camera[0] as i32).div_euclid(32), 1, 0];
        let base = if edit % 2 == 0 { [16; 3] } else { [0; 3] };
        let shift = (edit / 2) % 4 * 2;
        let cell = measure::celda_aire(&s, section, [base[0] + shift, base[1], base[2] + shift]);
        let origin = measure::origen(section, cell);
        s.erase_shape(origin, &measure::forma()).expect("borrar");
        settle(&mut s, &mut backend, camera);
        backend.uploads.clear();
        let start = Instant::now();
        s.place_shape(origin, &measure::forma(), vx_core::ROCK)
            .expect("editar");
        let targets = measure::marcadas_por(&s, s.edit_serial);
        let mut first = BTreeMap::new();
        water.place_source(
            &sim::SectionTerrain {
                sections: &s.loaded,
            },
            camera[0] as i32 + 1,
            75,
            18,
        );
        assert!(water.is_active(), "fuente fresca en cada edición");
        let mut uploaded = false;
        for frame in 1..=120 {
            water.step(&sim::SectionTerrain {
                sections: &s.loaded,
            });
            publish(&mut s, &mut water);
            // Desplazamiento dentro del frame además de cruzar columnas entre ediciones.
            let mut moving = camera;
            moving[2] += frame as f32 * 0.1;
            s.update(&mut backend, moving, 12, 48);
            for &coord in &backend.uploads {
                if targets.contains(&coord) {
                    first.entry(coord).or_insert(frame);
                }
            }
            if first.len() == targets.len() {
                frames.extend(first.values().copied().map(f64::from));
                times.push(start.elapsed().as_secs_f64() * 1000.0);
                uploaded = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(uploaded, "edición {edit} sin subir: objetivos {targets:?}, subidas {first:?}, espera {:?}, en vuelo {:?}", s.mesh_waiting, s.mesh_inflight);
    }
    frames.sort_by(f64::total_cmp);
    times.sort_by(f64::total_cmp);
    println!(
        "P54 movimiento+agua: 30 ediciones, n={} secciones p50/p95 {:.0}/{:.0} frames {:.2}/{:.2} ms",
        frames.len(),
        measure::percentil(&frames, 50.0),
        measure::percentil(&frames, 95.0),
        measure::percentil(&times, 50.0),
        measure::percentil(&times, 95.0)
    );
}
