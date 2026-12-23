use super::*;
use crate::water::{WaterSim, WaterTerrain};
use crate::world::WorldSpec;
use crate::{idx, AIR, STONE, WATER};

fn world() -> WorldKey {
    WorldSpec::new(WorldKind::Plain, 42).key()
}

fn small() -> EditLog {
    let mut log = EditLog::new(world());
    log.set_column_water(
        [1, -2],
        100,
        BTreeMap::from([(
            1,
            WaterSection::new(vec![(0, 23), (3, 7)], vec![0, 3, 4]).unwrap(),
        )]),
    )
    .unwrap();
    log
}

#[test]
fn golden_v3_y_ambas_idas_y_vueltas() {
    #[rustfmt::skip]
    let expected = [
        0x56,0x58,0x45,0x44,3,0,42,0,0,0,0,1,0,0,0,0,0,95,0,0,0,3,0,
        1, 2,3,100,0,0, 1,2,2,0,23,3,7,3,0,3,1,
    ];
    let log = small();
    assert_eq!(log.encode(), expected);
    let decoded = EditLog::decode(&expected, &world()).unwrap();
    assert_eq!(decoded, log);
    assert_eq!(decoded.encode(), expected);
    assert_eq!(decoded.cell_count(), 0, "columna solo con agua");
}

#[test]
fn sin_agua_conserva_bytes_y_version_minima_v1_v2() {
    let mut log = EditLog::new(world());
    log.push_section(
        [0, 0],
        0,
        1,
        SectionBody::delta([([0; 3], CellParts::from_block(STONE))]).unwrap(),
    );
    for version in [1, 2] {
        if version == 2 {
            log.set_column_events(
                [0, 0],
                1,
                vec![PendingEvent {
                    at_tick: 9,
                    kind: 0,
                    sy: 0,
                    cell: 2,
                    payload: 0,
                }],
            )
            .unwrap();
        }
        let old = log.encode();
        assert_eq!(old[4], version);
        assert_eq!(EditLog::decode(&old, &world()).unwrap(), log);
        log.set_column_water(
            [0, 0],
            1,
            BTreeMap::from([(0, WaterSection::new(vec![(0, 7)], vec![]).unwrap())]),
        )
        .unwrap();
        assert_eq!(log.effective_version(), 3);
        log.set_column_water([0, 0], 1, BTreeMap::new()).unwrap();
        assert_eq!(log.encode(), old);
    }
}

#[test]
fn diez_mil_entradas_v3_invalidas_sin_panico() {
    let bytes = small().encode();
    for n in 0..10_000usize {
        let mut bad = bytes.clone();
        match n % 10 {
            0 => bad.truncate((n / 10) % bytes.len()),
            1 => bad[33] = 32 + (n % 224) as u8, // bits no definidos
            2 => bad[33] = 0,                    // override cero
            3 => bad[34] = 0,                    // índice duplicado
            4 => bad[38] = 0,                    // frente duplicado
            5 => bad[30] = 6,                    // sy=3, fuera del mundo Plain
            6 => bad[29] = 65,                   // tope de secciones
            7 => bad[5] = 1,                     // hueco reservado
            8 => bad.extend_from_slice(&[0]),
            _ => {
                bad[31] = 0x80;
                bad[32] = 0;
            } // varint sobrelongado
        }
        let result = std::panic::catch_unwind(|| EditLog::decode(&bad, &world()));
        assert!(result.is_ok(), "pánico en entrada {n}");
        assert!(result.unwrap().is_err(), "entrada {n} aceptada: {bad:?}");
    }
}

#[test]
fn valida_agua_antes_de_publicarla() {
    for cells in [
        vec![(32768, 7)],
        vec![(1, 7), (1, 8)],
        vec![(0, 0)],
        vec![(0, 32)],
    ] {
        assert!(WaterSection::new(cells, vec![]).is_err());
    }
    assert!(WaterSection::new(vec![], vec![2, 1]).is_err());
    let mut log = EditLog::new(world());
    assert!(log
        .set_column_water(
            [0, 0],
            0,
            BTreeMap::from([(3, WaterSection::new(vec![(0, 7)], vec![]).unwrap())])
        )
        .is_err());
    assert!(log.is_empty());
}

