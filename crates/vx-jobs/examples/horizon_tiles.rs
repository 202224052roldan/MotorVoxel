//! Banco CPU de tiles de horizonte con el pool de trabajo real.
use std::error::Error;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use vx_core::gen::hydro::network::NetworkParams;
use vx_core::gen::{HydroLayer, RiverNetwork, WorldKind};
use vx_jobs::horizon::HorizonBuilder;
use vx_jobs::{JobResult, JobSystem};
use vx_mesh::horizon::{HorizonConfig, Pass, Resolution};

const SEED: u32 = 42;
const CENTER: [f64; 2] = [1234.7, -987.3];
const TIMEOUT: Duration = Duration::from_secs(20);
const RUNS: usize = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Size {
    leaves: usize,
    triangles: usize,
    bytes: usize,
}

fn wait_snapshot(
    jobs: &JobSystem,
    builder: &mut HorizonBuilder<'_>,
) -> Result<Pass, Box<dyn Error>> {
    let start = Instant::now();
    loop {
        while let Some(result) = jobs.try_recv() {
            if matches!(result, JobResult::Failed { .. }) {
                return Err("falló un worker del horizonte".into());
            }
            builder.accept(result);
        }
        if let Some(snapshot) = builder.pump() {
            return Ok(snapshot.pass());
        }
        if start.elapsed() > TIMEOUT {
            return Err("tiempo agotado al construir el horizonte".into());
        }
        thread::yield_now();
    }
}

fn measure(
    jobs: &JobSystem,
    config: HorizonConfig,
) -> Result<([Duration; 2], Size), Box<dyn Error>> {
    let mut builder = HorizonBuilder::new(jobs);
    let start = Instant::now();
    builder.request(CENTER, config)?;
    if wait_snapshot(jobs, &mut builder)? != Pass::Coarse {
        return Err("faltó la pasada gruesa".into());
    }
    let first = start.elapsed();
    if wait_snapshot(jobs, &mut builder)? != Pass::Fine {
        return Err("faltó la pasada fina".into());
    }
    let elapsed = start.elapsed();
    let snapshot = builder.snapshot().ok_or("faltó el snapshot final")?;
    let size = Size {
        leaves: snapshot.tiles().len(),
        triangles: snapshot
            .tiles()
            .map(|(_, mesh)| mesh.indices().len() / 3)
            .sum(),
        bytes: snapshot.tiles().map(|(_, mesh)| mesh.mesh_bytes()).sum(),
    };
    Ok(([first, elapsed], size))
}

fn cancel_batch(
    jobs: &JobSystem,
    config: HorizonConfig,
) -> Result<(Duration, usize), Box<dyn Error>> {
    let mut builder = HorizonBuilder::new(jobs);
    builder.request(CENTER, config)?;
    wait_snapshot(jobs, &mut builder)?;
    builder.pump();
    let queued = jobs.inflight();
    let wait = Instant::now();
    while jobs.pending_in_queue() as u64 == queued {
        if wait.elapsed() > TIMEOUT {
            return Err("el lote no llegó a ejecutarse".into());
        }
        thread::yield_now();
    }
    let start = Instant::now();
    builder.request([CENTER[0] + 8192.0, CENTER[1]], config)?;
    let mut cancelled = 0;
    for _ in 0..queued {
        let result = loop {
            if let Some(result) = jobs.try_recv() {
                break result;
            }
            if start.elapsed() > TIMEOUT {
                return Err("tiempo agotado al cancelar el lote".into());
            }
            thread::yield_now();
        };
        cancelled += usize::from(matches!(
            result,
            JobResult::HorizonMeshed { mesh: None, .. }
        ));
        builder.accept(result);
    }
    Ok((start.elapsed(), cancelled))
}

fn ms(time: Duration) -> f64 {
    time.as_secs_f64() * 1000.0
}

