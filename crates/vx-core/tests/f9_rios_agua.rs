//! Pruebas de integración F9: ríos reales de `RiverNetwork` cargados en `WaterSim`.
//!
//! Verifica sobre terreno generado con `WorldKind::VerticalBiomes` las cuestiones de
//! estabilidad en escalones/cascadas y desembocaduras, además de los criterios 3 y 5 de
//! ADR-001 (ver `docs/decisiones.md`: estabilizar en < 2 s y mismo hash con misma semilla).

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

use vx_core::boxels::is_solid;
use vx_core::gen::biomes::ColumnPlan;
use vx_core::gen::hydro::grid::GridParams;
use vx_core::gen::hydro::network::{NetworkParams, RiverNetwork, RiverPoint, NETWORK_ID};
use vx_core::gen::hydro::HydroLayer;
use vx_core::gen::{generate_column_with, surface_height, WorldKind};
use vx_core::water::{FluidProps, WaterSim, WaterTerrain, FALLING, LEVEL_MASK, MAX_LEVEL, SOURCE};
use vx_core::{BlockId, Section, AIR, ICE, SEC, STONE, WATER};

/// Tamaño de sección como entero con signo para aritmética de coordenadas.
const SEC_I32: i32 = SEC as i32;

/// Semilla determinista compartida con las pruebas de `f9_rios`.
const SEED: u32 = 20261027;

/// Límite de ticks para considerar que una simulación converge (100 s a 20 Hz).
const MAX_SIM_TICKS: u32 = 2_000;

/// Criterio 3 de ADR-001 §4: estabilización en menos de 2 s simulados (40 ticks a 20 Hz).
const ADR_CRITERION_3_MAX_TICKS: u32 = 40;

fn network_params_test() -> NetworkParams {
    NetworkParams {
        grid: GridParams {
            cell: 64,
            size: 256,
        },
        ..NetworkParams::default()
    }
}

fn shared_network() -> &'static RiverNetwork {
    static NET: OnceLock<RiverNetwork> = OnceLock::new();
    NET.get_or_init(|| RiverNetwork::bake(WorldKind::VerticalBiomes, SEED, network_params_test()))
}

fn shared_scenic_network() -> &'static RiverNetwork {
    static NET: OnceLock<RiverNetwork> = OnceLock::new();
    NET.get_or_init(|| RiverNetwork::bake(WorldKind::VerticalScenic, SEED, network_params_test()))
}

/// Terreno generado por columnas completas de sección más ediciones puntuales de bloques.
///
/// Las secciones no cargadas devuelven `STONE`, igual que `SectionTerrain` en el juego
/// (`z_JUEGO/vx-game/src/stream/sim.rs`), para evitar fugas fuera del parche cargado.
struct GeneratedTerrain {
    kind: WorldKind,
    seed: u32,
    sections: BTreeMap<[i32; 3], Section>,
    loaded_cols: BTreeSet<[i32; 2]>,
    edits: BTreeMap<[i32; 3], BlockId>,
}

impl GeneratedTerrain {
    fn new(kind: WorldKind, seed: u32) -> Self {
        Self {
            kind,
            seed,
            sections: BTreeMap::new(),
            loaded_cols: BTreeSet::new(),
            edits: BTreeMap::new(),
        }
    }

    fn load_column(&mut self, sx: i32, sz: i32, net: &dyn HydroLayer) {
        if !self.loaded_cols.insert([sx, sz]) {
            return;
        }
        let col = generate_column_with(self.kind, sx, sz, self.seed, Some(net));
        let sy_min = self.kind.sy_min();
        for (i, sec) in col.into_iter().enumerate() {
            let sy = sy_min + i as i32;
            self.sections.insert([sx, sy, sz], sec);
        }
    }

    fn load_patch_xz(
        &mut self,
        min_x: i32,
        max_x: i32,
        min_z: i32,
        max_z: i32,
        margin: i32,
        net: &dyn HydroLayer,
    ) {
        let sx_min = (min_x - margin).div_euclid(SEC_I32);
        let sx_max = (max_x + margin).div_euclid(SEC_I32);
        let sz_min = (min_z - margin).div_euclid(SEC_I32);
        let sz_max = (max_z + margin).div_euclid(SEC_I32);
        for sx in sx_min..=sx_max {
            for sz in sz_min..=sz_max {
                self.load_column(sx, sz, net);
            }
        }
    }

    fn load_patch_xz_reverse(
        &mut self,
        min_x: i32,
        max_x: i32,
        min_z: i32,
        max_z: i32,
        margin: i32,
        net: &dyn HydroLayer,
    ) {
        let sx_min = (min_x - margin).div_euclid(SEC_I32);
        let sx_max = (max_x + margin).div_euclid(SEC_I32);
        let sz_min = (min_z - margin).div_euclid(SEC_I32);
        let sz_max = (max_z + margin).div_euclid(SEC_I32);
        for sx in (sx_min..=sx_max).rev() {
            for sz in (sz_min..=sz_max).rev() {
                self.load_column(sx, sz, net);
            }
        }
    }

    fn set_block(&mut self, x: i32, y: i32, z: i32, block: BlockId) {
        self.edits.insert([x, y, z], block);
    }

    fn generated_block(&self, x: i32, y: i32, z: i32) -> BlockId {
        let sx = x.div_euclid(SEC_I32);
        let sy = y.div_euclid(SEC_I32);
        let sz = z.div_euclid(SEC_I32);
        let Some(sec) = self.sections.get(&[sx, sy, sz]) else {
            return STONE;
        };
        let lx = x.rem_euclid(SEC_I32) as usize;
        let ly = y.rem_euclid(SEC_I32) as usize;
        let lz = z.rem_euclid(SEC_I32) as usize;
        sec.get(lx, ly, lz)
    }

    fn loaded_block_bounds(&self) -> Option<([i32; 2], [i32; 2])> {
        let first = self.loaded_cols.iter().next()?;
        let mut min_sx = first[0];
        let mut max_sx = first[0];
        let mut min_sz = first[1];
        let mut max_sz = first[1];
        for &[sx, sz] in &self.loaded_cols {
            min_sx = min_sx.min(sx);
            max_sx = max_sx.max(sx);
            min_sz = min_sz.min(sz);
            max_sz = max_sz.max(sz);
        }
        Some((
            [min_sx * SEC_I32, (max_sx + 1) * SEC_I32 - 1],
            [min_sz * SEC_I32, (max_sz + 1) * SEC_I32 - 1],
        ))
    }

    fn is_near_unloaded_border(&self, x: i32, z: i32) -> bool {
        let sx = x.div_euclid(SEC_I32);
        let sz = z.div_euclid(SEC_I32);
        let lx = x.rem_euclid(SEC_I32);
        let lz = z.rem_euclid(SEC_I32);
        if lx == 0 && !self.loaded_cols.contains(&[sx - 1, sz]) {
            return true;
        }
        if lx == SEC_I32 - 1 && !self.loaded_cols.contains(&[sx + 1, sz]) {
            return true;
        }
        if lz == 0 && !self.loaded_cols.contains(&[sx, sz - 1]) {
            return true;
        }
        if lz == SEC_I32 - 1 && !self.loaded_cols.contains(&[sx, sz + 1]) {
            return true;
        }
        false
    }

