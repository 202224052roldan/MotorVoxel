//! Capa de render independiente del backend.
//!
//! El motor (mundo, meshing, jobs) no debe saber si debajo hay wgpu o Vulkan puro.
//! Hoy solo existe `vx-render-wgpu`; `vx-render-ash` se enchufa aquí sin tocar el motor.
#![forbid(unsafe_code)]

pub mod atmosphere;
pub mod clouds;
pub mod emissive;
pub mod horizon;
pub mod lights;
pub mod lit_vertex;
pub mod occlusion;
pub mod overlay;

/// Mallas instanciadas disponibles en el cliente. La simulación elige perfiles aparte.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AnimalModel {
    #[default]
    Rabbit,
    Wolf,
    Lynx,
}

/// F10.2. Una instancia por conejo visible, independiente del generador y del reloj del render.
#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
pub struct RabbitInstance {
    /// Centro de los pies en bloques y rumbo en radianes (cero hacia +X).
    pub base_yaw: [f32; 4],
    /// Balanceo de patas, elevación de la zancada (o peso de nado negado),
    /// respiración y giro de orejas.
    pub motion: [f32; 4],
    /// Luz de cielo y de bloque (0..1), índice de pelaje e inclinación del salto.
    pub light_coat_pitch: [f32; 4],
}

/// Identidad y límites del dispositivo elegido, leídos en runtime (nunca asumidos).
#[derive(Debug, Clone)]
pub struct BackendInfo {
    pub name: String,
    pub backend: String,
    pub device_type: String,
    pub max_texture_dim: u32,
    pub max_array_layers: u32,
}

/// Mallas del terreno de un anillo. Las preparadas para un relevo también son residentes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TerrainBandStats {
    pub resident: u32,
    /// Mallas publicadas que pueden entrar en el pase antes del culling.
    pub ready: u32,
    pub draws: u32,
    pub triangles: u32,
}

/// Bandas en orden `×1`, `×2`, `×4` y cualquier otra escala.
pub const TERRAIN_BANDS: usize = 4;

/// Horizonte enviado al pase. Las hojas tapadas por el terreno también generan índices.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HorizonDrawStats {
    pub tiles: u32,
    pub draws: u32,
    pub triangles: u32,
}

