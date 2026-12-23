//! Pase de agua de F9 (render transparente por espesor).
//!
//! Mismo render pass que el mundo, después del terreno y del cielo: mezcla alfa, prueba de
//! profundidad `LessEqual` y **sin** escribir profundidad. Reutiliza los grupos 0 (cámara y
//! atmósfera de P7), 1 (origen por sección) y 2 (atlas) del pipeline del terreno: no añade
//! ningún grupo. Los vértices son los `LitVertex` de 12 B; el pipeline declara además el `pad`
//! como atributo (el pipeline del terreno no lo lee).

use std::collections::{BTreeSet, HashMap};

use vx_render::horizon::Depth;
use vx_render::lit_vertex::LitVertex;
use vx_render::{aabb_culled, Plane, RenderError, SectionKey, TerrainMeshVisibility};
use wgpu::*;

use crate::origins::{Origins, ORIGIN_STRIDE, ORIGIN_USAGE};
use crate::GpuSection;

/// Atributos del vértice de agua: los cuatro del terreno más el `pad` (offset 10).
const WATER_ATTRIBUTES: [VertexAttribute; 5] = [
    VertexAttribute {
        offset: 0,
        shader_location: 0,
        format: VertexFormat::Uint16x2,
    },
    VertexAttribute {
        offset: 4,
        shader_location: 1,
        format: VertexFormat::Uint16,
    },
    VertexAttribute {
        offset: 6,
        shader_location: 2,
        format: VertexFormat::Uint16,
    },
    VertexAttribute {
        offset: 8,
        shader_location: 3,
        format: VertexFormat::Uint16,
    },
    VertexAttribute {
        offset: 10,
        shader_location: 4,
        format: VertexFormat::Uint16,
    },
];

fn water_vertex_layout() -> VertexBufferLayout<'static> {
    VertexBufferLayout {
        array_stride: LitVertex::SIZE as u64,
        step_mode: VertexStepMode::Vertex,
        attributes: &WATER_ATTRIBUTES,
    }
}

/// Contadores del pase de agua, separados de los del mundo y del cielo.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct WaterCounts {
    pub(crate) draws: u32,
    pub(crate) tris: u32,
}

/// Variante de profundidad, calidad y tamaño del grupo de sección del terreno.
pub(crate) struct WaterPipelineOptions {
    pub(crate) binding_bytes: u64,
    pub(crate) depth: Depth,
    pub(crate) quality: bool,
}

/// Recursos del agua: pipeline, secciones residentes y su buffer de orígenes propio.
pub(crate) struct WaterRuntime {
    pipeline: RenderPipeline,
    section_layout: BindGroupLayout,
    sections: HashMap<SectionKey, GpuSection>,
    staged: BTreeSet<SectionKey>,
    origins: Origins,
    /// Orden de dibujo reutilizado entre frames (de lejos a cerca).
    order: Vec<(f32, SectionKey)>,
}

impl WaterRuntime {
    /// `camera_layout` y `section_layout` deben ser los del pipeline del terreno: el grupo 0
    /// se comparte tal cual y el grupo 1 solo cambia de buffer de orígenes.
    #[cfg(test)]
    pub(crate) fn new(
        device: &Device,
        color_format: TextureFormat,
        camera_layout: &BindGroupLayout,
        section_layout: &BindGroupLayout,
        blocks_layout: &BindGroupLayout,
    ) -> Self {
        Self::new_with_binding(
            device,
            color_format,
            camera_layout,
            section_layout,
            blocks_layout,
            16,
        )
    }

    /// Igual que [`Self::new`], pero enlazando `binding_bytes` por slot.
    ///
    /// La ruta de luces de F7 enlaza 160 B por sección (origen + payload de índices); si el
    /// agua se dibuja con ese pipeline, su bind group tiene que cubrir el mismo tamaño mínimo.
    /// F13-P6a lo necesita para renderizar escenas con agua **y** luces dinámicas.
    #[cfg(test)]
    pub(crate) fn new_with_binding(
        device: &Device,
        color_format: TextureFormat,
        camera_layout: &BindGroupLayout,
        section_layout: &BindGroupLayout,
        blocks_layout: &BindGroupLayout,
        binding_bytes: u64,
    ) -> Self {
        Self::new_configured(
            device,
            color_format,
            camera_layout,
            section_layout,
            blocks_layout,
            WaterPipelineOptions {
                binding_bytes,
                depth: Depth::Standard,
                quality: false,
            },
        )
    }

