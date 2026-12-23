//! Lectura diferida de timestamps: si los tres buffers están ocupados, se omite la muestra.
//!
//! Un mismo `QuerySet` de 8 timestamps cubre:
//! - par 0 (índices 0..2): pase de mundo (`GPU cielo+mundo` / `GPU pase`);
//! - pares 1..=3 (índices 2..8): hasta tres tramos de nubes (`GPU nubes`), tanto un tramo
//!   dentro del pase de mundo (capa 2D, si existe `TIMESTAMP_QUERY_INSIDE_PASSES`) como pases
//!   propios de render (raymarch de B4, reproyección y composición de B5).
//!
//! Si un frame no mide nubes (`cloud_pairs == 0`), solo se resuelven y copian los dos primeros
//! timestamps (16 B), sin coste adicional frente a tener las nubes apagadas.

use std::sync::mpsc::{self, Receiver, TryRecvError};

use vx_render::RenderError;
use wgpu::*;

const WORLD_BEGIN: u32 = 0;
const WORLD_END: u32 = 1;
/// Número máximo de pares de timestamps dedicados a nubes en un frame (raymarch,
/// reproyección y composición en la fase B; un tramo en la capa 2D).
pub(crate) const MAX_CLOUD_PASSES: usize = 3;
const QUERY_COUNT: u32 = 2 + (MAX_CLOUD_PASSES as u32) * 2;
const TIMESTAMP_BYTES: u64 = 8;
const BUFFER_BYTES: u64 = QUERY_COUNT as u64 * TIMESTAMP_BYTES;

/// Muestra más reciente recogida sin esperar a la GPU.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct GpuSample {
    /// Duración del pase de mundo en milisegundos.
    pub world_ms: f32,
    /// Suma de los tramos de nubes medidos en el mismo frame, en milisegundos.
    /// `None` si no hubo tramos de nubes medidos.
    pub clouds_ms: Option<f32>,
    /// Duración individual `[raymarch, reproyección, composición]` en ms cuando se midieron
    /// los tres tramos volumétricos; `None` con 0, 1 (capa 2D) o 2 tramos.
    pub clouds_passes_ms: Option<[f32; MAX_CLOUD_PASSES]>,
}

/// Slot ya resuelto en el `CommandEncoder`, pendiente de lanzar `map_async` tras `submit`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ResolvedTiming {
    slot: usize,
    cloud_pairs: usize,
}

/// Grabador de timestamps de un único frame (slot reservado del anillo).
pub(crate) struct FrameTiming<'a> {
    timer: &'a GpuTimer,
    slot: usize,
    cloud_pairs: usize,
}

impl<'a> FrameTiming<'a> {
    /// Par de timestamps del pase principal de mundo (índices 0 y 1).
    pub(crate) fn world_pass(&self) -> RenderPassTimestampWrites<'a> {
        self.timer.timestamps()
    }

    /// Abre un tramo de nubes dentro de un render pass ya abierto (capa 2D).
    /// Devuelve `None` sin reservar par si el adaptador no soporta `TIMESTAMP_QUERY_INSIDE_PASSES`
    /// o si ya se agotaron los pares de nubes del frame.
    pub(crate) fn begin_cloud_in_pass(&mut self, pass: &mut RenderPass<'_>) -> Option<u32> {
        if !self.timer.inside_passes {
            return None;
        }
        let (begin, end) = self.alloc_cloud_pair()?;
        pass.write_timestamp(&self.timer.queries, begin);
        Some(end)
    }

    /// Cierra el tramo abierto con [`Self::begin_cloud_in_pass`].
    pub(crate) fn end_cloud_in_pass(&self, pass: &mut RenderPass<'_>, end_query: u32) {
        pass.write_timestamp(&self.timer.queries, end_query);
    }

    /// Par de timestamps para un render pass propio de nubes (raymarch, reproyección o
    /// composición de B4/B5). Solo requiere `TIMESTAMP_QUERY`.
    pub(crate) fn cloud_render_pass(&mut self) -> Option<RenderPassTimestampWrites<'a>> {
        let (begin, end) = self.alloc_cloud_pair()?;
        Some(RenderPassTimestampWrites {
            query_set: &self.timer.queries,
            beginning_of_pass_write_index: Some(begin),
            end_of_pass_write_index: Some(end),
        })
    }

    /// Resuelve y copia únicamente los timestamps escritos en este frame.
    pub(crate) fn resolve(self, encoder: &mut CommandEncoder) -> ResolvedTiming {
        self.timer
            .resolve_queries(encoder, self.slot, self.cloud_pairs);
        ResolvedTiming {
            slot: self.slot,
            cloud_pairs: self.cloud_pairs,
        }
    }

    fn alloc_cloud_pair(&mut self) -> Option<(u32, u32)> {
        let pair = cloud_pair_indices(self.cloud_pairs)?;
        self.cloud_pairs += 1;
        Some(pair)
    }
}

