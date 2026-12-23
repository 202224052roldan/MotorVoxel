//! Luces dinámicas móviles (F7-P6): datos de 32 B, preparación global, selección por
//! sección con histéresis y empaquetado real de los uniforms.
//!
//! Regla dura del diseño (D4): una luz que se mueve **no toca la rejilla**. Este módulo no
//! conoce bloques, mallas ni versiones; solo produce datos para el uniform buffer y la
//! lista de índices de cada sección. No hay estado por luz en la rejilla ni invalidación.
//!
//! ## Layouts reales (los mismos que el WGSL de producción)
//!
//! El array de índices de sección **no** se escribe como `array<u32, 32>`: en el espacio
//! uniform de WGSL ese array tendría stride 16 y no 4. Se empaqueta como
//! `array<vec4<u32>, 8>` (32 índices en 128 B exactos) y el contador va detrás:
//!
//! `text
//! slot de sección (stride 256 B, dynamic offset)
//!   0..16     origin: vec4<f32>                 (lo escribe Origins, P4)
//!   16..144   light_index: array<vec4<u32>, 8>  (128 B = 32 índices u32)
//!   144..148  light_count: u32
//!   148..160  relleno hasta el tamaño 160 del struct WGSL
//!   160..256  no usado (el stride sigue siendo 256)
//! `
//!
//! El buffer global de luces:
//!
//! `text
//!   0..16     header: vec4<u32>                 (x = count)
//!   16..2064  data: array<GpuLight, 64>         (64 x 32 B)
//! `
//!
//! `GpuLight` son dos `vec4<f32>`: `pos_r = (x, y, z, radio)` y
//! `color_i = (r*i, g*i, b*i, 1/radio²)`. Los bytes se empaquetan aquí, no en el backend,
//! para que CPU y pruebas compartan una sola definición.

use std::collections::HashMap;

use crate::Plane;

/// Luces globales activas en el UBO (límite elegido en la spec `6.4).
pub const MAX_GLOBAL_LIGHTS: usize = 64;
/// Índices de luz por sección (tope del tier moderno, spec `6.9).
pub const MAX_SECTION_LIGHTS: usize = 32;
/// Bytes de una luz en el UBO global.
pub const LIGHT_BYTES: usize = 32;
/// Cabecera `vec4<u32>` del UBO global.
pub const GLOBAL_HEADER_BYTES: usize = 16;
/// Tamaño total del UBO global: 16 + 64*32 = 2 064 B.
pub const GLOBAL_LIGHTS_BYTES: usize = GLOBAL_HEADER_BYTES + MAX_GLOBAL_LIGHTS * LIGHT_BYTES;
/// Vectores `vec4<u32>` que empaquetan los 32 índices de una sección.
pub const SECTION_INDEX_VECTORS: usize = MAX_SECTION_LIGHTS / 4;
/// Bytes del payload de luces de una sección: 8*16 (índices) + 4 (count) + 12 (relleno).
pub const SECTION_LIGHT_PAYLOAD_BYTES: usize = SECTION_INDEX_VECTORS * 16 + 16;
/// Bytes usados del slot de sección: 16 de origen + payload.
pub const SECTION_UNIFORM_BYTES: usize = 16 + SECTION_LIGHT_PAYLOAD_BYTES;
/// Stride de los slots de sección; múltiplo de la alineación típica de dynamic offset.
pub const SECTION_STRIDE: usize = 256;
/// Tope de entradas de entrada que se examinan antes de truncar; acota memoria y coste.
pub const MAX_GLOBAL_INPUT_LIGHTS: usize = 256;
/// Tope conservador de coordenada para que d^2 y dot(d,d) sigan siendo finitos en f32.
/// Se aplica a los límites personalizados; los valores por defecto (1e6) quedan muy por
/// debajo.
pub const MAX_SAFE_ABS_POSITION: f32 = 1.0e18;

/// Tope defensivo de secciones con estado de histéresis retenido. El backend llama a
/// LightSelector::forget_section al descargar; este tope evita que un uso externo
/// incorrecto haga crecer el mapa sin límite.
pub const MAX_TRACKED_SECTIONS: usize = 4096;

/// Identificador **persistente** de una luz. No es un índice del UBO: los índices cambian
/// al reordenar la lista y la histéresis debe sobrevivir a ese reordenamiento.
#[repr(transparent)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LightId(u32);

impl LightId {
    /// Identificador reservado para la antorcha en la mano.
    pub const HAND: Self = Self(1);

    /// Crea un id válido (distinto de cero).
    pub fn new(value: u32) -> Option<Self> {
        (value != 0).then_some(Self(value))
    }

