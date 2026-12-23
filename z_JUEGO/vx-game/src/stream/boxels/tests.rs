use super::*;
use vx_core::{AIR, STONE};
use vx_render::{BackendInfo, Camera, FrameStats, RenderError};

#[derive(Default)]
struct Spy {
    uploads: usize,
    vertices: Vec<MeshVertex>,
    fail: bool,
}
impl RenderBackend for Spy {
    fn info(&self) -> &BackendInfo {
        panic!("esta prueba no consulta información de GPU")
    }
    fn size(&self) -> (u32, u32) {
        (1, 1)
    }
    fn resize(&mut self, _: u32, _: u32) {}
    fn upload_section(
        &mut self,
        _: SectionKey,
        v: &[MeshVertex],
        _: &[u32],
    ) -> Result<(), RenderError> {
        if self.fail {
            return Err(RenderError::Other("fallo de subida controlado".into()));
        }
        self.uploads += 1;
        self.vertices = v.to_vec();
        Ok(())
    }
    fn remove_section(&mut self, _: SectionKey) {}
    fn resident_sections(&self) -> usize {
        self.uploads
    }
    fn set_camera(&mut self, _: Camera) {}
    fn render(&mut self, _: f32) -> Result<FrameStats, RenderError> {
        Ok(FrameStats::default())
    }
}
fn fixture() -> Streamer {
    let mut s = Streamer::new(1, WorldKind::Plain, 42, 1);
    for x in -1..=1 {
        for z in -1..=1 {
            s.versions.insert([x, z], 1);
            for y in 0..3 {
                s.loaded.insert([x, y, z], Arc::new(Section::uniform(AIR)));
            }
        }
    }
    s
}
fn result(s: &Streamer, revision: u64) -> JobResult {
    let coord = [0; 3];
    let (center, ns) = s.neighbors_of(coord).unwrap();
    let p = vx_core::mesh_input::Padded::new(
        &center,
        &vx_core::mesh_input::Neighbors {
            neg_x: ns[0].as_deref(),
            pos_x: ns[1].as_deref(),
            neg_y: ns[2].as_deref(),
            pos_y: ns[3].as_deref(),
            neg_z: ns[4].as_deref(),
            pos_z: ns[5].as_deref(),
        },
    );
    let mesh = vx_mesh::boxels::mesh_boxels(&p, coord, &s.shape_snapshots(coord));
    JobResult::BoxelsMeshed {
        coord,
        version: 1,
        revision,
        mesh,
        elapsed_us: 0,
    }
}
#[test]
fn stale_mesh_cannot_undo_an_edit_and_current_mesh_uploads_fractional_vertices() {
    let mut s = fixture();
    let mut spy = Spy::default();
    let old = result(&s, 0);
    s.place_shape([0; 3], &Shape::rectangular([4, 10, 4]).unwrap(), STONE)
        .unwrap();
    assert!(!s.apply_result(&mut spy, old));
    assert_eq!(spy.uploads, 0);
    assert!(s.pending_mesh.contains(&[0; 3]));
    assert!(!s.apply_result(
        &mut spy,
        JobResult::SectionMeshed {
            coord: [0; 3],
            version: 1,
            quads: vec![],
            elapsed_us: 0
        }
    ));
    let current = result(&s, s.mesh_revision([0; 3]));
    assert!(s.apply_result(&mut spy, current));
    assert_eq!(spy.uploads, 1);
    assert!(spy
        .vertices
        .iter()
        .all(|v| v.pos[0] & vx_core::boxels::POSITION_FLAG != 0));
}
#[test]
fn edits_survive_reloading_base_and_reject_a_collision_atomically() {
    let mut s = fixture();
    let shape = Shape::rectangular([4, 10, 4]).unwrap();
    s.place_shape([-2, 0, 0], &shape, STONE).unwrap();
    let revision = s.edit_serial;
    assert_eq!(
        s.place_shape([-2, 0, 0], &shape, STONE),
        Err(ShapeError::Overlap)
    );
    assert_eq!(s.edit_serial, revision);
    assert!(s.pending_mesh.contains(&[-1, 0, 0]) && s.pending_mesh.contains(&[0; 3]));
    let mut spy = Spy::default();
    assert!(s.apply_result(
        &mut spy,
        JobResult::ColumnGenerated {
            col: [0, 0],
            version: 1,
            sections: (0..3).map(|_| Arc::new(Section::uniform(AIR))).collect(),
            elapsed_us: 0
        }
    ));
    let hit = s.select_shape([0.05, 2., 0.05], [0., -1., 0.]).unwrap();
    assert_eq!(hit.block, STONE);
    assert_eq!(hit.normal, 2);
    assert!(s.select_shape([0.6, 2., 0.6], [0., -1., 0.]).is_none());
}
#[test]
fn failed_upload_requeues_current_revision_and_unloaded_edits_do_not_mutate() {
    let mut s = fixture();
    let shape = Shape::rectangular([2; 3]).unwrap();
    assert_eq!(
        s.place_shape([16000, 0, 0], &shape, STONE),
        Err(ShapeError::Unloaded)
    );
    assert_eq!(s.edit_serial, 0);
    s.place_shape([0; 3], &shape, STONE).unwrap();
    let current = result(&s, s.mesh_revision([0; 3]));
    let mut spy = Spy {
        fail: true,
        ..Default::default()
    };
    assert!(!s.apply_result(&mut spy, current));
    assert!(s.pending_mesh.contains(&[0; 3]));
    s.erase_shape([0; 3], &shape).unwrap();
    assert!(s.select_shape([0.05, 2., 0.05], [0., -1., 0.]).is_none());
}
