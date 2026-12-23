//! Contabilidad O(1) de la memoria de geometría residente (F4 · P10).
//!
//! La capa de render publica en `FrameStats` los bytes de vértices e índices **residentes**
//! (todas las secciones con geometría, no solo las dibujadas). Para no recorrer el mapa de
//! secciones en cada frame, cada alta, reemplazo o baja actualiza aquí dos acumulados a
//! partir de los tamaños de los buffers de la sección que cambia. Los bytes **visibles** los
//! acumula `draw_world` en el recorrido que ya hace para dibujar (no añade un barrido).
//!
//! Invariantes:
//!
//! * `vb`/`ib` es la suma de los buffers de las secciones presentes en el mapa con geometría.
//! * Una sección vacía (todo aire) no tiene buffers y no cuenta: el mesher no la dibuja.
//! * Una recarga de textura **no** toca estos contadores: cambia texeles, no geometría.
//! * Los contadores son `u64` (bytes enteros); `saturating_*` evita envolver si alguna vez
//!   una secuencia de altas y bajas llegara desordenada, y el `debug_assert` la caza antes.

/// Tamaños de los búferes de una sección residente.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct SectionBytes {
    /// Bytes del búfer de vértices (4 vértices de 8 B por quad).
    pub(crate) vb: u64,
    /// Bytes del búfer de índices (6 índices u32 por quad).
    pub(crate) ib: u64,
}

impl SectionBytes {
    /// Construye la pareja de tamaños.
    pub(crate) fn new(vb: u64, ib: u64) -> Self {
        Self { vb, ib }
    }
}

/// Acumulado de memoria de geometría residente.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ResidentGeometry {
    vb: u64,
    ib: u64,
}

impl ResidentGeometry {
    /// Bytes de vértices residentes.
    pub(crate) fn vb(&self) -> u64 {
        self.vb
    }

    /// Bytes de índices residentes.
    pub(crate) fn ib(&self) -> u64 {
        self.ib
    }

    /// Suma de vértices e índices residentes (para las pruebas de la contabilidad).
    #[cfg(test)]
    pub(crate) fn total(&self) -> u64 {
        self.vb + self.ib
    }

    /// Aplica el cambio de **una** sección.
    ///
    /// `previous` es lo que había antes (None si no existía) y `next` lo que hay ahora
    /// (None si se bajó o si la nueva geometría está vacía). Es O(1) y no necesita el mapa:
    /// los tamaños viajan con la sección que cambia.
    pub(crate) fn apply(&mut self, previous: Option<SectionBytes>, next: Option<SectionBytes>) {
        if let Some(previous) = previous {
            debug_assert!(
                self.vb >= previous.vb && self.ib >= previous.ib,
                "baja de una sección sin alta previa: {} / {}",
                previous.vb,
                previous.ib
            );
            self.vb = self.vb.saturating_sub(previous.vb);
            self.ib = self.ib.saturating_sub(previous.ib);
        }
        if let Some(next) = next {
            self.vb = self.vb.saturating_add(next.vb);
            self.ib = self.ib.saturating_add(next.ib);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Modelo del test: suma bruta de las secciones vivas, para contrastar el acumulado.
    #[derive(Default)]
    struct Modelo {
        vivas: Vec<(u64, u64)>,
    }

    impl Modelo {
        fn total(&self) -> (u64, u64) {
            self.vivas
                .iter()
                .fold((0, 0), |(vb, ib), (v, i)| (vb + v, ib + i))
        }
    }

    #[test]
    fn altas_reemplazos_y_bajas_mantienen_el_acumulado() {
        let mut residente = ResidentGeometry::default();
        let mut modelo = Modelo::default();

        // Alta de una sección de un quad: 4 vértices * 8 B y 6 índices * 4 B.
        residente.apply(None, Some(SectionBytes::new(32, 24)));
        modelo.vivas.push((32, 24));

        // Alta de una sección más grande.
        residente.apply(None, Some(SectionBytes::new(96, 72)));
        modelo.vivas.push((96, 72));
        assert_eq!((residente.vb(), residente.ib()), modelo.total());

        // Reemplazo por menos geometría (re-mesh) y por más geometría.
        residente.apply(
            Some(SectionBytes::new(32, 24)),
            Some(SectionBytes::new(16, 12)),
        );
        modelo.vivas[0] = (16, 12);
        residente.apply(
            Some(SectionBytes::new(96, 72)),
            Some(SectionBytes::new(160, 120)),
        );
        modelo.vivas[1] = (160, 120);
        assert_eq!((residente.vb(), residente.ib()), modelo.total());

        // Baja de una sección y baja de otra que se queda vacía (next None).
        residente.apply(Some(SectionBytes::new(16, 12)), None);
        modelo.vivas.remove(0);
        residente.apply(Some(SectionBytes::new(160, 120)), None);
        modelo.vivas.clear();
        assert_eq!((residente.vb(), residente.ib()), (0, 0));
        assert_eq!(residente.total(), 0);
    }

    #[test]
    fn altas_ausentes_o_vacias_no_cambian_nada() {
        let mut residente = ResidentGeometry::default();
        residente.apply(None, None);
        assert_eq!(residente, ResidentGeometry::default());

        residente.apply(None, Some(SectionBytes::new(64, 48)));
        let antes = residente;
        // Baja de una sección que no está y alta vacía (None) no tocan el acumulado.
        residente.apply(None, None);
        residente.apply(Some(SectionBytes::new(64, 48)), None);
        assert_ne!(residente, antes, "la baja real sí cambia el acumulado");
        assert_eq!(residente.vb(), 0);
        assert_eq!(residente.total(), 0);
    }
}