/// Métricas del backend. La aplicación mide aparte el frame completo y el streaming.
#[derive(Debug, Clone, Copy, Default)]
pub struct FrameStats {
    /// Indica si se presentó un frame; false al omitir una superficie ocluida o sin imagen.
    pub presented: bool,
    /// Tiempo de pared de render(), incluida adquisición, presentación y recogida de métricas.
    pub render_ms: f32,
    /// Tiempo de pared de culling, grabación y submit; puede incluir esperas del driver.
    pub encode_submit_ms: f32,
    /// Secciones totales y dibujadas tras el culling.
    pub draws_total: u32,
    pub draws_visible: u32,
    /// Secciones de terreno dibujadas, excluidos cultivos y demás pases.
    pub terrain_sections_drawn: u32,
    /// Terreno volumétrico por escala, con residentes, candidatos y dibujos del frame.
    pub terrain_bands: [TerrainBandStats; TERRAIN_BANDS],
    pub horizon_draw: HorizonDrawStats,
    /// Cajas de región y sección probadas al seleccionar el terreno visible.
    pub terrain_aabb_tests: u32,
    /// Tiempo de CPU en microsegundos para seleccionar, resolver y ordenar las mallas visibles.
    pub terrain_culling_us: f32,
    /// Triángulos enviados en el frame.
    pub tris: u32,
    /// Draw y triángulos del fondo procedural de P7, separados de la geometría del mundo.
    /// Ambos son cero fuera de la ruta `--atmosphere`.
    pub atmosphere_draws: u32,
    pub atmosphere_tris: u32,
    /// Draws y triángulos del agua (F9), separados del mundo y del cielo. Cero sin agua.
    pub water_draws: u32,
    pub water_tris: u32,
    /// Bytes de **vértices residentes** en GPU: todas las secciones con geometría, también
    /// las que el culling descartó en este frame. Suma de los búferes de vértices, no del
    /// subconjunto visible. Tamaños lógicos de buffers; no asignaciones físicas del driver.
    pub vb_bytes: u64,
    /// Bytes de **índices residentes** en GPU, mismo criterio que [`FrameStats::vb_bytes`].
    /// Este es el campo que evita ocultar la memoria de índices (6 u32 por quad).
    pub ib_bytes: u64,
    /// Subconjunto de [`FrameStats::vb_bytes`] de las secciones **dibujadas** este frame
    /// (tras el culling). Se acumula en el mismo recorrido que ya hace el pase.
    pub vb_bytes_visible: u64,
    /// Subconjunto de [`FrameStats::ib_bytes`] de las secciones dibujadas este frame.
    pub ib_bytes_visible: u64,
    /// **Capacidad lógica** del array de texturas de bloques, en bytes: todas las
    /// capas del array A32 con sus seis mips (1 397 760 B con 256 capas y 32²).
    /// No mide VRAM física del driver ni bytes transferidos; excluye alineación interna.
    pub tex_bytes: u64,
    /// **Bytes útiles** realmente subidos al array: cadenas de mips de las capas activas
    /// (catálogo + capa auxiliar cutout), 5 460 B por capa. No crece al recargar una capa
    /// (se reescribe en su sitio) ni equivale a [`FrameStats::tex_bytes`].
    pub tex_useful_bytes: u64,
    /// Tiempo del pase de render de un frame anterior (ms), no uso total de GPU.
    /// None si no se midió o aún no hay una lectura disponible. Opt-in: VOXEL_GPU_TIMING=1.
    pub gpu_ms: Option<f32>,
    /// Tiempo de GPU de los tramos de nubes de un frame anterior (ms), separado de `gpu_ms`.
    /// None si las nubes están apagadas, bajo el agua, sin soporte de timestamps en ese tramo
    /// o aún sin lectura disponible. Opt-in: VOXEL_GPU_TIMING=1.
    pub gpu_clouds_ms: Option<f32>,
    /// Desglose `[raymarch, reproyección, composición]` en ms de los tres pases de nubes
    /// volumétricas. `None` en modo 2D (un solo tramo), apagadas o sin lectura disponible.
    pub gpu_clouds_passes_ms: Option<[f32; 3]>,

    // --- F7-P6: luces dinámicas móviles (0 y exactos en la ruta sin luces) ---
    /// Luces globales activas en el UBO (≤ 64). 0 sin luces dinámicas.
    pub active_lights: u32,
    /// Suma de índices de luz escritos en las secciones visibles de este frame.
    pub light_section_refs: u32,
    /// Bytes reales subidos por el camino de luces: UBO global (cabecera + luces
    /// activas) más payloads de sección que cambiaron. 0 si no hubo escritura.
    pub light_upload_bytes: u64,
    /// Coste de CPU de preparar luces y seleccionar por sección en este frame (µs).
    pub light_selection_us: f32,
}

impl FrameStats {
    /// Una línea para el informe del arnés y el panel de diagnóstico del juego.
    pub fn terrain_band_report(&self) -> String {
        use std::fmt::Write;

        let mut report = String::new();
        for (label, stats) in ["×1", "×2", "×4", "otras"]
            .into_iter()
            .zip(self.terrain_bands)
        {
            if label == "otras" && stats.resident == 0 {
                continue;
            }
            let _ = write!(
                report,
                "{label} {}/{} draws {} tris {} res | ",
                stats.draws, stats.ready, stats.triangles, stats.resident
            );
        }
        let h = self.horizon_draw;
        let _ = write!(
            report,
            "horizonte {} draws {} tris {} teselas",
            h.draws, h.triangles, h.tiles
        );
        report
    }
}

#[derive(Debug)]
pub enum RenderError {
    /// La swapchain ya no sirve (resize, alt-tab, minimizada): hay que recrearla.
    SurfaceOutdated,
    /// El dispositivo se ha perdido (TDR, crash del driver): no se puede continuar.
    DeviceLost(String),
    /// Error genérico con contexto.
    Other(String),
}

impl std::fmt::Display for RenderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RenderError::SurfaceOutdated => write!(f, "swapchain desactualizada"),
            RenderError::DeviceLost(m) => write!(f, "device perdido: {m}"),
            RenderError::Other(m) => write!(f, "{m}"),
        }
    }
}

