//! Partición horizontal del horizonte en bloques de mundo.

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::fmt;

use vx_core::SEC;

const BASE: i32 = 64;
const MAX_LEVEL: u8 = 7;
const VISIBILITY_MARGIN: u32 = 256;
/// Mayor radio de visión admitido, en bloques.
pub const MAX_VIEW_RADIUS: u32 = 8192;
/// Cobertura adicional para conservar el snapshot mientras se arma el siguiente.
pub const CAMERA_GUARD: i32 = 128;
/// Solape planificado con una macro-sección ×4 (32 celdas de 4 bloques).
pub const MACRO_OVERLAP: u32 = 4 * SEC as u32;

/// Identidad espacial estable, independiente de la máscara de costuras.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TileKey {
    coord: [i32; 2],
    level: u8,
}

impl TileKey {
    /// Coordenadas X/Z sobre la retícula del nivel del tile.
    pub fn coord(self) -> [i32; 2] {
        self.coord
    }

    /// Nivel de la hoja, desde 0 (64 bloques) hasta 7 (8192 bloques).
    pub fn level(self) -> u8 {
        self.level
    }

    /// Ancho del tile en bloques.
    pub fn size(self) -> i32 {
        BASE << self.level
    }

    /// Esquina X/Z del tile en coordenadas de mundo.
    pub fn origin(self) -> [i32; 2] {
        self.coord.map(|c| c * self.size())
    }

    fn children(self) -> [Self; 4] {
        let [x, z] = self.coord.map(|c| c * 2);
        [[x, z], [x + 1, z], [x, z + 1], [x + 1, z + 1]].map(|coord| Self {
            coord,
            level: self.level - 1,
        })
    }

    // Recorre la rejilla de 64 bloques solo en el perímetro, por dentro o por fuera.
    fn perimeter(self, outside: i32) -> impl Iterator<Item = ([i32; 2], u8)> {
        let side = 1 << self.level;
        let [x, z] = self.coord.map(|c| c * side);
        let far = side - 1 + outside;
        (0..side).flat_map(move |i| {
            [
                ([x - outside, z + i], EdgeMask::NEG_X),
                ([x + far, z + i], EdgeMask::POS_X),
                ([x + i, z - outside], EdgeMask::NEG_Z),
                ([x + i, z + far], EdgeMask::POS_Z),
            ]
        })
    }
}

/// Bits de los bordes que limitan con un tile del doble de ancho.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EdgeMask(u8);

impl EdgeMask {
    /// Oeste (−X).
    pub const NEG_X: u8 = 1;
    /// Este (+X).
    pub const POS_X: u8 = 2;
    /// Norte (−Z).
    pub const NEG_Z: u8 = 4;
    /// Sur (+Z).
    pub const POS_Z: u8 = 8;

    /// Devuelve los cuatro bits en el orden −X, +X, −Z, +Z.
    pub fn bits(self) -> u8 {
        self.0
    }
}

/// Resolución de muestreo común a todos los niveles de un snapshot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resolution {
    /// 32×32 celdas por hoja.
    Desktop,
    /// 16×16 celdas por hoja.
    Laptop,
}

impl Resolution {
    /// Número de celdas en un lado de la hoja.
    pub fn cells(self) -> usize {
        match self {
            Self::Desktop => 32,
            Self::Laptop => 16,
        }
    }
}

/// Radios en bloques y resolución de una petición de horizonte.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HorizonConfig {
    /// Radio de detalle ×1 que controla el refinamiento.
    pub near: u32,
    /// Radio interior circular, descontado el solape con el anillo volumétrico.
    pub inner: u32,
    /// Radio exterior Chebyshev. Cero desactiva el horizonte.
    pub outer: u32,
    /// Resolución de las mallas.
    pub resolution: Resolution,
}

impl HorizonConfig {
    /// Configura explícitamente los radios cercano (`near`), interior (`inner`) y exterior
    /// (`outer`), todos en bloques.
    pub fn for_rings(near: u32, inner: u32, outer: u32, resolution: Resolution) -> Self {
        Self {
            near,
            inner,
            outer,
            resolution,
        }
    }

