//! Renderizador de rayos nube-a-suelo en un único draw instanciado y perezoso.
//!
//! Genera un canal fractal determinista desde `top` hasta `ground` con ramas
//! descendentes y destellos de contacto, reutilizando los buffers GPU entre
//! frames y compartiendo formato, cámara y profundidad con [`crate::precipitation`].

use vx_render::clouds::LightningFrame;
use vx_render::horizon::Depth;
use wgpu::util::DeviceExt;
use wgpu::*;

use crate::precipitation::{DrawTarget, WeatherDraw};
use crate::DEPTH_FORMAT;

/// Subdivisiones del canal principal (`2^8 = 256` segmentos).
const TRUNK_LEVELS: usize = 8;
const TRUNK_SEGMENTS: usize = 1 << TRUNK_LEVELS;
const TRUNK_POINTS: usize = TRUNK_SEGMENTS + 1;
/// Subdivisiones de ramas primarias (`16` segmentos) y secundarias (`4` segmentos).
const BRANCH1_LEVELS: usize = 4;
const BRANCH1_SEGMENTS: usize = 1 << BRANCH1_LEVELS;
const BRANCH1_POINTS: usize = BRANCH1_SEGMENTS + 1;
const BRANCH2_LEVELS: usize = 2;
const BRANCH2_SEGMENTS: usize = 1 << BRANCH2_LEVELS;
const BRANCH2_POINTS: usize = BRANCH2_SEGMENTS + 1;
/// Topes de ramificaciones y destellos para acotar memoria y tiempo por frame.
const MAX_BRANCH1: usize = 11;
const MAX_BRANCH2: usize = 16;
const FLASH_QUADS: usize = 3;
const MAX_SEGMENTS: usize =
    TRUNK_SEGMENTS + MAX_BRANCH1 * BRANCH1_SEGMENTS + MAX_BRANCH2 * BRANCH2_SEGMENTS;
const MAX_INSTANCES: usize = MAX_SEGMENTS + FLASH_QUADS;

const _: () = assert!(TRUNK_LEVELS < usize::BITS as usize - 1);
const _: () = assert!(BRANCH1_LEVELS < usize::BITS as usize - 1);
const _: () = assert!(BRANCH2_LEVELS < usize::BITS as usize - 1);
const _: () = assert!(MAX_BRANCH1 >= 8);
/// Límites de desplazamiento lateral relativo a la longitud total `top -> ground`.
const MAX_LATERAL_TRUNK: f32 = 0.28;
const MAX_LATERAL_BRANCH: f32 = 0.60;
/// Longitud mínima aceptada entre `top` y `ground` para evitar ejes degenerados.
const MIN_BOLT_SPAN: f32 = 1.0e-3;
/// Etiquetas de `kind_tier.x` compartidas con `lightning.wgsl`.
const KIND_SEGMENT: f32 = 0.0;
const KIND_CONTACT_FLARE: f32 = 1.0;
const KIND_GROUND_DISC: f32 = 2.0;
const KIND_CLOUD_GLOW: f32 = 3.0;
/// Elevaciones suaves para separar los destellos del plano exacto del terreno.
const CONTACT_FLARE_LIFT: f32 = 0.45;
const GROUND_DISC_LIFT: f32 = 0.08;

/// Uniform de 32 B compartido con `lightning.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
struct LightningParams {
    eye_strength: [f32; 4],
    flags: [f32; 4],
}

/// Instancia GPU de 48 B: un segmento del trazado o un quad de destello.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
struct BoltInstance {
    a: [f32; 3],
    b: [f32; 3],
    style: [f32; 4],
    kind_tier: [f32; 2],
}

const _: () = assert!(size_of::<LightningParams>() == 32);
const _: () = assert!(size_of::<BoltInstance>() == 48);

const INSTANCE_ATTRIBUTES: [VertexAttribute; 4] = [
    VertexAttribute {
        offset: 0,
        shader_location: 0,
        format: VertexFormat::Float32x3,
    },
    VertexAttribute {
        offset: 12,
        shader_location: 1,
        format: VertexFormat::Float32x3,
    },
    VertexAttribute {
        offset: 24,
        shader_location: 2,
        format: VertexFormat::Float32x4,
    },
    VertexAttribute {
        offset: 40,
        shader_location: 3,
        format: VertexFormat::Float32x2,
    },
];

/// Clave exacta del trazado para evitar regenerar/resubir cuando solo cambia `strength`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct BoltKey {
    seed: u32,
    top_bits: [u32; 3],
    ground_bits: [u32; 3],
}

impl BoltKey {
    fn from_sanitized(seed: u32, top: [f32; 3], ground: [f32; 3]) -> Self {
        let bits = |v: [f32; 3]| {
            v.map(|c| {
                if c == 0.0 {
                    0.0_f32.to_bits()
                } else {
                    c.to_bits()
                }
            })
        };
        Self {
            seed,
            top_bits: bits(top),
            ground_bits: bits(ground),
        }
    }
}

struct GpuResources {
    pipeline: RenderPipeline,
    params_buf: Buffer,
    instances_buf: Buffer,
    bind_group: BindGroup,
    format: TextureFormat,
    depth: Depth,
    quality: bool,
}

