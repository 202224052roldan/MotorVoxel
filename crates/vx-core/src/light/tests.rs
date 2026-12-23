use std::sync::Arc;

use super::*;
use crate::{idx, SEC, SEC_VOLUME};

fn cell(sky: u8, block: u8) -> LightCell {
    LightCell::new(sky, block).expect("niveles del test son válidos")
}

#[test]
fn dense_payload_is_32_kib() {
    assert_eq!(LIGHT_BYTES, 32_768);
    assert_eq!(LIGHT_BYTES, SEC_VOLUME);
    let dark = LightSection::dark();
    assert_eq!(dark.byte_size(), 32_768);
    assert_eq!(dark.as_bytes().len(), 32_768);
    assert_eq!(LightSection::default().as_bytes(), dark.as_bytes());
}

#[test]
fn all_nibble_pairs_survive_payload_roundtrip() {
    let mut light = LightSection::dark();
    for sky in 0..=MAX_LIGHT {
        for block in 0..=MAX_LIGHT {
            light
                .set(3, 4, 5, cell(sky, block))
                .expect("coordenada válida");
            let back = light.get(3, 4, 5).expect("coordenada válida");
            assert_eq!(back.sky(), sky);
            assert_eq!(back.block(), block);
            // Oráculo explícito, sin usar LightCell::pack: nibble bajo sky, alto block.
            assert_eq!(light.as_bytes()[idx(3, 4, 5)], (block << 4) | sky);
        }
    }
    // Todo byte posible son dos canales válidos y pack/unpack es una biyección.
    for byte in 0..=u8::MAX {
        let decoded = LightCell::unpack(byte);
        assert!(decoded.sky() <= MAX_LIGHT);
        assert!(decoded.block() <= MAX_LIGHT);
        assert_eq!(decoded.pack(), byte, "byte {byte}");
    }
}

#[test]
fn channels_are_independent() {
    let mut light = LightSection::dark();
    light.set(0, 0, 0, cell(9, 2)).expect("coordenada válida");
    light.set(0, 0, 0, cell(9, 7)).expect("coordenada válida");
    let block_changed = light.get(0, 0, 0).expect("coordenada válida");
    assert_eq!(block_changed.sky(), 9, "block no debe tocar sky");
    assert_eq!(block_changed.block(), 7);

    light.set(0, 0, 0, cell(1, 7)).expect("coordenada válida");
    let sky_changed = light.get(0, 0, 0).expect("coordenada válida");
    assert_eq!(sky_changed.sky(), 1);
    assert_eq!(sky_changed.block(), 7, "sky no debe tocar block");
}

#[test]
fn out_of_range_levels_are_rejected() {
    assert_eq!(LightCell::new(16, 0), Err(LightError::Level(16)));
    assert_eq!(LightCell::new(0, 16), Err(LightError::Level(16)));
    assert_eq!(LightCell::new(u8::MAX, 0), Err(LightError::Level(u8::MAX)));
    assert_eq!(LightCell::new(0, u8::MAX), Err(LightError::Level(u8::MAX)));
    assert!(LightCell::new(MAX_LIGHT, MAX_LIGHT).is_ok());
}

#[test]
fn out_of_range_coordinates_are_rejected_without_wrapping() {
    let mut light = LightSection::dark();
    for [x, y, z] in [[SEC, 0, 0], [0, SEC, 0], [0, 0, SEC], [usize::MAX, 0, 0]] {
        let expected: Result<(), LightError> = Err(LightError::Coordinate([x, y, z]));
        assert_eq!(light.get(x, y, z), Err(LightError::Coordinate([x, y, z])));
        assert_eq!(light.set(x, y, z, LightCell::DARK), expected);
        assert_eq!(
            LightSection::index(x, y, z),
            Err(LightError::Coordinate([x, y, z]))
        );
    }
    assert!(light.set(31, 31, 31, cell(1, 2)).is_ok());
    let before = light.as_bytes().to_vec();
    assert!(light.set(SEC, 0, 0, cell(15, 15)).is_err());
    assert_eq!(
        light.as_bytes(),
        before.as_slice(),
        "un rechazo no modifica el payload"
    );
}