    fn solid_surface_y(&self, x: i32, z: i32, y_hi: i32, y_lo: i32) -> i32 {
        for y in (y_lo..=y_hi).rev() {
            if is_solid(self.block(x, y, z)) {
                return y;
            }
        }
        y_lo - 1
    }
}

impl WaterTerrain for GeneratedTerrain {
    fn block(&self, x: i32, y: i32, z: i32) -> BlockId {
        if let Some(&edited) = self.edits.get(&[x, y, z]) {
            return edited;
        }
        self.generated_block(x, y, z)
    }
}

/// Métricas al despertar las celdas de agua de un tramo de río cargado.
#[derive(Debug)]
struct StretchMetrics {
    ticks_to_sleep: u32,
    slept: bool,
    total_evaluated: u64,
    total_changed_events: u64,
    touched_water_cells: usize,
    layer_count: usize,
    emptied_river_cells: usize,
    diff_final_vs_generated: usize,
    new_sources_created: usize,
    overflow_in_channel_air: usize,
    overflow_outside_channel: usize,
    overflow_outside_bank: usize,
    hit_patch_border: bool,
}

fn measure_woken_stretch(
    terrain: &GeneratedTerrain,
    net: &RiverNetwork,
    bounds: ([i32; 2], [i32; 2], [i32; 2]),
    wake_only_channel: bool,
) -> StretchMetrics {
    let ([wake_min_x, wake_max_x], [wake_min_z, wake_max_z], [y_min, y_max]) = bounds;
    let mut sim = WaterSim::new();
    let mut touched_water_cells = 0usize;

    for x in wake_min_x..=wake_max_x {
        for z in wake_min_z..=wake_max_z {
            if wake_only_channel && net.river_at(x, z).is_none() {
                continue;
            }
            for y in y_min..=y_max {
                if terrain.block(x, y, z) == WATER {
                    sim.touch(x, y, z);
                    touched_water_cells += 1;
                }
            }
        }
    }

    let mut ticks_to_sleep = 0u32;
    let mut total_evaluated = 0u64;
    let mut total_changed_events = 0u64;
    while sim.is_active() && ticks_to_sleep < MAX_SIM_TICKS {
        sim.advance(terrain, 1);
        ticks_to_sleep += 1;
        let st = sim.stats();
        total_evaluated += u64::from(st.evaluated);
        total_changed_events += u64::from(st.changed);
    }
    let slept = !sim.is_active();

    let ([scan_min_x, scan_max_x], [scan_min_z, scan_max_z]) = terrain
        .loaded_block_bounds()
        .expect("parche de terreno con al menos una columna");

    let mut emptied_river_cells = 0usize;
    let mut diff_final_vs_generated = 0usize;
    let mut new_sources_created = 0usize;
    let mut overflow_in_channel_air = 0usize;
    let mut overflow_outside_channel = 0usize;
    let mut overflow_outside_bank = 0usize;
    let mut hit_patch_border = false;

    for x in scan_min_x..=scan_max_x {
        for z in scan_min_z..=scan_max_z {
            let in_channel = net.river_at(x, z).is_some();
            let in_bank = net.bank_at(x, z).is_some();
            for y in (y_min - 8)..=(y_max + 8) {
                let gen_blk = terrain.block(x, y, z);
                let cell = sim.cell(terrain, x, y, z);
                let gen_level = if gen_blk == WATER {
                    SOURCE | MAX_LEVEL
                } else {
                    0
                };
                if cell != gen_level {
                    diff_final_vs_generated += 1;
                    if terrain.is_near_unloaded_border(x, z) {
                        hit_patch_border = true;
                    }
                    if gen_blk == WATER {
                        if (cell & LEVEL_MASK) < MAX_LEVEL || (cell & SOURCE) == 0 {
                            emptied_river_cells += 1;
                        }
                    } else if cell != 0 {
                        if (cell & SOURCE) != 0 {
                            new_sources_created += 1;
                        }
                        if in_channel {
                            overflow_in_channel_air += 1;
                        } else {
                            overflow_outside_channel += 1;
                            if !in_bank {
                                overflow_outside_bank += 1;
                            }
                        }
                    }
                }
            }
        }
    }

    StretchMetrics {
        ticks_to_sleep,
        slept,
        total_evaluated,
        total_changed_events,
        touched_water_cells,
        layer_count: sim.layer_count(),
        emptied_river_cells,
        diff_final_vs_generated,
        new_sources_created,
        overflow_in_channel_air,
        overflow_outside_channel,
        overflow_outside_bank,
        hit_patch_border,
    }
}

fn collect_river_chains(net: &RiverNetwork) -> BTreeMap<u32, Vec<usize>> {
    let pts = net.live_points();
    let mut has_upstream = vec![false; pts.len()];
    for pt in pts {
        if let Some(ds) = pt.downstream {
            has_upstream[ds as usize] = true;
        }
    }

    let mut chains: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
    for (idx, pt) in pts.iter().enumerate() {
        if has_upstream[idx] {
            continue;
        }
        let mut chain = Vec::new();
        let mut cur = Some(idx);
        while let Some(i) = cur {
            chain.push(i);
            cur = pts[i].downstream.map(|d| d as usize);
        }
        let len = chain.len();
        chains
            .entry(pt.river)
            .and_modify(|best| {
                if len > best.len() {
                    *best = chain.clone();
                }
            })
            .or_insert(chain);
    }
    chains
}

fn bounding_box_for_pts(pts: &[RiverPoint]) -> ([i32; 2], [i32; 2], [i32; 2]) {
    let mut min_x = i32::MAX;
    let mut max_x = i32::MIN;
    let mut min_z = i32::MAX;
    let mut max_z = i32::MIN;
    let mut min_y = i32::MAX;
    let mut max_y = i32::MIN;
    for pt in pts {
        let r = pt.half_width + 2;
        min_x = min_x.min(pt.x - r);
        max_x = max_x.max(pt.x + r);
        min_z = min_z.min(pt.z - r);
        max_z = max_z.max(pt.z + r);
        min_y = min_y.min(pt.water - pt.depth - 2);
        max_y = max_y.max(pt.water + 2);
    }
    ([min_x, max_x], [min_z, max_z], [min_y, max_y])
}