/// Estado CPU y recursos GPU perezosos para dibujar un rayo activo.
#[derive(Default)]
pub(crate) struct Lightning {
    cached_key: Option<BoltKey>,
    scratch: Vec<BoltInstance>,
    instance_count: u32,
    gpu: Option<GpuResources>,
}

impl Lightning {
    /// Prepara recursos GPU y devuelve el draw aditivo del rayo si está activo.
    pub(crate) fn prepare(
        &mut self,
        device: &Device,
        queue: &Queue,
        target: DrawTarget<'_>,
        bolt: LightningFrame,
    ) -> Option<WeatherDraw<'_>> {
        let strength = clamp_unit(bolt.strength);
        if strength <= 0.001
            || !is_finite_vec3(bolt.top)
            || !is_finite_vec3(bolt.ground)
            || !is_finite_vec3(target.camera.eye)
        {
            return None;
        }
        let key = BoltKey::from_sanitized(bolt.seed, bolt.top, bolt.ground);
        let mut upload_instances = false;
        if self.cached_key != Some(key) {
            generate_bolt(bolt.seed, bolt.top, bolt.ground, &mut self.scratch);
            self.instance_count = self.scratch.len() as u32;
            self.cached_key = Some(key);
            upload_instances = true;
        }
        if self.instance_count == 0 {
            return None;
        }

        let recreated = self.gpu.as_ref().is_none_or(|gpu| {
            gpu.format != target.format
                || gpu.depth != target.depth
                || gpu.quality != target.quality
        });
        if recreated {
            let created = create_gpu(
                device,
                target.camera_layout,
                target.format,
                target.depth,
                target.quality,
            );
            self.gpu = Some(created);
            upload_instances = true;
        }
        let gpu = self.gpu.as_ref()?;
        if upload_instances {
            queue.write_buffer(&gpu.instances_buf, 0, bytemuck::cast_slice(&self.scratch));
        }
        let params = LightningParams {
            eye_strength: [
                target.camera.eye[0],
                target.camera.eye[1],
                target.camera.eye[2],
                strength,
            ],
            flags: [
                if matches!(target.depth, Depth::Reverse) {
                    1.0
                } else {
                    0.0
                },
                0.0,
                0.0,
                0.0,
            ],
        };
        queue.write_buffer(&gpu.params_buf, 0, bytemuck::bytes_of(&params));

        Some(WeatherDraw {
            pipeline: &gpu.pipeline,
            bind_group: &gpu.bind_group,
            vertex_buffer: Some(gpu.instances_buf.slice(..)),
            vertex_count: 6,
            instance_count: self.instance_count,
        })
    }

    #[cfg(test)]
    pub(crate) fn has_gpu(&self) -> bool {
        self.gpu.is_some()
    }
}

/// PRNG determinista de 32 bits sin estado global ni dependencias externas.
struct BoltRng {
    state: u32,
}

impl BoltRng {
    fn new(seed: u32) -> Self {
        Self {
            state: seed ^ 0x9e37_79b9,
        }
    }

    fn next_u32(&mut self) -> u32 {
        self.state = self.state.wrapping_add(0x6d2b_79f5);
        let mut x = self.state;
        x = (x ^ (x >> 15)).wrapping_mul(x | 1);
        x ^= x.wrapping_add((x ^ (x >> 7)).wrapping_mul(x | 61));
        x ^ (x >> 14)
    }

    fn unit(&mut self) -> f32 {
        (self.next_u32() & 0x00ff_ffff) as f32 * (1.0 / 16_777_216.0)
    }

    fn range(&mut self, lo: f32, hi: f32) -> f32 {
        lo + (hi - lo) * self.unit()
    }
}

/// Marco ortonormal compartido: desplazar en `(right, forward)` preserva la proyección
/// monótona sobre `axis` de `top` a `ground`.
struct BoltFrame {
    origin: [f32; 3],
    axis: [f32; 3],
    right: [f32; 3],
    forward: [f32; 3],
    span: f32,
}

impl BoltFrame {
    fn new(top: [f32; 3], ground: [f32; 3]) -> Option<Self> {
        let delta = sub(ground, top);
        let span = length(delta);
        if !span.is_finite() || span < MIN_BOLT_SPAN {
            return None;
        }
        let axis = scale(delta, 1.0 / span);
        let ref_up = if axis[1].abs() > 0.9 {
            [1.0, 0.0, 0.0]
        } else {
            [0.0, 1.0, 0.0]
        };
        let right = normalize_or(cross(axis, ref_up), [1.0, 0.0, 0.0]);
        let forward = normalize_or(cross(right, axis), [0.0, 0.0, 1.0]);
        Some(Self {
            origin: top,
            axis,
            right,
            forward,
            span,
        })
    }

    fn proj(&self, p: [f32; 3]) -> f32 {
        dot(sub(p, self.origin), self.axis)
    }

    fn clamp_lateral(&self, p: [f32; 3], max_lat: f32) -> [f32; 3] {
        let proj = self.proj(p);
        let base = add(self.origin, scale(self.axis, proj));
        let lat = sub(p, base);
        let dist = length(lat);
        if dist > max_lat && dist > 1.0e-6 {
            add(base, scale(lat, max_lat / dist))
        } else {
            p
        }
    }

    fn random_lateral(&self, rng: &mut BoltRng, amp: f32) -> [f32; 3] {
        let angle = rng.unit() * std::f32::consts::TAU;
        let radius = amp * (0.25 + 0.75 * rng.unit());
        let (sa, ca) = angle.sin_cos();
        add(
            scale(self.right, ca * radius),
            scale(self.forward, sa * radius),
        )
    }
}

