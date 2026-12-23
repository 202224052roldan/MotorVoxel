//! Prioridad por vista: orden de las colas con y sin dirección de cámara.

use std::sync::Arc;

use vx_core::gen::WorldKind;
use vx_core::{Section, STONE};
use vx_jobs::JobResult;
use vx_render::{
    BackendInfo, Camera, FrameStats, MeshVertex, RenderBackend, RenderError, SectionKey,
};

use super::super::{Coord2, Coord3, Streamer};
use super::ViewHint;

#[derive(Default)]
struct Null;

impl RenderBackend for Null {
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
}

/// Ojo en el centro de la sección `sy` de la columna `[0, 0]`.
fn eye(sy: i32) -> [f32; 3] {
    [16.0, (sy * 32 + 16) as f32, 16.0]
}

/// Mundo vertical de radio 4 con un cuadrado de columnas de piedra cargado alrededor de
/// `[0, 0]` y la cámara en la sección 4.
fn world(n: i32) -> (Streamer, Null) {
    let mut backend = Null;
    let mut s = Streamer::new(1, WorldKind::Vertical, 20261027, 4);
    let stone = Arc::new(Section::uniform(STONE));
    for dz in -n..=n {
        for dx in -n..=n {
            let col = [dx, dz];
            s.versions.insert(col, 1);
            let sections = (s.sy_min..=s.sy_max).map(|_| Arc::clone(&stone)).collect();
            assert!(s.apply_result(
                &mut backend,
                JobResult::ColumnGenerated {
                    col,
                    version: 1,
                    sections,
                    elapsed_us: 0,
                },
            ));
        }
    }
    s.update(&mut backend, eye(4), 0, 0);
    (s, backend)
}

/// Orden que recorrerá el despacho de malla.
fn index(s: &Streamer) -> Vec<Coord3> {
    s.mesh_ready
        .iter()
        .map(|key| [key.1, key.2, key.3])
        .collect()
}

/// Oráculo: todo lo listo ordenado de cero con la clave vigente.
fn full_sort(s: &Streamer) -> Vec<Coord3> {
    let mut all = index(s);
    all.sort_by_key(|coord| s.mesh_key(*coord));
    all
}

/// Orden relativo de las dos secciones a dos columnas de la cámara en el eje x.
fn pair(s: &Streamer) -> Vec<Coord3> {
    index(s)
        .into_iter()
        .filter(|coord| coord[0].abs() == 2 && coord[2] == 0 && coord[1] == 4)
        .collect()
}

#[test]
fn la_vista_se_cuantiza_y_una_direccion_nula_no_cuenta() {
    assert_eq!(ViewHint::new([0.0, 0.0, 0.0]), None);
    assert_eq!(ViewHint::new([f32::NAN, 1.0, 0.0]), None);
    // Dos direcciones casi iguales caen en el mismo cuantizado: no reordenan.
    assert_eq!(
        ViewHint::new([1.0, -0.30, 0.0]),
        ViewHint::new([1.0, -0.28, 0.01])
    );
    assert_ne!(
        ViewHint::new([1.0, 0.0, 0.0]),
        ViewHint::new([0.0, 0.0, 1.0])
    );
    // La longitud no importa.
    assert_eq!(
        ViewHint::new([3.0, 0.0, 0.0]),
        ViewHint::new([0.5, 0.0, 0.0])
    );
}

#[test]
fn sin_vista_el_rango_es_la_distancia_en_columnas_de_antes() {
    let (s, _) = world(1);
    for coord in [[0, 4, 0], [3, -2, 1], [-2, 9, -2], [4, 4, 0]] {
        assert_eq!(
            s.section_rank(coord),
            Streamer::column_distance([coord[0], coord[2]], s.center_col)
        );
    }
}

#[test]
fn con_vista_delante_va_antes_que_detras_y_lo_cercano_nunca_se_penaliza() {
    let (mut s, mut backend) = world(1);
    s.set_view_direction([1.0, 0.0, 0.0]);
    s.update(&mut backend, eye(4), 0, 0);
    let front = s.section_rank([3, 4, 0]);
    let behind = s.section_rank([-3, 4, 0]);
    assert!(front < behind, "delante {front} detrás {behind}");
    // Lo de detrás sigue avanzando: a distancia r compite con lo de delante a 2r.
    assert!(behind <= s.section_rank([6, 4, 0]));
    // La columna de la cámara y sus vecinas no se penalizan aunque queden a la espalda.
    assert_eq!(s.section_rank([-1, 4, 0]), 1);
    assert_eq!(s.section_rank([-1, 4, -1]), 2);
    // En vertical: a igual columna, la sección a la altura de los ojos va antes.
    assert!(s.section_rank([3, 4, 0]) < s.section_rank([3, 1, 0]));
}