    pub(crate) fn new_configured(
        device: &Device,
        color_format: TextureFormat,
        camera_layout: &BindGroupLayout,
        section_layout: &BindGroupLayout,
        blocks_layout: &BindGroupLayout,
        options: WaterPipelineOptions,
    ) -> Self {
        let mut source = format!(
            "{}\n{}",
            include_str!("atmosphere_common.wgsl"),
            include_str!("water.wgsl")
        );
        let fragment = if options.quality {
            // El grupo 0 compartido ya contiene el uniform de calidad en el binding 3.
            source.push('\n');
            source.push_str(include_str!("quality.wgsl"));
            source.push('\n');
            source.push_str(include_str!("water_quality.wgsl"));
            "fs_quality"
        } else {
            "fs_main"
        };
        let shader = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("water.wgsl"),
            source: ShaderSource::Wgsl(source.into()),
        });
        let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("water"),
            bind_group_layouts: &[
                Some(camera_layout),
                Some(section_layout),
                Some(blocks_layout),
            ],
            immediate_size: 0,
        });
        let blend = BlendState {
            color: BlendComponent {
                src_factor: BlendFactor::SrcAlpha,
                dst_factor: BlendFactor::OneMinusSrcAlpha,
                operation: BlendOperation::Add,
            },
            alpha: BlendComponent {
                src_factor: BlendFactor::One,
                dst_factor: BlendFactor::OneMinusSrcAlpha,
                operation: BlendOperation::Add,
            },
        };
        let pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("water"),
            layout: Some(&layout),
            vertex: VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[Some(water_vertex_layout())],
            },
            // Sin culling: la superficie se ve también desde debajo del agua.
            primitive: PrimitiveState {
                topology: PrimitiveTopology::TriangleList,
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: Some(DepthStencilState {
                format: crate::DEPTH_FORMAT,
                depth_write_enabled: Some(false),
                depth_compare: Some(match options.depth {
                    Depth::Standard => CompareFunction::LessEqual,
                    Depth::Reverse => CompareFunction::GreaterEqual,
                }),
                stencil: StencilState::default(),
                bias: DepthBiasState::default(),
            }),
            multisample: MultisampleState::default(),
            fragment: Some(FragmentState {
                module: &shader,
                entry_point: Some(fragment),
                compilation_options: Default::default(),
                targets: &[Some(ColorTargetState {
                    format: color_format,
                    blend: Some(blend),
                    write_mask: ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let origins =
            Origins::new_with_binding(device, section_layout, ORIGIN_USAGE, options.binding_bytes);
        Self {
            pipeline,
            section_layout: section_layout.clone(),
            sections: HashMap::new(),
            staged: BTreeSet::new(),
            origins,
            order: Vec::new(),
        }
    }

    /// Sube (o reemplaza) la malla de agua de una sección; vacía = la retira.
    pub(crate) fn upload(
        &mut self,
        device: &Device,
        queue: &Queue,
        key: SectionKey,
        vertices: &[LitVertex],
        indices: &[u32],
    ) -> Result<(), RenderError> {
        if let Some(bad) = indices.iter().find(|&&i| i as usize >= vertices.len()) {
            return Err(RenderError::Other(format!(
                "agua: índice {bad} fuera de rango ({} vértices)",
                vertices.len()
            )));
        }
        crate::upload_buffers_gpu(
            device,
            queue,
            &mut self.origins,
            &mut self.sections,
            &self.section_layout,
            key,
            bytemuck::cast_slice(vertices),
            indices,
        );
        // La marca de visibilidad no se toca al subir: `Staged` puede haberse registrado antes
        // de que existiera la malla de agua y debe sobrevivir hasta `Visible` o `remove`. Si
        // una subida la retirara, el agua que llegue después se dibujaría en pleno relevo.
        Ok(())
    }

    pub(crate) fn remove(&mut self, key: SectionKey) {
        self.sections.remove(&key);
        self.staged.remove(&key);
        self.origins.free(key);
    }

    /// Marca el agua como preparada (oculta) o visible.
    ///
    /// La marca se registra aunque la malla de agua todavía no exista: el relevo del terreno
    /// ×1 se prepara antes de que llegue su subida, y si la marca se perdiera el agua quedaría
    /// visible mientras dura el relevo. Persiste hasta `Visible` o [`Self::remove`], y `draw`
    /// filtra las secciones marcadas.
    pub(crate) fn set_visibility(&mut self, key: SectionKey, visibility: TerrainMeshVisibility) {
        match visibility {
            TerrainMeshVisibility::Staged => {
                self.staged.insert(key);
            }
            TerrainMeshVisibility::Visible => {
                self.staged.remove(&key);
            }
        }
    }

    /// Graba el agua dentro del pase abierto, de lejos a cerca. No hay lectura de profundidad.
    pub(crate) fn draw(
        &mut self,
        pass: &mut RenderPass<'_>,
        planes: &[Plane; 6],
        eye: [f32; 3],
        camera_bg: &BindGroup,
        blocks_bg: &BindGroup,
    ) -> WaterCounts {
        let mut counts = WaterCounts::default();
        if self.sections.is_empty() {
            return counts;
        }
        self.order.clear();
        for (key, section) in &self.sections {
            if self.staged.contains(key) || aabb_culled(planes, section.aabb_min, section.aabb_max)
            {
                continue;
            }
            let center = [
                0.5 * (section.aabb_min[0] + section.aabb_max[0]),
                0.5 * (section.aabb_min[1] + section.aabb_max[1]),
                0.5 * (section.aabb_min[2] + section.aabb_max[2]),
            ];
            let d = [center[0] - eye[0], center[1] - eye[1], center[2] - eye[2]];
            self.order
                .push((d[0] * d[0] + d[1] * d[1] + d[2] * d[2], *key));
        }
        // Orden total estable (distancia, luego clave): sin dependencia del HashMap.
        self.order
            .sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, camera_bg, &[]);
        pass.set_bind_group(2, blocks_bg, &[]);
        for (_, key) in &self.order {
            let section = &self.sections[key];
            let offset = (u64::from(section.slot) * ORIGIN_STRIDE) as u32;
            pass.set_bind_group(1, self.origins.bind_group(), &[offset]);
            pass.set_vertex_buffer(0, section.geometry.vertex_slice());
            pass.set_index_buffer(section.geometry.index_slice(), IndexFormat::Uint32);
            pass.draw_indexed(0..section.index_count, 0, 0..1);
            counts.draws += 1;
            counts.tris += section.index_count / 3;
        }
        counts
    }
}
