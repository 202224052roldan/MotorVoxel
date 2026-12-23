//! Modelo de datos del inventario creativo (`F15`): pestañas, búsqueda en español,
//! navegación y paginación estable sobre [`all_items`].
//!
//! El catálogo precalcula y normaliza los términos de búsqueda una sola vez al crearse
//! y mantiene el vector filtrado ya asignado para evitar filtrar o reservar memoria
//! en cada frame.

use crate::inventory::{all_items, Item};

/// Número de columnas por página en la rejilla del inventario creativo.
pub const COLS: usize = 7;

/// Número máximo de objetos visibles por página (tres filas de [`COLS`]).
pub const PAGE_SIZE: usize = COLS * 3;

/// Etiquetas ordenadas de las pestañas del catálogo creativo.
pub const TABS: &[&str] = &["Todo", "Terreno", "Naturaleza", "Construcción", "Equipo"];

const TAB_ALL: usize = 0;
const TAB_TERRAIN: usize = 1;
const TAB_NATURE: usize = 2;
const TAB_BUILDING: usize = 3;
const TAB_EQUIPMENT: usize = 4;

/// Límite de caracteres Unicode admitidos en la caja de búsqueda.
const MAX_QUERY_CHARS: usize = 22;

/// Reserva inicial en bytes para `query` y `normalized_query` (22 caracteres × 4 bytes UTF-8).
const QUERY_BUFFER_CAPACITY: usize = MAX_QUERY_CHARS * 4;

/// Entrada precalculada del catálogo con su pestaña y sus términos normalizados.
#[derive(Clone, Debug, PartialEq, Eq)]
struct CatalogEntry {
    item: Item,
    tab: usize,
    terms: Vec<String>,
}

impl CatalogEntry {
    fn new(item: Item) -> Self {
        let mut terms = Vec::with_capacity(4);
        push_unique_term(&mut terms, item.display_name());
        push_unique_term(&mut terms, item.slug());
        for alias in item_aliases(item) {
            push_unique_term(&mut terms, alias);
        }
        Self {
            item,
            tab: category_of(item),
            terms,
        }
    }

    fn matches(&self, normalized_query: &str) -> bool {
        self.terms
            .iter()
            .any(|term| term.contains(normalized_query))
    }
}

/// Estado del catálogo creativo con filtrado por pestaña, búsqueda y paginación en caché.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Catalog {
    entries: Vec<CatalogEntry>,
    filtered: Vec<Item>,
    tab: usize,
    query: String,
    normalized_query: String,
    page: usize,
    focus: usize,
}

impl Default for Catalog {
    fn default() -> Self {
        let entries: Vec<CatalogEntry> = all_items().map(CatalogEntry::new).collect();
        let filtered: Vec<Item> = entries.iter().map(|entry| entry.item).collect();
        Self {
            entries,
            filtered,
            tab: TAB_ALL,
            query: String::with_capacity(QUERY_BUFFER_CAPACITY),
            normalized_query: String::with_capacity(QUERY_BUFFER_CAPACITY),
            page: 0,
            focus: 0,
        }
    }
}

impl Catalog {
    /// Índice de la pestaña activa (`0..TABS.len()`).
    pub fn tab(&self) -> usize {
        self.tab
    }

    /// Selecciona una pestaña (acotada a `0..TABS.len()`); si cambia, reinicia página y foco.
    pub fn set_tab(&mut self, index: usize) {
        let target = index.min(TABS.len() - 1);
        if target == self.tab {
            return;
        }
        self.tab = target;
        self.refilter();
    }

    /// Índice de la página activa (base cero).
    pub fn page(&self) -> usize {
        self.page
    }

    /// Número total de páginas para las coincidencias actuales (mínimo `1`).
    pub fn page_count(&self) -> usize {
        self.filtered.len().div_ceil(PAGE_SIZE).max(1)
    }

