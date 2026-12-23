use std::collections::BTreeSet;
use std::sync::OnceLock;

use vx_core::gen::biome::{surface_biome_at, BiomeId, WorldBiome};
use vx_core::gen::hydro::grid::GridParams;
use vx_core::gen::hydro::network::{NetworkParams, RiverNetwork, MIN_SOURCE_ELEV, NETWORK_ID};
use vx_core::gen::hydro::HydroColumn;
use vx_core::gen::{surface_height, HydroLayer, WorldKind};
use vx_core::world::gen_version_with_hydro;

const SEED: u32 = 20261027;
const KIND: WorldKind = WorldKind::VerticalBiomes;

fn network() -> &'static RiverNetwork {
    static NET: OnceLock<RiverNetwork> = OnceLock::new();
    NET.get_or_init(|| {
        let params = NetworkParams {
            grid: GridParams {
                cell: 64,
                size: 256,
            },
            ..NetworkParams::default()
        };
        RiverNetwork::bake(KIND, SEED, params)
    })
}

#[test]
fn toda_cabecera_alta_llega_al_oceano_por_un_grafo_aciclico() {
    let net = network();
    let points = net.live_points();
    assert!(!points.is_empty());
    let sea = KIND.sea_level();
    let mut indegrees = vec![0usize; points.len()];
    let mut secondary = vec![None; points.len()];
    assert!(points.iter().all(|point| (1..=4).contains(&point.depth)));
    for point in points {
        if let Some(next) = point.downstream {
            indegrees[next as usize] += 1;
            assert!(point.water >= points[next as usize].water);
        } else {
            assert!(point.is_outlet);
            assert_eq!(point.water, sea);
            assert!(surface_height(KIND, point.x, point.z, SEED) <= sea - 2);
            assert_eq!(
                surface_biome_at(KIND, SEED, [point.x, point.z]),
                Some(WorldBiome::Classic(BiomeId::Ocean)),
            );
        }
    }
    for fork in net.forks() {
        let split = fork.split as usize;
        let start = fork.secondary as usize;
        assert!(secondary[split].replace(start).is_none());
        assert!(points[split].water >= points[start].water);
        indegrees[start] += 1;
    }
    let mut queue = Vec::new();
    for (idx, &degree) in indegrees.iter().enumerate() {
        if degree == 0 {
            assert!(points[idx].water >= sea + MIN_SOURCE_ELEV, "cabecera {idx}");
            queue.push(idx);
        }
    }
    let mut read = 0;
    while let Some(&idx) = queue.get(read) {
        read += 1;
        for next in [points[idx].downstream.map(|d| d as usize), secondary[idx]]
            .into_iter()
            .flatten()
        {
            indegrees[next] -= 1;
            if indegrees[next] == 0 {
                queue.push(next);
            }
        }
    }
    assert_eq!(read, points.len(), "el grafo contiene un ciclo");
}

#[test]
fn lagos_brazos_e_islotes_se_persisten_con_sus_consultas() {
    let net = network();
    let points = net.live_points();
    let principal: BTreeSet<_> = points
        .iter()
        .filter(|p| p.is_outlet)
        .map(|p| p.river)
        .collect();
    let ratio = net.lakes().len() * 100 / principal.len();
    assert!(
        (25..=35).contains(&ratio),
        "lagos en {ratio} % de los troncos"
    );
    assert!(net.forks().iter().any(|fork| fork.rejoin.is_some()));
    assert!(
        net.islands().len()
            > net
                .forks()
                .iter()
                .filter(|fork| fork.rejoin.is_some())
                .count()
    );

    let bytes = net.to_bytes();
    assert_eq!(&bytes[4..6], &2u16.to_le_bytes());
    let loaded = RiverNetwork::from_bytes(&bytes).expect("caché VXRN v2 válida");
    assert_eq!(net.hash(), loaded.hash());
    assert_eq!(net.lakes(), loaded.lakes());
    assert_eq!(net.islands(), loaded.islands());
    assert_eq!(net.forks(), loaded.forks());
    assert_eq!(bytes, loaded.to_bytes());
    assert_eq!(gen_version_with_hydro(KIND, Some(NETWORK_ID)), 0x0906);
    assert_eq!(
        gen_version_with_hydro(WorldKind::VerticalScenic, Some(NETWORK_ID)),
        0x0A06
    );

    for lake in net.lakes() {
        let Some(center) = net.river_at(lake.x, lake.z) else {
            panic!("el centro del lago debe estar inundado");
        };
        assert_eq!(center.water, lake.water_y);
        assert_eq!(center.water - center.bed, lake.depth);
        let mut exit = false;
        for point in points.iter().filter(|p| lake.contains(p.x, p.z)) {
            assert_eq!(point.river, lake.river);
            assert_eq!(point.water, lake.water_y);
            if let Some(next) = point.downstream.map(|idx| points[idx as usize]) {
                if !lake.contains(next.x, next.z) {
                    assert_eq!(next.water, lake.water_y);
                    exit = true;
                }
            }
        }
        assert!(exit, "el lago debe tener salida sobre el cauce");
        for offset in -lake.radius..=lake.radius {
            let x = lake.x + offset;
            assert_eq!(net.column_at(x, lake.z), loaded.column_at(x, lake.z));
        }
    }
    for island in net.islands() {
        let bank = HydroColumn::Bank {
            cap: Some(island.crest_y),
            levee: Some(island.crest_y),
        };
        assert_eq!(net.river_at(island.x, island.z), None);
        assert_eq!(net.column_at(island.x, island.z), bank);
        assert_eq!(loaded.column_at(island.x, island.z), bank);
    }
}