    /// Valor numérico.
    pub const fn get(self) -> u32 {
        self.0
    }
}

impl Default for LightId {
    /// Id cero (inválido): sirve para construir datos a propósito inválidos en pruebas.
    fn default() -> Self {
        Self(0)
    }
}

/// Tipo de luz. Solo se usa para prioridad y documentación; el shader no lo ve.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum LightKind {
    /// Antorcha de la mano: reservada en las 27 secciones del jugador.
    Hand,
    /// Proyectil: vida corta y radio 6–8 en las fixtures.
    Projectile,
    /// Mob luminoso: radio 8–10 en las fixtures.
    Mob,
    /// Luz de la escena de estrés (`--lights`).
    Stress,
    /// Otra luz puntual (por ejemplo, una lámpara móvil externa).
    Static,
}

impl LightKind {
    const fn priority(self) -> u8 {
        match self {
            Self::Hand => 0,
            Self::Projectile => 1,
            Self::Mob => 2,
            Self::Stress => 3,
            Self::Static => 4,
        }
    }
}

/// Límites de validación de una luz. Se aplican antes de escribir cualquier uniform: un
/// dato inválido se descarta (y se cuenta), nunca se propaga a la GPU ni provoca pánico.
#[derive(Clone, Copy, Debug)]
pub struct LightLimits {
    /// Radio mínimo aceptado.
    pub min_radius: f32,
    /// Radio máximo aceptado.
    pub max_radius: f32,
    /// Intensidad máxima aceptada (mayor que cero).
    pub max_intensity: f32,
    /// Componente de color máxima aceptada.
    pub max_color: f32,
    /// Coordenada absoluta máxima aceptada.
    pub max_abs_position: f32,
}

impl Default for LightLimits {
    fn default() -> Self {
        Self {
            min_radius: 0.25,
            max_radius: 256.0,
            max_intensity: 16.0,
            max_color: 4.0,
            max_abs_position: 1_000_000.0,
        }
    }
}

/// Una luz inválida o una selección que ya no se puede resolver.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LightError {
    /// Identificador cero.
    InvalidId,
    /// Posición no finita o fuera del límite.
    Position,
    /// Radio no finito, negativo o fuera del rango.
    Radius,
    /// Componente de color no finita o fuera del rango.
    Color,
    /// Intensidad no finita, no positiva o fuera del rango.
    Intensity,
    /// Hueco de sección inválido (0 o mayor que 32).
    SectionCapacity(u8),
    /// Histéresis no finita o fuera de 0..=1.
    Hysteresis,
    /// Un id seleccionado ya no está en la lista global actual.
    StaleSelection,
    /// Índices o cuenta fuera de rango para el payload de sección.
    SectionPayload,
    /// Los límites personalizados no son representables o son incoherentes.
    Limits,
    /// La luz es válida como entrada, pero sus valores derivados no caben en f32.
    Representation,
}

impl std::fmt::Display for LightError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidId => write!(f, "id de luz cero"),
            Self::Position => write!(f, "posición de luz no finita o fuera de límite"),
            Self::Radius => write!(f, "radio de luz fuera de rango"),
            Self::Color => write!(f, "color de luz no finito o fuera de rango"),
            Self::Intensity => write!(f, "intensidad de luz no finita o fuera de rango"),
            Self::SectionCapacity(value) => {
                write!(f, "luces por sección fuera de 1..=32: {value}")
            }
            Self::Hysteresis => write!(f, "histéresis fuera de 0..=1 o no finita"),
            Self::StaleSelection => write!(f, "la selección contiene un id que ya no existe"),
            Self::SectionPayload => write!(f, "payload de índices de sección inválido"),
            Self::Limits => write!(f, "límites de luz inválidos o no representables"),
            Self::Representation => {
                write!(f, "valores derivados de la luz no representables en f32")
            }
        }
    }
}

impl std::error::Error for LightError {}

/// Valida los límites como configuración, no solo los valores de la luz.
fn validate_limits(limits: &LightLimits) -> Result<(), LightError> {
    let finite = [
        limits.min_radius,
        limits.max_radius,
        limits.max_intensity,
        limits.max_color,
        limits.max_abs_position,
    ]
    .iter()
    .all(|value| value.is_finite());
    if !finite
        || limits.min_radius <= 0.0
        || limits.max_radius < limits.min_radius
        || limits.max_intensity <= 0.0
        || limits.max_color < 0.0
        || limits.max_abs_position <= 0.0
        || limits.max_abs_position > MAX_SAFE_ABS_POSITION
    {
        return Err(LightError::Limits);
    }
    Ok(())
}

