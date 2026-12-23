//! F13-P8a: secciones trivialmente vacías.
//!
//! En el vuelo vertical, la mitad de las mallas subidas eran de secciones de aire puro: se
//! preparaba el trabajo, un worker mallaba nada y se subía una malla vacía; encima, cada
//! luz nueva de una vecina volvía a encolarlas. Aquí se decide, en el hilo principal y
//! **antes** de preparar el trabajo, que una sección no puede producir geometría; esas
//! secciones salen de `pending_mesh` y no despachan nada.
//!
//! Dos casos, ambos baratos por sección (una consulta de uniformidad y, como mucho, seis
//! búsquedas de vecina):
//!
//! * **Sin caras**: sección uniforme de un material que el mesher no dibuja como cubo
//!   (aire o agua: `!is_opaque`). La geometría de una sección sale de sus propias celdas,
//!   así que no hay que mirar las vecinas. **Única excepción, y no es una cara**: el aire
//!   de la fila y=0 lleva la decoración de plantas que nace sobre la hierba del borde
//!   superior de la sección de abajo (`foliage::mesh_vegetated`, `ao::push_plants`); si esa
//!   vecina tiene hierba en su paleta, la sección no se salta.
//! * **Interior macizo**: sección uniforme maciza con las seis vecinas presentes,
//!   uniformes y macizas. Ninguna cara es visible y, al no haber cara de hierba visible,
//!   tampoco hay decoración de plantas. El mesher decide «tapa caras» con `is_solid`:
//!   aire, agua y la hierba alta no cuentan.
//!
//! En los dos casos se exige que **ni el centro ni las seis vecinas** tengan piezas F6: una
//! pieza es geometría real aunque el terreno de alrededor sea opaco.
//!
//! Contabilidad: la sección sale de `pending_mesh` y cuenta como resuelta; al backend se le
//! sube **vacía una sola vez** (no hay trabajo detrás, y una malla vieja con caras queda
//! liberada). Un reencolado posterior (por ejemplo, luz nueva de una vecina) vuelve a
//! evaluar el predicado pero no toca el backend.
//! Un resultado en vuelo de una sección que ya es trivial se descarta en `accept_*`; si el
//! estado cambió y dejó de ser trivial, se reencola en vez de perderse.

use super::*;

/// Las seis caras, con los mismos desplazamientos que `neighbors_of`.
const SIX_FACES: [(i32, i32, i32); 6] = [
    (-1, 0, 0),
    (1, 0, 0),
    (0, -1, 0),
    (0, 1, 0),
    (0, 0, -1),
    (0, 0, 1),
];

/// Por qué una sección se resolvió como trivialmente vacía (log y pruebas).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TrivialKind {
    /// Uniforme de un material que no emite caras (aire o agua), sin piezas F6.
    SinCaras,
    /// Uniforme maciza con las seis vecinas uniformes macizas y sin piezas.
    Interior,
}

/// Coordenada de la vecina `(dx, dy, dz)`, o `None` si se sale del rango de `i32`.
fn step3(coord: Coord3, (dx, dy, dz): (i32, i32, i32)) -> Option<Coord3> {
    let mut neighbor = coord;
    for (axis, delta) in [(0, dx), (1, dy), (2, dz)] {
        neighbor[axis] = coord[axis].checked_add(delta)?;
    }
    Some(neighbor)
}

impl Streamer {
    /// ¿La sección tiene piezas F6 propias? Sin ediciones en la sesión la respuesta es no
    /// sin tocar el almacén.
    fn has_shapes(&self, coord: Coord3) -> bool {
        !self.edits.is_empty() && self.edits.snapshot(coord).is_some()
    }

    /// ¿La vecina de abajo puede tener hierba en su fila superior?
    ///
    /// Es la única forma de que una sección **sin piezas** produzca geometría sin que su
    /// centro emita caras: `foliage::mesh_vegetated` y `ao::push_plants` emiten las plantas
    /// de dos planos en la fila y=0 sobre una hierba del borde superior de la sección de
    /// abajo. Se mira la **paleta** de esa vecina (O(entradas), no 1 024 celdas): sin hierba
    /// en la paleta no hay nada que decorar. Si la hay se es conservador y la sección se
    /// malla: es una sección por columna, no la mitad del mundo.
    fn below_may_grow_plants(&self, coord: Coord3) -> bool {
        let Some(below) = step3(coord, (0, -1, 0)) else {
            return false;
        };
        // Sin vecina cargada el halo es aire: no hay hierba que decorar.
        let Some(section) = self.loaded.get(&below) else {
            return false;
        };
        section.palette().iter().copied().any(vx_core::is_grass_top)
    }

