//! Identidad y rango del mundo (F13-P2, spec §3.4 y §11).
//!
//! F13 todavía **no escribe disco**: no hay formato de partida (F6 declara sus ediciones
//! de sesión). Lo que se fija aquí es el **espacio de claves** para que F8/F14 no tengan
//! que rehacerlo: la semilla, el mundo, la versión de generación y el rango vertical son
//! parte de la identidad, y una partida guardada no podrá abrir un mundo con otra clave
//! sin migración explícita.
//!
//! * [\`WorldSpec\`] describe el mundo que se va a generar (semilla, tipo, versión y rango).
//! * [\`WorldKey\`] congela la identidad mínima con los nombres de la spec §3.4
//!   (\`seed\`, \`kind\`, \`gen_version\`, \`vertical_min\`, \`vertical_max\`, \`sections_high\`).
//!
//! \`gen_version\` sube **solo** cuando cambia la generación de un mundo que ya existía. El
//! mundo vertical nace con su propia versión: no se puede confundir con los mundos de
//! 96/256 bloques que siguen intactos.

use crate::gen::hydro::HydroId;
use crate::gen::WorldKind;

/// Versión de generación de los mundos clásicos y de Paisaje (sin cambios en F13-P2).
pub const GEN_VERSION_LEGACY: u16 = 1;
/// Versión de generación del mundo vertical (F13-P2: fondo, re-centrado, cuevas).
pub const GEN_VERSION_VERTICAL: u16 = 2;
/// Versión de generación de los mundos verticales **con biomas** (F13-P6a: clima, materiales,
/// cuevas calizas/profundas y árboles). Cambia la generación respecto de P2, así que sube.
///
/// La 3 fue la primera; la 7 fue el relieve v2 (G1 de ADR-011); la 9 es Biomas v2 (G2 de ADR-011):
/// clima ampliado ×3, plataforma costera, bandas de costa/pantano más anchas y dunas en desierto.
pub const GEN_VERSION_BIOMES: u16 = 9;
/// Versión del terreno con los seis biomas de Paisaje. La 4 fue la primera; la 5 repartió las
/// regiones; la 8 fue el relieve v2 (G1) y la 10 es Biomas v2 (G2 de ADR-011).
pub const GEN_VERSION_VERTICAL_SCENIC: u16 = 10;

/// Base de las versiones de generación **con capa de hidrografía** (F13-P7).
///
/// La versión con capa es `GEN_VERSION_HYDRO_BASE + identidad de la capa`: queda por
/// encima de cualquier versión sin capa (1..=10), deja 255 combinaciones y dos capas
/// distintas nunca comparten clave de mundo (spec-agua-y-clima §3.4: un mundo no se
/// regenera distinto en silencio). Con la capa apagada la versión es la de siempre.
///
/// Fue `0x0400` en v1, `0x0700` en G1 y pasa a `0x0900` en G2 (Biomas v2).
pub const GEN_VERSION_HYDRO_BASE: u16 = 0x0900;
/// Espacio de versiones hidrológicas exclusivo del terreno con Paisaje. `0x0500` fue el
/// de la versión 4; `0x0600` el de la 5; `0x0800` el de G1 y `0x0A00` el de G2 (Biomas v2).
pub const GEN_VERSION_SCENIC_HYDRO_BASE: u16 = 0x0A00;

/// Primer valor de cualquier versión con capa de hidrografía, de cualquier generación.
///
/// Las versiones sin capa (1..=10) quedan por debajo y las con capa por encima, incluidas las de
/// terrenos antiguos (`0x0400`, `0x0500`, `0x0600`, `0x0700`, `0x0800`): sirve para distinguir
/// «con ríos» de «sin ríos» aunque la versión sea vieja.
pub const GEN_VERSION_HYDRO_MIN: u16 = 0x0400;

/// Versión de generación que corresponde a un tipo de mundo **con o sin** capa de
/// hidrografía (F13-P7).
///
/// Cada generación con biomas tiene su propio rango de claves hidrológicas; los otros
/// mundos ignoran la capa (ver `gen::generate_section_with`).
pub const fn gen_version_with_hydro(kind: WorldKind, hydro: Option<HydroId>) -> u16 {
    match hydro {
        Some(id) if matches!(kind, WorldKind::VerticalScenic) => {
            GEN_VERSION_SCENIC_HYDRO_BASE + id.value() as u16
        }
        Some(id) if kind.is_biomes() => GEN_VERSION_HYDRO_BASE + id.value() as u16,
        _ => gen_version_of(kind),
    }
}

/// Versión de generación que corresponde a un tipo de mundo.
pub const fn gen_version_of(kind: WorldKind) -> u16 {
    match kind {
        WorldKind::Vertical => GEN_VERSION_VERTICAL,
        WorldKind::VerticalBiomes => GEN_VERSION_BIOMES,
        WorldKind::VerticalScenic => GEN_VERSION_VERTICAL_SCENIC,
        _ => GEN_VERSION_LEGACY,
    }
}