#[test]
fn payload_uses_x_contiguous_index_order() {
    let mut light = LightSection::dark();
    for x in 0..SEC {
        let sky = (x % 16) as u8;
        light
            .set(x, 2, 3, cell(sky, 15 - sky))
            .expect("coordenada válida");
    }
    let base = idx(0, 2, 3);
    assert_eq!(base, 2 * SEC * SEC + 3 * SEC);
    let row = &light.as_bytes()[base..base + SEC];
    for (x, &byte) in row.iter().enumerate() {
        let sky = (x % 16) as u8;
        assert_eq!(byte, ((15 - sky) << 4) | sky, "x={x}");
    }
    // Los cortes de eje son los de idx: X contigua, luego Z, luego Y.
    light.set(7, 4, 5, cell(1, 2)).expect("coordenada válida");
    assert_eq!(
        LightSection::index(7, 4, 5),
        Ok(7 + 5 * SEC + 4 * SEC * SEC)
    );
    assert_eq!(LightSection::index(0, 0, 1), Ok(SEC));
    assert_eq!(LightSection::index(0, 1, 0), Ok(SEC * SEC));
}

#[test]
fn from_bytes_checks_length_and_preserves_payload() {
    let payload: Vec<u8> = (0..LIGHT_BYTES).map(|i| (i * 37) as u8).collect();
    let light = LightSection::from_bytes(&payload).expect("longitud exacta");
    assert_eq!(light.as_bytes(), payload.as_slice());
    assert_eq!(light.byte_size(), LIGHT_BYTES);
    for (x, y, z) in [(0, 0, 0), (31, 0, 0), (0, 0, 31), (0, 31, 0), (13, 7, 29)] {
        let byte = payload[idx(x, y, z)];
        let got = light.get(x, y, z).expect("coordenada válida");
        assert_eq!(got.sky(), byte & 0x0F);
        assert_eq!(got.block(), byte >> 4);
    }
    for len in [0, LIGHT_BYTES - 1, LIGHT_BYTES + 1] {
        assert_eq!(
            LightSection::from_bytes(&vec![0; len]),
            Err(LightError::Payload {
                expected: LIGHT_BYTES,
                found: len,
            })
        );
    }
}

#[test]
fn snapshots_share_payload_and_survive_edits() {
    let mut store = LightStore::new();
    assert!(store.is_empty());
    assert!(store.snapshot([0, 0, 0]).is_none(), "no se asigna luz sola");

    let mut initial = LightSection::dark();
    initial.set(1, 2, 3, cell(7, 9)).expect("coordenada válida");
    let stamp = store
        .insert([0, 0, 0], initial)
        .expect("revisión disponible");
    assert_eq!(store.revision(), 1);
    assert_eq!(store.len(), 1);
    assert!(store.is_current(&stamp));
    let mut foreign = stamp.clone();
    foreign.section = [9, 9, 9];
    assert!(
        !store.is_current(&foreign),
        "la identidad incluye la sección"
    );

    let first = store.snapshot([0, 0, 0]).expect("la sección existe");
    let second = store.snapshot([0, 0, 0]).expect("la sección existe");
    assert!(
        Arc::ptr_eq(first.shared(), second.shared()),
        "dos fotos no copian 32 KiB"
    );
    assert_eq!(first.light().byte_size(), LIGHT_BYTES);

    store
        .section_mut([0, 0, 0])
        .expect("revisión disponible")
        .set(1, 2, 3, cell(0, 15))
        .expect("coordenada válida");
    assert_eq!(store.revision(), 2);
    assert!(
        !store.is_current(&first.stamp()),
        "la foto anterior queda obsoleta"
    );
    assert_eq!(first.light().get(1, 2, 3).expect("coordenada"), cell(7, 9));

    let third = store.snapshot([0, 0, 0]).expect("la sección existe");
    assert_eq!(third.light().get(1, 2, 3).expect("coordenada"), cell(0, 15));
    assert!(
        !Arc::ptr_eq(first.shared(), third.shared()),
        "make_mut copia solo la sección editada"
    );

    // Reemplazar la sección (p. ej. al regenerarla) también invalida su foto anterior.
    let replacement = store
        .insert([0, 0, 0], LightSection::dark())
        .expect("revisión disponible");
    assert!(
        !store.is_current(&third.stamp()),
        "reemplazo invalida la foto"
    );
    assert!(store.is_current(&replacement));
}