    /// Avanza o retrocede `delta` páginas acotando a `[0, page_count() - 1]`.
    pub fn turn(&mut self, delta: i32) {
        let max_page = self.page_count() - 1;
        self.page = shift_clamped(self.page, delta, max_page);
        self.clamp_focus();
    }

    /// Objetos visibles en la página actual en orden determinista.
    pub fn items(&self) -> &[Item] {
        let start = self.page * PAGE_SIZE;
        let end = (start + PAGE_SIZE).min(self.filtered.len());
        &self.filtered[start..end]
    }

    /// Total de coincidencias tras aplicar la pestaña y la búsqueda activas.
    pub fn total(&self) -> usize {
        self.filtered.len()
    }

    /// Texto literal introducido por el usuario en la búsqueda.
    pub fn query(&self) -> &str {
        &self.query
    }

    /// Añade un carácter visible (incluye espacio), filtra controles y limita a 22 caracteres.
    pub fn input(&mut self, ch: char) {
        if ch.is_control() || self.query.chars().count() >= MAX_QUERY_CHARS {
            return;
        }
        self.query.push(ch);
        self.refilter();
    }

    /// Borra el último carácter de la búsqueda y actualiza el filtro si hubo cambio.
    pub fn backspace(&mut self) {
        if self.query.pop().is_none() {
            return;
        }
        self.refilter();
    }

    /// Limpia la búsqueda manteniendo la pestaña activa y reiniciando página y foco.
    pub fn clear(&mut self) {
        if self.query.is_empty() {
            return;
        }
        self.query.clear();
        self.refilter();
    }

    /// Índice del foco relativo a la página actual (`0` si no hay resultados).
    pub fn focus(&self) -> usize {
        self.focus
    }

    /// Fija el foco dentro de la página actual acotándolo al último elemento visible.
    pub fn set_focus(&mut self, index: usize) {
        let max_focus = self.items().len().saturating_sub(1);
        self.focus = index.min(max_focus);
    }

    /// Desplaza el foco `delta` posiciones sobre el total filtrado, cruzando páginas si hace falta.
    pub fn step(&mut self, delta: i32) {
        let Some(last) = self.filtered.len().checked_sub(1) else {
            self.page = 0;
            self.focus = 0;
            return;
        };
        let current = self.page * PAGE_SIZE + self.focus;
        let next = shift_clamped(current, delta, last);
        self.page = next / PAGE_SIZE;
        self.focus = next % PAGE_SIZE;
    }

    fn clamp_focus(&mut self) {
        let max_focus = self.items().len().saturating_sub(1);
        self.focus = self.focus.min(max_focus);
    }

    fn refilter(&mut self) {
        normalize_search_into(&self.query, &mut self.normalized_query);
        self.filtered.clear();
        let needle = self.normalized_query.as_str();
        for entry in &self.entries {
            if self.tab != TAB_ALL && entry.tab != self.tab {
                continue;
            }
            if needle.is_empty() || entry.matches(needle) {
                self.filtered.push(entry.item);
            }
        }
        self.page = 0;
        self.focus = 0;
    }
}

fn shift_clamped(current: usize, delta: i32, max: usize) -> usize {
    if delta >= 0 {
        current.saturating_add(delta as usize).min(max)
    } else {
        current
            .saturating_sub(delta.unsigned_abs() as usize)
            .min(max)
    }
}

fn category_of(item: Item) -> usize {
    known_category(item).unwrap_or(TAB_TERRAIN)
}