/// Una luz puntual móvil, en unidades de mundo. Se valida al preparar el frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DynamicLight {
    /// Identificador persistente (histéresis y deduplicación por este valor).
    pub id: LightId,
    /// Tipo (prioridad y documentación).
    pub kind: LightKind,
    /// Centro de la luz.
    pub position: [f32; 3],
    /// Radio de influencia; fuera de él la contribución es exactamente cero.
    pub radius: f32,
    /// Color lineal en 0..=max_color.
    pub color: [f32; 3],
    /// Intensidad lineal en (0, max_intensity].
    pub intensity: f32,
}

impl DynamicLight {
    /// Construye y valida una luz con los límites por defecto.
    pub fn new(
        id: LightId,
        kind: LightKind,
        position: [f32; 3],
        radius: f32,
        color: [f32; 3],
        intensity: f32,
    ) -> Result<Self, LightError> {
        let light = Self {
            id,
            kind,
            position,
            radius,
            color,
            intensity,
        };
        light.validate(&LightLimits::default())?;
        Ok(light)
    }

    /// Valida la luz contra unos límites explícitos.
    ///
    /// Además de los campos de entrada, comprueba los **valores derivados** que se
    /// escriben al uniform: r^2, 1/r^2, color * intensidad y una cota de posición que
    /// mantiene finito d^2. Un límite NaN/infinito o incoherente no puede desactivar la
    /// validación: se rechaza la configuración entera con Limits.
    pub fn validate(&self, limits: &LightLimits) -> Result<(), LightError> {
        validate_limits(limits)?;
        if self.id.get() == 0 {
            return Err(LightError::InvalidId);
        }
        if self
            .position
            .iter()
            .any(|value| !value.is_finite() || value.abs() > limits.max_abs_position)
        {
            return Err(LightError::Position);
        }
        if !self.radius.is_finite()
            || self.radius < limits.min_radius
            || self.radius > limits.max_radius
        {
            return Err(LightError::Radius);
        }
        let radius_sq = self.radius * self.radius;
        if !radius_sq.is_finite() || radius_sq <= 0.0 {
            return Err(LightError::Radius);
        }
        let inv_radius_sq = 1.0 / radius_sq;
        if !inv_radius_sq.is_finite() || inv_radius_sq <= 0.0 {
            return Err(LightError::Radius);
        }
        if self
            .color
            .iter()
            .any(|value| !value.is_finite() || *value < 0.0 || *value > limits.max_color)
        {
            return Err(LightError::Color);
        }
        if !self.intensity.is_finite()
            || self.intensity <= 0.0
            || self.intensity > limits.max_intensity
        {
            return Err(LightError::Intensity);
        }
        for value in &self.color {
            if !(*value * self.intensity).is_finite() {
                return Err(LightError::Representation);
            }
        }
        Ok(())
    }

    /// Empaqueta la luz en su forma de GPU.
    ///
    /// Devuelve error si algún valor derivado no cabe en f32, aunque los campos de entrada
    /// hayan pasado la validación con límites personalizados. Así no puede escribirse un
    /// uniform infinito ni se aplica un clamp silencioso.
    pub fn gpu(&self) -> Result<GpuLight, LightError> {
        let radius_sq = self.radius * self.radius;
        if !radius_sq.is_finite() || radius_sq <= 0.0 {
            return Err(LightError::Radius);
        }
        let inv_r2 = 1.0 / radius_sq;
        if !inv_r2.is_finite() || inv_r2 <= 0.0 {
            return Err(LightError::Radius);
        }
        let color_intensity = [
            self.color[0] * self.intensity,
            self.color[1] * self.intensity,
            self.color[2] * self.intensity,
            inv_r2,
        ];
        if color_intensity[..3].iter().any(|value| !value.is_finite()) {
            return Err(LightError::Representation);
        }
        Ok(GpuLight {
            pos_radius: [
                self.position[0],
                self.position[1],
                self.position[2],
                self.radius,
            ],
            color_intensity,
        })
    }
}

/// Luz empaquetada para el UBO global: **32 B exactos**, dos `vec4<f32>`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct GpuLight {
    /// `xyz` = centro, `w` = radio.
    pub pos_radius: [f32; 4],
    /// `rgb` = color*intensidad (lineal), `w` = 1/radio².
    pub color_intensity: [f32; 4],
}

const _: () = assert!(core::mem::size_of::<GpuLight>() == LIGHT_BYTES);
const _: () = assert!(core::mem::offset_of!(GpuLight, pos_radius) == 0);
const _: () = assert!(core::mem::offset_of!(GpuLight, color_intensity) == 16);

