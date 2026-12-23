//! Pruebas unitarias del anillo intermedio volumétrico (`×2` y `×4`) en [`Streamer`] (PR 4).
//!
//! Comprueban, sin GPU:
//! 1. Partición exacta (0 huecos, 0 solapes) en `disc(c, 3R)` para varios radios `R` y centros
//!    positivos y negativos, más cobertura vertical equivalente a `×1`.
//! 2. Cálculo de `transition_faces` en ambas caras de cada frontera (`×1 ↔ ×2`, `×2 ↔ ×4`),
//!    ausencia de falda en el horizonte exterior de `×4` y actualización al mover el centro.
//! 3. Desplazamiento de centro: 0 recálculos en reposo, solo entran/cambian los afectados, los
//!    que salen se retiran del backend y las macro-secciones residentes sin cambios no se remallan.
//! 4. Cancelación por época: resultados de época vieja o cancelados se descartan, no se suben a
//!    GPU y suman en `discarded_epoch`.
//! 5. Sin `--lod-volumetric`, el comportamiento del streamer (despacho, mallas y backend) es
//!    byte a byte idéntico.
//! 6. Ediciones fuera del anillo de detalle y descarga de columnas editadas invalidan y remallan
//!    la macro-sección correspondiente reflejando la edición por mayoría.
//! 7. Rechazo seguro de `enable_lod_volumetric` sin ruta iluminada o fuera de biomas verticales.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use vx_core::boxels::Shape;
use vx_core::lod::{MacroKey, MacroLevel};
use vx_core::mesh_input::{Neighbors, Padded};
use vx_core::save::EditLog;
use vx_core::{Section, AIR, STONE};
use vx_jobs::{AoMode, MacroMeshPayload};
use vx_mesh::lod::{
    mesh_macro, TRANSITION_NEG_X, TRANSITION_NEG_Z, TRANSITION_POS_X, TRANSITION_POS_Z,
};
use vx_render::lit_vertex::{LitVertex, VertexLight};
use vx_render::{
    BackendInfo, Camera, FrameStats, MeshVertex, RenderBackend, RenderError, SectionKey,
    TerrainMeshVisibility,
};

use super::blocks::ChangeOrigin;
use super::macro_ring::handoff::LodMesh;
use super::macro_ring::{macro_my_window, RingLayout};
use super::*;

#[inline]
fn scale_tag(scale: f32) -> u32 {
    if scale == 1.0 {
        0
    } else {
        scale.to_bits()
    }
}

/// Backend en memoria que separa `×1`, `×2` y `×4` igual que `vx-render-wgpu`.
struct RegistroMacro {
    info: BackendInfo,
    mallas: BTreeMap<(Coord3, u32), (Vec<LitVertex>, Vec<u32>)>,
    subidas_x1: u64,
    subidas_macro: u64,
    retiros_macro: Vec<(Coord3, u32)>,
}

impl RegistroMacro {
    fn nuevo() -> Self {
        Self {
            info: BackendInfo {
                name: String::from("registro-macro"),
                backend: String::from("ninguno"),
                device_type: String::from("cpu"),
                max_texture_dim: 0,
                max_array_layers: 0,
            },
            mallas: BTreeMap::new(),
            subidas_x1: 0,
            subidas_macro: 0,
            retiros_macro: Vec::new(),
        }
    }

    fn tiene_macro(&self, key: MacroKey) -> bool {
        self.mallas
            .contains_key(&(key.base_section(), scale_tag(key.level.scale())))
    }

    fn malla_macro(&self, key: MacroKey) -> Option<&(Vec<LitVertex>, Vec<u32>)> {
        self.mallas
            .get(&(key.base_section(), scale_tag(key.level.scale())))
    }
}

impl RenderBackend for RegistroMacro {
    fn info(&self) -> &BackendInfo {
        &self.info
    }
    fn size(&self) -> (u32, u32) {
        (1, 1)
    }
    fn resize(&mut self, _width: u32, _height: u32) {}
    fn upload_section(
        &mut self,
        _key: SectionKey,
        _vertices: &[MeshVertex],
        _indices: &[u32],
    ) -> Result<(), RenderError> {
        Ok(())
    }
    fn upload_section_lit(
        &mut self,
        key: SectionKey,
        vertices: &[LitVertex],
        indices: &[u32],
    ) -> Result<(), RenderError> {
        self.mallas
            .insert((key.0, 0), (vertices.to_vec(), indices.to_vec()));
        self.subidas_x1 += 1;
        Ok(())
    }
    fn upload_section_lit_scaled(
        &mut self,
        key: SectionKey,
        vertices: &[LitVertex],
        indices: &[u32],
        scale: f32,
    ) -> Result<(), RenderError> {
        let tag = scale_tag(scale);
        self.mallas
            .insert((key.0, tag), (vertices.to_vec(), indices.to_vec()));
        if tag == 0 {
            self.subidas_x1 += 1;
        } else {
            self.subidas_macro += 1;
        }
        Ok(())
    }
    fn remove_section(&mut self, key: SectionKey) {
        self.mallas.remove(&(key.0, 0));
    }
    fn remove_section_scaled(&mut self, key: SectionKey, scale: f32) {
        let tag = scale_tag(scale);
        self.mallas.remove(&(key.0, tag));
        if tag != 0 {
            self.retiros_macro.push((key.0, tag));
        }
    }
    fn resident_sections(&self) -> usize {
        self.mallas.len()
    }
    fn set_camera(&mut self, _camera: Camera) {}
    fn render(&mut self, _t: f32) -> Result<FrameStats, RenderError> {
        Ok(FrameStats::default())
    }
}

fn camara_col(col: Coord2) -> [f32; 3] {
    [(col[0] * 32 + 16) as f32, 16.0, (col[1] * 32 + 16) as f32]
}

fn malla_macro_sintetica(transition_faces: u8) -> vx_mesh::lit::LitMesh {
    let sec = Section::from_fn(|_, y, _| if y < 16 { STONE } else { AIR });
    let padded = Padded::new(&sec, &Neighbors::default());
    mesh_macro(&padded, None, transition_faces)
}

#[test]
fn particion_exacta_sin_huecos_ni_solapes_en_varios_radios_y_centros() {
    let sy_min = WorldKind::VerticalBiomes.sy_min();
    let sy_max = WorldKind::VerticalBiomes.sy_max();
    let radios = [1, 2, 3, 4, 6, 8, 12];
    let centros = [[0, 0], [1, 0], [-1, -1], [-7, 5], [13, -19]];

    for radius in radios {
        let r1_sq = i128::from(radius) * i128::from(radius);
        let r2_sq = i128::from(radius * 2) * i128::from(radius * 2);
        let r3_sq = i128::from(radius * 3) * i128::from(radius * 3);

        for center in centros {
            let layout = RingLayout::compute(center, radius, 2, DEFAULT_MESH_HALF, sy_min, sy_max);

            // Mapa de cobertura: columna ×1 -> nivel que la cubre (debe aparecer como mucho una vez).
            let mut cobertura: BTreeMap<Coord2, u8> = BTreeMap::new();
            for &col in &layout.detail_cols {
                assert!(
                    cobertura.insert(col, 1).is_none(),
                    "solape interno en ×1 para R={radius} centro={center:?} col={col:?}"
                );
            }
            for &m2 in layout.step2_cols.keys() {
                for dz in 0..2 {
                    for dx in 0..2 {
                        let col = [m2[0] * 2 + dx, m2[1] * 2 + dz];
                        assert!(
                            cobertura.insert(col, 2).is_none(),
                            "solape ×2 con otro nivel en R={radius} centro={center:?} col={col:?}"
                        );
                    }
                }
            }
            for &m4 in layout.step4_cols.keys() {
                for dz in 0..4 {
                    for dx in 0..4 {
                        let col = [m4[0] * 4 + dx, m4[1] * 4 + dz];
                        assert!(
                            cobertura.insert(col, 4).is_none(),
                            "solape ×4 con otro nivel en R={radius} centro={center:?} col={col:?}"
                        );
                    }
                }
            }

            // Cada columna de disc(c, 3R) debe quedar cubierta exactamente una vez y respetar el radio.
            let r3 = radius * 3;
            for dz in -r3..=r3 {
                for dx in -r3..=r3 {
                    let col = [center[0] + dx, center[1] + dz];
                    let d2 = i128::from(dx) * i128::from(dx) + i128::from(dz) * i128::from(dz);
                    if d2 > r3_sq {
                        continue;
                    }
                    let nivel = cobertura.get(&col).copied().unwrap_or_else(|| {
                        panic!("hueco en disc(3R): R={radius} centro={center:?} col={col:?}")
                    });
                    if d2 <= r1_sq {
                        assert_eq!(
                            nivel, 1,
                            "disc(R) debe estar en ×1: R={radius} centro={center:?} col={col:?}"
                        );
                    } else if d2 <= r2_sq {
                        assert!(
                            nivel == 1 || nivel == 2,
                            "disc(2R) no puede quedar en ×4: R={radius} centro={center:?} col={col:?}"
                        );
                    }
                }
            }

            // Ajuste exacto a rejilla 2×2 en detail_cols.
            for &col in &layout.detail_cols {
                let bx = col[0].div_euclid(2) * 2;
                let bz = col[1].div_euclid(2) * 2;
                for dz in 0..2 {
                    for dx in 0..2 {
                        assert!(
                            layout.detail_cols.contains(&[bx + dx, bz + dz]),
                            "celda 2×2 incompleta en ×1 para R={radius} centro={center:?}"
                        );
                    }
                }
            }

            // Ventana vertical: ×2 y ×4 cubren toda la ventana ×1.
            let win_lo = (2 - DEFAULT_MESH_HALF).max(sy_min);
            let win_hi = (2 + DEFAULT_MESH_HALF).min(sy_max);
            assert!(layout.step2_my.0 * 2 <= win_lo);
            assert!(layout.step2_my.1 * 2 + 1 >= win_hi);
            assert!(layout.step4_my.0 * 4 <= win_lo);
            assert!(layout.step4_my.1 * 4 + 3 >= win_hi);
        }
    }

    // `macro_my_window` respeta los límites verticales del mundo incluso en extremos.
    let top_x2 = macro_my_window(MacroLevel::Step2, sy_max, DEFAULT_MESH_HALF, sy_min, sy_max);
    assert!(top_x2.1 <= *MacroLevel::Step2.vertical_my_range().end());
    let bot_x4 = macro_my_window(MacroLevel::Step4, sy_min, DEFAULT_MESH_HALF, sy_min, sy_max);
    assert!(bot_x4.0 >= *MacroLevel::Step4.vertical_my_range().start());
}

