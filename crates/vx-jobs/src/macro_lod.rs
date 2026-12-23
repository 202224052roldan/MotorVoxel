//! Trabajo del anillo intermedio volumétrico (`×2` y `×4`) sobre el pool único de `vx-jobs`.
//!
//! Cada [`MacroWork`] genera (o reutiliza si llegó cacheada en el mismo `edit_serial`) la
//! macro-sección central, sus vecinas verticales y las horizontales no forzadas por
//! `transition_faces`, aplica las ediciones del jugador agregadas por mayoría si llegan en
//! [`MacroWork::edits`], y produce la malla gruesa con [`mesh_macro`].
//!
//! Antes de empezar y antes de generar cada vecina horizontal se consulta la época compartida
//! (`macro_epoch`) del pool: si el jugador cambió de columna, el worker aborta enseguida con
//! [`MacroMeshPayload::Cancelled`] para no gastar CPU en un anillo obsoleto.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use vx_core::gen::hydro::HydroLayer;
use vx_core::gen::WorldKind;
use vx_core::lod::{
    apply_macro_edits, generate_macro_section_with, MacroColumnPlan, MacroKey, MacroSection,
};
use vx_core::mesh_input::{Neighbors, Padded};
use vx_core::save::EditLog;
use vx_core::{is_opaque, material_id, Section, AIR, WATER};
use vx_mesh::lit::LitMesh;
use vx_mesh::lod::{
    mesh_macro_with_water_level, TRANSITION_NEG_X, TRANSITION_NEG_Z, TRANSITION_POS_X,
    TRANSITION_POS_Z,
};

use crate::BuiltMesh;

/// Entrada de un trabajo de macro-sección (`×2` o `×4`).
///
/// El orden de `neighbors` coincide con [`crate::Job::MeshSection`]:
/// `[neg_x, pos_x, neg_y, pos_y, neg_z, pos_z]`.
pub struct MacroWork {
    pub key: MacroKey,
    /// Identidad única de la petición en el streamer.
    pub request: u64,
    /// Época del anillo al despachar; el worker cancela si la época compartida avanzó.
    pub epoch: u64,
    /// Máscara de caras de transición (`TRANSITION_*`) en fronteras entre niveles.
    pub transition_faces: u8,
    /// Serie de ediciones del streamer con la que se preparó este trabajo.
    pub edit_serial: u64,
    /// Sección central ya cacheada para este `edit_serial`, si existía.
    pub center: Option<Arc<Section>>,
    /// Vecinas del mismo nivel ya cacheadas para este `edit_serial`.
    pub neighbors: [Option<Arc<Section>>; 6],
    /// Registro de ediciones del jugador cuando toca la vecindad de `key` (`None` en el camino
    /// común sin ediciones).
    pub edits: Option<Arc<EditLog>>,
}

/// Resultado de geometría de [`crate::JobResult::MacroMeshed`].
pub enum MacroMeshPayload {
    /// Cancelado cooperativamente porque `macro_epoch` avanzó durante el trabajo.
    Cancelled,
    /// Macro-sección vacía o completamente enterrada (0 quads): no requiere buffers en GPU.
    Empty,
    /// Malla iluminada sin convertir (pool sin tabla de capas o pruebas unitarias).
    Lit(LitMesh),
    /// Malla ya convertida en `LitVertex` e índices dentro del worker (pool con tabla de capas).
    Built(Result<BuiltMesh, String>),
}

/// Salida interna de [`execute_macro_work`] antes de empaquetarla en [`crate::JobResult`].
pub(crate) struct MacroWorkOutput {
    pub(crate) section: Option<Arc<Section>>,
    pub(crate) extra_sections: Vec<(MacroKey, Arc<Section>)>,
    pub(crate) mesh: MacroMeshPayload,
}

#[inline]
fn finish_section(ms: MacroSection, edits: Option<&EditLog>) -> Arc<Section> {
    match edits {
        Some(log) => Arc::new(apply_macro_edits(&ms, log).into_section()),
        None => Arc::new(ms.into_section()),
    }
}

#[inline]
fn cancelled_output() -> MacroWorkOutput {
    MacroWorkOutput {
        section: None,
        extra_sections: Vec::new(),
        mesh: MacroMeshPayload::Cancelled,
    }
}

fn ensure_plan<'a>(
    slot: &'a mut Option<MacroColumnPlan>,
    kind: WorldKind,
    key: MacroKey,
    seed: u32,
    hydro: Option<&dyn HydroLayer>,
) -> Option<&'a MacroColumnPlan> {
    if slot.is_none() {
        *slot =
            MacroColumnPlan::build_with(kind, key.coord[0], key.coord[2], key.level, seed, hydro);
    }
    slot.as_ref()
}

