//! Pruebas de los ríos en el LOD volumétrico `×2`/`×4` (PR 4 del plan de ríos).
//!
//! Sin GPU. Usan una capa de hidrografía de prueba (`ZRiver`: un cauce recto a lo largo de Z con
//! talud y caballón, anchura configurable) y el sustituto [`ChannelStub`] (meandro de 7 bloques).

use super::*;
use crate::gen::hydro::{axis_x, ChannelStub, HydroId, HydroLayer, RiverSample};
use crate::gen::{surface_height, WorldKind};
use crate::{is_opaque, BlockId, ICE};

const SEED: u32 = 20_261_027;
const KIND: WorldKind = WorldKind::VerticalBiomes;

/// Cauce recto a lo largo de Z: columnas `x0..=x1`, lámina a la altura del terreno del eje menos
/// un bloque, fondo 3 bloques más abajo, talud de 6 columnas y caballón en la primera.
struct ZRiver {
    x0: i32,
    x1: i32,
}

impl ZRiver {
    fn water(&self, z: i32) -> i32 {
        surface_height(KIND, self.x0, z, SEED) - 1
    }
    fn outside(&self, x: i32) -> i32 {
        if x < self.x0 {
            self.x0 - x
        } else {
            x - self.x1
        }
    }
}

impl HydroLayer for ZRiver {
    fn id(&self) -> HydroId {
        HydroId::new(200)
    }
    fn river_at(&self, x: i32, z: i32) -> Option<RiverSample> {
        if x < self.x0 || x > self.x1 {
            return None;
        }
        let water = self.water(z);
        Some(RiverSample {
            bed: water - 3,
            water,
            river: 7,
            flow: 2,
        })
    }
    fn bank_at(&self, x: i32, z: i32) -> Option<i32> {
        let d = self.outside(x);
        (1..=6).contains(&d).then(|| self.water(z) + 2 * d)
    }
    fn levee_at(&self, x: i32, z: i32) -> Option<i32> {
        (self.outside(x) == 1).then(|| self.water(z))
    }
}

fn is_wet(block: BlockId) -> bool {
    matches!(material_id(block), WATER | ICE)
}

/// Columna macro completa (todas las bandas verticales) con acceso por índice de celda global.
struct Stack {
    sections: Vec<MacroSection>,
    first_my: i32,
}

impl Stack {
    fn build(
        kind: WorldKind,
        mx: i32,
        mz: i32,
        level: MacroLevel,
        hydro: Option<&dyn HydroLayer>,
    ) -> Self {
        let sections =
            generate_macro_column_with(kind, mx, mz, level, SEED, hydro).expect("biomas");
        Self {
            sections,
            first_my: *level.vertical_my_range().start(),
        }
    }

    /// Celda `(lx, gy, lz)` con `gy` = índice vertical global de celda (`my * 32 + ly`).
    fn cell(&self, lx: usize, gy: i32, lz: usize) -> BlockId {
        let my = gy.div_euclid(SEC as i32);
        let i = (my - self.first_my) as usize;
        match self.sections.get(i) {
            Some(s) => s.get(lx, gy.rem_euclid(SEC as i32) as usize, lz),
            None => AIR,
        }
    }

    fn gy_range(&self) -> std::ops::Range<i32> {
        let lo = self.first_my * SEC as i32;
        lo..lo + self.sections.len() as i32 * SEC as i32
    }

    /// Celdas de agua de la columna `(lx, lz)`: `(más baja, más alta)` o `None`.
    fn water_span(&self, lx: usize, lz: usize) -> Option<(i32, i32)> {
        let mut span: Option<(i32, i32)> = None;
        for gy in self.gy_range() {
            if is_wet(self.cell(lx, gy, lz)) {
                span = Some(span.map_or((gy, gy), |(lo, _)| (lo, gy)));
            }
        }
        span
    }
}