#[test]
fn t01_carga_pasiva_y_despertar_en_escalon_cascada_y_desembocadura() {
    let net = shared_network();
    let pts = net.live_points();
    let chains = collect_river_chains(net);

    // Seleccionar tramos reales no congelados representativos:
    // - varios escalones/cascadas (suave, medio y fuerte)
    // - varias desembocaduras (`OUTLET`).
    let mut step_windows: Vec<(u32, Vec<RiverPoint>, i32)> = Vec::new();
    let mut outlet_windows: Vec<(u32, Vec<RiverPoint>)> = Vec::new();
    let mut scratch = GeneratedTerrain::new(WorldKind::VerticalBiomes, SEED);

    for (&river_id, chain) in &chains {
        let mut best_step: Option<(usize, i32)> = None;
        for w in 0..chain.len().saturating_sub(1) {
            let a = pts[chain[w]];
            let b = pts[chain[w + 1]];
            let delta = a.water - b.water;
            if delta >= 1 && best_step.is_none_or(|(_, bd)| delta > bd) {
                best_step = Some((w, delta));
            }
        }
        if let Some((w, delta)) = best_step {
            let want =
                (step_windows.len() < 3 && delta >= 2) || (step_windows.len() < 5 && delta >= 15);
            if want {
                let a = pts[chain[w]];
                let b = pts[chain[w + 1]];
                scratch.load_column(a.x.div_euclid(SEC_I32), a.z.div_euclid(SEC_I32), net);
                scratch.load_column(b.x.div_euclid(SEC_I32), b.z.div_euclid(SEC_I32), net);
                if scratch.block(a.x, a.water, a.z) == WATER
                    && scratch.block(b.x, b.water, b.z) == WATER
                {
                    let start = w.saturating_sub(4);
                    let end = (w + 6).min(chain.len());
                    let slice: Vec<RiverPoint> =
                        chain[start..end].iter().map(|&i| pts[i]).collect();
                    step_windows.push((river_id, slice, delta));
                }
            }
        }

        if outlet_windows.len() < 3 {
            if let Some(&last_i) = chain.last() {
                let last = pts[last_i];
                if last.is_outlet && chain.len() >= 4 {
                    scratch.load_column(
                        last.x.div_euclid(SEC_I32),
                        last.z.div_euclid(SEC_I32),
                        net,
                    );
                    if scratch.block(last.x, last.water, last.z) == WATER {
                        // En relieve v2 (G1, ADR-011 §3.3) algunas desembocaduras tienen un
                        // escalón `delta_H` en los últimos metros; 1C comprueba un tramo de
                        // boca plano a la cota del mar.
                        // Se mide una zona de longitud física comparable a la de
                        // v1 para que el despertar inicial quepa en un solo tick.
                        let start = chain
                            .iter()
                            .rposition(|&i| {
                                (pts[i].x - last.x).abs().max((pts[i].z - last.z).abs()) > 16
                            })
                            .map_or(0, |i| i + 1)
                            .min(chain.len() - 3);
                        let flat_start = start.saturating_sub(1);
                        let is_flat_mouth = chain[flat_start..]
                            .iter()
                            .all(|&i| pts[i].water == last.water);
                        if is_flat_mouth {
                            let slice: Vec<RiverPoint> =
                                chain[start..].iter().map(|&i| pts[i]).collect();
                            outlet_windows.push((river_id, slice));
                        }
                    }
                }
            }
        }
    }

    assert!(
        step_windows.len() >= 4,
        "se esperan al menos 4 tramos con escalon/cascada"
    );
    assert_eq!(
        outlet_windows.len(),
        3,
        "se esperan 3 desembocaduras no congeladas"
    );

    // 1A. Carga pasiva (comportamiento actual de `SimWorld::SectionLoaded`):
    //     0 ticks, 0 celdas activas, 0 cambios respecto a lo generado.
    let passive_sim = WaterSim::new();
    assert!(!passive_sim.is_active());
    assert_eq!(passive_sim.ticks(), 0);
    assert_eq!(passive_sim.layer_count(), 0);
    let st0 = passive_sim.stats();
    assert_eq!((st0.evaluated, st0.changed, st0.pending), (0, 0, 0));

    // 1B. Despertar celdas `WATER` de cauce en tramos con escalón/cascada.
    let mut saw_outside_channel = false;
    for (river_id, slice, delta) in &step_windows {
        let bounds @ ([x0, x1], [z0, z1], _) = bounding_box_for_pts(slice);
        let mut terrain = GeneratedTerrain::new(WorldKind::VerticalBiomes, SEED);
        terrain.load_patch_xz(x0, x1, z0, z1, 32, net);
        let m = measure_woken_stretch(&terrain, net, bounds, true);
        println!(
            "Escalon/Cascada river={} delta_H={}: ticks={} slept={} eval={} changed_ev={} touched={} layers={} emptied={} diff={} new_src={} in_chan_air={} out_chan={} out_bank={} border={}",
            river_id,
            delta,
            m.ticks_to_sleep,
            m.slept,
            m.total_evaluated,
            m.total_changed_events,
            m.touched_water_cells,
            m.layer_count,
            m.emptied_river_cells,
            m.diff_final_vs_generated,
            m.new_sources_created,
            m.overflow_in_channel_air,
            m.overflow_outside_channel,
            m.overflow_outside_bank,
            m.hit_patch_border
        );

        assert!(m.slept, "el tramo con escalon debe llegar a dormir");
        assert!(
            !m.hit_patch_border,
            "no debe tocar el borde del parche cargado"
        );
        assert_eq!(
            m.emptied_river_cells, 0,
            "el rio nunca debe vaciarse (todas las celdas WATER conservan SOURCE|7)"
        );
        assert!(
            m.diff_final_vs_generated > 0 && m.overflow_in_channel_air > 0,
            "al despertar un escalon delta_H={delta}, el agua del punto alto cae sobre el aire aguas abajo"
        );
        assert_eq!(
            m.overflow_outside_bank, 0,
            "el agua desbordada del cauce queda contenida dentro del talud (`bank_at`)"
        );
        if m.overflow_outside_channel > 0 {
            saw_outside_channel = true;
        }
    }
    assert!(
        saw_outside_channel,
        "en cascadas pronunciadas el agua llega a salir de `river_at` hacia las columnas de talud"
    );

    // 1C. Despertar desembocaduras (`OUTLET`): 0 cambios tras la evaluación inicial.
    for (river_id, slice) in &outlet_windows {
        let bounds @ ([x0, x1], [z0, z1], _) = bounding_box_for_pts(slice);
        let mut terrain = GeneratedTerrain::new(WorldKind::VerticalBiomes, SEED);
        terrain.load_patch_xz(x0, x1, z0, z1, 32, net);
        let m = measure_woken_stretch(&terrain, net, bounds, false);
        println!(
            "Desembocadura OUTLET river={}: ticks={} slept={} eval={} changed_ev={} touched={} layers={} emptied={} diff={} out_chan={}",
            river_id,
            m.ticks_to_sleep,
            m.slept,
            m.total_evaluated,
            m.total_changed_events,
            m.touched_water_cells,
            m.layer_count,
            m.emptied_river_cells,
            m.diff_final_vs_generated,
            m.overflow_outside_channel
        );
        assert!(m.slept);
        assert_eq!(m.ticks_to_sleep, FluidProps::WATER.flow_period_ticks());
        assert_eq!(m.total_changed_events, 0);
        assert_eq!(m.diff_final_vs_generated, 0);
        assert_eq!(m.layer_count, 0);
        assert_eq!(m.emptied_river_cells, 0);
        assert_eq!(m.overflow_outside_channel, 0);
    }
}

struct BankBreachCase {
    river: u32,
    water_h: i32,
    bank_pos: [i32; 3],
    beyond_surface_y: i32,
}

fn find_bank_breaches(
    net: &RiverNetwork,
    max_rivers: usize,
    open_only: bool,
) -> Vec<BankBreachCase> {
    find_bank_breaches_in(WorldKind::VerticalBiomes, SEED, net, max_rivers, open_only)
}