/// Parámetros de subdivisión fractal de un canal o rama.
#[derive(Clone, Copy)]
struct ChainSpec {
    levels: usize,
    base_amp: f32,
    amp_decay: f32,
    max_lateral: f32,
}

/// Cadena primaria acotada en pila para reutilizar su almacenamiento sin `Vec`.
struct PrimaryChain {
    points: [[f32; 3]; BRANCH1_POINTS],
    len: usize,
    strength_bias: f32,
}

impl PrimaryChain {
    const EMPTY: Self = Self {
        points: [[0.0; 3]; BRANCH1_POINTS],
        len: 0,
        strength_bias: 0.0,
    };
}

/// Genera el canal principal, ramas fractales descendentes y destellos de contacto.
fn generate_bolt(seed: u32, top: [f32; 3], ground: [f32; 3], out: &mut Vec<BoltInstance>) {
    out.clear();
    if !is_finite_vec3(top) || !is_finite_vec3(ground) {
        return;
    }
    let Some(frame) = BoltFrame::new(top, ground) else {
        return;
    };
    if out.capacity() < MAX_INSTANCES {
        out.reserve_exact(MAX_INSTANCES);
    }
    let mut rng = BoltRng::new(seed);
    let base_halo = (frame.span * 0.0085).clamp(0.45, 1.55);

    // Canal principal: extremos anclados exactamente en `top` y `ground`.
    let mut trunk_buf = [[0.0; 3]; TRUNK_POINTS];
    let trunk = subdivide_chain(
        top,
        ground,
        ChainSpec {
            levels: TRUNK_LEVELS,
            base_amp: frame.span * 0.14,
            amp_decay: 0.52,
            max_lateral: frame.span * MAX_LATERAL_TRUNK,
        },
        &frame,
        &mut rng,
        &mut trunk_buf,
    );
    if trunk.len() < 2 {
        return;
    }
    let trunk_last = (trunk.len() - 1).max(1) as f32;
    for (idx, pair) in trunk.windows(2).enumerate() {
        let t0 = idx as f32 / trunk_last;
        let t1 = (idx + 1) as f32 / trunk_last;
        // Ligeramente más grueso en salida de nube y algo más intenso al entrar al suelo.
        let r0 = base_halo * (1.06 - 0.18 * t0);
        let r1 = base_halo * (1.06 - 0.18 * t1);
        let i0 = 0.92 + 0.16 * t0 * t0;
        let i1 = 0.92 + 0.16 * t1 * t1;
        push_segment(out, pair[0], pair[1], [r0, r1, i0, i1], 0.0);
    }

    // Ramas primarias estratificadas a lo largo del canal para evitar apelotonamientos.
    let branch_count = 8 + (rng.next_u32() as usize % (MAX_BRANCH1 - 7));
    let start_idx = (trunk.len() / 16).max(1);
    let end_idx = (trunk.len() * 6 / 7).min(trunk.len().saturating_sub(1));
    let mut twigs_left = MAX_BRANCH2;
    if end_idx > start_idx {
        let span_idx = end_idx - start_idx;
        let mut primary_chains = [const { PrimaryChain::EMPTY }; MAX_BRANCH1];
        let mut primary_count = 0usize;
        for slot in 0..branch_count {
            // Desde el suelo apenas se ve el último 10 % de un canal de 800 m.
            // Repartir ahí tres ramas por altura real, no por índice de subdivisión.
            let upper = branch_count - 3;
            let pick = if slot < upper {
                let lo = start_idx + (slot * span_idx) / upper;
                let hi = start_idx + ((slot + 1) * span_idx) / upper;
                lo + (rng.next_u32() as usize % (hi - lo).max(1))
            } else {
                let height = [0.10, 0.055, 0.027][slot - upper] * rng.range(0.85, 1.15);
                let target = frame.span * (1.0 - height);
                trunk
                    .partition_point(|&p| frame.proj(p) < target)
                    .saturating_sub(1)
            };
            let anchor = trunk[pick];
            let anchor_proj = frame.proj(anchor);
            let remaining = (frame.span - anchor_proj).max(0.0);
            if remaining < frame.span * 0.01 {
                continue;
            }
            let frac = if slot >= upper {
                rng.range(0.47, 0.83)
            } else if slot < 2 {
                rng.range(0.32, 0.54)
            } else {
                rng.range(0.18, 0.36)
            };
            let down = (remaining * frac).min((frame.span * 0.993 - anchor_proj).max(0.0));
            if down < frame.span * 0.006 {
                continue;
            }
            let angle = rng.unit() * std::f32::consts::TAU;
            let spread = down * rng.range(0.38, 0.92);
            let (sa, ca) = angle.sin_cos();
            let raw_end = add(
                add(anchor, scale(frame.axis, down)),
                add(
                    scale(frame.right, ca * spread),
                    scale(frame.forward, sa * spread),
                ),
            );
            let end = frame.clamp_lateral(raw_end, frame.span * MAX_LATERAL_BRANCH);
            let branch_len = length(sub(end, anchor));
            let Some(primary) = primary_chains.get_mut(primary_count) else {
                break;
            };
            let chain = subdivide_chain(
                anchor,
                end,
                ChainSpec {
                    levels: BRANCH1_LEVELS,
                    base_amp: branch_len * 0.17,
                    amp_decay: 0.58,
                    max_lateral: frame.span * MAX_LATERAL_BRANCH,
                },
                &frame,
                &mut rng,
                &mut primary.points,
            );
            let chain_len = chain.len();
            if chain_len < 2 {
                continue;
            }
            let strength_bias = if slot < 2 {
                0.80
            } else {
                rng.range(0.55, 0.74)
            };
            let chain_last = (chain_len - 1).max(1) as f32;
            for (idx, pair) in chain.windows(2).enumerate() {
                if out.len() >= MAX_SEGMENTS {
                    break;
                }
                let t0 = idx as f32 / chain_last;
                let t1 = (idx + 1) as f32 / chain_last;
                let r0 = base_halo * (0.58 - 0.34 * t0);
                let r1 = base_halo * (0.58 - 0.34 * t1);
                let i0 = strength_bias * (1.0 - 0.86 * t0);
                let i1 = strength_bias * (1.0 - 0.86 * t1);
                push_segment(out, pair[0], pair[1], [r0, r1, i0, i1], 1.0);
            }
            primary.len = chain_len;
            primary.strength_bias = strength_bias;
            primary_count += 1;
        }

        // Ramificaciones secundarias finas que brotan hacia abajo de las ramas primarias.
        let mut twig_buf = [[0.0; 3]; BRANCH2_POINTS];
        for primary in &primary_chains[..primary_count] {
            if twigs_left == 0 || out.len() >= MAX_SEGMENTS {
                break;
            }
            let parent = &primary.points[..primary.len];
            let parent_bias = primary.strength_bias;
            let twig_count = (rng.next_u32() as usize % 3).min(twigs_left);
            for t_slot in 0..twig_count {
                if out.len() >= MAX_SEGMENTS {
                    break;
                }
                let p_idx = 2 + t_slot * 2 + (rng.next_u32() as usize % 2);
                if p_idx >= parent.len().saturating_sub(1) {
                    continue;
                }
                let anchor = parent[p_idx];
                let anchor_proj = frame.proj(anchor);
                let max_down = (frame.span * 0.99 - anchor_proj).max(0.0);
                if max_down < frame.span * 0.012 {
                    continue;
                }
                let parent_tail = length(sub(parent[parent.len() - 1], anchor));
                let down = (parent_tail * rng.range(0.35, 0.65)).min(max_down);
                if down < frame.span * 0.004 {
                    continue;
                }
                let angle = rng.unit() * std::f32::consts::TAU;
                let spread = down * rng.range(0.45, 1.05);
                let (sa, ca) = angle.sin_cos();
                let raw_end = add(
                    add(anchor, scale(frame.axis, down)),
                    add(
                        scale(frame.right, ca * spread),
                        scale(frame.forward, sa * spread),
                    ),
                );
                let end = frame.clamp_lateral(raw_end, frame.span * MAX_LATERAL_BRANCH);
                let twig_len = length(sub(end, anchor));
                let twig = subdivide_chain(
                    anchor,
                    end,
                    ChainSpec {
                        levels: BRANCH2_LEVELS,
                        base_amp: twig_len * 0.19,
                        amp_decay: 0.58,
                        max_lateral: frame.span * MAX_LATERAL_BRANCH,
                    },
                    &frame,
                    &mut rng,
                    &mut twig_buf,
                );
                if twig.len() < 2 {
                    continue;
                }
                let twig_bias = parent_bias * rng.range(0.55, 0.72);
                let twig_last = (twig.len() - 1).max(1) as f32;
                for (idx, pair) in twig.windows(2).enumerate() {
                    if out.len() >= MAX_SEGMENTS {
                        break;
                    }
                    let t0 = idx as f32 / twig_last;
                    let t1 = (idx + 1) as f32 / twig_last;
                    let r0 = base_halo * (0.36 - 0.22 * t0);
                    let r1 = base_halo * (0.36 - 0.22 * t1);
                    let i0 = twig_bias * (1.0 - 0.90 * t0);
                    let i1 = twig_bias * (1.0 - 0.90 * t1);
                    push_segment(out, pair[0], pair[1], [r0, r1, i0, i1], 2.0);
                }
                twigs_left -= 1;
            }
        }
    }

    // Destello de impacto y disco sobre suelo (fuertes) + halo suave en la nube (direccional).
    let flare_r = (frame.span * 0.095).clamp(3.0, 10.0);
    let disc_r = (frame.span * 0.085).clamp(2.5, 9.0);
    let cloud_r = (frame.span * 0.16).clamp(5.0, 26.0);
    let flare_pos = [ground[0], ground[1] + CONTACT_FLARE_LIFT, ground[2]];
    let disc_pos = [ground[0], ground[1] + GROUND_DISC_LIFT, ground[2]];
    out.push(BoltInstance {
        a: flare_pos,
        b: flare_pos,
        style: [flare_r, flare_r, 1.05, 1.05],
        kind_tier: [KIND_CONTACT_FLARE, 0.0],
    });
    out.push(BoltInstance {
        a: disc_pos,
        b: disc_pos,
        style: [disc_r, disc_r, 0.90, 0.90],
        kind_tier: [KIND_GROUND_DISC, 0.0],
    });
    out.push(BoltInstance {
        a: top,
        b: top,
        style: [cloud_r, cloud_r, 0.55, 0.55],
        kind_tier: [KIND_CLOUD_GLOW, 0.0],
    });
}

