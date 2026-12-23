//! Banco manual de subida real de mallas de agua a GPU.
//!
//! No usa backend no-op: crea un dispositivo wgpu real, el pipeline de produccion
//! (create_lit_atmosphere) y el WaterRuntime de produccion, y mide la subida de N secciones
//! con create_buffer_init (el mismo camino que usa el juego).
//!
//!   WGPU_BACKEND=vulkan cargo test --release -p vx-render-wgpu water_upload_bench -- --ignored --nocapture
//!
//! Los tiempos son de pared de la CPU (llamada a upload y submit/poll); no son un timestamp
//! de GPU ni una medida de utilizacion.

use std::time::Instant;

use vx_render::lit_vertex::{LitVertex, VertexLight};
use vx_render::{MeshVertex, SectionKey};
use wgpu::PollType;

use crate::test_gpu;
use crate::water_render::WaterRuntime;
use crate::{world_pipeline, BlockAtlas};

const SECCIONES: usize = 100;
const QUADS: usize = 512;
const CALENTAMIENTO: usize = 3;

fn mesh(seed: usize) -> (Vec<LitVertex>, Vec<u32>) {
    let light = VertexLight::new(15, 0, 3, 0).expect("luz");
    let mut vertices = Vec::with_capacity(QUADS * 4);
    let mut indices = Vec::with_capacity(QUADS * 6);
    for q in 0..QUADS {
        let base = (q * 4) as u32;
        let x = ((q * 7 + seed) % 24) as u16 * 8;
        let z = ((q * 11 + seed) % 24) as u16 * 8;
        let y = 8 + ((q + seed) % 8) as u16;
        for (dx, dz) in [(0u16, 0u16), (8, 0), (8, 8), (0, 8)] {
            let pos = [x | 0x8000 | dx, y, z | dz];
            vertices.push(LitVertex::with_pad(
                MeshVertex::new(pos, 2, 3),
                light,
                u16::from((q % 255) as u8),
            ));
        }
        indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }
    (vertices, indices)
}

fn percentil(ordenados: &[f64], p: f64) -> f64 {
    let i = ((ordenados.len() as f64 * p).ceil() as usize).saturating_sub(1);
    ordenados[i.min(ordenados.len() - 1)]
}

fn imprimir(nombre: &str, mut tiempos: Vec<f64>) {
    tiempos.sort_by(f64::total_cmp);
    println!(
        "[agua-gpu] {nombre:18} p50 {:8.3} p95 {:8.3} p99 {:8.3} ms (n={})",
        percentil(&tiempos, 0.50),
        percentil(&tiempos, 0.95),
        percentil(&tiempos, 0.99),
        tiempos.len()
    );
}

#[test]
#[ignore = "requiere GPU real; ejecutar con WGPU_BACKEND=vulkan"]
fn water_upload_bench() {
    let (device, queue) = test_gpu::device();
    let limits = device.limits();
    let atlas = BlockAtlas::new(&device, &queue, &limits).expect("atlas");
    let world =
        world_pipeline::create_lit_atmosphere(&device, test_gpu::TARGET_FORMAT, &atlas.layout);
    let mut runtime = WaterRuntime::new_with_binding(
        &device,
        test_gpu::TARGET_FORMAT,
        &world.camera_layout,
        &world.section_layout,
        &atlas.layout,
        16,
    );
    let (vertices, indices) = mesh(0);
    let bytes = vertices.len() * LitVertex::SIZE + indices.len() * 4;
    println!(
        "[agua-gpu] secciones={SECCIONES} quads={QUADS} verts={} indices={} bytes/seccion={bytes}",
        vertices.len(),
        indices.len()
    );
    for i in 0..CALENTAMIENTO {
        let key = SectionKey([-(i as i32) - 1, 0, 0]);
        runtime
            .upload(&device, &queue, key, &vertices, &indices)
            .expect("subida de calentamiento");
    }
    let mut nuevas = Vec::with_capacity(SECCIONES);
    for i in 0..SECCIONES {
        let key = SectionKey([i as i32, 0, 0]);
        let t = Instant::now();
        runtime
            .upload(&device, &queue, key, &vertices, &indices)
            .expect("subida nueva");
        nuevas.push(t.elapsed().as_secs_f64() * 1000.0);
    }
    let mut reemplazos = Vec::with_capacity(SECCIONES);
    for i in 0..SECCIONES {
        let key = SectionKey([i as i32, 0, 0]);
        let (vertices, indices) = mesh(i + 1);
        let t = Instant::now();
        runtime
            .upload(&device, &queue, key, &vertices, &indices)
            .expect("reemplazo");
        reemplazos.push(t.elapsed().as_secs_f64() * 1000.0);
    }
    let t = Instant::now();
    queue.submit(std::iter::empty());
    device
        .poll(PollType::wait_indefinitely())
        .expect("poll de espera");
    let sync = t.elapsed().as_secs_f64() * 1000.0;
    println!("[agua-gpu] submit+poll final {sync:.3} ms");
    imprimir("subida_nueva", nuevas);
    imprimir("reemplazo", reemplazos);
}
