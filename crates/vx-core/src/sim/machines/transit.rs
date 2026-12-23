//! Transporte cinemático. Una vía recta contiene las dos estaciones y reserva sitio
//! para el vagón antes de cada salida. La marcha no consulta el terreno descargado.
use super::Cell;

pub use super::factory::CAPACITY;
const LOAD: u16 = 16;
const STOP: u32 = 20;
const STEP: u32 = 4;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shuttle {
    length: u16,
    time: u32,
    pub source: u16,
    pub destination: u16,
    cargo: u16,
}

impl Shuttle {
    pub fn new(length: u16) -> Option<Self> {
        Self::restore(length, 0, 0, 0, 0)
    }
    pub fn restore(
        length: u16,
        time: u32,
        source: u16,
        destination: u16,
        cargo: u16,
    ) -> Option<Self> {
        let train = Self {
            length,
            time,
            source,
            destination,
            cargo,
        };
        if !(4..=128).contains(&length)
            || source > CAPACITY
            || cargo > LOAD
            || destination > CAPACITY - cargo
            || time >= train.leg() * 2
            || (cargo > 0 && !(STOP..train.leg()).contains(&time))
        {
            return None;
        }
        Some(train)
    }
    pub fn length(&self) -> u16 {
        self.length
    }
    pub fn time(&self) -> u32 {
        self.time
    }
    pub fn cargo(&self) -> u16 {
        self.cargo
    }

    /// Tiempo hasta el último depósito posible sin una intervención externa.
    /// Una consulta anterior resuelve los viajes intermedios con `advance`.
    pub fn ticks_until_idle(&self) -> Option<u64> {
        let waiting = self.source.min(CAPACITY - self.destination - self.cargo);
        let trips = u32::from(waiting.div_ceil(LOAD));
        let leg = self.leg();
        let cycle = leg * 2;
        if trips == 0 {
            return (self.cargo > 0).then(|| u64::from(leg - self.time));
        }
        let extra = u32::from(self.time >= STOP);
        Some(u64::from(leg + (trips - 1 + extra) * cycle - self.time))
    }
    fn leg(&self) -> u32 {
        STOP + (u32::from(self.length) - 2) * STEP
    }

    /// Posición de la locomotora en cuartos de bloque desde la estación de salida.
    pub fn quarters(&self) -> u32 {
        let outward = self.leg();
        if self.time < outward {
            STEP + self.time.saturating_sub(STOP)
        } else {
            STEP + outward - STOP - self.time.saturating_sub(outward + STOP)
        }
    }

    fn take(&mut self, limit: u16) -> u16 {
        let amount = limit.min(self.source).min(CAPACITY - self.destination);
        self.source -= amount;
        amount
    }
    fn interval(&mut self, end: u32) {
        if self.time < STOP && end >= STOP {
            self.cargo = self.take(LOAD);
        }
        if self.time < self.leg() && end >= self.leg() {
            self.destination += self.cargo;
            self.cargo = 0;
        }
        self.time = end;
    }
    /// Resuelve sólo los dos tramos parciales. Los recorridos completos se agrupan.
    pub fn advance(&mut self, mut dt: u64) {
        let cycle = self.leg() * 2;
        let first = u64::from(cycle - self.time);
        if dt < first {
            self.interval(self.time + dt as u32);
            return;
        }
        self.interval(cycle);
        self.time = 0;
        dt -= first;
        let trips = (dt / u64::from(cycle)).min(u64::from(CAPACITY.div_ceil(LOAD))) as u16;
        self.destination += self.take(trips * LOAD);
        self.interval((dt % u64::from(cycle)) as u32);
    }
}

/// Eje horizontal cardinal de la vía o del vehículo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Axis(u8);
impl Axis {
    pub fn new(index: u8) -> Option<Self> {
        (index < 4).then_some(Self(index))
    }
    pub fn index(self) -> u8 {
        self.0
    }
    pub fn step(self, [x, y, z]: Cell, length: i32) -> Cell {
        let [dx, dz] = [[1, 0], [0, 1], [-1, 0], [0, -1]][usize::from(self.0)];
        [x + dx * length, y, z + dz * length]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn last_delivery_matches_the_predicted_deadline() {
        for length in [4, 17, 128] {
            for time in [0, 19, 20, 21, 48, 135, 777] {
                let mut t = Shuttle::new(length).unwrap();
                t.source = 1440;
                t.advance(time);
                let pending = t.ticks_until_idle().unwrap();
                t.advance(pending - 1);
                assert!(t.destination < CAPACITY);
                t.advance(1);
                assert_eq!(t.destination, CAPACITY);
                assert_eq!(t.ticks_until_idle(), None);
            }
        }
    }

    #[test]
    fn exact_transfer_even_after_many_trips() {
        for length in [4, 17, 128] {
            let mut nearby = Shuttle::new(length).unwrap();
            nearby.source = 1427;
            nearby.destination = 18;
            for duration in [0, 19, 1, 1, 11, 53, 600, 144_000] {
                let mut far = nearby.clone();
                far.advance(duration);
                for _ in 0..duration {
                    nearby.advance(1);
                }
                assert_eq!(far, nearby);
                assert_eq!(far.source + far.cargo() + far.destination, 1445);
                assert_eq!(
                    Some(far.clone()),
                    Shuttle::restore(length, far.time(), far.source, far.destination, far.cargo())
                );
            }
            assert_eq!(nearby.destination, CAPACITY);
            nearby.advance(u64::MAX);
            assert_eq!(nearby.source, 5);
        }
    }
    #[test]
    fn stops_and_invalid_cargo() {
        let mut train = Shuttle::new(6).unwrap();
        train.source = 17;
        train.advance(20);
        assert_eq!((train.quarters(), train.cargo()), (4, 16));
        train.advance(16);
        assert_eq!((train.quarters(), train.destination), (20, 16));
        train.advance(19);
        assert_eq!(train.quarters(), 20);
        assert!(Shuttle::restore(8, 0, 0, 0, 1).is_none());
        assert!(Shuttle::new(1).is_none());
    }
}