#[test]
fn editing_another_section_invalidates_without_copying() {
    let mut store = LightStore::new();
    let mut left = LightSection::dark();
    left.set(0, 0, 0, cell(1, 2)).expect("coordenada válida");
    store.insert([0, 0, 0], left).expect("revisión disponible");
    let before = store.snapshot([0, 0, 0]).expect("la sección existe");

    store
        .section_mut([1, 0, 0])
        .expect("revisión disponible")
        .set(0, 0, 0, cell(3, 4))
        .expect("coordenada válida");
    assert_eq!(before.light().get(0, 0, 0).expect("coordenada"), cell(1, 2));
    let after = store.snapshot([0, 0, 0]).expect("la sección existe");
    assert!(
        Arc::ptr_eq(before.shared(), after.shared()),
        "no se copia la sección ajena"
    );
    assert!(
        !store.is_current(&before.stamp()),
        "la revisión global cubre el halo"
    );
}

#[test]
fn store_allocates_lazily_and_removal_advances_revision() {
    let mut store = LightStore::new();
    assert_eq!(store.revision(), 0);
    store
        .section_mut([4, 5, 6])
        .expect("revisión disponible")
        .set(0, 0, 0, LightCell::DARK)
        .expect("coordenada válida");
    assert_eq!(store.revision(), 1);
    assert_eq!(store.len(), 1, "solo se crea la sección pedida");
    assert!(store
        .snapshot([4, 5, 6])
        .expect("la sección existe")
        .light()
        .as_bytes()
        .iter()
        .all(|&byte| byte == 0));
    assert!(store.snapshot([0, 0, 0]).is_none());

    let stamp = store.snapshot([4, 5, 6]).expect("la sección").stamp();
    assert_eq!(store.remove([4, 5, 6]), Ok(true));
    assert_eq!(store.revision(), 2);
    assert!(!store.is_current(&stamp));
    assert_eq!(store.remove([4, 5, 6]), Ok(false));
    assert_eq!(store.revision(), 2, "remove sin efecto no sube la revisión");
}

#[test]
fn snapshots_can_be_sent_to_workers() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<LightSnapshot>();
    assert_send_sync::<LightStore>();
}

#[test]
fn independent_stores_reject_foreign_stamps_at_equal_revisions() {
    let mut first = LightStore::new();
    let mut other = LightStore::new();
    let stamp = first.insert([0; 3], LightSection::dark()).unwrap();
    other
        .section_mut([0; 3])
        .unwrap()
        .set(0, 0, 0, cell(15, 0))
        .unwrap();
    let other_stamp = other.snapshot([0; 3]).unwrap().stamp();
    assert_eq!(stamp.section(), other_stamp.section());
    assert_eq!(stamp.revision(), other_stamp.revision());
    assert_ne!(stamp, other_stamp);
    assert!(first.is_current(&stamp));
    assert!(!other.is_current(&stamp));
    assert!(!first.is_current(&other_stamp));
}

#[test]
fn cloned_store_shares_payload_but_has_distinct_identity() {
    let mut original = LightStore::new();
    original.insert([0; 3], LightSection::dark()).unwrap();
    let mut fork = original.clone();
    let before = original.snapshot([0; 3]).unwrap();
    let fork_before = fork.snapshot([0; 3]).unwrap();
    assert!(Arc::ptr_eq(before.shared(), fork_before.shared()));
    assert!(!fork.is_current(&before.stamp()));
    original
        .section_mut([0; 3])
        .unwrap()
        .set(0, 0, 0, cell(1, 0))
        .unwrap();
    fork.section_mut([0; 3])
        .unwrap()
        .set(0, 0, 0, cell(2, 0))
        .unwrap();
    assert_eq!(original.revision(), fork.revision());
    assert!(!original.is_current(&fork.snapshot([0; 3]).unwrap().stamp()));
    assert_eq!(before.light().get(0, 0, 0).unwrap(), LightCell::DARK);
    assert_eq!(
        original
            .snapshot([0; 3])
            .unwrap()
            .light()
            .get(0, 0, 0)
            .unwrap(),
        cell(1, 0)
    );
    assert_eq!(
        fork.snapshot([0; 3]).unwrap().light().get(0, 0, 0).unwrap(),
        cell(2, 0)
    );
}