/// Estanque de agua finita sobre una plataforma. La pared rota comunica con una caída.
struct Dam {
    broken: bool,
}
impl WaterTerrain for Dam {
    fn block(&self, x: i32, y: i32, z: i32) -> BlockId {
        if !(0..32).contains(&x)
            || !(0..32).contains(&y)
            || !(0..32).contains(&z)
            || y == 0
            || (y == 3 && (7..15).contains(&x) && (7..15).contains(&z))
            || (y == 4 && (x == 7 || z == 7 || z == 14 || (x == 14 && !(self.broken && z == 10))))
        {
            STONE
        } else {
            AIR
        }
    }
}

#[test]
fn presa_rota_cierra_reabre_y_continua_identica_con_presupuesto_y_resto() {
    let mut original = WaterSim::with_cap(17);
    let cells = (8..14)
        .flat_map(|z| (8..14).map(move |x| (idx(x, 4, z) as u16, 7)))
        .collect();
    original
        .import_section([0; 3], &WaterSection::new(cells, vec![]).unwrap())
        .unwrap();
    assert!(!original.is_active());
    let before = original.hash();
    original.terrain_changed(&Dam { broken: true }, 14, 4, 10);
    original.advance(&Dam { broken: true }, 13);
    let mut log = EditLog::new(world());
    let sections = original
        .export_sections()
        .into_iter()
        .map(|(key, s)| {
            assert_eq!([key[0], key[2]], [0, 0]);
            (key[1], s)
        })
        .collect();
    log.set_column_water([0, 0], 13, sections).unwrap();
    let bytes = log.encode();
    let path = std::env::temp_dir().join(format!("water-dam-{}", std::process::id()));
    std::fs::create_dir(&path).unwrap();
    let store = super::store::RegionStore::open(&path, world()).unwrap();
    store
        .update_region(
            [0, 0],
            vec![super::store::ColumnUpdate {
                column: [0, 0],
                edits: log.column([0, 0]).cloned(),
            }],
        )
        .unwrap();
    store
        .checkpoint_water(13, original.tick_remainder())
        .unwrap();
    drop(store);
    // Otra sesión de disco y otro WaterSim; el oráculo continuo sigue vivo aparte.
    let store = super::store::RegionStore::open(&path, world()).unwrap();
    let log = store.read_region([0, 0]).unwrap().0;
    let remainder = store.water_remainder().unwrap();
    drop(store);
    std::fs::remove_dir_all(&path).unwrap();
    let mut restored = WaterSim::with_cap(17);
    restored.set_tick_remainder(remainder).unwrap();
    for (&sy, section) in log.column([0, 0]).unwrap().water() {
        restored.import_section([0, sy, 0], section).unwrap();
    }
    assert_eq!(original.hash(), restored.hash());
    assert_ne!(original.hash(), before, "la presa ya empezó a vaciarse");
    for _ in 0..250 {
        original.advance(&Dam { broken: true }, 1);
        restored.advance(&Dam { broken: true }, 1);
        assert_eq!(original.hash(), restored.hash());
        assert_eq!(original.export_sections(), restored.export_sections());
    }
    println!(
        "presa_v3_bytes={} hash_final={:016x}",
        bytes.len(),
        restored.hash()
    );
}

#[test]
fn oceano_quieto_cero_bytes_de_agua_y_v1() {
    struct Ocean;
    impl WaterTerrain for Ocean {
        fn block(&self, _: i32, _: i32, _: i32) -> BlockId {
            WATER
        }
    }
    let sim = WaterSim::new();
    assert_ne!(sim.cell(&Ocean, 4, 4, 4), 0);
    assert!(sim.export_sections().is_empty());
    let log = EditLog::new(world());
    assert_eq!(log.encode()[4], 1);
    assert_eq!(log.encode().len(), 24);
}

#[test]
fn importar_sustituye_capa_agrega_frente_y_error_no_muta() {
    let mut sim = WaterSim::new();
    sim.import_section(
        [0; 3],
        &WaterSection::new(vec![(7, 23)], vec![6, 7]).unwrap(),
    )
    .unwrap();
    sim.import_section([0; 3], &WaterSection::new(vec![(2, 7)], vec![2]).unwrap())
        .unwrap();
    assert_eq!(sim.export_sections()[&[0; 3]].cells(), &[(2, 7)]);
    assert_eq!(sim.export_sections()[&[0; 3]].active(), &[2, 6, 7]);
    let before = sim.hash();
    assert!(sim
        .import_section([i32::MAX, 0, 0], &WaterSection::default())
        .is_err());
    assert_eq!(before, sim.hash());
    assert!(sim.set_tick_remainder(5).is_err());
}