/// Clasificación explícita de cada objeto conocido en una pestaña distinta de `"Todo"`.
fn known_category(item: Item) -> Option<usize> {
    if item.as_block().is_none() {
        return Some(TAB_EQUIPMENT);
    }
    match item.slug() {
        "piedra" | "tierra" | "hierba" | "arena" | "roca" | "grava" | "mineral_oro" | "nieve"
        | "arenisca" | "hierba_seca" | "hierba_selva" | "hierba_fria" | "hierba_pradera"
        | "tierra_roja" | "arena_roja" | "roca_roja" | "estrato_oxido" | "estrato_hueso"
        | "hielo" | "caliza" | "cristal" | "arcilla" => Some(TAB_TERRAIN),
        "tronco" | "hojas" | "tronco_abedul" | "tronco_pino" | "tronco_selva" | "tronco_acacia"
        | "tronco_palmera" | "tronco_muerto" | "hojas_abedul" | "hojas_pino" | "hojas_selva"
        | "hojas_acacia" | "hojas_palmera" | "hojas_pantano" | "cactus" => Some(TAB_NATURE),
        "tablones" | "ladrillo" | "vidrio" => Some(TAB_BUILDING),
        "antorcha" | "cincel" => Some(TAB_EQUIPMENT),
        _ => None,
    }
}

/// Alias adicionales (español e inglés) alineados con `inventory.rs` para cada objeto.
fn item_aliases(item: Item) -> &'static [&'static str] {
    match item.slug() {
        "piedra" => &["stone"],
        "tierra" => &["dirt"],
        "hierba" => &["cesped", "pasto", "grass"],
        "arena" => &["sand"],
        "tronco" => &["madera", "wood", "log"],
        "hojas" => &["leaves", "follaje"],
        "tablones" => &["madera", "planks", "tablon", "tabla"],
        "roca" => &["rock"],
        "grava" => &["gravel"],
        "ladrillo" => &["brick", "ladrillos"],
        "vidrio" => &["glass"],
        "mineral_oro" => &["oro", "gold_ore", "gold"],
        "nieve" => &["snow"],
        "arenisca" => &["sandstone"],
        "hierba_seca" => &["cesped seco", "pasto seco", "sabana", "estepa", "grass_dry"],
        "hierba_selva" => &["cesped selva", "pasto selva", "jungla", "grass_jungle"],
        "hierba_fria" => &["cesped frio", "pasto frio", "taiga", "tundra", "grass_cold"],
        "hierba_pradera" => &["cesped pradera", "pasto pradera", "grass_meadow"],
        "tierra_roja" => &["dirt_red", "badlands"],
        "arena_roja" => &["sand_red"],
        "roca_roja" => &["rock_red", "canon"],
        "estrato_oxido" => &["strata_rust", "mesa"],
        "estrato_hueso" => &["strata_pale", "mesa"],
        "hielo" => &["ice"],
        "tronco_abedul" => &["madera abedul", "wood_birch", "birch"],
        "tronco_pino" => &["madera pino", "abeto", "wood_pine", "pine"],
        "tronco_selva" => &["madera selva", "jungla", "wood_jungle", "jungle"],
        "tronco_acacia" => &["madera acacia", "wood_acacia", "acacia"],
        "tronco_palmera" => &["madera palmera", "palma", "wood_palm", "palm"],
        "tronco_muerto" => &["madera muerta", "wood_dead", "dead"],
        "hojas_abedul" => &["follaje abedul", "leaves_birch", "birch"],
        "hojas_pino" => &["follaje pino", "abeto", "leaves_pine", "pine"],
        "hojas_selva" => &["follaje selva", "jungla", "leaves_jungle", "jungle"],
        "hojas_acacia" => &["follaje acacia", "leaves_acacia", "acacia"],
        "hojas_palmera" => &["follaje palmera", "palma", "leaves_palm", "palm"],
        "hojas_pantano" => &["follaje pantano", "leaves_swamp", "swamp"],
        "cactus" => &["cacto"],
        "caliza" => &["limestone"],
        "cristal" => &["crystal"],
        "arcilla" => &["clay", "barro"],
        "antorcha" => &["torch", "luz"],
        "cincel" => &["chisel", "herramienta"],
        _ => &[],
    }
}

fn push_unique_term(terms: &mut Vec<String>, raw: &str) {
    let mut normalized = String::with_capacity(raw.len());
    normalize_search_into(raw, &mut normalized);
    if !normalized.is_empty() && !terms.iter().any(|existing| existing == &normalized) {
        terms.push(normalized);
    }
}

