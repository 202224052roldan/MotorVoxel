//! F7-P4: cielo propagado, mallas iluminadas y validación de snapshots en el streamer.
//!
//! Todo lo de este módulo está detrás del flag opt-in del Streamer (lit). La ruta legacy
//! ni siquiera despacha estos trabajos ni toca el almacén de luz.
//!
//! Reglas de vigencia:
//! * Un trabajo de luz lleva las versiones de sus 9 columnas, los Arc de sus secciones y
//!   los snapshots de formas. Al recibirlo se comprueba TODO; si cambió alguna columna,
//!   la geometría o una edición, se descarta y se reencola.
//! * Un trabajo de malla iluminada lleva las 27 secciones de geometría y luz, las 27
//!   formas y las 27 identidades por sección de la luz. El resultado solo se aplica si
//!   sigue siendo válido para las tres clases de input.
//! * Insertar luz compara antes el payload: un recálculo idéntico no sube stamps ni
//!   invalida mallas. Es el ingenio para no encadenar re-meshes por trabajo redundante.

use std::sync::Arc;

use super::macro_ring::handoff::LodMesh;
use super::*;
use vx_core::boxels::ShapeSection;
use vx_core::light::{LightSection, LightSectionStamp, LIGHT_BYTES};
use vx_core::sky::{AboveColumn, SkyColumnLight, SkyColumnSource, SkyError};
use vx_jobs::SkyBand;

/// Halo vertical de una banda, en secciones: 32 bloques cubren el alcance de un nivel 15.
const BAND_HALO: i32 = 1;
/// Secciones de luz que se conservan a cada lado de lo necesario cuando la ventana se
/// aleja (histéresis de la luz: oscilar una sección no recalcula nada).
pub(super) const LIGHT_KEEP: i32 = 1;
/// F13-P8b: columnas que se examinan por frame además de las que se despachan. Acota el
/// coste de despachar la luz aunque las primeras de la cola esperen a una vecina.
const LIGHT_SCAN_SLACK: usize = 8;

/// Entrada de un trabajo de luz, construida en el hilo principal.
struct SkyInput {
    source: SkyColumnSource,
    /// Versiones de las 3x3 columnas usadas (para validar el resultado).
    versions: [[Option<u64>; 3]; 3],
    /// Lo que hay encima del volumen en cada columna (plano de entrada de la banda).
    above: [[Option<AboveColumn>; 3]; 3],
}

/// ¿El payload de una sección tiene algún nibble de bloque distinto de cero?
pub(super) fn section_has_block(section: &LightSection) -> bool {
    section.as_bytes().iter().any(|byte| byte & 0xF0 != 0)
}

impl Streamer {
    /// Número de secciones de luz residentes en el almacén.
    pub fn light_sections(&self) -> usize {
        self.light.len()
    }

    /// Bytes lógicos del almacén de luz (payload denso, sin halos ni colas).
    pub fn light_bytes(&self) -> u64 {
        (self.light.len() as u64) * (LIGHT_BYTES as u64)
    }

    /// Bytes físicos del almacén de luz: las secciones uniformes comparten payload.
    pub fn light_physical_bytes(&self) -> u64 {
        self.light.physical_bytes() as u64
    }

    /// Columnas pendientes de propagar cielo.
    pub fn light_pending_columns(&self) -> usize {
        self.light_pending.len()
    }

    /// Secciones verticales de una columna.
    fn sections_high(&self) -> usize {
        self.column_height as usize
    }

    /// ¿Están todas las secciones de la columna cargadas?
    ///
    /// F13-P8b: es una pertenencia O(1). `loaded` solo cambia por columna entera (la
    /// generación inserta la columna completa y la descarga la quita completa), así que el
    /// recorrido de 33 búsquedas que hacía esto antes no aportaba nada. Era el coste que
    /// dominaba la planificación de la luz a radio 10.
    pub(super) fn light_column_loaded(&self, col: Coord2) -> bool {
        #[cfg(test)]
        bump(&self.probe.light_loaded_evals);
        self.loaded_cols.contains(&col)
    }

    /// Mete una columna en la cola de luz, si tiene datos y no está ya.
    ///
    /// Solo entran columnas **cargadas**: una columna sin datos no se puede propagar, y al
    /// cargarse `ColumnGenerated` marca su 3x3 (así que se vuelve a pedir sola). Eso
    /// sustituye a la poda que recorría la cola en cada frame.
    pub(super) fn queue_light(&mut self, col: Coord2) {
        if !self.loaded_cols.contains(&col) {
            return;
        }
        if self.light_pending.insert(col) {
            let key = (
                Self::column_distance(col, self.light_center),
                col[0],
                col[1],
            );
            self.light_order.insert(key);
        }
    }

    /// Saca una columna de la cola de luz.
    pub(super) fn dequeue_light(&mut self, col: Coord2) {
        if self.light_pending.remove(&col) {
            let key = (
                Self::column_distance(col, self.light_center),
                col[0],
                col[1],
            );
            self.light_order.remove(&key);
        }
    }