/// Rango de celdas `lx` (de `0..32`) que cubren las columnas de mundo `x0..=x1` con 1 de margen.
fn window(level: MacroLevel, mx: i32, x0: i32, x1: i32) -> std::ops::RangeInclusive<usize> {
    let step = level.step_i32();
    let ox = mx * level.world_span();
    let lo = ((x0 - ox).div_euclid(step) - 1).clamp(0, SEC as i32 - 1);
    let hi = ((x1 - ox).div_euclid(step) + 1).clamp(0, SEC as i32 - 1);
    lo as usize..=hi as usize
}

/// Macro-columna de prueba tierra adentro (terreno a ~415-440, sin lagos) para cada nivel:
/// cubre `x ∈ -128..0`, `z ∈ 384..512` (×4: `(-1, 3)`; ×2: `(-1..-2, 6..8)` se reduce a `(-1, 6)`).
fn test_column(level: MacroLevel) -> (i32, i32) {
    match level {
        MacroLevel::Step2 => (10, 10),
        // Relieve v2 / Biomas v2 (ADR-011): columna tierra adentro (x, z ∈ 640..768, sin mar ni lagos).
        MacroLevel::Step4 => (5, 5),
    }
}

/// Comprueba un cauce de `rel0..=rel1` columnas desde el origen X de la macro-columna de prueba.
fn check_corridor(level: MacroLevel, rel0: i32, rel1: i32) {
    let (mx, mz) = test_column(level);
    let ox = mx * level.world_span();
    let (x0, x1) = (ox + rel0, ox + rel1);
    let river = ZRiver { x0, x1 };
    let win = window(level, mx, x0, x1);
    let dry = Stack::build(KIND, mx, mz, level, None);
    let wet = Stack::build(KIND, mx, mz, level, Some(&river));
    for lz in 0..SEC {
        assert!(
            win.clone().all(|lx| dry.water_span(lx, lz).is_none()),
            "precondición: sin río no debe haber agua en la ventana ({level:?}, lz={lz})"
        );
        // Franja continua: cada fila de celdas a lo largo del río tiene agua en la ventana.
        let wet_cells: Vec<usize> = win
            .clone()
            .filter(|&lx| wet.water_span(lx, lz).is_some())
            .collect();
        assert!(
            !wet_cells.is_empty(),
            "hueco en el río {level:?} x={x0}..={x1} en lz={lz}"
        );
        for &lx in &wet_cells {
            let (lo, hi) = wet.water_span(lx, lz).expect("agua");
            // Sin cuevas ni arcos bajo el agua: el fondo es sólido.
            assert!(
                is_opaque(wet.cell(lx, lo - 1, lz)),
                "agua sobre un hueco ({level:?}, lx={lx}, lz={lz}, gy={lo})"
            );
            // El agua no queda tapada por sólido: encima de la lámina solo hay aire.
            assert_eq!(
                wet.cell(lx, hi + 1, lz),
                AIR,
                "lámina tapada ({level:?}, lx={lx}, lz={lz}, gy={hi})"
            );
        }
    }
}

#[test]
fn el_cauce_es_una_franja_continua_en_x2() {
    // 5 bloques de ancho (el `hw = 2` más frecuente de la red real) y 3 bloques (peor caso).
    check_corridor(MacroLevel::Step2, 14, 18);
    check_corridor(MacroLevel::Step2, 15, 17);
}

#[test]
fn el_cauce_es_una_franja_continua_en_x4() {
    check_corridor(MacroLevel::Step4, 14, 18);
    // Columnas 3..=5: ningún centro de celda (x ≡ 2 mod 4) cae dentro; solo los subcentros lo ven.
    check_corridor(MacroLevel::Step4, 3, 5);
    check_corridor(MacroLevel::Step4, 11, 13);
    check_corridor(MacroLevel::Step4, 100, 104);
}

