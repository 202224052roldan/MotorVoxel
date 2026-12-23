//! Pruebas de integración para [`RiverNetwork`] en mundo real (`VerticalBiomes`, semilla
//! `20261027`) y relieves sintéticos (F9-ríos, entrega 2).
//!
//! Para mantener tiempos ágiles en perfil `debug`, las pruebas sobre el mundo real usan una rejilla
//! reducida (`cell = 64`, `size = 256`, región centrada de `16 384 × 16 384` bloques) horneada una
//! sola vez y compartida mediante `OnceLock`.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

use vx_core::gen::biomes::ColumnPlan;
use vx_core::gen::hydro::grid::{GridParams, HydroGrid};
use vx_core::gen::hydro::network::{
    NetworkParams, RiverNetwork, RiverPoint, BANK_WIDTH, FP_SCALE, MAX_INCISION, NETWORK_ID,
    RIVER_THRESHOLD,
};
use vx_core::gen::hydro::{ChannelStub, HydroColumn, HydroLayer};
use vx_core::gen::{self, WorldKind};
use vx_core::{material_id, BlockId, Section, AIR, ICE, SEC, WATER};

const SEED: u32 = 20261027;
const TEST_GRID: GridParams = GridParams {
    cell: 64,
    size: 256,
};

static SHARED_NET: OnceLock<RiverNetwork> = OnceLock::new();

fn real_net() -> &'static RiverNetwork {
    SHARED_NET.get_or_init(|| {
        RiverNetwork::bake(
            WorldKind::VerticalBiomes,
            SEED,
            NetworkParams {
                grid: TEST_GRID,
                threshold: RIVER_THRESHOLD,
                ..NetworkParams::default()
            },
        )
    })
}

fn hash_section(section: &Section) -> u64 {
    let mut h: u64 = 0xCBF2_9CE4_8422_2325;
    for y in 0..SEC {
        for z in 0..SEC {
            for x in 0..SEC {
                h ^= u64::from(section.get(x, y, z));
                h = h.wrapping_mul(0x0000_0100_0000_01B3);
            }
        }
    }
    h
}

fn hash_column(column: &[Section]) -> u64 {
    let mut h: u64 = 0xCBF2_9CE4_8422_2325;
    for section in column {
        h ^= hash_section(section);
        h = h.wrapping_mul(0x0000_0100_0000_01B3);
    }
    h
}

fn block_at(column: &[Section], kind: WorldKind, lx: i32, y: i32, lz: i32) -> BlockId {
    let index = y.div_euclid(SEC as i32) - kind.sy_min();
    match usize::try_from(index) {
        Ok(idx) if idx < column.len() => {
            column[idx].get(lx as usize, y.rem_euclid(SEC as i32) as usize, lz as usize)
        }
        _ => AIR,
    }
}

fn get_block(cols: &BTreeMap<(i32, i32), Vec<Section>>, x: i32, y: i32, z: i32) -> BlockId {
    let sx = x.div_euclid(SEC as i32);
    let sz = z.div_euclid(SEC as i32);
    let lx = x.rem_euclid(SEC as i32);
    let lz = z.rem_euclid(SEC as i32);
    match cols.get(&(sx, sz)) {
        Some(col) => block_at(col, WorldKind::VerticalBiomes, lx, y, lz),
        None => AIR,
    }
}

/// Traza todas las columnas de bloque entre `a` y `b` mediante interpolación supercover entera.
fn step_columns_between(ax: i32, az: i32, bx: i32, bz: i32) -> Vec<(i32, i32)> {
    let dx = (bx - ax).abs();
    let dz = (bz - az).abs();
    let sx = (bx - ax).signum();
    let sz = (bz - az).signum();
    let mut x = ax;
    let mut z = az;
    let mut out = vec![(x, z)];
    if dx == 0 && dz == 0 {
        return out;
    }
    let steps = dx.max(dz);
    let mut err_x = 0;
    let mut err_z = 0;
    for _ in 0..steps {
        err_x += dx;
        err_z += dz;
        if 2 * err_x >= steps {
            x += sx;
            err_x -= steps;
        }
        if 2 * err_z >= steps {
            z += sz;
            err_z -= steps;
        }
        out.push((x, z));
    }
    out
}

/// Selecciona de forma determinista una cadena completa de puntos que forme el río vivo más largo.
fn longest_live_path(net: &RiverNetwork) -> (Vec<usize>, u64) {
    let pts = net.live_points();
    let n = pts.len();
    assert!(n > 0, "la red real debe tener puntos vivos");
    let mut in_deg = vec![0usize; n];
    for pt in pts {
        if let Some(d) = pt.downstream {
            in_deg[d as usize] += 1;
        }
    }
    // Buscamos la cabecera (in_deg == 0) cuyo recorrido hasta OUTLET maximice el arco en fp.
    let mut best_chain = Vec::new();
    let mut best_len_fp = 0u64;
    for (head, &deg) in in_deg.iter().enumerate() {
        if deg != 0 {
            continue;
        }
        let mut chain = Vec::new();
        let mut len_fp = 0u64;
        let mut cur = head;
        loop {
            chain.push(cur);
            let Some(nxt) = net.downstream_point(cur) else {
                break;
            };
            let dx = i64::from(pts[nxt].x_fp - pts[cur].x_fp);
            let dz = i64::from(pts[nxt].z_fp - pts[cur].z_fp);
            let step2 = (dx * dx + dz * dz) as u64;
            len_fp += step2.isqrt();
            cur = nxt;
        }
        if len_fp > best_len_fp {
            best_len_fp = len_fp;
            best_chain = chain;
        }
    }
    (best_chain, best_len_fp / FP_SCALE as u64)
}

/// El eje puede pasar por una huella seca o continuar en agua marina nativa.
fn native_sea_or_island(net: &RiverNetwork, x: i32, z: i32, water: i32) -> bool {
    (water == net.grid().sea_level()
        && gen::surface_height(net.world_kind(), x, z, net.seed()) < water)
        || net.islands().iter().any(|island| island.contains(x, z))
}

