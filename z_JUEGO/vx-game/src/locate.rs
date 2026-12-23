//! Búsqueda pura y determinista de biomas (priorizando el interior de parches grandes) y de
//! ríos vivos cercanos para los comandos `locate` de la consola.

use vx_core::gen::biome::{find_biome, surface_biome_at, BiomeId, ScenicBiome, WorldBiome};
use vx_core::gen::hydro::network::RiverPoint;
use vx_core::gen::{HydroLayer, WorldKind};

/// Paso grueso de barrido en bloques para localizar candidatos de parche.
const COARSE_STEP: i32 = 32;
/// Margen de seguridad frente a desbordamientos al muestrear entorno + cuencas (`BASIN_REACH`).
const SAMPLE_MARGIN: i32 = 320;
/// Semi-paso de la rejilla de verificación de núcleo (5×5 a paso 16 = 65×65 bloques).
const KERNEL_STEP: i32 = 16;
/// Radio adicional al que se vigilan costas/océanos para evitar motas costeras en biomas secos.
const COAST_GUARD: i32 = 48;

/// Tipo de coincidencia encontrada por [`find_biome_interior`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BiomeMatchKind {
    /// Núcleo amplio (5×5 muestras a paso 16, ~65×65 bloques continuos).
    WideInterior,
    /// Núcleo medio (3×3 muestras a paso 16, ~33×33 bloques continuos).
    MediumInterior,
    /// Respaldo al punto más cercano si no apareció núcleo en el radio.
    NearestFallback,
}

/// Resultado determinista de [`find_biome_interior`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BiomeHit {
    /// Coordenadas horizontales `[x, z]` en bloques.
    pub column: [i32; 2],
    /// Calidad del parche hallado.
    pub kind: BiomeMatchKind,
}

/// Resultado determinista de [`find_nearest_river`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RiverHit {
    /// Coordenada X en bloques sobre el cauce vivo.
    pub x: i32,
    /// Coordenada Z en bloques sobre el cauce vivo.
    pub z: i32,
    /// Cota entera de la lámina de agua `H(s)`.
    pub water_y: i32,
    /// Ancho total aproximado del cauce en bloques (`2 * half_width + 1`).
    pub width: i32,
    /// Identificador estable del tramo de río.
    pub river_id: u32,
    /// Dirección D8 del flujo (`0..=7`).
    pub flow: u8,
    /// Indica si el punto está en una celda de desembocadura.
    pub is_outlet: bool,
}

/// Nombre corto en español de una dirección D8 (orden [`vx_core::gen::hydro::D8_NEIGHBORS`]).
pub const fn flow_direction_name(flow: u8) -> &'static str {
    match flow {
        0 => "E",
        1 => "SE",
        2 => "S",
        3 => "SO",
        4 => "O",
        5 => "NO",
        6 => "N",
        7 => "NE",
        _ => "?",
    }
}

fn target_supported(kind: WorldKind, target: WorldBiome) -> bool {
    matches!(kind, WorldKind::VerticalBiomes | WorldKind::VerticalScenic)
        && match target {
            WorldBiome::Classic(biome) => biome.is_surface(),
            WorldBiome::Scenic(_) => kind == WorldKind::VerticalScenic,
        }
}

fn avoid_coastal_specks(target: WorldBiome) -> bool {
    !matches!(
        target,
        WorldBiome::Classic(BiomeId::Ocean | BiomeId::Coast)
            | WorldBiome::Scenic(ScenicBiome::ArchCoast | ScenicBiome::SeaStackCoast)
    )
}

fn is_coastal_or_ocean(biome: Option<WorldBiome>) -> bool {
    matches!(
        biome,
        Some(WorldBiome::Classic(BiomeId::Ocean | BiomeId::Coast))
    )
}

fn matches_grid(
    kind: WorldKind,
    seed: u32,
    target: WorldBiome,
    [x, z]: [i32; 2],
    half: i32,
) -> bool {
    for dz in -half..=half {
        for dx in -half..=half {
            let sample = [x + dx * KERNEL_STEP, z + dz * KERNEL_STEP];
            if surface_biome_at(kind, seed, sample) != Some(target) {
                return false;
            }
        }
    }
    true
}

fn clear_of_coast(kind: WorldKind, seed: u32, [x, z]: [i32; 2]) -> bool {
    const OFFSETS: [[i32; 2]; 8] = [
        [COAST_GUARD, 0],
        [-COAST_GUARD, 0],
        [0, COAST_GUARD],
        [0, -COAST_GUARD],
        [COAST_GUARD, COAST_GUARD],
        [COAST_GUARD, -COAST_GUARD],
        [-COAST_GUARD, COAST_GUARD],
        [-COAST_GUARD, -COAST_GUARD],
    ];
    OFFSETS
        .into_iter()
        .all(|[dx, dz]| !is_coastal_or_ocean(surface_biome_at(kind, seed, [x + dx, z + dz])))
}

