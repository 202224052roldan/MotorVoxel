//! Pruebas CPU de la oclusión de luces móviles (ADR-007, O1): recorrido, volumen toroidal
//! y layout de subida. No necesitan GPU.

use super::*;

/// Volumen centrado en el origen: cubre x,z en -64..64 e y en -32..32.
fn volume_with(cells: &[([i32; 3], u8)]) -> OcclusionVolume {
    let mut volume = OcclusionVolume::new([0, 0, 0]);
    for &(cell, cost) in cells {
        volume.write_cell(cell, cost).expect("celda dentro");
    }
    volume
}

fn wall_x(x: i32, cost: u8) -> Vec<([i32; 3], u8)> {
    let mut cells = Vec::new();
    for y in -8..8 {
        for z in -8..8 {
            cells.push(([x, y, z], cost));
        }
    }
    cells
}

const FRAG: [f32; 3] = [0.5, 0.5, 0.5];
const LAMP: [f32; 3] = [10.5, 0.5, 0.5];

fn close(a: f32, b: f32) -> bool {
    (a - b).abs() < 1.0e-5
}

// ---------------------------------------------------------------------------------------
// Recorrido
// ---------------------------------------------------------------------------------------

#[test]
fn sin_obstaculos_la_luz_llega_entera() {
    assert_eq!(volume_with(&[]).transmittance(FRAG, LAMP), 1.0);
}

#[test]
fn una_pared_corta_la_luz() {
    let volume = volume_with(&wall_x(5, OPAQUE));
    assert_eq!(volume.transmittance(FRAG, LAMP), 0.0);
    assert_eq!(volume.transmittance(LAMP, FRAG), 0.0, "también al revés");
}

#[test]
fn un_hueco_en_la_pared_deja_pasar_la_luz() {
    let mut cells = wall_x(5, OPAQUE);
    cells.retain(|(cell, _)| *cell != [5, 0, 0]);
    let volume = volume_with(&cells);
    assert_eq!(volume.transmittance(FRAG, LAMP), 1.0);
    // Un rayo que no pasa por el hueco sigue cortado.
    assert_eq!(volume.transmittance([0.5, 3.5, 0.5], [10.5, 3.5, 0.5]), 0.0);
}

#[test]
fn hojas_y_agua_atenuan_por_celda() {
    let one = volume_with(&wall_x(5, 1));
    assert!(close(one.transmittance(FRAG, LAMP), FILTER_FACTOR));
    let mut two = wall_x(5, 1);
    two.extend(wall_x(6, 1));
    let two = volume_with(&two);
    assert!(close(
        two.transmittance(FRAG, LAMP),
        FILTER_FACTOR * FILTER_FACTOR
    ));
}

#[test]
fn las_celdas_extremo_no_cuentan() {
    // Píxel y luz en celdas opacas (luz incrustada, píxel sobre la cara de un bloque).
    let volume = volume_with(&[([0, 0, 0], OPAQUE), ([10, 0, 0], OPAQUE)]);
    assert_eq!(volume.transmittance(FRAG, LAMP), 1.0);
    // Misma celda: nada que recorrer.
    assert_eq!(volume.transmittance(FRAG, [0.9, 0.1, 0.2]), 1.0);
}

#[test]
fn dos_bloques_que_se_tocan_por_la_arista_sellan_el_paso() {
    // El rayo cruza exactamente la arista x=1, y=1.
    let (from, to) = ([0.5, 0.5, 0.5], [1.5, 1.5, 0.5]);
    let sealed = volume_with(&[([1, 0, 0], OPAQUE), ([0, 1, 0], OPAQUE)]);
    assert_eq!(sealed.transmittance(from, to), 0.0);
    // Un solo bloque en la arista: el rayo la roza y pasa.
    let grazing = volume_with(&[([1, 0, 0], OPAQUE)]);
    assert_eq!(grazing.transmittance(from, to), 1.0);
    // Con filtro en un lado y pared en el otro, manda el lado más abierto.
    let mixed = volume_with(&[([1, 0, 0], OPAQUE), ([0, 1, 0], 1)]);
    assert!(close(mixed.transmittance(from, to), FILTER_FACTOR));
}