fn find_bank_breaches_in(
    kind: WorldKind,
    seed: u32,
    net: &RiverNetwork,
    max_rivers: usize,
    open_only: bool,
) -> Vec<BankBreachCase> {
    let pts = net.live_points();
    let mut scratch = GeneratedTerrain::new(kind, seed);
    let mut cases = Vec::new();
    let mut seen_rivers = BTreeSet::new();

    for pt in pts {
        if seen_rivers.contains(&pt.river) || pt.is_outlet {
            continue;
        }
        if open_only && pt.water <= net.grid().sea_level() {
            continue;
        }
        scratch.load_column(pt.x.div_euclid(SEC_I32), pt.z.div_euclid(SEC_I32), net);
        if scratch.block(pt.x, pt.water, pt.z) != WATER {
            continue;
        }
        let r = pt.half_width + 4;
        scratch.load_patch_xz(
            pt.x - r - 6,
            pt.x + r + 6,
            pt.z - r - 6,
            pt.z + r + 6,
            0,
            net,
        );
        'search: for dx in -r..=r {
            for dz in -r..=r {
                let wx = pt.x + dx;
                let wz = pt.z + dz;
                if net.river_at(wx, wz).is_none() || scratch.block(wx, pt.water, wz) != WATER {
                    continue;
                }
                // En relieve v2 (G1, ADR-011 §3.3) descartamos labios de escalón/cascada donde
                // `WaterSim::slope_mask` dirige todo el flujo hacia la caída del cauce en vez
                // de hacia la brecha lateral.
                let near_step = (-4i32..=4).any(|sx| {
                    (-4i32..=4).any(|sz| {
                        sx.abs() + sz.abs() <= 4
                            && net
                                .river_at(wx + sx, wz + sz)
                                .is_some_and(|s| s.water < pt.water)
                    })
                });
                if near_step {
                    continue;
                }
                let has_adjacent_drop =
                    [(1, 0), (-1, 0), (0, 1), (0, -1)].iter().any(|&(ox, oz)| {
                        scratch.block(wx + ox, pt.water, wz + oz) == AIR
                            && scratch.block(wx + ox, pt.water - 1, wz + oz) == AIR
                    });
                if has_adjacent_drop {
                    continue;
                }
                for (ox, oz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                    let bx = wx + ox;
                    let bz = wz + oz;
                    if net.river_at(bx, bz).is_some() {
                        continue;
                    }
                    let bank_blk = scratch.block(bx, pt.water, bz);
                    let above_bank = scratch.block(bx, pt.water + 1, bz);
                    if !is_solid(bank_blk) || bank_blk == ICE || above_bank != AIR {
                        continue;
                    }
                    let ax = bx + ox;
                    let az = bz + oz;
                    let beyond_y = scratch.solid_surface_y(ax, az, pt.water + 8, pt.water - 16);
                    // Orillas abiertas de un tramo llano; una caída a la
                    // salida de la orilla es un escenario de cascada, cubierto en t01.
                    if open_only && !(pt.water - 8..pt.water).contains(&beyond_y) {
                        continue;
                    }
                    seen_rivers.insert(pt.river);
                    cases.push(BankBreachCase {
                        river: pt.river,
                        water_h: pt.water,
                        bank_pos: [bx, pt.water, bz],
                        beyond_surface_y: beyond_y,
                    });
                    break 'search;
                }
            }
        }
        if cases.len() >= max_rivers {
            break;
        }
    }
    cases
}

fn simulate_bank_breach(
    net: &RiverNetwork,
    case: &BankBreachCase,
) -> (u32, bool, usize, usize, i32, bool, BlockId) {
    simulate_bank_breach_in(WorldKind::VerticalBiomes, SEED, net, case.bank_pos)
}

fn simulate_bank_breach_in(
    kind: WorldKind,
    seed: u32,
    net: &RiverNetwork,
    bank_pos: [i32; 3],
) -> (u32, bool, usize, usize, i32, bool, BlockId) {
    let [bx, by, bz] = bank_pos;
    let mut terrain = GeneratedTerrain::new(kind, seed);
    terrain.load_patch_xz(bx, bx, bz, bz, 32, net);
    let below_bank = terrain.block(bx, by - 1, bz);
    let mut sim = WaterSim::new();
    terrain.set_block(bx, by, bz, AIR);
    sim.terrain_changed(&terrain, bx, by, bz);

    let mut ticks = 0u32;
    while sim.is_active() && ticks < MAX_SIM_TICKS {
        sim.advance(&terrain, 1);
        ticks += 1;
    }

    let mut new_cells = 0usize;
    let mut falling_cells = 0usize;
    let mut min_y = by;
    let mut hit_border = false;
    for &coord in sim.export_sections().keys() {
        if let Some(buf) = sim.layer(coord) {
            for (idx, &val) in buf.iter().enumerate() {
                if val == 0 {
                    continue;
                }
                let lx = (idx % SEC) as i32;
                let lz = ((idx / SEC) % SEC) as i32;
                let ly = (idx / (SEC * SEC)) as i32;
                let x = coord[0] * SEC_I32 + lx;
                let y = coord[1] * SEC_I32 + ly;
                let z = coord[2] * SEC_I32 + lz;
                new_cells += 1;
                min_y = min_y.min(y);
                if (val & FALLING) != 0 {
                    falling_cells += 1;
                }
                if terrain.is_near_unloaded_border(x, z) {
                    hit_border = true;
                }
            }
        }
    }
    (
        ticks,
        !sim.is_active(),
        new_cells,
        falling_cells,
        min_y,
        hit_border,
        below_bank,
    )
}

#[test]
fn t02_criterio_3_romper_orilla_cumple_limite_40_ticks() {
    let net = shared_network();
    assert_eq!(FluidProps::WATER.flow_period_ticks(), 1);

    // 1. Muestra de 12 orillas reales en ríos distintos.
    let cases = find_bank_breaches(net, 12, false);
    assert_eq!(cases.len(), 12);

    let mut observed_ticks = Vec::with_capacity(cases.len());
    for case in &cases {
        let (ticks, slept, cells, falling, min_y, hit_border, below_bank) =
            simulate_bank_breach(net, case);
        assert!(slept, "la brecha debe terminar estabilizandose");
        assert!(!hit_border, "el flujo no debe tocar el borde del parche");
        assert!(cells >= 1, "la celda de orilla rota debe recibir agua");
        observed_ticks.push((case.river, ticks, cells, falling));
        println!(
            "Orilla river={:>2} H={} bank={:?} beyond_dh={:+} below_bank_solid={} -> ticks={:>3} cells={:>3} falling={:>2} min_y={}",
            case.river,
            case.water_h,
            case.bank_pos,
            case.beyond_surface_y - case.water_h,
            is_solid(below_bank),
            ticks,
            cells,
            falling,
            min_y
        );
    }

    // ADR-001 §4 Criterio 3: romper un bloque junto al río y volver a estabilizarse en
    // < 40 ticks (2 s a 20 Hz). Deben cumplirlo las 12 orillas, no solo las encajonadas.
    for &(river, ticks, _, _) in &observed_ticks {
        assert!(
            ticks < ADR_CRITERION_3_MAX_TICKS,
            "orilla del río {river}: {ticks} ticks, límite {ADR_CRITERION_3_MAX_TICKS}"
        );
    }
    assert_eq!(observed_ticks.iter().map(|t| t.1).min(), Some(2));

    // 2. Orillas abiertas por encima del nivel del mar (sin océano detrás): el agua puede
    //    escapar hacia terreno abierto más bajo y también debe estabilizarse a tiempo.
    let open_cases = find_bank_breaches(net, 3, true);
    assert!(!open_cases.is_empty());
    for case in &open_cases {
        let (ticks, slept, cells, falling, min_y, hit_border, below_bank) =
            simulate_bank_breach(net, case);
        assert!(slept);
        assert!(!hit_border);
        println!(
            "Orilla abierta (>mar) river={:>2} H={} bank={:?} beyond_dh={:+} below_bank={:?}(solid={}) -> ticks={:>3} cells={:>3} falling={:>2} min_y={}",
            case.river,
            case.water_h,
            case.bank_pos,
            case.beyond_surface_y - case.water_h,
            below_bank,
            is_solid(below_bank),
            ticks,
            cells,
            falling,
            min_y
        );
        assert!(
            ticks < ADR_CRITERION_3_MAX_TICKS,
            "orilla abierta del río {}: {ticks} ticks, límite {ADR_CRITERION_3_MAX_TICKS}",
            case.river
        );
    }
}