impl std::error::Error for RenderError {}

/// Un backend gráfico. Deliberadamente pequeño: cada método se implementa dos veces
/// (wgpu hoy, ash mañana) y nada más.
pub trait RenderBackend {
    /// Mallas inmutables compartidas y paletas compactas por grupo visible.
    fn set_characters(&mut self, _batches: &[CharacterBatch]) {}

    /// Ambos grupos comparten el pase de instancias, sin copiar sus paletas.
    fn set_animated(&mut self, characters: &[CharacterBatch], _machines: &[CharacterBatch]) {
        self.set_characters(characters);
    }

    fn info(&self) -> &BackendInfo;
    fn size(&self) -> (u32, u32);

    /// Reserva el snapshot siguiente. El visible se conserva hasta completar todas las hojas.
    fn begin_horizon(&mut self, _leaves: u32, _cells: u32) -> Result<(), RenderError> {
        Err(RenderError::Other("backend sin horizonte".into()))
    }

    /// Sube una hoja de la pasada en curso.
    fn upload_horizon_tile(
        &mut self,
        _origin: [i32; 2],
        _vertices: &mut [horizon::Vertex],
    ) -> Result<(), RenderError> {
        Err(RenderError::Other("backend sin horizonte".into()))
    }

    /// Publica solo si el snapshot está completo.
    fn finish_horizon(&mut self) -> Result<(), RenderError> {
        Err(RenderError::Other("backend sin horizonte".into()))
    }

    /// Descarta el snapshot activo y pendiente del horizonte (si existe).
    fn clear_horizon(&mut self) {}

    /// Métricas de horizonte del backend cuando está activo.
    fn horizon_stats(&self) -> Option<horizon::Stats> {
        None
    }
    fn resize(&mut self, width: u32, height: u32);
    /// Sube (o reemplaza) la geometría de **una** sección. Streaming: se llama cuando
    /// llega del pool de trabajo.
    fn upload_section(
        &mut self,
        key: SectionKey,
        vertices: &[MeshVertex],
        indices: &[u32],
    ) -> Result<(), RenderError>;

    /// Sube (o reemplaza) la geometría **iluminada** de una sección (F7-P4).
    ///
    /// Recibe `LitVertex` de 12 B. El backend por defecto no la soporta: los dobles de
    /// prueba legacy no cambian y la ruta de 8 B sigue igual. Un backend que la soporte
    /// debe emparejarla con un pipeline cuyo layout de vértice sea el de 12 B.
    fn upload_section_lit(
        &mut self,
        key: SectionKey,
        vertices: &[crate::lit_vertex::LitVertex],
        indices: &[u32],
    ) -> Result<(), RenderError> {
        let _ = (key, vertices, indices);
        Err(RenderError::Other(
            "el backend no implementa la geometría iluminada".into(),
        ))
    }

    /// Sube (o reemplaza) la geometría iluminada de una sección con **escala** en `origin.w`
    /// (PR 2 LOD): `scale = 1.0` equivale a [`Self::upload_section_lit`]; `scale > 1.0` escala
    /// cada celda gruesa por `scale` (la sección ocupa `(32 · scale)³` bloques), ajusta su AABB
    /// de frustum y suprime la niebla vertical sobre ella en el shader.
    ///
    /// Aditivo: el backend por defecto la rechaza, sin romper los dobles de prueba existentes.
    fn upload_section_lit_scaled(
        &mut self,
        key: SectionKey,
        vertices: &[crate::lit_vertex::LitVertex],
        indices: &[u32],
        scale: f32,
    ) -> Result<(), RenderError> {
        let _ = (key, vertices, indices, scale);
        Err(RenderError::Other(
            "el backend no implementa la geometría iluminada escalada".into(),
        ))
    }

    /// Activa el pase de agua transparente (F9). Requiere la ruta de atmósfera de P7.
    fn enable_water(&mut self) -> Result<(), RenderError> {
        Err(RenderError::Other(
            "el backend no implementa el agua".into(),
        ))
    }

