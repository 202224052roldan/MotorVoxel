use super::*;
use vx_core::gen::WorldKind;
use vx_core::save::store::RegionStore;
use vx_core::world::WorldSpec;

fn snapshot(sections: BTreeMap<Coord3, WaterSection>) -> WaterSnapshot {
    WaterSnapshot {
        owned: sections.keys().copied().collect(),
        sections,
        remainder: 3,
        tick: 7,
    }
}

#[test]
fn aplicar_delta_solo_ensucia_diferencias_y_una_baja_llega_a_disco() {
    let path = std::env::temp_dir().join(format!("water-incremental-save-{}", std::process::id()));
    std::fs::create_dir(&path).unwrap();
    let world = WorldSpec::new(WorldKind::Plain, 42).key();
    let section = WaterSection::new(vec![(8, 23)], vec![]).unwrap();
    let mut log = EditLog::new(world);
    log.set_column_water([0, 0], 0, BTreeMap::from([(0, section.clone())]))
        .unwrap();
    let store = RegionStore::open(&path, world).unwrap();
    store
        .update_region(
            [0, 0],
            vec![ColumnUpdate {
                column: [0, 0],
                edits: log.column([0, 0]).cloned(),
            }],
        )
        .unwrap();
    drop(store);
    let mut streamer = Streamer::new(1, WorldKind::Plain, 42, 1);
    streamer.enable_saving(&path, world).unwrap();
    streamer
        .save
        .as_mut()
        .unwrap()
        .water
        .insert([0; 3], section.clone());
    streamer
        .save
        .as_mut()
        .unwrap()
        .water
        .insert([9, 0, 9], section.clone());
    streamer.save_accept_water(snapshot(BTreeMap::from([([0; 3], section.clone())])));
    assert!(
        streamer.save.as_ref().unwrap().dirty.is_empty(),
        "republicar no es editar"
    );
    let mut invalid = snapshot(BTreeMap::from([([0; 3], WaterSection::default())]));
    invalid.owned.clear();
    streamer.save_accept_water(invalid);
    assert_eq!(
        streamer.save.as_ref().unwrap().water.get(&[0; 3]),
        Some(&section)
    );
    assert!(streamer.save.as_ref().unwrap().water_ready);
    assert_eq!(streamer.save.as_ref().unwrap().errors, 1);
    let mut invalid_again = snapshot(BTreeMap::from([([0; 3], WaterSection::default())]));
    invalid_again.owned.clear();
    streamer.save_accept_water(invalid_again);
    assert_eq!(
        streamer.save.as_ref().unwrap().errors,
        1,
        "se informa una sola vez"
    );
    streamer.save_accept_water(snapshot(BTreeMap::from([(
        [0; 3],
        WaterSection::default(),
    )])));
    assert_eq!(
        streamer
            .save
            .as_ref()
            .unwrap()
            .dirty
            .keys()
            .copied()
            .collect::<Vec<_>>(),
        vec![[0, 0]]
    );
    assert!(
        streamer
            .save
            .as_ref()
            .unwrap()
            .water
            .contains_key(&[9, 0, 9]),
        "otra importación sigue intacta"
    );
    streamer.finish_saving().unwrap();
    assert!(RegionStore::open(&path, world)
        .unwrap()
        .read_region([0, 0])
        .unwrap()
        .0
        .is_empty());
    std::fs::remove_dir_all(path).unwrap();
}