    /// Secciones que necesitan luz: la ventana de malla ±1 (para que sus 26 vecinas tengan
    /// luz). En los mundos no verticales, la columna entera.
    pub(super) fn light_need(&self) -> (i32, i32) {
        match self.resident {
            Some((lo, hi)) if self.vertical => {
                ((lo - 1).max(self.sy_min), (hi + 1).min(self.sy_max))
            }
            _ => (self.sy_min, self.sy_max),
        }
    }

    /// ¿La banda de luz guardada de la columna está vigente y cubre lo necesario?
    pub(super) fn light_covers(&self, col: Coord2) -> bool {
        let Some((lo, hi)) = self.light_band.get(&col).copied() else {
            return false;
        };
        let (need_lo, need_hi) = self.light_need();
        lo <= need_lo && hi >= need_hi && !self.light_dirty.contains(&col)
    }

    /// Volumen que se propaga para un núcleo dado (el halo vertical de los mundos verticales).
    #[cfg(test)]
    pub(super) fn volume_of_core(&self, core: (i32, i32)) -> (i32, i32) {
        if !self.vertical {
            return core;
        }
        (
            (core.0 - BAND_HALO).max(self.sy_min),
            (core.1 + BAND_HALO).min(self.sy_max),
        )
    }

    /// Banda núcleo `(lo, hi)` y volumen `(vlo, vhi)` que se propagan ahora para `col`.
    ///
    /// La luz de una banda es **idéntica** a la de la columna completa, así que la luz ya
    /// guardada sigue valiendo mientras no cambien los datos: al mover la ventana solo se
    /// propaga lo que falta (una sección y sus halos, no la banda entera). Una columna
    /// sucia, sin banda o con un hueco hasta lo necesario se recalcula entera.
    fn light_bands(&self, col: Coord2) -> ((i32, i32), (i32, i32)) {
        let (need_lo, need_hi) = self.light_need();
        if !self.vertical {
            return ((need_lo, need_hi), (need_lo, need_hi));
        }
        let (lo, hi) = match self.light_band.get(&col).copied() {
            Some((have_lo, have_hi))
                if !self.light_dirty.contains(&col)
                    && have_lo <= need_hi + 1
                    && have_hi + 1 >= need_lo =>
            {
                match (need_lo < have_lo, need_hi > have_hi) {
                    (true, false) => (need_lo, have_lo - 1),
                    (false, true) => (have_hi + 1, need_hi),
                    _ => (need_lo, need_hi),
                }
            }
            _ => (need_lo, need_hi),
        };
        let vlo = (lo - BAND_HALO).max(self.sy_min);
        let vhi = (hi + BAND_HALO).min(self.sy_max);
        ((lo, hi), (vlo, vhi))
    }

    /// Recorta la banda guardada a lo necesario ± [`LIGHT_KEEP`] y suelta el resto.
    ///
    /// Lo que sale queda fuera de la ventana residente ± 1, así que ninguna malla viva lo
    /// consume: no hace falta re-mallar nada.
    pub(super) fn trim_light_band(&mut self, col: Coord2) {
        if !self.vertical {
            return;
        }
        let Some((lo, hi)) = self.light_band.get(&col).copied() else {
            return;
        };
        let (need_lo, need_hi) = self.light_need();
        let keep_lo = lo.max(need_lo - LIGHT_KEEP);
        let keep_hi = hi.min(need_hi + LIGHT_KEEP);
        for sy in lo..=hi {
            if sy < keep_lo || sy > keep_hi {
                self.drop_light_section([col[0], sy, col[1]]);
            }
        }
        if keep_lo <= keep_hi {
            self.light_band.insert(col, (keep_lo, keep_hi));
        } else {
            self.light_band.remove(&col);
        }
    }

    /// Quita una sección del almacén de luz sin re-mallar a nadie.
    fn drop_light_section(&mut self, coord: Coord3) {
        if let Some(snapshot) = self.light.snapshot(coord) {
            if section_has_block(snapshot.light()) {
                self.light_with_block = self.light_with_block.saturating_sub(1);
            }
        }
        let _ = self.light.remove(coord);
    }

    /// La luz de la columna puede estar vieja: se recalcula entera.
    ///
    /// F13-P8b: solo se encola si la columna está cargada (si no, no hay nada que propagar y
    /// al cargarse se vuelve a marcar). Así la cola no acumula columnas que no existen.
    fn mark_light_dirty(&mut self, col: Coord2) {
        if !self.loaded_cols.contains(&col) {
            return;
        }
        self.queue_light(col);
        if self.vertical {
            self.light_dirty.insert(col);
        }
    }

    /// ¿La columna está en el objetivo de generación? Si no lo está y falta, su ausencia
    /// es definitiva y se propaga como desconocida (opaca).
    fn in_generation_target(&self, col: Coord2) -> bool {
        self.target.contains(&col)
    }

