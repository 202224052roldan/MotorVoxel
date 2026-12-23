//! La propagación por filas y por planos da **exactamente** lo mismo que la de referencia.
//!
//! `classify`, `direct_pass` y el semillado de `propagate_levels` se reescribieron para leer
//! la memoria de corrido (paleta por filas, descenso por planos, semillado sin divisiones y
//! saltando planos a cielo pleno). Aquí vive la versión anterior, celda a celda, y se compara
//! con la nueva en mundos generados: mismos bytes de luz y mismos contadores (incluidos los
//! de la cola, que dependen del orden de semillado).

use super::*;
use crate::gen::{generate_column, generate_column_shaped, WorldKind};

const SEED: u32 = 20261027;

/// Clasificación de referencia: una lectura de bloque y una consulta de formas por celda.
fn classify_ref(source: &SkyColumnSource, volume: &mut [u8], stats: &mut SkyStats) {
    volume.fill(OPAQUE_COST);
    let mut unknown = 0usize;
    for dz in -1..=1i8 {
        for dx in -1..=1i8 {
            let (x0, x1, local_x0) = column_span(dx);
            let (z0, z1, local_z0) = column_span(dz);
            let column = &source.columns[(dx + 1) as usize][(dz + 1) as usize];
            let Some(column) = column else {
                unknown += (x1 - x0) * (z1 - z0) * source.height;
                continue;
            };
            for (section_y, section) in column.sections.iter().enumerate() {
                let shapes = column.shapes[section_y].as_deref();
                for local_y in 0..SEC {
                    let y = section_y * SEC + local_y;
                    for (vz, local_z) in (z0..z1).zip(local_z0..) {
                        let local_z = local_z as usize;
                        for (vx, local_x) in (x0..x1).zip(local_x0..) {
                            let local_x = local_x as usize;
                            let cost = match shapes
                                .and_then(|s| s.get([local_x as u8, local_y as u8, local_z as u8]))
                            {
                                Some(parts) => partial_cost(parts),
                                None => transmission_cost(section.get(local_x, local_y, local_z)),
                            };
                            volume[volume_index(vx, y, vz)] = cost;
                        }
                    }
                }
            }
        }
    }
    stats.unknown_cells = unknown;
}

/// Descenso de referencia: columna a columna.
fn direct_ref(volume: &mut [u8], height: usize, entry: Option<&[u8]>) -> usize {
    let mut lit = 0usize;
    for vz in 0..SKY_SPAN {
        for vx in 0..SKY_SPAN {
            let mut level = entry.map_or(MAX_LIGHT, |plane| plane[vz * SKY_SPAN + vx]);
            for y in (0..height).rev() {
                let index = volume_index(vx, y, vz);
                let cost = volume[index] & 0x0F;
                if cost == OPAQUE_COST {
                    break;
                }
                level = level.saturating_sub(cost);
                if level == 0 {
                    break;
                }
                volume[index] = (level << 4) | cost;
                lit += 1;
            }
        }
    }
    lit
}

