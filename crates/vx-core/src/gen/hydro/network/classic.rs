//! Unión de las cuencas de Clásico con la red ya horneada (AG-1).

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, OnceLock};

use super::{
    lake_in_cell, HydroColumn, HydroId, HydroLayer, LakeBasin, RiverNetwork, RiverSample,
    WorldKind, BASIN_CELL, BASIN_REACH, NETWORK_ID,
};

/// La caché de trazados sigue siendo G4. Solo cambia el terreno de Clásico con ríos.
pub const fn terrain_id(kind: WorldKind) -> HydroId {
    match kind {
        WorldKind::VerticalBiomes => HydroId::new(7),
        _ => NETWORK_ID,
    }
}

impl RiverNetwork {
    /// Capa de generación del juego, idéntica al hornear y al recuperar la red de disco.
    pub fn terrain_layer(self: Arc<Self>) -> Arc<dyn HydroLayer> {
        if self.kind == WorldKind::VerticalBiomes {
            Arc::new(ClassicRivers {
                net: self,
                levels: Mutex::default(),
            })
        } else {
            self
        }
    }
}

struct ClassicRivers {
    net: Arc<RiverNetwork>,
    levels: Mutex<BTreeMap<[i32; 2], Arc<OnceLock<i32>>>>,
}

impl ClassicRivers {
    /// La salida más baja fija una sola lámina para toda la cubeta. Se consulta
    /// la huella real del cauce (incluidos los estanques fluviales) y el ruido
    /// de la orilla, incluso si el eje del río nunca entra en el lago.
    fn outlet(&self, lake: LakeBasin) -> i32 {
        let net = &self.net;
        let gp = net.grid.params();
        // Desplazamiento máximo del ruido por eje = 0,45 radios. Se incluye
        // también la columna 4-conexa justo fuera de la lámina.
        let r = (lake.r * 1.45).ceil() as i32 + 2;
        let bounds = |center: f32, min: i32, max: i32| {
            ((center as i32 - r).max(min), (center as i32 + r).min(max))
        };
        let (x0, x1) = bounds(lake.x, net.world_min_x, net.world_max_x);
        let (z0, z1) = bounds(lake.z, net.world_min_z, net.world_max_z);
        if x0 > x1 || z0 > z1 {
            return lake.level;
        }
        let mut level = lake.level;
        let cells = |a, b, origin| (a - origin) / gp.cell..=(b - origin) / gp.cell;
        for cz in cells(z0, z1, net.world_min_z) {
            for cx in cells(x0, x1, net.world_min_x) {
                // Con los índices gruesos se descartan celdas enteras sin agua.
                if [&net.river_index, &net.features.index]
                    .iter()
                    .all(|index| index.cell_table.get(cx as usize, cz as usize, gp.size) == 0)
                {
                    continue;
                }
                let ox = net.world_min_x + cx * gp.cell;
                let oz = net.world_min_z + cz * gp.cell;
                for z in oz.max(z0)..=z1.min(oz + gp.cell - 1) {
                    for x in ox.max(x0)..=x1.min(ox + gp.cell - 1) {
                        let Some(sample) = net.river_at(x, z) else {
                            continue;
                        };
                        if sample.water < level
                            && [(0, 0), (1, 0), (-1, 0), (0, 1), (0, -1)]
                                .iter()
                                .any(|&(dx, dz)| {
                                    lake.distance((x + dx) as f32, (z + dz) as f32, net.seed) < 1.0
                                })
                        {
                            level = sample.water;
                        }
                    }
                }
            }
        }
        level
    }
}

impl HydroLayer for ClassicRivers {
    fn id(&self) -> HydroId {
        terrain_id(self.net.kind)
    }

    fn lake_level(&self, cell: [i32; 2], natural: i32) -> i32 {
        let net = &self.net;
        // La memoria se acota a la rejilla finita aunque el jugador salga de ella.
        let outside = |c: i32, min: i32, max: i32| {
            c < (min - BASIN_REACH).div_euclid(BASIN_CELL)
                || c > (max + BASIN_REACH).div_euclid(BASIN_CELL)
        };
        if outside(cell[0], net.world_min_x, net.world_max_x)
            || outside(cell[1], net.world_min_z, net.world_max_z)
        {
            return natural;
        }
        // Solo se bloquea el directorio al obtener la entrada. Las cuencas se
        // resuelven en paralelo y una sola vez, fuera del bucle por columna.
        let slot = self
            .levels
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(cell)
            .or_default()
            .clone();
        *slot.get_or_init(|| {
            lake_in_cell(cell[0], cell[1], net.seed).map_or(natural, |lake| self.outlet(lake))
        })
    }

    fn river_at(&self, x: i32, z: i32) -> Option<RiverSample> {
        self.net.river_at(x, z)
    }

    fn bank_at(&self, x: i32, z: i32) -> Option<i32> {
        self.net.bank_at(x, z)
    }

    fn levee_at(&self, x: i32, z: i32) -> Option<i32> {
        self.net.levee_at(x, z)
    }

    fn column_at(&self, x: i32, z: i32) -> HydroColumn {
        self.net.column_at(x, z)
    }
}