fn update_best(best: &mut Option<(i64, [i32; 2])>, dist_sq: i64, point: [i32; 2]) {
    let candidate = (dist_sq, point);
    if best.is_none_or(|winner| candidate < winner) {
        *best = Some(candidate);
    }
}

struct BiomeSearch {
    kind: WorldKind,
    seed: u32,
    target: WorldBiome,
    radius_sq: i64,
    check_coast: bool,
    wide: Option<(i64, [i32; 2])>,
    medium: Option<(i64, [i32; 2])>,
    fallback: Option<(i64, [i32; 2])>,
}

impl BiomeSearch {
    fn new(kind: WorldKind, seed: u32, target: WorldBiome, max_radius: i32) -> Self {
        Self {
            kind,
            seed,
            target,
            radius_sq: i64::from(max_radius).pow(2),
            check_coast: avoid_coastal_specks(target),
            wide: None,
            medium: None,
            fallback: None,
        }
    }

    fn evaluate(&mut self, point: [i32; 2], dist_sq: i64) {
        if dist_sq > self.radius_sq {
            return;
        }
        if surface_biome_at(self.kind, self.seed, point) != Some(self.target) {
            return;
        }
        update_best(&mut self.fallback, dist_sq, point);
        if self.wide.is_none_or(|winner| (dist_sq, point) < winner)
            && matches_grid(self.kind, self.seed, self.target, point, 2)
            && (!self.check_coast || clear_of_coast(self.kind, self.seed, point))
        {
            update_best(&mut self.wide, dist_sq, point);
            return;
        }
        if self.wide.is_none() && matches_grid(self.kind, self.seed, self.target, point, 1) {
            update_best(&mut self.medium, dist_sq, point);
        }
    }
}

/// Busca el bioma `target` dentro de `max_radius`, priorizando el interior de un parche grande
/// (evitando bordes y motas costeras) y cayendo al más cercano como respaldo.
pub fn find_biome_interior(
    kind: WorldKind,
    seed: u32,
    target: WorldBiome,
    origin: [i32; 2],
    max_radius: i32,
) -> Option<BiomeHit> {
    if max_radius < 0 || !target_supported(kind, target) {
        return None;
    }
    for axis in origin {
        axis.checked_add(max_radius)?.checked_add(SAMPLE_MARGIN)?;
        axis.checked_sub(max_radius)?.checked_sub(SAMPLE_MARGIN)?;
    }

    let mut search = BiomeSearch::new(kind, seed, target, max_radius);
    search.evaluate(origin, 0);

    if search.wide.is_none() {
        for edge in (COARSE_STEP..=max_radius).step_by(COARSE_STEP as usize) {
            if search
                .wide
                .is_some_and(|(best_d2, _)| i64::from(edge).pow(2) > best_d2)
            {
                break;
            }
            let offsets = (-edge..edge)
                .step_by(COARSE_STEP as usize)
                .flat_map(|i| [[i, -edge], [edge, i], [-i, edge], [-edge, -i]]);
            for [dx, dz] in offsets {
                let dist_sq = i64::from(dx).pow(2) + i64::from(dz).pow(2);
                let point = [origin[0] + dx, origin[1] + dz];
                search.evaluate(point, dist_sq);
            }
        }
    }

    if let Some((_, column)) = search.wide {
        return Some(BiomeHit {
            column,
            kind: BiomeMatchKind::WideInterior,
        });
    }
    if let Some((_, column)) = search.medium {
        return Some(BiomeHit {
            column,
            kind: BiomeMatchKind::MediumInterior,
        });
    }
    if let Some((_, column)) = search.fallback {
        return Some(BiomeHit {
            column,
            kind: BiomeMatchKind::NearestFallback,
        });
    }
    find_biome(kind, seed, target, origin, max_radius).map(|column| BiomeHit {
        column,
        kind: BiomeMatchKind::NearestFallback,
    })
}