#[test]
fn t01_h_monotona_en_toda_la_red_y_en_confluencias() {
    let net = real_net();
    let pts = net.live_points();
    let st = net.stats();
    assert!(
        st.live_rivers > 10,
        "se esperaban varios ríos vivos: {st:?}"
    );
    let sea = net.grid().sea_level();

    for (idx, pt) in pts.iter().enumerate() {
        assert!(
            pt.water >= sea,
            "H bajo sea_level en punto {idx}: {} < {sea}",
            pt.water
        );
        if let Some(down) = net.downstream_point(idx) {
            let nxt = &pts[down];
            assert!(
                pt.water >= nxt.water,
                "H subió aguas abajo en punto {idx}->{down} (río {}->{}): {} < {}",
                pt.river,
                nxt.river,
                pt.water,
                nxt.water
            );
            let secondary_width = net
                .forks()
                .iter()
                .find(|fork| fork.split as usize == idx)
                .map_or(0, |fork| pts[fork.secondary as usize].half_width);
            assert!(
                nxt.half_width + secondary_width >= pt.half_width,
                "semiancho disminuyó aguas abajo: {} -> {} + {secondary_width}",
                pt.half_width,
                nxt.half_width
            );
        }
    }
}

#[test]
fn t02_todos_los_rios_vivos_llegan_a_outlet() {
    let net = real_net();
    let st = net.stats();
    assert!(st.live_rivers > 0);
    assert_eq!(
        st.rivers_to_outlet, st.live_rivers,
        "todos los ríos vivos deben alcanzar un OUTLET ({} vs {})",
        st.rivers_to_outlet, st.live_rivers
    );
    assert!(
        st.live_rivers
            + net
                .forks()
                .iter()
                .filter(|fork| fork.rejoin.is_none())
                .count()
            >= st.outlets_reached,
        "cada OUTLET alcanzado requiere al menos un río vivo: live_rivers={}, outlets={}",
        st.live_rivers,
        st.outlets_reached
    );
    let pts = net.live_points();
    let grid = net.grid();
    let sea = grid.sea_level();
    let mut visited = vec![0u32; pts.len()];

    for start in 0..pts.len() {
        let mut cur = start;
        let mut steps = 0usize;
        loop {
            assert!(steps <= pts.len(), "ciclo detectado desde punto {start}");
            if visited[cur] == 1 {
                break;
            }
            if let Some(nxt) = net.downstream_point(cur) {
                cur = nxt;
                steps += 1;
            } else {
                let end = &pts[cur];
                assert!(
                    end.is_outlet,
                    "río vivo termina en punto {cur} que no es OUTLET (river={})",
                    end.river
                );
                let cell = grid
                    .cell_of(end.x, end.z)
                    .expect("el punto OUTLET debe caer dentro de la rejilla");
                if grid.is_sea(cell[0], cell[1]) {
                    assert_eq!(
                        end.water, sea,
                        "outlet marino ({}, {}) no acaba a nivel del mar: {} != {sea}",
                        end.x, end.z, end.water
                    );
                }
                break;
            }
        }
        // Marcamos la cadena para acelerar el resto del recorrido.
        let mut mark = start;
        while visited[mark] == 0 {
            visited[mark] = 1;
            match net.downstream_point(mark) {
                Some(nxt) => mark = nxt,
                None => break,
            }
        }
    }
}

#[test]
fn t03_continuidad_eje_y_confluencias_sin_huecos() {
    let net = real_net();
    let pts = net.live_points();
    assert!(!pts.is_empty());

    for (idx, a) in pts.iter().enumerate() {
        let Some(down) = net.downstream_point(idx) else {
            continue;
        };
        let b = &pts[down];
        let dx_fp = i64::from(b.x_fp - a.x_fp);
        let dz_fp = i64::from(b.z_fp - a.z_fp);
        let max_step_fp = i64::from((a.half_width + b.half_width) * FP_SCALE);
        assert!(
            dx_fp * dx_fp + dz_fp * dz_fp <= max_step_fp * max_step_fp,
            "salto entre puntos consecutivos {idx}->{down}: ({},{}) -> ({},{})",
            a.x,
            a.z,
            b.x,
            b.z
        );
        // Cada columna de bloque intermedia entre `a` y `b` (incluidas las confluencias)
        // debe pertenecer al cauce tallado.
        for (cx, cz) in step_columns_between(a.x, a.z, b.x, b.z) {
            assert!(
                net.river_at(cx, cz).is_some() || native_sea_or_island(net, cx, cz, b.water),
                "hueco en cauce entre ({},{}) y ({},{}) en columna ({cx},{cz}) (río {}->{})",
                a.x,
                a.z,
                b.x,
                b.z,
                a.river,
                b.river
            );
        }
    }
}