#[test]
fn t03_criterio_5_determinismo_misma_semilla_y_acciones() {
    let net = shared_network();
    // Elegimos una orilla abierta (donde el agua derrama fuera del cauce) para comprobar que
    // la propagación completa es determinista y depende de la semilla del terreno.
    let cases = find_bank_breaches(net, 2, true);
    assert!(!cases.is_empty());
    let case = &cases[0];
    let [bx, by, bz] = case.bank_pos;

    let run_script = |seed: u32,
                      reverse_load: bool,
                      reblock_after_15: bool|
     -> (u64, u32, usize, Vec<[i32; 3]>) {
        let owned_net = if seed == SEED {
            None
        } else {
            Some(RiverNetwork::bake(
                WorldKind::VerticalBiomes,
                seed,
                network_params_test(),
            ))
        };
        let active_net = owned_net.as_ref().unwrap_or(net);
        let mut terrain = GeneratedTerrain::new(WorldKind::VerticalBiomes, seed);
        if reverse_load {
            terrain.load_patch_xz_reverse(bx, bx, bz, bz, 32, active_net);
        } else {
            terrain.load_patch_xz(bx, bx, bz, bz, 32, active_net);
        }
        let mut sim = WaterSim::new();
        terrain.set_block(bx, by, bz, AIR);
        sim.terrain_changed(&terrain, bx, by, bz);
        sim.advance(&terrain, 15);

        if reblock_after_15 {
            terrain.set_block(bx, by, bz, STONE);
            sim.terrain_changed(&terrain, bx, by, bz);
        }

        let mut ticks = 15u32;
        while sim.is_active() && ticks < MAX_SIM_TICKS {
            sim.advance(&terrain, 1);
            ticks += 1;
        }
        let keys: Vec<[i32; 3]> = sim.export_sections().keys().copied().collect();
        (sim.hash(), ticks, sim.layer_count(), keys)
    };

    let (h1, t1, l1, k1) = run_script(SEED, false, false);
    let (h2, t2, l2, k2) = run_script(SEED, false, false);
    let (h_rev, t_rev, l_rev, k_rev) = run_script(SEED, true, false);
    assert_eq!(h1, h2, "misma semilla y mismas acciones -> mismo hash");
    assert_eq!((t1, l1, &k1), (t2, l2, &k2));
    assert_eq!(
        h1, h_rev,
        "el orden de carga de secciones no debe alterar el hash"
    );
    assert_eq!((t1, l1, &k1), (t_rev, l_rev, &k_rev));

    let (h_reblock, _, _, _) = run_script(SEED, false, true);
    assert_ne!(
        h1, h_reblock,
        "acciones distintas deben producir distinto hash"
    );

    let (h_other_seed, _, _, _) = run_script(SEED + 1, false, false);
    assert_ne!(
        h1, h_other_seed,
        "otra semilla sobre las mismas coordenadas produce distinto hash"
    );

    println!(
        "Criterio 5 Determinismo OK: hash_a={:#018x} ({} ticks, {} layers) == hash_b == hash_rev; reblock={:#018x}, seed+1={:#018x}",
        h1, t1, l1, h_reblock, h_other_seed
    );
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum NativeLakeContactClass {
    /// Lago y cauce a la misma cota (`W_lake == W_river`).
    Flat,
    /// Salida legítima de lago: dentro del lago el río ya está a `W_lake` y baja al salir.
    LakeExitDrop,
    /// Escalón colgante invertido (AG-1 real): el lago queda por encima de un cauce más bajo.
    InvertedHangingWall,
    /// El río entra por encima de la lámina del lago (`W_river > W_lake`).
    RiverAboveLake,
}

#[derive(Clone, Debug)]
struct NativeLakeContact {
    class: NativeLakeContactClass,
    step: i32,
    river: u32,
    lake_pos: [i32; 3],
    riv_pos: [i32; 3],
    riv_at_lake_w: Option<i32>,
}

fn column_plan_for(
    kind: WorldKind,
    sx: i32,
    sz: i32,
    seed: u32,
    hydro: Option<&dyn HydroLayer>,
) -> ColumnPlan {
    match kind {
        WorldKind::VerticalBiomes => ColumnPlan::build_with(sx, sz, seed, hydro),
        WorldKind::VerticalScenic => ColumnPlan::build_scenic(sx, sz, seed, hydro),
        _ => panic!("solo Clásico y Paisaje admiten red de ríos"),
    }
}

fn classify_native_lake_contacts(
    kind: WorldKind,
    seed: u32,
    net: &RiverNetwork,
) -> Vec<NativeLakeContact> {
    classify_terrain_contacts(kind, seed, net, net)
}

fn classify_terrain_contacts(
    kind: WorldKind,
    seed: u32,
    net: &RiverNetwork,
    terrain: &dyn HydroLayer,
) -> Vec<NativeLakeContact> {
    let sea = kind.sea_level();
    let mut candidate_secs: BTreeSet<(i32, i32)> = BTreeSet::new();
    for pt in net.live_points() {
        if pt.water <= sea {
            continue;
        }
        let r = pt.half_width + 2;
        for sx in (pt.x - r).div_euclid(SEC_I32)..=(pt.x + r).div_euclid(SEC_I32) {
            for sz in (pt.z - r).div_euclid(SEC_I32)..=(pt.z + r).div_euclid(SEC_I32) {
                candidate_secs.insert((sx, sz));
            }
        }
    }
    for lake in net.lakes() {
        let r = lake.radius + 9;
        for sx in (lake.x - r).div_euclid(SEC_I32)..=(lake.x + r).div_euclid(SEC_I32) {
            for sz in (lake.z - r).div_euclid(SEC_I32)..=(lake.z + r).div_euclid(SEC_I32) {
                candidate_secs.insert((sx, sz));
            }
        }
    }

    let mut native_secs: BTreeSet<(i32, i32)> = BTreeSet::new();
    let mut base_plans: BTreeMap<(i32, i32), ColumnPlan> = BTreeMap::new();
    for &(sx, sz) in &candidate_secs {
        let p0 = column_plan_for(kind, sx, sz, seed, None);
        let mut has_native = false;
        'sec: for lz in 0..SEC_I32 {
            for lx in 0..SEC_I32 {
                let w = p0.water_at(lx, lz);
                if w > sea && p0.ground_at(lx, lz) < w {
                    has_native = true;
                    break 'sec;
                }
            }
        }
        if has_native {
            native_secs.insert((sx, sz));
            base_plans.insert((sx, sz), p0);
        }
    }

    let mut hydro_plans: BTreeMap<(i32, i32), ColumnPlan> = BTreeMap::new();
    for &(sx, sz) in &native_secs {
        for (dx, dz) in [(0, 0), (1, 0), (-1, 0), (0, 1), (0, -1)] {
            let key = (sx + dx, sz + dz);
            base_plans
                .entry(key)
                .or_insert_with(|| column_plan_for(kind, key.0, key.1, seed, None));
            hydro_plans
                .entry(key)
                .or_insert_with(|| column_plan_for(kind, key.0, key.1, seed, Some(terrain)));
        }
    }

    let priority = |c: NativeLakeContactClass| match c {
        NativeLakeContactClass::InvertedHangingWall => 3,
        NativeLakeContactClass::RiverAboveLake => 2,
        NativeLakeContactClass::LakeExitDrop => 1,
        NativeLakeContactClass::Flat => 0,
    };

    let mut contacts: BTreeMap<(u32, i32, i32, i32), NativeLakeContact> = BTreeMap::new();
    for &(sx, sz) in &native_secs {
        let p0 = &base_plans[&(sx, sz)];
        let p1 = &hydro_plans[&(sx, sz)];
        let ox = sx * SEC_I32;
        let oz = sz * SEC_I32;
        for lz in 0..SEC_I32 {
            for lx in 0..SEC_I32 {
                let base_w = p0.water_at(lx, lz);
                if base_w <= sea || p0.ground_at(lx, lz) >= base_w {
                    continue;
                }
                let w_lake = p1.water_at(lx, lz);
                if p1.ground_at(lx, lz) >= w_lake {
                    continue;
                }
                let x = ox + lx;
                let z = oz + lz;
                let riv_at_lake = net.river_at(x, z);
                for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                    let (nx, nz) = (x + dx, z + dz);
                    let Some(ns) = net.river_at(nx, nz) else {
                        continue;
                    };
                    let nsx = nx.div_euclid(SEC_I32);
                    let nsz = nz.div_euclid(SEC_I32);
                    let nlx = nx.rem_euclid(SEC_I32);
                    let nlz = nz.rem_euclid(SEC_I32);
                    let np0 = &base_plans[&(nsx, nsz)];
                    let n_base_w = np0.water_at(nlx, nlz);
                    if n_base_w > sea && np0.ground_at(nlx, nlz) < n_base_w {
                        continue;
                    }
                    let np1 = &hydro_plans[&(nsx, nsz)];
                    let w_riv = np1.water_at(nlx, nlz);
                    if np1.ground_at(nlx, nlz) >= w_riv {
                        continue;
                    }
                    let step = w_lake - w_riv;
                    let class = if step == 0 {
                        NativeLakeContactClass::Flat
                    } else if step < 0 {
                        NativeLakeContactClass::RiverAboveLake
                    } else if riv_at_lake.is_some_and(|s| s.water >= w_lake) {
                        NativeLakeContactClass::LakeExitDrop
                    } else {
                        NativeLakeContactClass::InvertedHangingWall
                    };
                    let key = (ns.river, w_lake, x.div_euclid(64), z.div_euclid(64));
                    let cand = NativeLakeContact {
                        class,
                        step,
                        river: ns.river,
                        lake_pos: [x, w_lake, z],
                        riv_pos: [nx, w_riv, nz],
                        riv_at_lake_w: riv_at_lake.map(|s| s.water),
                    };
                    contacts
                        .entry(key)
                        .and_modify(|cur| {
                            if (priority(cand.class), cand.step.abs())
                                > (priority(cur.class), cur.step.abs())
                            {
                                *cur = cand.clone();
                            }
                        })
                        .or_insert(cand);
                }
            }
        }
    }
    contacts.into_values().collect()
}