#[test]
fn el_rio_de_meandro_se_ve_en_x2_y_x4_y_es_determinista() {
    let stub = ChannelStub::new(SEED);
    for level in [MacroLevel::Step2, MacroLevel::Step4] {
        let span = level.world_span();
        // Macro-columna que contiene el eje a mitad de su recorrido en Z (el stub meandra en X).
        let mz = test_column(level).1;
        let mx = axis_x(mz * span + span / 2).div_euclid(span);
        let a = Stack::build(KIND, mx, mz, level, Some(&stub));
        let b = Stack::build(KIND, mx, mz, level, Some(&stub));
        let mut wet_rows = 0;
        for lz in 0..SEC {
            let mut any = false;
            for lx in 0..SEC {
                assert_eq!(a.water_span(lx, lz), b.water_span(lx, lz), "determinismo");
                any |= a.water_span(lx, lz).is_some();
            }
            wet_rows += usize::from(any);
        }
        assert!(
            wet_rows >= SEC - 2,
            "el meandro debe cruzar la macro-columna ({level:?}): {wet_rows}/32 filas"
        );
        for (sa, sb) in a.sections.iter().zip(&b.sections) {
            assert_eq!(sa.content_hash(), sb.content_hash());
        }
    }
}

#[test]
fn el_rio_cambia_la_macro_seccion() {
    for level in [MacroLevel::Step2, MacroLevel::Step4] {
        let (mx, mz) = test_column(level);
        let x0 = mx * level.world_span() + 14;
        let river = ZRiver { x0, x1: x0 + 4 };
        let a = Stack::build(KIND, mx, mz, level, None);
        let b = Stack::build(KIND, mx, mz, level, Some(&river));
        let differs = a
            .sections
            .iter()
            .zip(&b.sections)
            .any(|(x, y)| x.content_hash() != y.content_hash());
        assert!(differs, "el río no cambia nada en {level:?}");
    }
}

/// Hash de las 12 combinaciones (mundo, semilla, nivel) sobre 3 macro-columnas, calculado con el
/// código **anterior** a este cambio (`MacroColumnPlan::build` sin capa).
const GOLDEN: [(WorldKind, u32, MacroLevel, u64); 12] = [
    (
        WorldKind::VerticalBiomes,
        20_261_027,
        MacroLevel::Step2,
        0x3f4b_69d3_342a_787b,
    ),
    (
        WorldKind::VerticalBiomes,
        20_261_027,
        MacroLevel::Step4,
        0x2b45_fdac_1631_a245,
    ),
    (
        WorldKind::VerticalBiomes,
        1,
        MacroLevel::Step2,
        0x925b_a664_0a1d_134a,
    ),
    (
        WorldKind::VerticalBiomes,
        1,
        MacroLevel::Step4,
        0x6776_c29f_e089_767c,
    ),
    (
        WorldKind::VerticalBiomes,
        424_242,
        MacroLevel::Step2,
        0x28a2_482f_337b_101d,
    ),
    (
        WorldKind::VerticalBiomes,
        424_242,
        MacroLevel::Step4,
        0x0637_4619_18d2_0034,
    ),
    (
        WorldKind::VerticalScenic,
        20_261_027,
        MacroLevel::Step2,
        0x3f4b_69d3_342a_787b,
    ),
    (
        WorldKind::VerticalScenic,
        20_261_027,
        MacroLevel::Step4,
        0x143c_dfa3_c8eb_271a,
    ),
    (
        WorldKind::VerticalScenic,
        1,
        MacroLevel::Step2,
        0x2e12_b5ca_d93e_327d,
    ),
    (
        WorldKind::VerticalScenic,
        1,
        MacroLevel::Step4,
        0xfa88_9541_43e1_2100,
    ),
    (
        WorldKind::VerticalScenic,
        424_242,
        MacroLevel::Step2,
        0x28a2_482f_337b_101d,
    ),
    (
        WorldKind::VerticalScenic,
        424_242,
        MacroLevel::Step4,
        0x0637_4619_18d2_0034,
    ),
];

