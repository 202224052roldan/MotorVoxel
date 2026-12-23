use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use vx_render::{BackendInfo, Camera, FrameStats, LayerReload, MeshVertex, SectionKey};

static NEXT: AtomicUsize = AtomicUsize::new(0);

struct Pack(PathBuf);
impl Pack {
    fn new() -> Self {
        let parent = std::env::current_dir()
            .expect("directorio de pruebas")
            .join("target")
            .join("texture-source-tests");
        fs::create_dir_all(&parent).expect("directorio padre de pruebas");
        loop {
            let root = parent.join(format!(
                "{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::create_dir(&root) {
                Ok(()) => return Self(root.join("pack")),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("no se puede crear el directorio temporal: {error}"),
            }
        }
    }
}
impl Drop for Pack {
    fn drop(&mut self) {
        // Solo archivos conocidos de este test; no hay eliminación recursiva.
        for layer in 0..=foliage::LAYER {
            let _ = fs::remove_file(self.0.join(filename(layer)));
        }
        let _ = fs::remove_file(self.0.join("manifest.tsv"));
        let _ = fs::remove_file(self.0.join("LICENSE"));
        let _ = fs::remove_dir(&self.0);
        if let Some(root) = self.0.parent() {
            let _ = fs::remove_dir(root);
        }
    }
}

#[test]
fn both_styles_roundtrip_full_catalog_and_all_mips() {
    let map = TileMap::new();
    for source in [TextureSource::Classic, TextureSource::Minefast] {
        let pack = Pack::new();
        source.export(&map, &pack.0).unwrap();
        let imported = TextureSource::Directory(pack.0.clone());
        for layer in 0..=foliage::LAYER {
            assert_eq!(
                source.base(&map, layer, 0).unwrap(),
                imported.base(&map, layer, 999).unwrap()
            );
        }
        assert_eq!(
            source.catalog(&map).unwrap(),
            imported.catalog(&map).unwrap()
        );
        assert_eq!(
            source.auxiliary(&map).unwrap(),
            imported.auxiliary(&map).unwrap()
        );
        let cutout = imported.base(&map, foliage::LAYER, 0).unwrap();
        assert!(cutout.chunks_exact(4).any(|p| p[3] == 0));
        assert!(cutout.chunks_exact(4).any(|p| p[3] == 255));
        assert!(
            source.export(&map, &pack.0).is_err(),
            "un pack existente no se sobrescribe"
        );
    }
}

#[test]
fn older_packs_keep_their_foliage_and_generate_new_catalog_tiles() {
    let map = TileMap::new();
    let classic = TextureSource::Classic;
    for legacy_foliage in [55, 56] {
        let pack = Pack::new();
        classic.export(&map, &pack.0).unwrap();
        for layer in legacy_foliage..foliage::LAYER {
            fs::remove_file(pack.0.join(filename(layer))).unwrap();
        }
        fs::rename(
            pack.0.join(filename(foliage::LAYER)),
            pack.0.join(filename(legacy_foliage)),
        )
        .unwrap();
        let imported = TextureSource::Directory(pack.0.clone());
        for layer in legacy_foliage..=foliage::LAYER {
            assert_eq!(
                imported.base(&map, layer, 0).unwrap(),
                classic.base(&map, layer, 0).unwrap()
            );
        }
    }
}

#[test]
fn eight_material_variants_change_art_and_other_layers_keep_their_images() {
    let map = TileMap::new();
    let classic = TextureSource::Classic;
    let minefast = TextureSource::Minefast;
    let mut changed_blocks = std::collections::HashSet::new();
    for (layer, tile) in map.tiles() {
        let changed =
            classic.base(&map, layer, 0).unwrap() != minefast.base(&map, layer, 0).unwrap();
        assert_eq!(changed, tex::minefast::TILES.contains(&tile));
        if changed {
            changed_blocks.insert(map.def_of_tile(tile).unwrap().block);
        }
    }
    assert_eq!(changed_blocks.len(), 8);
    let def = map.def(foliage::BLOCK).unwrap();
    assert_eq!(
        minefast.base(&map, foliage::LAYER, 0).unwrap(),
        foliage::render_cutout(def.seed)
    );
}

#[derive(Default)]
struct Recorder(Vec<(u16, Vec<Vec<u8>>)>);
impl RenderBackend for Recorder {
    fn info(&self) -> &BackendInfo {
        panic!("no se consulta el dispositivo al recargar")
    }
    fn size(&self) -> (u32, u32) {
        (0, 0)
    }
    fn resize(&mut self, _: u32, _: u32) {
        panic!("no se redimensiona")
    }
    fn upload_section(
        &mut self,
        _: SectionKey,
        _: &[MeshVertex],
        _: &[u32],
    ) -> Result<(), RenderError> {
        panic!("no se remalla")
    }
    fn remove_section(&mut self, _: SectionKey) {
        panic!("no se retira geometría")
    }
    fn resident_sections(&self) -> usize {
        0
    }
    fn set_camera(&mut self, _: Camera) {
        panic!("no se cambia cámara")
    }
    fn render(&mut self, _: f32) -> Result<FrameStats, RenderError> {
        panic!("no se dibuja dentro de F6")
    }
    fn reload_texture_layer(
        &mut self,
        layer: u16,
        mips: &[&[u8]],
    ) -> Result<LayerReload, RenderError> {
        self.0
            .push((layer, mips.iter().map(|bytes| bytes.to_vec()).collect()));
        Ok(LayerReload {
            calls: mips.len(),
            bytes: mips.iter().map(|bytes| bytes.len()).sum(),
            cpu_ms: 0.0,
        })
    }
}

#[test]
fn reload_rereads_modified_file_and_validates_both_layers_before_writing() {
    let map = TileMap::new();
    let pack = Pack::new();
    TextureSource::Minefast.export(&map, &pack.0).unwrap();
    let source = TextureSource::Directory(pack.0.clone());
    let mut image = source.base(&map, 0, 0).unwrap();
    image[0] = image[0].wrapping_add(17);
    fs::write(pack.0.join(filename(0)), tex::tga::encode(&image).unwrap()).unwrap();
    let mut backend = Recorder::default();
    let report = source.reload(&mut backend, &map, 0, 7).unwrap();
    assert_eq!((report.calls, report.bytes), (6, 5460));
    assert_eq!(backend.0.len(), 1);
    assert_eq!(backend.0[0].0, 0);
    assert_eq!(backend.0[0].1[0], image);

    backend.0.clear();
    fs::write(pack.0.join(filename(foliage::LAYER)), b"incompleta").unwrap();
    assert!(source.reload(&mut backend, &map, 18, 1).is_err());
    assert!(
        backend.0.is_empty(),
        "la auxiliar inválida no deja escrita la capa opaca"
    );
}

#[test]
fn procedural_style_keeps_the_requested_reload_variant() {
    let map = TileMap::new();
    let source = TextureSource::Minefast;
    let mut backend = Recorder::default();
    source.reload(&mut backend, &map, 0, 1).unwrap();
    source.reload(&mut backend, &map, 0, 2).unwrap();
    assert_ne!(backend.0[0].1[0], backend.0[1].1[0]);
    assert_eq!(backend.0[1].1[0], source.base(&map, 0, 2).unwrap());
    backend.0.clear();
    source.reload(&mut backend, &map, 18, 2).unwrap();
    assert_eq!(
        backend
            .0
            .iter()
            .map(|(layer, _)| *layer)
            .collect::<Vec<_>>(),
        vec![18, vx_core::tex::foliage::LAYER]
    );
}

#[test]
fn importa_un_pack_anterior_a_la_arcilla_y_conserva_su_follaje() {
    let map = TileMap::new();
    let pack = Pack::new();
    let procedural = TextureSource::Minefast;
    procedural.export(&map, &pack.0).unwrap();
    let clay = map.layer_of(TileId::Clay).unwrap();
    let legacy_foliage = pack.0.join(filename(55));
    let current_foliage = pack.0.join(filename(foliage::LAYER));
    fs::remove_file(&legacy_foliage).unwrap();
    fs::rename(current_foliage, legacy_foliage).unwrap();

    let imported = TextureSource::Directory(pack.0.clone());
    assert!(imported.catalog(&map).is_ok());
    assert_eq!(
        imported.auxiliary(&map).unwrap(),
        procedural.auxiliary(&map).unwrap()
    );
    assert_eq!(
        imported.base(&map, clay, 0).unwrap(),
        TextureSource::Classic.base(&map, clay, 0).unwrap()
    );
}

#[test]
fn import_rejects_missing_large_files_and_incompatible_alpha() {
    let map = TileMap::new();
    let pack = Pack::new();
    TextureSource::Minefast.export(&map, &pack.0).unwrap();
    let source = TextureSource::Directory(pack.0.clone());
    assert!(source.base(&map, u16::MAX, 0).is_err());
    let path = pack.0.join(filename(0));
    let mut image = source.base(&map, 0, 0).unwrap();
    image[3] = 0;
    fs::write(&path, tex::tga::encode(&image).unwrap()).unwrap();
    assert!(source.catalog(&map).is_err());
    fs::write(&path, vec![0; tex::tga::MAX_FILE_BYTES + 1]).unwrap();
    assert!(source.catalog(&map).is_err());
    fs::remove_file(path).unwrap();
    assert!(source.catalog(&map).is_err());
}

#[test]
#[ignore = "requiere GPU; comparar recetas e imágenes importadas en Vulkan/DX12/GL"]
fn imported_pack_renders_same_pixels_as_procedural_images() {
    use crate::{foliage as gpu_foliage, test_gpu, texture::BlockAtlas};
    let (device, queue) = test_gpu::device();
    let map = TileMap::new();
    let pack = Pack::new();
    let procedural = TextureSource::Minefast;
    procedural.export(&map, &pack.0).unwrap();
    let imported = TextureSource::Directory(pack.0.clone());
    let mut galleries = Vec::new();
    for source in [procedural, imported] {
        let atlas =
            BlockAtlas::new_with_source(&device, &queue, &device.limits(), &source).unwrap();
        gpu_foliage::upload_chain(&queue, &atlas.texture, &source.auxiliary(&map).unwrap())
            .unwrap();
        galleries.push(gallery(&device, &queue, &atlas));
    }
    for (layer, (a, b)) in galleries[0].iter().zip(&galleries[1]).enumerate() {
        assert_eq!(a, b, "receta/importación difieren en capa {layer}");
        let background = &a[..4];
        assert!(
            a.chunks_exact(4).filter(|p| *p != background).count() > 64,
            "capa {layer} no dibujada"
        );
        if let Some(directory) = test_gpu::artifact_dir() {
            test_gpu::guardar_bmp(
                &directory.join(format!("dual-source-{layer:02}.bmp")),
                a,
                64,
                64,
            );
        }
    }
    println!(
        "[texturas] 56 imágenes: recetas/importación, diferencia 0 por canal y geometría visible"
    );
}

fn gallery(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    atlas: &crate::texture::BlockAtlas,
) -> Vec<Vec<u8>> {
    use crate::{
        origins::{Origins, ORIGIN_USAGE_TEST},
        test_gpu, world_pipeline,
    };
    let world = world_pipeline::create(device, test_gpu::TARGET_FORMAT, &atlas.layout);
    let (camera_buf, camera_bg) = world_pipeline::camera_bind_group(device, &world.camera_layout);
    let mut origins = Origins::new(device, &world.section_layout, ORIGIN_USAGE_TEST);
    let mut sections = std::collections::HashMap::new();
    let layout = world.pipeline.get_bind_group_layout(1);
    let (camera, _) = test_gpu::face_camera(tex::FACE_POS_Z);
    let mut images = Vec::new();
    for layer in 0..=foliage::LAYER {
        let (mut vertices, indices) = test_gpu::face_quad(tex::FACE_POS_Z);
        for vertex in &mut vertices {
            *vertex = MeshVertex::new(vertex.pos, tex::FACE_POS_Z, layer);
        }
        crate::upload_section_gpu(
            device,
            queue,
            &mut origins,
            &mut sections,
            &layout,
            SectionKey([0; 3]),
            &vertices,
            &indices,
        );
        let scene = test_gpu::Scene {
            pipeline: &world.pipeline,
            camera_buf: &camera_buf,
            camera_bg: &camera_bg,
            blocks_bg: &atlas.bind_group,
            origins_bg: origins.bind_group(),
            sections: &sections,
        };
        images.push(test_gpu::render_pixels(
            device, queue, &scene, &camera, 64, 64,
        ));
    }
    images
}
