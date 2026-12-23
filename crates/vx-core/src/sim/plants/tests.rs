use super::*;

const SEED: u64 = 20_261_027;

/// Diez minutos de juego a 20 Hz.
const TEN_MINUTES: u64 = 12_000;

#[test]
fn las_etapas_duran_lo_declarado_y_maduran_antes_de_diez_minutos() {
    for x in -40..40 {
        let cell = [x, 70, x * 3];
        let mut total = 0;
        for stage in 0..MAX_STAGE {
            let ticks = stage_ticks(SEED, cell, stage);
            assert!(
                (STAGE_BASE_TICKS..STAGE_BASE_TICKS + STAGE_JITTER_TICKS).contains(&ticks),
                "etapa {stage} de {cell:?}: {ticks} ticks"
            );
            total += ticks;
        }
        assert!(total < TEN_MINUTES, "{cell:?} madura en {total} ticks");
        let crop = Crop::planted(Species::Wheat, SEED, cell, 100).advance(SEED, cell, 100 + total);
        assert!(crop.is_mature());
        assert_eq!(crop.next(), None);
    }
}

#[test]
fn la_duracion_depende_de_la_celda_y_de_la_semilla() {
    let a = stage_ticks(SEED, [1, 2, 3], 0);
    assert_eq!(a, stage_ticks(SEED, [1, 2, 3], 0), "pura");
    let distinct: BTreeSet<u64> = (0..64).map(|x| stage_ticks(SEED, [x, 2, 3], 0)).collect();
    assert!(
        distinct.len() > 32,
        "variación por celda: {}",
        distinct.len()
    );
    assert_ne!(
        (0..16)
            .map(|x| stage_ticks(SEED, [x, 0, 0], 0))
            .collect::<Vec<_>>(),
        (0..16)
            .map(|x| stage_ticks(SEED + 1, [x, 0, 0], 0))
            .collect::<Vec<_>>()
    );
}

/// ADR-003 §4.3: aplicar los pasos uno a uno, aunque se apliquen tarde, da lo mismo que la
/// forma cerrada.
#[test]
fn paso_a_paso_con_retraso_es_igual_que_la_forma_cerrada() {
    let cell = [5, 64, -9];
    let planted = Crop::planted(Species::Wheat, SEED, cell, 1_000);
    for now in [1_000, 2_000, 5_555, 9_999, 30_000] {
        let mut near = planted;
        // Cada paso se aplica 37 ticks después de su hora: el calendario no se corre.
        while let Some(at) = near.next() {
            if at + 37 > now {
                break;
            }
            near = near.step(SEED, cell);
        }
        let far = planted.advance(SEED, cell, now);
        let near = near.advance(SEED, cell, now);
        assert_eq!(near, far, "now = {now}");
    }
}

#[test]
fn el_evento_del_registro_hace_ida_y_vuelta() {
    let cell = [3, 40, 7];
    for now in [0, 3_000, 20_000] {
        let crop = Crop::planted(Species::Wheat, SEED, cell, 0).advance(SEED, cell, now);
        let event = crop.to_event(1, 7, 99);
        assert_eq!(event.kind, PLANT_EVENT_KIND);
        assert_eq!(Crop::from_event(&event), Some(crop));
        if crop.is_mature() {
            assert_eq!(event.at_tick, 99);
        }
    }
    let furnace = PendingEvent {
        at_tick: 5,
        kind: 0,
        sy: 0,
        cell: 0,
        payload: 3,
    };
    assert_eq!(Crop::from_event(&furnace), None, "evento de otro sistema");
}

fn field_with(cells: &[[i32; 3]], now: u64) -> PlantField {
    let mut field = PlantField::new(SEED);
    let sections: BTreeSet<_> = cells.iter().map(|&c| section_of(c)).collect();
    for section in sections {
        field.load_section(section, now);
    }
    for &cell in cells {
        assert!(field.plant(cell, Species::Wheat, now));
    }
    field
}

fn farm() -> Vec<[i32; 3]> {
    (0..12)
        .flat_map(|z| (0..12).map(move |x| [x * 3, 65, z * 3 - 20]))
        .collect()
}

/// ADR-003 §7 #2: plantar y quedarse mirando 10 min (cercano, tick a tick) deja el mismo
/// estado y el mismo hash que plantar, irse y volver a los 10 min (lejano, al cargar).
#[test]
fn quedarse_o_volver_a_los_diez_minutos_da_el_mismo_hash() {
    let cells = farm();
    let mut stayed = field_with(&cells, 0);
    for now in 1..=TEN_MINUTES {
        stayed.tick(now, MAX_CHANGES_PER_TICK, |_| true);
    }
    let mut left = field_with(&cells, 0);
    let sections: BTreeSet<_> = cells.iter().map(|&c| section_of(c)).collect();
    for &section in &sections {
        left.unload_section(section);
    }
    assert_eq!(left.scheduled(), 0, "descargado no crece");
    for &section in &sections {
        left.load_section(section, TEN_MINUTES);
    }
    assert_eq!(stayed.hash(), left.hash());
    for &cell in &cells {
        assert!(left.get(cell).expect("cultivo").is_mature(), "{cell:?}");
    }
}