    /// Marca para recálculo las 3x3 columnas alrededor: un cambio de bloques en una
    /// columna puede viajar 15 bloques en horizontal (menos de una columna de margen).
    pub(super) fn invalidate_light_columns_around(&mut self, col: Coord2) {
        for dz in -1..=1 {
            for dx in -1..=1 {
                if let (Some(x), Some(z)) = (col[0].checked_add(dx), col[1].checked_add(dz)) {
                    self.mark_light_dirty([x, z]);
                }
            }
        }
    }

    /// Marca las 27 secciones que consumen la luz de una sección.
    pub(super) fn mark_meshes_using_light(&mut self, coord: Coord3) {
        for dz in -1..=1 {
            for dy in -1..=1 {
                for dx in -1..=1 {
                    let mut n = coord;
                    let mut ok = true;
                    for (axis, delta) in [(0, dx), (1, dy), (2, dz)] {
                        match coord[axis].checked_add(delta) {
                            Some(value) => n[axis] = value,
                            None => ok = false,
                        }
                    }
                    // Una sección ya resuelta como trivial sigue siéndolo: la luz no cambia ni
                    // sus bloques ni sus piezas. Reencolarla solo gastaba un turno en nada.
                    if ok
                        && self.trivial_rule
                        && self.trivial.contains(&n)
                        && self.trivial_kind(n).is_some()
                    {
                        continue;
                    }
                    if ok {
                        if self.remesh.light_edits.contains(&[coord[0], coord[2]]) {
                            self.prioritize_mesh(n);
                        }
                        self.queue_mesh(n);
                    }
                }
            }
        }
    }

    /// Quita del almacén la luz de una columna descargada y re-meshea a sus consumidores.
    pub(super) fn remove_light_column(&mut self, col: Coord2) {
        self.remesh.light_edits.remove(&col);
        self.dequeue_light(col);
        self.light_dirty.remove(&col);
        let (lo, hi) = self
            .light_band
            .remove(&col)
            .unwrap_or((self.sy_min, self.sy_max));
        for sy in lo..=hi {
            let coord = [col[0], sy, col[1]];
            self.mesh_inflight.remove(&coord);
            if let Some(snapshot) = self.light.snapshot(coord) {
                if section_has_block(snapshot.light()) {
                    self.light_with_block = self.light_with_block.saturating_sub(1);
                }
            }
            match self.light.remove(coord) {
                Ok(true) => {
                    // El contador publicado es acumulado de inserciones («secciones
                    // insertadas»), no de residentes: quitarlas no lo infla.
                    self.mark_meshes_using_light(coord);
                }
                Ok(false) => {}
                Err(error) => eprintln!("[sky] no se pudo quitar la luz de {coord:?}: {error}"),
            }
        }
    }

    /// Construye la entrada de propagación de una columna, con sus 9 vecinas.
    ///
    /// `volume` es el rango de secciones que entra en el volumen (la columna entera en los
    /// mundos clásicos; una banda con su halo en los verticales). Lo que hay por encima se
    /// devuelve aparte para que el worker calcule el plano de entrada de cielo.
    ///
    /// Devuelve None si falta una columna que está en el objetivo de generación: es
    /// preferible esperar a recalcular con datos parciales y volver a hacerlo después.
    /// Si la columna no está cargada ni en el objetivo, su hueco queda ausente (opaco).
    fn sky_source(&self, col: Coord2, volume: (i32, i32)) -> Option<SkyInput> {
        #[cfg(test)]
        bump(&self.probe.sky_source_calls);
        let count = (volume.1 - volume.0 + 1) as usize;
        let mut source = SkyColumnSource::new(count * vx_core::SEC).ok()?;
        let mut versions = [[None; 3]; 3];
        let mut above: [[Option<AboveColumn>; 3]; 3] = Default::default();
        for dz in -1..=1i32 {
            for dx in -1..=1i32 {
                let (Some(cx), Some(cz)) = (col[0].checked_add(dx), col[1].checked_add(dz)) else {
                    return None;
                };
                let neighbor = [cx, cz];
                let index = [(dx + 1) as usize, (dz + 1) as usize];
                versions[index[0]][index[1]] = self.versions.get(&neighbor).copied();
                if !self.light_column_loaded(neighbor) {
                    if self.in_generation_target(neighbor) {
                        return None;
                    }
                    continue;
                }
                let mut sections = Vec::with_capacity(count);
                let mut shapes = Vec::with_capacity(count);
                for sy in volume.0..=volume.1 {
                    let n = [cx, sy, cz];
                    sections.push(self.loaded.get(&n)?.clone());
                    shapes.push(self.edits.snapshot(n));
                }
                source
                    .set_column([dx as i8, dz as i8], sections, shapes)
                    .ok()?;
                let mut over = AboveColumn::default();
                for sy in volume.1 + 1..=self.sy_max {
                    let n = [cx, sy, cz];
                    over.sections.push(self.loaded.get(&n)?.clone());
                    over.shapes.push(self.edits.snapshot(n));
                }
                above[index[0]][index[1]] = Some(over);
            }
        }
        Some(SkyInput {
            source,
            versions,
            above,
        })
    }

