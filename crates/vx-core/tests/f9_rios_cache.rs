//! Pruebas de integración para RD-3: serialización binaria, caché en disco versionada y
//! horneado asíncrono con progreso y cancelación cooperativa de [`RiverNetwork`].

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use vx_core::gen::hydro::cache::{
    BakeError, BakeProgress, BakeStage, CacheSource, RiverCacheError, CACHE_FORMAT_VERSION,
    CACHE_HEADER_LEN, CACHE_MAGIC,
};
use vx_core::gen::hydro::grid::{GridParams, HydroGrid};
use vx_core::gen::hydro::network::{NetworkParams, RiverNetwork, NETWORK_ID, RIVER_THRESHOLD};
use vx_core::gen::hydro::{HydroColumn, HydroLayer};
use vx_core::gen::WorldKind;
use vx_core::world::gen_version_with_hydro;

const SEED: u32 = 20261027;
const SMALL_GRID: GridParams = GridParams {
    cell: 64,
    size: 128,
};

struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn new(tag: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "vx_rd3_{tag}_{}_{}_{}",
            std::process::id(),
            seq,
            nanos
        ));
        fs::create_dir_all(&dir).expect("crear directorio temporal de prueba");
        Self { path: dir }
    }

    fn path(&self) -> &std::path::Path {
        &self.path
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn small_params() -> NetworkParams {
    NetworkParams {
        grid: SMALL_GRID,
        threshold: RIVER_THRESHOLD,
        ..NetworkParams::default()
    }
}

fn checksum_fnv1a64_4lane_test(bytes: &[u8]) -> u64 {
    const P0: u64 = 0x1000_0000_01B3;
    const P1: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut s0 = 0xCBF2_9CE4_8422_2325u64;
    let mut s1 = 0x8422_2325_CBF2_9CE4u64;
    let mut s2 = 0xA5A5_5A5A_1234_5678u64;
    let mut s3 = 0x0F1E_2D3C_4B5A_6978u64;

    let mut chunks = bytes.chunks_exact(32);
    for chunk in &mut chunks {
        let w0 = u64::from_le_bytes([
            chunk[0], chunk[1], chunk[2], chunk[3], chunk[4], chunk[5], chunk[6], chunk[7],
        ]);
        let w1 = u64::from_le_bytes([
            chunk[8], chunk[9], chunk[10], chunk[11], chunk[12], chunk[13], chunk[14], chunk[15],
        ]);
        let w2 = u64::from_le_bytes([
            chunk[16], chunk[17], chunk[18], chunk[19], chunk[20], chunk[21], chunk[22], chunk[23],
        ]);
        let w3 = u64::from_le_bytes([
            chunk[24], chunk[25], chunk[26], chunk[27], chunk[28], chunk[29], chunk[30], chunk[31],
        ]);
        s0 = (s0 ^ w0).wrapping_mul(P0);
        s1 = (s1 ^ w1).wrapping_mul(P0);
        s2 = (s2 ^ w2).wrapping_mul(P0);
        s3 = (s3 ^ w3).wrapping_mul(P0);
    }
    let rem = chunks.remainder();
    let mut tail_words = rem.chunks_exact(8);
    for w in &mut tail_words {
        let v = u64::from_le_bytes([w[0], w[1], w[2], w[3], w[4], w[5], w[6], w[7]]);
        s0 = (s0 ^ v).wrapping_mul(P0);
    }
    for &b in tail_words.remainder() {
        s1 = (s1 ^ u64::from(b)).wrapping_mul(P0);
    }

    let mut h = s0 ^ s1.rotate_left(13) ^ s2.rotate_left(29) ^ s3.rotate_left(47);
    h ^= bytes.len() as u64;
    h = h.wrapping_mul(P1);
    h ^= h >> 30;
    h = h.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    h ^= h >> 27;
    h = h.wrapping_mul(0x94D0_49BB_1331_11EB);
    h ^ (h >> 31)
}

fn resign_checksum(buf: &mut [u8]) {
    let body_end = buf.len() - 8;
    let sum = checksum_fnv1a64_4lane_test(&buf[..body_end]);
    buf[body_end..].copy_from_slice(&sum.to_le_bytes());
}

fn assert_networks_identical(a: &RiverNetwork, b: &RiverNetwork) {
    assert_eq!(a.hash(), b.hash());
    assert_eq!(a.grid().hash(), b.grid().hash());
    assert_eq!(a.world_kind(), b.world_kind());
    assert_eq!(a.seed(), b.seed());
    assert_eq!(a.params(), b.params());
    assert_eq!(a.grid().sea_level(), b.grid().sea_level());
    assert_eq!(a.live_points(), b.live_points());
    assert_eq!(a.lakes(), b.lakes());
    assert_eq!(a.islands(), b.islands());
    assert_eq!(a.forks(), b.forks());

    let mut sa = a.stats();
    let mut sb = b.stats();
    assert_eq!(sa.byte_size, sb.byte_size);
    sa.byte_size = 0;
    sb.byte_size = 0;
    assert_eq!(sa, sb);

    let pts = a.live_points();
    if !pts.is_empty() {
        let step = (pts.len() / 64).max(1);
        for pt in pts.iter().step_by(step) {
            for ox in [-30, -10, -1, 0, 1, 10, 30] {
                let x = pt.x + ox;
                let z = pt.z + ox / 2;
                assert_eq!(a.river_at(x, z), b.river_at(x, z));
                assert_eq!(a.bank_at(x, z), b.bank_at(x, z));
                assert_eq!(a.levee_at(x, z), b.levee_at(x, z));
                assert_eq!(a.column_at(x, z), b.column_at(x, z));
            }
        }
    }
    for (x, z) in [(0, 0), (-1234, 567), (3000, -2500)] {
        assert_eq!(a.column_at(x, z), b.column_at(x, z));
    }
}

#[test]
fn t01_roundtrip_bytes_biomes_y_scenic() {
    let params = small_params();
    for kind in [WorldKind::VerticalBiomes, WorldKind::VerticalScenic] {
        let net = RiverNetwork::bake(kind, SEED, params);
        assert!(net.stats().live_points > 0, "se esperaban ríos en {kind:?}");

        let bytes = net.to_bytes();
        let hdr = RiverNetwork::inspect_cache_header(&bytes).expect("cabecera válida");
        assert_eq!(hdr.format_version, CACHE_FORMAT_VERSION);
        assert_eq!(hdr.network_id, NETWORK_ID.value());
        assert_eq!(hdr.kind, kind);
        assert_eq!(
            hdr.gen_version,
            gen_version_with_hydro(kind, Some(NETWORK_ID))
        );
        assert_eq!(hdr.seed, SEED);
        assert_eq!(hdr.params, params);
        assert_eq!(hdr.grid_hash, net.grid().hash());
        assert_eq!(hdr.net_hash, net.hash());

        let decoded = RiverNetwork::from_bytes(&bytes).expect("decodificación válida");
        assert_networks_identical(&net, &decoded);

        let decoded_for = RiverNetwork::from_bytes_for(&bytes, kind, SEED, params)
            .expect("from_bytes_for válido");
        assert_eq!(decoded_for.hash(), net.hash());
        assert_eq!(
            bytes,
            decoded.to_bytes(),
            "serialización debe ser determinista"
        );
    }
}

#[test]
fn t02_roundtrip_vacio_y_sintetico() {
    let params = NetworkParams {
        grid: GridParams { cell: 32, size: 16 },
        threshold: 12,
        ..NetworkParams::default()
    };
    let empty_net = RiverNetwork::bake(WorldKind::Plain, SEED, params);
    assert_eq!(empty_net.live_points().len(), 0);
    let empty_bytes = empty_net.to_bytes();
    let empty_dec = RiverNetwork::from_bytes(&empty_bytes).expect("red vacía válida");
    assert_networks_identical(&empty_net, &empty_dec);

    let size = 16usize;
    let cell = 32i32;
    let half = (size as i32 * cell) / 2;
    let dem = |x: i32, z: i32| -> i32 {
        let east = (x + half - cell / 2).max(0);
        3 + east / 8 + (z.abs() - cell / 2).max(0) / 12
    };
    let mut h = vec![0i32; size * size];
    for cz in 0..size {
        for cx in 0..size {
            let wx = -half + (cx as i32) * cell + cell / 2;
            let wz = -half + (cz as i32) * cell + cell / 2;
            h[cz * size + cx] = dem(wx, wz);
        }
    }
    let grid = HydroGrid::from_heights(h, params.grid, 5);
    let synth =
        RiverNetwork::bake_with_height_fn(grid, 77, params, WorldKind::VerticalBiomes, 1, &dem);
    assert!(synth.stats().live_points > 0);
    let synth_bytes = synth.to_bytes();
    let synth_dec = RiverNetwork::from_bytes(&synth_bytes).expect("red sintética válida");
    assert_networks_identical(&synth, &synth_dec);
    assert!(matches!(
        synth_dec.column_at(synth.live_points()[0].x, synth.live_points()[0].z),
        HydroColumn::Channel(_)
    ));
}

#[test]
fn t03_rechaza_corrupcion_versiones_y_desajustes_sin_panico() {
    let params = NetworkParams {
        grid: GridParams { cell: 64, size: 64 },
        threshold: 32,
        ..NetworkParams::default()
    };
    let net = RiverNetwork::bake(WorldKind::VerticalBiomes, SEED, params);
    assert!(!net.live_points().is_empty());
    let valid = net.to_bytes();

    // 1) Vacío y truncado
    assert!(matches!(
        RiverNetwork::from_bytes(&[]),
        Err(RiverCacheError::Truncated)
    ));
    assert!(matches!(
        RiverNetwork::from_bytes(&valid[..CACHE_HEADER_LEN - 1]),
        Err(RiverCacheError::Truncated)
    ));
    assert!(matches!(
        RiverNetwork::from_bytes(&valid[..valid.len() - 10]),
        Err(RiverCacheError::Truncated)
    ));

    // 2) Byte extra sobrante
    let mut extra = valid.clone();
    extra.push(0xAA);
    assert!(matches!(
        RiverNetwork::from_bytes(&extra),
        Err(RiverCacheError::Corrupt(_))
    ));

    // 3) Mala magia
    let mut bad_magic = valid.clone();
    bad_magic[0..4].copy_from_slice(b"NOPE");
    assert!(matches!(
        RiverNetwork::from_bytes(&bad_magic),
        Err(RiverCacheError::BadMagic(_))
    ));

    // 4) Versión de formato futura
    let mut bad_fmt = valid.clone();
    bad_fmt[4..6].copy_from_slice(&(CACHE_FORMAT_VERSION + 1).to_le_bytes());
    assert!(matches!(
        RiverNetwork::from_bytes(&bad_fmt),
        Err(RiverCacheError::UnsupportedFormat { .. })
    ));

    let mut v1 = valid.clone();
    v1[4..6].copy_from_slice(&1u16.to_le_bytes());
    assert!(matches!(
        RiverNetwork::from_bytes(&v1),
        Err(RiverCacheError::UnsupportedFormat { .. })
    ));

    // 5) Bit volteado en payload -> checksum inválido
    let mut bitflip = valid.clone();
    let mid = CACHE_HEADER_LEN + 17;
    bitflip[mid] ^= 0x01;
    assert!(matches!(
        RiverNetwork::from_bytes(&bitflip),
        Err(RiverCacheError::ChecksumMismatch { .. })
    ));

    // 6) NETWORK_ID y gen_version distintos (con checksum válido)
    let mut wrong_nid = valid.clone();
    wrong_nid[6] = NETWORK_ID.value().wrapping_add(1);
    resign_checksum(&mut wrong_nid);
    assert!(matches!(
        RiverNetwork::from_bytes(&wrong_nid),
        Err(RiverCacheError::IncompatibleNetworkId { .. })
    ));

    let mut wrong_gen = valid.clone();
    let new_gen = gen_version_with_hydro(WorldKind::VerticalBiomes, Some(NETWORK_ID)) + 1;
    wrong_gen[8..10].copy_from_slice(&new_gen.to_le_bytes());
    resign_checksum(&mut wrong_gen);
    assert!(matches!(
        RiverNetwork::from_bytes(&wrong_gen),
        Err(RiverCacheError::IncompatibleGenVersion { .. })
    ));

    // 7) Desajuste de semilla / tipo / parámetros en from_bytes_for
    assert!(matches!(
        RiverNetwork::from_bytes_for(&valid, WorldKind::VerticalBiomes, SEED + 1, params),
        Err(RiverCacheError::Mismatch(_))
    ));
    assert!(matches!(
        RiverNetwork::from_bytes_for(&valid, WorldKind::VerticalScenic, SEED, params),
        Err(RiverCacheError::Mismatch(_))
    ));
    let mut other_params = params;
    other_params.threshold += 1;
    assert!(matches!(
        RiverNetwork::from_bytes_for(&valid, WorldKind::VerticalBiomes, SEED, other_params),
        Err(RiverCacheError::Mismatch(_))
    ));

    // 8) grid_hash manipulado con checksum válido
    let mut wrong_ghash = valid.clone();
    wrong_ghash[44] ^= 0xFF;
    resign_checksum(&mut wrong_ghash);
    assert!(matches!(
        RiverNetwork::from_bytes(&wrong_ghash),
        Err(RiverCacheError::HashMismatch {
            field: "grid_hash",
            ..
        })
    ));

    // 9) net_hash manipulado con checksum válido
    let mut wrong_nhash = valid.clone();
    wrong_nhash[52] ^= 0xFF;
    resign_checksum(&mut wrong_nhash);
    assert!(matches!(
        RiverNetwork::from_bytes(&wrong_nhash),
        Err(RiverCacheError::HashMismatch {
            field: "net_hash",
            ..
        })
    ));

    // 10) Dirección D8 inválida dentro de HydroGrid con checksum válido -> sin pánico
    let cells = params.grid.size * params.grid.size;
    let dir_offset = CACHE_HEADER_LEN + cells * 4;
    let mut bad_dir = valid.clone();
    bad_dir[dir_offset] = 99;
    resign_checksum(&mut bad_dir);
    assert!(matches!(
        RiverNetwork::from_bytes(&bad_dir),
        Err(RiverCacheError::Corrupt(_))
    ));

    // 11) Flujo inválido en RiverPoint con checksum válido -> sin pánico
    let points_offset = CACHE_HEADER_LEN + cells * 9 + 76 + 4;
    let mut bad_flow = valid.clone();
    bad_flow[points_offset + 28] = 8;
    resign_checksum(&mut bad_flow);
    assert!(matches!(
        RiverNetwork::from_bytes(&bad_flow),
        Err(RiverCacheError::Corrupt(_))
    ));

    // 12) downstream fuera de rango con checksum válido -> sin pánico
    let mut bad_down = valid.clone();
    let bad_idx = (net.live_points().len() as u32) + 5;
    bad_down[points_offset + 24..points_offset + 28].copy_from_slice(&bad_idx.to_le_bytes());
    resign_checksum(&mut bad_down);
    assert!(matches!(
        RiverNetwork::from_bytes(&bad_down),
        Err(RiverCacheError::Corrupt(_))
    ));

    // 13) Corrupción en los índices espaciales (`river_index`) con checksum válido -> sin pánico
    let idx_offset = points_offset + net.live_points().len() * 30;
    let mut bad_sub_div = valid.clone();
    bad_sub_div[idx_offset] = 0;
    resign_checksum(&mut bad_sub_div);
    assert!(matches!(
        RiverNetwork::from_bytes(&bad_sub_div),
        Err(RiverCacheError::Corrupt(_))
    ));

    let mut bad_tbl_kind = valid.clone();
    bad_tbl_kind[idx_offset + 2] = 9;
    resign_checksum(&mut bad_tbl_kind);
    assert!(matches!(
        RiverNetwork::from_bytes(&bad_tbl_kind),
        Err(RiverCacheError::Corrupt(_))
    ));

    // Último u32 del índice de elementos fluviales fuera de rango
    let mut bad_pt_ref = valid.clone();
    let last_pt_off = bad_pt_ref.len() - 8 - 4;
    let bad_ref_val = (net.live_points().len() as u32) + 100;
    bad_pt_ref[last_pt_off..last_pt_off + 4].copy_from_slice(&bad_ref_val.to_le_bytes());
    resign_checksum(&mut bad_pt_ref);
    assert!(matches!(
        RiverNetwork::from_bytes(&bad_pt_ref),
        Err(RiverCacheError::Corrupt(_))
    ));

    // `sub_offsets` no monótono en `river_index` (en `SparseU16` empieza tras 12 + 12 + macro_dir + macro_cells)
    let mut bad_sub_off = valid;
    let table_kind = bad_sub_off[idx_offset + 2];
    if table_kind == 1 {
        let dir_len = u32::from_le_bytes([
            bad_sub_off[idx_offset + 16],
            bad_sub_off[idx_offset + 17],
            bad_sub_off[idx_offset + 18],
            bad_sub_off[idx_offset + 19],
        ]) as usize;
        let cells_len = u32::from_le_bytes([
            bad_sub_off[idx_offset + 20],
            bad_sub_off[idx_offset + 21],
            bad_sub_off[idx_offset + 22],
            bad_sub_off[idx_offset + 23],
        ]) as usize;
        let off0 = idx_offset + 24 + dir_len * 2 + cells_len * 2;
        bad_sub_off[off0..off0 + 4].copy_from_slice(&1u32.to_le_bytes());
        resign_checksum(&mut bad_sub_off);
        assert!(matches!(
            RiverNetwork::from_bytes(&bad_sub_off),
            Err(RiverCacheError::Corrupt(_))
        ));
    }

    // Verificar también la magia exportada
    assert_eq!(CACHE_MAGIC, *b"VXRN");
}

#[test]
fn t04_cache_en_disco_miss_hit_y_recuperacion() {
    let dir = TempDirGuard::new("disk");
    let params = small_params();
    let expected = RiverNetwork::bake(WorldKind::VerticalBiomes, SEED, params);

    let mut stages_cold = Vec::new();
    let cold = RiverNetwork::load_or_bake_cached(
        dir.path(),
        WorldKind::VerticalBiomes,
        SEED,
        params,
        |p| stages_cold.push(p),
    );
    assert_eq!(cold.source, CacheSource::BakedFresh { cache_saved: true });
    let cache_path = cold.cache_path.clone().expect("ruta de caché informada");
    assert!(cache_path.is_file());
    assert_eq!(cold.network.hash(), expected.hash());
    assert_eq!(
        stages_cold.last().map(|p| (p.stage, p.permille)),
        Some((BakeStage::Done, 1000))
    );

    // Sin archivos `.tmp` residuales
    for entry in fs::read_dir(dir.path()).expect("leer dir caché") {
        let name = entry.expect("entrada dir").file_name();
        let s = name.to_string_lossy();
        assert!(!s.contains(".tmp."), "archivo temporal residual: {s}");
    }

    // Segunda carga: CacheHit idéntico
    let mut stages_warm = Vec::new();
    let warm = RiverNetwork::load_or_bake_cached(
        dir.path(),
        WorldKind::VerticalBiomes,
        SEED,
        params,
        |p| stages_warm.push(p),
    );
    assert_eq!(warm.source, CacheSource::CacheHit);
    assert_networks_identical(&cold.network, &warm.network);
    assert_eq!(
        stages_warm.last().map(|p| (p.stage, p.permille)),
        Some((BakeStage::Done, 1000))
    );

    // Semilla o parámetros distintos usan otra ruta y no colisionan
    let path_other_seed =
        RiverNetwork::cache_file_path(dir.path(), WorldKind::VerticalBiomes, SEED + 1, params);
    assert_ne!(path_other_seed, cache_path);

    // Corromper la caché en disco: debe hacer fallback silencioso y regenerar archivo sano
    fs::write(&cache_path, b"corrupto").expect("sobrescribir caché corrupta");
    let recovered = RiverNetwork::load_or_bake_cached(
        dir.path(),
        WorldKind::VerticalBiomes,
        SEED,
        params,
        |_| {},
    );
    assert_eq!(
        recovered.source,
        CacheSource::BakedFresh { cache_saved: true }
    );
    assert_networks_identical(&expected, &recovered.network);

    let after_recovery = RiverNetwork::load_or_bake_cached(
        dir.path(),
        WorldKind::VerticalBiomes,
        SEED,
        params,
        |_| {},
    );
    assert_eq!(after_recovery.source, CacheSource::CacheHit);
    assert_networks_identical(&expected, &after_recovery.network);
}

#[test]
fn t05_progreso_monotono_y_horneado_asincrono() {
    let params = small_params();
    let ref_1t = RiverNetwork::bake_with_threads(WorldKind::VerticalScenic, SEED, params, 1);
    let ref_4t = RiverNetwork::bake_with_threads(WorldKind::VerticalScenic, SEED, params, 4);
    assert_eq!(ref_1t.hash(), ref_4t.hash());

    let mut seen_sync = Vec::new();
    let sync_net = RiverNetwork::bake_with_progress(WorldKind::VerticalScenic, SEED, params, |p| {
        seen_sync.push(p)
    });
    assert_eq!(sync_net.hash(), ref_1t.hash());
    assert!(!seen_sync.is_empty());
    let mut prev = 0u16;
    for p in &seen_sync {
        assert!(
            p.permille >= prev,
            "permille retrocedió: {prev} -> {}",
            p.permille
        );
        assert!(p.permille <= 1000);
        prev = p.permille;
    }
    assert_eq!(
        seen_sync.last().map(|p| (p.stage, p.permille)),
        Some((BakeStage::Done, 1000))
    );

    let dir = TempDirGuard::new("async");
    let logged: Arc<Mutex<Vec<BakeProgress>>> = Arc::new(Mutex::new(Vec::new()));
    let logged_cb = Arc::clone(&logged);
    let mut handle = RiverNetwork::load_or_bake_async_with_callback(
        Some(dir.path().to_path_buf()),
        WorldKind::VerticalScenic,
        SEED,
        params,
        move |p| {
            logged_cb.lock().expect("lock log").push(p);
        },
    );

    // Progreso consultable sin bloquear hasta finalizar
    while !handle.is_finished() {
        let p = handle.progress();
        assert!(p.permille <= 1000);
        std::thread::sleep(Duration::from_millis(5));
    }
    let async_outcome = handle
        .try_take()
        .expect("ya terminado")
        .expect("horneado asíncrono exitoso");
    assert_eq!(
        async_outcome.source,
        CacheSource::BakedFresh { cache_saved: true }
    );
    assert_networks_identical(&ref_1t, &async_outcome.network);

    let events = logged.lock().expect("lock events");
    let mut prev_async = 0u16;
    for p in events.iter() {
        assert!(p.permille >= prev_async);
        prev_async = p.permille;
    }
    assert_eq!(
        events.last().map(|p| (p.stage, p.permille)),
        Some((BakeStage::Done, 1000))
    );

    // Segunda ejecución asíncrona debe dar CacheHit
    let hit_handle = RiverNetwork::load_or_bake_async(
        Some(dir.path().to_path_buf()),
        WorldKind::VerticalScenic,
        SEED,
        params,
    );
    let hit_outcome = hit_handle.join().expect("join cache hit");
    assert_eq!(hit_outcome.source, CacheSource::CacheHit);
    assert_networks_identical(&ref_1t, &hit_outcome.network);
}

#[test]
fn t06_cancelacion_cooperativa() {
    let params = small_params();
    let cancel_now = AtomicBool::new(true);
    let res = RiverNetwork::bake_cancellable(
        WorldKind::VerticalBiomes,
        SEED,
        params,
        2,
        &cancel_now,
        |_| {},
    );
    assert!(res.is_err(), "debe devolver BakeCancelled si cancel=true");

    // Cancelación en caliente sobre el hilo en segundo plano
    let big_params = NetworkParams {
        grid: GridParams {
            cell: 64,
            size: 256,
        },
        threshold: RIVER_THRESHOLD,
        ..NetworkParams::default()
    };
    let handle = RiverNetwork::bake_async(WorldKind::VerticalScenic, SEED, big_params);
    handle.cancel();
    match handle.join() {
        Err(BakeError::Cancelled) => {}
        Ok(done) => assert_eq!(done.network.seed(), SEED),
        Err(BakeError::WorkerPanicked) => panic!("el worker no debe entrar en pánico al cancelar"),
    }
}