/// Lo mismo, pero el cultivo se guarda como eventos del registro y se importa en un campo
/// nuevo (otra sesión).
#[test]
fn guardar_y_cargar_en_otra_sesion_da_el_mismo_hash() {
    let cells = farm();
    let mut stayed = field_with(&cells, 0);
    for now in 1..=TEN_MINUTES {
        stayed.tick(now, MAX_CHANGES_PER_TICK, |_| true);
    }
    let mut saved = field_with(&cells, 0);
    for now in 1..=500 {
        saved.tick(now, MAX_CHANGES_PER_TICK, |_| true);
    }
    let mut columns: BTreeSet<[i32; 2]> = BTreeSet::new();
    for cell in &cells {
        let section = section_of(*cell);
        columns.insert([section[0], section[2]]);
    }
    let mut restored = PlantField::new(SEED);
    for section in cells
        .iter()
        .map(|&c| section_of(c))
        .collect::<BTreeSet<_>>()
    {
        restored.load_section(section, TEN_MINUTES);
    }
    for column in columns {
        let events: Vec<_> = saved
            .column(column)
            .into_iter()
            .map(|record| record.crop.to_event(record.sy, record.cell, 501))
            .collect();
        restored.import(column, &events, TEN_MINUTES);
    }
    assert_eq!(stayed.hash(), restored.hash());
}

#[test]
fn el_tope_por_tick_retrasa_pero_no_cambia_el_resultado() {
    // 300 cultivos plantados a la vez: varios vencen en el mismo tick.
    let cells: Vec<_> = (0..300).map(|i| [i % 30, 66, i / 30]).collect();
    let mut capped = field_with(&cells, 0);
    let mut free = field_with(&cells, 0);
    let mut most = 0;
    for now in 1..=TEN_MINUTES {
        let applied = capped.tick(now, 3, |_| true);
        most = most.max(applied);
        free.tick(now, usize::MAX, |_| true);
    }
    assert!(most <= 3);
    // El retrasado termina de aplicarse después; al final coincide.
    for now in TEN_MINUTES + 1..TEN_MINUTES + 2_000 {
        capped.tick(now, 3, |_| true);
    }
    assert_eq!(capped.hash(), free.hash());
}

#[test]
fn un_cultivo_sin_suelo_se_quita_al_tocarle_crecer() {
    let cell = [1, 65, 1];
    let mut field = field_with(&[cell], 0);
    field.take_changes();
    let first = field.get(cell).and_then(Crop::next).expect("hora");
    assert_eq!(field.tick(first, 10, |_| false), 0);
    assert_eq!(field.get(cell), None);
    assert_eq!(field.take_changes().get(&cell), Some(&None));
    assert!(field.is_empty());
}

#[test]
fn plantar_exige_seccion_cargada_y_celda_libre() {
    let mut field = PlantField::new(SEED);
    assert!(!field.plant([0, 0, 0], Species::Wheat, 0), "sin cargar");
    field.load_section([0, 0, 0], 0);
    assert!(field.plant([0, 0, 0], Species::Wheat, 0));
    assert!(!field.plant([0, 0, 0], Species::Wheat, 0), "ocupada");
    assert_eq!(field.remove([0, 0, 0]).map(Crop::stage), Some(0));
    assert!(field.is_empty());
}

#[test]
fn la_columna_solo_devuelve_sus_secciones() {
    let mut field = PlantField::new(SEED);
    for section in [[0, 0, 0], [0, 1, 0], [0, 1, 1], [1, 1, 0]] {
        field.load_section(section, 0);
        let cell = std::array::from_fn(|i| section[i] * 32 + 3);
        assert!(field.plant(cell, Species::Wheat, 0));
    }
    let records = field.column([0, 0]);
    assert_eq!(records.iter().map(|r| r.sy).collect::<Vec<_>>(), vec![0, 1]);
}

#[test]
fn se_siembra_en_tierra_y_hierba_pero_no_en_piedra_arena_ni_aire() {
    for soil in [
        crate::DIRT,
        crate::GRASS,
        crate::GRASS_DRY,
        crate::GRASS_MEADOW,
        crate::DIRT_RED,
    ] {
        assert!(is_soil(soil), "{soil}");
        assert!(is_soil(crate::with_state(soil, 3)), "con estado");
    }
    for other in [
        crate::AIR,
        crate::STONE,
        crate::SAND,
        crate::WATER,
        crate::LEAVES,
    ] {
        assert!(!is_soil(other), "{other}");
    }
}