    /// Construye el trabajo de luz de una columna: banda, fuente y validación.
    ///
    /// F13-P8b: lo usan el despacho y las pruebas de planificación, así que la construcción
    /// (banda incremental, 9 columnas y lo que hay encima del volumen) está en un solo sitio.
    pub(super) fn sky_work(&self, col: Coord2) -> Option<SkyWork> {
        let (core, volume) = self.light_bands(col);
        self.sky_work_for(col, core, volume)
    }

    /// Banda núcleo y volumen del trabajo de luz de una columna ya decididos.
    ///
    /// F8-P5.3: las pruebas de exactitud de la luz incremental piden el núcleo **que está
    /// guardado**, no el que `light_bands` decidiría recalcular ahora.
    pub(super) fn sky_work_for(
        &self,
        col: Coord2,
        core: (i32, i32),
        volume: (i32, i32),
    ) -> Option<SkyWork> {
        let SkyInput {
            source,
            versions,
            above,
        } = self.sky_source(col, volume)?;
        Some(SkyWork {
            col,
            version: self.versions.get(&col).copied()?,
            source,
            column_versions: versions,
            emissions: self.emissions.clone(),
            band: self.vertical.then(|| SkyBand {
                sy_lo: volume.0,
                core_lo: core.0,
                core_hi: core.1,
                edit_serial: self.edit_serial,
                above: Box::new(above),
            }),
        })
    }

    /// Despacha hasta `budget` propagaciones de cielo, por cercanía.
    ///
    /// F13-P8b: recorre solo el **principio** del índice de prioridad (`light_order`), que se
    /// reordena únicamente al mover el centro, en vez de recolectar, filtrar con 33 búsquedas
    /// por columna y ordenar la cola entera en cada frame. Las columnas que ahora mismo no se
    /// pueden preparar (esperan a una vecina en camino) se devuelven a su sitio al terminar,
    /// así que siguen siendo las primeras en el siguiente frame.
    pub(super) fn dispatch_light(&mut self, budget: usize) {
        if !self.lit || budget == 0 {
            return;
        }
        // F13-P8b: sin cupo no se prepara ni un candidato (reunir 9 columnas con sus formas
        // es lo caro y el pool no lo aceptaría).
        if !self.jobs.can_accept_bulk() {
            return;
        }
        let c = self.center_col;
        let mut blocked: Vec<(u32, i32, i32)> = Vec::new();
        let mut dispatched = 0usize;
        let mut examined = 0usize;
        while dispatched < budget && examined < budget + LIGHT_SCAN_SLACK {
            let Some(key) = self.light_order.first().copied() else {
                break;
            };
            self.light_order.remove(&key);
            examined += 1;
            let col = [key.1, key.2];
            if !self.light_pending.contains(&col) {
                // Índice viejo (la cola se tocó por fuera).
                continue;
            }
            if self.light_inflight.contains(&col) {
                continue;
            }
            if !self.light_column_loaded(col) {
                // Sin datos no hay nada que propagar: sale de la cola y volverá a entrar
                // cuando la columna se cargue (ColumnGenerated marca su 3x3).
                self.dequeue_light(col);
                continue;
            }
            if dispatched > 0 && self.over_budget() {
                blocked.push(key);
                break;
            }
            let Some(work) = self.sky_work(col) else {
                // Una vecina del objetivo todavía no está cargada, o la columna ya no está: se
                // reintenta cuando lo esté (su carga marca esta columna como sucia).
                blocked.push(key);
                continue;
            };
            if !self.jobs.submit(Job::SkyColumn {
                priority: if self.remesh.light_edits.contains(&col) {
                    0
                } else {
                    Self::column_distance(col, c).saturating_add(1)
                },
                work: Box::new(work),
            }) {
                blocked.push(key);
                break;
            }
            self.dequeue_light(col);
            self.light_inflight.insert(col);
            #[cfg(test)]
            super::bump(&self.probe.light_dispatched);
            dispatched += 1;
        }
        for key in blocked {
            self.light_order.insert(key);
        }
    }

