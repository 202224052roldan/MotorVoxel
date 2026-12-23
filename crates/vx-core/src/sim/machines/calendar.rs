//! Reloj de sesión y calendario de máquinas. Sólo las consultas y los vencimientos
//! consumen tiempo pendiente. No se serializa una fecha de la máquina anfitriona.
use std::collections::{BTreeMap, BTreeSet};

/// Tiempo local de una máquina habilitada. Un plazo ausente permite consulta diferida
/// sin despertar la máquina, por ejemplo un tren vacío que sigue su recorrido.
#[derive(Clone, Copy, Debug)]
struct Pending {
    since: u64,
    due: Option<u64>,
}

/// Un único vencimiento por entidad, ordenado por tick y después por identificador.
#[derive(Default, Debug)]
pub struct Calendar {
    elapsed: u64,
    active: BTreeMap<u32, Pending>,
    events: BTreeSet<(u64, u32)>,
}

impl Calendar {
    pub fn advance(&mut self, ticks: u64) {
        self.elapsed = self.elapsed.saturating_add(ticks);
    }

    /// Sustituye la programación tras liquidar el intervalo anterior con `take`.
    pub fn start(&mut self, id: u32, duration: Option<u64>) {
        self.stop(id);
        let due = duration.and_then(|t| self.elapsed.checked_add(t.max(1)));
        if let Some(t) = due {
            self.events.insert((t, id));
        }
        self.active.insert(
            id,
            Pending {
                since: self.elapsed,
                due,
            },
        );
    }

    pub fn stop(&mut self, id: u32) {
        if let Some(Pending { due: Some(t), .. }) = self.active.remove(&id) {
            self.events.remove(&(t, id));
        }
    }

    /// Devuelve el intervalo que se debe proyectar, sin modificar el origen.
    pub fn pending(&self, id: u32) -> u64 {
        self.active.get(&id).map_or(0, |p| self.elapsed - p.since)
    }

    /// Consume exactamente una vez los ticks acumulados. Una consulta intermedia
    /// mantiene el vencimiento absoluto mientras no cambien los recursos.
    pub fn take(&mut self, id: u32) -> u64 {
        let Some(p) = self.active.get_mut(&id) else {
            return 0;
        };
        self.elapsed - std::mem::replace(&mut p.since, self.elapsed)
    }

    /// Extrae sólo el siguiente evento vencido. El llamador puede limitar el trabajo
    /// por frame. Lo aún no extraído sigue disponible para consultar o guardar.
    pub fn pop_due(&mut self) -> Option<u32> {
        let &(time, id) = self.events.first()?;
        if time > self.elapsed {
            return None;
        }
        self.events.pop_first();
        if let Some(p) = self.active.get_mut(&id) {
            p.due = None;
        }
        Some(id)
    }

    pub fn event_count(&self) -> usize {
        self.events.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_cancel_and_reschedule_preserve_order() {
        let mut clock = Calendar::default();
        for id in [4, 2, 3, 1] {
            clock.start(id, Some(50));
        }
        clock.advance(37);
        assert_eq!(clock.take(2), 37);
        assert_eq!(clock.take(2), 0);
        clock.stop(3);
        clock.start(1, Some(20));
        clock.advance(13);
        assert_eq!(clock.pop_due(), Some(2));
        assert_eq!(clock.take(2), 13);
        assert_eq!(clock.pop_due(), Some(4));
        assert_eq!(clock.pop_due(), None);
        clock.advance(7);
        assert_eq!(clock.pop_due(), Some(1));
        assert_eq!(clock.pending(1), 20);
        assert_eq!(clock.pending(3), 0);
        assert_eq!(clock.event_count(), 0);
    }
}
