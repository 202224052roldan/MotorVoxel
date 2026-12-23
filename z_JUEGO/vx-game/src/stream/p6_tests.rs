//! D4 (F7-P6): mover luces no toca bloques, LightStore, versiones, colas ni mallas.
//!
//! Fixture estable: 9 columnas cargadas, luz de cielo insertada y un pool sin despachos
//! (max_dispatch = 0). Durante 600 frames se ejecuta la MISMA ruta runtime que el juego:
//! SceneLights recalcula antorcha + proyectil + mob + órbitas y el backend recibe la lista
//! por set_dynamic_lights; el Streamer se actualiza con su API normal.
//!
//! Se comparan hashes y contadores antes/después: rejilla de bloques, payload de luz,
//! revisiones de malla, serial de edición, versiones de columna, colas pendientes y
//! contadores del streamer. Cualquier escritura de geometría se detecta en el backend.

use super::*;

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use glam::Vec3;
use vx_render::lights::DynamicLight;
use vx_render::Camera;

use crate::scene_lights::{SceneLightConfig, SceneLights};

#[derive(Default)]
struct LightsBackend {
    uploads: u64,
    removed: u64,
    uploaded_bytes: u64,
    uploaded_hash: u64,
    dynamic_calls: u64,
    last_light_count: usize,
    max_light_count: usize,
}

impl RenderBackend for LightsBackend {
    fn info(&self) -> &vx_render::BackendInfo {
        static INFO: std::sync::OnceLock<vx_render::BackendInfo> = std::sync::OnceLock::new();
        INFO.get_or_init(|| vx_render::BackendInfo {
            name: String::from("luces-falso"),
            backend: String::from("ninguno"),
            device_type: String::from("cpu"),
            max_texture_dim: 0,
            max_array_layers: 0,
        })
    }

    fn size(&self) -> (u32, u32) {
        (1, 1)
    }

    fn resize(&mut self, _width: u32, _height: u32) {}

    fn upload_section(
        &mut self,
        _key: SectionKey,
        vertices: &[MeshVertex],
        indices: &[u32],
    ) -> Result<(), vx_render::RenderError> {
        self.uploads += 1;
        let mut hasher = DefaultHasher::new();
        for vertex in vertices {
            vertex.pos.hash(&mut hasher);
            vertex.meta.hash(&mut hasher);
        }
        indices.hash(&mut hasher);
        self.uploaded_hash = hasher.finish();
        self.uploaded_bytes = self
            .uploaded_bytes
            .saturating_add((vertices.len() * MeshVertex::SIZE + indices.len() * 4) as u64);
        Ok(())
    }

    fn upload_section_lit(
        &mut self,
        _key: SectionKey,
        vertices: &[LitVertex],
        indices: &[u32],
    ) -> Result<(), vx_render::RenderError> {
        self.uploads += 1;
        let mut hasher = DefaultHasher::new();
        for vertex in vertices {
            let mesh = vertex.mesh();
            mesh.pos.hash(&mut hasher);
            mesh.meta.hash(&mut hasher);
            vertex.light_bits().hash(&mut hasher);
            vertex.pad().hash(&mut hasher);
        }
        indices.hash(&mut hasher);
        self.uploaded_hash = hasher.finish();
        self.uploaded_bytes = self
            .uploaded_bytes
            .saturating_add((vertices.len() * LitVertex::SIZE + indices.len() * 4) as u64);
        Ok(())
    }

    fn remove_section(&mut self, _key: SectionKey) {
        self.removed += 1;
    }

    fn resident_sections(&self) -> usize {
        0
    }

    fn set_camera(&mut self, _camera: Camera) {}

    fn set_dynamic_lights(
        &mut self,
        lights: &[DynamicLight],
    ) -> Result<(), vx_render::RenderError> {
        self.dynamic_calls += 1;
        self.last_light_count = lights.len();
        self.max_light_count = self.max_light_count.max(lights.len());
        Ok(())
    }

    fn render(&mut self, _t: f32) -> Result<vx_render::FrameStats, vx_render::RenderError> {
        Ok(vx_render::FrameStats::default())
    }
}

fn section_column(sy: i32) -> Arc<Section> {
    Arc::new(Section::from_fn(|_x, ly, _z| {
        if sy == 0 && ly == 0 {
            vx_core::STONE
        } else {
            vx_core::AIR
        }
    }))
}

fn loaded_grid(s: &mut Streamer, backend: &mut LightsBackend) {
    let mut version = 1u64;
    for dz in -1..=1 {
        for dx in -1..=1 {
            let col = [dx, dz];
            s.versions.insert(col, version);
            let sections = (0..s.column_height).map(section_column).collect();
            assert!(s.apply_result(
                backend,
                JobResult::ColumnGenerated {
                    col,
                    version,
                    sections,
                    elapsed_us: 0,
                }
            ));
            version += 1;
        }
    }
    s.update(backend, [16.0, 16.0, 16.0], 0, 0);
}

fn sky_all(level: u8) -> LightSection {
    let mut light = LightSection::dark();
    if level > 0 {
        for y in 0..vx_core::SEC {
            for z in 0..vx_core::SEC {
                for x in 0..vx_core::SEC {
                    light
                        .set(x, y, z, vx_core::light::LightCell::new(level, 0).unwrap())
                        .unwrap();
                }
            }
        }
    }
    light
}

