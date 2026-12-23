use super::*;
use crate::{AIR, STONE};

struct Terrain {
    loaded: BTreeSet<[i32; 3]>,
    walls: BTreeSet<[i32; 3]>,
}
impl WaterTerrain for Terrain {
    fn block(&self, x: i32, y: i32, z: i32) -> BlockId {
        if !self.loaded.contains(&section_key(x, y, z))
            || y.rem_euclid(32) == 0
            || self.walls.contains(&[x, y, z])
        {
            STONE
        } else {
            AIR
        }
    }
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e3779b97f4a7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
        z ^ (z >> 31)
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

fn assert_cache(sim: &WaterSim, cache: &WaterSaveCache) {
    let actual: BTreeMap<_, _> = cache
        .sections()
        .map(|(key, section)| (key, section.clone()))
        .collect();
    assert_eq!(actual, sim.export_sections());
}

#[test]
fn mil_guiones_aleatorios_equivalen_a_la_captura_completa_en_cada_paso() {
    let mut hash = 0xcbf29ce484222325u64;
    for case in 0..1000u64 {
        let mut rng = Rng(0x45b0_2026 ^ case);
        let mut terrain = Terrain {
            loaded: BTreeSet::from([[0; 3], [1, 0, 0]]),
            walls: BTreeSet::new(),
        };
        let mut sim = WaterSim::with_cap(11);
        let mut cache = WaterSaveCache::default();
        // Lote aún no confirmado: algunas capturas se pierden o se rechazan.
        let mut pending = BTreeMap::new();
        let mut since_capture = BTreeSet::new();
        for step in 0..48 {
            let col = rng.below(2) as i32;
            let cell = [
                col * 32 + 1 + rng.below(30) as i32,
                1 + rng.below(5) as i32,
                1 + rng.below(30) as i32,
            ];
            match rng.below(7) {
                0 => sim.place_source(&terrain, cell[0], cell[1], cell[2]),
                1 => {
                    if !terrain.walls.insert(cell) {
                        terrain.walls.remove(&cell);
                    }
                    sim.terrain_changed(&terrain, cell[0], cell[1], cell[2]);
                }
                2 => {
                    sim.advance_in(&terrain, 1 + rng.below(6) as u32, |key| {
                        terrain.loaded.contains(&key)
                    });
                }
                3 => {
                    terrain.loaded.remove(&[col, 0, 0]);
                }
                4 => {
                    terrain.loaded.insert([col, 0, 0]);
                }
                5 => {
                    let section = if rng.below(2) == 0 {
                        WaterSection::default()
                    } else {
                        let index = (cell_index(cell[0], cell[1], cell[2])) as u16;
                        WaterSection::new(vec![(index, 1 + rng.below(7) as u8)], vec![index])
                            .unwrap()
                    };
                    sim.import_section([col, 0, 0], &section).unwrap();
                }
                _ => sim.touch(cell[0], cell[1], cell[2]),
            }
            // Dos consumidores de malla no pueden consumir la suciedad de guardado.
            if rng.below(2) == 0 {
                sim.take_dirty_sections();
            }
            let delta = sim.take_save_sections();
            since_capture.extend(delta.keys().copied());
            pending.extend(delta);
            // La caché candidata equivale a la referencia incluso al no entregar el lote.
            let mut candidate = WaterSaveCache::default();
            for (key, section) in cache.sections() {
                candidate.insert(key, section.clone());
            }
            candidate.apply_delta(pending.clone());
            assert_cache(&sim, &candidate);
            if step % 7 == 0 {
                // Simula rechazo: devuelve las claves y vuelve a leer el estado actual.
                sim.retry_save_sections(since_capture.iter().copied());
            } else if rng.below(3) != 0 {
                cache.apply_delta(std::mem::take(&mut pending));
                since_capture.clear();
                assert_cache(&sim, &cache);
            }
        }
        pending.extend(sim.take_save_sections());
        cache.apply_delta(pending);
        assert_cache(&sim, &cache);
        hash = (hash ^ sim.hash()).wrapping_mul(0x100000001b3);
    }
    println!("1000 guiones, 48000 comparaciones, hash={hash:016x}");
}

#[test]
fn salida_del_frente_y_vaciado_generan_bajas_sin_ensuciar_vecinas_de_malla() {
    let mut sim = WaterSim::new();
    let mut cache = WaterSaveCache::default();
    let key = [0; 3];
    let stored = WaterSection::new(vec![(0, 7)], vec![]).unwrap();
    sim.import_section(key, &stored).unwrap();
    cache.apply_delta(sim.take_save_sections());
    assert_eq!(cache[&key], stored);
    sim.take_dirty_sections();
    sim.import_section(key, &WaterSection::default()).unwrap();
    let delta = sim.take_save_sections();
    assert!(delta[&key].is_empty());
    assert_eq!(cache.apply_delta(delta), BTreeSet::from([[0, 0]]));
    assert!(cache.column([0, 0]).is_none());
    assert!(sim.take_save_sections().is_empty());
    sim.touch(1, 1, 1);
    cache.apply_delta(sim.take_save_sections());
    sim.step(&Terrain {
        loaded: BTreeSet::new(),
        walls: BTreeSet::new(),
    });
    cache.apply_delta(sim.take_save_sections());
    assert!(
        cache.sections().next().is_none(),
        "salir del frente también borra la sección"
    );
}

#[test]
fn cache_por_columna_solo_devuelve_cambios_reales() {
    let mut cache = WaterSaveCache::default();
    let section = WaterSection::new(vec![(5, 23)], vec![5]).unwrap();
    assert_eq!(
        cache.apply_delta([([2, 1, 9], section.clone())]),
        BTreeSet::from([[2, 9]])
    );
    assert!(cache.apply_delta([([2, 1, 9], section.clone())]).is_empty());
    cache.insert([2, 3, 8], section.clone());
    assert_eq!(
        cache.column([2, 9]).unwrap(),
        &BTreeMap::from([(1, section)])
    );
    assert!(cache
        .apply_delta([([99, 0, 0], WaterSection::default())])
        .is_empty());
}

#[test]
fn indice_del_frente_coincide_con_las_claves_almacenadas_en_los_bordes() {
    let mut sim = WaterSim::new();
    let mut cache = WaterSaveCache::default();
    for cell in [
        [1048575, 1, 0],
        [-1048576, 1, 0],
        [0, 1048575, 0],
        [0, 1, -1048576],
        [0, 1, 1048575],
    ] {
        sim.touch(cell[0], cell[1], cell[2]);
        cache.apply_delta(sim.take_save_sections());
        assert_cache(&sim, &cache);
    }
}
