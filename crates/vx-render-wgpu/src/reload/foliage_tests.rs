use super::*;
use vx_render::{BackendInfo, Camera, FrameStats, MeshVertex, SectionKey};

#[derive(Default)]
struct Recorder {
    writes: Vec<(u16, Vec<u8>)>,
}
impl RenderBackend for Recorder {
    fn info(&self) -> &BackendInfo {
        panic!("la recarga no consulta el adaptador")
    }
    fn size(&self) -> (u32, u32) {
        (1, 1)
    }
    fn resize(&mut self, _: u32, _: u32) {
        panic!("no redimensionar")
    }
    fn upload_section(
        &mut self,
        _: SectionKey,
        _: &[MeshVertex],
        _: &[u32],
    ) -> Result<(), RenderError> {
        panic!("no remallar")
    }
    fn remove_section(&mut self, _: SectionKey) {
        panic!("no descargar geometría")
    }
    fn resident_sections(&self) -> usize {
        0
    }
    fn set_camera(&mut self, _: Camera) {
        panic!("no cambiar cámara")
    }
    fn render(&mut self, _: f32) -> Result<FrameStats, RenderError> {
        panic!("no renderizar durante la recarga")
    }
    fn reload_texture_layer(
        &mut self,
        layer: u16,
        levels: &[&[u8]],
    ) -> Result<LayerReload, RenderError> {
        validate_layer(layer, 256, levels)?;
        let data: Vec<_> = levels
            .iter()
            .flat_map(|level| level.iter().copied())
            .collect();
        let bytes = data.len();
        self.writes.push((layer, data));
        Ok(LayerReload {
            calls: levels.len(),
            bytes,
            cpu_ms: 0.0,
        })
    }
}

#[test]
fn recarga_de_hierba_actualiza_solo_la_capa_legacy_y_su_variante_alfa() {
    let map = TileMap::new();
    let mut backend = Recorder::default();
    let variant = 3;
    let report = reload_layer_with_foliage(&mut backend, &map, 18, variant).unwrap();
    assert_eq!((report.calls, report.bytes), (12, 10920));
    // La segunda escritura es la capa auxiliar cutout, que vive en `foliage::LAYER`
    // (= LAYERS, después del catálogo de F13-P6a).
    assert_eq!(
        backend.writes.iter().map(|w| w.0).collect::<Vec<_>>(),
        [18, vx_core::tex::foliage::LAYER]
    );
    assert_eq!(
        backend.writes[0].1,
        render_layer_mips(&map, 18, variant).unwrap().bytes()
    );
    let def = map.def_of_tile(TileId::TallGrass).unwrap();
    let seed =
        recipes::seed_for(def.seed, TileId::TallGrass) ^ vx_core::tex::noise::splitmix64(variant);
    let alpha = vx_core::tex::foliage::render_cutout_with_recipe_seed(seed);
    assert!(alpha.chunks_exact(4).any(|p| p[3] == 0));
    assert!(alpha.chunks_exact(4).any(|p| p[3] == 255));
    assert_eq!(
        backend.writes[1].1,
        TileMips::from_base(&alpha).unwrap().bytes()
    );
    assert_eq!(map.layer_count(), vx_core::tex::LAYERS);
    assert_eq!(map.layer(vx_core::tex::foliage::BLOCK, 2), 18);
    let original = backend.writes.clone();
    backend.writes.clear();
    reload_layer_with_foliage(&mut backend, &map, 18, variant).unwrap();
    assert_eq!(backend.writes, original);
}

#[test]
fn las_demas_capas_conservan_la_recarga_aislada() {
    let map = TileMap::new();
    let mut backend = Recorder::default();
    let report = reload_layer_with_foliage(&mut backend, &map, 2, 3).unwrap();
    assert_eq!((report.calls, report.bytes), (6, 5460));
    assert_eq!(backend.writes.len(), 1);
    assert_eq!(backend.writes[0].0, 2);
    backend.writes.clear();
    assert!(reload_layer_with_foliage(&mut backend, &map, 255, 3).is_err());
    assert!(backend.writes.is_empty());
}