    /// Sube (o reemplaza) la malla de agua de **una** sección; vacía = la retira. Es una
    /// malla aparte del terreno: cambiar el agua nunca re-malla el terreno.
    fn upload_water_section(
        &mut self,
        key: SectionKey,
        vertices: &[crate::lit_vertex::LitVertex],
        indices: &[u32],
    ) -> Result<(), RenderError> {
        let _ = (key, vertices, indices);
        Err(RenderError::Other(
            "el backend no implementa el agua".into(),
        ))
    }

    /// Retira la malla de agua de una sección.
    fn remove_water_section(&mut self, key: SectionKey) {
        let _ = key;
    }

    /// ADR-010 fase A: activa la capa 2D de nubes (genera y sube el mapa de clima).
    /// Requiere la ruta de atmósfera. El backend por defecto no la soporta.
    fn enable_clouds(&mut self, config: clouds::CloudConfig) -> Result<(), RenderError> {
        let _ = config;
        Err(RenderError::Other(
            "el backend no implementa las nubes".into(),
        ))
    }

    /// Muestra una descarga solo durante su pulso de luz.
    fn set_lightning(&mut self, _bolt: Option<clouds::LightningFrame>) {}

    /// Extensión regional opcional, independiente del modo de nubes.
    fn set_front_map(&mut self, _map: Option<clouds::FrontMap<'_>>) {}

    /// El espesor es de presentación y nunca modifica la colisión.
    fn set_snow_cover(&mut self, _cover: Option<clouds::SnowCoverFrame<'_>>) {}

    /// Aplica el frente antes de actualizar las nubes. Una precipitación ausente
    /// detiene el pase local. Opcional en backends sin atmósfera.
    fn set_weather(
        &mut self,
        _weather: clouds::CloudWeather,
        _precipitation: Option<clouds::PrecipitationFrame<'_>>,
    ) {
    }

    /// Actualiza viento, cobertura y radio de las nubes. Sin nubes activas no hace nada.
    fn set_clouds(&mut self, frame: clouds::CloudFrame) -> Result<(), RenderError> {
        let _ = frame;
        Ok(())
    }

    /// Cambia el modo de las nubes en caliente (consola del juego). Devuelve el modo que quedó
    /// (en GL, `Volumetric` se queda en `Layer`). Requiere que `enable_clouds` se haya llamado
    /// antes.
    fn set_cloud_mode(
        &mut self,
        mode: clouds::CloudMode,
    ) -> Result<clouds::CloudMode, RenderError> {
        let _ = mode;
        Err(RenderError::Other(
            "el backend no admite cambiar las nubes en caliente".into(),
        ))
    }

    /// F8-P6.3: activa la malla de cultivos (sube sus texturas). Requiere la ruta iluminada.
    /// El backend por defecto no la soporta: los cultivos se simulan pero no se dibujan.
    fn enable_crops(&mut self) -> Result<(), RenderError> {
        Err(RenderError::Other(
            "el backend no implementa los cultivos".into(),
        ))
    }

    /// Sube (o reemplaza) la malla de cultivos de **una** sección; vacía = la retira. Es una
    /// malla aparte del terreno: crecer o cosechar nunca re-malla el terreno.
    fn upload_crop_section(
        &mut self,
        key: SectionKey,
        vertices: &[crate::lit_vertex::LitVertex],
        indices: &[u32],
    ) -> Result<(), RenderError> {
        let _ = (key, vertices, indices);
        Err(RenderError::Other(
            "el backend no implementa los cultivos".into(),
        ))
    }

    /// Retira la malla de cultivos de una sección.
    fn remove_crop_section(&mut self, key: SectionKey) {
        let _ = key;
    }

    /// Cambia la atmósfera a la preset subacuática (cámara dentro del agua) o la restaura.
    /// Solo reescribe el uniform cuando el estado cambia.
    fn set_underwater(&mut self, underwater: bool) {
        let _ = underwater;
    }

    /// Sustituye en marcha el cielo y la niebla (densidad, tramo despejado, márgenes). No
    /// cambia la máscara de calidad de P9, que se fija al crear el backend. Sin atmósfera
    /// activa no hace nada.
    fn set_atmosphere(&mut self, config: atmosphere::AtmosphereConfig) -> Result<(), RenderError> {
        let _ = config;
        Ok(())
    }

    /// Fija qué capas de textura brillan con su propio color (texturas emisivas). Es una
    /// capa aditiva: no cambia la luz de bloque ni las luces móviles. Solo tiene efecto en
    /// las rutas con atmósfera; sin ella no hace nada. Devuelve si se aplicó.
    fn set_emissive(&mut self, table: &emissive::EmissiveTable) -> Result<bool, RenderError> {
        let _ = table;
        Ok(false)
    }

    /// Descarga una sección (se alejó del jugador).
    fn remove_section(&mut self, key: SectionKey);

    /// Descarga una sección escalada subida con [`Self::upload_section_lit_scaled`] (PR 4 LOD).
    ///
    /// Con `scale == 1.0` equivale a [`Self::remove_section`]. En backends que separan el espacio
    /// de claves por escala (`×1`, `×2`, `×4`), retirar una macro-sección no toca la sección `×1`
    /// ni la del otro nivel en la misma esquina. Por defecto delega en [`Self::remove_section`].
    fn remove_section_scaled(&mut self, key: SectionKey, scale: f32) {
        let _ = scale;
        self.remove_section(key);
    }

    /// Secciones actualmente residentes en GPU.
    fn resident_sections(&self) -> usize;

    /// Indica si hay una malla de terreno ×1 en la sección.
    fn detail_mesh_resident(&self, _key: SectionKey) -> bool {
        false
    }

    /// Bytes de vértices e índices de una malla visible de terreno ×1.
    fn visible_detail_mesh_bytes(&self, _key: SectionKey) -> u64 {
        0
    }

    /// Indica si el backend puede preparar mallas fuera del pase y publicarlas juntas.
    fn supports_terrain_handoffs(&self) -> bool {
        false
    }

    /// Prepara o muestra una malla existente sin volver a subir sus búferes.
    fn set_terrain_mesh_visibility(
        &mut self,
        _key: SectionKey,
        _scale: f32,
        _visibility: TerrainMeshVisibility,
    ) {
    }

    /// Fija la cámara del frame.
    fn set_camera(&mut self, camera: Camera);

    /// Sustituye el contenido de **una** capa del atlas de bloques y sus mips (F4-P9).
    ///
    /// `mips[m]` son los texeles RGBA8 sRGB del nivel `m` (32, 16, 8, 4, 2, 1), ya generados
    /// por el llamante: esta capa no sabe de recetas. **No** re-meshea, **no** recrea el
    /// pipeline y **no** espera a la GPU (`write_texture` es *staging*); el orden de cola
    /// garantiza que el primer submit posterior muestrea el contenido nuevo.
    ///
    /// El backend por defecto no lo soporta: los dobles de prueba no lo necesitan y no se
    /// les impone. Devuelve [`LayerReload`] con las llamadas y bytes de la subida.
    fn reload_texture_layer(
        &mut self,
        layer: u16,
        mips: &[&[u8]],
    ) -> Result<LayerReload, RenderError> {
        let _ = (layer, mips);
        Err(RenderError::Other(
            "el backend no implementa la recarga de capas de textura".into(),
        ))
    }

    /// Sustituye la lista de luces dinámicas del frame (F7-P6). El backend la valida,
    /// deduplica, trunca y selecciona por sección; la ruta legacy y la P5 no la pagan.
    ///
    /// La implementación por defecto rechaza: los dobles legacy no cambian.
    fn set_dynamic_lights(
        &mut self,
        lights: &[crate::lights::DynamicLight],
    ) -> Result<(), RenderError> {
        let _ = lights;
        Err(RenderError::Other(
            "el backend no implementa luces dinámicas".into(),
        ))
    }

    /// Cambia el tier de luces por sección en caliente (F7-P8, degradación opt-in).
    ///
    /// Es un número del camino de luces ya activo: no re-meshea, no toca la rejilla ni
    /// las políticas de carga. El backend por defecto lo rechaza: los dobles legacy no
    /// cambian y un backend sin luces dinámicas no puede aceptar un tier.
    fn set_lights_per_section(&mut self, per_section: u8) -> Result<(), RenderError> {
        let _ = per_section;
        Err(RenderError::Other(
            "el backend no implementa el cambio de tier de luces".into(),
        ))
    }

    /// Sube a la GPU lo que cambió del volumen de oclusión de las luces móviles (ADR-007):
    /// cajas sucias y origen. Devuelve los bytes escritos.
    ///
    /// Solo la ruta creada con oclusión lo acepta; el resto (y los dobles) lo rechaza.
    fn upload_light_occlusion(
        &mut self,
        volume: &mut crate::occlusion::OcclusionVolume,
    ) -> Result<u64, RenderError> {
        let _ = volume;
        Err(RenderError::Other(
            "el backend no implementa la oclusión de luces".into(),
        ))
    }

    /// Reemplaza todas las instancias de conejo. Una lista vacía las retira.
    fn set_rabbits(&mut self, _instances: &[RabbitInstance]) {}

    /// Un lote por especie visible. Los backends sin fauna pueden omitirlo.
    fn set_animals(&mut self, model: AnimalModel, instances: &[RabbitInstance]) {
        if model == AnimalModel::Rabbit {
            self.set_rabbits(instances);
        }
    }

    /// Interfaz superpuesta del próximo frame (z_JUEGO): triángulos en píxeles de pantalla que
    /// se dibujan encima de todo. Se mantiene hasta la siguiente llamada; una lista vacía la
    /// quita. Los backends sin interfaz la ignoran.
    fn set_overlay(&mut self, vertices: &[overlay::OverlayVertex]) -> Result<(), RenderError> {
        let _ = vertices;
        Ok(())
    }

    /// Dibuja y presenta un frame. `t` es el tiempo en segundos desde el arranque.
    fn render(&mut self, t: f32) -> Result<FrameStats, RenderError>;
}

/// Informe de una recarga de capa del atlas (F4-P9).
///
/// Los tiempos son de **CPU**: preparación y *staging* de las escrituras. No incluyen el
/// trabajo de GPU ni ninguna espera; el backend no sincroniza para recargar.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LayerReload {
    /// Llamadas de subida realizadas (una por nivel de mip; 6 hoy).
    pub calls: usize,
    /// Bytes útiles subidos (5 460 = la cadena completa de una capa).
    pub bytes: usize,
    /// Coste de CPU de la subida, en milisegundos.
    pub cpu_ms: f32,
}

/// Ventana deslizante para percentiles (p50 / p95) sin allocar en el bucle.
pub struct StatsWindow {
    samples: Vec<f32>,
    next: usize,
    filled: usize,
}

impl StatsWindow {
    pub fn new(capacity: usize) -> Self {
        Self {
            samples: vec![0.0; capacity],
            next: 0,
            filled: 0,
        }
    }

