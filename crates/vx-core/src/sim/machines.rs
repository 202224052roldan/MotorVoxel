//! Piezas cinemáticas de F11. La geometría es responsabilidad del cliente.
pub mod calendar;
pub mod factory;
pub mod transit;

/// Posición de una celda en bloques enteros.
pub type Cell = [i32; 3];

/// Los nombres de los comandos coinciden con las etiquetas del guardado.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Motor,
    Shaft,
    Gear,
    Mill,
    Belt,
    Chest,
    Core,
    Anchor,
    Piston,
    Drill,
    Harvester,
    Platform,
    Wheel,
    Cab,
    Rail,
    Station,
    Engine,
    Wagon,
}

/// Componente que decide qué datos hacen falta para actualizar una pieza.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Behavior {
    Factory,
    Transport,
    Terrain,
    Vehicle,
    Infrastructure,
}

impl Kind {
    pub const fn behavior(self) -> Behavior {
        match self {
            Self::Motor | Self::Shaft | Self::Gear | Self::Mill | Self::Belt | Self::Chest => {
                Behavior::Factory
            }
            Self::Core | Self::Anchor => Behavior::Infrastructure,
            Self::Piston | Self::Drill | Self::Harvester => Behavior::Terrain,
            Self::Wheel | Self::Platform | Self::Cab => Behavior::Vehicle,
            Self::Engine | Self::Wagon | Self::Rail | Self::Station => Behavior::Transport,
        }
    }

    pub const ALL: [(Self, &'static str); 18] = [
        (Self::Motor, "motor"),
        (Self::Shaft, "eje"),
        (Self::Gear, "engranaje"),
        (Self::Mill, "molino"),
        (Self::Belt, "cinta"),
        (Self::Chest, "cofre"),
        (Self::Core, "nucleo"),
        (Self::Anchor, "ancla"),
        (Self::Piston, "piston"),
        (Self::Drill, "taladro"),
        (Self::Harvester, "segadora"),
        (Self::Platform, "plataforma"),
        (Self::Wheel, "rueda"),
        (Self::Cab, "cabina"),
        (Self::Rail, "via"),
        (Self::Station, "estacion"),
        (Self::Engine, "locomotora"),
        (Self::Wagon, "vagon"),
    ];
    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL
            .iter()
            .find(|(_, s)| *s == name)
            .map(|(kind, _)| *kind)
    }
    pub fn name(self) -> &'static str {
        Self::ALL[self as usize].1
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn piece_names_round_trip() {
        for (kind, name) in Kind::ALL {
            assert_eq!(kind.name(), name);
            assert_eq!(Kind::parse(name), Some(kind));
        }
    }
}