/// Features de timestamp que conviene pedir al dispositivo según el soporte del adaptador.
///
/// Pide `TIMESTAMP_QUERY` para los pases (mundo y futuros pases de nubes B4/B5) y añade
/// `TIMESTAMP_QUERY_INSIDE_PASSES` cuando está disponible para medir la capa 2D dentro del
/// pase de mundo.
pub(crate) fn requested_features(want_gpu_timing: bool, available: Features) -> Features {
    if !want_gpu_timing || !available.contains(Features::TIMESTAMP_QUERY) {
        return Features::empty();
    }
    let mut features = Features::TIMESTAMP_QUERY;
    if available.contains(Features::TIMESTAMP_QUERY_INSIDE_PASSES) {
        features |= Features::TIMESTAMP_QUERY_INSIDE_PASSES;
    }
    features
}

struct Readback {
    buffer: Buffer,
    pending: Option<Receiver<Result<(), BufferAsyncError>>>,
    cloud_pairs: usize,
}

pub(crate) struct GpuTimer {
    queries: QuerySet,
    resolve: Buffer,
    readbacks: [Readback; 3],
    period_ns: f32,
    inside_passes: bool,
}

impl GpuTimer {
    pub fn new(device: &Device, queue: &Queue) -> Self {
        let queries = device.create_query_set(&QuerySetDescriptor {
            label: Some("frame-timestamps"),
            ty: QueryType::Timestamp,
            count: QUERY_COUNT,
        });
        let resolve = device.create_buffer(&BufferDescriptor {
            label: Some("ts-resolve"),
            size: BUFFER_BYTES,
            usage: BufferUsages::QUERY_RESOLVE | BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let readbacks = std::array::from_fn(|_| Readback {
            buffer: device.create_buffer(&BufferDescriptor {
                label: Some("ts-readback"),
                size: BUFFER_BYTES,
                usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
                mapped_at_creation: false,
            }),
            pending: None,
            cloud_pairs: 0,
        });
        let inside_passes = device
            .features()
            .contains(Features::TIMESTAMP_QUERY_INSIDE_PASSES);
        Self {
            queries,
            resolve,
            readbacks,
            period_ns: queue.get_timestamp_period(),
            inside_passes,
        }
    }

    /// Indica si el dispositivo admite timestamps dentro de un render pass (capa 2D).
    pub fn supports_inside_passes(&self) -> bool {
        self.inside_passes
    }

    /// Recoge solo mapas terminados; nunca espera a la GPU ni a un canal.
    pub fn collect_sample(&mut self, device: &Device) -> Result<Option<GpuSample>, RenderError> {
        device
            .poll(PollType::Poll)
            .map_err(|e| RenderError::Other(format!("poll de timestamps: {e}")))?;
        let mut latest = None;
        for readback in &mut self.readbacks {
            let Some(rx) = &readback.pending else {
                continue;
            };
            match rx.try_recv() {
                Err(TryRecvError::Empty) => continue,
                Ok(Ok(())) => {
                    if let Ok(data) = readback.buffer.slice(..).get_mapped_range() {
                        if let Some((end, sample)) =
                            decode_sample(&data, readback.cloud_pairs, self.period_ns)
                        {
                            // Los slots se reciclan: el orden del array no es el temporal.
                            if latest.is_none_or(|(previous, _)| end > previous) {
                                latest = Some((end, sample));
                            }
                        }
                    }
                }
                Ok(Err(e)) => eprintln!("[render] muestra GPU descartada: {e}"),
                Err(TryRecvError::Disconnected) => {
                    eprintln!("[render] callback de timestamps desconectado");
                }
            }
            readback.buffer.unmap();
            readback.pending = None;
            readback.cloud_pairs = 0;
        }
        Ok(latest.map(|(_, sample)| sample))
    }

    pub fn available_slot(&self) -> Option<usize> {
        self.readbacks.iter().position(|r| r.pending.is_none())
    }

    /// Reserva un slot libre para grabar los timestamps de este frame.
    pub fn begin_frame(&self) -> Option<FrameTiming<'_>> {
        let slot = self.available_slot()?;
        Some(FrameTiming {
            timer: self,
            slot,
            cloud_pairs: 0,
        })
    }

    pub fn timestamps(&self) -> RenderPassTimestampWrites<'_> {
        RenderPassTimestampWrites {
            query_set: &self.queries,
            beginning_of_pass_write_index: Some(WORLD_BEGIN),
            end_of_pass_write_index: Some(WORLD_END),
        }
    }