#[test]
fn una_esquina_cerrada_por_sus_seis_vecinas_sella_el_paso() {
    let (from, to) = ([0.5, 0.5, 0.5], [1.5, 1.5, 1.5]);
    let sides = [
        [1, 0, 0],
        [0, 1, 0],
        [0, 0, 1],
        [1, 1, 0],
        [1, 0, 1],
        [0, 1, 1],
    ];
    let all: Vec<_> = sides.iter().map(|&cell| (cell, OPAQUE)).collect();
    assert_eq!(volume_with(&all).transmittance(from, to), 0.0);
    let open_one: Vec<_> = all[1..].to_vec();
    assert_eq!(volume_with(&open_one).transmittance(from, to), 1.0);
}

#[test]
fn fuera_del_volumen_no_se_ocluye() {
    let mut volume = volume_with(&[]);
    assert_eq!(
        volume.write_cell([80, 0, 0], OPAQUE),
        Err(OcclusionError::Outside([80, 0, 0]))
    );
    assert_eq!(volume.cost_at([80, 0, 0]), 0);
    assert_eq!(
        volume.transmittance([60.5, 0.5, 0.5], [90.5, 0.5, 0.5]),
        1.0
    );
}

#[test]
fn coordenadas_no_finitas_no_ocluyen() {
    let volume = volume_with(&wall_x(5, OPAQUE));
    assert_eq!(volume.transmittance([f32::NAN, 0.0, 0.0], LAMP), 1.0);
}

#[test]
fn el_tope_de_pasos_acota_las_lecturas() {
    let volume = volume_with(&[]);
    let (light, reads) = volume.trace([-60.5, 0.5, 0.5], [60.5, 0.5, 0.5]);
    assert_eq!(light, 1.0);
    assert!(reads <= MAX_STEPS, "{reads} lecturas");
}

/// LCG determinista (sin dependencias): mismas escenas en todas las máquinas.
struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> u32 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) as u32
    }
    fn unit(&mut self) -> f32 {
        self.next() as f32 / (1u64 << 31) as f32
    }
    fn range(&mut self, lo: f32, hi: f32) -> f32 {
        lo + (hi - lo) * self.unit()
    }
}

/// Oráculo independiente del DDA: atraviesa el segmento cada celda de su caja envolvente
/// cuya intersección con el segmento tiene longitud positiva (método de las losas en f64).
/// Devuelve `None` si alguna celda queda a menos de [`AMBIGUOUS`] de tocarse o no: ese roce
/// no se puede decidir en f32 y la prueba no lo compara.
fn oracle(volume: &OcclusionVolume, from: [f32; 3], to: [f32; 3]) -> Option<f32> {
    let a = from.map(f64::from);
    let b = to.map(f64::from);
    let start = from.map(|v| v.floor() as i32);
    let end = to.map(|v| v.floor() as i32);
    let lo: [i32; 3] = std::array::from_fn(|i| start[i].min(end[i]));
    let hi: [i32; 3] = std::array::from_fn(|i| start[i].max(end[i]));
    let length = (0..3).map(|i| (b[i] - a[i]).powi(2)).sum::<f64>().sqrt();
    let mut light = 1.0f32;
    for z in lo[2]..=hi[2] {
        for y in lo[1]..=hi[1] {
            for x in lo[0]..=hi[0] {
                let cell = [x, y, z];
                if cell == start || cell == end {
                    continue;
                }
                let (mut t0, mut t1) = (0.0f64, 1.0f64);
                for i in 0..3 {
                    let d = b[i] - a[i];
                    let (min, max) = (f64::from(cell[i]), f64::from(cell[i] + 1));
                    if d.abs() < 1e-12 {
                        if a[i] < min || a[i] >= max {
                            t1 = -1.0;
                        }
                        continue;
                    }
                    let (mut e0, mut e1) = ((min - a[i]) / d, (max - a[i]) / d);
                    if e0 > e1 {
                        std::mem::swap(&mut e0, &mut e1);
                    }
                    t0 = t0.max(e0);
                    t1 = t1.min(e1);
                }
                let inside = (t1 - t0) * length;
                if inside.abs() < AMBIGUOUS {
                    return None;
                }
                if inside > 0.0 {
                    light *= attenuation(volume.cost_at(cell));
                }
            }
        }
    }
    Some(light)
}