    /// Reencola el trabajo concreto que falló (pánico en un worker).
    pub(super) fn retry_failed(&mut self, tag: FailTag) {
        match tag {
            FailTag::Mesh { coord, request } => {
                // Solo se libera el slot si el fallo pertenece a la petición que lo
                // ocupa. Un fallo viejo no puede limpiar el trabajo nuevo de la misma
                // sección tras una descarga/recarga.
                if self.mesh_inflight.get(&coord).copied() == Some(request) {
                    self.mesh_inflight.remove(&coord);
                    let _ = self.take_x1_sent_transition(request);
                    self.queue_mesh(coord);
                }
            }
            FailTag::Light(col) => {
                self.light_inflight.remove(&col);
                if self.versions.contains_key(&col) {
                    self.mark_light_dirty(col);
                }
            }
            FailTag::Relight => self.relight_failed(),
            FailTag::Water { coord, request } => self.water_failed(coord, request),
            FailTag::Macro { key, request } => self.macro_failed(key, request),
            FailTag::Other | FailTag::Horizon { .. } => {}
        }
    }

    /// Secciones del volumen de una banda (las del centro de su fuente).
    fn band_sections(&self, work: &SkyWork) -> i32 {
        work.source
            .column_sections([0, 0])
            .map_or(0, |sections| sections.len() as i32)
    }

    /// ¿Siguen vigentes las 9 columnas y la tabla de emisión que usó un trabajo de luz?
    fn sky_work_is_current(&self, work: &SkyWork) -> bool {
        if self.versions.get(&work.col).copied() != Some(work.version) {
            return false;
        }
        // La tabla es inmutable durante la sesión; se compara igualmente la identidad para
        // que un resultado de otra configuración no pueda aceptarse (nunca se reconfigura
        // hoy, pero el contrato del trabajo queda cerrado).
        match (&work.emissions, &self.emissions) {
            (None, None) => {}
            (Some(used), Some(current)) if Arc::ptr_eq(used, current) => {}
            _ => return false,
        }
        let (vol_lo, vol_hi) = match &work.band {
            Some(band) => {
                if band.edit_serial != self.edit_serial {
                    return false;
                }
                (band.sy_lo, band.sy_lo + self.band_sections(work) - 1)
            }
            None => (self.sy_min, self.sy_max),
        };
        let expected = (vol_hi - vol_lo + 1) as usize;
        for dz in -1..=1i32 {
            for dx in -1..=1i32 {
                let (Some(cx), Some(cz)) =
                    (work.col[0].checked_add(dx), work.col[1].checked_add(dz))
                else {
                    return false;
                };
                let col = [cx, cz];
                let index = [(dx + 1) as usize, (dz + 1) as usize];
                if self.versions.get(&col).copied() != work.column_versions[index[0]][index[1]] {
                    return false;
                }
                match work.source.column_sections([dx as i8, dz as i8]) {
                    Some(sections) => {
                        if !self.light_column_loaded(col) {
                            return false;
                        }
                        let shapes = match work.source.column_shapes([dx as i8, dz as i8]) {
                            Some(shapes) => shapes,
                            None => return false,
                        };
                        if sections.len() != expected || shapes.len() != expected {
                            return false;
                        }
                        for sy in vol_lo..=vol_hi {
                            let n = [cx, sy, cz];
                            let Some(loaded) = self.loaded.get(&n) else {
                                return false;
                            };
                            let slot = (sy - vol_lo) as usize;
                            if !Arc::ptr_eq(loaded, &sections[slot]) {
                                return false;
                            }
                            let current = self.edits.snapshot(n);
                            match (&current, &shapes[slot]) {
                                (None, None) => {}
                                (Some(a), Some(b)) if Arc::ptr_eq(a, b) => {}
                                _ => return false,
                            }
                        }
                    }
                    None => {
                        // Estaba ausente al despachar: no puede haber aparecido cargada.
                        if self.light_column_loaded(col) {
                            return false;
                        }
                    }
                }
            }
        }
        true
    }