#[test]
fn t04_sin_costuras_funcion_pura_y_bordes_de_seccion() {
    let net = real_net();
    let pts = net.live_points();

    // Buscamos de forma determinista una pareja de columnas a ambos lados de un borde `sx`
    // ambas pertenecientes a algún río vivo (y no sumergidas bajo un lago previo del terreno).
    let mut border_pair: Option<(i32, i32)> = None;
    for pt in pts {
        if pt.is_outlet {
            continue;
        }
        let bx = ((pt.x + SEC as i32 / 2).div_euclid(SEC as i32)) * SEC as i32;
        if (pt.x - bx).abs() <= pt.half_width + 1 {
            if let (Some(sl), Some(sr)) = (net.river_at(bx - 1, pt.z), net.river_at(bx, pt.z)) {
                let sz = pt.z.div_euclid(SEC as i32);
                let lz = pt.z.rem_euclid(SEC as i32);
                let dry_l = ColumnPlan::build((bx - 1).div_euclid(SEC as i32), sz, SEED);
                let dry_r = ColumnPlan::build(bx.div_euclid(SEC as i32), sz, SEED);
                if dry_l.water_at((bx - 1).rem_euclid(SEC as i32), lz) <= sl.water
                    && dry_r.water_at(bx.rem_euclid(SEC as i32), lz) <= sr.water
                {
                    border_pair = Some((bx, pt.z));
                    break;
                }
            }
        }
    }
    let (bx, bz) = border_pair.expect("debe existir al menos un cruce de borde de sección");

    // 1) Consulta pura en distinto orden e hilos concurrentes.
    let left_ref = net.river_at(bx - 1, bz);
    let right_ref = net.river_at(bx, bz);
    let bank_ref = net.bank_at(bx, bz + 10);
    std::thread::scope(|s| {
        for _ in 0..4 {
            s.spawn(|| {
                assert_eq!(net.river_at(bx, bz), right_ref);
                assert_eq!(net.river_at(bx - 1, bz), left_ref);
                assert_eq!(net.bank_at(bx, bz + 10), bank_ref);
            });
        }
    });

    // 2) Generación de dos columnas vecinas cruzando ese borde.
    let sx_l = (bx - 1).div_euclid(SEC as i32);
    let sx_r = bx.div_euclid(SEC as i32);
    let sz = bz.div_euclid(SEC as i32);
    let col_l = gen::generate_column_with(WorldKind::VerticalBiomes, sx_l, sz, SEED, Some(net));
    let col_r = gen::generate_column_with(WorldKind::VerticalBiomes, sx_r, sz, SEED, Some(net));
    let lz = bz.rem_euclid(SEC as i32);

    let s_l = net.river_at(bx - 1, bz).expect("izquierda del borde");
    let s_r = net.river_at(bx, bz).expect("derecha del borde");
    let ml = material_id(block_at(
        &col_l,
        WorldKind::VerticalBiomes,
        (bx - 1).rem_euclid(SEC as i32),
        s_l.water,
        lz,
    ));
    let mr = material_id(block_at(
        &col_r,
        WorldKind::VerticalBiomes,
        bx.rem_euclid(SEC as i32),
        s_r.water,
        lz,
    ));
    assert!(
        ml == WATER || ml == ICE,
        "sin agua a izquierda del borde: {ml}"
    );
    assert!(
        mr == WATER || mr == ICE,
        "sin agua a derecha del borde: {mr}"
    );

    let above_l = material_id(block_at(
        &col_l,
        WorldKind::VerticalBiomes,
        (bx - 1).rem_euclid(SEC as i32),
        s_l.water + 1,
        lz,
    ));
    let above_r = material_id(block_at(
        &col_r,
        WorldKind::VerticalBiomes,
        bx.rem_euclid(SEC as i32),
        s_r.water + 1,
        lz,
    ));
    assert_ne!(above_l, WATER);
    assert_ne!(above_r, WATER);
}

/// Envoltorio de prueba idéntico a [`RiverNetwork`] pero sin `levee_at` (solo para medir
/// cuántas columnas de orilla y bloques totales levanta el caballón).
struct NoLeveeLayer<'a>(&'a RiverNetwork);

impl HydroLayer for NoLeveeLayer<'_> {
    fn id(&self) -> vx_core::gen::hydro::HydroId {
        self.0.id()
    }

    fn river_at(&self, x: i32, z: i32) -> Option<vx_core::gen::hydro::RiverSample> {
        self.0.river_at(x, z)
    }

    fn bank_at(&self, x: i32, z: i32) -> Option<i32> {
        self.0.bank_at(x, z)
    }
}

struct SelectedRiver {
    label: &'static str,
    chain: Vec<usize>,
    arc_blocks: u64,
}