#[test]
fn ag1_clasico_iguala_la_cuenca_y_el_cauce_en_los_tres_niveles() {
    use vx_core::lod::{MacroColumnPlan, MacroLevel};
    let kind = WorldKind::VerticalBiomes;
    let net = std::sync::Arc::new(RiverNetwork::bake(kind, SEED, network_params_test()));
    let layer = net.clone().terrain_layer();
    assert_ne!(layer.id(), NETWORK_ID);
    let water = |x: i32, z: i32, hydro: &dyn HydroLayer| {
        let plan = column_plan_for(
            kind,
            x.div_euclid(SEC_I32),
            z.div_euclid(SEC_I32),
            SEED,
            Some(hydro),
        );
        let (lx, lz) = (x.rem_euclid(SEC_I32), z.rem_euclid(SEC_I32));
        let level = plan.water_at(lx, lz);
        assert!(plan.ground_at(lx, lz) < level);
        level
    };
    assert_eq!(water(-7073, 4056, &*net), 417);
    assert_eq!(water(-7073, 4057, &*net), 399);
    assert_eq!(water(-7073, 4056, &*layer), 399);
    assert_eq!(water(-7073, 4057, &*layer), 399);

    for level in [MacroLevel::Step2, MacroLevel::Step4] {
        let span = level.world_span();
        let mx = (-7073_i32).div_euclid(span);
        let mz = 4056_i32.div_euclid(span);
        let plan = |h: &dyn HydroLayer| {
            MacroColumnPlan::build_with(kind, mx, mz, level, SEED, Some(h)).unwrap()
        };
        let (before, after) = (plan(&*net), plan(&*layer));
        let mut checked = 0;
        for z in 0..SEC {
            for x in 0..SEC {
                if before.water_level(x, z) == 417 {
                    assert_eq!(after.water_level(x, z), 399, "{level:?} ({x}, {z})");
                    checked += 1;
                }
            }
        }
        assert!(checked > 0, "{level:?}");
    }
}

#[test]
#[ignore = "barrido de todas las orillas con la rejilla 1024 del juego"]
fn ag1_clasico_rejilla_del_juego_sin_muros_invertidos() {
    let kind = WorldKind::VerticalBiomes;
    let net = std::sync::Arc::new(RiverNetwork::bake(kind, SEED, NetworkParams::default()));
    let layer = net.clone().terrain_layer();
    let contacts = classify_terrain_contacts(kind, SEED, &net, &*layer);
    let walls: Vec<_> = contacts
        .iter()
        .filter(|c| c.class == NativeLakeContactClass::InvertedHangingWall)
        .collect();
    println!(
        "Clásico, {} contactos, {} invertidos",
        contacts.len(),
        walls.len()
    );
    assert!(!contacts.is_empty());
    assert!(walls.is_empty(), "{walls:?}");
}

fn wake_single_lake_wall(
    kind: WorldKind,
    seed: u32,
    net: &RiverNetwork,
    lake_pos: [i32; 3],
) -> (u32, bool, usize) {
    let [lx, ly, lz] = lake_pos;
    let mut terrain = GeneratedTerrain::new(kind, seed);
    terrain.load_patch_xz(lx, lx, lz, lz, 32, net);
    let mut sim = WaterSim::new();
    sim.touch(lx, ly, lz);
    let mut ticks = 0u32;
    while sim.is_active() && ticks < 240 {
        sim.advance(&terrain, 1);
        ticks += 1;
    }
    let mut changed_cells = 0usize;
    for &coord in sim.export_sections().keys() {
        if let Some(buf) = sim.layer(coord) {
            changed_cells += buf.iter().filter(|&&v| v != 0).count();
        }
    }
    (ticks, !sim.is_active(), changed_cells)
}