    pub fn push(&mut self, v: f32) {
        self.samples[self.next] = v;
        self.next = (self.next + 1) % self.samples.len();
        self.filled = (self.filled + 1).min(self.samples.len());
    }

    pub fn mean(&self) -> f32 {
        if self.filled == 0 {
            return 0.0;
        }
        self.samples[..self.filled].iter().sum::<f32>() / self.filled as f32
    }

    pub fn percentile(&self, p: f32) -> f32 {
        if self.filled == 0 {
            return 0.0;
        }
        let mut v = self.samples[..self.filled].to_vec();
        v.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let idx = ((v.len() - 1) as f32 * p).round() as usize;
        v[idx]
    }

    pub fn len(&self) -> usize {
        self.filled
    }
    pub fn is_empty(&self) -> bool {
        self.filled == 0
    }
}
// ---------------------------------------------------------------- mundo en GPU

/// Vértice comprimido: **8 bytes exactos**.
///
/// `pos` son coordenadas locales a la sección (0..=32); su origen viaja por uniform.
/// `meta` lleva la normal (3 bits) y la capa de textura (13 bits, F4-P5).
/// El empaquetado binario y el layout de atributos conservan los 8 B originales.
/// La ruta F6 marca el bit 15 de pos.x y expresa las tres componentes en octavos.
/// Las APIs legacy y sus posiciones 0..=32 conservan exactamente sus bytes.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, bytemuck::Pod, bytemuck::Zeroable)]
pub struct MeshVertex {
    pub pos: [u16; 3],
    pub meta: u16,
}

const _: () = assert!(core::mem::size_of::<MeshVertex>() == 8);

impl MeshVertex {
    pub const SIZE: usize = 8;