/// Selecciona de forma determinista al menos 3 ríos vivos diversos: el más largo, un tramo
/// reiniciado tras corte por incisión/lago en otra región, un río que atraviesa un lago de
/// cuenca elevado y otro de un cuadrante distinto si hiciera falta.
fn select_diverse_live_paths(net: &RiverNetwork) -> Vec<SelectedRiver> {
    let pts = net.live_points();
    let grid = net.grid();
    let gp = grid.params();
    let thr = net.params().threshold;
    let sea = grid.sea_level();
    let n = pts.len();
    assert!(n > 0, "la red real debe tener puntos vivos");

    let mut in_deg = vec![0usize; n];
    for pt in pts {
        if let Some(d) = pt.downstream {
            in_deg[d as usize] += 1;
        }
    }

    let mut has_river_parent = vec![false; gp.size * gp.size];
    for cz in 0..gp.size {
        for cx in 0..gp.size {
            if grid.accumulation(cx, cz) >= thr {
                if let Some([nx, nz]) = grid.downstream(cx, cz) {
                    has_river_parent[nz * gp.size + nx] = true;
                }
            }
        }
    }

    struct LeafInfo {
        chain: Vec<usize>,
        arc_blocks: u64,
        river_id: u32,
        quad: usize,
        restarted: bool,
    }

    let mut leaves: Vec<LeafInfo> = Vec::new();
    for (head, &deg) in in_deg.iter().enumerate() {
        if deg != 0 {
            continue;
        }
        let mut chain = Vec::new();
        let mut len_fp = 0u64;
        let mut cur = head;
        loop {
            chain.push(cur);
            let Some(nxt) = net.downstream_point(cur) else {
                break;
            };
            let dx = i64::from(pts[nxt].x_fp - pts[cur].x_fp);
            let dz = i64::from(pts[nxt].z_fp - pts[cur].z_fp);
            len_fp += ((dx * dx + dz * dz) as u64).isqrt();
            cur = nxt;
        }
        let hpt = &pts[head];
        let restarted = grid
            .cell_of(hpt.x, hpt.z)
            .is_some_and(|[cx, cz]| has_river_parent[cz * gp.size + cx]);
        let quad = (usize::from(hpt.x >= 0) << 1) | usize::from(hpt.z >= 0);
        leaves.push(LeafInfo {
            chain,
            arc_blocks: len_fp / FP_SCALE as u64,
            river_id: hpt.river,
            quad,
            restarted,
        });
    }
    leaves.sort_unstable_by_key(|a| std::cmp::Reverse(a.arc_blocks));

    let mut chosen: Vec<SelectedRiver> = Vec::new();
    let mut used_rivers: BTreeSet<u32> = BTreeSet::new();
    let mut used_quads: BTreeSet<usize> = BTreeSet::new();

    // 1) El río vivo más largo.
    if let Some(first) = leaves.first() {
        used_rivers.insert(first.river_id);
        used_quads.insert(first.quad);
        chosen.push(SelectedRiver {
            label: "mas_largo",
            chain: first.chain.clone(),
            arc_blocks: first.arc_blocks,
        });
    }

    // 2) Un río vivo reiniciado tras corte por incisión/lago en otro cuadrante/río (preferimos
    // un tramo mediano `80..=260` bl para mantener ágil la generación en perfil `debug`).
    let restart_cand = leaves
        .iter()
        .rev()
        .find(|l| {
            l.restarted
                && (80..=260).contains(&l.arc_blocks)
                && !used_rivers.contains(&l.river_id)
                && !used_quads.contains(&l.quad)
        })
        .or_else(|| {
            leaves
                .iter()
                .rev()
                .find(|l| l.restarted && l.arc_blocks >= 50 && !used_rivers.contains(&l.river_id))
        })
        .expect("debe existir algún río vivo reiniciado tras un corte");
    used_rivers.insert(restart_cand.river_id);
    used_quads.insert(restart_cand.quad);
    chosen.push(SelectedRiver {
        label: "reinicio_corte",
        chain: restart_cand.chain.clone(),
        arc_blocks: restart_cand.arc_blocks,
    });

    // 3) Un río mediano que toque una cubeta de lago elevado sobre el nivel del mar.
    let mut plan_cache: BTreeMap<(i32, i32), ColumnPlan> = BTreeMap::new();
    let mut lake_cand: Option<&LeafInfo> = None;
    for l in leaves.iter().rev() {
        if !(60..=300).contains(&l.arc_blocks) || used_rivers.contains(&l.river_id) {
            continue;
        }
        let mut touches = false;
        for &pt_idx in l.chain.iter().step_by(6) {
            let p = &pts[pt_idx];
            if p.water <= sea + 5 {
                continue;
            }
            let sx = p.x.div_euclid(SEC as i32);
            let sz = p.z.div_euclid(SEC as i32);
            let lx = p.x.rem_euclid(SEC as i32);
            let lz = p.z.rem_euclid(SEC as i32);
            let plan = plan_cache
                .entry((sx, sz))
                .or_insert_with(|| ColumnPlan::build(sx, sz, SEED));
            let natural_g = plan.ground_at(lx, lz);
            let surf_h = gen::surface_height(WorldKind::VerticalBiomes, p.x, p.z, SEED);
            if natural_g + 2 < surf_h {
                touches = true;
                break;
            }
        }
        if touches && (!used_quads.contains(&l.quad) || lake_cand.is_none()) {
            lake_cand = Some(l);
            if !used_quads.contains(&l.quad) {
                break;
            }
        }
    }
    if let Some(lk) = lake_cand {
        used_rivers.insert(lk.river_id);
        used_quads.insert(lk.quad);
        chosen.push(SelectedRiver {
            label: "lago_cuenca",
            chain: lk.chain.clone(),
            arc_blocks: lk.arc_blocks,
        });
    }

    // 4) Si aún faltan ríos (< 3), añadimos un tramo mediano de otro cuadrante distinto.
    if chosen.len() < 3 {
        if let Some(extra) = leaves.iter().rev().find(|l| {
            l.arc_blocks >= 80
                && !used_rivers.contains(&l.river_id)
                && !used_quads.contains(&l.quad)
        }) {
            used_rivers.insert(extra.river_id);
            used_quads.insert(extra.quad);
            chosen.push(SelectedRiver {
                label: "otra_region",
                chain: extra.chain.clone(),
                arc_blocks: extra.arc_blocks,
            });
        }
    }

    assert!(
        chosen.len() >= 3,
        "se esperaban al menos 3 ríos diversos, obtenidos {}",
        chosen.len()
    );
    chosen
}

