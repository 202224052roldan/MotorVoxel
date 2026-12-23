//! Visibilidad del terreno por regiones de cuatro secciones por eje.

use std::collections::{hash_map::Entry, BTreeMap, HashMap};

use vx_render::{Plane, SectionKey};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
struct RegionKey([i32; 3]);

impl RegionKey {
    fn of(key: SectionKey) -> Self {
        Self(key.0.map(|axis| axis.div_euclid(4)))
    }

    fn bounds(self) -> ([f32; 3], [f32; 3]) {
        // Usar los mismos extremos que la prueba plana, incluso donde f32 redondea.
        let first = SectionKey(self.0.map(|axis| axis * 4));
        let last = SectionKey(first.0.map(|axis| axis + 3));
        (first.aabb().0, last.aabb().1)
    }
}

/// Los bits representan los planos que todavía hay que probar en las secciones.
/// None indica que un plano excluye la región entera.
fn classify_region(planes: &[Plane; 6], min: [f32; 3], max: [f32; 3]) -> Option<u8> {
    let mut active = 0;
    for (index, plane) in planes.iter().enumerate() {
        let [nx, ny, nz] = plane.n;
        let (px, mx) = if nx >= 0.0 {
            (max[0], min[0])
        } else {
            (min[0], max[0])
        };
        let (py, my) = if ny >= 0.0 {
            (max[1], min[1])
        } else {
            (min[1], max[1])
        };
        let (pz, mz) = if nz >= 0.0 {
            (max[2], min[2])
        } else {
            (min[2], max[2])
        };
        if nx * px + ny * py + nz * pz + plane.d < 0.0 {
            return None;
        }
        if nx * mx + ny * my + nz * mz + plane.d >= 0.0 {
            continue;
        }
        active |= 1 << index;
    }
    Some(active)
}

fn section_culled(planes: &[Plane; 6], mut active: u8, key: SectionKey) -> bool {
    let (min, max) = key.aabb();
    while active != 0 {
        if planes[active.trailing_zeros() as usize].excludes_aabb(min, max) {
            return true;
        }
        active &= active - 1;
    }
    false
}

pub(crate) fn eye_section(eye: [f32; 3]) -> [i64; 3] {
    eye.map(|axis| (axis / 32.0).floor() as i64)
}

pub(crate) fn distance_sq(eye_section: [i64; 3], key: SectionKey) -> u64 {
    let mut distance = 0u64;
    for (axis, eye) in eye_section.into_iter().enumerate() {
        let delta = i64::from(key.0[axis]).saturating_sub(eye).unsigned_abs();
        distance = distance.saturating_add(delta.saturating_mul(delta));
    }
    distance
}

pub(crate) type VisibleSection<'a, T> = (u64, SectionKey, &'a T);

fn visible_section<T>(eye: [i64; 3], (key, mesh): &(SectionKey, T)) -> VisibleSection<'_, T> {
    (distance_sq(eye, *key), *key, mesh)
}