#[test]
fn transition_faces_en_ambas_caras_de_cada_frontera_y_actualizacion_al_moverse() {
    let sy_min = WorldKind::VerticalBiomes.sy_min();
    let sy_max = WorldKind::VerticalBiomes.sy_max();
    let dirs = [
        ([1, 0], TRANSITION_POS_X, TRANSITION_NEG_X),
        ([-1, 0], TRANSITION_NEG_X, TRANSITION_POS_X),
        ([0, 1], TRANSITION_POS_Z, TRANSITION_NEG_Z),
        ([0, -1], TRANSITION_NEG_Z, TRANSITION_POS_Z),
    ];

    for (radius, center) in [(2, [0, 0]), (4, [-3, 5])] {
        let layout = RingLayout::compute(center, radius, 0, DEFAULT_MESH_HALF, sy_min, sy_max);

        // Frontera ×1 ↔ ×2: ambos lados tienen el bit opuesto activo.
        for &col in &layout.detail_cols {
            let x1_mask = layout.x1_transitions.get(&col).copied().unwrap_or(0);
            for ([dx, dz], bit, opp_bit) in dirs {
                let nb = [col[0] + dx, col[1] + dz];
                if layout.detail_cols.contains(&nb) {
                    assert_eq!(
                        x1_mask & bit,
                        0,
                        "cara interior ×1 no debe forzar transición"
                    );
                } else {
                    assert_ne!(x1_mask & bit, 0, "cara frontera ×1 debe marcar transición");
                    let m2 = [nb[0].div_euclid(2), nb[1].div_euclid(2)];
                    let m2_mask = layout
                        .step2_cols
                        .get(&m2)
                        .copied()
                        .expect("vecino exterior de ×1 debe ser ×2");
                    assert_ne!(
                        m2_mask & opp_bit,
                        0,
                        "el lado ×2 de la frontera ×1↔×2 debe marcar el bit opuesto"
                    );
                }
            }
        }

        // Frontera ×2 ↔ ×4 y borde exterior de ×4 (sin falda hacia el horizonte).
        for (&m4, &m4_mask) in &layout.step4_cols {
            for ([dx, dz], bit, opp_bit) in dirs {
                let nb4 = [m4[0] + dx, m4[1] + dz];
                if layout.step4_cols.contains_key(&nb4) {
                    assert_eq!(
                        m4_mask & bit,
                        0,
                        "cara interior ×4 no debe marcar transición"
                    );
                    continue;
                }
                let child_in_x2 = (0..2).any(|gz| {
                    (0..2).any(|gx| {
                        layout
                            .step2_cols
                            .contains_key(&[nb4[0] * 2 + gx, nb4[1] * 2 + gz])
                    })
                });
                if child_in_x2 {
                    assert_ne!(
                        m4_mask & bit,
                        0,
                        "frontera ×4↔×2 debe marcar transición en ×4"
                    );
                    // Los dos hijos ×2 que tocan la cara común deben marcar el bit opuesto.
                    for i in 0..2 {
                        let m2 = match (dx, dz) {
                            (1, 0) => [nb4[0] * 2, nb4[1] * 2 + i],
                            (-1, 0) => [nb4[0] * 2 + 1, nb4[1] * 2 + i],
                            (0, 1) => [nb4[0] * 2 + i, nb4[1] * 2],
                            _ => [nb4[0] * 2 + i, nb4[1] * 2 + 1],
                        };
                        if let Some(&m2_mask) = layout.step2_cols.get(&m2) {
                            assert_ne!(
                                m2_mask & opp_bit,
                                0,
                                "el lado ×2 de la frontera ×2↔×4 debe marcar el bit opuesto"
                            );
                        }
                    }
                } else {
                    assert_eq!(
                        m4_mask & bit,
                        0,
                        "el horizonte exterior de ×4 no debe forzar falda de transición"
                    );
                }
            }
        }
    }

    // Al mover el centro en el streamer, una macro-sección que cambia de borde actualiza su máscara.
    let mut streamer = Streamer::new_lit(1, WorldKind::VerticalBiomes, 42, 2);
    assert!(streamer.enable_lod_volumetric());
    let mut backend = RegistroMacro::nuevo();
    streamer.update(&mut backend, camara_col([0, 0]), 0, 0);
    let layout_antes = streamer.macro_layout().expect("layout inicial").clone();

    streamer.update(&mut backend, camara_col([4, 0]), 0, 0);
    let layout_despues = streamer.macro_layout().expect("layout movido").clone();
    let alguna_cambio_mascara = layout_antes.step2_cols.iter().any(|(m2, &mask_antes)| {
        layout_despues
            .step2_cols
            .get(m2)
            .is_some_and(|&mask_despues| mask_antes != mask_despues)
    });
    assert!(
        alguna_cambio_mascara,
        "al desplazarse debe haber macro-secciones ×2 que cambian su máscara de transición"
    );
}

#[test]
fn desplazamiento_del_centro_no_recalcula_en_reposo_y_conserva_residentes_sin_cambios() {
    let mut streamer = Streamer::new_lit(1, WorldKind::VerticalBiomes, 42, 2);
    assert!(streamer.enable_lod_volumetric());
    let mut backend = RegistroMacro::nuevo();

    // Primer frame: calcula el reparto una sola vez.
    streamer.update(&mut backend, camara_col([0, 0]), 0, 0);
    assert_eq!(streamer.macro_recompute_count(), 1);
    assert_eq!(streamer.lod_macro_stats().epoch, 1);

    // 5 frames adicionales dentro de la misma columna: 0 recálculos extra.
    for paso in 1..=5 {
        let pos = [16.0 + paso as f32 * 0.5, 16.0, 16.0 - paso as f32 * 0.5];
        streamer.update(&mut backend, pos, 0, 0);
    }
    assert_eq!(
        streamer.macro_recompute_count(),
        1,
        "en reposo no se debe recalcular el anillo cada frame"
    );

    // Simulamos que todas las macro-secciones del objetivo inicial quedaron subidas en epoch=1.
    let pendientes_iniciales: Vec<MacroKey> = streamer.macro_pending_keys().into_iter().collect();
    assert!(!pendientes_iniciales.is_empty());
    let malla_base = malla_macro_sintetica(0);
    for (idx_req, key) in pendientes_iniciales.iter().copied().enumerate() {
        let mask = streamer.macro_target_mask(key).expect("en objetivo");
        let applied = streamer.apply_result(
            &mut backend,
            JobResult::MacroMeshed {
                key,
                request: (idx_req + 1) as u64,
                epoch: 1,
                transition_faces: mask,
                edit_serial: 0,
                section: None,
                extra_sections: Vec::new(),
                mesh: MacroMeshPayload::Lit(malla_base.clone()),
                elapsed_us: 10,
            },
        );
        assert!(applied);
    }
    let stats_lleno = streamer.lod_macro_stats();
    assert!(stats_lleno.resident_x2 > 0);
    assert!(stats_lleno.resident_x4 > 0);
    let mascaras_viejas: BTreeMap<MacroKey, u8> = pendientes_iniciales
        .iter()
        .filter_map(|&k| streamer.macro_target_mask(k).map(|m| (k, m)))
        .collect();

    // Desplazamos la cámara 2 columnas hacia +X.
    backend.retiros_macro.clear();
    streamer.update(&mut backend, camara_col([2, 0]), 0, 0);
    assert_eq!(streamer.macro_recompute_count(), 2);
    assert_eq!(streamer.lod_macro_stats().epoch, 2);

    let pendientes_nuevas = streamer.macro_pending_keys();
    let residentes_despues = streamer.macro_resident_keys();

    let mut salieron = 0usize;
    let mut intactas = 0usize;
    let mut cambiaron_borde = 0usize;
    for (&key, &mask_vieja) in &mascaras_viejas {
        match streamer.macro_target_mask(key) {
            None => {
                salieron += 1;
                assert!(
                    !backend.tiene_macro(key),
                    "macro-sección saliente {key:?} debe retirarse del backend"
                );
                assert!(!residentes_despues.contains(&key));
            }
            Some(mask_nueva) if mask_nueva == mask_vieja => {
                intactas += 1;
                assert!(
                    backend.tiene_macro(key),
                    "macro-sección sin cambios {key:?} debe seguir residente"
                );
                assert!(
                    !pendientes_nuevas.contains(&key),
                    "macro-sección sin cambios {key:?} no debe reencolarse"
                );
            }
            Some(_) => {
                cambiaron_borde += 1;
                assert!(
                    pendientes_nuevas.contains(&key),
                    "macro-sección cuyo borde cambió {key:?} debe reencolarse"
                );
            }
        }
    }
    assert!(salieron > 0, "deben salir macro-secciones al desplazarse");
    assert!(
        intactas > 0,
        "deben conservarse macro-secciones sin cambios"
    );
    assert!(
        cambiaron_borde > 0,
        "deben reencolarse macro-secciones cuya frontera cambió"
    );
    assert!(!backend.retiros_macro.is_empty());
}

