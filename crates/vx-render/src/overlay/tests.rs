use super::*;

/// Texel del atlas en `(x, y)` relativo a la celda `cell`.
fn texel(atlas: &[u8], cell: u32, x: u32, y: u32) -> u8 {
    let (cx, cy) = cell_origin(cell);
    atlas[((cy + y) * ATLAS_WIDTH + cx + x) as usize]
}

#[test]
fn el_atlas_tiene_el_tamano_y_las_celdas_esperadas() {
    let atlas = font_atlas();
    assert_eq!(atlas.len(), (ATLAS_WIDTH * ATLAS_HEIGHT) as usize);
    // El espacio está vacío y la celda lisa, llena.
    let space = glyph_cell(' ');
    assert!((0..8).all(|y| (0..8).all(|x| texel(&atlas, space, x, y) == 0)));
    assert!((0..8).all(|y| (0..8).all(|x| texel(&atlas, SOLID, x, y) == 255)));
    // Letras, tildes y eñe tienen algún texel encendido.
    for c in ['A', 'z', '0', ':', 'á', 'ñ', 'Ñ', '¿', '¡', 'ü'] {
        let cell = glyph_cell(c);
        let lit = (0..8)
            .flat_map(|y| (0..8).map(move |x| (x, y)))
            .filter(|&(x, y)| texel(&atlas, cell, x, y) == 255)
            .count();
        assert!(lit > 4, "{c:?} tiene {lit} texels");
    }
}

#[test]
fn el_bit_cero_de_font8x8_es_la_columna_izquierda() {
    // La `L` tiene el trazo vertical a la izquierda: su columna izquierda pesa más que la
    // derecha. Comprueba el orden de bits de font8x8.
    let atlas = font_atlas();
    let cell = glyph_cell('L');
    let column = |x| (0..8).filter(|&y| texel(&atlas, cell, x, y) == 255).count();
    let left = (0..4).map(column).sum::<usize>();
    let right = (4..8).map(column).sum::<usize>();
    assert!(left > right, "L: izquierda {left}, derecha {right}");
}

#[test]
fn los_caracteres_sin_glifo_salen_como_interrogacion() {
    assert_eq!(glyph_cell('€'), glyph_cell('?'));
    assert_eq!(glyph_cell('\n'), glyph_cell('?'));
    assert_eq!(glyph_cell('\u{9F}'), glyph_cell('?'));
    assert!(glyph_cell('ÿ') < GLYPHS);
}

#[test]
fn un_rectangulo_son_dos_triangulos_sobre_la_celda_lisa() {
    let mut overlay = Overlay::new();
    overlay.rect(10.0, 20.0, 30.0, 40.0, [1, 2, 3, 255]);
    let v = overlay.vertices();
    assert_eq!(v.len(), 6);
    let xs: Vec<f32> = v.iter().map(|v| v.pos[0]).collect();
    let ys: Vec<f32> = v.iter().map(|v| v.pos[1]).collect();
    assert_eq!(xs.iter().cloned().fold(f32::MAX, f32::min), 10.0);
    assert_eq!(xs.iter().cloned().fold(f32::MIN, f32::max), 40.0);
    assert_eq!(ys.iter().cloned().fold(f32::MAX, f32::min), 20.0);
    assert_eq!(ys.iter().cloned().fold(f32::MIN, f32::max), 60.0);
    let (sx, sy) = cell_origin(SOLID);
    assert!(v.iter().all(|v| v.uv == [sx as f32 + 4.0, sy as f32 + 4.0]));
    assert!(v.iter().all(|v| v.color == [1, 2, 3, 255]));
}

#[test]
fn los_rectangulos_vacios_o_transparentes_no_generan_nada() {
    let mut overlay = Overlay::new();
    overlay.rect(0.0, 0.0, 0.0, 10.0, [255; 4]);
    overlay.rect(0.0, 0.0, 10.0, -1.0, [255; 4]);
    overlay.rect(0.0, 0.0, f32::NAN, 10.0, [255; 4]);
    overlay.rect(0.0, 0.0, 10.0, 10.0, [255, 255, 255, 0]);
    assert!(overlay.is_empty());
}

#[test]
fn el_texto_avanza_por_glifo_y_salta_los_espacios() {
    let mut overlay = Overlay::new();
    let width = overlay.text(5.0, 7.0, 2, [255; 4], "a b");
    assert_eq!(width, 48.0);
    assert_eq!(width, Overlay::text_width("a b", 2));
    // Dos glifos dibujados (el espacio no).
    assert_eq!(overlay.vertices().len(), 12);
    let first = &overlay.vertices()[..6];
    let max_x = first.iter().map(|v| v.pos[0]).fold(f32::MIN, f32::max);
    assert_eq!(max_x, 21.0);
    let second_min = overlay.vertices()[6..]
        .iter()
        .map(|v| v.pos[0])
        .fold(f32::MAX, f32::min);
    assert_eq!(second_min, 37.0, "la b empieza tras dos celdas de 16 px");
    // Las coordenadas de atlas cubren la celda entera del glifo.
    let (gx, gy) = cell_origin(glyph_cell('a'));
    let us: Vec<f32> = first.iter().map(|v| v.uv[0]).collect();
    let vs: Vec<f32> = first.iter().map(|v| v.uv[1]).collect();
    assert!(us.contains(&(gx as f32)) && us.contains(&(gx as f32 + 8.0)));
    assert!(vs.contains(&(gy as f32)) && vs.contains(&(gy as f32 + 8.0)));
}

#[test]
fn la_sombra_va_debajo_y_desplazada() {
    let mut overlay = Overlay::new();
    overlay.text_shadowed(0.0, 0.0, 2, [200, 100, 50, 255], "x");
    let v = overlay.vertices();
    assert_eq!(v.len(), 12);
    assert_eq!(v[0].color, [0, 0, 0, 255]);
    assert_eq!(v[6].color, [200, 100, 50, 255]);
    let min_x = |s: &[OverlayVertex]| s.iter().map(|v| v.pos[0]).fold(f32::MAX, f32::min);
    assert_eq!(min_x(&v[..6]), 2.0);
    assert_eq!(min_x(&v[6..]), 0.0);
}

#[test]
fn clear_vacia_y_el_vertice_ocupa_20_bytes() {
    let mut overlay = Overlay::new();
    overlay.text(0.0, 0.0, 1, [255; 4], "hola");
    assert!(!overlay.is_empty());
    overlay.clear();
    assert!(overlay.is_empty());
    assert_eq!(size_of::<OverlayVertex>(), 20);
}