/// Ejecuta un [`MacroWork`] en un worker, comprobando cancelación cooperativa por `epoch_ref`.
pub(crate) fn execute_macro_work(
    work: &MacroWork,
    kind: WorldKind,
    seed: u32,
    hydro: Option<&dyn HydroLayer>,
    epoch_ref: &AtomicU64,
) -> MacroWorkOutput {
    if epoch_ref.load(Ordering::Relaxed) != work.epoch {
        return cancelled_output();
    }

    let key = work.key;
    let edits = work.edits.as_deref();
    let mut extra_sections = Vec::new();
    let mut plan: Option<MacroColumnPlan> = None;

    let center = if let Some(cached) = &work.center {
        Arc::clone(cached)
    } else {
        let Some(p) = ensure_plan(&mut plan, kind, key, seed, hydro) else {
            return MacroWorkOutput {
                section: None,
                extra_sections,
                mesh: MacroMeshPayload::Empty,
            };
        };
        finish_section(p.macro_section(key.coord[1]), edits)
    };

    // Atajo 1: aire puro (cielo sobre el terreno) nunca emite quads ni necesita vecinas.
    if center.uniform_block() == Some(AIR) {
        return MacroWorkOutput {
            section: Some(center),
            extra_sections,
            mesh: MacroMeshPayload::Empty,
        };
    }

    // Atajo 2: agua pura solo puede emitir su lámina superior (`DIR_POS_Y`) frente a `pos_y`.
    if center
        .uniform_block()
        .is_some_and(|b| material_id(b) == WATER)
    {
        let pos_y = if let Some(cached) = &work.neighbors[3] {
            Some(Arc::clone(cached))
        } else if let Some(p) = ensure_plan(&mut plan, kind, key, seed, hydro) {
            let generated = finish_section(p.macro_section(key.coord[1] + 1), edits);
            extra_sections.push((key.neighbor([0, 1, 0]), Arc::clone(&generated)));
            Some(generated)
        } else {
            None
        };
        if pos_y
            .as_ref()
            .and_then(|s| s.uniform_block())
            .is_some_and(|b| is_opaque(b) || material_id(b) == WATER)
        {
            return MacroWorkOutput {
                section: Some(center),
                extra_sections,
                mesh: MacroMeshPayload::Empty,
            };
        }
        let neighbors = Neighbors {
            neg_x: None,
            pos_x: None,
            neg_y: None,
            pos_y: pos_y.as_deref(),
            neg_z: None,
            pos_z: None,
        };
        let padded = Padded::new(&center, &neighbors);
        let mesh = mesh_macro_with_water_level(
            &padded,
            pos_y.as_deref(),
            work.transition_faces,
            key.level.step() as u8,
            |x, z| {
                ensure_plan(&mut plan, kind, key, seed, hydro)
                    .map(|p| p.water_level(x, z) - key.coord[1] * key.level.world_span())
            },
        );
        let payload = if mesh.coarse.is_empty() {
            MacroMeshPayload::Empty
        } else {
            MacroMeshPayload::Lit(mesh)
        };
        return MacroWorkOutput {
            section: Some(center),
            extra_sections,
            mesh: payload,
        };
    }

    // Resolvemos vecinas verticales reutilizando el mismo `MacroColumnPlan`.
    let mut resolved: [Option<Arc<Section>>; 6] = [None, None, None, None, None, None];
    for (slot, dy) in [(2usize, -1i32), (3usize, 1i32)] {
        if let Some(cached) = &work.neighbors[slot] {
            resolved[slot] = Some(Arc::clone(cached));
        } else if let Some(p) = ensure_plan(&mut plan, kind, key, seed, hydro) {
            let generated = finish_section(p.macro_section(key.coord[1] + dy), edits);
            extra_sections.push((key.neighbor([0, dy, 0]), Arc::clone(&generated)));
            resolved[slot] = Some(generated);
        }
    }

    // Resolvemos las 4 vecinas horizontales solo cuando no están cacheadas ni forzadas por
    // `transition_faces` (en caras de transición el mesher emite sin consultar esa vecina).
    const HORIZ: [(usize, [i32; 3], u8); 4] = [
        (0, [-1, 0, 0], TRANSITION_NEG_X),
        (1, [1, 0, 0], TRANSITION_POS_X),
        (4, [0, 0, -1], TRANSITION_NEG_Z),
        (5, [0, 0, 1], TRANSITION_POS_Z),
    ];
    for (slot, offset, transition_bit) in HORIZ {
        if let Some(cached) = &work.neighbors[slot] {
            resolved[slot] = Some(Arc::clone(cached));
            continue;
        }
        if (work.transition_faces & transition_bit) != 0 {
            continue;
        }
        if epoch_ref.load(Ordering::Relaxed) != work.epoch {
            return cancelled_output();
        }
        let nkey = key.neighbor(offset);
        if let Some(ms) = generate_macro_section_with(kind, nkey, seed, hydro) {
            let generated = finish_section(ms, edits);
            extra_sections.push((nkey, Arc::clone(&generated)));
            resolved[slot] = Some(generated);
        }
    }

    // Atajo 3: bloque sólido uniforme enterrado entre 6 vecinas sólidas uniformes sin transición.
    if work.transition_faces == 0
        && center.uniform_block().is_some_and(is_opaque)
        && resolved.iter().all(|n| {
            n.as_ref()
                .and_then(|s| s.uniform_block())
                .is_some_and(is_opaque)
        })
    {
        return MacroWorkOutput {
            section: Some(center),
            extra_sections,
            mesh: MacroMeshPayload::Empty,
        };
    }

    if epoch_ref.load(Ordering::Relaxed) != work.epoch {
        return cancelled_output();
    }

    let neighbors = Neighbors {
        neg_x: resolved[0].as_deref(),
        pos_x: resolved[1].as_deref(),
        neg_y: resolved[2].as_deref(),
        pos_y: resolved[3].as_deref(),
        neg_z: resolved[4].as_deref(),
        pos_z: resolved[5].as_deref(),
    };
    let padded = Padded::new(&center, &neighbors);
    let mesh = mesh_macro_with_water_level(
        &padded,
        resolved[3].as_deref(),
        work.transition_faces,
        key.level.step() as u8,
        |x, z| {
            ensure_plan(&mut plan, kind, key, seed, hydro)
                .map(|p| p.water_level(x, z) - key.coord[1] * key.level.world_span())
        },
    );
    let payload = if mesh.coarse.is_empty() {
        MacroMeshPayload::Empty
    } else {
        MacroMeshPayload::Lit(mesh)
    };
    MacroWorkOutput {
        section: Some(center),
        extra_sections,
        mesh: payload,
    }
}