fn insert_all_light(s: &mut Streamer, level: u8) {
    let coords: Vec<Coord3> = s.loaded.keys().copied().collect();
    for coord in coords {
        s.light.insert(coord, sky_all(level)).expect("revisión");
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Snapshot {
    blocks_hash: u64,
    light_hash: u64,
    light_sections: usize,
    light_bytes: u64,
    revisions: Vec<(Coord3, u64)>,
    edit_serial: u64,
    versions: Vec<(Coord2, u64)>,
    pending_mesh: Vec<Coord3>,
    light_pending: Vec<Coord2>,
    light_inflight: Vec<Coord2>,
    mesh_inflight: Vec<(Coord3, u64)>,
    columns: usize,
    sections: usize,
    sections_meshed: u64,
    columns_loaded: u64,
    columns_unloaded: u64,
    light_columns: u64,
    light_sections_inserted: u64,
    block_lit_cells: u64,
    block_emitters: u64,
    backend_uploads: u64,
    backend_removed: u64,
    backend_uploaded_bytes: u64,
    backend_uploaded_hash: u64,
}

fn snapshot(s: &Streamer, backend: &LightsBackend) -> Snapshot {
    let mut coords: Vec<Coord3> = s.loaded.keys().copied().collect();
    coords.sort_unstable();

    let mut blocks = DefaultHasher::new();
    for coord in &coords {
        let section = &s.loaded[coord];
        for y in 0..vx_core::SEC {
            for z in 0..vx_core::SEC {
                for x in 0..vx_core::SEC {
                    section.get(x, y, z).hash(&mut blocks);
                }
            }
        }
    }
    let mut light = DefaultHasher::new();
    for coord in &coords {
        if let Some(snapshot) = s.light.snapshot(*coord) {
            snapshot.light().as_bytes().hash(&mut light);
        }
    }

    let mut revisions: Vec<(Coord3, u64)> = s
        .mesh_revisions
        .iter()
        .map(|(key, value)| (*key, *value))
        .collect();
    revisions.sort_unstable();
    let mut versions: Vec<(Coord2, u64)> = s
        .versions
        .iter()
        .map(|(key, value)| (*key, *value))
        .collect();
    versions.sort_unstable();
    let mut pending_mesh: Vec<Coord3> = s.pending_mesh.iter().copied().collect();
    pending_mesh.sort_unstable();
    let mut light_pending: Vec<Coord2> = s.light_pending.iter().copied().collect();
    light_pending.sort_unstable();
    let mut light_inflight: Vec<Coord2> = s.light_inflight.iter().copied().collect();
    light_inflight.sort_unstable();
    let mut mesh_inflight: Vec<(Coord3, u64)> = s
        .mesh_inflight
        .iter()
        .map(|(key, value)| (*key, *value))
        .collect();
    mesh_inflight.sort_unstable();

    let stats = s.stats();
    Snapshot {
        blocks_hash: blocks.finish(),
        light_hash: light.finish(),
        light_sections: s.light.len(),
        light_bytes: s.light_bytes(),
        revisions,
        edit_serial: s.edit_serial,
        versions,
        pending_mesh,
        light_pending,
        light_inflight,
        mesh_inflight,
        columns: stats.columns,
        sections: stats.sections,
        sections_meshed: stats.sections_meshed,
        columns_loaded: stats.columns_loaded,
        columns_unloaded: stats.columns_unloaded,
        light_columns: stats.light_columns,
        light_sections_inserted: stats.light_sections,
        block_lit_cells: stats.block_lit_cells,
        block_emitters: stats.block_emitters,
        backend_uploads: backend.uploads,
        backend_removed: backend.removed,
        backend_uploaded_bytes: backend.uploaded_bytes,
        backend_uploaded_hash: backend.uploaded_hash,
    }
}

fn positions(lights: &[DynamicLight]) -> Vec<[f32; 3]> {
    lights.iter().map(|light| light.position).collect()
}

#[test]
fn mover_luces_no_toca_bloques_luz_versiones_colas_ni_mallas() {
    let mut backend = LightsBackend::default();
    let mut s = Streamer::new_lit(1, WorldKind::Plain, 42, 1);
    loaded_grid(&mut s, &mut backend);
    insert_all_light(&mut s, 15);
    let before = snapshot(&s, &backend);

    let camera = Camera {
        view_proj: Camera::identity().view_proj,
        eye: [16.0, 75.0, 16.0],
    };
    let look = Vec3::new(16.0, 45.0, 16.0);
    let mut scene = SceneLights::new(SceneLightConfig {
        hand: true,
        stress: 8,
        seed: 99,
    })
    .expect("escena de luces");

    let mut first_positions = Vec::new();
    let mut last_positions = Vec::new();
    for frame in 0..600u64 {
        let lights = scene.update(frame, &camera, look);
        assert_eq!(lights.len(), 9, "antorcha + 8 de estrés");
        assert_eq!(lights[0].id, vx_render::lights::LightId::HAND);
        if frame == 0 {
            first_positions = positions(lights);
        }
        if frame == 599 {
            last_positions = positions(lights);
        }
        // Misma API que el juego: el backend recibe la lista; el Streamer, su update.
        backend
            .set_dynamic_lights(lights)
            .expect("backend falso con luces");
        s.update(&mut backend, camera.eye, 0, 0);
    }

    let after = snapshot(&s, &backend);
    assert_eq!(
        before, after,
        "mover luces cambió estado del mundo/malla/colas (D4)"
    );
    assert_eq!(backend.uploads, 0, "las luces no deben subir geometría");
    assert_eq!(backend.removed, 0, "las luces no deben descargar secciones");
    assert_eq!(backend.uploaded_bytes, 0);
    assert_eq!(backend.dynamic_calls, 600);
    assert_eq!(backend.last_light_count, 9);
    assert_eq!(backend.max_light_count, 9);
    assert_ne!(
        first_positions, last_positions,
        "el fixture debe mover de verdad las luces para que la prueba valga"
    );
    assert!(scene.dropped() == 0);
}