/// Longitud de roce (en bloques) por debajo de la cual el oráculo no decide.
const AMBIGUOUS: f64 = 1.0e-4;

#[test]
fn el_recorrido_coincide_con_un_oraculo_independiente_en_escenas_aleatorias() {
    let mut rng = Lcg(20261101);
    let (mut checked, mut skipped) = (0, 0);
    for _scene in 0..20 {
        let mut cells = Vec::new();
        for z in -12..12 {
            for y in -12..12 {
                for x in -12..12 {
                    let roll = rng.next() % 100;
                    if roll < 12 {
                        cells.push(([x, y, z], OPAQUE));
                    } else if roll < 20 {
                        cells.push(([x, y, z], 1));
                    }
                }
            }
        }
        let volume = volume_with(&cells);
        for _ray in 0..200 {
            let from = [(); 3].map(|_| rng.range(-10.0, 10.0));
            let to = [(); 3].map(|_| rng.range(-10.0, 10.0));
            let got = volume.transmittance(from, to);
            let Some(want) = oracle(&volume, from, to) else {
                skipped += 1;
                continue;
            };
            assert!(
                close(got, want),
                "DDA {got} vs oráculo {want} de {from:?} a {to:?}"
            );
            checked += 1;
        }
    }
    assert_eq!(checked + skipped, 4_000);
    assert!(skipped <= 40, "demasiados roces ambiguos: {skipped}");
}

// ---------------------------------------------------------------------------------------
// Volumen toroidal y subida
// ---------------------------------------------------------------------------------------

#[test]
fn el_volumen_se_alinea_a_secciones_con_margen_alrededor_de_la_camara() {
    let volume = OcclusionVolume::new([0, 0, 0]);
    assert_eq!(volume.origin(), [-64, -32, -64]);
    assert_eq!(volume.sections().len(), 4 * 2 * 4);
    for center in [[5, 70, -300], [-1, -1, -1], [1000, -250, 17]] {
        let volume = OcclusionVolume::new(center);
        for a in 0..3 {
            let offset = center[a] - volume.origin()[a];
            let margin = if a == 1 { 16..48 } else { 48..80 };
            assert!(
                margin.contains(&offset),
                "eje {a}: {offset} para {center:?}"
            );
            assert_eq!(volume.origin()[a].rem_euclid(SECTION), 0);
        }
    }
}

#[test]
fn recentrar_devuelve_solo_las_secciones_que_entran_y_las_borra() {
    let mut volume = OcclusionVolume::new([0, 0, 0]);
    // Celda que comparte texel con (70, 0, 0) del volumen siguiente.
    volume.write_cell([-58, 0, 0], OPAQUE).unwrap();
    volume.take_dirty();
    assert!(
        volume.recenter([5, 0, 0]).is_empty(),
        "mismo origen: nada entra"
    );

    let entering = volume.recenter([40, 0, 0]);
    assert_eq!(volume.origin(), [-32, -32, -64]);
    let expected: Vec<[i32; 3]> = (-2..2)
        .flat_map(|z| (-1..1).map(move |y| [2, y, z]))
        .collect();
    let mut sorted = expected.clone();
    sorted.sort_by_key(|&[x, y, z]| (z, y, x));
    assert_eq!(entering, sorted);
    assert_eq!(volume.cost_at([-58, 0, 0]), 0, "lo que sale queda fuera");
    assert_eq!(
        volume.cost_at([70, 0, 0]),
        0,
        "el texel reutilizado se borró"
    );
    assert_eq!(
        volume.take_dirty().len(),
        8,
        "una caja por sección que entra"
    );
}