#[test]
fn cancelacion_por_epoca_descarta_resultados_viejos_y_cuenta_discarded_epoch() {
    let mut streamer = Streamer::new_lit(1, WorldKind::VerticalBiomes, 42, 2);
    assert!(streamer.enable_lod_volumetric());
    let mut backend = RegistroMacro::nuevo();

    streamer.update(&mut backend, camara_col([0, 0]), 0, 0);
    assert_eq!(streamer.lod_macro_stats().epoch, 1);
    let vieja_clave = *streamer
        .macro_pending_keys()
        .iter()
        .find(|k| k.level == MacroLevel::Step2)
        .expect("alguna clave ×2");

    // La cámara cambia de columna -> época pasa a 2.
    streamer.update(&mut backend, camara_col([1, 0]), 0, 0);
    assert_eq!(streamer.lod_macro_stats().epoch, 2);

    // 1) Resultado completo de época 1: debe descartarse y no subir nada a GPU.
    let ok_viejo = streamer.apply_result(
        &mut backend,
        JobResult::MacroMeshed {
            key: vieja_clave,
            request: 1,
            epoch: 1,
            transition_faces: 0,
            edit_serial: 0,
            section: None,
            extra_sections: Vec::new(),
            mesh: MacroMeshPayload::Lit(malla_macro_sintetica(0)),
            elapsed_us: 25,
        },
    );
    assert!(!ok_viejo);
    assert_eq!(backend.subidas_macro, 0);
    assert_eq!(streamer.lod_macro_stats().discarded_epoch, 1);

    // 2) Resultado cancelado cooperativamente: también suma en discarded_epoch.
    let ok_cancelado = streamer.apply_result(
        &mut backend,
        JobResult::MacroMeshed {
            key: vieja_clave,
            request: 2,
            epoch: 2,
            transition_faces: 0,
            edit_serial: 0,
            section: None,
            extra_sections: Vec::new(),
            mesh: MacroMeshPayload::Cancelled,
            elapsed_us: 5,
        },
    );
    assert!(!ok_cancelado);
    assert_eq!(backend.subidas_macro, 0);
    assert_eq!(streamer.lod_macro_stats().discarded_epoch, 2);

    // 3) Resultado vigente en época 2 sí se aplica y actualiza métricas.
    let clave_vigente = *streamer
        .macro_pending_keys()
        .iter()
        .find(|k| k.level == MacroLevel::Step2)
        .expect("clave ×2 vigente");
    let mask = streamer.macro_target_mask(clave_vigente).expect("mask");
    let ok_vigente = streamer.apply_result(
        &mut backend,
        JobResult::MacroMeshed {
            key: clave_vigente,
            request: 3,
            epoch: 2,
            transition_faces: mask,
            edit_serial: 0,
            section: None,
            extra_sections: Vec::new(),
            mesh: MacroMeshPayload::Lit(malla_macro_sintetica(mask)),
            elapsed_us: 15,
        },
    );
    assert!(ok_vigente);
    assert_eq!(backend.subidas_macro, 1);
    let stats = streamer.lod_macro_stats();
    assert_eq!(stats.resident_x2, 1);
    assert_eq!(stats.resident_x4, 0);
    assert!(stats.tris > 0);
    assert!(stats.mesh_bytes > 0);
}

