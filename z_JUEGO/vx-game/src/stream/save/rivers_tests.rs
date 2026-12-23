use super::*;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use vx_core::gen::{generate_column_shaped_with, ChannelStub, HydroLayer, WorldKind};
use vx_core::save::io::IoWorker;
use vx_core::world::WorldSpec;
use vx_jobs::{Job, JobResult};

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/tmp");
        fs::create_dir_all(&root).expect("directorio temporal en target/tmp");
        loop {
            let path = root.join(format!(
                "f9-rivers-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("no se pudo crear el directorio temporal: {error}"),
            }
        }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn receive_column(
    streamer: &Streamer,
) -> (
    Vec<Arc<Section>>,
    Vec<Option<Arc<vx_core::boxels::ShapeSection>>>,
) {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if let Some(result) = streamer.jobs.try_recv() {
            match result {
                JobResult::ColumnGeneratedShaped {
                    sections, shapes, ..
                } => return (sections, shapes),
                JobResult::ColumnGenerated { sections, .. } => {
                    let len = sections.len();
                    return (sections, vec![None; len]);
                }
                _ => panic!("resultado inesperado del pool"),
            }
        }
        assert!(Instant::now() < deadline, "el pool no respondió a tiempo");
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn clave_de_mundo_cambia_con_capa_y_se_mantiene_sin_ella() {
    let seed = 20_261_027;
    let stub = ChannelStub::new(seed);

    let base = WorldSpec::new(WorldKind::VerticalBiomes, seed).key();
    let without_layer = WorldSpec::with_hydro(WorldKind::VerticalBiomes, seed, None).key();
    let with_layer = WorldSpec::with_hydro(WorldKind::VerticalBiomes, seed, Some(&stub)).key();

    assert_eq!(without_layer, base);
    assert_ne!(with_layer, base);

    // El streamer instala esa misma clave en su espejo de bloques.
    let s_without = Streamer::new_lit_with_hydro(1, WorldKind::VerticalBiomes, seed, 1, None);
    let stub_arc: Arc<dyn HydroLayer> = Arc::new(ChannelStub::new(seed));
    let s_with =
        Streamer::new_lit_with_hydro(1, WorldKind::VerticalBiomes, seed, 1, Some(stub_arc));
    assert_eq!(s_without.blocks.world, base);
    assert_eq!(s_with.blocks.world, with_layer);
}

#[test]
fn guardado_sin_y_con_rios_se_rechazan_mutuamente() {
    let seed = 20_261_027;
    let stub = ChannelStub::new(seed);
    let key_without = WorldSpec::with_hydro(WorldKind::VerticalBiomes, seed, None).key();
    let key_with = WorldSpec::with_hydro(WorldKind::VerticalBiomes, seed, Some(&stub)).key();
    let stub_arc: Arc<dyn HydroLayer> = Arc::new(ChannelStub::new(seed));

    // Caso 1: partida creada SIN ríos no se abre CON ríos (ni con IoWorker::open ni con Streamer).
    let dir_without = TempDir::new();
    {
        let mut s = Streamer::new_lit(1, WorldKind::VerticalBiomes, seed, 1);
        s.enable_saving(&dir_without.0, key_without)
            .expect("crear guardado sin ríos");
        s.finish_saving().expect("cerrar guardado sin ríos");
    }
    let io_err = IoWorker::open(dir_without.0.clone(), key_with)
        .err()
        .expect("abrir guardado sin ríos usando clave con ríos debe fallar");
    assert!(
        io_err.to_string().contains("otro mundo"),
        "mensaje inesperado: {io_err}"
    );
    let mut s_with = Streamer::new_lit_with_hydro(
        1,
        WorldKind::VerticalBiomes,
        seed,
        1,
        Some(Arc::clone(&stub_arc)),
    );
    let Err(s_err) = s_with.enable_saving(&dir_without.0, key_with) else {
        panic!("enable_saving con ríos debe rechazar guardado sin ríos");
    };
    assert!(s_err.to_string().contains("otro mundo"), "{s_err}");

    // Misma clave sin ríos sí abre de nuevo.
    let mut s_ok = Streamer::new_lit(1, WorldKind::VerticalBiomes, seed, 1);
    s_ok.enable_saving(&dir_without.0, key_without)
        .expect("reabrir guardado sin ríos sin activar ríos");
    s_ok.finish_saving().unwrap();

    // Caso 2: partida creada CON ríos no se abre SIN ríos.
    let dir_with = TempDir::new();
    {
        let mut s = Streamer::new_lit_with_hydro(
            1,
            WorldKind::VerticalBiomes,
            seed,
            1,
            Some(Arc::clone(&stub_arc)),
        );
        s.enable_saving(&dir_with.0, key_with)
            .expect("crear guardado con ríos");
        s.finish_saving().expect("cerrar guardado con ríos");
    }
    let io_err_rev = IoWorker::open(dir_with.0.clone(), key_without)
        .err()
        .expect("abrir guardado con ríos sin capa debe fallar");
    assert!(
        io_err_rev.to_string().contains("otro mundo"),
        "mensaje inesperado: {io_err_rev}"
    );
    let mut s_without = Streamer::new_lit(1, WorldKind::VerticalBiomes, seed, 1);
    let Err(s_err_rev) = s_without.enable_saving(&dir_with.0, key_without) else {
        panic!("enable_saving sin ríos debe rechazar guardado con ríos");
    };
    assert!(s_err_rev.to_string().contains("otro mundo"), "{s_err_rev}");

    // Misma clave con ríos sí abre de nuevo.
    let mut s_ok_with =
        Streamer::new_lit_with_hydro(1, WorldKind::VerticalBiomes, seed, 1, Some(stub_arc));
    s_ok_with
        .enable_saving(&dir_with.0, key_with)
        .expect("reabrir guardado con ríos usando la misma capa");
    s_ok_with.finish_saving().unwrap();
}

#[test]
fn streamer_con_hidro_genera_la_misma_columna_que_el_nucleo() {
    let seed = 20_261_027;
    let stub = ChannelStub::new(seed);
    let stub_arc: Arc<dyn HydroLayer> = Arc::new(ChannelStub::new(seed));
    let streamer =
        Streamer::new_lit_with_hydro(1, WorldKind::VerticalBiomes, seed, 1, Some(stub_arc));
    assert!(streamer.jobs.submit(Job::GenerateColumn {
        col: [0, 0],
        version: 1,
        priority: 0,
    }));
    let (sections, _) = receive_column(&streamer);
    let (expected, _) =
        generate_column_shaped_with(WorldKind::VerticalBiomes, 0, 0, seed, Some(&stub));
    assert_eq!(sections.len(), expected.len());
    for (actual, exp) in sections.iter().zip(&expected) {
        for y in 0..vx_core::SEC {
            for z in 0..vx_core::SEC {
                for x in 0..vx_core::SEC {
                    assert_eq!(actual.get(x, y, z), exp.get(x, y, z));
                }
            }
        }
    }
}