    /// Acepta (o descarta) la luz de una columna. El recálculo idéntico no invalida nada.
    pub(super) fn apply_sky_result(
        &mut self,
        work: Box<SkyWork>,
        result: Result<SkyColumnLight, SkyError>,
    ) -> bool {
        self.light_inflight.remove(&work.col);
        if !self.sky_work_is_current(&work) {
            // Lo que lo invalidó (una edición, una columna que entra o sale) ya marcó la
            // columna como sucia; se marca igualmente por si fue otra cosa.
            if self.versions.contains_key(&work.col) {
                self.mark_light_dirty(work.col);
            }
            return false;
        }
        let column = match result {
            Ok(column) => column,
            Err(error) => {
                eprintln!("[sky] columna {:?}: {error}", work.col);
                if self.versions.contains_key(&work.col) {
                    self.mark_light_dirty(work.col);
                }
                return false;
            }
        };
        // F13-P8b: ¿la columna ya cubría lo necesario **antes** de este resultado? Solo cuando
        // pasa a cubrir (estaba sucia o su banda era corta) puede haber secciones que dejen de
        // esperar por ella. En el caso normal —banda que ya cubría y sin suciedad— no hay nada
        // que reclasificar y el pase no se paga.
        let cubria_antes = self.light_covers(work.col);
        // Banda núcleo: la columna entera salvo en los mundos verticales. El volumen trae
        // halo a cada lado y esas secciones no son resultado (su luz no es exacta).
        let (vol_lo, core_lo, core_hi) = match &work.band {
            Some(band) => (band.sy_lo, band.core_lo, band.core_hi),
            None => (self.sy_min, self.sy_min, self.sy_max),
        };
        let expected = match &work.band {
            Some(_) => self.band_sections(&work) as usize,
            None => self.sections_high(),
        };
        if column.sections.len() != expected || core_lo < vol_lo {
            eprintln!(
                "[sky] columna {:?}: {} secciones de luz, esperaba {}",
                work.col,
                column.sections.len(),
                expected
            );
            self.mark_light_dirty(work.col);
            return false;
        }
        // Banda resultante. Un trabajo vigente usó los datos actuales, así que su núcleo es
        // exacto aunque la ventana se haya movido mientras tanto. Si la columna estaba
        // sucia, el trabajo se despachó entero y **reemplaza** lo guardado; si no, el núcleo
        // se **une** a la banda guardada cuando son contiguos. Nunca se borra luz por la
        // banda del trabajo: el recorte se hace contra lo necesario **ahora**.
        let stored = self.light_band.get(&work.col).copied();
        let was_dirty = self.light_dirty.remove(&work.col);
        let band = match stored {
            Some((lo, hi)) if !was_dirty && lo <= core_hi + 1 && hi + 1 >= core_lo => {
                (lo.min(core_lo), hi.max(core_hi))
            }
            _ => (core_lo, core_hi),
        };
        if let Some((old_lo, old_hi)) = stored {
            for sy in old_lo..=old_hi {
                if sy < band.0 || sy > band.1 {
                    self.drop_light_section([work.col[0], sy, work.col[1]]);
                }
            }
        }
        self.light_band.insert(work.col, band);
        if let Some(block) = &column.block_stats {
            // Contadores acumulados de trabajo, no de residentes. Al retirar una fuente el
            // recálculo vuelve a dar 0 celdas encendidas y 0 emisores en esa columna.
            self.stats.block_lit_cells = self
                .stats
                .block_lit_cells
                .saturating_add(block.lit_cells as u64);
            self.stats.block_emitters = self
                .stats
                .block_emitters
                .saturating_add(block.emitters as u64);
        }
        let mut inserted = 0u64;
        for (slot, light) in column.sections.into_iter().enumerate() {
            let sy = vol_lo + slot as i32;
            if sy < core_lo || sy > core_hi {
                continue;
            }
            let coord = [work.col[0], sy, work.col[1]];
            let previous = self.light.snapshot(coord);
            let unchanged = previous
                .as_ref()
                .is_some_and(|snapshot| snapshot.light() == &light);
            if unchanged {
                continue;
            }
            if let Some(previous) = &previous {
                if section_has_block(previous.light()) {
                    self.light_with_block = self.light_with_block.saturating_sub(1);
                }
            }
            let has_block = section_has_block(&light);
            match self.light.insert(coord, light) {
                Ok(_) => {
                    if has_block {
                        self.light_with_block += 1;
                    }
                    inserted += 1;
                    self.mark_meshes_using_light(coord);
                    self.water_light_changed(coord);
                    self.crops_light_changed(coord);
                }
                Err(error) => eprintln!("[sky] no se pudo insertar {coord:?}: {error}"),
            }
        }
        self.stats.light_sections = self.stats.light_sections.saturating_add(inserted);
        self.stats.light_columns = self.stats.light_columns.saturating_add(1);
        self.stats.light_volume_sections = self
            .stats
            .light_volume_sections
            .saturating_add(expected as u64);
        // La ventana pudo moverse mientras el worker trabajaba: se recorta lo que sobra y,
        // si aún falta algo, se pide solo eso.
        self.trim_light_band(work.col);
        if !self.light_covers(work.col) {
            self.queue_light(work.col);
        } else {
            self.remesh.light_edits.remove(&work.col);
        }
        // F13-P8b: la columna acaba de pasar a cubrir lo necesario y eso puede no haber insertado
        // **ni una** sección (un recálculo idéntico se salta el aviso a los 27 vecinos). Sin esto,
        // las secciones que esperaban por esta columna se quedarían en `mesh_waiting` hasta el
        // próximo cambio de columna central.
        if !cubria_antes {
            self.requeue_waiting_around(work.col);
        }
        true
    }