impl GpuLight {
    /// Posición del centro.
    pub fn position(&self) -> [f32; 3] {
        [self.pos_radius[0], self.pos_radius[1], self.pos_radius[2]]
    }

    /// Radio.
    pub fn radius(&self) -> f32 {
        self.pos_radius[3]
    }

    /// Color lineal premultiplicado por intensidad.
    pub fn color(&self) -> [f32; 3] {
        [
            self.color_intensity[0],
            self.color_intensity[1],
            self.color_intensity[2],
        ]
    }

    /// `1/radio²`.
    pub fn inv_radius_sq(&self) -> f32 {
        self.color_intensity[3]
    }
}

/// Payload de luces de una sección, con el MISMO layout que el `SectionU` de WGSL:
/// 32 índices en 8 `vec4<u32>` (128 B), contador en 128..132 y relleno hasta 144 B.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct SectionLightData {
    /// Índices en el UBO global (0..=63); los no usados quedan a cero.
    pub indices: [u32; MAX_SECTION_LIGHTS],
    /// Número de índices válidos (0..=32).
    pub count: u32,
    /// Relleno hasta 144 B; siempre cero.
    pub pad: [u32; 3],
}

const _: () = assert!(core::mem::size_of::<SectionLightData>() == SECTION_LIGHT_PAYLOAD_BYTES);
const _: () = assert!(core::mem::offset_of!(SectionLightData, indices) == 0);
const _: () = assert!(core::mem::offset_of!(SectionLightData, count) == 128);
const _: () = assert!(core::mem::offset_of!(SectionLightData, pad) == 132);

impl SectionLightData {
    /// Payload vacío (count 0, índices a cero).
    pub const fn empty() -> Self {
        Self {
            indices: [0; MAX_SECTION_LIGHTS],
            count: 0,
            pad: [0; 3],
        }
    }

    /// Construye y valida un payload: count ≤ 32 e índices < 64 en las posiciones usadas.
    pub fn new(indices: &[u32]) -> Result<Self, LightError> {
        if indices.len() > MAX_SECTION_LIGHTS {
            return Err(LightError::SectionPayload);
        }
        if indices
            .iter()
            .any(|index| *index >= MAX_GLOBAL_LIGHTS as u32)
        {
            return Err(LightError::SectionPayload);
        }
        let mut data = Self::empty();
        data.indices[..indices.len()].copy_from_slice(indices);
        data.count = indices.len() as u32;
        Ok(data)
    }

    /// Bytes exactos que se suben al slot (144 B); el `count` va en el offset 128.
    pub fn bytes(&self) -> &[u8] {
        bytemuck::bytes_of(self)
    }
}

/// Resultado de la selección de una sección, expresado en **IDs persistentes**.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SectionSelection {
    ids: [u32; MAX_SECTION_LIGHTS],
    count: u32,
}

impl Default for SectionSelection {
    fn default() -> Self {
        Self::empty()
    }
}

impl SectionSelection {
    /// Selección vacía.
    pub const fn empty() -> Self {
        Self {
            ids: [0; MAX_SECTION_LIGHTS],
            count: 0,
        }
    }

    /// Número de luces seleccionadas.
    pub const fn count(&self) -> u32 {
        self.count
    }

    /// ¿Sin luces?
    pub const fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// IDs (solo los `count` primeros son válidos).
    pub fn ids(&self) -> &[u32] {
        &self.ids[..self.count as usize]
    }

    /// ID en una posición, si existe.
    pub fn id(&self, index: usize) -> Option<LightId> {
        (index < self.count as usize)
            .then(|| LightId::new(self.ids[index]))
            .flatten()
    }

    /// Resuelve los IDs contra la lista global actual y produce el payload de la sección.
    pub fn to_payload(&self, lights: &PreparedLights) -> Result<SectionLightData, LightError> {
        let mut indices = [0u32; MAX_SECTION_LIGHTS];
        for (slot, id) in self.ids().iter().enumerate() {
            let Some(id) = LightId::new(*id) else {
                return Err(LightError::StaleSelection);
            };
            let Some(index) = lights.index_of(id) else {
                return Err(LightError::StaleSelection);
            };
            indices[slot] = index;
        }
        SectionLightData::new(&indices[..self.count as usize])
    }
}

/// Una luz ya validada, con su forma de GPU y la información que usa la selección.
#[derive(Clone, Copy, Debug)]
pub struct PreparedLight {
    /// Identificador persistente.
    pub id: LightId,
    /// Tipo.
    pub kind: LightKind,
    /// Centro.
    pub position: [f32; 3],
    /// Radio.
    pub radius: f32,
    /// Intensidad.
    pub intensity: f32,
    /// Datos exactos de GPU.
    pub gpu: GpuLight,
}