    /// Clasifica la sección: `Some(tipo)` si es trivialmente vacía (no puede producir
    /// geometría) y `None` si hay que mallarla.
    ///
    /// No se recorre el radio ni se lee la sección: solo su uniformidad, la de sus seis
    /// vecinas, la paleta de la de abajo (decoración de plantas) y los snapshots de edición
    /// de esas celdas. Todo O(1) salvo la paleta, que son unas pocas entradas.
    pub(super) fn trivial_kind(&self, coord: Coord3) -> Option<TrivialKind> {
        // Una pieza F6 es geometría real: se dibuja aunque el terreno de alrededor sea
        // opaco. La revisión de malla no sirve aquí (una edición marca también a las 26
        // vecinas); el snapshot dice si esta sección tiene celdas editadas.
        if self.has_shapes(coord) {
            return None;
        }
        let block = self.loaded.get(&coord)?.uniform_block()?;
        if !vx_core::is_opaque(block) {
            // Aire o agua: ninguna celda de la sección puede emitir una cara. El aire tiene
            // una excepción que no es una cara: la decoración de plantas nace en la fila
            // y=0 de la sección sobre una hierba del borde superior de la de abajo.
            if vx_core::material_of(block) == vx_core::material_of(vx_core::AIR)
                && self.below_may_grow_plants(coord)
            {
                return None;
            }
            return Some(TrivialKind::SinCaras);
        }
        if !vx_core::boxels::is_solid(block) {
            // Opaco que el mesher no trata como sólido (hierba alta): sus caras se
            // dibujan. Se deja fuera. Si se duda del material, se deja fuera.
            return None;
        }
        // PR 4 (LOD): en una frontera `×1 ↔ ×2`, las caras de transición forzadas se emiten
        // aunque la vecina sea maciza; la sección no puede saltarse como interior vacío.
        if self.x1_transition_faces(coord) != 0 {
            return None;
        }
        for face in SIX_FACES {
            let neighbor = step3(coord, face)?;
            if self.has_shapes(neighbor) {
                return None;
            }
            let neighbor_block = self.loaded.get(&neighbor)?.uniform_block()?;
            if !vx_core::boxels::is_solid(neighbor_block) {
                // Una vecina que no tapa caras deja asomar la cara de esta sección.
                return None;
            }
        }
        Some(TrivialKind::Interior)
    }

    /// Resuelve una sección como trivialmente vacía.
    ///
    /// La primera vez: sale de `pending_mesh`, se apunta en `trivial` y se sube **vacía**,
    /// que en el contrato del backend es «residente sin geometría»: libera los buffers que
    /// tuviera (una malla con caras que ahora queda enterrada, por ejemplo). Las siguientes
    /// veces —los reencolados por luz— no se toca el backend ni se cuentan: ese trabajo
    /// repetido era parte del desperdicio medido.
    pub(super) fn resolve_trivial(
        &mut self,
        backend: &mut dyn RenderBackend,
        coord: Coord3,
        kind: TrivialKind,
    ) {
        self.dequeue_mesh(coord);
        self.remesh_uploaded(coord);
        self.uploaded_ao.remove(&coord);
        if !self.trivial.insert(coord) {
            return;
        }
        self.upload_empty(backend, coord);
        self.stats.sections_trivial += 1;
        if kind == TrivialKind::Interior {
            self.stats.sections_trivial_solid += 1;
        }
    }

    /// Sube una sección **vacía**: el backend la deja residente sin geometría y libera lo
    /// que hubiera. Es la misma llamada que el streamer hacía para una malla vacía, así que
    /// no aparece ningún caso nuevo en el backend: lo que desaparece es el trabajo que había
    /// detrás (reunir 27 secciones, un worker y su resultado).
    fn upload_empty(&mut self, backend: &mut dyn RenderBackend, coord: Coord3) {
        if self.lit {
            if let Err(error) = backend.upload_section_lit(SectionKey(coord), &[], &[]) {
                eprintln!("[trivial] sección vacía {coord:?}: {error}");
                return;
            }
        } else {
            let _ = backend.upload_section(SectionKey(coord), &[], &[]);
        }
        // F8-P4.4: una sección trivial también cuenta como materializada (subida vacía).
        self.mat_note_upload(coord);
    }

    /// ¿Hay que descartar un resultado de malla porque la sección ya es trivialmente vacía?
    ///
    /// Un trabajo en vuelo no puede resucitar una malla que ya no existe. Si el estado
    /// cambió y la sección dejó de ser trivial, se reencola: es la otra mitad de la regla
    /// (ni una malla vieja ni una resolución vieja).
    pub(super) fn discard_trivial_result(&mut self, coord: Coord3) -> bool {
        if !self.trivial.contains(&coord) {
            return false;
        }
        if self.trivial_kind(coord).is_some() {
            return true;
        }
        self.trivial.remove(&coord);
        self.queue_mesh(coord);
        false
    }
}