#[test]
fn t05_y_t06_rio_largo_contencion_y_fondo_solido() {
    let net = real_net();
    let pts = net.live_points();
    let selected = select_diverse_live_paths(net);
    let (ref_long_chain, longest_blocks) = longest_live_path(net);
    assert!(
        longest_blocks >= 300,
        "el río vivo más largo mide solo {longest_blocks} bloques (< 300)"
    );
    assert_eq!(selected[0].chain, ref_long_chain);

    // Recolectamos todas las columnas de río (`river_at`) de todos los ríos elegidos y todas las
    // secciones necesarias (incluidas vecinas de 1 paso) en orden determinista.
    let mut river_cols: BTreeSet<(i32, i32)> = BTreeSet::new();
    let mut sections_needed: BTreeSet<(i32, i32)> = BTreeSet::new();

    for sel in &selected {
        println!(
            "[seleccion] {} -> longitud={} bl, puntos={}, rio={}",
            sel.label,
            sel.arc_blocks,
            sel.chain.len(),
            pts[sel.chain[0]].river
        );
        for &pt_idx in &sel.chain {
            let p: &RiverPoint = &pts[pt_idx];
            let r = p.half_width + 2;
            for dz in -r..=r {
                for dx in -r..=r {
                    let (x, z) = (p.x + dx, p.z + dz);
                    if net.river_at(x, z).is_some() {
                        river_cols.insert((x, z));
                        for &(ox, oz) in &[(0, 0), (1, 0), (-1, 0), (0, 1), (0, -1)] {
                            sections_needed.insert((
                                (x + ox).div_euclid(SEC as i32),
                                (z + oz).div_euclid(SEC as i32),
                            ));
                        }
                    }
                }
            }
        }
    }

    let mut generated: BTreeMap<(i32, i32), Vec<Section>> = BTreeMap::new();
    for &(sx, sz) in &sections_needed {
        generated.insert(
            (sx, sz),
            gen::generate_column_with(WorldKind::VerticalBiomes, sx, sz, SEED, Some(net)),
        );
    }

    // TEST 5: En cada punto del eje de los ríos elegidos hay agua contigua desde el fondo sólido hasta H.
    for sel in &selected {
        for &pt_idx in &sel.chain {
            let p = &pts[pt_idx];
            let Some(sample) = net.river_at(p.x, p.z) else {
                assert!(
                    native_sea_or_island(net, p.x, p.z, p.water),
                    "punto del eje sin cauce en ({},{}) H={}",
                    p.x,
                    p.z,
                    p.water
                );
                continue;
            };
            let sx = p.x.div_euclid(SEC as i32);
            let sz = p.z.div_euclid(SEC as i32);
            let lx = p.x.rem_euclid(SEC as i32);
            let lz = p.z.rem_euclid(SEC as i32);
            let col = &generated[&(sx, sz)];

            let mut y = sample.water;
            while y >= WorldKind::VerticalBiomes.min_y() {
                let mat = material_id(block_at(col, WorldKind::VerticalBiomes, lx, y, lz));
                if mat != WATER && mat != ICE {
                    assert!(
                        mat != AIR,
                        "agua sobre aire en {} ({},{},y={y}) con H={}",
                        sel.label,
                        p.x,
                        p.z,
                        sample.water
                    );
                    assert!(
                        y <= sample.bed,
                        "el fondo sólido ({y}) invade por encima de bed={} en ({},{})",
                        sample.bed,
                        p.x,
                        p.z
                    );
                    break;
                }
                y -= 1;
            }
            let top_mat = material_id(block_at(
                col,
                WorldKind::VerticalBiomes,
                lx,
                sample.water,
                lz,
            ));
            assert!(
                top_mat == WATER || top_mat == ICE,
                "falta agua/hielo en la lámina H={} en {} ({},{}), material={top_mat}",
                sample.water,
                sel.label,
                p.x,
                p.z
            );
        }
    }

    // TEST 6: Contención en las columnas generadas y sus vecinas + conteo de columnas levantadas
    // por el caballón (`levee_at`).
    let mut bank_leaks = 0usize;
    let mut bank_leak_examples = Vec::new();
    let mut sub_bed_leaks = 0usize;
    let mut sub_bed_examples = Vec::new();
    let mut bank_ground_drops = 0usize;
    let mut bank_cave_leaks = 0usize;
    let mut levee_adj_cols: BTreeSet<(i32, i32)> = BTreeSet::new();

    for &(x, z) in &river_cols {
        let Some(sample) = net.river_at(x, z) else {
            continue;
        };
        for &(ox, oz) in &[(1i32, 0i32), (-1, 0), (0, 1), (0, -1)] {
            let (nx, nz) = (x + ox, z + oz);
            if net.levee_at(nx, nz).is_some() {
                levee_adj_cols.insert((nx, nz));
            }
        }
        let mut y = sample.water;
        while y > sample.bed {
            let m = material_id(get_block(&generated, x, y, z));
            if m != WATER && m != ICE {
                y -= 1;
                continue;
            }
            for &(ox, oz) in &[(1i32, 0i32), (-1, 0), (0, 1), (0, -1)] {
                let (nx, nz) = (x + ox, z + oz);
                let nm = material_id(get_block(&generated, nx, y, nz));
                if nm != AIR {
                    continue;
                }
                if let Some(ns) = net.river_at(nx, nz) {
                    if y <= ns.water {
                        sub_bed_leaks += 1;
                        if sub_bed_examples.len() < 12 {
                            sub_bed_examples.push((x, y, z, nx, nz, sample.water, ns.water));
                        }
                    }
                } else {
                    let has_roof = (y + 1..=sample.water + 16)
                        .any(|yy| material_id(get_block(&generated, nx, yy, nz)) != AIR);
                    if has_roof {
                        bank_cave_leaks += 1;
                    } else {
                        bank_ground_drops += 1;
                    }
                    bank_leaks += 1;
                    if bank_leak_examples.len() < 12 {
                        bank_leak_examples.push((x, y, z, nx, nz, sample.water));
                    }
                }
            }
            y -= 1;
        }
    }

    // Medimos exactamente cuántas columnas de orilla adyacentes fueron subidas por `levee_at` y cuántos
    // bloques totales levantó comparando contra el mismo `ColumnPlan` sin `levee_at`.
    let no_levee = NoLeveeLayer(net);
    let mut levee_sections: BTreeMap<(i32, i32), (ColumnPlan, ColumnPlan)> = BTreeMap::new();
    let mut levee_lifted_cols = 0usize;
    let mut levee_lifted_blocks = 0i64;
    let mut levee_submerged_cols = 0usize;
    for &(lx_w, lz_w) in &levee_adj_cols {
        let sx = lx_w.div_euclid(SEC as i32);
        let sz = lz_w.div_euclid(SEC as i32);
        let entry = levee_sections.entry((sx, sz)).or_insert_with(|| {
            (
                ColumnPlan::build_with(sx, sz, SEED, Some(&no_levee)),
                ColumnPlan::build_with(sx, sz, SEED, Some(net)),
            )
        });
        let lx = lx_w.rem_euclid(SEC as i32);
        let lz = lz_w.rem_euclid(SEC as i32);
        let g_no = entry.0.ground_at(lx, lz);
        let g_with = entry.1.ground_at(lx, lz);
        // Una columna ya sumergida a la cota del río o más (mar o lago en la desembocadura) no
        // necesita caballón: subirla dejaría una fila de piedra dentro del agua.
        let w_no = entry.0.water_at(lx, lz);
        let levee = net.levee_at(lx_w, lz_w).unwrap_or(i32::MIN);
        if g_no < w_no && w_no >= levee {
            levee_submerged_cols += 1;
            assert_eq!(
                g_with, g_no,
                "el caballón subió una columna sumergida en ({lx_w},{lz_w}): suelo {g_no} -> {g_with}, agua {w_no}, caballón {levee}"
            );
        }
        if g_with > g_no {
            levee_lifted_cols += 1;
            levee_lifted_blocks += i64::from(g_with - g_no);
        }
    }
    let lift_pct = if levee_adj_cols.is_empty() {
        0.0
    } else {
        100.0 * levee_lifted_cols as f64 / levee_adj_cols.len() as f64
    };

    println!(
        "[contencion] rios={}, rio_mas_largo={} bl, columnas_cauce={}, fugas_orilla={} (suelo_bajo={}, cuevas={}), fugas_cauce_aire={}",
        selected.len(),
        longest_blocks,
        river_cols.len(),
        bank_leaks,
        bank_ground_drops,
        bank_cave_leaks,
        sub_bed_leaks
    );
    println!(
        "[caballon] orillas_adyacentes={}, sumergidas_sin_subir={}, subidas={}, bloques_totales={}, pct={:.2}%",
        levee_adj_cols.len(),
        levee_submerged_cols,
        levee_lifted_cols,
        levee_lifted_blocks,
        lift_pct
    );
    assert_eq!(
        bank_leaks + sub_bed_leaks,
        0,
        "fugas detectadas: orilla={bank_leaks} {:?}, cauce={sub_bed_leaks} {:?}",
        bank_leak_examples,
        sub_bed_examples
    );
    assert!(
        lift_pct <= 5.0,
        "el caballón subió demasiadas orillas ({lift_pct:.2}% > 5%); revisar calibración de local(p)"
    );
    // `NETWORK_ID = 4`: el talud bi-tramo y el tope de 60 no deben convertir los ríos en acueductos.
    assert!(
        lift_pct < 1.0,
        "el caballón subió {lift_pct:.2}% de las orillas (>= 1 %)"
    );
}