/// Lista global preparada para un frame: deduplicada por id, filtrada por frustum,
/// truncada a 64 y **ordenada por id** para que los índices del UBO sean estables entre
/// frames mientras el conjunto de luces no cambie.
#[derive(Clone, Debug, Default)]
pub struct PreparedLights {
    entries: Vec<PreparedLight>,
    /// Scratch reutilizado para deduplicar/truncar sin allocar cada frame.
    scratch: Vec<PreparedLight>,
    hand: Option<LightId>,
    dropped: u32,
}

impl PreparedLights {
    /// Prepara una lista desde luces crudas. No pánica con datos inválidos: los descarta.
    pub fn prepare(
        lights: &[DynamicLight],
        camera_eye: [f32; 3],
        view_proj: &[[f32; 4]; 4],
        limits: &LightLimits,
    ) -> Self {
        let mut prepared = Self::default();
        prepared.prepare_into(lights, camera_eye, view_proj, limits);
        prepared
    }

    /// Igual que [PreparedLights::prepare], reutilizando la capacidad del vector.
    pub fn prepare_into(
        &mut self,
        lights: &[DynamicLight],
        camera_eye: [f32; 3],
        view_proj: &[[f32; 4]; 4],
        limits: &LightLimits,
    ) {
        let mut raw = std::mem::take(&mut self.entries);
        raw.clear();
        self.hand = None;
        self.dropped = 0;

        let planes = crate::frustum_planes(view_proj);
        let input = lights.len().min(MAX_GLOBAL_INPUT_LIGHTS);
        self.dropped = self.dropped.saturating_add((lights.len() - input) as u32);

        for light in &lights[..input] {
            if light.validate(limits).is_err() {
                self.dropped = self.dropped.saturating_add(1);
                continue;
            }
            // La antorcha se reserva siempre; el resto solo si su esfera toca el frustum
            // (una luz fuera del frustum no puede contribuir a ningún píxel visible).
            if light.kind != LightKind::Hand
                && !sphere_intersects_frustum(&planes, light.position, light.radius)
            {
                continue;
            }
            let gpu = match light.gpu() {
                Ok(gpu) => gpu,
                Err(_) => {
                    self.dropped = self.dropped.saturating_add(1);
                    continue;
                }
            };
            raw.push(PreparedLight {
                id: light.id,
                kind: light.kind,
                position: light.position,
                radius: light.radius,
                intensity: light.intensity,
                gpu,
            });
        }

        // Orden por (id, prioridad) y deduplicación: dos luces con el mismo id son la
        // misma luz; se conserva la de tipo Hand si aparece como antorcha y candidata.
        raw.sort_by(|a, b| {
            a.id.cmp(&b.id)
                .then(a.kind.priority().cmp(&b.kind.priority()))
        });
        let mut unique = std::mem::take(&mut self.scratch);
        unique.clear();
        unique.reserve(raw.len().min(MAX_GLOBAL_LIGHTS));
        for entry in raw.drain(..) {
            if unique.last().is_some_and(|last| last.id == entry.id) {
                // Ya ordenado por prioridad: la primera aparición es la preferida.
                self.dropped = self.dropped.saturating_add(1);
                continue;
            }
            unique.push(entry);
        }

        if unique.len() > MAX_GLOBAL_LIGHTS {
            // Reserva una plaza para la antorcha: si se truncara fuera, las 27 secciones
            // del jugador no podrían referenciarla.
            let hand_index = unique
                .iter()
                .position(|entry| entry.kind == LightKind::Hand);
            let mut hand = hand_index.map(|index| unique.remove(index));
            let budget = if hand.is_some() {
                MAX_GLOBAL_LIGHTS - 1
            } else {
                MAX_GLOBAL_LIGHTS
            };
            let excess = unique.len().saturating_sub(budget);
            unique.sort_by(|a, b| {
                score(b, camera_eye)
                    .total_cmp(&score(a, camera_eye))
                    .then(a.id.cmp(&b.id))
            });
            unique.truncate(budget);
            self.dropped = self.dropped.saturating_add(excess as u32);
            if let Some(light) = hand.take() {
                unique.push(light);
            }
        }

        // Orden estable por id: los índices del UBO no cambian si el conjunto no cambia.
        unique.sort_by_key(|entry| (entry.id, entry.kind.priority()));
        self.hand = unique
            .iter()
            .find(|entry| entry.kind == LightKind::Hand)
            .map(|entry| entry.id);
        // Se conservan las dos capacidades: entries para la lista final y scratch para el
        // siguiente frame. No hay asignación por frame una vez calentado.
        self.entries = unique;
        self.scratch = raw;
    }