#[test]
fn sin_lod_volumetric_el_comportamiento_es_byte_a_byte_identico() {
    let mut a = Streamer::new_lit(2, WorldKind::Plain, 77, 1);
    let mut b = Streamer::new_lit(2, WorldKind::Plain, 77, 1);
    assert!(!a.has_lod_volumetric());
    assert!(!a.lod_macro_stats().enabled);

    let mut reg_a = RegistroMacro::nuevo();
    let mut reg_b = RegistroMacro::nuevo();
    let centro = camara_col([0, 0]);
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline {
        a.update(&mut reg_a, centro, 16, 32);
        b.update(&mut reg_b, centro, 16, 32);
        let listo = |s: &Streamer| {
            !s.target.is_empty()
                && s.loaded_cols.len() == s.target.len()
                && s.stats().pending == 0
                && s.light_pending_columns() == 0
                && s.jobs.inflight() == 0
        };
        if listo(&a) && listo(&b) {
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }

    assert_eq!(reg_a.subidas_macro, 0);
    assert!(reg_a.retiros_macro.is_empty());
    assert!(!reg_a.mallas.is_empty());
    assert_eq!(reg_a.mallas.len(), reg_b.mallas.len());
    for (clave, (verts_a, idx_a)) in &reg_a.mallas {
        assert_eq!(
            clave.1, 0,
            "sin --lod-volumetric solo deben subirse mallas ×1"
        );
        let (verts_b, idx_b) = reg_b.mallas.get(clave).expect("misma clave subida");
        assert_eq!(format!("{verts_a:?}"), format!("{verts_b:?}"));
        assert_eq!(idx_a, idx_b);
    }
}

#[test]
fn edicion_fuera_de_detalle_y_columna_descargada_remallan_macro_seccion() {
    let mut streamer = Streamer::new_lit(1, WorldKind::VerticalBiomes, 42, 2);
    assert!(streamer.enable_lod_volumetric());
    let mut backend = RegistroMacro::nuevo();
    streamer.update(&mut backend, camara_col([0, 0]), 0, 0);

    // 1) Elegimos una macro-sección ×2 activa en el anillo (fuera de detail_cols) y la marcamos
    //    residente en edit_serial = 0.
    let key_x2 = *streamer
        .macro_pending_keys()
        .iter()
        .find(|k| k.level == MacroLevel::Step2 && k.coord[1] == 0)
        .expect("macro-sección ×2 en my=0");
    let mask = streamer.macro_target_mask(key_x2).expect("mask");
    assert!(streamer.apply_result(
        &mut backend,
        JobResult::MacroMeshed {
            key: key_x2,
            request: 1,
            epoch: 1,
            transition_faces: mask,
            edit_serial: 0,
            section: None,
            extra_sections: Vec::new(),
            mesh: MacroMeshPayload::Lit(malla_macro_sintetica(mask)),
            elapsed_us: 10,
        },
    ));
    assert!(!streamer.macro_pending_keys().contains(&key_x2));

    // Editamos una celda 2×2×2 bloques dentro de `key_x2` (fuera de `detail_cols`) y notificamos
    // mediante `mark_shape_changes`: debe subir `edit_serial` de `key_x2` y reencolarla.
    let bloque_origen = key_x2.world_origin();
    let cubo = Shape::rectangular([16; 3]).expect("cubo 1×1×1");
    let mut cambios = Vec::new();
    for dy in 0..2 {
        for dz in 0..2 {
            for dx in 0..2 {
                let p = [
                    i64::from(bloque_origen[0] + dx) * 16,
                    i64::from(bloque_origen[1] + dy) * 16,
                    i64::from(bloque_origen[2] + dz) * 16,
                ];
                cambios.extend(
                    streamer
                        .edits
                        .place_cells(p, &cubo, STONE, |_| Some(AIR))
                        .expect("edición válida"),
                );
            }
        }
    }
    streamer.mark_shape_changes(cambios, 1, ChangeOrigin::Player);
    assert!(
        streamer.macro_edit_serial_of(key_x2) > 0,
        "la edición fuera de detalle debe anotar edit_serial en la macro-sección"
    );
    assert!(
        streamer.macro_pending_keys().contains(&key_x2),
        "la macro-sección residente debe reencolarse al recibir la edición"
    );

    // 2) Importación de un EditLog de una columna editada en detalle que luego pasa al anillo ×2:
    //    verificamos que el pool real genera y malla la macro-sección con las ediciones aplicadas.
    let mut s_edit = Streamer::new_lit(2, WorldKind::VerticalBiomes, 42, 1);
    assert!(s_edit.enable_lod_volumetric());
    let mut reg_edit = RegistroMacro::nuevo();
    let world_key = s_edit.world_key;
    // Torre maciza de piedra de 4×4×4 bloques en el cielo (y=400..404) en [0,0]: supera el
    // 50 % de una macro-celda ×2 (8/8) y está por encima de todo terreno de VerticalBiomes.
    let mut edits_tmp = vx_core::boxels::BoxelEdits::default();
    for dy in 0..4 {
        for dz in 0..4 {
            for dx in 0..4 {
                let p = [
                    i64::from(dx) * 16,
                    i64::from(400 + dy) * 16,
                    i64::from(dz) * 16,
                ];
                edits_tmp
                    .place_cells(p, &cubo, STONE, |_| Some(AIR))
                    .expect("torre válida");
            }
        }
    }
    let bytes = EditLog::from_edits(&edits_tmp, world_key, 0).encode();
    let imported = s_edit
        .import_edit_log(&bytes, &world_key)
        .expect("importación válida");
    assert_eq!(imported, 64);

    // Con R=1 y cámara en columna [3, 0], la macro-columna ×2 [0, 0] queda en el anillo ×2.
    let camara_lejos = [3.0 * 32.0 + 16.0, 400.0, 16.0];
    let key_torre = MacroKey::from_world_block(MacroLevel::Step2, [0, 400, 0]);
    s_edit.update(&mut reg_edit, camara_lejos, 0, 0);
    assert!(
        s_edit.macro_target_mask(key_torre).is_some(),
        "key_torre debe caer en el anillo ×2 desde [3, 0]"
    );
    // En debug, generar la macro-sección y sus vecinas del mundo vertical tarda ~25–30 s con
    // la máquina libre (el anillo además cede el turno mientras el detalle ×1 tiene trabajo).
    // Con la suite entera en paralelo puede pasar de 30 s: el límite solo evita colgarse.
    let deadline = Instant::now() + Duration::from_secs(120);
    while Instant::now() < deadline {
        s_edit.update(&mut reg_edit, camara_lejos, 16, 32);
        if reg_edit.tiene_macro(key_torre) {
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    let (verts, indices) = reg_edit
        .malla_macro(key_torre)
        .expect("la macro-sección ×2 de cielo con torre editada debe subirse con geometría");
    assert!(
        !verts.is_empty() && !indices.is_empty(),
        "la torre editada debe aparecer en la macro-sección ×2"
    );
}

#[test]
fn enable_lod_volumetric_se_rechaza_sin_lit_o_fuera_de_biomas_verticales() {
    let mut legacy = Streamer::new(1, WorldKind::VerticalBiomes, 42, 2);
    assert!(!legacy.enable_lod_volumetric());
    assert!(!legacy.has_lod_volumetric());

    let mut plain = Streamer::new_lit(1, WorldKind::Plain, 42, 2);
    assert!(!plain.enable_lod_volumetric());
    assert!(!plain.has_lod_volumetric());

    let mut scenic = Streamer::new_lit(1, WorldKind::VerticalScenic, 42, 2);
    assert!(scenic.enable_lod_volumetric());
    assert!(scenic.has_lod_volumetric());
}

// --- PR 5 (LOD sin huecos): relevos entre niveles dentro de una celda alineada x4 ---
//
// Cubren el relevo de macro_ring/handoff.rs sin GPU: el backend de prueba RegistroRelevos
// declara soporte de relevos y registra subidas, llamadas de visibilidad y retiradas. El
// escenario base usa R = 2 y la ventana vertical maxima (15 secciones, sy de -7 a 7): al
// cruzar una columna hacia +X salen 4 columnas x1 (60 mallas) y queda preparada una
// macro-columna x2 con 8 claves verticales (las 4 columnas x1 forman un bloque 2x2).

/// Bytes de la malla x1 falsa del backend de prueba: un vertice (12 B) y un triangulo
/// (3 indices u32 = 12 B).
const BYTES_MALLA_DETALLE_FALSA: u64 =
    LitVertex::SIZE as u64 + 3 * (std::mem::size_of::<u32>() as u64);

/// Vertice iluminado minimo para las mallas x1 falsas.
fn vertice_lit_falso() -> LitVertex {
    LitVertex::new(
        MeshVertex::new([0, 0, 0], 0, 0),
        VertexLight::new(15, 0, 0, 0).expect("luz valida"),
    )
}

/// Backend en memoria con relevos (PR 5).
///
/// Separa x1 y macro igual que RegistroMacro y ademas recuerda la malla x1 subida (para
/// visible_detail_mesh_bytes), la visibilidad vigente de cada malla y el orden de las
/// llamadas. Con soporta_relevos == false reproduce el backend anterior.
struct RegistroRelevos {
    info: BackendInfo,
    soporta_relevos: bool,
    mallas: BTreeMap<(Coord3, u32), (Vec<LitVertex>, Vec<u32>)>,
    visibilidad: BTreeMap<(SectionKey, u32), TerrainMeshVisibility>,
    llamadas_visibilidad: Vec<(SectionKey, u32, TerrainMeshVisibility)>,
    retiros: Vec<(SectionKey, u32)>,
}

impl RegistroRelevos {
    fn nuevo(soporta_relevos: bool) -> Self {
        Self {
            info: BackendInfo {
                name: String::from("registro-relevos"),
                backend: String::from("ninguno"),
                device_type: String::from("cpu"),
                max_texture_dim: 0,
                max_array_layers: 0,
            },
            soporta_relevos,
            mallas: BTreeMap::new(),
            visibilidad: BTreeMap::new(),
            llamadas_visibilidad: Vec::new(),
            retiros: Vec::new(),
        }
    }

    /// Sube una malla x1 falsa y visible; el relevo mide sus bytes con
    /// visible_detail_mesh_bytes.
    fn subir_malla_detalle(&mut self, coord: Coord3) {
        self.upload_section_lit(SectionKey(coord), &[vertice_lit_falso()], &[0, 1, 2])
            .expect("subida falsa aceptada");
    }

    /// Sigue subida la malla x1 de coord.
    fn tiene_detalle(&self, coord: Coord3) -> bool {
        self.mallas.contains_key(&(coord, scale_tag(1.0)))
    }

    /// Sigue subida la macro-malla key.
    fn tiene_macro(&self, key: MacroKey) -> bool {
        self.mallas
            .contains_key(&(key.base_section(), scale_tag(key.level.scale())))
    }

    /// Visibilidad vigente de una malla por su clave base y escala.
    fn visibilidad_de(&self, seccion: SectionKey, escala: f32) -> Option<TerrainMeshVisibility> {
        self.visibilidad.get(&(seccion, scale_tag(escala))).copied()
    }

    /// Veces que el streamer retiro una malla con esa clave base y escala.
    fn retiradas_de(&self, seccion: SectionKey, escala: f32) -> usize {
        let tag = scale_tag(escala);
        self.retiros
            .iter()
            .filter(|(clave, escala_retirada)| *clave == seccion && *escala_retirada == tag)
            .count()
    }
}

impl RenderBackend for RegistroRelevos {
    fn info(&self) -> &BackendInfo {
        &self.info
    }
    fn size(&self) -> (u32, u32) {
        (1, 1)
    }
    fn resize(&mut self, _width: u32, _height: u32) {}
    fn upload_section(
        &mut self,
        _key: SectionKey,
        _vertices: &[MeshVertex],
        _indices: &[u32],
    ) -> Result<(), RenderError> {
        Ok(())
    }
    fn upload_section_lit(
        &mut self,
        key: SectionKey,
        vertices: &[LitVertex],
        indices: &[u32],
    ) -> Result<(), RenderError> {
        let tag = scale_tag(1.0);
        self.mallas
            .insert((key.0, tag), (vertices.to_vec(), indices.to_vec()));
        self.visibilidad
            .entry((key, tag))
            .or_insert(TerrainMeshVisibility::Visible);
        Ok(())
    }
    fn upload_section_lit_scaled(
        &mut self,
        key: SectionKey,
        vertices: &[LitVertex],
        indices: &[u32],
        scale: f32,
    ) -> Result<(), RenderError> {
        let tag = scale_tag(scale);
        self.mallas
            .insert((key.0, tag), (vertices.to_vec(), indices.to_vec()));
        self.visibilidad
            .entry((key, tag))
            .or_insert(TerrainMeshVisibility::Visible);
        Ok(())
    }
    fn remove_section(&mut self, key: SectionKey) {
        let tag = scale_tag(1.0);
        self.mallas.remove(&(key.0, tag));
        self.visibilidad.remove(&(key, tag));
        self.retiros.push((key, tag));
    }
    fn remove_section_scaled(&mut self, key: SectionKey, scale: f32) {
        let tag = scale_tag(scale);
        self.mallas.remove(&(key.0, tag));
        self.visibilidad.remove(&(key, tag));
        self.retiros.push((key, tag));
    }
    fn resident_sections(&self) -> usize {
        self.mallas.len()
    }
    fn detail_mesh_resident(&self, key: SectionKey) -> bool {
        // Como el backend real, una malla preparada (Staged) no cuenta como residente visible.
        self.visibilidad_de(key, 1.0) == Some(TerrainMeshVisibility::Visible)
            && self.mallas.contains_key(&(key.0, scale_tag(1.0)))
    }
    fn visible_detail_mesh_bytes(&self, key: SectionKey) -> u64 {
        // Solo pesan las mallas VISIBLES: en el backend real get_by_tag excluye las Staged.
        if self.visibilidad_de(key, 1.0) != Some(TerrainMeshVisibility::Visible) {
            return 0;
        }
        self.mallas
            .get(&(key.0, scale_tag(1.0)))
            .map_or(0, |(vertices, indices)| {
                (vertices.len() * LitVertex::SIZE + indices.len() * std::mem::size_of::<u32>())
                    as u64
            })
    }
    fn supports_terrain_handoffs(&self) -> bool {
        self.soporta_relevos
    }
    fn set_terrain_mesh_visibility(
        &mut self,
        key: SectionKey,
        scale: f32,
        visibility: TerrainMeshVisibility,
    ) {
        let tag = scale_tag(scale);
        self.llamadas_visibilidad.push((key, tag, visibility));
        self.visibilidad.insert((key, tag), visibility);
    }
    fn set_camera(&mut self, _camera: Camera) {}
    fn render(&mut self, _t: f32) -> Result<FrameStats, RenderError> {
        Ok(FrameStats::default())
    }
}

/// Malla deseada que cubre coord segun layout (espejo de DesiredCoverage::at).
fn malla_deseada(layout: &RingLayout, detalle: (i32, i32), coord: Coord3) -> Option<LodMesh> {
    let [x, y, z] = coord;
    if layout.detail_cols.contains(&[x, z]) {
        return (detalle.0..=detalle.1)
            .contains(&y)
            .then_some(LodMesh::Detail(coord));
    }
    let x2 = MacroKey::from_section(MacroLevel::Step2, coord);
    if layout.step2_cols.contains_key(&[x2.coord[0], x2.coord[2]]) {
        let (lo, hi) = layout.step2_my;
        return (lo..=hi)
            .contains(&x2.coord[1])
            .then_some(LodMesh::Macro(x2));
    }
    let x4 = MacroKey::from_section(MacroLevel::Step4, coord);
    if layout.step4_cols.contains_key(&[x4.coord[0], x4.coord[2]]) {
        let (lo, hi) = layout.step4_my;
        return (lo..=hi)
            .contains(&x4.coord[1])
            .then_some(LodMesh::Macro(x4));
    }
    None
}

/// Reemplazos esperados de una malla en el reparto layout (espejo de
/// DesiredCoverage::replacements).
fn reemplazos_esperados(
    layout: &RingLayout,
    detalle: (i32, i32),
    malla: LodMesh,
) -> BTreeSet<LodMesh> {
    let [x, y, z] = malla.section().0;
    let lado = malla.span();
    let mut reemplazos = BTreeSet::new();
    for dx in 0..lado {
        for dy in 0..lado {
            for dz in 0..lado {
                if let Some(deseada) = malla_deseada(layout, detalle, [x + dx, y + dy, z + dz]) {
                    reemplazos.insert(deseada);
                }
            }
        }
    }
    reemplazos
}

/// Coordenadas x1 que cubria el reparto anterior y ya no estan en el nuevo.
fn detalle_saliente(
    layout0: &RingLayout,
    layout1: &RingLayout,
    span: (i32, i32),
) -> BTreeSet<Coord3> {
    let mut salientes = BTreeSet::new();
    for &col in layout0.detail_cols.difference(&layout1.detail_cols) {
        for y in span.0..=span.1 {
            salientes.insert([col[0], y, col[1]]);
        }
    }
    salientes
}

/// Prepara el backend y el streamer para el cruce: sube una malla x1 visible y marca la
/// seccion como cargada, para que la retirada se intente de verdad si no hay relevo.
fn preparar_detalle_visible(
    streamer: &mut Streamer,
    backend: &mut RegistroRelevos,
    coords: &BTreeSet<Coord3>,
) {
    for &coord in coords {
        backend.subir_malla_detalle(coord);
        streamer
            .loaded
            .insert(coord, Arc::new(Section::uniform(AIR)));
    }
}

/// Inyecta como residentes todas las macro-secciones pendientes con su mascara vigente.
/// Devuelve cuantas inyecto.
fn residentizar_macro_pendientes(streamer: &mut Streamer, backend: &mut RegistroRelevos) -> usize {
    let epoch = streamer.lod_macro_stats().epoch;
    let pendientes = streamer.macro_pending_keys();
    let total = pendientes.len();
    for (indice, key) in pendientes.into_iter().enumerate() {
        let mask = streamer
            .macro_target_mask(key)
            .expect("clave pendiente en objetivo");
        let edit_serial = streamer.macro_edit_serial_of(key);
        assert!(
            streamer.apply_result(
                backend,
                JobResult::MacroMeshed {
                    key,
                    request: indice as u64 + 1,
                    epoch,
                    transition_faces: mask,
                    edit_serial,
                    section: None,
                    extra_sections: Vec::new(),
                    mesh: MacroMeshPayload::Lit(malla_macro_sintetica(mask)),
                    elapsed_us: 2,
                }
            ),
            "el resultado macro vigente de {key:?} debe aceptarse"
        );
    }
    total
}

/// Escenario de un cruce de columna: streamer con anillo, backend y repartos antes/despues.
struct Escenario {
    streamer: Streamer,
    backend: RegistroRelevos,
    layout0: RingLayout,
    layout1: RingLayout,
    span: (i32, i32),
}

/// Streamer lit con anillo x4, camara en [0, 0] y ventana vertical de 15 secciones, listo
/// para cruzar una columna hacia +X.
fn escenario_cruce(radio: i32, soporta_relevos: bool) -> Escenario {
    let mut streamer =
        Streamer::new_lit(1, WorldKind::VerticalBiomes, 42, radio).with_vertical_window(15);
    assert!(
        streamer.enable_lod_volumetric(),
        "el anillo x4 debe activarse"
    );
    let mut backend = RegistroRelevos::nuevo(soporta_relevos);
    streamer.update(&mut backend, camara_col([0, 0]), 0, 0);
    let layout0 = streamer.macro_layout().expect("layout inicial").clone();
    let span = streamer.resident_span();
    let layout1 = RingLayout::compute(
        [1, 0],
        radio,
        streamer.center_sy,
        streamer.mesh_half,
        streamer.sy_min,
        streamer.sy_max,
    );
    Escenario {
        streamer,
        backend,
        layout0,
        layout1,
        span,
    }
}

/// Escenario con relevos ya pendientes de publicar: mallas x1 viejas subidas y todas las
/// macro-secciones iniciales residentes.
fn escenario_con_relevos_pendientes(radio: i32) -> (Streamer, RegistroRelevos) {
    let Escenario {
        mut streamer,
        mut backend,
        layout0,
        layout1,
        span,
    } = escenario_cruce(radio, true);
    let salientes = detalle_saliente(&layout0, &layout1, span);
    preparar_detalle_visible(&mut streamer, &mut backend, &salientes);
    let total = residentizar_macro_pendientes(&mut streamer, &mut backend);
    assert_eq!(streamer.macro_resident_keys().len(), total);
    (streamer, backend)
}

#[test]
fn cruzar_una_columna_conserva_visible_la_cobertura_antigua_y_prepara_reemplazos() {
    let Escenario {
        mut streamer,
        mut backend,
        layout0,
        layout1,
        span,
    } = escenario_cruce(2, true);
    let salientes = detalle_saliente(&layout0, &layout1, span);
    assert_eq!(
        salientes.len(),
        4 * 15,
        "salen cuatro columnas x1 con 15 secciones cada una"
    );
    preparar_detalle_visible(&mut streamer, &mut backend, &salientes);

    let retenidas: BTreeSet<LodMesh> = salientes
        .iter()
        .map(|&coord| LodMesh::Detail(coord))
        .collect();
    let celdas_esperadas: BTreeSet<MacroKey> = retenidas.iter().map(|malla| malla.cell()).collect();
    let staged_esperadas: BTreeSet<LodMesh> = salientes
        .iter()
        .filter_map(|&coord| malla_deseada(&layout1, span, coord))
        .collect();
    assert!(
        staged_esperadas
            .iter()
            .all(|malla| matches!(malla, LodMesh::Macro(_))),
        "los reemplazos del borde oeste son macro-secciones"
    );

    streamer.update(&mut backend, camara_col([1, 0]), 0, 0);
    assert_eq!(
        streamer.macro_layout(),
        Some(&layout1),
        "el cruce produce el reparto previsto"
    );

    // Lo viejo sigue visible: retenido, presente en el backend y sin retirada.
    assert_eq!(streamer.macro_retained_meshes(), retenidas);
    assert_eq!(streamer.macro_handoff_count(), retenidas.len());
    assert_eq!(
        streamer.macro_handoff_bytes(),
        retenidas.len() as u64 * BYTES_MALLA_DETALLE_FALSA
    );
    assert_eq!(streamer.macro_handoff_cells(), celdas_esperadas.len());
    for &coord in &salientes {
        assert!(
            backend.tiene_detalle(coord),
            "la malla x1 retenida sigue subida"
        );
        assert_eq!(
            backend.visibilidad_de(SectionKey(coord), 1.0),
            Some(TerrainMeshVisibility::Visible),
            "la malla x1 retenida sigue visible"
        );
        assert_eq!(
            backend.retiradas_de(SectionKey(coord), 1.0),
            0,
            "no se retira una columna con relevo pendiente"
        );
    }

    // Lo nuevo esta preparado (Staged) y cubre cada seccion saliente.
    assert_eq!(streamer.macro_staged_meshes(), staged_esperadas);
    for &coord in &salientes {
        let reemplazo =
            malla_deseada(&layout1, span, coord).expect("toda saliente tiene reemplazo");
        assert!(streamer.macro_staged_meshes().contains(&reemplazo));
        assert_eq!(
            backend.visibilidad_de(reemplazo.section(), reemplazo.span() as f32),
            Some(TerrainMeshVisibility::Staged),
            "el reemplazo se prepara oculto"
        );
    }
    assert!(
        streamer
            .macro_retained_meshes()
            .is_disjoint(&streamer.macro_staged_meshes()),
        "una malla no puede ser vieja y reemplazo a la vez"
    );
}

#[test]
fn al_completarse_una_celda_x4_se_retira_lo_viejo_y_se_publica_lo_nuevo_en_el_mismo_update() {
    let Escenario {
        mut streamer,
        mut backend,
        layout0,
        layout1,
        span,
    } = escenario_cruce(2, true);
    let salientes = detalle_saliente(&layout0, &layout1, span);
    preparar_detalle_visible(&mut streamer, &mut backend, &salientes);
    streamer.update(&mut backend, camara_col([1, 0]), 0, 0);
    assert_eq!(streamer.macro_layout(), Some(&layout1));

    let retenidas_antes = streamer.macro_retained_meshes();
    let staged_antes = streamer.macro_staged_meshes();
    let celdas_antes = streamer.macro_handoff_cells();
    let bytes_antes = streamer.macro_handoff_bytes();
    assert!(celdas_antes > 1, "el cruce deja varias celdas pendientes");

    // Elige una celda x4 del borde oeste: viejo x1 retenido y reemplazos x2.
    let celdas_staged: BTreeSet<MacroKey> = staged_antes.iter().map(|malla| malla.cell()).collect();
    let elegida = celdas_staged.iter().find_map(|&celda| {
        let staged: BTreeSet<LodMesh> = staged_antes
            .iter()
            .copied()
            .filter(|malla| malla.cell() == celda)
            .collect();
        let retenidas: BTreeSet<LodMesh> = retenidas_antes
            .iter()
            .copied()
            .filter(|malla| malla.cell() == celda)
            .collect();
        let vale = !retenidas.is_empty()
            && staged
                .iter()
                .all(|malla| matches!(malla, LodMesh::Macro(_)))
            && retenidas
                .iter()
                .all(|malla| matches!(malla, LodMesh::Detail(_)));
        vale.then_some((celda, staged, retenidas))
    });
    let (celda, staged_celda, retenidas_celda) = elegida.expect("celda x1 -> x2 con relevo");

    // Inyecta como residentes los reemplazos de SOLO esa celda.
    let epoch = streamer.lod_macro_stats().epoch;
    for (indice, malla) in staged_celda.iter().enumerate() {
        let LodMesh::Macro(key) = *malla else {
            panic!("se esperaba un reemplazo macro");
        };
        let mask = streamer
            .macro_target_mask(key)
            .expect("reemplazo en objetivo");
        let edit_serial = streamer.macro_edit_serial_of(key);
        assert!(
            streamer.apply_result(
                &mut backend,
                JobResult::MacroMeshed {
                    key,
                    request: indice as u64 + 1,
                    epoch,
                    transition_faces: mask,
                    edit_serial,
                    section: None,
                    extra_sections: Vec::new(),
                    mesh: MacroMeshPayload::Lit(malla_macro_sintetica(mask)),
                    elapsed_us: 5,
                }
            ),
            "el resultado vigente de {key:?} debe aceptarse"
        );
    }

    let marca_visibilidad = backend.llamadas_visibilidad.len();
    let marca_retiros = backend.retiros.len();
    streamer.update(&mut backend, camara_col([1, 0]), 0, 0);

    // La celda se publica en el mismo update: ni duplicada ni solapada.
    assert_eq!(streamer.macro_handoff_cells(), celdas_antes - 1);
    assert_eq!(
        streamer.macro_handoff_count(),
        retenidas_antes.len() - retenidas_celda.len()
    );
    assert_eq!(
        streamer.macro_handoff_bytes(),
        bytes_antes - retenidas_celda.len() as u64 * BYTES_MALLA_DETALLE_FALSA
    );
    let retenidas_despues = streamer.macro_retained_meshes();
    let staged_despues = streamer.macro_staged_meshes();
    assert_eq!(
        retenidas_despues,
        retenidas_antes
            .difference(&retenidas_celda)
            .copied()
            .collect::<BTreeSet<_>>()
    );
    assert_eq!(
        staged_despues,
        staged_antes
            .difference(&staged_celda)
            .copied()
            .collect::<BTreeSet<_>>()
    );
    assert!(
        retenidas_despues.is_disjoint(&staged_despues),
        "una malla no puede ser vieja y reemplazo a la vez"
    );
    for malla in &retenidas_celda {
        assert!(
            !retenidas_despues.contains(malla),
            "lo viejo ya no se retiene"
        );
        let LodMesh::Detail(coord) = *malla else {
            panic!("lo viejo de la celda debe ser x1");
        };
        assert!(
            !backend.tiene_detalle(coord),
            "lo viejo se retira del backend"
        );
        assert_eq!(
            backend.retiradas_de(SectionKey(coord), 1.0),
            1,
            "lo viejo se retira exactamente una vez"
        );
    }
    for malla in &staged_celda {
        assert!(
            !staged_despues.contains(malla),
            "el reemplazo deja de estar oculto"
        );
        assert_eq!(
            backend.visibilidad_de(malla.section(), malla.span() as f32),
            Some(TerrainMeshVisibility::Visible),
            "el reemplazo se publica visible"
        );
        let escala = scale_tag(malla.span() as f32);
        let seccion = malla.section();
        let visibles = backend.llamadas_visibilidad[marca_visibilidad..]
            .iter()
            .filter(|(clave, escala_llamada, visibilidad)| {
                *clave == seccion
                    && *escala_llamada == escala
                    && *visibilidad == TerrainMeshVisibility::Visible
            })
            .count();
        assert_eq!(visibles, 1, "se publica visible exactamente una vez");
    }
    assert!(
        backend.retiros[marca_retiros..]
            .iter()
            .all(|(seccion, _)| seccion != &SectionKey(celda.base_section())),
        "la macro de la celda no se retira: solo lo viejo"
    );

    // Las demas celdas siguen esperando con su cobertura antigua visible.
    let otra = retenidas_antes
        .iter()
        .find(|malla| malla.cell() != celda)
        .copied()
        .expect("otra celda pendiente");
    let LodMesh::Detail(otra_coord) = otra else {
        panic!("las celdas pendientes conservan mallas x1");
    };
    assert!(backend.tiene_detalle(otra_coord) && retenidas_despues.contains(&otra));
}

#[test]
fn la_retencion_vencida_libera_lo_retenido_aunque_falte_el_reemplazo() {
    let Escenario {
        mut streamer,
        mut backend,
        layout0,
        layout1,
        span,
    } = escenario_cruce(2, true);
    streamer.macro_set_handoff_retention(Duration::from_millis(20));
    let salientes = detalle_saliente(&layout0, &layout1, span);
    preparar_detalle_visible(&mut streamer, &mut backend, &salientes);
    streamer.update(&mut backend, camara_col([1, 0]), 0, 0);
    assert_eq!(
        streamer.macro_handoff_count(),
        salientes.len(),
        "el cruce retiene la cobertura vieja mientras no llega el reemplazo"
    );

    // Sin inyectar reemplazos: vencido el plazo, la celda se publica igual y se libera.
    std::thread::sleep(Duration::from_millis(40));
    streamer.update(&mut backend, camara_col([1, 0]), 0, 0);
    assert_eq!(streamer.macro_handoff_cells(), 0);
    assert_eq!(streamer.macro_handoff_count(), 0);
    assert_eq!(streamer.macro_handoff_bytes(), 0);
    assert!(streamer.macro_retained_meshes().is_empty());
    assert!(streamer.macro_staged_meshes().is_empty());
    for &coord in &salientes {
        assert!(
            !backend.tiene_detalle(coord),
            "lo retenido vencido debe retirarse igual"
        );
        assert_eq!(backend.retiradas_de(SectionKey(coord), 1.0), 1);
    }
}

#[test]
fn las_claves_que_salen_por_el_borde_exterior_se_retiran_al_momento() {
    let Escenario {
        mut streamer,
        mut backend,
        layout1,
        span,
        ..
    } = escenario_cruce(2, true);
    let total = residentizar_macro_pendientes(&mut streamer, &mut backend);
    let residentes_antes = streamer.macro_resident_keys();
    assert_eq!(residentes_antes.len(), total);
    streamer.update(&mut backend, camara_col([1, 0]), 0, 0);
    assert_eq!(streamer.macro_layout(), Some(&layout1));

    let mut inmediatas = BTreeSet::new();
    let mut con_relevo = BTreeSet::new();
    for &key in &residentes_antes {
        if streamer.macro_target_mask(key).is_some() {
            continue;
        }
        if reemplazos_esperados(&layout1, span, LodMesh::Macro(key)).is_empty() {
            inmediatas.insert(key);
        } else {
            con_relevo.insert(key);
        }
    }
    assert_eq!(
        inmediatas.len(),
        4,
        "cuatro claves salen por el borde exterior sin reemplazo"
    );
    assert_eq!(
        con_relevo.len(),
        12,
        "doce claves pasan a detalle y esperan relevo"
    );
    assert_eq!(streamer.macro_handoff_count(), con_relevo.len());
    let retenidas = streamer.macro_retained_meshes();
    for &key in &inmediatas {
        assert!(
            !backend.tiene_macro(key),
            "la clave del borde exterior se retira al momento"
        );
        assert_eq!(
            backend.retiradas_de(SectionKey(key.base_section()), key.level.scale()),
            1,
            "una sola retirada de {key:?}"
        );
        assert!(!retenidas.contains(&LodMesh::Macro(key)));
        assert!(!streamer.macro_resident_keys().contains(&key));
    }
    let staged = streamer.macro_staged_meshes();
    for &key in &con_relevo {
        assert!(
            backend.tiene_macro(key),
            "la clave con reemplazo x1 sigue visible"
        );
        assert!(retenidas.contains(&LodMesh::Macro(key)));
        assert_eq!(
            backend.retiradas_de(SectionKey(key.base_section()), key.level.scale()),
            0
        );
        for reemplazo in reemplazos_esperados(&layout1, span, LodMesh::Macro(key)) {
            assert!(
                staged.contains(&reemplazo),
                "el reemplazo {reemplazo:?} de {key:?} debe estar preparado"
            );
        }
    }
}

#[test]
fn sin_soporte_de_relevos_el_comportamiento_es_el_anterior() {
    let Escenario {
        mut streamer,
        mut backend,
        layout0,
        layout1,
        span,
    } = escenario_cruce(2, false);
    let salientes = detalle_saliente(&layout0, &layout1, span);
    preparar_detalle_visible(&mut streamer, &mut backend, &salientes);
    let total = residentizar_macro_pendientes(&mut streamer, &mut backend);
    let residentes_antes = streamer.macro_resident_keys();
    assert_eq!(residentes_antes.len(), total);
    streamer.update(&mut backend, camara_col([1, 0]), 0, 0);
    assert_eq!(streamer.macro_layout(), Some(&layout1));

    // Sin soporte no hay relevos: ni llamadas de visibilidad ni retenciones.
    assert!(
        backend.llamadas_visibilidad.is_empty(),
        "sin soporte no se prepara ninguna malla"
    );
    assert_eq!(streamer.macro_handoff_cells(), 0);
    assert_eq!(streamer.macro_handoff_count(), 0);
    assert_eq!(streamer.macro_handoff_bytes(), 0);
    assert!(streamer.macro_retained_meshes().is_empty());
    assert!(streamer.macro_staged_meshes().is_empty());

    let mut salen = BTreeSet::new();
    for &key in &residentes_antes {
        if streamer.macro_target_mask(key).is_none() {
            salen.insert(key);
        }
    }
    assert_eq!(
        salen.len(),
        16,
        "todas las claves que salen se retiran al momento"
    );
    for &key in &salen {
        assert!(!backend.tiene_macro(key));
        assert_eq!(
            backend.retiradas_de(SectionKey(key.base_section()), key.level.scale()),
            1
        );
    }
    for &coord in &salientes {
        assert!(
            !backend.tiene_detalle(coord),
            "la cobertura x1 sale al momento"
        );
        assert_eq!(backend.retiradas_de(SectionKey(coord), 1.0), 1);
    }
}

#[test]
fn el_mismo_recorrido_de_columnas_da_la_misma_huella_de_relevos() {
    let recorrido = [[1, 0], [2, 0], [2, 1], [1, 1], [0, 1], [0, 0]];
    let (mut a, mut backend_a) = escenario_con_relevos_pendientes(2);
    let (mut b, mut backend_b) = escenario_con_relevos_pendientes(2);
    for (paso, &col) in recorrido.iter().enumerate() {
        a.update(&mut backend_a, camara_col(col), 0, 0);
        b.update(&mut backend_b, camara_col(col), 0, 0);
        assert_eq!(
            a.macro_handoff_fingerprint(),
            b.macro_handoff_fingerprint(),
            "huella distinta en el paso {paso} (columna {col:?})"
        );
        assert_eq!(a.macro_resident_keys(), b.macro_resident_keys());
        assert_eq!(a.macro_layout(), b.macro_layout());
        assert_eq!(a.macro_handoff_cells(), b.macro_handoff_cells());
        assert_eq!(a.macro_handoff_bytes(), b.macro_handoff_bytes());
        assert_eq!(a.macro_handoff_count(), b.macro_handoff_count());
        assert_eq!(a.macro_retained_meshes(), b.macro_retained_meshes());
        assert_eq!(a.macro_staged_meshes(), b.macro_staged_meshes());
        assert_eq!(backend_a.retiros, backend_b.retiros);
        assert_eq!(
            backend_a.llamadas_visibilidad,
            backend_b.llamadas_visibilidad
        );
        if paso == 0 {
            assert!(
                a.macro_handoff_count() > 0,
                "el primer cruce debe dejar relevos vivos"
            );
            assert!(
                !a.macro_retained_meshes().is_empty() && !a.macro_staged_meshes().is_empty(),
                "el primer cruce retiene lo viejo y prepara lo nuevo"
            );
            assert_ne!(a.macro_handoff_fingerprint(), 0);
        }
    }
}

#[test]
fn no_se_retienen_mas_mallas_que_el_tope() {
    // a) Topes de produccion con R = 16: 660 candidatas superan las 512 mallas del tope.
    let Escenario {
        mut streamer,
        mut backend,
        layout0,
        layout1,
        span,
    } = escenario_cruce(16, true);
    let caps = streamer.macro_handoff_caps();
    assert_eq!(caps, (48 * 1024 * 1024, 512), "topes de produccion");
    let salientes = detalle_saliente(&layout0, &layout1, span);
    assert!(
        salientes.len() * (span.1 - span.0 + 1) as usize > caps.1,
        "hacen falta mas candidatas que el tope"
    );
    preparar_detalle_visible(&mut streamer, &mut backend, &salientes);
    streamer.update(&mut backend, camara_col([1, 0]), 0, 0);
    assert_eq!(
        streamer.macro_handoff_count(),
        caps.1,
        "se retiene justo el tope de mallas"
    );
    assert_eq!(
        streamer.macro_handoff_bytes(),
        caps.1 as u64 * BYTES_MALLA_DETALLE_FALSA
    );
    let mut esperadas = BTreeSet::new();
    'columnas: for &col in layout0.detail_cols.difference(&layout1.detail_cols) {
        for y in span.0..=span.1 {
            if esperadas.len() == caps.1 {
                break 'columnas;
            }
            esperadas.insert(LodMesh::Detail([col[0], y, col[1]]));
        }
    }
    assert_eq!(streamer.macro_retained_meshes(), esperadas);
    for &coord in &salientes {
        if !esperadas.contains(&LodMesh::Detail(coord)) {
            assert!(
                !backend.tiene_detalle(coord),
                "lo que no cabe en el tope se retira al momento"
            );
            assert_eq!(backend.retiradas_de(SectionKey(coord), 1.0), 1);
        }
    }
    assert!(!streamer.macro_staged_meshes().is_empty());

    // b) Topes inyectados: con 60 candidatas y cabida para 4, se retienen exactamente 4.
    let Escenario {
        mut streamer,
        mut backend,
        layout0,
        layout1,
        span,
    } = escenario_cruce(2, true);
    streamer.macro_set_handoff_caps(u64::MAX, 4);
    assert_eq!(streamer.macro_handoff_caps(), (u64::MAX, 4));
    let salientes = detalle_saliente(&layout0, &layout1, span);
    preparar_detalle_visible(&mut streamer, &mut backend, &salientes);
    streamer.update(&mut backend, camara_col([1, 0]), 0, 0);
    assert!(salientes.len() > 4, "mas candidatas que el tope inyectado");
    assert_eq!(streamer.macro_handoff_count(), 4);
    assert_eq!(
        streamer.macro_handoff_bytes(),
        4 * BYTES_MALLA_DETALLE_FALSA
    );
    assert!(streamer.macro_handoff_cells() > 0);
    let mut esperadas = BTreeSet::new();
    'columnas: for &col in layout0.detail_cols.difference(&layout1.detail_cols) {
        for y in span.0..=span.1 {
            if esperadas.len() == 4 {
                break 'columnas;
            }
            esperadas.insert(LodMesh::Detail([col[0], y, col[1]]));
        }
    }
    assert_eq!(streamer.macro_retained_meshes(), esperadas);
    for &coord in &salientes {
        if !esperadas.contains(&LodMesh::Detail(coord)) {
            assert!(!backend.tiene_detalle(coord));
        }
    }

    // c) Tope por bytes: 60 candidatas de 24 B no admiten mas de 2 en 60 B.
    let Escenario {
        mut streamer,
        mut backend,
        layout0,
        layout1,
        span,
    } = escenario_cruce(2, true);
    streamer.macro_set_handoff_caps(60, 512);
    assert_eq!(streamer.macro_handoff_caps(), (60, 512));
    let salientes = detalle_saliente(&layout0, &layout1, span);
    assert!(salientes.len() > 2, "mas candidatas que bytes hay");
    preparar_detalle_visible(&mut streamer, &mut backend, &salientes);
    streamer.update(&mut backend, camara_col([1, 0]), 0, 0);
    assert_eq!(
        streamer.macro_handoff_count(),
        2,
        "solo caben dos mallas de 24 B en 60 B"
    );
    assert_eq!(
        streamer.macro_handoff_bytes(),
        2 * BYTES_MALLA_DETALLE_FALSA
    );
    let mut esperadas = BTreeSet::new();
    'columnas: for &col in layout0.detail_cols.difference(&layout1.detail_cols) {
        for y in span.0..=span.1 {
            if esperadas.len() == 2 {
                break 'columnas;
            }
            esperadas.insert(LodMesh::Detail([col[0], y, col[1]]));
        }
    }
    assert_eq!(streamer.macro_retained_meshes(), esperadas);
    for &coord in &salientes {
        if !esperadas.contains(&LodMesh::Detail(coord)) {
            assert!(
                !backend.tiene_detalle(coord),
                "lo que no cabe en bytes se retira al momento"
            );
            assert_eq!(backend.retiradas_de(SectionKey(coord), 1.0), 1);
        }
    }
}