    fn resolve_queries(&self, encoder: &mut CommandEncoder, slot: usize, cloud_pairs: usize) {
        let count = resolve_query_count(cloud_pairs);
        let bytes = u64::from(count) * TIMESTAMP_BYTES;
        // La cola ejecuta resolve y copia antes de reutilizar el query set en otro frame.
        encoder.resolve_query_set(&self.queries, 0..count, &self.resolve, 0);
        encoder.copy_buffer_to_buffer(&self.resolve, 0, &self.readbacks[slot].buffer, 0, bytes);
    }

    /// Se llama después de submit. Un slot no vuelve a usarse hasta recoger y desmapear.
    pub fn request_readback_sample(&mut self, resolved: ResolvedTiming) {
        self.request_readback_slot(resolved.slot, resolved.cloud_pairs);
    }

    fn request_readback_slot(&mut self, slot: usize, cloud_pairs: usize) {
        let (tx, rx) = mpsc::channel();
        self.readbacks[slot].cloud_pairs = cloud_pairs;
        self.readbacks[slot]
            .buffer
            .slice(..)
            .map_async(MapMode::Read, move |result| {
                let _ = tx.send(result);
            });
        self.readbacks[slot].pending = Some(rx);
    }

    #[cfg(test)]
    fn collect(&mut self, device: &Device) -> Result<Option<f32>, RenderError> {
        Ok(self.collect_sample(device)?.map(|sample| sample.world_ms))
    }

    #[cfg(test)]
    fn resolve(&self, encoder: &mut CommandEncoder, slot: usize) {
        self.resolve_queries(encoder, slot, 0);
    }

    #[cfg(test)]
    fn request_readback(&mut self, slot: usize) {
        self.request_readback_slot(slot, 0);
    }
}

/// Índices `(inicio, fin)` del `QuerySet` para el tramo de nubes `pair_index` (0..3).
fn cloud_pair_indices(pair_index: usize) -> Option<(u32, u32)> {
    if pair_index >= MAX_CLOUD_PASSES {
        return None;
    }
    let begin = 2 + (pair_index as u32) * 2;
    Some((begin, begin + 1))
}

/// Total de timestamps a resolver/copiar para el pase de mundo más `cloud_pairs` tramos.
fn resolve_query_count(cloud_pairs: usize) -> u32 {
    2 + (cloud_pairs.min(MAX_CLOUD_PASSES) as u32) * 2
}

fn decode_pair(bytes: &[u8], pair: usize, period_ns: f32) -> Option<(u64, f32)> {
    let base = pair.checked_mul(16)?;
    let start = u64::from_le_bytes(bytes.get(base..base + 8)?.try_into().ok()?);
    let end = u64::from_le_bytes(bytes.get(base + 8..base + 16)?.try_into().ok()?);
    let ticks = end.checked_sub(start)?;
    let ms = (ticks as f64 * f64::from(period_ns) / 1_000_000.0) as f32;
    ms.is_finite().then_some((end, ms))
}