#[test]
fn t07_tope_de_incision_en_mundo_real_y_sintetico() {
    let net = real_net();
    let st = net.stats();
    assert!(
        st.incision_cuts > 0,
        "la red real debe registrar cortes por incisión/lago: {st:?}"
    );
    // Comprobación estricta en TODOS los puntos vivos: `surface_height(eje) - H <= MAX_INCISION`.
    let mut violations = 0usize;
    let mut max_seen = i32::MIN;
    for pt in net.live_points() {
        let surf = gen::surface_height(WorldKind::VerticalBiomes, pt.x, pt.z, SEED);
        let inc = surf - pt.water;
        max_seen = max_seen.max(inc);
        if inc > MAX_INCISION {
            violations += 1;
        }
    }
    println!(
        "[incision real] max surface_height(eje)-H = {max_seen}, cortes={}",
        st.incision_cuts
    );
    assert_eq!(
        violations, 0,
        "incisión excesiva en {violations} puntos vivos"
    );

    // Relieve sintético con una hoya profunda invisible para la rejilla gruesa.
    let size = 12usize;
    let cell = 32i32;
    let gp = GridParams { cell, size };
    let mut h = vec![0i32; size * size];
    for cz in 0..size {
        let ridge = (cz as i32 - 6).abs();
        for cx in 0..size {
            h[cz * size + cx] = if cx == 0 {
                0
            } else {
                90 + (cx as i32) * 3 + ridge * 4
            };
        }
    }
    let grid = HydroGrid::from_heights(h, gp, 5);
    let params = NetworkParams {
        grid: gp,
        threshold: 10,
        ..NetworkParams::default()
    };
    let half = (size as i32 * cell) / 2;
    let pit_dem = |x: i32, _z: i32| -> i32 {
        if x < -half + cell {
            0
        } else if x > -half + 2 * cell && x < -half + 4 * cell {
            30
        } else {
            92 + ((x + half) / cell) * 3
        }
    };
    let synth = RiverNetwork::bake_with_height_fn(
        grid,
        123,
        params,
        WorldKind::VerticalBiomes,
        1,
        &pit_dem,
    );
    assert!(
        synth.stats().incision_cuts > 0,
        "hoya profunda sintética debió cortar el río"
    );
    for pt in synth.live_points() {
        let s = pit_dem(pt.x, pt.z);
        assert!(
            s - pt.water <= MAX_INCISION,
            "punto sintético supera MAX_INCISION: s={s}, H={}",
            pt.water
        );
    }
}

#[test]
fn t08_orillas_fuera_de_cauce_hasta_bank_width_y_generadas() {
    let net = real_net();
    let pts = net.live_points();
    // Elegimos varios puntos vivos repartidos y verificamos bank_at dentro, en 1..=BANK_WIDTH,
    // y más allá de BANK_WIDTH + hw.
    let sample_step = (pts.len() / 20).max(1);
    let mut bank_cols_checked = 0usize;
    let mut plan_checked = 0usize;

    for idx in (0..pts.len()).step_by(sample_step).take(20) {
        let p = &pts[idx];
        if net.river_at(p.x, p.z).is_some() {
            assert_eq!(net.bank_at(p.x, p.z), None);
        } else {
            assert!(native_sea_or_island(net, p.x, p.z, p.water));
        }

        let r = p.half_width + BANK_WIDTH + 3;
        for dz in -r..=r {
            for dx in -r..=r {
                let (x, z) = (p.x + dx, p.z + dz);
                if net.river_at(x, z).is_some() {
                    assert_eq!(net.bank_at(x, z), None);
                } else if let Some(cap) = net.bank_at(x, z) {
                    // Nunca queda por debajo de H + 1 respecto a ningún vecino del cauce.
                    for &(ox, oz) in &[(1, 0), (-1, 0), (0, 1), (0, -1)] {
                        if let Some(ns) = net.river_at(x + ox, z + oz) {
                            assert!(
                                cap > ns.water,
                                "orilla ({x},{z}) cap={cap} <= H={}",
                                ns.water
                            );
                        }
                    }
                    bank_cols_checked += 1;
                }
            }
        }

        // Validamos sobre un ColumnPlan real que ninguna columna de orilla generada supera `cap`.
        let sx = p.x.div_euclid(SEC as i32);
        let sz = p.z.div_euclid(SEC as i32);
        let plan = ColumnPlan::build_with(sx, sz, SEED, Some(net));
        for lz in 0..SEC as i32 {
            for lx in 0..SEC as i32 {
                let (x, z) = (sx * SEC as i32 + lx, sz * SEC as i32 + lz);
                if net.river_at(x, z).is_none() {
                    if let Some(cap) = net.bank_at(x, z) {
                        assert!(
                            plan.ground_at(lx, lz) <= cap,
                            "columna de orilla ({x},{z}) supera cap={cap}: ground={}",
                            plan.ground_at(lx, lz)
                        );
                        plan_checked += 1;
                    }
                }
            }
        }
    }
    assert!(bank_cols_checked > 50);
    assert!(plan_checked > 20);
}