    /// Construye el trabajo de malla iluminada si están todas las entradas.
    ///
    /// Espera a la luz de toda vecina geométrica cargada: así una sección no se malla con
    /// ceros conservadores para volver a mallarse un par de frames después. Las vecinas
    /// no cargadas sí aportan cielo 0, y eso es la política documentada. La excepción es
    /// la **frontera superior del mundo**: sobre una columna cargada, la sección que
    /// queda por encima de la altura del mundo es cielo abierto conocido, no un vecino
    /// desconocido; se pasa una sección virtual con cielo 15 para que la cara superior
    /// del techo físico no salga negra. Vecinos laterales desconocidos siguen a 0.
    pub(super) fn lit_job(
        &self,
        coord: Coord3,
        version: u64,
        priority: u32,
        request: u64,
    ) -> Option<Job> {
        if !self.lit {
            return None;
        }
        let mut sections: Slots<Option<Arc<Section>>> = Default::default();
        let mut shapes: Slots<Option<Arc<ShapeSection>>> = Default::default();
        let mut lights: Slots<Option<Arc<LightSection>>> = Default::default();
        let mut light_stamps: Slots<Option<LightSectionStamp>> = Default::default();
        for dz in -1..=1i32 {
            for dy in -1..=1i32 {
                for dx in -1..=1i32 {
                    let mut n = coord;
                    let mut ok = true;
                    for (axis, delta) in [(0, dx), (1, dy), (2, dz)] {
                        match coord[axis].checked_add(delta) {
                            Some(value) => n[axis] = value,
                            None => ok = false,
                        }
                    }
                    if !ok {
                        return None;
                    }
                    let index = [(dx + 1) as usize, (dy + 1) as usize, (dz + 1) as usize];
                    let section = self.loaded.get(&n).cloned();
                    let mut light = None;
                    let mut stamp = None;
                    if let Some(snapshot) = self.light.snapshot(n) {
                        light = Some(snapshot.shared().clone());
                        stamp = self.light.section_stamp(n);
                    } else if self.is_physical_ceiling(n) {
                        light = self.sky_ceiling.clone();
                    }
                    if section.is_some() && light.is_none() {
                        return None;
                    }
                    sections[index[0]][index[1]][index[2]] = section;
                    shapes[index[0]][index[1]][index[2]] = self.edits.snapshot(n);
                    lights[index[0]][index[1]][index[2]] = light;
                    light_stamps[index[0]][index[1]][index[2]] = stamp;
                }
            }
        }
        let work = Box::new(LitWork {
            coord,
            version,
            revision: self.mesh_revision(coord),
            request,
            sections,
            shapes,
            lights,
            light_stamps,
            ao: self.desired_ao_mode(coord),
        });
        let transition_faces = self.x1_transition_faces(coord);
        Some(if transition_faces == 0 {
            Job::MeshLit { priority, work }
        } else {
            Job::MeshLitTransition {
                priority,
                work,
                transition_faces,
            }
        })
    }

    /// ¿La coordenada cae justo encima de una columna cargada, en la frontera superior
    /// conocida del mundo? Solo ahí se sintetiza la luz de cielo virtual.
    fn is_physical_ceiling(&self, n: Coord3) -> bool {
        n[1] == self.sy_max + 1 && self.light_column_loaded([n[0], n[2]])
    }

    /// ¿Siguen vigentes los 27 inputs (geometría, formas y luz) del trabajo?
    fn lit_work_is_current(&self, work: &LitWork) -> bool {
        let coord = work.coord;
        if self.versions.get(&[coord[0], coord[2]]).copied() != Some(work.version) {
            return false;
        }
        // La revisión de edición del centro cubre sus cambios. Una vecina que ya no se marca
        // (la celda editada no estaba en su capa de borde, F8-P5.3) no necesita revisión
        // propia: si su trabajo llevaba las formas de la sección editada, el `Arc` de esas
        // formas cambió y la comprobación de abajo lo descarta.
        if self.mesh_revision(coord) != work.revision {
            return false;
        }
        for dz in -1..=1i32 {
            for dy in -1..=1i32 {
                for dx in -1..=1i32 {
                    let mut n = coord;
                    let mut ok = true;
                    for (axis, delta) in [(0, dx), (1, dy), (2, dz)] {
                        match coord[axis].checked_add(delta) {
                            Some(value) => n[axis] = value,
                            None => ok = false,
                        }
                    }
                    if !ok {
                        return false;
                    }
                    let index = [(dx + 1) as usize, (dy + 1) as usize, (dz + 1) as usize];
                    let current_section = self.loaded.get(&n);
                    match (
                        &work.sections[index[0]][index[1]][index[2]],
                        current_section,
                    ) {
                        (None, None) => {}
                        (Some(a), Some(b)) if Arc::ptr_eq(a, b) => {}
                        _ => return false,
                    }
                    let current_shape = self.edits.snapshot(n);
                    match (&work.shapes[index[0]][index[1]][index[2]], &current_shape) {
                        (None, None) => {}
                        (Some(a), Some(b)) if Arc::ptr_eq(a, b) => {}
                        _ => return false,
                    }
                    let current_light = self.light.snapshot(n);
                    match (&work.lights[index[0]][index[1]][index[2]], &current_light) {
                        (None, None) => {}
                        (Some(arc), Some(snapshot)) if Arc::ptr_eq(arc, snapshot.shared()) => {
                            let Some(stamp) = &work.light_stamps[index[0]][index[1]][index[2]]
                            else {
                                return false;
                            };
                            if !self.light.is_section_current(stamp) {
                                return false;
                            }
                        }
                        // Techo físico virtual: no hay payload en el almacén, pero la
                        // coordenada sigue siendo la frontera superior de una columna
                        // cargada y el Arc es el del cielo compartido.
                        (Some(arc), None)
                            if work.light_stamps[index[0]][index[1]][index[2]].is_none()
                                && self.is_physical_ceiling(n)
                                && self
                                    .sky_ceiling
                                    .as_ref()
                                    .is_some_and(|ceiling| Arc::ptr_eq(arc, ceiling)) => {}
                        _ => return false,
                    }
                }
            }
        }
        true
    }

