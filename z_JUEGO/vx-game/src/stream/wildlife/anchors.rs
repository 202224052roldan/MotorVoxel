//! F10.7. Planificador lógico y determinista de parcelas activas alrededor de anclas.
//! Opera solo sobre geometría XZ y ocupación conocida, sin cargar bloques ni mallas.
use super::B;
use std::collections::BTreeSet;
use vx_jobs::Coord2;

const PLOT_BLOCKS: i64 = 32;
const PLOT_FIXED: i64 = PLOT_BLOCKS * B as i64;
const MAX_GLOBAL_PLOTS: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Candidate {
    not_home: bool,
    unoccupied: bool,
    dist_sq: u128,
    plot: Coord2,
}

fn axis_distance(pos: i64, plot: i64) -> u128 {
    let min = plot * PLOT_FIXED;
    let max = (plot + 1) * PLOT_FIXED;
    if pos < min {
        (min - pos) as u128
    } else if pos > max {
        (pos - max) as u128
    } else {
        0
    }
}

fn home_plot([x, _, z]: [i32; 3]) -> Coord2 {
    [
        i64::from(x).div_euclid(PLOT_FIXED) as i32,
        i64::from(z).div_euclid(PLOT_FIXED) as i32,
    ]
}

/// Selecciona hasta 64 parcelas únicas dentro del radio de las anclas dadas.
///
/// Ordena las anclas por ID y para cada una prioriza su propia parcela y después las parcelas
/// ocupadas más cercanas dentro del radio XZ, desempatando de forma estable por coordenadas,
/// hasta su presupuesto individual o el tope global.
pub(super) fn select(
    anchors: impl IntoIterator<Item = (u64, [i32; 3], u32, usize)>,
    occupied: impl Fn(Coord2) -> bool,
) -> BTreeSet<Coord2> {
    let mut ordered: Vec<(u64, [i32; 3], u32, usize)> = anchors.into_iter().collect();
    ordered.sort_unstable();

    let mut selected = BTreeSet::new();
    let mut candidates = Vec::new();

    for (_, feet, radius, budget) in ordered {
        if selected.len() >= MAX_GLOBAL_PLOTS {
            break;
        }
        if budget == 0 {
            continue;
        }

        let fx = i64::from(feet[0]);
        let fz = i64::from(feet[2]);
        let radius_fixed = i64::from(radius) * i64::from(B);
        let radius_sq = (radius_fixed as u128) * (radius_fixed as u128);
        let home = home_plot(feet);

        let min_px = (fx - radius_fixed - 1).div_euclid(PLOT_FIXED);
        let max_px = (fx + radius_fixed).div_euclid(PLOT_FIXED);
        let min_pz = (fz - radius_fixed - 1).div_euclid(PLOT_FIXED);
        let max_pz = (fz + radius_fixed).div_euclid(PLOT_FIXED);

        candidates.clear();
        for px in min_px..=max_px {
            let dx = axis_distance(fx, px);
            let dx_sq = dx * dx;
            if dx_sq > radius_sq {
                continue;
            }
            for pz in min_pz..=max_pz {
                let dz = axis_distance(fz, pz);
                let dist_sq = dx_sq + dz * dz;
                if dist_sq > radius_sq {
                    continue;
                }
                let plot = [px as i32, pz as i32];
                let not_home = plot != home;
                candidates.push(Candidate {
                    not_home,
                    unoccupied: !occupied(plot),
                    dist_sq,
                    plot,
                });
            }
        }

        if candidates.len() > budget {
            candidates.select_nth_unstable(budget);
            candidates.truncate(budget);
        }
        candidates.sort_unstable();

        for candidate in &candidates {
            if selected.len() >= MAX_GLOBAL_PLOTS {
                break;
            }
            selected.insert(candidate.plot);
        }
    }

    selected
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plot_center(px: i32, pz: i32) -> [i32; 3] {
        [px * 32 * B + 16 * B, 0, pz * 32 * B + 16 * B]
    }

    #[test]
    fn incluye_parcela_del_ancla_y_respeta_radio_al_rectangulo_xz() {
        let feet = [16 * B, i32::MAX, 16 * B];
        assert_eq!(
            select([(1, feet, 1, 8)], |_| true),
            BTreeSet::from([[0, 0]])
        );

        // Desde el centro de [0, 0], las 4 vecinas cardinales están a 16 bloques y las
        // 4 diagonales a sqrt(512) ≈ 22.63 bloques.
        assert_eq!(
            select([(1, feet, 20, 16)], |_| true),
            BTreeSet::from([[-1, 0], [0, -1], [0, 0], [0, 1], [1, 0]])
        );
        assert_eq!(
            select([(1, feet, 23, 16)], |_| true),
            BTreeSet::from([
                [-1, -1],
                [-1, 0],
                [-1, 1],
                [0, -1],
                [0, 0],
                [0, 1],
                [1, -1],
                [1, 0],
                [1, 1],
            ])
        );

        // En el borde exacto [0, 0, 0], cuatro parcelas tocan a distancia 0; gana la que
        // contiene al ancla ([0, 0]) incluso con presupuesto 1 y sin fauna.
        assert_eq!(
            select([(1, [0, 0, 0], 0, 1)], |_| false),
            BTreeSet::from([[0, 0]])
        );
    }

    #[test]
    fn prioriza_parcelas_ocupadas_y_desempata_por_coordenadas() {
        let feet = plot_center(0, 0);
        let has_fauna = |plot: Coord2| matches!(plot, [2, 0] | [0, 2]);

        // [0, 2] y [2, 0] están a 48 bloques, más lejos que [1, 0] (16 bloques), pero ocupadas.
        assert_eq!(
            select([(1, feet, 64, 3)], has_fauna),
            BTreeSet::from([[0, 0], [0, 2], [2, 0]])
        );

        // Con presupuesto 2 y empate de distancia entre [0, 2] y [2, 0], desempata Coord2.
        assert_eq!(
            select([(1, feet, 64, 2)], has_fauna),
            BTreeSet::from([[0, 0], [0, 2]])
        );

        // Sin parcelas ocupadas, desempata las vecinas cardinales a 16 bloques por Coord2.
        assert_eq!(
            select([(1, feet, 64, 2)], |_| false),
            BTreeSet::from([[-1, 0], [0, 0]])
        );
    }

    #[test]
    fn ordena_anclas_por_id_independiente_del_orden_de_entrada() {
        let ascending: Vec<_> = (0..9u64)
            .map(|i| (i + 1, plot_center((i as i32) * 100, 0), 64, 8))
            .collect();
        let reversed: Vec<_> = ascending.iter().copied().rev().collect();

        let from_asc = select(ascending, |_| true);
        let from_rev = select(reversed, |_| true);
        assert_eq!(from_asc, from_rev);
        assert_eq!(from_asc.len(), MAX_GLOBAL_PLOTS);

        // Las 8 primeras anclas (IDs 1..=8) consumen las 64 parcelas; el ID 9 queda fuera.
        assert!(from_asc.contains(&[0, 0]));
        assert!(from_asc.contains(&[700, 0]));
        assert!(!from_asc.contains(&[800, 0]));
    }

    #[test]
    fn solapamiento_se_deduplica_y_respeta_presupuestos() {
        let feet = plot_center(0, 0);
        let same_spot = select([(1, feet, 64, 4), (2, feet, 64, 4)], |_| true);
        assert_eq!(same_spot.len(), 4);

        // Dos anclas vecinas con presupuesto 2 y radio solapado se deduplican sin inflar el cupo.
        let overlapped = select(
            [(1, plot_center(0, 0), 64, 2), (2, plot_center(1, 0), 64, 2)],
            |plot| matches!(plot, [0, 0] | [1, 0] | [2, 0]),
        );
        assert_eq!(overlapped, BTreeSet::from([[0, 0], [1, 0]]));

        // Si el segundo ancla tiene presupuesto suficiente, suma su parcela no solapada.
        let partial_overlap = select(
            [(1, plot_center(0, 0), 64, 2), (2, plot_center(1, 0), 64, 3)],
            |plot| matches!(plot, [0, 0] | [1, 0] | [2, 0]),
        );
        assert_eq!(partial_overlap, BTreeSet::from([[0, 0], [1, 0], [2, 0]]));

        // Con 63 parcelas ya tomadas (7 vecindades 3×3 disjuntas), una parcela solapada no impide
        // ocupar el hueco 64 con otra parcela nueva dentro del presupuesto del ancla.
        let mut anchors: Vec<_> = (0..7u64)
            .map(|i| (i + 1, plot_center((i as i32) * 100, 0), 32, 9))
            .collect();
        anchors.push((8, plot_center(601, 0), 32, 2));
        anchors.push((9, plot_center(900, 0), 32, 2));
        let plots = select(anchors, |plot| plot == [602, 0]);
        assert_eq!(plots.len(), MAX_GLOBAL_PLOTS);
        assert!(plots.contains(&[601, 0]));
        assert!(plots.contains(&[602, 0]));
        assert!(!plots.contains(&[900, 0]));
    }

    #[test]
    fn limites_cero_presupuesto_y_tope_global_64() {
        assert!(select(std::iter::empty(), |_| true).is_empty());
        assert!(select([(1, plot_center(0, 0), 64, 0)], |_| true).is_empty());

        // Una sola ancla con presupuesto > 64 sigue acotada al tope global.
        let single = select([(1, plot_center(0, 0), 512, 100)], |_| true);
        assert_eq!(single.len(), MAX_GLOBAL_PLOTS);

        // 16 anclas lejanas nunca superan 64 parcelas únicas.
        let many: Vec<_> = (0..16u64)
            .map(|i| (i + 1, plot_center((i as i32) * 100, 0), 512, 8))
            .collect();
        let selected = select(many, |_| true);
        assert_eq!(selected.len(), MAX_GLOBAL_PLOTS);
    }

    #[test]
    fn coordenadas_negativas_y_extremas_sin_overflow() {
        assert_eq!(home_plot([-1, 0, -1]), [-1, -1]);
        assert_eq!(home_plot([-32 * B, 0, -32 * B]), [-1, -1]);
        assert_eq!(home_plot([-32 * B - 1, 0, -32 * B - 1]), [-2, -2]);

        let negative = select([(1, [-1, 0, -1], 1, 8)], |_| true);
        assert_eq!(
            negative,
            BTreeSet::from([[-1, -1], [-1, 0], [0, -1], [0, 0]])
        );

        let min_plots = select([(1, [i32::MIN, i32::MIN, i32::MIN], 512, 8)], |_| true);
        assert_eq!(min_plots.len(), 8);
        assert!(min_plots.contains(&[-262_144, -262_144]));

        let max_plots = select([(2, [i32::MAX, i32::MAX, i32::MAX], 512, 8)], |_| true);
        assert_eq!(max_plots.len(), 8);
        assert!(max_plots.contains(&[262_143, 262_143]));

        let mixed = select([(3, [i32::MIN, 0, i32::MAX], 512, 8)], |_| true);
        assert_eq!(mixed.len(), 8);
        assert!(mixed.contains(&[-262_144, 262_143]));
    }
}