fn push_segment(out: &mut Vec<BoltInstance>, a: [f32; 3], b: [f32; 3], style: [f32; 4], tier: f32) {
    if out.len() >= MAX_SEGMENTS || length(sub(b, a)) <= 1.0e-5 {
        return;
    }
    out.push(BoltInstance {
        a,
        b,
        style,
        kind_tier: [KIND_SEGMENT, tier],
    });
}

/// Subdivide `start -> end` en el sitio preservando orden de pares y secuencia RNG.
fn subdivide_chain<'a>(
    start: [f32; 3],
    end: [f32; 3],
    spec: ChainSpec,
    frame: &BoltFrame,
    rng: &mut BoltRng,
    out: &'a mut [[f32; 3]],
) -> &'a [[f32; 3]] {
    let Ok(shift) = u32::try_from(spec.levels) else {
        return &[];
    };
    if shift >= usize::BITS - 1 {
        return &[];
    }
    let segments = 1usize << shift;
    let Some(point_count) = segments.checked_add(1) else {
        return &[];
    };
    let Some(points) = out.get_mut(..point_count) else {
        return &[];
    };
    points[0] = start;
    points[segments] = end;
    for level in 0..spec.levels {
        let step = segments >> level;
        let half = step >> 1;
        let amp = spec.base_amp * spec.amp_decay.powi(level as i32);
        let mut idx = 0;
        while idx < segments {
            let a = points[idx];
            let b = points[idx + step];
            let t = rng.range(0.38, 0.62);
            let mid = lerp(a, b, t);
            points[idx + half] =
                frame.clamp_lateral(add(mid, frame.random_lateral(rng, amp)), spec.max_lateral);
            idx += step;
        }
    }
    points
}