fn decode_sample(bytes: &[u8], cloud_pairs: usize, period_ns: f32) -> Option<(u64, GpuSample)> {
    if !period_ns.is_finite() || period_ns <= 0.0 || cloud_pairs > MAX_CLOUD_PASSES {
        return None;
    }
    let (world_end, world_ms) = decode_pair(bytes, 0, period_ns)?;
    let (clouds_ms, clouds_passes_ms) = if cloud_pairs == 0 {
        (None, None)
    } else {
        let mut total = 0.0_f64;
        let mut passes = [0.0_f32; MAX_CLOUD_PASSES];
        let mut valid = true;
        for (pair, slot) in passes.iter_mut().take(cloud_pairs).enumerate() {
            match decode_pair(bytes, 1 + pair, period_ns) {
                Some((_, ms)) => {
                    *slot = ms;
                    total += f64::from(ms);
                }
                None => {
                    valid = false;
                    break;
                }
            }
        }
        let total = total as f32;
        if valid && total.is_finite() {
            (
                Some(total),
                (cloud_pairs == MAX_CLOUD_PASSES).then_some(passes),
            )
        } else {
            (None, None)
        }
    };
    Some((
        world_end,
        GpuSample {
            world_ms,
            clouds_ms,
            clouds_passes_ms,
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requested_features_degrada_segun_soporte() {
        let both = Features::TIMESTAMP_QUERY | Features::TIMESTAMP_QUERY_INSIDE_PASSES;
        assert_eq!(requested_features(false, both), Features::empty());
        assert_eq!(
            requested_features(true, Features::empty()),
            Features::empty()
        );
        assert_eq!(
            requested_features(true, Features::TIMESTAMP_QUERY),
            Features::TIMESTAMP_QUERY
        );
        assert_eq!(requested_features(true, both), both);
        assert_eq!(
            requested_features(true, Features::TIMESTAMP_QUERY_INSIDE_PASSES),
            Features::empty()
        );
    }

    #[test]
    fn indices_y_resolucion_cubren_mundo_y_tres_tramos_de_nubes() {
        assert_eq!(cloud_pair_indices(0), Some((2, 3)));
        assert_eq!(cloud_pair_indices(1), Some((4, 5)));
        assert_eq!(cloud_pair_indices(2), Some((6, 7)));
        assert_eq!(cloud_pair_indices(3), None);
        // Sin nubes: solo se resuelven los dos timestamps del pase de mundo (16 B).
        assert_eq!(resolve_query_count(0), 2);
        assert_eq!(resolve_query_count(1), 4);
        assert_eq!(resolve_query_count(2), 6);
        assert_eq!(resolve_query_count(3), 8);
        assert_eq!(resolve_query_count(9), 8);
    }

    fn encode_pairs(pairs: &[(u64, u64)]) -> [u8; BUFFER_BYTES as usize] {
        let mut bytes = [0u8; BUFFER_BYTES as usize];
        for (i, &(start, end)) in pairs.iter().enumerate() {
            let base = i * 16;
            bytes[base..base + 8].copy_from_slice(&start.to_le_bytes());
            bytes[base + 8..base + 16].copy_from_slice(&end.to_le_bytes());
        }
        bytes
    }

    #[test]
    fn decode_sample_sin_nubes_ignora_bytes_residuales() {
        // Simula un slot reciclado con bytes antiguos de nubes en los índices 2..8.
        let bytes = encode_pairs(&[
            (1_000, 101_000),  // 100 000 ticks * 10 ns = 1,0 ms
            (50_000, 999_000), // residuo que no debe leerse
            (10_000, 200_000), // residuo
            (30_000, 400_000), // residuo
        ]);
        let (end, sample) = decode_sample(&bytes, 0, 10.0).expect("muestra de mundo válida");
        assert_eq!(end, 101_000);
        assert!((sample.world_ms - 1.0).abs() < 1.0e-5);
        assert_eq!(sample.clouds_ms, None);
    }

    #[test]
    fn decode_sample_suma_uno_y_varios_tramos_de_nubes() {
        // 1 tramo de nubes (capa 2D o raymarch B4).
        let single = encode_pairs(&[
            (1_000, 301_000), // 3,0 ms
            (20_000, 45_000), // 0,25 ms
        ]);
        let (end, sample) = decode_sample(&single, 1, 10.0).expect("muestra con 1 tramo");
        assert_eq!(end, 301_000);
        assert!((sample.world_ms - 3.0).abs() < 1.0e-5);
        assert!((sample.clouds_ms.expect("nubes") - 0.25).abs() < 1.0e-5);

        // 3 tramos de nubes (raymarch + reproyección + composición de B5).
        let multi = encode_pairs(&[
            (1_000, 201_000),   // mundo: 2,0 ms
            (201_000, 281_000), // raymarch: 0,8 ms
            (281_000, 306_000), // reproyección: 0,25 ms
            (306_000, 321_000), // composición: 0,15 ms
        ]);
        let (_, sample) = decode_sample(&multi, 3, 10.0).expect("muestra con 3 tramos");
        assert!((sample.world_ms - 2.0).abs() < 1.0e-5);
        assert!((sample.clouds_ms.expect("suma de 3 tramos") - 1.2).abs() < 1.0e-5);
    }

    #[test]
    fn decode_sample_desglosa_los_tres_tramos_volumetricos_y_omite_el_desglose_en_2d() {
        let empty = encode_pairs(&[(1_000, 101_000)]);
        let (_, sample) = decode_sample(&empty, 0, 10.0).expect("sin nubes");
        assert_eq!(sample.clouds_passes_ms, None);

        let single = encode_pairs(&[(1_000, 301_000), (20_000, 45_000)]);
        let (_, sample) = decode_sample(&single, 1, 10.0).expect("capa 2D");
        assert!((sample.clouds_ms.expect("nubes 2D") - 0.25).abs() < 1.0e-5);
        assert_eq!(sample.clouds_passes_ms, None);

        let two = encode_pairs(&[(1_000, 201_000), (201_000, 281_000), (281_000, 306_000)]);
        let (_, sample) = decode_sample(&two, 2, 10.0).expect("dos tramos");
        assert!((sample.clouds_ms.expect("suma de 2 tramos") - 1.05).abs() < 1.0e-5);
        assert_eq!(sample.clouds_passes_ms, None);

        let volumetric = encode_pairs(&[
            (1_000, 201_000),   // mundo: 2,0 ms
            (201_000, 291_000), // raymarch: 0,90 ms
            (291_000, 311_000), // reproyección: 0,20 ms
            (311_000, 361_000), // composición: 0,50 ms
        ]);
        let (_, sample) = decode_sample(&volumetric, 3, 10.0).expect("volumetric");
        assert!((sample.clouds_ms.expect("total") - 1.60).abs() < 1.0e-5);
        let passes = sample.clouds_passes_ms.expect("desglose de 3 tramos");
        assert!((passes[0] - 0.90).abs() < 1.0e-5);
        assert!((passes[1] - 0.20).abs() < 1.0e-5);
        assert!((passes[2] - 0.50).abs() < 1.0e-5);

        // Si un tramo volumétrico viene invertido, descarta total y desglose pero conserva mundo.
        let broken = encode_pairs(&[
            (1_000, 201_000),
            (201_000, 291_000),
            (311_000, 291_000),
            (311_000, 361_000),
        ]);
        let (_, sample) = decode_sample(&broken, 3, 10.0).expect("mundo válido");
        assert_eq!(sample.clouds_ms, None);
        assert_eq!(sample.clouds_passes_ms, None);
    }

    #[test]
    fn decode_sample_rechaza_desbordamientos_y_periodos_invalidos() {
        let inverted_world = encode_pairs(&[(200, 100)]);
        assert_eq!(decode_sample(&inverted_world, 0, 10.0), None);

        // Un tramo de nubes invertido descarta solo las nubes y conserva el mundo.
        let inverted_cloud = encode_pairs(&[(1_000, 51_000), (90_000, 10_000)]);
        let (_, sample) = decode_sample(&inverted_cloud, 1, 10.0).expect("mundo válido");
        assert!((sample.world_ms - 0.5).abs() < 1.0e-5);
        assert_eq!(sample.clouds_ms, None);

        let valid = encode_pairs(&[(1_000, 51_000), (2_000, 12_000)]);
        assert_eq!(decode_sample(&valid, 1, 0.0), None);
        assert_eq!(decode_sample(&valid, 1, -1.0), None);
        assert_eq!(decode_sample(&valid, 1, f32::NAN), None);
        assert_eq!(decode_sample(&valid, 1, f32::INFINITY), None);
        assert_eq!(decode_sample(&valid, MAX_CLOUD_PASSES + 1, 10.0), None);
        assert_eq!(decode_sample(&valid[..8], 0, 10.0), None);
        // Buffer con mundo completo pero sin bytes suficientes para el tramo de nubes.
        let (_, short_cloud) = decode_sample(&valid[..16], 1, 10.0).expect("mundo válido");
        assert_eq!(short_cloud.clouds_ms, None);
    }

    #[test]
    #[ignore = "requiere un adaptador con TIMESTAMP_QUERY; ejecutar con --ignored"]
    fn timestamps_de_nubes_en_pase_propio_y_dentro_del_pase() {
        let instance = Instance::new(InstanceDescriptor::new_without_display_handle_from_env());
        let adapter = pollster::block_on(instance.request_adapter(&RequestAdapterOptions {
            power_preference: PowerPreference::HighPerformance,
            ..Default::default()
        }))
        .expect("esta prueba manual requiere una GPU");
        let required_features = requested_features(true, adapter.features());
        assert!(
            required_features.contains(Features::TIMESTAMP_QUERY),
            "esta prueba manual requiere TIMESTAMP_QUERY"
        );
        let (device, queue) = pollster::block_on(adapter.request_device(&DeviceDescriptor {
            required_features,
            ..Default::default()
        }))
        .expect("no se pudo crear el device con timestamps");
        let texture = device.create_texture(&TextureDescriptor {
            label: Some("cloud-timestamp-test"),
            size: Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::Rgba8Unorm,
            usage: TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let view = texture.create_view(&TextureViewDescriptor::default());
        let mut timer = GpuTimer::new(&device, &queue);

        // 1. Pases propios de nubes (camino B4/B5: solo necesita TIMESTAMP_QUERY).
        {
            let mut timing = timer.begin_frame().expect("slot libre");
            let mut encoder = device.create_command_encoder(&Default::default());
            for ts in [
                Some(timing.world_pass()),
                timing.cloud_render_pass(),
                timing.cloud_render_pass(),
            ] {
                assert!(ts.is_some());
                let _pass = encoder.begin_render_pass(&RenderPassDescriptor {
                    label: Some("cloud-timestamp-pass"),
                    color_attachments: &[Some(RenderPassColorAttachment {
                        view: &view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: Operations {
                            load: LoadOp::Clear(Color::BLACK),
                            store: StoreOp::Store,
                        },
                    })],
                    timestamp_writes: ts,
                    ..Default::default()
                });
            }
            let resolved = timing.resolve(&mut encoder);
            queue.submit([encoder.finish()]);
            timer.request_readback_sample(resolved);
            device.poll(PollType::wait_indefinitely()).unwrap();
            let sample = timer
                .collect_sample(&device)
                .unwrap()
                .expect("muestra disponible");
            assert!(sample.world_ms.is_finite() && sample.world_ms >= 0.0);
            let clouds_ms = sample.clouds_ms.expect("muestra de nubes en pases propios");
            assert!(clouds_ms.is_finite() && clouds_ms >= 0.0);
        }

        // 2. Frame sin nubes tras otro con nubes: no arrastra valores viejos del anillo.
        {
            let timing = timer.begin_frame().expect("slot libre");
            let mut encoder = device.create_command_encoder(&Default::default());
            {
                let _pass = encoder.begin_render_pass(&RenderPassDescriptor {
                    label: Some("world-only-pass"),
                    color_attachments: &[Some(RenderPassColorAttachment {
                        view: &view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: Operations {
                            load: LoadOp::Clear(Color::BLACK),
                            store: StoreOp::Store,
                        },
                    })],
                    timestamp_writes: Some(timing.world_pass()),
                    ..Default::default()
                });
            }
            let resolved = timing.resolve(&mut encoder);
            queue.submit([encoder.finish()]);
            timer.request_readback_sample(resolved);
            device.poll(PollType::wait_indefinitely()).unwrap();
            let sample = timer
                .collect_sample(&device)
                .unwrap()
                .expect("muestra disponible");
            assert!(sample.world_ms.is_finite() && sample.world_ms >= 0.0);
            assert_eq!(sample.clouds_ms, None);
        }

        // 3. Tramo dentro del pase (capa 2D hoy): mide si existe INSIDE_PASSES; si no, None.
        {
            let mut timing = timer.begin_frame().expect("slot libre");
            let mut encoder = device.create_command_encoder(&Default::default());
            {
                let world_ts = Some(timing.world_pass());
                let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
                    label: Some("cloud-in-pass"),
                    color_attachments: &[Some(RenderPassColorAttachment {
                        view: &view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: Operations {
                            load: LoadOp::Clear(Color::BLACK),
                            store: StoreOp::Store,
                        },
                    })],
                    timestamp_writes: world_ts,
                    ..Default::default()
                });
                if let Some(end_query) = timing.begin_cloud_in_pass(&mut pass) {
                    timing.end_cloud_in_pass(&mut pass, end_query);
                }
            }
            let resolved = timing.resolve(&mut encoder);
            queue.submit([encoder.finish()]);
            timer.request_readback_sample(resolved);
            device.poll(PollType::wait_indefinitely()).unwrap();
            let sample = timer
                .collect_sample(&device)
                .unwrap()
                .expect("muestra disponible");
            assert!(sample.world_ms.is_finite() && sample.world_ms >= 0.0);
            if timer.supports_inside_passes() {
                let clouds_ms = sample.clouds_ms.expect("muestra de nubes dentro del pase");
                assert!(clouds_ms.is_finite() && clouds_ms >= 0.0);
            } else {
                assert_eq!(sample.clouds_ms, None);
            }
        }
    }

    #[test]
    #[ignore = "requiere un adaptador con TIMESTAMP_QUERY; ejecutar con --ignored"]
    fn los_readbacks_ocupados_no_se_reutilizan_hasta_recogerlos() {
        let instance = Instance::new(InstanceDescriptor::new_without_display_handle_from_env());
        let adapter = pollster::block_on(instance.request_adapter(&RequestAdapterOptions {
            power_preference: PowerPreference::HighPerformance,
            ..Default::default()
        }))
        .expect("esta prueba manual requiere una GPU");
        let (device, queue) = pollster::block_on(adapter.request_device(&DeviceDescriptor {
            required_features: Features::TIMESTAMP_QUERY,
            ..Default::default()
        }))
        .expect("esta prueba manual requiere TIMESTAMP_QUERY");
        let texture = device.create_texture(&TextureDescriptor {
            label: Some("timestamp-ring-test"),
            size: Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::Rgba8Unorm,
            usage: TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let view = texture.create_view(&TextureViewDescriptor::default());
        let mut timer = GpuTimer::new(&device, &queue);
        for _ in 0..4 {
            for _ in 0..3 {
                let slot = timer.available_slot().expect("hay tres slots libres");
                let mut encoder = device.create_command_encoder(&Default::default());
                {
                    let _pass = encoder.begin_render_pass(&RenderPassDescriptor {
                        label: Some("timestamp-ring-test"),
                        color_attachments: &[Some(RenderPassColorAttachment {
                            view: &view,
                            depth_slice: None,
                            resolve_target: None,
                            ops: Operations {
                                load: LoadOp::Clear(Color::BLACK),
                                store: StoreOp::Store,
                            },
                        })],
                        timestamp_writes: Some(timer.timestamps()),
                        ..Default::default()
                    });
                }
                timer.resolve(&mut encoder, slot);
                queue.submit([encoder.finish()]);
                timer.request_readback(slot);
            }
            assert!(timer.available_slot().is_none());
            // Solo el test espera: fuerza callbacks y verifica el reciclado de los tres slots.
            device.poll(PollType::wait_indefinitely()).unwrap();
            let ms = timer.collect(&device).unwrap().expect("lectura disponible");
            assert!(ms.is_finite() && ms >= 0.0);
            assert!(timer.readbacks.iter().all(|r| r.pending.is_none()));
        }
    }
}