/// Normaliza un texto a minúsculas sin tildes, diéresis, marcas combinables ni separadores repetidos.
fn normalize_search_into(raw: &str, out: &mut String) {
    out.clear();
    let mut pending_sep = false;
    for ch in raw.chars() {
        for lower in ch.to_lowercase() {
            if is_combining_mark(lower) {
                continue;
            }
            if is_separator(lower) {
                pending_sep = !out.is_empty();
                continue;
            }
            if pending_sep {
                out.push(' ');
                pending_sep = false;
            }
            out.push(fold_spanish_char(lower));
        }
    }
}

fn is_separator(ch: char) -> bool {
    ch.is_whitespace() || matches!(ch, '_' | '-' | '/' | '.')
}

fn is_combining_mark(ch: char) -> bool {
    matches!(ch, '\u{0300}'..='\u{036f}')
}

const fn fold_spanish_char(ch: char) -> char {
    match ch {
        'á' | 'à' | 'ä' | 'â' | 'ã' => 'a',
        'é' | 'è' | 'ë' | 'ê' => 'e',
        'í' | 'ì' | 'ï' | 'î' => 'i',
        'ó' | 'ò' | 'ö' | 'ô' | 'õ' => 'o',
        'ú' | 'ù' | 'ü' | 'û' => 'u',
        'ñ' => 'n',
        'ç' => 'c',
        _ => ch,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn type_query(catalog: &mut Catalog, text: &str) {
        for ch in text.chars() {
            catalog.input(ch);
        }
    }

    fn collect_all_pages(catalog: &mut Catalog) -> Vec<Item> {
        let mut collected = Vec::with_capacity(catalog.total());
        catalog.turn(i32::MIN);
        for page in 0..catalog.page_count() {
            assert_eq!(catalog.page(), page, "página esperada {page}");
            collected.extend_from_slice(catalog.items());
            if page + 1 < catalog.page_count() {
                catalog.turn(1);
            }
        }
        collected
    }

    fn slugs(catalog: &Catalog) -> Vec<&'static str> {
        catalog.items().iter().map(|item| item.slug()).collect()
    }

    #[test]
    fn all_items_complete_and_unique() {
        assert_eq!(
            TABS,
            &["Todo", "Terreno", "Naturaleza", "Construcción", "Equipo"]
        );
        assert_eq!(COLS, 7);
        assert_eq!(PAGE_SIZE, 21);

        let expected: Vec<Item> = all_items().collect();
        let mut catalog = Catalog::default();
        assert_eq!(catalog.tab(), TAB_ALL);
        assert_eq!(catalog.page(), 0);
        assert_eq!(catalog.focus(), 0);
        assert_eq!(catalog.query(), "");
        assert_eq!(catalog.total(), expected.len());
        assert_eq!(catalog.page_count(), expected.len().div_ceil(PAGE_SIZE));

        let actual = collect_all_pages(&mut catalog);
        assert_eq!(
            actual, expected,
            "la pestaña Todo debe listar todos los objetos en el orden de all_items"
        );
        for (idx, item) in actual.iter().enumerate() {
            assert!(
                !actual[..idx].contains(item),
                "objeto duplicado en catálogo: {}",
                item.slug()
            );
        }
    }

    #[test]
    fn classification_partitions_catalog() {
        let expected: Vec<Item> = all_items().collect();
        for item in &expected {
            assert!(
                known_category(*item).is_some(),
                "falta clasificar el objeto {} en known_category",
                item.slug()
            );
        }

        let mut catalog = Catalog::default();
        let mut seen = Vec::with_capacity(expected.len());
        for (tab, label) in TABS.iter().enumerate().skip(1) {
            catalog.set_tab(tab);
            let tab_items = collect_all_pages(&mut catalog);
            assert!(
                !tab_items.is_empty(),
                "la pestaña {label} no debe quedar vacía"
            );
            for item in tab_items {
                assert!(
                    !seen.contains(&item),
                    "el objeto {} aparece en más de una pestaña",
                    item.slug()
                );
                seen.push(item);
            }
        }
        assert_eq!(
            seen.len(),
            expected.len(),
            "la unión de pestañas debe cubrir todo el catálogo"
        );
        for item in &expected {
            assert!(seen.contains(item), "falta {} en pestañas", item.slug());
        }

        catalog.set_tab(TAB_TERRAIN);
        let terrain = collect_all_pages(&mut catalog);
        assert!(terrain.iter().any(|item| item.slug() == "piedra"));
        assert!(terrain.iter().any(|item| item.slug() == "hierba"));
        assert!(terrain.iter().any(|item| item.slug() == "cristal"));

        catalog.set_tab(TAB_NATURE);
        let nature = collect_all_pages(&mut catalog);
        assert!(nature.iter().any(|item| item.slug() == "tronco"));
        assert!(nature.iter().any(|item| item.slug() == "hojas_abedul"));
        assert!(nature.iter().any(|item| item.slug() == "cactus"));

        catalog.set_tab(TAB_BUILDING);
        let building = collect_all_pages(&mut catalog);
        assert!(building.iter().any(|item| item.slug() == "tablones"));
        assert!(building.iter().any(|item| item.slug() == "ladrillo"));
        assert!(building.iter().any(|item| item.slug() == "vidrio"));

        catalog.set_tab(TAB_EQUIPMENT);
        let equipment = collect_all_pages(&mut catalog);
        assert!(equipment.iter().any(|item| item.slug() == "antorcha"));
        assert!(equipment.iter().any(|item| item.slug() == "cincel"));
    }

    #[test]
    fn search_ignores_accents_separators_and_case() {
        let mut catalog = Catalog::default();

        for query in [
            "HIERBA FRÍA",
            "hierba fria",
            "hierba_fria",
            "hierba-fria",
            "  hierba   fria  ",
            "hierba fri\u{0301}a",
            "hierba/fría",
        ] {
            catalog.clear();
            type_query(&mut catalog, query);
            assert_eq!(catalog.query(), query, "query debe conservar texto literal");
            assert_eq!(
                slugs(&catalog),
                vec!["hierba_fria"],
                "falló la búsqueda normalizada para {query:?}"
            );
        }

        for query in [
            "ESTRATO ÓXIDO",
            "estrato-oxido",
            "estrato_oxido",
            "estrato oxido",
        ] {
            catalog.clear();
            type_query(&mut catalog, query);
            assert_eq!(slugs(&catalog), vec!["estrato_oxido"], "consulta {query:?}");
        }

        for query in ["cañón", "canon", "CAÑÓN"] {
            catalog.clear();
            type_query(&mut catalog, query);
            assert_eq!(slugs(&catalog), vec!["roca_roja"], "consulta {query:?}");
        }

        for query in [
            "mineral de oro",
            "mineral oro",
            "mineral_oro",
            "mineral-oro",
        ] {
            catalog.clear();
            type_query(&mut catalog, query);
            assert_eq!(slugs(&catalog), vec!["mineral_oro"], "consulta {query:?}");
        }

        catalog.clear();
        type_query(&mut catalog, "   ---___  ");
        assert_eq!(
            catalog.total(),
            all_items().count(),
            "una consulta compuesta solo por separadores debe devolver toda la pestaña"
        );
    }

    #[test]
    fn search_matches_aliases_and_respects_tab() {
        let mut catalog = Catalog::default();

        for (query, expected_slug) in [
            ("cesped", "hierba"),
            ("oro", "mineral_oro"),
            ("glass", "vidrio"),
            ("brick", "ladrillo"),
            ("chisel", "cincel"),
            ("torch", "antorcha"),
            ("barro", "arcilla"),
            ("madera", "tronco"),
            ("madera", "tablones"),
            ("leaves", "hojas_pantano"),
        ] {
            catalog.clear();
            type_query(&mut catalog, query);
            assert!(
                slugs(&catalog).contains(&expected_slug),
                "la búsqueda {query:?} debe encontrar {expected_slug}"
            );
        }

        catalog.clear();
        catalog.set_tab(TAB_BUILDING);
        type_query(&mut catalog, "madera");
        assert_eq!(slugs(&catalog), vec!["tablones"]);

        catalog.set_tab(TAB_EQUIPMENT);
        catalog.clear();
        type_query(&mut catalog, "oro");
        assert_eq!(catalog.total(), 0);

        catalog.set_tab(TAB_ALL);
        catalog.clear();
        type_query(&mut catalog, "tronco mad");
        assert_eq!(
            catalog.total(),
            0,
            "no debe coincidir cruzando términos distintos"
        );

        catalog.clear();
        type_query(&mut catalog, "a e");
        assert!(!slugs(&catalog).contains(&"arena"));
    }

    #[test]
    fn pagination_and_turn_clamp() {
        let mut catalog = Catalog::default();
        let expected_pages = catalog.total().div_ceil(PAGE_SIZE);
        assert_eq!(catalog.page_count(), expected_pages);
        assert_eq!(catalog.items().len(), PAGE_SIZE);

        catalog.turn(-1);
        assert_eq!(catalog.page(), 0);

        catalog.turn(100);
        assert_eq!(catalog.page(), expected_pages - 1);

        catalog.turn(i32::MIN);
        assert_eq!(catalog.page(), 0);

        catalog.turn(i32::MAX);
        assert_eq!(catalog.page(), expected_pages - 1);

        // Terreno tiene 22 bloques: página 0 con 21 y página 1 con 1.
        catalog.set_tab(TAB_TERRAIN);
        assert_eq!(catalog.total(), 22);
        assert_eq!(catalog.page_count(), 2);
        catalog.set_focus(18);
        assert_eq!(catalog.focus(), 18);
        catalog.turn(1);
        assert_eq!(catalog.page(), 1);
        assert_eq!(catalog.items().len(), 1);
        assert_eq!(
            catalog.focus(),
            0,
            "el foco debe acotarse al cambiar a una página más corta"
        );
    }

    #[test]
    fn step_crosses_pages_and_clamps() {
        let mut catalog = Catalog::default();
        catalog.set_tab(TAB_TERRAIN);
        assert_eq!(catalog.total(), 22);

        catalog.set_focus(PAGE_SIZE - 1);
        catalog.step(1);
        assert_eq!((catalog.page(), catalog.focus()), (1, 0));

        catalog.step(-1);
        assert_eq!((catalog.page(), catalog.focus()), (0, PAGE_SIZE - 1));

        catalog.set_focus(14);
        catalog.step(COLS as i32);
        assert_eq!((catalog.page(), catalog.focus()), (1, 0));

        catalog.step(-(COLS as i32));
        assert_eq!((catalog.page(), catalog.focus()), (0, 14));

        catalog.set_focus(15);
        catalog.step(COLS as i32);
        assert_eq!(
            (catalog.page(), catalog.focus()),
            (1, 0),
            "al bajar más allá del final debe acotar al último objeto"
        );

        catalog.step(i32::MAX);
        assert_eq!((catalog.page(), catalog.focus()), (1, 0));

        catalog.step(i32::MIN);
        assert_eq!((catalog.page(), catalog.focus()), (0, 0));
    }

    #[test]
    fn filter_changes_reset_page_and_focus() {
        let mut catalog = Catalog::default();
        catalog.turn(1);
        catalog.set_focus(6);

        // Misma pestaña: no cambia el filtro.
        catalog.set_tab(TAB_ALL);
        assert_eq!((catalog.page(), catalog.focus()), (1, 6));

        // Retroceso y limpieza sobre búsqueda vacía: no cambian el filtro.
        catalog.backspace();
        catalog.clear();
        assert_eq!((catalog.page(), catalog.focus()), (1, 6));

        // Cambiar de pestaña reinicia página y foco.
        catalog.set_tab(TAB_TERRAIN);
        assert_eq!((catalog.page(), catalog.focus()), (0, 0));

        // Índice fuera de rango se acota a la última pestaña.
        catalog.turn(1);
        catalog.set_focus(0);
        catalog.set_tab(99);
        assert_eq!(catalog.tab(), TABS.len() - 1);
        assert_eq!((catalog.page(), catalog.focus()), (0, 0));

        // Escribir, borrar y limpiar reinician página y foco manteniendo la pestaña.
        catalog.set_tab(TAB_ALL);
        catalog.turn(1);
        catalog.set_focus(4);
        catalog.input('h');
        assert_eq!((catalog.page(), catalog.focus()), (0, 0));

        catalog.set_focus(3);
        catalog.backspace();
        assert_eq!((catalog.page(), catalog.focus()), (0, 0));

        catalog.set_tab(TAB_TERRAIN);
        catalog.input('p');
        catalog.clear();
        assert_eq!(catalog.tab(), TAB_TERRAIN);
        assert_eq!(catalog.query(), "");
        assert_eq!((catalog.page(), catalog.focus()), (0, 0));
    }

    #[test]
    fn input_filters_controls_allows_space_and_caps_at_22_chars() {
        let mut catalog = Catalog::default();
        catalog.turn(1);
        catalog.set_focus(5);

        for control in ['\0', '\t', '\n', '\r', '\x08', '\x1b', '\x7f', '\u{0085}'] {
            catalog.input(control);
            assert_eq!(catalog.query(), "", "debe ignorar control {control:?}");
            assert_eq!((catalog.page(), catalog.focus()), (1, 5));
        }

        let allowed = "áéíóú ñáéíóú ñáéíóú 12";
        assert_eq!(allowed.chars().count(), MAX_QUERY_CHARS);
        type_query(&mut catalog, allowed);
        catalog.input('X');
        assert_eq!(catalog.query(), allowed);
        assert_eq!(catalog.query().chars().count(), MAX_QUERY_CHARS);

        catalog.backspace();
        catalog.input('Z');
        assert_eq!(catalog.query().chars().count(), MAX_QUERY_CHARS);
        assert!(catalog.query().ends_with('Z'));
    }

    #[test]
    fn empty_results_edges() {
        let mut catalog = Catalog::default();
        type_query(&mut catalog, "zzzz");

        assert_eq!(catalog.total(), 0);
        assert_eq!(catalog.page_count(), 1);
        assert_eq!(catalog.page(), 0);
        assert_eq!(catalog.focus(), 0);
        assert!(catalog.items().is_empty());

        catalog.turn(1);
        catalog.turn(-1);
        catalog.set_focus(10);
        catalog.step(1);
        catalog.step(-1);
        catalog.step(COLS as i32);
        catalog.step(-(COLS as i32));
        catalog.step(i32::MAX);
        catalog.step(i32::MIN);

        assert_eq!(catalog.page(), 0);
        assert_eq!(catalog.focus(), 0);
        assert!(catalog.items().is_empty());
    }

    #[test]
    fn reads_and_refilters_reuse_buffers() {
        let mut catalog = Catalog::default();
        let filtered_cap = catalog.filtered.capacity();
        let query_cap = catalog.query.capacity();
        let norm_cap = catalog.normalized_query.capacity();

        let ptr = catalog.items().as_ptr();
        let first_len = catalog.items().len();
        assert_eq!(catalog.items().as_ptr(), ptr);
        assert_eq!(catalog.items().len(), first_len);
        assert_eq!(catalog.total(), all_items().count());

        for tab in 0..TABS.len() {
            catalog.set_tab(tab);
        }
        type_query(&mut catalog, "hierba de selva roja!!");
        catalog.clear();

        assert_eq!(catalog.filtered.capacity(), filtered_cap);
        assert_eq!(catalog.query.capacity(), query_cap);
        assert_eq!(catalog.normalized_query.capacity(), norm_cap);
    }
}