#[test]
fn t09_determinismo_hilos_y_generacion_de_columnas() {
    let small = GridParams { cell: 64, size: 64 };
    let params = NetworkParams {
        grid: small,
        threshold: RIVER_THRESHOLD,
        ..NetworkParams::default()
    };
    let n1 = RiverNetwork::bake_with_threads(WorldKind::VerticalBiomes, SEED, params, 1);
    let n_many = RiverNetwork::bake_with_threads(WorldKind::VerticalBiomes, SEED, params, 4);
    let n_other_thread = std::thread::spawn(move || {
        RiverNetwork::bake_with_threads(WorldKind::VerticalBiomes, SEED, params, 3)
    })
    .join()
    .expect("hilo auxiliar falló");

    assert_eq!(n1.hash(), n_many.hash());
    assert_eq!(n1.hash(), n_other_thread.hash());
    assert_eq!(n1.stats(), n_many.stats());

    // Dos pasadas independientes generando las mismas columnas atravesadas por ríos dan idéntico hash.
    let net = real_net();
    assert_eq!(net.id(), NETWORK_ID);
    let sample_pts = net.live_points();
    let cols: Vec<(i32, i32)> = sample_pts
        .iter()
        .step_by((sample_pts.len() / 8).max(1))
        .take(4)
        .map(|p| (p.x.div_euclid(SEC as i32), p.z.div_euclid(SEC as i32)))
        .collect();
    for &(sx, sz) in &cols {
        let a = hash_column(&gen::generate_column_with(
            WorldKind::VerticalBiomes,
            sx,
            sz,
            SEED,
            Some(net),
        ));
        let b = hash_column(&gen::generate_column_with(
            WorldKind::VerticalBiomes,
            sx,
            sz,
            SEED,
            Some(net),
        ));
        assert_eq!(a, b, "hash distinto en columna ({sx},{sz})");
    }
}

#[test]
fn t10_y_t11_otros_mundos_negativos_bordes_y_fuera_de_rejilla() {
    let net = real_net();
    let gp = net.grid().params();
    let orig = net.grid().origin();
    let span = gp.size as i32 * gp.cell;

    // Coordenadas negativas dentro de la rejilla existen y tienen puntos vivos.
    assert!(net.live_points().iter().any(|p| p.x < 0 && p.z < 0));

    // Fuera de la rejilla y valores extremos devuelven None sin pánico.
    for &(x, z) in &[
        (orig[0] - 1, 0),
        (0, orig[1] - 1),
        (orig[0] + span, 0),
        (0, orig[1] + span),
        (i32::MIN, i32::MIN),
        (i32::MAX, i32::MAX),
        (i32::MIN, 0),
        (0, i32::MAX),
    ] {
        assert_eq!(net.river_at(x, z), None);
        assert_eq!(net.bank_at(x, z), None);
    }

    // Mundos que no son VerticalBiomes producen una red vacía sin alterar la generación.
    let empty_vert = RiverNetwork::bake(
        WorldKind::Vertical,
        SEED,
        NetworkParams {
            grid: GridParams { cell: 64, size: 32 },
            ..NetworkParams::default()
        },
    );
    assert_eq!(empty_vert.stats().live_rivers, 0);
    assert_eq!(empty_vert.river_at(0, 0), None);
    assert_eq!(empty_vert.bank_at(0, 0), None);
}

fn expected_column(layer: &dyn HydroLayer, x: i32, z: i32) -> HydroColumn {
    if let Some(sample) = layer.river_at(x, z) {
        return HydroColumn::Channel(sample);
    }
    let cap = layer.bank_at(x, z);
    let levee = layer.levee_at(x, z);
    if cap.is_none() && levee.is_none() {
        HydroColumn::None
    } else {
        HydroColumn::Bank { cap, levee }
    }
}

#[test]
fn t12_column_at_coincide_con_composicion() {
    let net = real_net();
    let pts = net.live_points();
    assert!(!pts.is_empty());

    // 1) Cobertura amplia en el mundo real: muestreamos múltiples secciones tocadas por ríos
    //    (eje, bordes inmediatos, talud amplio y exterior).
    let mut tested_cols = 0usize;
    let mut channels = 0usize;
    let mut banks_with_cap = 0usize;
    let mut banks_with_levee = 0usize;
    let mut checked_secs = BTreeSet::new();

    for pt in pts.iter().step_by((pts.len() / 24).max(1)).take(24) {
        let sx = pt.x.div_euclid(SEC as i32);
        let sz = pt.z.div_euclid(SEC as i32);
        for dsz in -1..=1 {
            for dsx in -1..=1 {
                if !checked_secs.insert((sx + dsx, sz + dsz)) {
                    continue;
                }
                let x0 = (sx + dsx) * SEC as i32;
                let z0 = (sz + dsz) * SEC as i32;
                for lz in 0..SEC as i32 {
                    for lx in 0..SEC as i32 {
                        let (x, z) = (x0 + lx, z0 + lz);
                        let got = net.column_at(x, z);
                        let exp = expected_column(net, x, z);
                        assert_eq!(
                            got, exp,
                            "column_at discrepa de la composición en ({x}, {z})"
                        );
                        match got {
                            HydroColumn::Channel(_) => channels += 1,
                            HydroColumn::Bank { cap, levee } => {
                                if cap.is_some() {
                                    banks_with_cap += 1;
                                }
                                if levee.is_some() {
                                    banks_with_levee += 1;
                                }
                            }
                            HydroColumn::None => {}
                        }
                        tested_cols += 1;
                    }
                }
            }
        }
    }
    assert!(
        tested_cols >= 20_000,
        "columnas comprobadas insuficientes: {tested_cols}"
    );
    assert!(channels > 100 && banks_with_cap > 200 && banks_with_levee > 50);

    // 2) Bordes de la rejilla gruesa (dentro y 1 bloque fuera en las cuatro caras).
    let gp = net.grid().params();
    let orig = net.grid().origin();
    let span = gp.size as i32 * gp.cell;
    let min_x = orig[0];
    let max_x = orig[0] + span - 1;
    let min_z = orig[1];
    let max_z = orig[1] + span - 1;
    for pt in pts {
        if (pt.x - min_x).abs() <= 40
            || (pt.x - max_x).abs() <= 40
            || (pt.z - min_z).abs() <= 40
            || (pt.z - max_z).abs() <= 40
        {
            for &bx in &[min_x - 1, min_x, min_x + 1, max_x - 1, max_x, max_x + 1] {
                assert_eq!(net.column_at(bx, pt.z), expected_column(net, bx, pt.z));
            }
            for &bz in &[min_z - 1, min_z, min_z + 1, max_z - 1, max_z, max_z + 1] {
                assert_eq!(net.column_at(pt.x, bz), expected_column(net, pt.x, bz));
            }
        }
    }
    for &(x, z) in &[
        (min_x - 1, min_z),
        (min_x, min_z),
        (max_x, max_z),
        (max_x + 1, max_z),
    ] {
        assert_eq!(net.column_at(x, z), expected_column(net, x, z));
    }

    // 3) Red con `bank_width = 0` (rama `river_index`, `cap == None` siempre y `levee` activo).
    let net_no_bank = RiverNetwork::bake_with_threads(
        WorldKind::VerticalBiomes,
        SEED,
        NetworkParams {
            grid: GridParams { cell: 64, size: 64 },
            threshold: RIVER_THRESHOLD,
            bank_width: 0,
            ..NetworkParams::default()
        },
        1,
    );
    assert!(!net_no_bank.live_points().is_empty());
    let mut no_bank_levees = 0usize;
    for pt in net_no_bank.live_points().iter().step_by(7) {
        let r = pt.half_width + 3;
        for dz in -r..=r {
            for dx in -r..=r {
                let (x, z) = (pt.x + dx, pt.z + dz);
                let got = net_no_bank.column_at(x, z);
                let exp = expected_column(&net_no_bank, x, z);
                assert_eq!(got, exp, "bank_width=0 discrepancia en ({x},{z})");
                if let HydroColumn::Bank { cap, levee } = got {
                    assert_eq!(cap, None);
                    if levee.is_some() {
                        no_bank_levees += 1;
                    }
                }
            }
        }
    }
    assert!(no_bank_levees > 20, "faltaron levees en bank_width=0");

    // 4) Implementación por defecto del trait sobre `ChannelStub`.
    let stub = ChannelStub::new(SEED);
    for z in (-24..=24).step_by(3) {
        for x in (-12..=12).step_by(2) {
            assert_eq!(stub.column_at(x, z), expected_column(&stub, x, z));
        }
    }
}