/// Busca el punto vivo de río más cercano a `origin` dentro de `max_radius` en orden
/// determinista (desempate por `(dist_sq, x, z, idx)`), con un ancho mínimo opcional.
pub fn find_nearest_river(
    points: &[RiverPoint],
    hydro: Option<&dyn HydroLayer>,
    origin: [i32; 2],
    max_radius: i32,
    min_width: Option<i32>,
) -> Option<RiverHit> {
    if max_radius < 0 || points.is_empty() {
        return None;
    }
    let limit_sq = i64::from(max_radius).pow(2);
    let mut candidates: Vec<_> = points
        .iter()
        .enumerate()
        .filter_map(|(idx, p)| {
            let width = p.half_width.saturating_mul(2).saturating_add(1);
            if min_width.is_some_and(|min| width < min) {
                return None;
            }
            let dx = i64::from(p.x) - i64::from(origin[0]);
            let dz = i64::from(p.z) - i64::from(origin[1]);
            let dist_sq = dx * dx + dz * dz;
            (dist_sq <= limit_sq).then_some((dist_sq, p.x, p.z, idx, width))
        })
        .collect();
    if candidates.is_empty() {
        return None;
    }
    candidates.sort_unstable();

    for (_, _, _, idx, width) in candidates {
        let p = points[idx];
        let Some(layer) = hydro else {
            return Some(RiverHit {
                x: p.x,
                z: p.z,
                water_y: p.water,
                width,
                river_id: p.river,
                flow: p.flow,
                is_outlet: p.is_outlet,
            });
        };
        for [ox, oz] in [[0, 0], [1, 0], [-1, 0], [0, 1], [0, -1]] {
            let cx = p.x + ox;
            let cz = p.z + oz;
            if let Some(sample) = layer.river_at(cx, cz) {
                if min_width.is_some() && sample.river != p.river {
                    continue;
                }
                return Some(RiverHit {
                    x: cx,
                    z: cz,
                    water_y: sample.water,
                    width,
                    river_id: sample.river,
                    flow: sample.flow,
                    is_outlet: p.is_outlet,
                });
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use vx_core::gen::biome::BiomeId;

    fn dummy_point(x: i32, z: i32, water: i32, hw: i32, river: u32, flow: u8) -> RiverPoint {
        RiverPoint {
            x_fp: x * 16,
            z_fp: z * 16,
            x,
            z,
            half_width: hw,
            water,
            depth: 2 + hw / 2,
            flow,
            river,
            is_outlet: false,
            downstream: None,
        }
    }

    #[test]
    fn find_biome_interior_es_determinista_y_evita_bordes() {
        let seed = 20_261_027;
        let hit = find_biome_interior(
            WorldKind::VerticalBiomes,
            seed,
            WorldBiome::Classic(BiomeId::Taiga),
            [0, 0],
            4096,
        )
        .expect("debe encontrar taiga");
        assert_eq!(hit.kind, BiomeMatchKind::WideInterior);
        assert_eq!(
            surface_biome_at(WorldKind::VerticalBiomes, seed, hit.column),
            Some(WorldBiome::Classic(BiomeId::Taiga))
        );
        // Alrededor de ±32 bloques también clasifica como Taiga.
        for [dx, dz] in [[-32, 0], [32, 0], [0, -32], [0, 32]] {
            assert_eq!(
                surface_biome_at(
                    WorldKind::VerticalBiomes,
                    seed,
                    [hit.column[0] + dx, hit.column[1] + dz]
                ),
                Some(WorldBiome::Classic(BiomeId::Taiga))
            );
        }
        // Determinismo exacto.
        assert_eq!(
            find_biome_interior(
                WorldKind::VerticalBiomes,
                seed,
                WorldBiome::Classic(BiomeId::Taiga),
                [0, 0],
                4096,
            ),
            Some(hit)
        );
    }

    #[test]
    fn find_biome_interior_rechaza_mundos_sin_biomas_y_subterraneos() {
        assert_eq!(
            find_biome_interior(
                WorldKind::Plain,
                1,
                WorldBiome::Classic(BiomeId::Meadow),
                [0, 0],
                1024,
            ),
            None
        );
        assert_eq!(
            find_biome_interior(
                WorldKind::VerticalBiomes,
                1,
                WorldBiome::Classic(BiomeId::CaveLimestone),
                [0, 0],
                1024,
            ),
            None
        );
        assert_eq!(
            find_biome_interior(
                WorldKind::VerticalBiomes,
                1,
                WorldBiome::Scenic(ScenicBiome::ArchCoast),
                [0, 0],
                1024,
            ),
            None
        );
    }

    #[test]
    fn find_nearest_river_elige_el_mas_cercano_y_desempata_en_orden() {
        let points = [
            dummy_point(100, 0, 390, 5, 1, 2),
            dummy_point(0, 100, 392, 3, 2, 4),
            dummy_point(-50, 0, 388, 7, 3, 6),
        ];
        let hit = find_nearest_river(&points, None, [0, 0], 200, None).expect("debe hallar río");
        assert_eq!((hit.x, hit.z, hit.water_y), (-50, 0, 388));
        assert_eq!(hit.width, 15);
        assert_eq!(hit.river_id, 3);
        assert_eq!(flow_direction_name(hit.flow), "N");

        let points = [dummy_point(5, 0, 390, 4, 4, 0), points[2]];
        assert_eq!(
            find_nearest_river(&points, None, [0, 0], 200, Some(15)).map(|p| p.river_id),
            Some(3),
        );
        assert!(find_nearest_river(&points, None, [0, 0], 200, Some(16)).is_none());

        // Empate a distancia 100²: (-100, 0) vs (0, -100) vs (100, 0) -> gana menor x (-100).
        let tied = [
            dummy_point(100, 0, 390, 2, 1, 0),
            dummy_point(-100, 0, 390, 2, 2, 1),
        ];
        let hit_tied = find_nearest_river(&tied, None, [0, 0], 100, None).expect("empate");
        assert_eq!(hit_tied.x, -100);
        assert_eq!(hit_tied.river_id, 2);

        // Fuera de radio -> None.
        assert_eq!(find_nearest_river(&tied, None, [0, 0], 50, None), None);
    }
}
