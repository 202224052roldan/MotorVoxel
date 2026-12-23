//! Caché del guardado por columna; comparte la aplicación del delta con el banco.

use crate::save::WaterSection;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Index;

#[derive(Default)]
pub struct WaterSaveCache {
    columns: BTreeMap<[i32; 2], BTreeMap<i32, WaterSection>>,
}

impl WaterSaveCache {
    pub fn get(&self, key: &[i32; 3]) -> Option<&WaterSection> {
        self.columns.get(&[key[0], key[2]])?.get(&key[1])
    }

    pub fn contains_key(&self, key: &[i32; 3]) -> bool {
        self.get(key).is_some()
    }

    pub fn insert(&mut self, key: [i32; 3], section: WaterSection) -> Option<WaterSection> {
        if section.is_empty() {
            return self.remove(&key);
        }
        self.columns
            .entry([key[0], key[2]])
            .or_default()
            .insert(key[1], section)
    }

    fn remove(&mut self, key: &[i32; 3]) -> Option<WaterSection> {
        let col = [key[0], key[2]];
        let sections = self.columns.get_mut(&col)?;
        let removed = sections.remove(&key[1]);
        if sections.is_empty() {
            self.columns.remove(&col);
        }
        removed
    }

    /// El coste de obtener una columna no depende del agua de las demás.
    pub fn column(&self, col: [i32; 2]) -> Option<&BTreeMap<i32, WaterSection>> {
        self.columns.get(&col)
    }

    /// Aplica altas y bajas sin copiar el resto de la partida. Solo devuelve diferencias reales.
    pub fn apply_delta(
        &mut self,
        delta: impl IntoIterator<Item = ([i32; 3], WaterSection)>,
    ) -> BTreeSet<[i32; 2]> {
        let mut changed = BTreeSet::new();
        for (key, section) in delta {
            if section.is_empty() {
                if self.remove(&key).is_some() {
                    changed.insert([key[0], key[2]]);
                }
            } else if self.get(&key) != Some(&section) {
                self.insert(key, section);
                changed.insert([key[0], key[2]]);
            }
        }
        changed
    }

    /// Recorrido canónico para diagnóstico y contraste con la referencia completa.
    pub fn sections(&self) -> impl Iterator<Item = ([i32; 3], &WaterSection)> {
        self.columns.iter().flat_map(|(col, sections)| {
            sections
                .iter()
                .map(move |(&sy, section)| ([col[0], sy, col[1]], section))
        })
    }
}

impl Index<&[i32; 3]> for WaterSaveCache {
    type Output = WaterSection;
    fn index(&self, key: &[i32; 3]) -> &Self::Output {
        // Index mantiene el contrato habitual de mapas; el código de producción usa get.
        self.get(key).expect("sección presente en la caché")
    }
}