/// Porcentaje de longitud viva sobre la trazada (`NETWORK_ID = 4`: ríos menos cortados).
fn live_pct(net: &RiverNetwork) -> f64 {
    let st = net.stats();
    100.0 * st.live_length as f64 / st.traced_length.max(1) as f64
}

static SHARED_SCENIC_NET: OnceLock<RiverNetwork> = OnceLock::new();

fn scenic_net() -> &'static RiverNetwork {
    SHARED_SCENIC_NET.get_or_init(|| {
        RiverNetwork::bake(
            WorldKind::VerticalScenic,
            SEED,
            NetworkParams {
                grid: TEST_GRID,
                threshold: RIVER_THRESHOLD,
                ..NetworkParams::default()
            },
        )
    })
}

#[test]
fn t13_longitud_viva_en_region_de_prueba_biomes_y_scenic() {
    // Antes (`NETWORK_ID = 3`, `MAX_INCISION = 24`) sobrevivía ~62 % de la longitud trazada.
    // La rejilla completa (`size = 1024`) da 90,2 % / 88,2 % con `LAKE_ENTRY_TOLERANCE = 8` (`t14`,
    // con `--ignored`); la región de prueba (`size = 256`) da 89,3 % / 86,9 %.
    for (label, net, min_pct) in [("Biomes", real_net(), 89.0), ("Scenic", scenic_net(), 86.5)] {
        let st = net.stats();
        let pct = live_pct(net);
        println!(
            "[longitud viva {label}] {pct:.1} % ({} de {} bl), cortes={}",
            st.live_length, st.traced_length, st.incision_cuts
        );
        assert!(
            pct >= min_pct,
            "{label}: longitud viva {pct:.1} % < {min_pct} %"
        );
    }
}

#[test]
fn t13b_h_monotona_y_orillas_contenidas_tambien_en_scenic() {
    let net = scenic_net();
    let pts = net.live_points();
    assert!(net.stats().live_rivers > 10);
    let sea = net.grid().sea_level();
    for (idx, pt) in pts.iter().enumerate() {
        assert!(pt.water >= sea, "H bajo el mar en {idx}");
        if let Some(down) = net.downstream_point(idx) {
            assert!(
                pt.water >= pts[down].water,
                "H subió aguas abajo en Scenic: {idx}->{down}"
            );
        }
        let surf = gen::surface_height(WorldKind::VerticalScenic, pt.x, pt.z, SEED);
        assert!(
            surf - pt.water <= MAX_INCISION,
            "incisión {} > {MAX_INCISION} en ({},{})",
            surf - pt.water,
            pt.x,
            pt.z
        );
    }
    // Determinismo 1 vs N hilos con la red de Scenic (`LAKE_ENTRY_TOLERANCE` y talud nuevos).
    let small = GridParams { cell: 64, size: 64 };
    let params = NetworkParams {
        grid: small,
        threshold: RIVER_THRESHOLD,
        ..NetworkParams::default()
    };
    let n1 = RiverNetwork::bake_with_threads(WorldKind::VerticalScenic, SEED, params, 1);
    let n4 = RiverNetwork::bake_with_threads(WorldKind::VerticalScenic, SEED, params, 4);
    assert_eq!(n1.hash(), n4.hash());
    assert_eq!(n1.stats(), n4.stats());
}

/// Rejilla completa por defecto (`cell = 64`, `size = 1024`): lenta en `debug`, ejecutar con
/// `cargo test --release -p vx-core --test f9_rios -- --ignored`.
#[test]
#[ignore = "hornea la rejilla completa; usar --release"]
fn t14_longitud_viva_rejilla_completa_90_biomes_88_scenic() {
    for (kind, min_pct) in [
        (WorldKind::VerticalBiomes, 90.0),
        (WorldKind::VerticalScenic, 88.0),
    ] {
        let params = NetworkParams::default();
        let n1 = RiverNetwork::bake_with_threads(kind, SEED, params, 1);
        let n8 = RiverNetwork::bake_with_threads(kind, SEED, params, 8);
        assert_eq!(
            n1.hash(),
            n8.hash(),
            "{kind:?}: el hash difiere entre 1 y 8 hilos"
        );
        let st = n8.stats();
        let pct = live_pct(&n8);
        println!(
            "[rejilla completa {kind:?}] viva={pct:.1} % ({} de {} bl), cortes={}",
            st.live_length, st.traced_length, st.incision_cuts
        );
        assert!(
            pct >= min_pct,
            "{kind:?}: longitud viva {pct:.1} % < {min_pct} %"
        );
    }
}