fn main() -> Result<(), Box<dyn Error>> {
    let mut args = std::env::args().skip(1);
    let mut workers = 6usize;
    let mut seed: Option<u32> = None;
    let mut rivers = false;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--threads" => {
                workers = args
                    .next()
                    .ok_or("falta el número de hilos")?
                    .parse::<usize>()?;
            }
            "--seed" => {
                seed = Some(args.next().ok_or("falta la semilla")?.parse::<u32>()?);
            }
            "--rivers" => {
                rivers = true;
            }
            _ => {
                return Err("uso: --horizon-tiles [--threads N] [--seed S] [--rivers]".into());
            }
        }
    }
    if workers == 0 {
        return Err("uso: --horizon-tiles [--threads N] con N positivo".into());
    }
    let seed = seed.unwrap_or(if rivers { 20_261_027 } else { SEED });
    let hydro: Option<Arc<dyn HydroLayer>> = if rivers {
        let bake_t0 = Instant::now();
        let net = RiverNetwork::bake_with_threads(
            WorldKind::VerticalScenic,
            seed,
            NetworkParams::default(),
            workers,
        );
        let stats = net.stats();
        println!(
            "[horizon_tiles] RiverNetwork horneada en {:.1} ms (vivos={}, hash={:#018x})",
            ms(bake_t0.elapsed()),
            stats.live_rivers,
            net.hash()
        );
        Some(Arc::new(net))
    } else {
        None
    };
    let pools = [1, workers].map(|n| {
        let jobs = JobSystem::with_hydro(n, WorldKind::VerticalScenic, seed, hydro.clone());
        jobs.set_inflight_mult(3);
        jobs
    });
    let load = HorizonConfig {
        near: 192,
        inner: 0,
        outer: 4096,
        resolution: Resolution::Desktop,
    };
    for jobs in &pools {
        measure(jobs, HorizonConfig::for_detail(6, 1024, Resolution::Laptop))?;
    }
    let hydro_tag = if rivers { ", con ríos" } else { "" };
    println!(
        "=== horizon_tiles (VerticalScenic, semilla {seed}{hydro_tag}, centro {CENTER:?}, mediana de {RUNS}) ==="
    );
    println!("celdas radio hojas triángulos bytes primer_1_ms total_1_ms primer_{workers}_ms total_{workers}_ms");
    let configs = [Resolution::Desktop, Resolution::Laptop]
        .into_iter()
        .flat_map(|resolution| {
            [1024, 2048, 4096, 8192].map(|outer| HorizonConfig::for_detail(6, outer, resolution))
        });
    for config in configs.chain([load]) {
        if config == load {
            println!("Carga de 390 hojas con los parámetros de referencia y centro completo:");
        }
        let mut times = [[Duration::ZERO; 4]; RUNS];
        let mut size = None;
        for run in &mut times {
            for (i, jobs) in pools.iter().enumerate() {
                let ([first, total], measured) = measure(jobs, config)?;
                run[i * 2] = first;
                run[i * 2 + 1] = total;
                if *size.get_or_insert(measured) != measured {
                    return Err("los hilos devolvieron particiones de distinto tamaño".into());
                }
            }
        }
        let size = size.ok_or("faltaron mediciones")?;
        let [first_1, total_1, first_n, total_n] = std::array::from_fn(|i| {
            let mut samples = times.map(|run| run[i]);
            samples.sort_unstable();
            ms(samples[RUNS / 2])
        });
        println!(
            "{} {} {} {} {} {first_1:.3} {total_1:.3} {first_n:.3} {total_n:.3}",
            config.resolution.cells(),
            config.outer,
            size.leaves,
            size.triangles,
            size.bytes
        );
    }
    for run in 1..=RUNS {
        let (elapsed, cancelled) = cancel_batch(&pools[1], load)?;
        println!("Cambio de cámara ({workers} hilos), pasada {run}: {:.3} ms, {cancelled} tiles abortados", ms(elapsed));
    }
    Ok(())
}