    /// Acepta una malla iluminada: buffers, conversión a LitVertex y subida GPU.
    ///
    /// Es la ruta de los resultados sin convertir (los que inyectan las pruebas, o un pool
    /// sin tabla de capas); con tabla, el worker entrega `MeshBuilt` y la conversión ya
    /// viene hecha (F5). Las dos rutas comparten `accept_lit` y `upload_lit`.
    pub(super) fn apply_lit_mesh(
        &mut self,
        backend: &mut dyn RenderBackend,
        work: Box<LitWork>,
        mesh: vx_mesh::lit::LitMesh,
    ) -> bool {
        let coord = work.coord;
        let ao = work.ao;
        if !self.accept_lit(&work) {
            return false;
        }
        let buffers = match mesh.build_buffers(&self.tilemap) {
            Ok(buffers) => buffers,
            Err(error) => {
                eprintln!("[sky] sección {coord:?}: {error}");
                return false;
            }
        };
        let mut vertices = Vec::with_capacity(buffers.verts.len());
        for vertex in &buffers.verts {
            let light = match VertexLight::new(vertex.sky, vertex.block, vertex.ao, 0) {
                Ok(light) => light,
                Err(error) => {
                    eprintln!("[sky] sección {coord:?}: {error}");
                    return false;
                }
            };
            vertices.push(LitVertex::with_pad(
                MeshVertex::new(vertex.pos, vertex.normal, vertex.layer),
                light,
                vertex.fractions,
            ));
        }
        self.upload_lit(backend, coord, &vertices, &buffers.indices, ao)
    }

    /// ¿Sigue vigente una malla iluminada? Libera su slot si es el de su petición.
    pub(super) fn accept_lit(&mut self, work: &LitWork) -> bool {
        let coord = work.coord;
        // Un resultado solo libera el slot si sigue siendo el de su petición. Si es de
        // una vida anterior (la sección se descargó y volvió a encolarse), se descarta
        // sin tocar el slot vivo ni reencolar por duplicado.
        if self.mesh_inflight.get(&coord).copied() != Some(work.request) {
            return false;
        }
        self.mesh_inflight.remove(&coord);
        let sent_transition = self.take_x1_sent_transition(work.request);
        // La ventana vertical pudo moverse mientras el worker trabajaba: una malla fuera de
        // la ventana residente no se sube (nadie la retiraría después).
        if !self.in_resident(coord) {
            return false;
        }
        // F13-P8a: una sección resuelta como trivialmente vacía no admite malla.
        if self.discard_trivial_result(coord) {
            return false;
        }
        // PR 1 y PR 4 (LOD): un resultado cuyo modo de AO o máscara de transición ya no
        // coincide con el deseado se descarta y se reencola.
        if self.remesh.again.remove(&coord)
            || !self.lit_work_is_current(work)
            || work.ao != self.desired_ao_mode(coord)
            || sent_transition != self.x1_transition_faces(coord)
        {
            self.queue_mesh(coord);
            return false;
        }
        true
    }

    /// Sube una malla iluminada; si la subida falla, la sección se reencola.
    pub(super) fn upload_lit(
        &mut self,
        backend: &mut dyn RenderBackend,
        coord: Coord3,
        vertices: &[LitVertex],
        indices: &[u32],
        ao: AoMode,
    ) -> bool {
        match backend.upload_section_lit(SectionKey(coord), vertices, indices) {
            Ok(()) => {
                self.uploaded_ao.insert(coord, ao);
                self.mat_note_upload(coord);
                self.remesh_uploaded(coord);
                self.stats.sections_meshed = self.stats.sections_meshed.saturating_add(1);
                // F13-P8b: la sección queda con su malla vigente; si algo suyo cambia, su
                // propia validación la vuelve a encolar.
                self.dequeue_mesh(coord);
                // PR 5: si la sección ×1 es reemplazo de un relevo pendiente, su malla se queda
                // oculta hasta publicarse junto con la retirada de la cobertura anterior.
                self.macro_stage_mesh(backend, LodMesh::Detail(coord));
                true
            }
            Err(error) => {
                eprintln!("[sky] subida {coord:?}: {error}");
                self.queue_mesh(coord);
                false
            }
        }
    }
}

#[cfg(test)]
mod tests;