    #[inline]
    /// La capa debe venir del TileMap, no del id del bloque.
    pub fn new(pos: [u16; 3], normal: u8, layer: u16) -> Self {
        debug_assert!(normal < 8);
        debug_assert!(layer < 8192);
        Self {
            pos,
            meta: ((normal as u16) << 13) | (layer & 0x1FFF),
        }
    }
}

/// Identificador de una sección del mundo (coordenadas de sección).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SectionKey(pub [i32; 3]);

/// Participación de una malla residente en los pases del mundo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TerrainMeshVisibility {
    /// Los búferes existen y quedan fuera del dibujo y de la máscara de cobertura.
    Staged,
    /// La malla participa en el dibujo y en la máscara de cobertura.
    Visible,
}

impl SectionKey {
    pub fn origin(&self) -> [f32; 3] {
        [
            self.0[0] as f32 * 32.0,
            self.0[1] as f32 * 32.0,
            self.0[2] as f32 * 32.0,
        ]
    }
    pub fn aabb(&self) -> ([f32; 3], [f32; 3]) {
        let o = self.origin();
        (o, [o[0] + 32.0, o[1] + 32.0, o[2] + 32.0])
    }

    /// Caja AABB en mundo para una sección escalada por `scale`: nace en [`Self::origin`] y
    /// ocupa `(32 · scale)³` bloques. Con `scale = 1.0` coincide bit a bit con [`Self::aabb`].
    pub fn aabb_scaled(&self, scale: f32) -> ([f32; 3], [f32; 3]) {
        let o = self.origin();
        let extent = 32.0 * scale;
        (o, [o[0] + extent, o[1] + extent, o[2] + extent])
    }
}