fn fold_hash(kind: WorldKind, seed: u32, level: MacroLevel, with_none: bool) -> u64 {
    let mut h: u64 = 0xCBF2_9CE4_8422_2325;
    for (mx, mz) in [(0, 0), (-2, 1), (5, -1)] {
        let column = if with_none {
            generate_macro_column_with(kind, mx, mz, level, seed, None)
        } else {
            generate_macro_column(kind, mx, mz, level, seed)
        };
        for s in column.expect("biomas") {
            h ^= s.content_hash();
            h = h.wrapping_mul(0x0000_0100_0000_01B3);
        }
    }
    h
}

#[test]
fn sin_capa_la_salida_es_bit_a_bit_la_de_antes() {
    for (kind, seed, level, golden) in GOLDEN {
        assert_eq!(
            fold_hash(kind, seed, level, false),
            golden,
            "la salida sin ríos cambió: {kind:?} {seed} {level:?}"
        );
        assert_eq!(
            fold_hash(kind, seed, level, true),
            golden,
            "build_with(None) difiere de build: {kind:?} {seed} {level:?}"
        );
    }
    // Y el plan directo coincide con `build` sección a sección.
    let level = MacroLevel::Step4;
    let a = MacroColumnPlan::build(KIND, -2, 1, level, SEED).expect("plan");
    let b = MacroColumnPlan::build_with(KIND, -2, 1, level, SEED, None).expect("plan");
    for my in level.vertical_my_range() {
        assert_eq!(
            a.macro_section(my).content_hash(),
            b.macro_section(my).content_hash()
        );
    }
}

/// Fidelidad frente al ×1 con ríos (submuestreo por mayoría), solo en la zona del cauce.
#[test]
fn fidelidad_del_cauce_frente_al_x1_con_rios() {
    for level in [MacroLevel::Step2, MacroLevel::Step4] {
        let (mx, mz) = test_column(level);
        let x0 = mx * level.world_span() + 14;
        let river = ZRiver { x0, x1: x0 + 4 };
        let wet = Stack::build(KIND, mx, mz, level, Some(&river));
        // Banda vertical que contiene la lámina del eje en el centro de la columna.
        let mid_z = mz * level.world_span() + level.world_span() / 2;
        let gy_ref = river.water(mid_z).div_euclid(level.step_i32());
        let my = gy_ref.div_euclid(SEC as i32);
        let key = MacroKey::new(level, [mx, my, mz]);
        let reference = downsample_macro_majority_with(KIND, key, SEED, Some(&river));
        let direct = &wet.sections[(my - wet.first_my) as usize];
        let (mut ref_water, mut hit, mut direct_water) = (0usize, 0usize, 0usize);
        for i in 0..SEC_VOLUME {
            let d = is_wet(direct.section().get_linear(i));
            let r = is_wet(reference.section().get_linear(i));
            ref_water += usize::from(r);
            direct_water += usize::from(d);
            hit += usize::from(r && d);
        }
        let recall = 100.0 * hit as f64 / ref_water.max(1) as f64;
        let precision = 100.0 * hit as f64 / direct_water.max(1) as f64;
        println!(
            "[fidelidad rio] {level:?}: agua ref={ref_water} directa={direct_water} \
             recall={recall:.1}% precision={precision:.1}%"
        );
        assert!(ref_water > 0, "la referencia ×1 debe tener agua");
        assert!(direct_water > 0, "el directo debe tener agua");
        // Tolerancias medidas (ver el informe de la PR): el directo no pierde casi nada del
        // cauce de la referencia (recall >= 90 %) y, como mucho, lo ensancha: en ×4 una celda
        // son 4 bloques y un río de 5 ocupa 1-2 celdas (4-8 bloques), así que hasta 3x de agua
        // en la banda de la lámina; en ×2 casi no hay ensanche (<= 1,3x).
        let max_ratio = match level {
            MacroLevel::Step2 => 1.3,
            MacroLevel::Step4 => 3.0,
        };
        assert!(recall >= 90.0, "recall {recall:.1}% < 90% en {level:?}");
        assert!(
            direct_water as f64 <= max_ratio * ref_water as f64,
            "ensanche excesivo en {level:?}: {direct_water} vs {ref_water}"
        );
    }
}