/// Relajación de referencia: semillado celda a celda con `neighbor_deltas`.
fn relax_ref(volume: &mut [u8], height: usize, stats: &mut SkyStats) {
    let mut buckets: [Vec<u32>; 16] = std::array::from_fn(|_| Vec::new());
    let mut queued_now = 0usize;
    for index in 0..volume.len() {
        let level = level_of(volume, index);
        if level == 0 {
            continue;
        }
        let mut improves = false;
        for (neighbor, cost_down) in neighbor_deltas(index, height) {
            let cost = volume[neighbor] & 0x0F;
            if cost == OPAQUE_COST {
                continue;
            }
            let candidate = if cost_down {
                level.saturating_sub(cost)
            } else {
                level.saturating_sub(1 + cost)
            };
            if candidate > level_of(volume, neighbor) {
                improves = true;
                break;
            }
        }
        if improves {
            let bucket = &mut buckets[level as usize];
            bucket.push(index as u32);
            stats.bucket_peak[level as usize] = stats.bucket_peak[level as usize].max(bucket.len());
            stats.queued += 1;
            queued_now += 1;
        }
        stats.peak_queue = stats.peak_queue.max(queued_now);
    }
    for level in (1..=MAX_LIGHT as usize).rev() {
        while let Some(index) = buckets[level].pop() {
            queued_now = queued_now.saturating_sub(1);
            let index = index as usize;
            if level_of(volume, index) as usize != level {
                continue;
            }
            for (neighbor, cost_down) in neighbor_deltas(index, height) {
                let cost = volume[neighbor] & 0x0F;
                if cost == OPAQUE_COST {
                    continue;
                }
                let candidate = if cost_down {
                    level.saturating_sub(cost as usize)
                } else {
                    level.saturating_sub(1 + cost as usize)
                };
                if candidate == 0 || candidate <= level_of(volume, neighbor) as usize {
                    continue;
                }
                volume[neighbor] = ((candidate as u8) << 4) | cost;
                let bucket = &mut buckets[candidate];
                bucket.push(neighbor as u32);
                stats.bucket_peak[candidate] = stats.bucket_peak[candidate].max(bucket.len());
                stats.queued += 1;
                queued_now += 1;
                stats.peak_queue = stats.peak_queue.max(queued_now);
            }
        }
    }
    stats.bucket_capacity = std::array::from_fn(|index| buckets[index].capacity());
}

/// Volumen y contadores de la implementación de referencia.
fn reference(source: &SkyColumnSource) -> (Vec<u8>, SkyStats) {
    let mut volume = vec![OPAQUE_COST; source.volume_cells()];
    let mut stats = SkyStats {
        volume_cells: volume.len(),
        ..SkyStats::default()
    };
    classify_ref(source, &mut volume, &mut stats);
    stats.direct_cells = direct_ref(
        &mut volume,
        source.height,
        source.entry.as_ref().map(|entry| entry.as_slice()),
    );
    relax_ref(&mut volume, source.height, &mut stats);
    (volume, stats)
}

/// Compara la propagación nueva con la de referencia: luz del núcleo y contadores.
fn assert_same(source: &SkyColumnSource, label: &str) {
    let light = propagate(source).expect("propagación");
    let (volume, stats) = reference(source);
    // La capacidad retenida por los buckets es memoria del asignador, no resultado: el
    // orden de empuje es el mismo, así que también coincide, pero no es lo que se prueba.
    assert_eq!(light.stats, stats, "{label}: contadores");
    for (section_y, section) in light.sections.iter().enumerate() {
        for local_y in 0..SEC {
            for local_z in 0..SEC {
                for local_x in 0..SEC {
                    let index = volume_index(
                        SKY_HALO + local_x,
                        section_y * SEC + local_y,
                        SKY_HALO + local_z,
                    );
                    let expected = volume[index] >> 4;
                    let got = section
                        .get(local_x, local_y, local_z)
                        .expect("celda de luz")
                        .sky();
                    assert_eq!(
                        got, expected,
                        "{label}: sección {section_y} celda ({local_x},{local_y},{local_z})"
                    );
                }
            }
        }
    }
}

/// Las nueve columnas alrededor de `(cx, cz)`, sin formas, saltándose las de `skip`.
fn source_of(kind: WorldKind, cx: i32, cz: i32, skip: &[[i8; 2]]) -> SkyColumnSource {
    let height = kind.sections_high() as usize * SEC;
    let mut source = SkyColumnSource::new(height).expect("altura");
    for dz in -1..=1i8 {
        for dx in -1..=1i8 {
            if skip.contains(&[dx, dz]) {
                continue;
            }
            let sections: Vec<Arc<Section>> =
                generate_column(kind, cx + i32::from(dx), cz + i32::from(dz), SEED)
                    .into_iter()
                    .map(Arc::new)
                    .collect();
            let shapes = vec![None; sections.len()];
            source
                .set_column([dx, dz], sections, shapes)
                .expect("columna");
        }
    }
    source
}