#[test]
fn girar_reordena_la_cola_y_el_indice_sigue_siendo_la_ordenacion_completa() {
    let (mut s, mut backend) = world(3);
    s.set_view_direction([1.0, 0.0, 0.0]);
    s.update(&mut backend, eye(4), 0, 0);
    assert!(!s.mesh_ready.is_empty(), "debe haber secciones listas");
    assert_eq!(index(&s), full_sort(&s));
    assert_eq!(pair(&s), [[2, 4, 0], [-2, 4, 0]], "mirando a x>0");

    // Girar 180°: la cola se reordena sin mover el centro y sin preguntar otra vez por
    // vecinas ni por luz.
    let rebuilds = s.probe.mesh_rebuilds.get();
    let reorders = s.probe.view_reorders.get();
    s.set_view_direction([-1.0, 0.0, 0.0]);
    s.update(&mut backend, eye(4), 0, 0);
    assert_eq!(s.probe.view_reorders.get(), reorders + 1);
    assert_eq!(
        s.probe.mesh_rebuilds.get(),
        rebuilds,
        "no rehace la cola entera"
    );
    assert_eq!(index(&s), full_sort(&s));
    assert_eq!(pair(&s), [[-2, 4, 0], [2, 4, 0]], "mirando a x<0");

    // La misma vista otra vez no reordena.
    s.update(&mut backend, eye(4), 0, 0);
    assert_eq!(s.probe.view_reorders.get(), reorders + 1);
    // Cambiar de sección vertical sí: la distancia vertical depende de ella.
    s.update(&mut backend, eye(5), 0, 0);
    assert_eq!(s.probe.view_reorders.get(), reorders + 2);
    assert_eq!(index(&s), full_sort(&s));
}

#[test]
fn la_generacion_y_la_luz_siguen_por_distancia_con_vista() {
    let (mut s, mut backend) = world(1);
    s.set_view_direction([0.0, 0.0, 1.0]);
    s.update(&mut backend, eye(4), 0, 0);
    let pending: Vec<Coord2> = s.missing_cols[s.missing_at..]
        .iter()
        .copied()
        .filter(|col| !s.versions.contains_key(col))
        .collect();
    assert!(!pending.is_empty());
    let mut sorted = pending.clone();
    sorted.sort_by_key(|col| {
        (
            Streamer::column_distance(*col, s.center_col),
            col[0],
            col[1],
        )
    });
    assert_eq!(pending, sorted);

    let light: Vec<_> = s.light_order.iter().copied().collect();
    let mut expected: Vec<_> = s
        .light_pending
        .iter()
        .map(|col| {
            (
                Streamer::column_distance(*col, s.light_center),
                col[0],
                col[1],
            )
        })
        .collect();
    expected.sort_unstable();
    assert_eq!(light, expected);
}

#[test]
fn fuera_de_los_mundos_verticales_la_seccion_de_la_camara_no_se_penaliza() {
    let mut backend = Null;
    let mut s = Streamer::new(1, WorldKind::Scenic, 20261027, 4);
    // Ojos en la sección 3 (y = 100), mirando hacia delante y un poco hacia abajo.
    let eye = [16.0, 100.0, 16.0];
    s.set_view_direction([1.0, -0.3, 0.0]);
    s.update(&mut backend, eye, 0, 0);
    assert_eq!(
        s.section_rank([0, 3, 0]),
        0,
        "la sección de los ojos va primero"
    );
    // Delante y a la altura de los ojos va antes que el subsuelo de la columna de la cámara.
    assert!(s.section_rank([3, 3, 0]) < s.section_rank([0, 0, 3]));
}

/// Mundo de piedra de radio 4 con la cámara arriba: las secciones interiores son triviales.
fn stone_world_settled() -> (Streamer, Null) {
    let (mut s, mut backend) = world(3);
    s.set_view_direction([1.0, 0.0, 0.0]);
    s.update(&mut backend, eye(4), 0, 0);
    (s, backend)
}

#[test]
fn las_triviales_se_resuelven_sin_gastar_el_cupo_de_despacho() {
    let (mut s, mut backend) = stone_world_settled();
    let trivial_before = s.stats().sections_trivial;
    let ready = s.mesh_ready.len();
    assert!(ready > 1, "hacen falta varias triviales listas");
    // Cupo de una sección: antes se resolvía una trivial por frame.
    s.update(&mut backend, eye(4), 1, 0);
    let stats = s.mesh_stats();
    assert!(stats.dispatched <= 1);
    let resolved = s.stats().sections_trivial - trivial_before;
    assert!(resolved > 1, "resueltas {resolved}");
    assert_eq!(stats.trivial as u64, resolved);
    assert!(stats.trivial <= super::super::remesh::TRIVIAL_PER_FRAME);
    // Con cupo 0 no se toca nada, tampoco las triviales.
    let (mut s, mut backend) = stone_world_settled();
    let before = s.mesh_ready.len();
    s.update(&mut backend, eye(4), 0, 0);
    assert_eq!(s.mesh_ready.len(), before);
    assert_eq!(s.mesh_stats().trivial, 0);
}

#[test]
fn la_luz_no_vuelve_a_encolar_una_trivial_ya_resuelta() {
    let (mut s, mut backend) = stone_world_settled();
    for _ in 0..8 {
        s.update(&mut backend, eye(4), 1, 0);
    }
    let resolved: Vec<Coord3> = s.trivial.iter().copied().collect();
    assert!(!resolved.is_empty());
    let coord = resolved[0];
    assert!(!s.pending_mesh.contains(&coord));
    // Llega luz nueva alrededor: la sección trivial sigue fuera de la cola.
    s.mark_meshes_using_light(coord);
    assert!(!s.pending_mesh.contains(&coord));
}