#[test]
fn exhausted_revisions_reject_mutations_without_changing_data() {
    let mut store = LightStore::new();
    store.revision = u64::MAX - 1;
    let stamp = store.insert([0; 3], LightSection::dark()).unwrap();
    assert_eq!(stamp.revision(), u64::MAX);
    let before = store.snapshot([0; 3]).unwrap();
    for section in [[0; 3], [1; 3]] {
        assert_eq!(
            store.insert(section, LightSection::dark()),
            Err(LightError::RevisionExhausted)
        );
        assert!(matches!(
            store.section_mut(section),
            Err(LightError::RevisionExhausted)
        ));
    }
    assert_eq!(store.remove([0; 3]), Err(LightError::RevisionExhausted));
    assert_eq!(store.remove([1; 3]), Ok(false));
    assert_eq!(store.len(), 1);
    assert_eq!(store.revision(), u64::MAX);
    assert!(store.is_current(&stamp));
    assert!(Arc::ptr_eq(
        before.shared(),
        store.snapshot([0; 3]).unwrap().shared()
    ));
}

#[test]
fn reload_and_store_recreation_never_revalidate_old_stamps() {
    let old = {
        let mut store = LightStore::new();
        store.insert([0; 3], LightSection::dark()).unwrap();
        let old = store.snapshot([0; 3]).unwrap();
        store.remove([0; 3]).unwrap();
        store.insert([0; 3], LightSection::dark()).unwrap();
        assert!(!store.is_current(&old.stamp()));
        old
    };
    let mut new_store = LightStore::new();
    new_store.insert([0; 3], LightSection::dark()).unwrap();
    assert_eq!(old.stamp().revision(), new_store.revision());
    assert!(!new_store.is_current(&old.stamp()));
    assert_eq!(old.light().get(0, 0, 0).unwrap(), LightCell::DARK);
}

#[test]
fn section_stamps_do_not_invalidate_on_unrelated_insertions() {
    let mut store = LightStore::new();
    store.insert([0, 0, 0], LightSection::dark()).unwrap();
    let a = store.section_stamp([0, 0, 0]).expect("luz presente");
    let global_a = store.snapshot([0, 0, 0]).unwrap().stamp();

    // Insertar otra sección sube la revisión global (is_current sigue conservador) pero
    // no el serial de A: un trabajo que solo usa A no muere por una columna ajena.
    store.insert([5, 0, 0], LightSection::dark()).unwrap();
    assert!(
        !store.is_current(&global_a),
        "la revisión global no se debilita"
    );
    assert!(store.is_section_current(&a), "el serial de A no cambia");
    assert_eq!(a.serial(), 1);

    // Editar A sí invalida su identidad, y solo la suya.
    let b = store.section_stamp([5, 0, 0]).expect("luz presente");
    store
        .section_mut([0, 0, 0])
        .unwrap()
        .set(0, 0, 0, cell(3, 0))
        .unwrap();
    assert!(!store.is_section_current(&a));
    assert!(
        store.is_section_current(&b),
        "B no depende del payload de A"
    );
    let a2 = store.section_stamp([0, 0, 0]).expect("luz presente");
    assert!(a2.serial() > a.serial());
    assert!(store.is_section_current(&a2));
}