#[test]
fn una_seccion_escrita_se_lee_en_coordenadas_de_mundo_y_se_sube_en_orden_de_textura() {
    let mut volume = OcclusionVolume::new([0, 0, 0]);
    volume.take_dirty();
    let section = [1, -1, -2];
    let costs: Vec<u8> = (0..SECTION * SECTION * SECTION)
        .map(|i| [0, 1, OPAQUE][(i % 7 % 3) as usize])
        .collect();
    volume.write_section(section, &costs).unwrap();
    for (x, y, z) in [(0, 0, 0), (31, 0, 0), (0, 31, 5), (7, 13, 31), (31, 31, 31)] {
        let world = [32 + x, -32 + y, -64 + z];
        let i = ((z * SECTION + y) * SECTION + x) as usize;
        assert_eq!(volume.cost_at(world), costs[i], "celda {world:?}");
    }
    let dirty = volume.take_dirty();
    assert_eq!(dirty.len(), 1);
    assert_eq!(dirty[0].size, [32; 3]);
    assert_eq!(
        volume.box_bytes(dirty[0]),
        costs,
        "la subida es la sección tal cual"
    );
}

#[test]
fn las_escrituras_invalidas_se_rechazan_sin_tocar_el_volumen() {
    let mut volume = OcclusionVolume::new([0, 0, 0]);
    volume.take_dirty();
    assert_eq!(
        volume.write_section([0, 0, 0], &[0; 10]),
        Err(OcclusionError::SectionBytes(10))
    );
    let mut costs = vec![0u8; 32 * 32 * 32];
    costs[5] = 16;
    assert_eq!(
        volume.write_section([0, 0, 0], &costs),
        Err(OcclusionError::Cost(16))
    );
    assert_eq!(
        volume.write_section([9, 0, 0], &vec![0; 32 * 32 * 32]),
        Err(OcclusionError::Outside([9, 0, 0]))
    );
    assert_eq!(
        volume.write_cell([0, 0, 0], 20),
        Err(OcclusionError::Cost(20))
    );
    assert!(volume.take_dirty().is_empty());
    assert!(volume.bytes().iter().all(|&b| b == 0));
}

#[test]
fn el_mismo_estado_da_el_mismo_resultado() {
    let a = volume_with(&wall_x(5, 1));
    let b = volume_with(&wall_x(5, 1));
    assert_eq!(a.bytes(), b.bytes());
    for from in [[0.5, 0.5, 0.5], [-3.2, 2.7, 1.1], [0.0, 0.0, 0.0]] {
        assert_eq!(
            a.transmittance(from, LAMP).to_bits(),
            b.transmittance(from, LAMP).to_bits()
        );
    }
}

#[test]
fn la_subida_inicial_absorbe_las_secciones_escritas_encima() {
    let mut volume = OcclusionVolume::new([0, 0, 0]);
    for section in volume.sections() {
        volume
            .write_section(section, &vec![1; 32 * 32 * 32])
            .unwrap();
    }
    volume.write_cell([3, 3, 3], OPAQUE).unwrap();
    let dirty = volume.take_dirty();
    assert_eq!(
        dirty,
        vec![TexelBox {
            min: [0; 3],
            size: [128, 64, 128]
        }],
        "un único volumen entero, sin repetir sus secciones ni la celda"
    );
    assert_eq!(volume.box_bytes(dirty[0]).len(), VOLUME_BYTES);
}