    /// Luces preparadas, ordenadas por id.
    pub fn entries(&self) -> &[PreparedLight] {
        &self.entries
    }

    /// Número de luces globales activas (≤ 64).
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// ¿No hay luces?
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// ID de la antorcha reservada, si está en la lista.
    pub fn hand_id(&self) -> Option<LightId> {
        self.hand
    }

    /// Entradas descartadas por inválidas, duplicadas o por los topes de memoria.
    pub fn dropped(&self) -> u32 {
        self.dropped
    }

    /// Índice del UBO de un id persistente.
    pub fn index_of(&self, id: LightId) -> Option<u32> {
        self.entries
            .binary_search_by_key(&id, |entry| entry.id)
            .ok()
            .map(|index| index as u32)
    }

    /// Luz preparada por índice de UBO.
    pub fn light(&self, index: usize) -> Option<&PreparedLight> {
        self.entries.get(index)
    }

    /// Bytes reales que se escriben del UBO global: cabecera + solo las luces activas.
    pub fn upload_bytes(&self) -> usize {
        GLOBAL_HEADER_BYTES + self.entries.len() * LIGHT_BYTES
    }

    /// Construye los bytes exactos del upload global. Reutiliza `out` para no allocar por
    /// frame: cabecera de 16 B y después `count` luces de 32 B.
    pub fn write_upload(&self, out: &mut Vec<u8>) {
        out.clear();
        out.extend_from_slice(&(self.entries.len() as u32).to_le_bytes());
        out.extend_from_slice(&[0u8; 12]);
        for entry in &self.entries {
            out.extend_from_slice(bytemuck::bytes_of(&entry.gpu));
        }
    }
}

/// Puntuación de truncado global: `intensidad / (1 + distancia a la cámara)`.
fn score(light: &PreparedLight, camera_eye: [f32; 3]) -> f32 {
    let d = if camera_eye.iter().all(|value| value.is_finite()) {
        let dx = light.position[0] - camera_eye[0];
        let dy = light.position[1] - camera_eye[1];
        let dz = light.position[2] - camera_eye[2];
        (dx * dx + dy * dy + dz * dz).sqrt()
    } else {
        0.0
    };
    // Todos los valores están validados; aun así se evita un NaN si el llamante usara
    // límites distintos. El fallback no rompe el orden determinista.
    let value = light.intensity / (1.0 + d);
    if value.is_finite() {
        value
    } else {
        0.0
    }
}

/// Distancia euclídea de un punto al AABB (0 si está dentro). Negativos incluidos.
pub fn distance_to_aabb(point: [f32; 3], min: [f32; 3], max: [f32; 3]) -> f32 {
    let mut d2 = 0.0f32;
    for axis in 0..3 {
        let value = point[axis];
        let low = min[axis];
        let high = max[axis];
        if !(low.is_finite() && high.is_finite() && value.is_finite()) {
            return f32::INFINITY;
        }
        let delta = if value < low {
            low - value
        } else if value > high {
            value - high
        } else {
            0.0
        };
        d2 += delta * delta;
    }
    d2.sqrt()
}

/// ¿La esfera toca el AABB? Inclusivo en el borde: `distancia == radio` cuenta como toque.
/// Un radio negativo, NaN o un AABB invertido no intersectan y no producen pánico.
pub fn sphere_intersects_aabb(center: [f32; 3], radius: f32, min: [f32; 3], max: [f32; 3]) -> bool {
    if !radius.is_finite() || radius < 0.0 {
        return false;
    }
    if (0..3).any(|axis| !min[axis].is_finite() || !max[axis].is_finite() || min[axis] > max[axis])
    {
        return false;
    }
    let distance = distance_to_aabb(center, min, max);
    distance.is_finite() && distance <= radius
}

/// ¿La esfera toca el frustum? Conservador: si un plano o la esfera tienen valores no
/// finitos, devuelve `true` para no descartar una luz por una matriz inválida. El borde
/// (`distancia == -radio`) cuenta como dentro.
pub fn sphere_intersects_frustum(planes: &[Plane; 6], center: [f32; 3], radius: f32) -> bool {
    if !radius.is_finite() || radius < 0.0 {
        return radius == 0.0;
    }
    if center.iter().any(|value| !value.is_finite()) {
        return true;
    }
    for plane in planes {
        if plane.n.iter().any(|value| !value.is_finite()) || !plane.d.is_finite() {
            continue;
        }
        let signed =
            plane.n[0] * center[0] + plane.n[1] * center[1] + plane.n[2] * center[2] + plane.d;
        if signed < -radius {
            return false;
        }
    }
    true
}