/// Cámara mínima: solo la matriz vista-proyección y la posición del ojo.
#[derive(Clone, Copy, Debug, Default)]
pub struct Camera {
    /// Vista-proyección en **column-major** (formato de glam y de WGSL).
    pub view_proj: [[f32; 4]; 4],
    pub eye: [f32; 3],
}

impl Camera {
    /// Matriz identidad (por si no se fija cámara).
    pub fn identity() -> Self {
        let mut m = [[0.0f32; 4]; 4];
        for (i, row) in m.iter_mut().enumerate() {
            row[i] = 1.0;
        }
        Self {
            view_proj: m,
            eye: [0.0; 3],
        }
    }
}

/// Plano del frustum en forma `ax + by + cz + d >= 0` (dentro).
#[derive(Clone, Copy, Debug)]
pub struct Plane {
    pub n: [f32; 3],
    pub d: f32,
}

impl Plane {
    /// ¿El extremo más cercano al semiespacio visible queda fuera?
    #[inline]
    pub fn excludes_aabb(&self, min: [f32; 3], max: [f32; 3]) -> bool {
        let x = if self.n[0] >= 0.0 { max[0] } else { min[0] };
        let y = if self.n[1] >= 0.0 { max[1] } else { min[1] };
        let z = if self.n[2] >= 0.0 { max[2] } else { min[2] };
        self.n[0] * x + self.n[1] * y + self.n[2] * z + self.d < 0.0
    }
}

/// Extrae los 6 planos del frustum de una matriz vista-proyección (Gribb-Hartmann).
pub fn frustum_planes(m: &[[f32; 4]; 4]) -> [Plane; 6] {
    // m está en COLUMN-MAJOR (glam/WGSL): la fila i se forma con el elemento i de cada columna.
    let row = |i: usize| [m[0][i], m[1][i], m[2][i], m[3][i]];
    let (r0, r1, r2, r3) = (row(0), row(1), row(2), row(3));
    let add = |a: [f32; 4], b: [f32; 4], s: f32| {
        [
            a[0] + s * b[0],
            a[1] + s * b[1],
            a[2] + s * b[2],
            a[3] + s * b[3],
        ]
    };
    let norm = |p: [f32; 4]| {
        let len = (p[0] * p[0] + p[1] * p[1] + p[2] * p[2]).sqrt().max(1e-6);
        Plane {
            n: [p[0] / len, p[1] / len, p[2] / len],
            d: p[3] / len,
        }
    };
    [
        norm(add(r3, r0, 1.0)),  // izquierda
        norm(add(r3, r0, -1.0)), // derecha
        norm(add(r3, r1, 1.0)),  // abajo
        norm(add(r3, r1, -1.0)), // arriba
        norm(add(r3, r2, 1.0)),  // cerca
        norm(add(r3, r2, -1.0)), // lejos
    ]
}