fn sort_visible<T>(visible: &mut [VisibleSection<'_, T>]) {
    let max_distance = visible.iter().map(|&(distance, _, _)| distance).max();
    let Some(max_distance) = max_distance.filter(|&max| max < visible.len() as u64) else {
        visible.sort_by_key(|&(distance, key, _)| (distance, key));
        return;
    };

    // Con distancias dispersas, la ordenación general evita reservar una cubeta por
    // distancia posible. Aquí la tabla de límites está acotada por las mallas visibles.
    let mut bounds = vec![0; max_distance as usize + 2];
    for &(distance, _, _) in visible.iter() {
        bounds[distance as usize + 1] += 1;
    }
    for index in 1..bounds.len() {
        bounds[index] += bounds[index - 1];
    }

    let mut next = bounds.clone();
    for (distance, bucket) in bounds.windows(2).enumerate() {
        let [start, end] = [bucket[0], bucket[1]];
        // Cada intercambio llena el próximo hueco de la cubeta de destino.
        while next[distance] < end {
            let index = next[distance];
            let target = visible[index].0 as usize;
            visible.swap(index, next[target]);
            next[target] += 1;
        }
        visible[start..end].sort_by_key(|&(_, key, _)| key);
    }
}

struct ScaledSection<T> {
    aabb_min: [f32; 3],
    aabb_max: [f32; 3],
    mesh: T,
}

/// Índice de la escala en las métricas del pase. El tag cero pertenece a ×1.
pub(crate) fn lod_band(tag: u32) -> usize {
    match tag {
        0 => 0,
        tag if tag == 2.0_f32.to_bits() => 1,
        tag if tag == 4.0_f32.to_bits() => 2,
        _ => 3,
    }
}

/// Cada malla ×1 vive en su región de 4×4×4 secciones. Las secciones con escala ≠ 1 (LOD)
/// ocupan más de 32³ bloques y no caben en la rejilla fija de regiones: se guardan aparte en
/// `scaled`, indexadas por `(SectionKey, lod_tag)` para que `×1`, `×2` y `×4` nunca colisionen
/// aunque compartan esquina. Sin secciones escaladas, `scaled` permanece vacío y el recorrido de
/// regiones es idéntico al de siempre. Las mallas preparadas (`staged`) conservan sus búferes
/// pero quedan fuera de `collect`/`iter_lod` y de la máscara de cobertura hasta publicarse.
pub(crate) struct TerrainSections<T> {
    regions: HashMap<RegionKey, Vec<(SectionKey, T)>>,
    scaled: BTreeMap<(SectionKey, u32), ScaledSection<T>>,
    staged: BTreeMap<(SectionKey, u32), T>,
    ready: [usize; vx_render::TERRAIN_BANDS],
    prepared: [usize; vx_render::TERRAIN_BANDS],
}

impl<T> Default for TerrainSections<T> {
    fn default() -> Self {
        Self {
            regions: HashMap::new(),
            scaled: BTreeMap::new(),
            staged: BTreeMap::new(),
            ready: [0; vx_render::TERRAIN_BANDS],
            prepared: [0; vx_render::TERRAIN_BANDS],
        }
    }
}

impl<T> TerrainSections<T> {
    /// Entradas residentes (visibles más preparadas), sin doble conteo.
    pub(crate) fn len(&self) -> usize {
        self.visible_len() + self.staged.len()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Entradas visibles (sin las preparadas), O(1). Para métricas de dibujo.
    pub(crate) fn visible_len(&self) -> usize {
        self.ready.iter().sum()
    }

    pub(crate) fn band_stats(&self) -> [vx_render::TerrainBandStats; vx_render::TERRAIN_BANDS] {
        std::array::from_fn(|i| vx_render::TerrainBandStats {
            resident: (self.ready[i] + self.prepared[i]) as u32,
            ready: self.ready[i] as u32,
            ..Default::default()
        })
    }

    #[allow(dead_code)]
    pub(crate) fn iter(&self) -> impl Iterator<Item = (&SectionKey, &T)> {
        self.regions
            .values()
            .flatten()
            .map(|(key, mesh)| (key, mesh))
            .chain(
                self.scaled
                    .iter()
                    .map(|((key, _), entry)| (key, &entry.mesh)),
            )
    }

    /// Recorre las secciones visibles con su etiqueta LOD (`0` para `×1`): las preparadas no
    /// se dibujan ni cubren el horizonte.
    pub(crate) fn iter_lod(&self) -> impl Iterator<Item = (SectionKey, u32, &T)> {
        self.regions
            .values()
            .flatten()
            .map(|(key, mesh)| (*key, 0u32, mesh))
            .chain(
                self.scaled
                    .iter()
                    .map(|(&(key, tag), entry)| (key, tag, &entry.mesh)),
            )
    }

    fn get_in_regions(&self, key: &SectionKey) -> Option<&T> {
        self.regions.get(&RegionKey::of(*key)).and_then(|region| {
            region
                .binary_search_by_key(key, |(key, _)| *key)
                .ok()
                .map(|index| &region[index].1)
        })
    }

    #[allow(dead_code)]
    pub(crate) fn get(&self, key: &SectionKey) -> Option<&T> {
        self.get_in_regions(key).or_else(|| {
            self.scaled
                .range((*key, 0)..=(*key, u32::MAX))
                .next()
                .map(|(_, entry)| &entry.mesh)
        })
    }

    /// Consulta exacta dentro del espacio de claves del nivel `scale` (sin cruzar niveles).
    pub(crate) fn get_lod(&self, key: SectionKey, scale: f32) -> Option<&T> {
        let tag = crate::origins::lod_tag(scale);
        self.get_by_tag(key, tag)
            .or_else(|| self.staged.get(&(key, tag)))
    }

    /// Consulta exacta por `(key, tag)` (`tag == 0` = detalle `×1`, `tag != 0` = escala LOD).
    pub(crate) fn get_by_tag(&self, key: SectionKey, tag: u32) -> Option<&T> {
        if tag == 0 {
            self.get_in_regions(&key)
        } else {
            self.scaled.get(&(key, tag)).map(|entry| &entry.mesh)
        }
    }

    fn remove_from_regions(&mut self, key: &SectionKey) -> Option<T> {
        let Entry::Occupied(mut entry) = self.regions.entry(RegionKey::of(*key)) else {
            return None;
        };
        let region = entry.get_mut();
        let index = region.binary_search_by_key(key, |(key, _)| *key).ok()?;
        let (_, mesh) = region.remove(index);
        self.ready[0] -= 1;
        if region.is_empty() {
            entry.remove();
        }
        Some(mesh)
    }

    /// Retira las entradas de `key` que no son su sección visible de detalle: los niveles
    /// escalados visibles y las mallas preparadas de cualquier escala.
    fn remove_all_scaled_for(&mut self, key: SectionKey) -> Option<T> {
        let tags: Vec<u32> = self
            .scaled
            .range((key, 0)..=(key, u32::MAX))
            .map(|(&(_, tag), _)| tag)
            .collect();
        let mut last = None;
        for tag in tags {
            if let Some(entry) = self.scaled.remove(&(key, tag)) {
                self.ready[lod_band(tag)] -= 1;
                last = Some(entry.mesh);
            }
        }
        // Las preparadas también son entradas residentes de `key` (incluida la de detalle): si
        // sobrevivieran a un reemplazo o a una baja quedarían huérfanas y descuadrarían `len()`.
        // Orden por etiqueta: la iteración del `BTreeMap` es determinista.
        let staged_tags: Vec<u32> = self
            .staged
            .range((key, 0)..=(key, u32::MAX))
            .map(|(&(_, tag), _)| tag)
            .collect();
        for tag in staged_tags {
            if let Some(mesh) = self.remove_prepared((key, tag)) {
                last = Some(mesh);
            }
        }
        last
    }

    fn remove_prepared(&mut self, slot: (SectionKey, u32)) -> Option<T> {
        let mesh = self.staged.remove(&slot)?;
        self.prepared[lod_band(slot.1)] -= 1;
        Some(mesh)
    }

    fn insert_in_regions(&mut self, key: SectionKey, mesh: T) {
        let region = self.regions.entry(RegionKey::of(key)).or_default();
        match region.binary_search_by_key(&key, |(key, _)| *key) {
            Ok(index) => region[index].1 = mesh,
            Err(index) => {
                region.insert(index, (key, mesh));
                self.ready[0] += 1;
            }
        }
    }

    #[allow(dead_code)]
    pub(crate) fn insert(&mut self, key: SectionKey, mesh: T) {
        let _ = self.remove_all_scaled_for(key);
        self.insert_in_regions(key, mesh);
    }

    /// Inserta una sección con escala explícita reemplazando cualquier escala anterior de `key`.
    #[cfg(test)]
    pub(crate) fn insert_scaled(
        &mut self,
        key: SectionKey,
        aabb: ([f32; 3], [f32; 3]),
        scale: f32,
        mesh: T,
    ) {
        if scale == 1.0 {
            self.insert(key, mesh);
            return;
        }
        let _ = self.remove_from_regions(&key);
        let _ = self.remove_all_scaled_for(key);
        let tag = crate::origins::lod_tag(scale);
        let entry = ScaledSection {
            aabb_min: aabb.0,
            aabb_max: aabb.1,
            mesh,
        };
        if self.scaled.insert((key, tag), entry).is_none() {
            self.ready[lod_band(tag)] += 1;
        }
    }

    /// Inserta una sección en el espacio de claves propio de su escala (`×1` en `regions`,
    /// `×2`/`×4` en `scaled[(key, lod_tag)]`) sin tocar los demás niveles que compartan esquina.
    pub(crate) fn insert_lod(
        &mut self,
        key: SectionKey,
        aabb: ([f32; 3], [f32; 3]),
        scale: f32,
        mesh: T,
    ) {
        let tag = crate::origins::lod_tag(scale);
        // Una malla preparada se reemplaza en su propio hueco y sigue oculta: `get_lod` sigue
        // devolviéndola y la contabilidad O(1) de `upload_section_lit_scaled_tracked` (lee el
        // tamaño anterior y el nuevo con `get_lod`) descuenta la malla sustituida.
        if let Some(staged) = self.staged.get_mut(&(key, tag)) {
            *staged = mesh;
            return;
        }
        if tag == 0 {
            self.insert_in_regions(key, mesh);
            return;
        }
        let entry = ScaledSection {
            aabb_min: aabb.0,
            aabb_max: aabb.1,
            mesh,
        };
        if self.scaled.insert((key, tag), entry).is_none() {
            self.ready[lod_band(tag)] += 1;
        }
    }

    #[allow(dead_code)]
    pub(crate) fn remove(&mut self, key: &SectionKey) -> Option<T> {
        if let Some(mesh) = self.remove_from_regions(key) {
            return Some(mesh);
        }
        self.remove_all_scaled_for(*key)
    }

    /// Retira solo la entrada del nivel `scale`, sin tocar otros niveles en la misma esquina.
    pub(crate) fn remove_lod(&mut self, key: SectionKey, scale: f32) -> Option<T> {
        let tag = crate::origins::lod_tag(scale);
        if let Some(mesh) = self.remove_prepared((key, tag)) {
            return Some(mesh);
        }
        if tag == 0 {
            return self.remove_from_regions(&key);
        }
        let entry = self.scaled.remove(&(key, tag))?;
        self.ready[lod_band(tag)] -= 1;
        Some(entry.mesh)
    }

    /// Conserva los búferes y excluye la malla del dibujo y de la cobertura.
    ///
    /// Devuelve `true` solo si había una malla visible que preparar; repetirlo no cambia nada.
    pub(crate) fn stage_lod(&mut self, key: SectionKey, scale: f32) -> bool {
        let slot = (key, crate::origins::lod_tag(scale));
        if self.staged.contains_key(&slot) {
            return false;
        }
        let Some(mesh) = self.remove_lod(key, scale) else {
            return false;
        };
        self.staged.insert(slot, mesh);
        self.prepared[lod_band(slot.1)] += 1;
        true
    }

    /// Publica una malla preparada en el índice normal de dibujo sin duplicar su clave.
    ///
    /// Devuelve `false` si no había nada preparado que publicar.
    pub(crate) fn publish_lod(
        &mut self,
        key: SectionKey,
        scale: f32,
        aabb: ([f32; 3], [f32; 3]),
    ) -> bool {
        let Some(mesh) = self.remove_prepared((key, crate::origins::lod_tag(scale))) else {
            return false;
        };
        self.insert_lod(key, aabb, scale, mesh);
        true
    }

    /// Devuelve el orden estable de dibujo y el número de cajas probadas.
    pub(crate) fn collect(
        &self,
        planes: &[Plane; 6],
        eye: [f32; 3],
    ) -> (Vec<VisibleSection<'_, T>>, u32) {
        let mut tests = 0;
        let eye_section = eye_section(eye);
        let mut visible = Vec::with_capacity(self.visible_len());

        for (&region, meshes) in &self.regions {
            tests += 1;
            let (min, max) = region.bounds();
            let Some(active) = classify_region(planes, min, max) else {
                continue;
            };
            let draw = |section| visible_section(eye_section, section);
            if active == 0 {
                visible.extend(meshes.iter().map(draw));
            } else {
                tests += meshes.len() as u32;
                visible.extend(
                    meshes
                        .iter()
                        .filter(|(key, _)| !section_culled(planes, active, *key))
                        .map(draw),
                );
            }
        }
        for (&(key, _), entry) in &self.scaled {
            tests += 1;
            if !vx_render::aabb_culled(planes, entry.aabb_min, entry.aabb_max) {
                visible.push((distance_sq(eye_section, key), key, &entry.mesh));
            }
        }
        sort_visible(&mut visible);
        (visible, tests)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_gpu::{look_at_rh, mul};
    use vx_render::{aabb_culled, frustum_planes};

    // Mismos parámetros y convención de profundidad que la cámara del juego.
    fn game_projection() -> [[f32; 4]; 4] {
        let f = 1.0 / (80f32.to_radians() * 0.5).tan();
        let (near, far) = (0.3, 3000.0);
        [
            [f / (16.0 / 9.0), 0.0, 0.0, 0.0],
            [0.0, f, 0.0, 0.0],
            [0.0, 0.0, far / (near - far), -1.0],
            [0.0, 0.0, near * far / (near - far), 0.0],
        ]
    }

    #[test]
    fn regiones_conservan_secciones_y_orden_del_frustum_plano() {
        for origin in [[0, 0, 0], [-1_000_003, 301_000, -523_171]] {
            let mut regions = TerrainSections::default();
            let mut flat = HashMap::new();
            for z in -13..14 {
                for y in -5..4 {
                    for x in -9..12 {
                        let key = SectionKey([origin[0] + x, origin[1] + y, origin[2] + z]);
                        let mesh = [x, y, z];
                        regions.insert(key, mesh);
                        flat.insert(key, mesh);
                    }
                }
            }

            let base = SectionKey(origin).origin();
            let mut saw_meshes = false;
            for offset in [
                [-128.0, -32.0, 128.0],
                [0.0, 31.0, 0.0],
                [75.0, 90.0, -50.0],
            ] {
                let eye = std::array::from_fn(|axis| base[axis] + offset[axis]);
                for direction in [
                    [128.0, 0.0, 0.0],
                    [0.0, 0.0, -128.0],
                    [128.0, -64.0, -128.0],
                ] {
                    let center = std::array::from_fn(|axis| eye[axis] + direction[axis]);
                    let view = look_at_rh(eye, center, [0.0, 1.0, 0.0]);
                    let planes = frustum_planes(&mul(game_projection(), view));
                    let eye_key = eye_section(eye);
                    let mut expected: Vec<_> = flat
                        .iter()
                        .filter(|(key, _)| {
                            let (min, max) = key.aabb();
                            !aabb_culled(&planes, min, max)
                        })
                        .map(|(&key, mesh)| (distance_sq(eye_key, key), key, mesh))
                        .collect();
                    expected.sort_unstable();
                    let (actual, tests) = regions.collect(&planes, eye);
                    saw_meshes |= !expected.is_empty();
                    assert_eq!(actual, expected, "ojo {eye:?}, dirección {direction:?}");
                    assert!(
                        tests < flat.len() as u32,
                        "ojo {eye:?}, dirección {direction:?}"
                    );
                }
            }
            assert!(
                saw_meshes,
                "las vistas alrededor de {origin:?} no cubrieron ninguna malla"
            );
        }
    }

    #[test]
    fn la_ultima_baja_elimina_la_region_y_permite_recargarla() {
        let mut visibility = TerrainSections::default();
        let key = SectionKey([-5, -1, 4]);
        visibility.insert(key, ());
        assert_eq!(visibility.remove(&key), Some(()));
        assert!(
            visibility.regions.is_empty(),
            "la región vacía quedó residente"
        );
        visibility.insert(key, ());
        let open = Plane {
            n: [0.0; 3],
            d: 1.0,
        };
        let (visible, tests) = visibility.collect(&[open; 6], [0.0; 3]);
        assert_eq!(
            visible.iter().map(|&(_, key, _)| key).collect::<Vec<_>>(),
            [key]
        );
        assert_eq!(tests, 1);
    }

    #[test]
    fn el_orden_por_cubetas_conserva_el_desempate_y_admite_distancias_dispersas() {
        let keys = [[-1, 0, 2], [3, -1, 0], [-2, 1, 0], [0, -2, -2], [0, 0, 0]];
        for distances in [[2, 1, 2, 1, 0], [u64::MAX, 1, u64::MAX, 1, 0]] {
            let mut actual: Vec<_> = keys
                .iter()
                .zip(distances)
                .map(|(key, distance)| (distance, SectionKey(*key), key))
                .collect();
            let mut expected = actual.clone();
            expected.sort_unstable_by_key(|&(distance, key, _)| (distance, key));
            sort_visible(&mut actual);
            assert_eq!(actual, expected);
        }
    }

    #[test]
    fn secciones_escaladas_respetan_su_aabb_fuera_de_las_regiones() {
        // Cámara situada en x = 48 mirando hacia +X (fuera de [0..32]³, dentro de [0..64]³):
        // la sección [0, 0, 0] a escala 1 queda detrás de la cámara y se descarta, pero a
        // escala 2 (64³ bloques, [0..64]³) cubre el octante visible y debe dibujarse.
        let eye = [48.0, 48.0, 48.0];
        let view = look_at_rh(eye, [120.0, 48.0, 48.0], [0.0, 1.0, 0.0]);
        let planes = frustum_planes(&mul(game_projection(), view));
        let key = SectionKey([0, 0, 0]);

        let mut unscaled = TerrainSections::default();
        unscaled.insert_scaled(key, key.aabb_scaled(1.0), 1.0, 1u32);
        assert!(unscaled.scaled.is_empty(), "escala 1.0 entra en regiones");
        let (vis_unscaled, _) = unscaled.collect(&planes, eye);
        assert!(
            vis_unscaled.is_empty(),
            "a escala 1.0 la caja [0..32]³ queda detrás del ojo en x=48"
        );

        // Reemplazar la misma clave por escala 2.0 la saca de regiones sin duplicar `len`.
        unscaled.insert_scaled(key, key.aabb_scaled(2.0), 2.0, 2u32);
        assert_eq!(unscaled.len(), 1);
        assert!(unscaled.regions.is_empty());
        assert_eq!(unscaled.get(&key), Some(&2u32));
        let (vis_scaled, tests) = unscaled.collect(&planes, eye);
        assert_eq!(vis_scaled.len(), 1, "la caja 64³ sí es visible desde x=48");
        assert_eq!(vis_scaled[0].1, key);
        assert_eq!(tests, 1);

        // Volver a escala 1.0 y luego retirar deja todo limpio y vacío.
        unscaled.insert(key, 3u32);
        assert_eq!(unscaled.len(), 1);
        assert!(unscaled.scaled.is_empty());
        assert_eq!(unscaled.remove(&key), Some(3u32));
        assert!(unscaled.is_empty());
    }

    /// Planos que no recortan nada: lo único que decide el dibujo es la visibilidad del índice.
    fn open_planes() -> [Plane; 6] {
        [Plane {
            n: [0.0; 3],
            d: 1.0,
        }; 6]
    }

    #[test]
    fn preparar_una_malla_la_saca_del_dibujo_y_publicarla_la_devuelve() {
        let mut sections: TerrainSections<u32> = TerrainSections::default();
        let key = SectionKey([3, -1, 2]);
        sections.insert(key, 7);
        assert_eq!(sections.len(), 1);

        assert!(sections.stage_lod(key, 1.0), "la malla visible se prepara");
        assert_eq!(sections.len(), 1, "preparar no duplica la entrada");
        assert!(!sections.is_empty());
        let (staged_visible, staged_tests) = sections.collect(&open_planes(), [0.0; 3]);
        assert!(
            staged_visible.is_empty(),
            "una malla preparada no se dibuja"
        );
        assert_eq!(
            staged_tests, 0,
            "las preparadas no cuentan como cajas que probar"
        );
        assert_eq!(sections.iter_lod().count(), 0);
        assert_eq!(
            sections.get_lod(key, 1.0),
            Some(&7u32),
            "get_lod sí devuelve la preparada"
        );

        assert!(sections.publish_lod(key, 1.0, key.aabb()));
        assert_eq!(sections.len(), 1, "publicar no duplica la entrada");
        assert_eq!(sections.iter_lod().count(), 1);
        let (visible, tests) = sections.collect(&open_planes(), [0.0; 3]);
        assert_eq!(visible.len(), 1);
        assert_eq!((visible[0].1, visible[0].2), (key, &7u32));
        assert_eq!(
            tests, 1,
            "la sección publicada sí se prueba contra el frustum"
        );
    }

    #[test]
    fn insertar_sobre_una_malla_preparada_la_reemplaza_sin_mostrarla() {
        for (scale, anterior, nueva) in [(1.0f32, 10u32, 11u32), (2.0, 20, 21)] {
            let mut sections: TerrainSections<u32> = TerrainSections::default();
            let key = SectionKey([1, 2, -3]);
            let aabb = key.aabb_scaled(scale);
            sections.insert_lod(key, aabb, scale, anterior);
            assert!(sections.stage_lod(key, scale), "escala {scale}");
            assert_eq!(sections.len(), 1, "escala {scale}");

            sections.insert_lod(key, aabb, scale, nueva);
            assert_eq!(
                sections.len(),
                1,
                "escala {scale}: reemplazar no suma entradas"
            );
            assert_eq!(
                sections.iter_lod().count(),
                0,
                "escala {scale}: sigue oculta"
            );
            assert!(
                sections.collect(&open_planes(), [0.0; 3]).0.is_empty(),
                "escala {scale}: no se dibuja"
            );
            assert_eq!(
                sections.get_lod(key, scale),
                Some(&nueva),
                "escala {scale}: la preparada es la malla nueva"
            );

            assert!(sections.publish_lod(key, scale, aabb), "escala {scale}");
            let (visible, _) = sections.collect(&open_planes(), [0.0; 3]);
            assert_eq!(visible.len(), 1, "escala {scale}");
            assert_eq!(visible[0].2, &nueva, "escala {scale}: se publica la nueva");
        }
    }

    #[test]
    fn retirar_una_malla_preparada_descuenta_la_entrada() {
        for scale in [1.0f32, 4.0] {
            let mut sections: TerrainSections<u32> = TerrainSections::default();
            let key = SectionKey([-2, 0, 5]);
            sections.insert_lod(key, key.aabb_scaled(scale), scale, 40);
            assert!(sections.stage_lod(key, scale), "escala {scale}");
            assert_eq!(sections.len(), 1, "escala {scale}");

            assert_eq!(sections.remove_lod(key, scale), Some(40), "escala {scale}");
            assert_eq!(
                sections.len(),
                0,
                "escala {scale}: la baja descuenta la entrada"
            );
            assert!(sections.is_empty());
            assert_eq!(sections.get_lod(key, scale), None);
            assert!(
                !sections.stage_lod(key, scale),
                "escala {scale}: ya no hay nada que preparar"
            );
        }
    }

    #[test]
    fn preparar_y_publicar_dos_veces_no_duplica_ni_cambia_la_cuenta() {
        let mut sections: TerrainSections<u32> = TerrainSections::default();
        let key = SectionKey([0, 7, 0]);
        sections.insert(key, 5);

        assert!(sections.stage_lod(key, 1.0));
        assert!(
            !sections.stage_lod(key, 1.0),
            "preparar dos veces no hace nada"
        );
        assert_eq!(sections.len(), 1);

        assert!(sections.publish_lod(key, 1.0, key.aabb()));
        assert!(
            !sections.publish_lod(key, 1.0, key.aabb()),
            "publicar dos veces no hace nada"
        );
        assert_eq!(sections.len(), 1);
        assert_eq!(sections.get_lod(key, 1.0), Some(&5u32));
        let (visible, _) = sections.collect(&open_planes(), [0.0; 3]);
        assert_eq!(visible.len(), 1, "no hay dibujos duplicados");
    }

    #[test]
    fn len_cuenta_visibles_y_preparadas_una_sola_vez() {
        let mut sections: TerrainSections<u32> = TerrainSections::default();
        let detail = SectionKey([0, 0, 0]);
        let coarse = SectionKey([8, 0, 4]);
        sections.insert(detail, 1);
        sections.insert_lod(coarse, coarse.aabb_scaled(2.0), 2.0, 2);
        assert_eq!(sections.len(), 2);
        assert!(!sections.is_empty());

        assert!(sections.stage_lod(detail, 1.0));
        assert!(sections.stage_lod(coarse, 2.0));
        assert_eq!(
            sections.len(),
            2,
            "preparar mueve la entrada, no la duplica"
        );
        assert_eq!(sections.iter_lod().count(), 0);

        assert!(sections.publish_lod(detail, 1.0, detail.aabb()));
        assert_eq!(sections.len(), 2);
        assert_eq!(sections.iter_lod().count(), 1);
        assert!(sections.publish_lod(coarse, 2.0, coarse.aabb_scaled(2.0)));
        assert_eq!(sections.len(), 2);
        assert_eq!(sections.iter_lod().count(), 2);

        assert_eq!(sections.remove_lod(detail, 1.0), Some(1));
        assert_eq!(sections.remove_lod(coarse, 2.0), Some(2));
        assert!(sections.is_empty());
    }

    #[test]
    fn metricas_por_escala_siguen_los_relevos_y_reemplazos() {
        let mut sections = TerrainSections::default();
        let key = SectionKey([0, 0, 0]);
        let scales = [1.0, 2.0, 4.0, 8.0];
        for scale in scales {
            sections.insert_lod(key, key.aabb_scaled(scale), scale, 1);
        }
        assert_eq!(
            sections.band_stats().map(|s| (s.resident, s.ready)),
            [(1, 1); 4]
        );

        assert!(sections.stage_lod(key, 2.0));
        assert!(sections.stage_lod(key, 4.0));
        sections.insert_lod(key, key.aabb_scaled(4.0), 4.0, 2);
        assert_eq!(
            sections.band_stats().map(|s| (s.resident, s.ready)),
            [(1, 1), (1, 0), (1, 0), (1, 1)]
        );

        assert!(sections.publish_lod(key, 4.0, key.aabb_scaled(4.0)));
        assert_eq!(sections.remove_lod(key, 2.0), Some(1));
        assert_eq!(
            sections.band_stats().map(|s| (s.resident, s.ready)),
            [(1, 1), (0, 0), (1, 1), (1, 1)]
        );
    }

    #[test]
    fn insertar_o_retirar_una_clave_limpia_sus_mallas_preparadas() {
        let mut sections: TerrainSections<u32> = TerrainSections::default();
        let key = SectionKey([4, -1, 2]);
        let tag_x4 = crate::origins::lod_tag(4.0);

        // Insertar el detalle visible sustituye la malla ×4 preparada de la misma esquina.
        sections.insert_lod(key, key.aabb_scaled(4.0), 4.0, 40);
        assert!(sections.stage_lod(key, 4.0));
        sections.insert(key, 1);
        assert_eq!(sections.len(), 1);
        assert!(
            sections.get_by_tag(key, tag_x4).is_none(),
            "la malla preparada de ×4 quedó huérfana"
        );
        assert_eq!(sections.iter_lod().count(), 1);
        assert_eq!(sections.get_lod(key, 1.0), Some(&1u32));

        // Retirar la clave retira también su malla ×1 preparada.
        assert!(sections.stage_lod(key, 1.0));
        assert_eq!(sections.remove(&key), Some(1u32));
        assert!(sections.is_empty());
        assert_eq!(sections.get_lod(key, 1.0), None);

        // Y una preparada escalada sin nivel visible también se retira con `remove`.
        sections.insert_lod(key, key.aabb_scaled(2.0), 2.0, 20);
        assert!(sections.stage_lod(key, 2.0));
        assert_eq!(sections.remove(&key), Some(20u32));
        assert!(sections.is_empty());
    }
}