/// Sección de 32³ que contiene un punto de mundo. `None` con valores no finitos o fuera
/// del rango de `i32`; no pánica.
pub fn section_of_world(point: [f32; 3]) -> Option<[i32; 3]> {
    let mut section = [0i32; 3];
    for axis in 0..3 {
        let value = point[axis];
        if !value.is_finite() {
            return None;
        }
        let scaled = (f64::from(value) / 32.0).floor();
        if scaled < f64::from(i32::MIN) || scaled > f64::from(i32::MAX) {
            return None;
        }
        section[axis] = scaled as i32;
    }
    Some(section)
}

/// ¿Dos secciones son la misma o vecinas en las 26 direcciones (bloque 3×3×3)?
pub fn sections_are_neighbors(a: [i32; 3], b: [i32; 3]) -> bool {
    (0..3).all(|axis| (i64::from(a[axis]) - i64::from(b[axis])).abs() <= 1)
}

/// Configuración del camino de luces dinámicas: tier por sección e histéresis.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LightsConfig {
    /// Luces por sección (1..=32). El tier se cambia con este número; el shader y el
    /// camino son los mismos para 4, 8, 16 o 32.
    pub per_section: u8,
    /// Margen de histéresis en 0..=1 (0 lo desactiva; 0.20 por defecto).
    pub hysteresis: f32,
}

impl Default for LightsConfig {
    fn default() -> Self {
        Self {
            per_section: 8,
            hysteresis: 0.20,
        }
    }
}

impl LightsConfig {
    /// Valida la configuración sin construir el selector.
    pub fn validate(self) -> Result<(), LightError> {
        LightSelector::with_hysteresis(self.per_section, self.hysteresis).map(|_| ())
    }
}

/// Selección por sección con histéresis **por ID**. El estado solo guarda los ids
/// seleccionados la última vez que se evaluó la sección; no guarda índices del UBO.
#[derive(Debug)]
pub struct LightSelector {
    per_section: u8,
    hysteresis: f32,
    previous: HashMap<[i32; 3], PreviousSelection>,
    frame: u64,
    last_candidates: u32,
    last_selected: u32,
    last_hand_forced: bool,
}

#[derive(Clone, Copy, Debug)]
struct PreviousSelection {
    ids: [u32; MAX_SECTION_LIGHTS],
    count: u32,
    last_frame: u64,
}

#[derive(Clone, Copy, Debug)]
struct Candidate {
    id: u32,
    score: f32,
}

impl LightSelector {
    /// Crea un selector con histéresis por defecto (20 %). `per_section` debe estar en
    /// 1..=32: el tier se cambia con este número, no con otro shader ni otro camino.
    pub fn new(per_section: u8) -> Result<Self, LightError> {
        Self::with_hysteresis(per_section, 0.20)
    }

    /// Variante con histéresis explícita (0..=1); útil para pruebas y medición.
    pub fn with_hysteresis(per_section: u8, hysteresis: f32) -> Result<Self, LightError> {
        if per_section == 0 || usize::from(per_section) > MAX_SECTION_LIGHTS {
            return Err(LightError::SectionCapacity(per_section));
        }
        if !hysteresis.is_finite() || !(0.0..=1.0).contains(&hysteresis) {
            return Err(LightError::Hysteresis);
        }
        Ok(Self {
            per_section,
            hysteresis,
            previous: HashMap::new(),
            frame: 0,
            last_candidates: 0,
            last_selected: 0,
            last_hand_forced: false,
        })
    }

    /// Luces por sección de este tier.
    pub fn per_section(&self) -> u8 {
        self.per_section
    }

    /// Cambia el tier en caliente (F7-P8, degradación opt-in por calidad).
    ///
    /// Es el mismo número que usa [LightSelector::select] como límite: el shader y el
    /// camino no cambian, solo cuántos índices se seleccionan por sección. El historial
    /// de histéresis por id se conserva (los ids retenidos siguen siendo válidos; el
    /// nuevo límite solo recorta cuántos entran). Un valor inválido se rechaza y
    /// conserva el tier anterior; nunca deja el selector en un estado inválido.
    pub fn set_per_section(&mut self, per_section: u8) -> Result<(), LightError> {
        if per_section == 0 || usize::from(per_section) > MAX_SECTION_LIGHTS {
            return Err(LightError::SectionCapacity(per_section));
        }
        self.per_section = per_section;
        Ok(())
    }