#[test]
fn manifiesto_global_y_columna_solo_agua_sobreviven_dos_aperturas() {
    use super::store::{ColumnUpdate, RegionStore};
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let path = std::env::temp_dir().join(format!(
        "water-manifest-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir(&path).unwrap();
    let store = RegionStore::open(&path, world()).unwrap();
    let log = small();
    store
        .update_region(
            [0, -1],
            vec![ColumnUpdate {
                column: [1, -2],
                edits: log.column([1, -2]).cloned(),
            }],
        )
        .unwrap();
    store.checkpoint_water(100, 3).unwrap();
    assert!(store.checkpoint_water(101, 5).is_err());
    drop(store);
    let store = RegionStore::open(&path, world()).unwrap();
    assert_eq!(store.water_remainder(), Some(3));
    assert_eq!(store.disk_reads(), 0);
    assert_eq!(store.max_tick(), 100);
    assert_eq!(store.read_region([0, -1]).unwrap().0, log);
    drop(store);
    // Incluso con checksum correcto, un resto fuera de rango es un error de carga.
    let manifest = path.join("world.vxed");
    let mut bytes = std::fs::read(&manifest).unwrap();
    bytes[13] = 5;
    let end = bytes.len() - 8;
    let hash = fnv1a64(&bytes[..end]);
    bytes[end..].copy_from_slice(&hash.to_le_bytes());
    std::fs::write(&manifest, bytes).unwrap();
    assert!(RegionStore::open(&path, world()).is_err());
    std::fs::remove_dir_all(&path).unwrap();
}

#[test]
fn el_reloj_del_worker_solo_responde_a_una_peticion_explicita() {
    use super::io::{IoRequest, IoResponse, IoWorker};
    let path = std::env::temp_dir().join(format!("water-worker-clock-{}", std::process::id()));
    std::fs::create_dir(&path).unwrap();
    let worker = IoWorker::open(path.clone(), world()).unwrap();
    worker.try_send(IoRequest::Read([0, 0])).unwrap();
    assert!(
        matches!(worker.recv().unwrap(), IoResponse::Read { .. }),
        "sin respuesta extra al abrir"
    );
    worker.try_send(IoRequest::ReadWaterClock).unwrap();
    assert!(matches!(
        worker.recv().unwrap(),
        IoResponse::WaterClock(None)
    ));
    worker
        .try_send(IoRequest::WaterCheckpoint {
            tick: 9,
            remainder: 4,
        })
        .unwrap();
    assert!(matches!(
        worker.recv().unwrap(),
        IoResponse::Checkpointed { tick: 9 }
    ));
    worker.finish().unwrap();
    let worker = IoWorker::open(path.clone(), world()).unwrap();
    worker.try_send(IoRequest::ReadWaterClock).unwrap();
    assert!(matches!(
        worker.recv().unwrap(),
        IoResponse::WaterClock(Some(4))
    ));
    worker.finish().unwrap();
    std::fs::remove_dir_all(path).unwrap();
}

#[test]
fn lector_v3_rechaza_desbordamientos_duplicados_y_topes_de_capa_y_frente() {
    let header = small().encode()[..29].to_vec();
    for body in [
        vec![1, 2, 2, 0, 7, 0, 7, 0],           // celda repetida
        vec![1, 2, 1, 128, 128, 2, 7, 0],       // primer índice 32768
        vec![1, 2, 2, 255, 255, 1, 7, 1, 7, 0], // delta que supera el final
        vec![1, 2, 129, 128, 2],                // 32769 celdas
        vec![1, 2, 0, 129, 128, 2],             // 32769 índices activos
        vec![1, 2, 0, 2, 255, 255, 1, 1],       // frente que supera el final
        vec![2, 2, 1, 0, 7, 0, 2, 1, 0, 7, 0],  // secciones repetidas
        vec![1, 2, 0, 0],                       // sección sin capa ni frente
    ] {
        let mut bytes = header.clone();
        bytes.extend_from_slice(&body);
        assert!(EditLog::decode(&bytes, &world()).is_err(), "{body:?}");
    }
    let mut empty = EditLog::new(world()).encode();
    empty[4] = 3;
    assert!(EditLog::decode(&empty, &world()).is_err());
}