#[test]
fn los_mundos_clasicos_dan_la_misma_luz_y_los_mismos_contadores() {
    for kind in [WorldKind::Plain, WorldKind::Caves, WorldKind::City] {
        for (cx, cz) in [(0, 0), (3, -2)] {
            assert_same(
                &source_of(kind, cx, cz, &[]),
                &format!("{kind:?} ({cx},{cz})"),
            );
        }
    }
}

#[test]
fn paisaje_da_la_misma_luz_con_agua_hojas_y_voladizos() {
    for (cx, cz) in [(0, 0), (5, 7), (-4, 9)] {
        assert_same(
            &source_of(WorldKind::Scenic, cx, cz, &[]),
            &format!("Scenic ({cx},{cz})"),
        );
    }
}

#[test]
fn las_columnas_ausentes_siguen_siendo_opacas() {
    let source = source_of(WorldKind::Scenic, 2, 2, &[[-1, 0], [1, 1], [0, -1]]);
    assert_eq!(source.present_columns(), 6);
    assert_same(&source, "Scenic con tres columnas ausentes");
}

#[test]
fn un_plano_de_entrada_parcial_da_la_misma_luz() {
    // Banda: entra cielo pleno por media huella, nada por un cuarto y un nivel filtrado por
    // el resto. Ejercita columnas que nacen apagadas y el corte anticipado del descenso.
    let mut source = source_of(WorldKind::Caves, 1, 1, &[]);
    let mut entry = vec![0u8; SKY_SPAN * SKY_SPAN];
    for vz in 0..SKY_SPAN {
        for vx in 0..SKY_SPAN {
            entry[vz * SKY_SPAN + vx] = if vx < SKY_SPAN / 2 {
                MAX_LIGHT
            } else if vz < SKY_SPAN / 2 {
                0
            } else {
                ((vx + vz) % 16) as u8
            };
        }
    }
    source.set_entry(Arc::new(entry)).expect("plano de entrada");
    assert_same(&source, "Caves con plano de entrada parcial");
    // Sin ninguna luz de entrada: el descenso no enciende nada y no hay semillas.
    let mut dark = source_of(WorldKind::Plain, 0, 0, &[]);
    dark.set_entry(Arc::new(vec![0u8; SKY_SPAN * SKY_SPAN]))
        .expect("plano de entrada");
    assert_same(&dark, "Plain sin luz de entrada");
}

#[test]
fn los_biomas_con_formas_generadas_dan_la_misma_luz() {
    // El mundo de biomas trae ramas finas (formas F6 generadas): ejercita la superposición
    // de formas sobre la clasificación por paleta. Se recorta a una banda de siete secciones
    // alrededor de la superficie para que la prueba no propague el mundo entero.
    let kind = WorldKind::VerticalBiomes;
    let total = kind.sections_high() as usize;
    let sea = (kind.sea_level() - kind.sy_min() * SEC as i32) as usize / SEC;
    let lo = sea.saturating_sub(2);
    let hi = (lo + 7).min(total);
    let mut with_shapes = 0usize;
    for (cx, cz) in [(0, 0), (6, -3), (-9, 4), (18, 22)] {
        let mut source = SkyColumnSource::new((hi - lo) * SEC).expect("altura");
        for dz in -1..=1i8 {
            for dx in -1..=1i8 {
                let (sections, shapes) =
                    generate_column_shaped(kind, cx + i32::from(dx), cz + i32::from(dz), SEED);
                let sections: Vec<Arc<Section>> = sections.into_iter().map(Arc::new).collect();
                with_shapes += shapes[lo..hi].iter().flatten().count();
                source
                    .set_column([dx, dz], sections[lo..hi].to_vec(), shapes[lo..hi].to_vec())
                    .expect("columna");
            }
        }
        assert_same(&source, &format!("VerticalBiomes ({cx},{cz})"));
    }
    assert!(
        with_shapes > 0,
        "la prueba debe cubrir alguna sección con formas generadas"
    );
}