    /// Candidatas que tocaban el AABB en la última selección (para métricas/pruebas).
    pub fn last_candidates(&self) -> u32 {
        self.last_candidates
    }

    /// Luces seleccionadas en la última sección evaluada.
    pub fn last_selected(&self) -> u32 {
        self.last_selected
    }

    /// ¿La última sección evaluada recibió la antorcha reservada?
    pub fn last_hand_forced(&self) -> bool {
        self.last_hand_forced
    }

    /// Número de secciones con estado de histéresis.
    pub fn tracked_sections(&self) -> usize {
        self.previous.len()
    }

    /// Olvida una sección descargada. El backend la llama al liberar el slot: el historial
    /// no crece con las secciones que ya no existen.
    pub fn forget_section(&mut self, key: [i32; 3]) {
        self.previous.remove(&key);
    }

    /// Vacía todo el historial (por ejemplo, al reconstruir la escena).
    pub fn clear(&mut self) {
        self.previous.clear();
        self.frame = 0;
    }

    /// Selecciona hasta `per_section` luces para una sección visible.
    ///
    /// * `key` es la sección; `aabb` su caja en mundo (coordenadas negativas incluidas).
    /// * La antorcha (`LightKind::Hand`) se reserva **siempre** en las 27 secciones que
    ///   rodean al jugador (`player_section`), aunque el AABB no la toque y aunque el cupo
    ///   esté lleno; no depende del frustum.
    /// * El resto se ordena por `intensidad / (1 + distancia al AABB)` con bonus de
    ///   histéresis para las luces que ya estaban; un empate se rompe por id ascendente.
    pub fn select(
        &mut self,
        key: [i32; 3],
        aabb: ([f32; 3], [f32; 3]),
        lights: &PreparedLights,
        player_section: [i32; 3],
    ) -> SectionSelection {
        self.frame = self.frame.saturating_add(1);
        let (min, max) = aabb;
        if (0..3).any(|axis| !(min[axis].is_finite() && max[axis].is_finite())) {
            self.previous.remove(&key);
            self.last_candidates = 0;
            self.last_selected = 0;
            self.last_hand_forced = false;
            return SectionSelection::empty();
        }

        let hand = lights.hand_id();
        let hand_forced = hand.is_some() && sections_are_neighbors(key, player_section);
        let previous = self.previous.get(&key).copied();

        let mut candidates = [Candidate { id: 0, score: 0.0 }; MAX_GLOBAL_LIGHTS];
        let mut count = 0usize;
        for light in lights.entries() {
            if hand_forced && Some(light.id) == hand {
                continue;
            }
            if !sphere_intersects_aabb(light.position, light.radius, min, max) {
                continue;
            }
            let distance = distance_to_aabb(light.position, min, max);
            if !distance.is_finite() {
                continue;
            }
            let mut score = light.intensity / (1.0 + distance);
            if previous.is_some_and(|previous| {
                previous.ids[..previous.count as usize].contains(&light.id.get())
            }) {
                score *= 1.0 + self.hysteresis;
            }
            if !score.is_finite() {
                continue;
            }
            candidates[count] = Candidate {
                id: light.id.get(),
                score,
            };
            count += 1;
        }
        candidates[..count].sort_by(|a, b| b.score.total_cmp(&a.score).then(a.id.cmp(&b.id)));

        let mut selection = SectionSelection::empty();
        let mut used = 0usize;
        if hand_forced {
            if let Some(hand) = hand {
                selection.ids[0] = hand.get();
                selection.count = 1;
                used = 1;
            }
        }
        let limit = usize::from(self.per_section);
        for candidate in &candidates[..count] {
            if used >= limit {
                break;
            }
            selection.ids[used] = candidate.id;
            used += 1;
        }
        selection.count = used as u32;
        self.last_candidates = count as u32;
        self.last_selected = used as u32;
        self.last_hand_forced = hand_forced;

        // Historial acotado: si el llamante no avisa de una descarga, se evita crecer sin
        // límite sacrificando la entrada más antigua (no se retiene nada para siempre).
        if !self.previous.contains_key(&key) && self.previous.len() >= MAX_TRACKED_SECTIONS {
            if let Some(oldest) = self
                .previous
                .iter()
                .min_by_key(|(_, state)| state.last_frame)
                .map(|(key, _)| *key)
            {
                self.previous.remove(&oldest);
            }
        }
        let mut ids = [0u32; MAX_SECTION_LIGHTS];
        ids.copy_from_slice(&selection.ids);
        self.previous.insert(
            key,
            PreviousSelection {
                ids,
                count: selection.count,
                last_frame: self.frame,
            },
        );
        selection
    }
}

#[cfg(test)]
mod tests;