#[test]
fn una_celda_x4_macro_a_detalle_se_publica_al_subir_sus_reemplazos() {
    // Direccion macro -> detalle: al avanzar el anillo interior una zona x2/x4 pasa a x1.
    let (mut streamer, mut backend) = escenario_con_relevos_pendientes(2);
    streamer.update(&mut backend, camara_col([1, 0]), 0, 0);

    let retenidas_antes = streamer.macro_retained_meshes();
    let staged_antes = streamer.macro_staged_meshes();
    let celdas_antes = streamer.macro_handoff_cells();
    assert!(celdas_antes > 0, "el cruce debe dejar relevos pendientes");

    // Celda x4 con cobertura vieja macro y todos los reemplazos x1.
    let celdas_staged: BTreeSet<MacroKey> = staged_antes.iter().map(|malla| malla.cell()).collect();
    let elegida = celdas_staged.iter().find_map(|&celda| {
        let staged: BTreeSet<LodMesh> = staged_antes
            .iter()
            .copied()
            .filter(|malla| malla.cell() == celda)
            .collect();
        let retenidas: BTreeSet<LodMesh> = retenidas_antes
            .iter()
            .copied()
            .filter(|malla| malla.cell() == celda)
            .collect();
        let vale = !staged.is_empty()
            && staged
                .iter()
                .all(|malla| matches!(malla, LodMesh::Detail(_)))
            && retenidas
                .iter()
                .any(|malla| matches!(malla, LodMesh::Macro(_)));
        vale.then_some((celda, staged, retenidas))
    });
    let (celda, staged_celda, retenidas_celda) = elegida.expect("celda macro -> detalle");
    assert!(
        retenidas_celda.iter().all(|malla| malla.cell() == celda),
        "todas las mallas viejas pertenecen a la misma celda"
    );

    // Sube los reemplazos x1 por la ruta real: uploaded_ao + macro_stage_mesh (Staged).
    for coord in staged_celda.iter().filter_map(|malla| match *malla {
        LodMesh::Detail(coord) => Some(coord),
        LodMesh::Macro(_) => None,
    }) {
        assert!(
            streamer.upload_lit(
                &mut backend,
                coord,
                &[vertice_lit_falso()],
                &[0, 1, 2],
                AoMode::Full
            ),
            "la subida del reemplazo {coord:?} debe aceptarse"
        );
        assert_eq!(
            backend.visibilidad_de(SectionKey(coord), 1.0),
            Some(TerrainMeshVisibility::Staged),
            "el reemplazo x1 sigue oculto hasta publicar"
        );
    }

    let marca_visibilidad = backend.llamadas_visibilidad.len();
    let marca_retiros = backend.retiros.len();
    streamer.update(&mut backend, camara_col([1, 0]), 0, 0);

    // La celda se publica en el mismo update; las demas siguen esperando.
    assert_eq!(streamer.macro_handoff_cells(), celdas_antes - 1);
    assert_eq!(
        streamer.macro_handoff_count(),
        retenidas_antes.len() - retenidas_celda.len()
    );
    let retenidas_despues = streamer.macro_retained_meshes();
    let staged_despues = streamer.macro_staged_meshes();
    assert_eq!(
        retenidas_despues,
        retenidas_antes
            .difference(&retenidas_celda)
            .copied()
            .collect::<BTreeSet<_>>()
    );
    assert_eq!(
        staged_despues,
        staged_antes
            .difference(&staged_celda)
            .copied()
            .collect::<BTreeSet<_>>()
    );
    for malla in &retenidas_celda {
        assert!(
            !retenidas_despues.contains(malla),
            "la macro vieja ya no se retiene"
        );
        match *malla {
            LodMesh::Macro(key) => {
                assert!(!backend.tiene_macro(key), "la macro vieja se retira");
                assert_eq!(
                    backend.retiradas_de(SectionKey(key.base_section()), key.level.scale()),
                    1,
                    "retirada exacta de la macro vieja"
                );
                assert_ne!(
                    backend.visibilidad_de(SectionKey(key.base_section()), key.level.scale()),
                    Some(TerrainMeshVisibility::Visible),
                    "ninguna malla queda retirada y visible a la vez"
                );
            }
            LodMesh::Detail(coord) => {
                assert!(!backend.tiene_detalle(coord));
                assert_eq!(backend.retiradas_de(SectionKey(coord), 1.0), 1);
            }
        }
    }
    for malla in &staged_celda {
        let LodMesh::Detail(coord) = *malla else {
            panic!("los reemplazos de la celda son x1");
        };
        assert!(
            !staged_despues.contains(malla),
            "el reemplazo deja de estar preparado"
        );
        assert!(backend.tiene_detalle(coord), "el x1 nuevo queda residente");
        assert!(backend.detail_mesh_resident(SectionKey(coord)));
        assert_eq!(
            backend.visibilidad_de(SectionKey(coord), 1.0),
            Some(TerrainMeshVisibility::Visible),
            "el x1 nuevo se publica visible"
        );
        assert_eq!(
            backend.retiradas_de(SectionKey(coord), 1.0),
            0,
            "la malla publicada no se retira"
        );
        let visibles = backend.llamadas_visibilidad[marca_visibilidad..]
            .iter()
            .filter(|(clave, escala, visibilidad)| {
                *clave == SectionKey(coord)
                    && *escala == scale_tag(1.0)
                    && *visibilidad == TerrainMeshVisibility::Visible
            })
            .count();
        assert_eq!(visibles, 1, "se publica visible exactamente una vez");
    }
    // En este update solo se retiran las mallas viejas de la celda publicada.
    let retiros_esperados: BTreeSet<(SectionKey, u32)> = retenidas_celda
        .iter()
        .map(|malla| match *malla {
            LodMesh::Macro(key) => (SectionKey(key.base_section()), scale_tag(key.level.scale())),
            LodMesh::Detail(coord) => (SectionKey(coord), scale_tag(1.0)),
        })
        .collect();
    assert_eq!(
        backend.retiros[marca_retiros..]
            .iter()
            .copied()
            .collect::<BTreeSet<_>>(),
        retiros_esperados
    );
}