/// Descripción completa del mundo que se genera: tipo, semilla, versión y rango vertical.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WorldSpec {
    kind: WorldKind,
    seed: u32,
    gen_version: u16,
    sy_min: i32,
    sy_max: i32,
    /// Capa de hidrografía activa (F13-P7), si la hay. Va dentro de `gen_version`; se
    /// guarda aparte solo para que el mundo pueda decir con qué capa se generó.
    hydro: Option<HydroId>,
}

impl WorldSpec {
    /// Mundo con el rango que le corresponde a su tipo (clásicos 0..2, Paisaje 0..7,
    /// vertical -8..24) y **sin** capa de hidrografía.
    pub const fn new(kind: WorldKind, seed: u32) -> Self {
        Self {
            kind,
            seed,
            gen_version: gen_version_of(kind),
            sy_min: kind.sy_min(),
            sy_max: kind.sy_max(),
            hydro: None,
        }
    }

    /// Mundo con una capa de hidrografía por su identidad (F13-P7).
    ///
    /// La `gen_version` deja de ser la de siempre: con capa se genera otro mundo (hay
    /// cauce), así que su clave **no puede** coincidir con la de un mundo sin capa.
    pub const fn with_hydro_id(kind: WorldKind, seed: u32, hydro: Option<HydroId>) -> Self {
        // Solo el mundo de producto acepta la capa: en los demás se genera igual, así que
        // la spec no debe **anotar** una capa que la generación ignora.
        let hydro = if kind.is_biomes() { hydro } else { None };
        Self {
            kind,
            seed,
            gen_version: gen_version_with_hydro(kind, hydro),
            sy_min: kind.sy_min(),
            sy_max: kind.sy_max(),
            hydro,
        }
    }

    /// Mundo con una capa de hidrografía concreta (atajo de [`Self::with_hydro_id`] que
    /// toma la identidad de la propia capa).
    pub fn with_hydro(
        kind: WorldKind,
        seed: u32,
        hydro: Option<&dyn crate::gen::HydroLayer>,
    ) -> Self {
        Self::with_hydro_id(kind, seed, hydro.map(|layer| layer.id()))
    }

    /// Atajo para el mundo vertical: rango -256..+799 (33 secciones, \`sy\` -8..=24).
    pub const fn vertical(seed: u32) -> Self {
        Self::new(WorldKind::Vertical, seed)
    }

    pub const fn kind(&self) -> WorldKind {
        self.kind
    }

    pub const fn seed(&self) -> u32 {
        self.seed
    }

    pub const fn gen_version(&self) -> u16 {
        self.gen_version
    }

    /// Identidad de la capa de hidrografía con la que se genera este mundo (F13-P7), si la
    /// hay. La `gen_version` ya la lleva codificada.
    pub const fn hydro(&self) -> Option<HydroId> {
        self.hydro
    }

    pub const fn sy_min(&self) -> i32 {
        self.sy_min
    }

    pub const fn sy_max(&self) -> i32 {
        self.sy_max
    }

    /// Secciones verticales de una columna (rango inclusive).
    pub const fn sections_high(&self) -> i32 {
        self.sy_max - self.sy_min + 1
    }

    /// Primer bloque del mundo (inclusive).
    pub const fn min_y(&self) -> i32 {
        self.sy_min * crate::SEC as i32
    }

    /// Último bloque del mundo (inclusive).
    pub const fn max_y(&self) -> i32 {
        (self.sy_max + 1) * crate::SEC as i32 - 1
    }

    /// Nivel del mar de este mundo: delega en [`WorldKind::sea_level`] para que la
    /// generación y el agua tengan **una sola** fuente (el vertical lo re-centra en 384).
    pub const fn sea_level(&self) -> i32 {
        self.kind.sea_level()
    }

    /// ¿La sección \`sy\` cae dentro del rango de este mundo?
    pub const fn contains_section(&self, sy: i32) -> bool {
        sy >= self.sy_min && sy <= self.sy_max
    }

    /// ¿El bloque \`y\` cae dentro del rango de este mundo?
    pub const fn contains_y(&self, y: i32) -> bool {
        y >= self.min_y() && y <= self.max_y()
    }

    /// Identidad del mundo (§3.4) para guardados, red y claves de caché.
    pub const fn key(&self) -> WorldKey {
        WorldKey {
            seed: self.seed,
            kind: self.kind,
            gen_version: self.gen_version,
            vertical_min: self.min_y(),
            vertical_max: self.max_y(),
            sections_high: self.sections_high() as u16,
        }
    }
}

