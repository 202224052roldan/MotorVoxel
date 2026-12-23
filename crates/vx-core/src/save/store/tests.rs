use super::*;
use crate::boxels::CellParts;
use crate::gen::WorldKind;
use crate::save::SectionBody;
use crate::world::WorldSpec;
use crate::{STONE, WOOD};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};

struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/tmp");
        fs::create_dir_all(&root).unwrap();
        loop {
            let path = root.join(format!(
                "p4-store-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("directorio temporal: {e}"),
            }
        }
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn world() -> WorldKey {
    WorldSpec::new(WorldKind::Plain, 42).key()
}
fn column_log(column: [i32; 2], tick: u64) -> EditLog {
    let mut log = EditLog::new(world());
    log.push_section(
        column,
        1,
        tick,
        SectionBody::delta((0..100u32).map(|i| {
            let pos = (i * 197 + tick as u32) % 32768;
            let local = [
                (pos & 31) as u8,
                ((pos >> 10) & 31) as u8,
                ((pos >> 5) & 31) as u8,
            ];
            (
                local,
                CellParts::from_block(if i % 2 == 0 { STONE } else { WOOD }),
            )
        }))
        .unwrap(),
    );
    log
}

#[test]
fn mil_columnas_de_cien_ediciones_conservan_bytes_hash_y_relojes() {
    let temp = Temp::new();
    let store = RegionStore::open(&temp.0, world()).unwrap();
    let mut original = EditLog::new(world());
    let mut batches: BTreeMap<RegionCoord, Vec<ColumnUpdate>> = BTreeMap::new();
    for index in 0..1000i32 {
        let col = [index / 32, index % 32];
        let log = column_log(col, 1000 + index as u64);
        let edits = log.column(col).cloned();
        original.columns.extend(log.columns);
        batches
            .entry(region_of(col))
            .or_default()
            .push(ColumnUpdate { column: col, edits });
    }
    for (region, updates) in &batches {
        store.update_region(*region, updates.clone()).unwrap();
    }
    let reopened = RegionStore::open(&temp.0, world()).unwrap();
    assert_eq!(reopened.max_tick(), 1999);
    let mut restored = EditLog::new(world());
    for region in batches.keys() {
        restored
            .columns
            .extend(reopened.read_region(*region).unwrap().0.columns);
    }
    assert_eq!(restored.cell_count(), 100_000);
    assert_eq!(restored.content_hash(), original.content_hash());
    assert!(restored.encode() == original.encode());
}

#[test]
fn reemplazar_y_borrar_una_columna_conserva_las_vecinas() {
    let temp = Temp::new();
    let store = RegionStore::open(&temp.0, world()).unwrap();
    let a = [-1, -16];
    let b = [-2, -15];
    assert_eq!(region_of(a), [-1, -1]);
    for (col, tick) in [(a, 7), (b, 9), (a, 11)] {
        store
            .update_region(
                [-1, -1],
                vec![ColumnUpdate {
                    column: col,
                    edits: column_log(col, tick).column(col).cloned(),
                }],
            )
            .unwrap();
    }
    let (log, _) = store.read_region([-1, -1]).unwrap();
    assert_eq!(log.last_tick(a), Some(11));
    assert_eq!(log.last_tick(b), Some(9));
    store
        .update_region(
            [-1, -1],
            vec![ColumnUpdate {
                column: a,
                edits: None,
            }],
        )
        .unwrap();
    let (log, _) = store.read_region([-1, -1]).unwrap();
    assert!(log.column(a).is_none());
    assert_eq!(log.last_tick(b), Some(9));
}

#[test]
fn mil_doscientos_ficheros_corruptos_se_rechazan_sin_panico() {
    let temp = Temp::new();
    let store = RegionStore::open(&temp.0, world()).unwrap();
    let valid = encode_region([0, 0], &column_log([0, 0], 7), &world()).unwrap();
    let path = store.region_path([0, 0]);
    let mut rng = 0x1234_5678_9abc_def0u64;
    for index in 0..1200usize {
        let mut bytes = valid.clone();
        match index % 4 {
            0 => bytes.truncate(index % valid.len()),
            1 => {
                for byte in &mut bytes {
                    rng ^= rng << 13;
                    rng ^= rng >> 7;
                    rng ^= rng << 17;
                    *byte = rng as u8;
                }
            }
            2 => bytes[4] = 2,
            _ => {
                let at = (index * 197) % bytes.len();
                bytes[at] ^= 1;
            }
        }
        fs::write(&path, &bytes).unwrap();
        assert!(store.read_region([0, 0]).is_err(), "caso corrupto {index}");
    }
    fs::write(&path, valid).unwrap();
    assert!(RegionStore::open(&temp.0, WorldSpec::new(WorldKind::Plain, 99).key()).is_err());
    assert!(store.read_region([0, 0]).is_ok());
}

#[test]
fn cortar_tras_sync_y_antes_de_rename_conserva_el_estado_anterior() {
    let temp = Temp::new();
    let store = RegionStore::open(&temp.0, world()).unwrap();
    let old = column_log([0, 0], 7);
    store
        .update_region(
            [0, 0],
            vec![ColumnUpdate {
                column: [0, 0],
                edits: old.column([0, 0]).cloned(),
            }],
        )
        .unwrap();
    let path = store.region_path([0, 0]);
    let old_bytes = fs::read(&path).unwrap();
    let newer = encode_region([0, 0], &column_log([0, 0], 9), &world()).unwrap();
    assert!(atomic_write(&path, &newer, || Err(io::Error::other("corte simulado"))).is_err());
    assert_eq!(fs::read(&path).unwrap(), old_bytes);
    assert_eq!(
        store.read_region([0, 0]).unwrap().0.content_hash(),
        old.content_hash()
    );
    let orphan = temp.0.join("r.0.0.vxrg.tmp");
    assert!(orphan.exists());
    let reopened = RegionStore::open(&temp.0, world()).unwrap();
    assert!(!orphan.exists());
    assert_eq!(
        reopened.read_region([0, 0]).unwrap().0.last_tick([0, 0]),
        Some(7)
    );
}

#[test]
fn otro_mundo_no_modifica_ni_limpia_el_guardado() {
    let temp = Temp::new();
    let store = RegionStore::open(&temp.0, world()).unwrap();
    let manifest = fs::read(temp.0.join("world.vxed")).unwrap();
    let orphan = temp.0.join("r.0.0.vxrg.tmp");
    fs::write(&orphan, b"escritura interrumpida").unwrap();
    let wrong = WorldSpec::new(WorldKind::Plain, 999).key();
    assert!(matches!(
        RegionStore::open(&temp.0, wrong),
        Err(StoreError::Codec(SaveError::ForeignWorld { .. }))
    ));
    assert_eq!(fs::read(temp.0.join("world.vxed")).unwrap(), manifest);
    assert!(orphan.exists());
    assert!(store.read_region([0, 0]).unwrap().0.is_empty());
    RegionStore::open(&temp.0, world()).unwrap();
    assert!(!orphan.exists());
}

#[test]
fn una_region_corrupta_se_valida_al_pedirla_y_no_impide_arrancar() {
    let temp = Temp::new();
    let store = RegionStore::open(&temp.0, world()).unwrap();
    fs::write(store.region_path([8, -2]), b"VXRG").unwrap();
    let reopened = RegionStore::open(&temp.0, world()).unwrap();
    assert_eq!(reopened.disk_reads(), 0);
    assert!(reopened.read_region([8, -2]).is_err());
    assert!(reopened.read_region([0, 0]).unwrap().0.is_empty());
    assert_eq!(fs::read(store.region_path([8, -2])).unwrap(), b"VXRG");
}

#[test]
fn el_reloj_versionado_se_recupera_sin_leer_regiones() {
    let temp = Temp::new();
    let store = RegionStore::open(&temp.0, world()).unwrap();
    store.checkpoint(12345).unwrap();
    for i in 0..1000 {
        fs::write(store.region_path([i, 0]), b"corrupta pero no solicitada").unwrap();
    }
    let reopened = RegionStore::open(&temp.0, world()).unwrap();
    assert_eq!(reopened.max_tick(), 12345);
    assert_eq!(reopened.disk_reads(), 0);
    assert_eq!(reopened.cached_regions(), 0);
    assert!(fs::read(temp.0.join("world.vxed"))
        .unwrap()
        .starts_with(b"VXWM\x01"));
}

#[test]
fn la_cache_evita_relecturas_y_solo_reemplaza_datos_durables() {
    let temp = Temp::new();
    let store = RegionStore::open(&temp.0, world()).unwrap();
    for tick in 1..10 {
        store
            .update_region(
                [0, 0],
                vec![ColumnUpdate {
                    column: [0, 0],
                    edits: column_log([0, 0], tick).column([0, 0]).cloned(),
                }],
            )
            .unwrap();
    }
    assert_eq!(store.disk_reads(), 1);
    assert_eq!(
        store.read_region([0, 0]).unwrap().0.last_tick([0, 0]),
        Some(9)
    );
    assert_eq!(store.disk_reads(), 1);
    assert_eq!(
        RegionStore::open(&temp.0, world())
            .unwrap()
            .read_region([0, 0])
            .unwrap()
            .0
            .last_tick([0, 0]),
        Some(9)
    );
}

#[test]
fn la_cache_lru_tiene_tope_de_dieciséis_regiones() {
    let temp = Temp::new();
    let store = RegionStore::open(&temp.0, world()).unwrap();
    for i in 0..1000 {
        store.read_region([i, 0]).unwrap();
        assert!(store.cached_regions() <= CACHE_REGIONS);
    }
    assert_eq!(store.cached_regions(), 16);
    assert_eq!(store.disk_reads(), 1000);
    store.read_region([999, 0]).unwrap();
    assert_eq!(store.disk_reads(), 1000);
    store.read_region([0, 0]).unwrap();
    assert_eq!(store.disk_reads(), 1001);
}

#[test]
fn un_corte_de_manifiesto_conserva_el_reloj_anterior() {
    let temp = Temp::new();
    let store = RegionStore::open(&temp.0, world()).unwrap();
    store.checkpoint(10).unwrap();
    let path = temp.0.join("world.vxed");
    assert!(atomic_write(&path, &encode_manifest(world(), 20), || Err(
        io::Error::other("corte")
    ))
    .is_err());
    let reopened = RegionStore::open(&temp.0, world()).unwrap();
    assert_eq!(reopened.max_tick(), 10);
    assert!(!temp.0.join("world.vxed.tmp").exists());
}

#[test]
fn manifiesto_legado_preserva_ticks_y_migra_al_hacer_checkpoint() {
    let temp = Temp::new();
    fs::write(temp.0.join("world.vxed"), EditLog::new(world()).encode()).unwrap();
    fs::write(
        temp.0.join("r.0.0.vxrg"),
        encode_region([0, 0], &column_log([0, 0], 99), &world()).unwrap(),
    )
    .unwrap();
    let store = RegionStore::open(&temp.0, world()).unwrap();
    assert_eq!(store.disk_reads(), 0);
    assert_eq!(
        store.read_region([0, 0]).unwrap().0.last_tick([0, 0]),
        Some(99)
    );
    store.checkpoint(store.max_tick()).unwrap();
    let reopened = RegionStore::open(&temp.0, world()).unwrap();
    assert_eq!(reopened.max_tick(), 99);
    assert_eq!(reopened.disk_reads(), 0);
}