#[test]
fn ring_layout_compute_with_soporta_anillos_personalizados_y_apagados() {
    use super::macro_ring::MacroRingsMode;

    assert_eq!(MacroRingsMode::Auto.resolve_radii(6), (Some(12), Some(18)));
    assert_eq!(
        MacroRingsMode::Custom {
            x2: None,
            x4: Some(24),
        }
        .resolve_radii(6),
        (None, None)
    );
    assert_eq!(
        MacroRingsMode::Custom {
            x2: Some(15),
            x4: None,
        }
        .resolve_radii(6),
        (Some(15), None)
    );

    let solo_x2 = RingLayout::compute_with([0, 0], 4, Some(10), None, 2, 7, -8, 24);
    assert!(!solo_x2.detail_cols.is_empty());
    assert!(!solo_x2.step2_cols.is_empty());
    assert!(solo_x2.step4_cols.is_empty());
    assert!(!solo_x2.x1_transitions.is_empty());

    let sin_macro = RingLayout::compute_with([0, 0], 4, None, None, 2, 7, -8, 24);
    assert_eq!(sin_macro.detail_cols, solo_x2.detail_cols);
    assert!(sin_macro.step2_cols.is_empty());
    assert!(sin_macro.step4_cols.is_empty());
    assert!(sin_macro.x1_transitions.is_empty());
}