fn add(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn scale(v: [f32; 3], s: f32) -> [f32; 3] {
    [v[0] * s, v[1] * s, v[2] * s]
}

fn lerp(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
    ]
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn length(v: [f32; 3]) -> f32 {
    dot(v, v).sqrt()
}

fn normalize_or(v: [f32; 3], fallback: [f32; 3]) -> [f32; 3] {
    let len = length(v);
    if len > 1.0e-6 {
        scale(v, 1.0 / len)
    } else {
        fallback
    }
}

fn is_finite_vec3(v: [f32; 3]) -> bool {
    v.iter().all(|c| c.is_finite())
}

fn clamp_unit(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

fn is_hdr_format(format: TextureFormat) -> bool {
    matches!(
        format,
        TextureFormat::Rgba16Float | TextureFormat::Rgba32Float | TextureFormat::Rg11b10Ufloat
    )
}

fn build_shader_source(format: TextureFormat, quality: bool) -> String {
    if is_hdr_format(format) {
        format!(
            "fn finish_lightning(rgb: vec3<f32>, pixel: vec2<f32>) -> vec3<f32> {{\n    let _unused = pixel;\n    return max(rgb, vec3<f32>(0.0));\n}}\n{}",
            include_str!("lightning.wgsl"),
        )
    } else if quality {
        format!(
            "{}\n{}\nfn finish_lightning(rgb: vec3<f32>, pixel: vec2<f32>) -> vec3<f32> {{\n    var color = max(rgb, vec3<f32>(0.0));\n    if quality_on(QUALITY_TONEMAP) {{ color = tonemap_shoulder(color); }}\n    if quality_on(QUALITY_DITHER) {{ color = apply_dither_fast(color, pixel); }}\n    return color;\n}}\n{}",
            include_str!("atmosphere_common.wgsl"),
            include_str!("quality.wgsl"),
            include_str!("lightning.wgsl"),
        )
    } else {
        // Mismo hombro suave y dither IGN que `precipitation.rs` en SDR sin `quality.wgsl`.
        format!(
            "fn finish_lightning(rgb: vec3<f32>, pixel: vec2<f32>) -> vec3<f32> {{\n    let knee = 0.6;\n    let span = 0.4;\n    let xr = max(rgb.r, 0.0);\n    let xg = max(rgb.g, 0.0);\n    let xb = max(rgb.b, 0.0);\n    let color = vec3<f32>(\n        select(knee + span * (1.0 - exp(-(xr - knee) / span)), xr, xr <= knee),\n        select(knee + span * (1.0 - exp(-(xg - knee) / span)), xg, xg <= knee),\n        select(knee + span * (1.0 - exp(-(xb - knee) / span)), xb, xb <= knee),\n    );\n    let inner = fract(dot(pixel, vec2<f32>(0.06711056, 0.00583715)));\n    let noise = (fract(52.982919 * inner) - 0.5) / 255.0;\n    let slope = 2.0 * max(sqrt(max(color, vec3<f32>(0.0))), vec3<f32>(0.0387));\n    return max(color + slope * noise, vec3<f32>(0.0));\n}}\n{}",
            include_str!("lightning.wgsl"),
        )
    }
}

fn create_gpu(
    device: &Device,
    camera_layout: &BindGroupLayout,
    format: TextureFormat,
    depth: Depth,
    quality: bool,
) -> GpuResources {
    let params_init = LightningParams {
        eye_strength: [0.0; 4],
        flags: [0.0; 4],
    };
    let params_buf = device.create_buffer_init(&util::BufferInitDescriptor {
        label: Some("lightning params"),
        contents: bytemuck::bytes_of(&params_init),
        usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
    });
    let instances_buf = device.create_buffer(&BufferDescriptor {
        label: Some("lightning instances"),
        size: (MAX_INSTANCES * size_of::<BoltInstance>()) as u64,
        usage: BufferUsages::VERTEX | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
        label: Some("lightning"),
        entries: &[BindGroupLayoutEntry {
            binding: 0,
            visibility: ShaderStages::VERTEX,
            count: None,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: std::num::NonZeroU64::new(size_of::<LightningParams>() as u64),
            },
        }],
    });
    let bind_group = device.create_bind_group(&BindGroupDescriptor {
        label: Some("lightning"),
        layout: &layout,
        entries: &[BindGroupEntry {
            binding: 0,
            resource: params_buf.as_entire_binding(),
        }],
    });
    let shader = device.create_shader_module(ShaderModuleDescriptor {
        label: Some("lightning.wgsl"),
        source: ShaderSource::Wgsl(build_shader_source(format, quality).into()),
    });
    let pipeline_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
        label: Some("lightning"),
        bind_group_layouts: &[Some(camera_layout), Some(&layout)],
        immediate_size: 0,
    });
    let pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
        label: Some("lightning"),
        layout: Some(&pipeline_layout),
        vertex: VertexState {
            module: &shader,
            entry_point: Some("vs_lightning"),
            compilation_options: Default::default(),
            buffers: &[Some(VertexBufferLayout {
                array_stride: size_of::<BoltInstance>() as u64,
                step_mode: VertexStepMode::Instance,
                attributes: &INSTANCE_ATTRIBUTES,
            })],
        },
        primitive: PrimitiveState {
            topology: PrimitiveTopology::TriangleList,
            cull_mode: None,
            ..Default::default()
        },
        depth_stencil: Some(DepthStencilState {
            format: DEPTH_FORMAT,
            depth_write_enabled: Some(false),
            depth_compare: Some(match depth {
                Depth::Standard => CompareFunction::LessEqual,
                Depth::Reverse => CompareFunction::GreaterEqual,
            }),
            stencil: StencilState::default(),
            bias: DepthBiasState::default(),
        }),
        multisample: MultisampleState::default(),
        fragment: Some(FragmentState {
            module: &shader,
            entry_point: Some("fs_lightning"),
            compilation_options: Default::default(),
            targets: &[Some(ColorTargetState {
                format,
                // Suma aditiva en RGB sin alterar el alfa del destino.
                blend: Some(BlendState {
                    color: BlendComponent {
                        src_factor: BlendFactor::One,
                        dst_factor: BlendFactor::One,
                        operation: BlendOperation::Add,
                    },
                    alpha: BlendComponent {
                        src_factor: BlendFactor::Zero,
                        dst_factor: BlendFactor::One,
                        operation: BlendOperation::Add,
                    },
                }),
                write_mask: ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    });
    GpuResources {
        pipeline,
        params_buf,
        instances_buf,
        bind_group,
        format,
        depth,
        quality,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx_eq(a: [f32; 3], b: [f32; 3], eps: f32) -> bool {
        (a[0] - b[0]).abs() <= eps && (a[1] - b[1]).abs() <= eps && (a[2] - b[2]).abs() <= eps
    }

    #[test]
    fn estado_inicial_perezoso() {
        let bolt = Lightning::default();
        assert!(bolt.gpu.is_none());
        assert!(bolt.cached_key.is_none());
        assert!(bolt.scratch.is_empty());
        assert_eq!(bolt.scratch.capacity(), 0);
        assert_eq!(bolt.instance_count, 0);
    }

    #[test]
    #[ignore = "medición manual en release, sin GPU"]
    fn coste_clima_cpu_rayos() {
        let mut out = Vec::new();
        let start = std::time::Instant::now();
        for seed in 0..5_000 {
            generate_bolt(seed, [12., 210., -40.], [18., 66., -34.], &mut out);
            std::hint::black_box(&out);
        }
        println!(
            "geometría en ns por rayo {}",
            start.elapsed().as_nanos() / 5_000
        );
    }

    #[test]
    fn determinismo_y_clave_estable() {
        let top = [12.0, 210.0, -40.0];
        let ground = [18.0, 66.0, -34.0];
        let mut a = Vec::new();
        let mut b = Vec::new();
        let mut c = Vec::new();
        generate_bolt(77, top, ground, &mut a);
        generate_bolt(77, top, ground, &mut b);
        generate_bolt(78, top, ground, &mut c);
        assert!(!a.is_empty());
        assert_eq!(a, b, "misma semilla debe producir geometría idéntica");
        assert_ne!(a, c, "semillas distintas deben variar el trazado");

        assert_eq!(
            BoltKey::from_sanitized(5, [0.0, 10.0, -0.0], [1.0, 0.0, 2.0]),
            BoltKey::from_sanitized(5, [-0.0, 10.0, 0.0], [1.0, -0.0, 2.0])
        );
    }

    #[test]
    fn anclajes_continuidad_y_ramas_conectadas() {
        let cases = [
            ([0.0, 190.0, 0.0], [0.0, 64.0, 0.0]),
            ([24.0, 240.0, -16.0], [42.0, 72.0, 4.0]),
            ([-30.0, 120.0, 15.0], [-10.0, 64.0, 35.0]),
        ];
        for (seed, (top, ground)) in cases.into_iter().enumerate() {
            let mut out = Vec::new();
            generate_bolt(seed as u32 + 11, top, ground, &mut out);
            let trunk: Vec<&BoltInstance> = out
                .iter()
                .filter(|it| it.kind_tier[0] == KIND_SEGMENT && it.kind_tier[1] == 0.0)
                .collect();
            assert_eq!(trunk.len(), TRUNK_SEGMENTS);
            assert_eq!(trunk[0].a, top, "el inicio debe anclarse en top");
            assert_eq!(
                trunk[TRUNK_SEGMENTS - 1].b,
                ground,
                "el final debe anclarse en ground"
            );
            for pair in trunk.windows(2) {
                assert_eq!(pair[0].b, pair[1].a, "canal principal discontinuo");
            }

            let tier1: Vec<&BoltInstance> = out
                .iter()
                .filter(|it| it.kind_tier[0] == KIND_SEGMENT && it.kind_tier[1] == 1.0)
                .collect();
            assert!(!tier1.is_empty(), "debe haber ramas primarias");
            for seg in &tier1 {
                let connected =
                    trunk.iter().any(|p| p.a == seg.a) || tier1.iter().any(|p| p.b == seg.a);
                assert!(connected, "rama primaria desconectada en {:?}", seg.a);
            }

            let tier2: Vec<&BoltInstance> = out
                .iter()
                .filter(|it| it.kind_tier[0] == KIND_SEGMENT && it.kind_tier[1] == 2.0)
                .collect();
            for seg in &tier2 {
                let connected =
                    tier1.iter().any(|p| p.a == seg.a) || tier2.iter().any(|p| p.b == seg.a);
                assert!(connected, "rama secundaria desconectada en {:?}", seg.a);
            }

            let flare = out
                .iter()
                .find(|it| it.kind_tier[0] == KIND_CONTACT_FLARE)
                .expect("falta flare de contacto");
            let disc = out
                .iter()
                .find(|it| it.kind_tier[0] == KIND_GROUND_DISC)
                .expect("falta disco de contacto");
            let cloud = out
                .iter()
                .find(|it| it.kind_tier[0] == KIND_CLOUD_GLOW)
                .expect("falta resplandor en nube");
            assert!(approx_eq(
                flare.a,
                [ground[0], ground[1] + CONTACT_FLARE_LIFT, ground[2]],
                1.0e-5
            ));
            assert!(approx_eq(
                disc.a,
                [ground[0], ground[1] + GROUND_DISC_LIFT, ground[2]],
                1.0e-5
            ));
            assert_eq!(cloud.a, top);
            assert!(
                flare.style[2] > cloud.style[2],
                "el contacto en suelo debe dominar sobre el resplandor de nube"
            );
        }
    }

    #[test]
    fn generacion_acotada_y_direccional() {
        let mut out = Vec::new();
        let configs = [
            ([0.0, 260.0, 0.0], [0.0, 60.0, 0.0]),
            ([-120.0, 140.0, 80.0], [-95.0, 70.0, 52.0]),
            ([10.0, 18.0, 5.0], [10.0, 10.0, 5.0]),
        ];
        for (top, ground) in configs {
            let frame = BoltFrame::new(top, ground).expect("marco válido");
            let max_lat = frame.span * MAX_LATERAL_BRANCH + 1.0e-3;
            for seed in 0..16 {
                generate_bolt(seed, top, ground, &mut out);
                assert!(out.len() <= MAX_INSTANCES, "exceso: {}", out.len());
                assert!(out.len() > TRUNK_SEGMENTS + FLASH_QUADS);
                for it in &out {
                    assert!(is_finite_vec3(it.a) && is_finite_vec3(it.b));
                    assert!(it.style.iter().all(|v| v.is_finite() && *v > 0.0));
                    if it.kind_tier[0] == KIND_SEGMENT {
                        let pa = frame.proj(it.a);
                        let pb = frame.proj(it.b);
                        assert!(pa >= -1.0e-3 && pb <= frame.span + 1.0e-3);
                        assert!(pb > pa, "segmento no avanza de top a ground");
                        for p in [it.a, it.b] {
                            let base = add(frame.origin, scale(frame.axis, frame.proj(p)));
                            let lat = length(sub(p, base));
                            assert!(lat <= max_lat, "desvío lateral {lat} > {max_lat}");
                        }
                        if it.kind_tier[1] > 0.0 {
                            assert!(it.style[1] <= it.style[0], "las ramas deben afinarse");
                            assert!(it.style[3] <= it.style[2], "las ramas deben atenuarse");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn entradas_degeneradas_y_formatos() {
        let mut out = Vec::new();
        generate_bolt(1, [0.0, 10.0, 0.0], [0.0, 10.0, 0.0], &mut out);
        assert!(out.is_empty());
        generate_bolt(1, [f32::NAN, 10.0, 0.0], [0.0, 0.0, 0.0], &mut out);
        assert!(out.is_empty());
        generate_bolt(1, [0.0, 10.0, 0.0], [f32::INFINITY, 0.0, 0.0], &mut out);
        assert!(out.is_empty());

        assert_eq!(clamp_unit(f32::NAN), 0.0);
        assert_eq!(clamp_unit(-2.0), 0.0);
        assert_eq!(clamp_unit(3.0), 1.0);
        assert!(is_hdr_format(TextureFormat::Rgba16Float));
        assert!(!is_hdr_format(TextureFormat::Bgra8UnormSrgb));
    }

    #[test]
    fn subdivision_en_sitio_equivale_a_doble_buffer_y_valida_limites() {
        let top = [6.0, 180.0, -12.0];
        let ground = [14.0, 62.0, -4.0];
        let frame = BoltFrame::new(top, ground).expect("marco válido");
        let spec = ChainSpec {
            levels: BRANCH1_LEVELS,
            base_amp: frame.span * 0.14,
            amp_decay: 0.52,
            max_lateral: frame.span * MAX_LATERAL_TRUNK,
        };

        // Referencia con doble buffer para confirmar igualdad bit a bit de geometría y RNG.
        let mut ref_rng = BoltRng::new(12345);
        let mut current = vec![top, ground];
        let mut next = Vec::new();
        for level in 0..spec.levels {
            let amp = spec.base_amp * spec.amp_decay.powi(level as i32);
            next.clear();
            next.push(current[0]);
            for pair in current.windows(2) {
                let t = ref_rng.range(0.38, 0.62);
                let mid = lerp(pair[0], pair[1], t);
                let displaced = frame.clamp_lateral(
                    add(mid, frame.random_lateral(&mut ref_rng, amp)),
                    spec.max_lateral,
                );
                next.push(displaced);
                next.push(pair[1]);
            }
            std::mem::swap(&mut current, &mut next);
        }

        let mut buf = [[0.0; 3]; BRANCH1_POINTS];
        let mut rng = BoltRng::new(12345);
        let got = subdivide_chain(top, ground, spec, &frame, &mut rng, &mut buf);
        assert_eq!(got.len(), current.len());
        for (a, b) in got.iter().zip(&current) {
            assert_eq!(a.map(f32::to_bits), b.map(f32::to_bits));
        }
        assert_eq!(
            rng.state, ref_rng.state,
            "debe consumir exactamente el mismo RNG"
        );

        // Nivel 0 conserva extremos sin desplazar y sin consumir RNG.
        let mut zero_buf = [[0.0; 3]; 2];
        let zero_spec = ChainSpec { levels: 0, ..spec };
        let rng_before = rng.state;
        let zero = subdivide_chain(top, ground, zero_spec, &frame, &mut rng, &mut zero_buf);
        assert_eq!(zero, [top, ground].as_slice());
        assert_eq!(rng.state, rng_before);

        // Buffers cortos o niveles fuera de rango devuelven slice vacío sin pánico ni desbordamiento.
        let mut short_buf = [[0.0; 3]; BRANCH1_POINTS - 1];
        assert!(subdivide_chain(top, ground, spec, &frame, &mut rng, &mut short_buf).is_empty());
        let huge_spec = ChainSpec {
            levels: usize::BITS as usize - 1,
            ..spec
        };
        assert!(subdivide_chain(top, ground, huge_spec, &frame, &mut rng, &mut buf).is_empty());
        let max_spec = ChainSpec {
            levels: usize::MAX,
            ..spec
        };
        assert!(subdivide_chain(top, ground, max_spec, &frame, &mut rng, &mut buf).is_empty());
    }

    #[test]
    fn scratch_reserva_una_sola_vez_y_no_asigna_en_entradas_invalidas() {
        let mut scratch = Vec::new();
        generate_bolt(1, [0.0, 10.0, 0.0], [0.0, 10.0, 0.0], &mut scratch);
        assert_eq!(scratch.capacity(), 0);
        generate_bolt(1, [f32::NAN, 10.0, 0.0], [0.0, 0.0, 0.0], &mut scratch);
        assert_eq!(scratch.capacity(), 0);

        let top = [0.0, 220.0, 0.0];
        let ground = [12.0, 64.0, -8.0];
        generate_bolt(1, top, ground, &mut scratch);
        let first_cap = scratch.capacity();
        let first_ptr = scratch.as_ptr();
        assert_eq!(first_cap, MAX_INSTANCES);
        let mut fresh = Vec::new();
        generate_bolt(1, top, ground, &mut fresh);
        assert_eq!(scratch, fresh);

        for seed in 2..64 {
            generate_bolt(seed, top, ground, &mut scratch);
            assert_eq!(scratch.capacity(), first_cap, "no debe realocar scratch");
            assert_eq!(
                scratch.as_ptr(),
                first_ptr,
                "debe reutilizar el mismo buffer"
            );
            assert!(scratch.len() <= MAX_INSTANCES);
            let tier1_segs = scratch
                .iter()
                .filter(|it| it.kind_tier[0] == KIND_SEGMENT && it.kind_tier[1] == 1.0)
                .count();
            let tier2_segs = scratch
                .iter()
                .filter(|it| it.kind_tier[0] == KIND_SEGMENT && it.kind_tier[1] == 2.0)
                .count();
            assert!(tier1_segs <= MAX_BRANCH1 * BRANCH1_SEGMENTS);
            assert!(tier2_segs <= MAX_BRANCH2 * BRANCH2_SEGMENTS);
        }
    }
}