    /// Convierte el radio de detalle en secciones y aplica el alcance 3R de ×4.
    pub fn for_detail(sections: u32, outer: u32, resolution: Resolution) -> Self {
        let near = sections.saturating_mul(SEC as u32);
        Self::for_rings(
            near,
            near.saturating_mul(3).saturating_sub(MACRO_OVERLAP),
            outer,
            resolution,
        )
    }

    /// Calcula la visión mínima cuando el anillo próximo puede ocultar el horizonte.
    /// El margen recomendado por la especificación son 256 bloques fuera del anillo ×4.
    pub fn visibility_warning(self) -> Option<VisibilityWarning> {
        let covered = self.near.max(self.inner.saturating_add(MACRO_OVERLAP));
        let minimum = covered.saturating_add(VISIBILITY_MARGIN);
        (self.outer != 0 && self.outer < minimum).then_some(VisibilityWarning {
            actual: self.outer,
            minimum,
        })
    }
}

/// Aviso que la próxima integración puede mostrar al validar los ajustes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VisibilityWarning {
    /// Visión configurada en bloques.
    pub actual: u32,
    /// Visión mínima recomendada en bloques.
    pub minimum: u32,
}

impl fmt::Display for VisibilityWarning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "el anillo cercano puede ocultar el horizonte (visión {} de {} bloques recomendados)",
            self.actual, self.minimum
        )
    }
}

/// Error al preparar un layout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LayoutError {
    /// La cámara no tiene coordenadas finitas o queda fuera del rango de muestreo.
    Center,
    /// El radio exterior excede el máximo.
    Radius(u32),
}

impl fmt::Display for LayoutError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Center => f.write_str("centro del horizonte fuera del rango"),
            Self::Radius(radius) => {
                write!(f, "radio de horizonte {radius} mayor que {MAX_VIEW_RADIUS}")
            }
        }
    }
}

impl std::error::Error for LayoutError {}

/// Pasada de la partición.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pass {
    /// Banda completa de tiles del nivel raíz.
    Coarse,
    /// Árbol refinado por distancia, equilibrado 2:1.
    Fine,
}

/// Hoja de la partición y costuras calculadas para esa partición.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Leaf {
    /// Identidad de datos de la hoja.
    pub key: TileKey,
    /// Bordes que hay que ajustar a un vecino más grueso.
    pub edges: EdgeMask,
}

/// Calcula una partición ordenada por clave. El aviso de visibilidad se consulta en la configuración.
///
/// # Errors
///
/// Devuelve un error si el centro o el radio quedan fuera del rango admitido.
pub fn layout(
    center: [f64; 2],
    config: HorizonConfig,
    pass: Pass,
) -> Result<Vec<Leaf>, LayoutError> {
    if config.outer > MAX_VIEW_RADIUS {
        return Err(LayoutError::Radius(config.outer));
    }
    // Reserva para la guarda, las esquinas de las raíces y el muestreo en coordenadas i32.
    let limit = f64::from(i32::MAX - 3 * MAX_VIEW_RADIUS as i32);
    if !center.iter().all(|c| c.abs() <= limit) {
        return Err(LayoutError::Center);
    }
    if config.outer == 0 {
        return Ok(Vec::new());
    }

    let top = (0..MAX_LEVEL)
        .find(|&level| (BASE << level) as u32 >= config.outer)
        .unwrap_or(MAX_LEVEL);
    let reach = f64::from(config.outer) + f64::from(CAMERA_GUARD);
    let root = f64::from(BASE << top);
    let lo = center.map(|c| ((c - reach) / root).floor() as i32);
    let hi = center.map(|c| ((c + reach) / root).ceil() as i32);
    let band = Band {
        center,
        reach,
        inner_squared: f64::from(config.inner).powi(2),
        refine: if pass == Pass::Fine {
            config.near.clamp(64, 192) + 64
        } else {
            0
        },
    };
    let mut keys = BTreeSet::new();
    for x in lo[0]..hi[0] {
        for z in lo[1]..hi[1] {
            band.visit(
                TileKey {
                    coord: [x, z],
                    level: top,
                },
                &mut keys,
            );
        }
    }
    if pass == Pass::Coarse {
        return Ok(keys
            .into_iter()
            .map(|key| Leaf {
                key,
                edges: EdgeMask::default(),
            })
            .collect());
    }
    Ok(balance(keys, &band))
}