/// ¿El AABB está fuera de algún plano? (test conservador: puede dar falsos positivos dentro)
#[inline]
pub fn aabb_culled(planes: &[Plane; 6], min: [f32; 3], max: [f32; 3]) -> bool {
    planes.iter().any(|plane| plane.excludes_aabb(min, max))
}

#[cfg(test)]
mod backend_contract_tests {
    use super::*;

    /// Doble mínimo que no implementa ninguna capacidad opt-in: el contrato de los
    /// métodos nuevos es rechazar por defecto, para que un backend legacy no acepte
    /// un cambio de tier de luces como si lo hubiera aplicado.
    struct Double;

    impl RenderBackend for Double {
        fn info(&self) -> &BackendInfo {
            static INFO: std::sync::OnceLock<BackendInfo> = std::sync::OnceLock::new();
            INFO.get_or_init(|| BackendInfo {
                name: "doble".into(),
                backend: "test".into(),
                device_type: "Cpu".into(),
                max_texture_dim: 1,
                max_array_layers: 1,
            })
        }

        fn size(&self) -> (u32, u32) {
            (1, 1)
        }

        fn resize(&mut self, _width: u32, _height: u32) {}

        fn upload_section(
            &mut self,
            _key: SectionKey,
            _vertices: &[MeshVertex],
            _indices: &[u32],
        ) -> Result<(), RenderError> {
            Ok(())
        }

        fn remove_section(&mut self, _key: SectionKey) {}

        fn resident_sections(&self) -> usize {
            0
        }

        fn set_camera(&mut self, _camera: Camera) {}

        fn render(&mut self, _t: f32) -> Result<FrameStats, RenderError> {
            Ok(FrameStats::default())
        }
    }

    #[test]
    fn un_backend_sin_luces_rechaza_el_cambio_de_tier_por_defecto() {
        let mut backend = Double;
        assert!(backend.set_lights_per_section(8).is_err());
        assert!(backend.set_dynamic_lights(&[]).is_err());
        assert!(backend
            .upload_section_lit(SectionKey([0; 3]), &[], &[])
            .is_err());
    }

    #[test]
    fn la_subida_escalada_se_rechaza_por_defecto_y_aabb_scaled_respeta_la_escala() {
        let mut backend = Double;
        assert!(backend
            .upload_section_lit_scaled(SectionKey([0; 3]), &[], &[], 2.0)
            .is_err());
        let key = SectionKey([2, -1, 3]);
        assert_eq!(key.aabb_scaled(1.0), key.aabb());
        assert_eq!(
            key.aabb_scaled(2.0),
            ([64.0, -32.0, 96.0], [128.0, 32.0, 160.0])
        );
        assert_eq!(
            key.aabb_scaled(4.0),
            ([64.0, -32.0, 96.0], [192.0, 96.0, 224.0])
        );
    }

    #[test]
    fn cambiar_modo_de_nubes_se_rechaza_por_defecto() {
        use clouds::CloudMode;
        let mut backend = Double;
        for mode in [CloudMode::Off, CloudMode::Layer, CloudMode::Volumetric] {
            assert!(backend.set_cloud_mode(mode).is_err());
        }
    }
}

pub use vx_character::mesh::{Mesh as CharacterMesh, Vertex as CharacterVertex};

/// Instancias contiguas de una misma malla. La matriz ya incluye la escala y el rumbo.
#[derive(Default)]
pub struct CharacterBatch {
    pub mesh: std::sync::Arc<CharacterMesh>,
    pub bones: usize,
    pub matrices: Vec<[[f32; 4]; 4]>,
}