#[test]
fn section_serial_is_the_global_revision_and_removals_leave_no_history() {
    let mut store = LightStore::new();
    store.insert([0; 3], LightSection::dark()).unwrap();
    let before = store.section_stamp([0; 3]).expect("luz presente");
    assert_eq!(before.serial(), 1, "primer insert = revisión 1");
    assert!(store.remove([0; 3]).unwrap());
    assert!(!store.is_section_current(&before), "quitada ya no vale");
    assert!(store.section_stamp([0; 3]).is_none());
    assert!(
        store.versions.is_empty(),
        "quitar borra la entrada; no queda historia por coordenada"
    );
    store.insert([0; 3], LightSection::dark()).unwrap();
    let after = store.section_stamp([0; 3]).expect("luz presente");
    assert_eq!(
        after.serial(),
        3,
        "reinsertar usa una revisión global nueva"
    );
    assert!(
        after.serial() > before.serial(),
        "reinsertar no reutiliza el serial de la vida anterior"
    );
    assert!(!store.is_section_current(&before));
    assert!(store.is_section_current(&after));

    // Un clon comparte el payload pero no la identidad del almacén.
    let clone = store.clone();
    assert!(!clone.is_section_current(&after));
    // Recrear un almacén con el mismo contenido tampoco revalida un stamp antiguo.
    let mut recreated = LightStore::new();
    recreated.insert([0; 3], LightSection::dark()).unwrap();
    assert_eq!(
        recreated.section_stamp([0; 3]).unwrap().serial(),
        1,
        "un almacén nuevo empieza su propio contador global"
    );
    assert!(!recreated.is_section_current(&after));

    // Muchos ciclos insertar/quitar no acumulan entradas de historial.
    let mut churn = LightStore::new();
    for coordinate in 0..64 {
        let section = [coordinate, 0, 0];
        churn.insert(section, LightSection::dark()).unwrap();
        churn.remove(section).unwrap();
    }
    assert!(churn.versions.is_empty());
    assert!(churn.is_empty());
    assert_eq!(churn.revision(), 128);
}

#[test]
fn revision_exhaustion_rejects_every_mutation_before_changing_data() {
    let mut store = LightStore::new();
    store.insert([0; 3], LightSection::dark()).unwrap();
    let before = store.snapshot([0; 3]).unwrap();
    store.revision = u64::MAX;

    assert!(matches!(
        store.section_mut([0; 3]),
        Err(LightError::RevisionExhausted)
    ));
    assert_eq!(
        store.insert([0; 3], LightSection::dark()),
        Err(LightError::RevisionExhausted)
    );
    assert_eq!(store.remove([0; 3]), Err(LightError::RevisionExhausted));
    assert_eq!(store.revision(), u64::MAX, "no se mutó nada");
    assert!(Arc::ptr_eq(
        before.shared(),
        store.snapshot([0; 3]).unwrap().shared()
    ));
}

#[test]
fn uniform_sections_share_one_payload_and_stay_copy_on_write() {
    let mut store = LightStore::new();
    let sky = LightSection::from_bytes(&[0x0F; LIGHT_BYTES]).unwrap();
    store.insert([0, 0, 0], sky.clone()).unwrap();
    store.insert([0, 1, 0], sky.clone()).unwrap();
    store.insert([0, 2, 0], LightSection::dark()).unwrap();
    let a = store.snapshot([0, 0, 0]).unwrap();
    let b = store.snapshot([0, 1, 0]).unwrap();
    assert!(Arc::ptr_eq(a.shared(), b.shared()));
    assert_eq!(store.len() * LIGHT_BYTES, 3 * LIGHT_BYTES);
    assert_eq!(store.physical_bytes(), 2 * LIGHT_BYTES);

    // Escribir en una sección compartida no toca a la otra.
    store
        .section_mut([0, 0, 0])
        .unwrap()
        .set(1, 2, 3, cell(4, 0))
        .unwrap();
    assert_eq!(store.snapshot([0, 1, 0]).unwrap().light(), &sky);
    assert_ne!(store.snapshot([0, 0, 0]).unwrap().light(), &sky);

    // Sin usuarios, el payload uniforme se suelta.
    drop((a, b));
    store.remove([0, 1, 0]).unwrap();
    store.remove([0, 2, 0]).unwrap();
    assert!(store.uniform.is_empty());
    assert_eq!(store.physical_bytes(), LIGHT_BYTES);
}