struct Band {
    center: [f64; 2],
    reach: f64,
    inner_squared: f64,
    refine: u32,
}

impl Band {
    fn inside_hole(&self, key: TileKey) -> bool {
        let origin = key.origin().map(f64::from);
        let farthest = [0, 1].map(|i| {
            let delta = self.center[i] - origin[i];
            delta.abs().max((delta - f64::from(key.size())).abs())
        });
        farthest[0].powi(2) + farthest[1].powi(2) <= self.inner_squared
    }

    fn visit(&self, key: TileKey, keys: &mut BTreeSet<TileKey>) {
        let origin = key.origin().map(f64::from);
        let distance = [0, 1].map(|i| {
            let delta = self.center[i] - origin[i];
            (-delta).max(delta - f64::from(key.size())).max(0.0)
        });
        let distance = distance[0].max(distance[1]);
        if distance >= self.reach || self.inside_hole(key) {
            return;
        }
        if key.level > 0 && distance < f64::from(self.refine << (key.level - 1)) {
            for child in key.children() {
                self.visit(child, keys);
            }
        } else {
            keys.insert(key);
        }
    }
}

fn balance(mut keys: BTreeSet<TileKey>, band: &Band) -> Vec<Leaf> {
    // La tabla solo se consulta por posición. El conjunto ordenado fija el orden de salida
    // y de la cola inicial. Solo se reexaminan hojas afectadas por una subdivisión.
    let mut occupied = HashMap::new();
    let mut queue: VecDeque<_> = keys.iter().copied().collect();
    for &key in &keys {
        occupied.extend(key.perimeter(0).map(|(cell, _)| (cell, key)));
    }
    while let Some(key) = queue.pop_front() {
        if !keys.contains(&key) {
            continue;
        }
        let violation = key.perimeter(1).find_map(|(cell, _)| {
            let &neighbor = occupied.get(&cell)?;
            (key.level.abs_diff(neighbor.level) > 1).then_some(if key.level > neighbor.level {
                key
            } else {
                neighbor
            })
        });
        let Some(coarse) = violation else { continue };
        keys.remove(&coarse);
        for (cell, _) in coarse.perimeter(0) {
            occupied.remove(&cell);
        }
        for child in coarse
            .children()
            .into_iter()
            .filter(|&child| !band.inside_hole(child))
        {
            keys.insert(child);
            occupied.extend(child.perimeter(0).map(|(cell, _)| (cell, child)));
            queue.push_back(child);
        }
        if key != coarse {
            queue.push_back(key);
        }
    }
    keys.into_iter()
        .map(|key| {
            let mut bits = 0;
            for (cell, bit) in key.perimeter(1) {
                if occupied
                    .get(&cell)
                    .is_some_and(|other| other.level == key.level + 1)
                {
                    bits |= bit;
                }
            }
            Leaf {
                key,
                edges: EdgeMask(bits),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn for_rings_permite_desacoplar_inner_y_equivale_a_for_detail() {
        let detail = HorizonConfig::for_detail(8, 4096, Resolution::Desktop);
        let explicit =
            HorizonConfig::for_rings(256, 256 * 3 - MACRO_OVERLAP, 4096, Resolution::Desktop);
        assert_eq!(detail, explicit);

        let custom = HorizonConfig::for_rings(256, 128, 2048, Resolution::Laptop);
        assert_eq!(custom.near, 256);
        assert_eq!(custom.inner, 128);
        assert_eq!(custom.outer, 2048);
        assert_eq!(custom.resolution, Resolution::Laptop);
    }
}
