use super::*;
use crate::stream::macro_ring::RingLayout;
use vx_core::gen::WorldKind;
use vx_jobs::JobSystem;
use vx_mesh::horizon::layout;
use vx_render::{BackendInfo, Camera, FrameStats, MeshVertex, SectionKey};

#[test]
fn horizon_joins_the_fourth_scale_without_a_horizontal_gap() {
    for center in [[0, 0], [-13, 9], [8, -17]] {
        let radius = 8;
        let config = HorizonConfig::for_detail(radius, 4096, Resolution::Desktop);
        assert_eq!(config.inner, 3 * radius * 32 - 128);
        let ring = RingLayout::compute(center, radius as i32, 14, 7, -8, 24);
        let leaves = layout(center.map(|c| f64::from(c) * 32.0), config, Pass::Fine).unwrap();
        let width = radius as i32 * 3 + 3;
        for z in center[1] - width..=center[1] + width {
            for x in center[0] - width..=center[0] + width {
                let covered_by_mesh = ring.detail_cols.contains(&[x, z])
                    || ring
                        .step2_cols
                        .contains_key(&[x.div_euclid(2), z.div_euclid(2)])
                    || ring
                        .step4_cols
                        .contains_key(&[x.div_euclid(4), z.div_euclid(4)]);
                if covered_by_mesh {
                    continue;
                }
                assert!(
                    leaves.iter().any(|leaf| {
                        let [ox, oz] = leaf.key.origin();
                        let size = leaf.key.size();
                        ox <= 32 * x
                            && ox + size >= 32 * (x + 1)
                            && oz <= 32 * z
                            && oz + size >= 32 * (z + 1)
                    }),
                    "columna sin ninguna malla: {x},{z} alrededor de {center:?}"
                );
            }
        }
    }
}

struct Probe {
    info: BackendInfo,
    expected: u32,
    uploaded: u32,
    published: Vec<u32>,
    elevated_river_vertices: usize,
}

impl RenderBackend for Probe {
    fn info(&self) -> &BackendInfo {
        &self.info
    }
    fn size(&self) -> (u32, u32) {
        (64, 64)
    }
    fn resize(&mut self, _: u32, _: u32) {}
    fn upload_section(
        &mut self,
        _: SectionKey,
        _: &[MeshVertex],
        _: &[u32],
    ) -> Result<(), RenderError> {
        Ok(())
    }
    fn remove_section(&mut self, _: SectionKey) {}
    fn resident_sections(&self) -> usize {
        0
    }
    fn set_camera(&mut self, _: Camera) {}
    fn render(&mut self, _: f32) -> Result<FrameStats, RenderError> {
        Ok(FrameStats::default())
    }
    fn begin_horizon(&mut self, leaves: u32, _: u32) -> Result<(), RenderError> {
        self.expected = leaves;
        self.uploaded = 0;
        Ok(())
    }
    fn upload_horizon_tile(
        &mut self,
        _: [i32; 2],
        vertices: &mut [Vertex],
    ) -> Result<(), RenderError> {
        self.uploaded += 1;
        self.elevated_river_vertices += vertices
            .iter()
            .filter(|v| (v.biome & 31) == 20 && (v.biome >> 5) == 2 && v.height_twice > 384 * 2)
            .count();
        Ok(())
    }
    fn finish_horizon(&mut self) -> Result<(), RenderError> {
        assert_eq!(self.uploaded, self.expected);
        self.published.push(self.uploaded);
        Ok(())
    }
}

#[test]
fn horizon_stream_commits_only_after_all_tiles_arrive() {
    let pool = JobSystem::new(2, WorldKind::VerticalScenic, 42);
    let config = HorizonConfig::for_detail(4, 1024, Resolution::Laptop);
    let mut stream = HorizonStream {
        builder: HorizonBuilder::detached(&pool),
        config,
        sea_level: 384,
        requested: None,
        displayed: None,
        upload: None,
        cursor: 0,
        vertices: Vec::new(),
    };
    stream.builder.request([20.0, -20.0], config).unwrap();
    let mut backend = Probe {
        info: BackendInfo {
            name: String::new(),
            backend: String::new(),
            device_type: String::new(),
            max_texture_dim: 0,
            max_array_layers: 0,
        },
        expected: 0,
        uploaded: 0,
        published: Vec::new(),
        elevated_river_vertices: 0,
    };
    let timeout = Instant::now() + Duration::from_secs(10);
    let mut partial = false;
    while backend.published.len() < 2 {
        assert!(Instant::now() < timeout, "el horizonte se quedó pendiente");
        while let Some(result) = pool.try_recv() {
            stream.builder.accept(result);
        }
        stream.builder.pump_with_budget(&pool, 8);
        stream.publish_step(&mut backend).unwrap();
        partial |= backend.published.len() == 1 && backend.uploaded < backend.expected;
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(partial && backend.published[1] > backend.published[0]);
}

#[test]
fn horizon_stream_uploads_elevated_river_vertices_with_water_weight() {
    use std::sync::Arc;
    use vx_core::gen::{ChannelStub, HydroLayer};

    let seed = 20_261_027;
    let hydro = Arc::new(ChannelStub::new(seed)) as Arc<dyn HydroLayer>;
    let pool = JobSystem::with_hydro(2, WorldKind::VerticalBiomes, seed, Some(hydro));
    let config = HorizonConfig::for_detail(4, 1024, Resolution::Laptop);
    let mut stream = HorizonStream {
        builder: HorizonBuilder::detached(&pool),
        config,
        sea_level: 384,
        requested: None,
        displayed: None,
        upload: None,
        cursor: 0,
        vertices: Vec::new(),
    };
    stream.builder.request([-16.0, 416.0], config).unwrap();
    let mut backend = Probe {
        info: BackendInfo {
            name: String::new(),
            backend: String::new(),
            device_type: String::new(),
            max_texture_dim: 0,
            max_array_layers: 0,
        },
        expected: 0,
        uploaded: 0,
        published: Vec::new(),
        elevated_river_vertices: 0,
    };
    let timeout = Instant::now() + Duration::from_secs(10);
    while backend.published.len() < 2 {
        assert!(
            Instant::now() < timeout,
            "el horizonte con ríos se quedó pendiente"
        );
        while let Some(result) = pool.try_recv() {
            stream.builder.accept(result);
        }
        stream.builder.pump_with_budget(&pool, 8);
        stream.publish_step(&mut backend).unwrap();
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(
        backend.elevated_river_vertices > 0,
        "HorizonStream debe subir vértices de río elevado (bioma 20, peso 2)"
    );
}