/// Revalidación reproducible de AG-1 sobre G4 (`NETWORK_ID = 6`) en Clásico y Paisaje.
///
/// No altera la generación (`NETWORK_ID = 6` permanece intacta por compatibilidad de guardados);
/// fija los conteos observados, separa salidas legítimas de lago (`LakeExitDrop`) de muros
/// colgantes invertidos (`InvertedHangingWall`) y comprueba también los lagos fluviales (`RiverLake`).
#[test]
#[ignore = "diagnóstico del estado de G4; fija defectos conocidos para comparar la corrección"]
fn t04_ag1_revalidacion_g4_clasico_y_paisaje() {
    assert_eq!(
        NETWORK_ID.value(),
        6,
        "esta revalidación fija el estado en G4"
    );

    for (label, kind, net, expected_inv, expected_flat, expected_worst_step) in [
        (
            "Clásico",
            WorldKind::VerticalBiomes,
            shared_network(),
            15usize,
            2usize,
            18i32,
        ),
        (
            "Paisaje",
            WorldKind::VerticalScenic,
            shared_scenic_network(),
            4usize,
            14usize,
            5i32,
        ),
    ] {
        // 1. Lagos fluviales de G4 (`RiverLake`): salida exacta a `lake.water_y`, entrada <= +2.
        let pts = net.live_points();
        for lake in net.lakes() {
            for pt in pts {
                let Some(ds_i) = pt.downstream else {
                    continue;
                };
                let ds = pts[ds_i as usize];
                let p_in = lake.contains(pt.x, pt.z);
                let d_in = lake.contains(ds.x, ds.z);
                if !p_in && d_in {
                    let delta = pt.water - lake.water_y;
                    assert!(
                        (0..=2).contains(&delta),
                        "{label}: entrada a RiverLake fuera de 0..=2: {delta}"
                    );
                } else if p_in && !d_in {
                    assert_eq!(
                        lake.water_y - ds.water,
                        0,
                        "{label}: salida de RiverLake debe partir exacta a H_lago"
                    );
                }
            }
        }

        // 2. Lagos nativos tocados por ríos: separación entre planos, salidas legítimas y muros AG-1.
        let contacts = classify_native_lake_contacts(kind, SEED, net);
        let inverted: Vec<&NativeLakeContact> = contacts
            .iter()
            .filter(|c| c.class == NativeLakeContactClass::InvertedHangingWall)
            .collect();
        let flat_count = contacts
            .iter()
            .filter(|c| c.class == NativeLakeContactClass::Flat)
            .count();
        let exit_count = contacts
            .iter()
            .filter(|c| c.class == NativeLakeContactClass::LakeExitDrop)
            .count();
        let worst = inverted
            .iter()
            .max_by_key(|c| c.step)
            .expect("en NETWORK_ID=6 existen contactos invertidos AG-1");

        println!(
            "AG-1 {label} (seed={SEED}, size=256): total={} flat={} exit_drop={} inverted={} worst=+{}(river={} lake={:?} riv={:?} riv_at_lake={:?})",
            contacts.len(),
            flat_count,
            exit_count,
            inverted.len(),
            worst.step,
            worst.river,
            worst.lake_pos,
            worst.riv_pos,
            worst.riv_at_lake_w
        );
        assert_eq!(inverted.len(), expected_inv);
        assert_eq!(flat_count, expected_flat);
        assert_eq!(exit_count, 0);
        assert_eq!(worst.step, expected_worst_step);
    }

    // 3. Testigos concretos en `seed=20261027`:
    //    - Clásico: rebaje `-5` típico (`river=1`) y punto ciego 1D vs disco 2D `+18` (`river=4`).
    let classic = shared_network();
    assert_eq!(classic.river_at(-4321, 6245).map(|s| s.water), Some(388));
    assert_eq!(classic.river_at(-7073, 4056).map(|s| s.water), Some(399));
    let (ticks_18, slept_18, cells_18) =
        wake_single_lake_wall(WorldKind::VerticalBiomes, SEED, classic, [-7073, 417, 4056]);
    println!("AG-1 despertar +18 Clásico: ticks={ticks_18} slept={slept_18} cells={cells_18}");
    assert!(slept_18);
    assert!(ticks_18 > ADR_CRITERION_3_MAX_TICKS);
    assert!(cells_18 > 500);

    //    - Paisaje: escalón invertido `+4` (`river=5`, tolerancia de entrada a lago) y salida
    //      legítima de lago en `seed=42` (`river=19`, `riv_at_lake == W_lake = 455`, NO AG-1).
    let scenic = shared_scenic_network();
    assert_eq!(scenic.river_at(-2145, -2280).map(|s| s.water), Some(410));
    let scenic_42 = RiverNetwork::bake(WorldKind::VerticalScenic, 42, network_params_test());
    assert_eq!(
        scenic_42.river_at(-988, -7721).map(|s| s.water),
        Some(455),
        "en la salida legítima de lago de seed=42 el cauce dentro del lago está a la cota del lago"
    );
    assert_eq!(
        scenic_42.river_at(-988, -7720).map(|s| s.water),
        Some(447),
        "la caída de 8 bloques ocurre fuera del lago (salida), no como muro invertido"
    );
}