/// Clave de mundo de la spec §3.4.
///
/// Dos mundos con la misma clave generan **exactamente** el mismo mundo; si cambia
/// \`gen_version\` o el rango, la clave es otra y una partida guardada necesitará migración.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WorldKey {
    seed: u32,
    kind: WorldKind,
    gen_version: u16,
    vertical_min: i32,
    vertical_max: i32,
    sections_high: u16,
}

impl WorldKey {
    /// Clave del mundo descrito por una spec.
    pub const fn of(spec: &WorldSpec) -> Self {
        spec.key()
    }

    /// Clave reconstruida desde sus campos (F8-P4.1: cabecera de un registro guardado).
    ///
    /// No comprueba la coherencia entre `kind` y el rango: la validación de la cabecera vive
    /// en el códec ([`crate::save`]), que rechaza rangos que no cuadren con `sections_high`.
    pub const fn from_parts(
        seed: u32,
        kind: WorldKind,
        gen_version: u16,
        vertical_min: i32,
        vertical_max: i32,
        sections_high: u16,
    ) -> Self {
        Self {
            seed,
            kind,
            gen_version,
            vertical_min,
            vertical_max,
            sections_high,
        }
    }

    pub const fn seed(&self) -> u32 {
        self.seed
    }

    pub const fn kind(&self) -> WorldKind {
        self.kind
    }

    pub const fn gen_version(&self) -> u16 {
        self.gen_version
    }

    /// Primer bloque del rango vertical (inclusive).
    pub const fn vertical_min(&self) -> i32 {
        self.vertical_min
    }

    /// Último bloque del rango vertical (inclusive).
    pub const fn vertical_max(&self) -> i32 {
        self.vertical_max
    }

    pub const fn sections_high(&self) -> u16 {
        self.sections_high
    }

    /// ¿Las dos claves describen el mismo mundo? (misma semilla, tipo, versión y rango)
    pub const fn same_world(&self, other: &WorldKey) -> bool {
        self.seed == other.seed
            && self.kind as u8 == other.kind as u8
            && self.gen_version == other.gen_version
            && self.vertical_min == other.vertical_min
            && self.vertical_max == other.vertical_max
            && self.sections_high == other.sections_high
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gen::scenic;

    #[test]
    fn el_rango_del_mundo_vertical_es_el_de_la_spec() {
        let spec = WorldSpec::vertical(20261027);
        assert_eq!(spec.kind(), WorldKind::Vertical);
        assert_eq!(spec.gen_version(), GEN_VERSION_VERTICAL);
        assert_eq!((spec.sy_min(), spec.sy_max()), (-8, 24));
        assert_eq!(spec.sections_high(), 33);
        assert_eq!((spec.min_y(), spec.max_y()), (-256, 799));
        assert_eq!(spec.sea_level(), 384);
        assert!(spec.contains_section(-8) && spec.contains_section(24));
        assert!(!spec.contains_section(-9) && !spec.contains_section(25));
        assert!(spec.contains_y(-256) && spec.contains_y(799));
        assert!(!spec.contains_y(-257) && !spec.contains_y(800));
    }

    #[test]
    fn los_mundos_existentes_conservan_su_clave() {
        let plain = WorldSpec::new(WorldKind::Plain, 7);
        assert_eq!(plain.gen_version(), GEN_VERSION_LEGACY);
        assert_eq!((plain.sy_min(), plain.sy_max()), (0, 2));
        assert_eq!((plain.min_y(), plain.max_y()), (0, 95));
        let scenic = WorldSpec::new(WorldKind::Scenic, 7);
        assert_eq!((scenic.sy_min(), scenic.sy_max()), (0, 7));
        assert_eq!((scenic.min_y(), scenic.max_y()), (0, 255));
        assert_eq!(scenic.sea_level(), scenic::SEA_LEVEL);
    }

    #[test]
    fn la_clave_distingue_version_y_rango() {
        let vertical = WorldSpec::vertical(7).key();
        assert_eq!(vertical.gen_version(), GEN_VERSION_VERTICAL);
        assert_eq!(vertical.sections_high(), 33);
        assert_eq!(
            (vertical.vertical_min(), vertical.vertical_max()),
            (-256, 799)
        );
        let legacy = WorldSpec::new(WorldKind::Scenic, 7).key();
        assert!(!vertical.same_world(&legacy));
        assert!(vertical.same_world(&WorldSpec::vertical(7).key()));
        assert!(!WorldSpec::vertical(8).key().same_world(&vertical));
        // Llanura y Cuevas comparten versión y rango. El tipo basta para distinguirlas.
        let plain = WorldSpec::new(WorldKind::Plain, 7).key();
        let caves = WorldSpec::new(WorldKind::Caves, 7).key();
        assert_eq!(plain.gen_version(), caves.gen_version());
        assert_eq!(plain.sections_high(), caves.sections_high());
        assert!(!plain.same_world(&caves));
    }
}