/// Revalidación reproducible de AG-2 sobre G4 (`NETWORK_ID = 6`) en Clásico y Paisaje.
///
/// Comprueba que:
/// 1. La coordenada histórica `(-5055, 399, 2228)` quedó obsoleta en G4 (fondo marino, aire).
/// 2. La contención 3D real (con cuevas) sobre una muestra multi-río tiene 0 fugas externas y
///    0 orillas colgadas sobre hueco sin suelo.
/// 3. Las orillas abiertas llanas (`beyond_dh in -8..-1`, sin labio de escalón) reciben agua y
///    reposan en `< 40` ticks tanto en Clásico como en Paisaje.
#[test]
fn t05_ag2_revalidacion_g4_clasico_y_paisaje() {
    assert_eq!(NETWORK_ID.value(), 6);

    // 1. Coordenada histórica `(-5055, 399, 2228)` de v1: en G4 cae sobre océano profundo.
    for (label, kind, net) in [
        ("Clásico", WorldKind::VerticalBiomes, shared_network()),
        (
            "Paisaje",
            WorldKind::VerticalScenic,
            shared_scenic_network(),
        ),
    ] {
        assert!(
            net.river_at(-5055, 2228).is_none(),
            "{label}: la coordenada histórica ya no pertenece a ningún río en G4"
        );
        let mut terrain = GeneratedTerrain::new(kind, SEED);
        terrain.load_column(
            (-5055i32).div_euclid(SEC_I32),
            2228i32.div_euclid(SEC_I32),
            net,
        );
        assert_eq!(terrain.block(-5055, 399, 2228), AIR);
        assert_eq!(terrain.block(-5055, 398, 2228), AIR);
        assert!(
            surface_height(kind, -5055, 2228, SEED) < kind.sea_level(),
            "{label}: (-5055, 2228) está bajo el nivel del mar en G4"
        );
    }

    // 2. Contención 3D (con cuevas) y rotura de orillas abiertas en Clásico y Paisaje.
    for (label, kind, net) in [
        ("Clásico", WorldKind::VerticalBiomes, shared_network()),
        (
            "Paisaje",
            WorldKind::VerticalScenic,
            shared_scenic_network(),
        ),
    ] {
        let sea = kind.sea_level();
        let mut checked_cols = 0usize;
        let mut ext_air_leaks = 0usize;
        let mut sub_bed_leaks = 0usize;
        let mut bank_over_hollow = 0usize;
        let mut seen_rivers = BTreeSet::new();
        let mut terrain = GeneratedTerrain::new(kind, SEED);

        for pt in net.live_points() {
            if pt.is_outlet || pt.water <= sea || !seen_rivers.insert(pt.river) {
                continue;
            }
            let r = pt.half_width + 2;
            terrain.load_patch_xz(pt.x - r, pt.x + r, pt.z - r, pt.z + r, 2, net);
            for dx in -r..=r {
                for dz in -r..=r {
                    let (x, z) = (pt.x + dx, pt.z + dz);
                    let Some(sample) = net.river_at(x, z) else {
                        continue;
                    };
                    if sample.water <= sea {
                        continue;
                    }
                    let h = sample.water;
                    let top = terrain.block(x, h, z);
                    if top != WATER && top != ICE {
                        continue;
                    }
                    checked_cols += 1;
                    let below = terrain.block(x, sample.bed.min(h) - 1, z);
                    if below != WATER && below != ICE && !is_solid(below) {
                        sub_bed_leaks += 1;
                    }
                    for (ox, oz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                        let (nx, nz) = (x + ox, z + oz);
                        if net.river_at(nx, nz).is_some() {
                            continue;
                        }
                        let nb = terrain.block(nx, h, nz);
                        if nb == AIR {
                            ext_air_leaks += 1;
                        } else if is_solid(nb)
                            && nb != ICE
                            && terrain.block(nx, h + 1, nz) == AIR
                            && !is_solid(terrain.block(nx, h - 1, nz))
                        {
                            bank_over_hollow += 1;
                        }
                    }
                }
            }
            if seen_rivers.len() >= 12 {
                break;
            }
        }
        println!(
            "AG-2 contención 3D {label}: rivers={} checked_cols={} ext_air_leaks={} sub_bed_leaks={} bank_over_hollow={}",
            seen_rivers.len(),
            checked_cols,
            ext_air_leaks,
            sub_bed_leaks,
            bank_over_hollow
        );
        assert!(checked_cols > 100);
        assert_eq!(ext_air_leaks, 0);
        assert_eq!(sub_bed_leaks, 0);
        assert_eq!(bank_over_hollow, 0);

        let open_cases = find_bank_breaches_in(kind, SEED, net, 2, true);
        assert!(
            !open_cases.is_empty(),
            "{label}: debe haber orillas abiertas en tramo llano"
        );
        for case in &open_cases {
            let (ticks, slept, cells, falling, min_y, hit_border, below_bank) =
                simulate_bank_breach_in(kind, SEED, net, case.bank_pos);
            println!(
                "AG-2 orilla abierta {label} river={:>2} bank={:?} beyond_dh={:+} below_solid={} -> ticks={:>2} cells={:>3} falling={:>2} min_y={}",
                case.river,
                case.bank_pos,
                case.beyond_surface_y - case.water_h,
                is_solid(below_bank),
                ticks,
                cells,
                falling,
                min_y
            );
            assert!(slept);
            assert!(!hit_border);
            assert!(
                cells >= 1,
                "{label}: orilla abierta llana debe recibir agua al romperse"
            );
            assert!(
                ticks < ADR_CRITERION_3_MAX_TICKS,
                "{label}: orilla abierta del río {} tardó {ticks} ticks",
                case.river
            );
        }
    }
}

#[test]
#[ignore = "diagnóstico del estado de G4; fija defectos conocidos para comparar la corrección"]
fn t06_orillas_limite_con_desnivel_en_g4() {
    // `slope_mask` dirige el flujo a la caída interna contigua y la brecha lateral queda seca.
    for (label, kind, net, bank) in [
        (
            "Clásico",
            WorldKind::VerticalBiomes,
            shared_network(),
            [-6363, 414, 2808],
        ),
        (
            "Paisaje",
            WorldKind::VerticalScenic,
            shared_scenic_network(),
            [-2200, 437, -2227],
        ),
    ] {
        let (ticks, slept, cells, _, _, _, below) = simulate_bank_breach_in(kind, SEED, net, bank);
        println!(
            "AG-2 labio escalón {label} bank={bank:?} below_solid={} -> ticks={ticks} cells={cells}",
            is_solid(below)
        );
        assert!(slept);
        assert!(is_solid(below));
        assert_eq!(cells, 0);
        assert_eq!(ticks, 1);
    }

    // La brecha del río 12 recibe agua, pero la caída de 65 bloques supera los 40 ticks.
    let classic_42 = RiverNetwork::bake(WorldKind::VerticalBiomes, 42, network_params_test());
    let (ticks, slept, cells, falling, min_y, hit_border, below) = simulate_bank_breach_in(
        WorldKind::VerticalBiomes,
        42,
        &classic_42,
        [5943, 524, 1418],
    );
    println!(
        "AG-2 acantilado 65b Clásico seed=42 bank=[5943, 524, 1418] below_solid={} -> ticks={ticks} cells={cells} falling={falling} min_y={min_y}",
        is_solid(below)
    );
    assert!(slept);
    assert!(!hit_border);
    assert!(is_solid(below));
    assert!(cells > 100);
    assert_eq!(min_y, 459);
    assert!(ticks >= ADR_CRITERION_3_MAX_TICKS);
}

#[test]
fn ag2_clasico_brecha_lateral_y_acantilado_con_presupuesto_del_juego() {
    use vx_core::water::FRAME_STEP_CAP;

    let kind = WorldKind::VerticalBiomes;
    for (seed, bank) in [(SEED, [-6363, 414, 2808]), (42, [5943, 524, 1418])] {
        let layer = std::sync::Arc::new(RiverNetwork::bake(kind, seed, network_params_test()))
            .terrain_layer();
        let [x, y, z] = bank;
        let run = |reverse| {
            let mut terrain = GeneratedTerrain::new(kind, seed);
            if reverse {
                terrain.load_patch_xz_reverse(x, x, z, z, 32, &*layer);
            } else {
                terrain.load_patch_xz(x, x, z, z, 32, &*layer);
            }
            assert!(is_solid(terrain.block(x, y, z)));
            terrain.set_block(x, y, z, AIR);
            let mut sim = WaterSim::with_cap(FRAME_STEP_CAP);
            sim.terrain_changed(&terrain, x, y, z);
            while sim.is_active() && sim.ticks() < 100 {
                sim.advance_with_banks_in(&terrain, 1, |_| true, Some(&|cell| cell == bank));
                assert!(sim.stats().evaluated as usize <= FRAME_STEP_CAP);
                assert_ne!(sim.cell(&terrain, x, y, z), 0, "brecha seca en {bank:?}");
            }
            println!("{bank:?} en {} ticks", sim.ticks());
            assert!(!sim.is_active());
            assert!(sim.ticks() < u64::from(ADR_CRITERION_3_MAX_TICKS));
            let result = (sim.ticks(), sim.hash());
            terrain.set_block(x, y, z, STONE);
            sim.terrain_changed(&terrain, x, y, z);
            assert_eq!(sim.cell(&terrain, x, y, z), 0);
            result
        };
        assert_eq!(run(false), run(true));
    }
}
