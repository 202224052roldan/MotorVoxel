use super::*;
use Kind::{Belt, Chest, Core, Gear, Mill, Motor, Shaft};

fn assert_send_sync<T: Send + Sync>() {}

fn chain() -> Factory {
    let mut factory = Factory::default();
    for (index, kind) in [Motor, Shaft, Gear, Mill, Belt, Chest]
        .into_iter()
        .enumerate()
    {
        factory.insert([index as i32, 0, 0], kind).unwrap();
    }
    factory
}

fn alt_recipe() -> Recipe {
    Recipe {
        input: STONE,
        output: SAND,
        input_amount: 2,
        output_amount: 3,
        energy: 4,
        duration_ticks: 7,
        capacity: 50,
    }
}

fn with_recipe(recipe: Recipe) -> Factory {
    let mut factory = Factory::default();
    factory.set_recipe(recipe).unwrap();
    for (index, kind) in [Motor, Shaft, Gear, Mill, Belt, Chest]
        .into_iter()
        .enumerate()
    {
        factory.insert([index as i32, 0, 0], kind).unwrap();
    }
    factory
}

#[test]
fn part_limit_is_expanded() {
    assert_eq!(MAX_PARTS, 16_384);
}

#[test]
fn default_recipe_and_validation_limits() {
    let base = Recipe::default();
    assert_eq!(
        base,
        Recipe {
            input: STONE,
            output: SAND,
            input_amount: 1,
            output_amount: 1,
            energy: 1,
            duration_ticks: CYCLE_TICKS as u16,
            capacity: CAPACITY,
        }
    );
    assert_eq!(base.validate(), Ok(()));

    let maximum = Recipe {
        input: crate::GRAVEL,
        output: crate::block_id(8, 0),
        input_amount: 16_384,
        output_amount: 16_384,
        energy: 16_384,
        duration_ticks: u16::MAX,
        capacity: 16_384,
    };
    assert_eq!(maximum.validate(), Ok(()));

    let invalid = [
        Recipe {
            capacity: 0,
            ..base
        },
        Recipe {
            capacity: 16_385,
            ..base
        },
        Recipe {
            input_amount: 0,
            ..base
        },
        Recipe {
            input_amount: base.capacity + 1,
            ..base
        },
        Recipe {
            output_amount: 0,
            ..base
        },
        Recipe {
            output_amount: base.capacity + 1,
            ..base
        },
        Recipe { energy: 0, ..base },
        Recipe {
            energy: base.capacity + 1,
            ..base
        },
        Recipe {
            duration_ticks: 0,
            ..base
        },
        Recipe { input: AIR, ..base },
        Recipe {
            output: AIR,
            ..base
        },
        Recipe {
            input: u16::MAX,
            ..base
        },
        Recipe {
            output: crate::block_id(200, 0),
            ..base
        },
    ];
    for recipe in invalid {
        assert!(recipe.validate().is_err(), "{recipe:?}");
    }
}

#[test]
fn set_recipe_only_changes_an_empty_factory() {
    let alt = alt_recipe();
    let mut factory = Factory::default();
    assert_eq!(factory.recipe(), Recipe::default());
    assert!(factory.set_recipe(alt).is_ok());
    assert_eq!(factory.recipe(), alt);
    assert!(factory.set_recipe(alt).is_ok());

    factory.input = 1;
    let other = Recipe {
        output_amount: 4,
        ..alt
    };
    assert!(factory.set_recipe(other).is_err());
    assert_eq!(factory.recipe(), alt);
    assert!(factory.set_recipe(alt).is_ok());
    assert_eq!(factory.input, 1);

    let mut invalid = Factory::default();
    assert!(invalid.set_recipe(Recipe { capacity: 0, ..alt }).is_err());
    assert_eq!(invalid.recipe(), Recipe::default());

    let mut occupied = with_recipe(alt);
    assert!(occupied.set_recipe(alt).is_ok());
    assert!(occupied.set_recipe(Recipe { energy: 5, ..alt }).is_err());
    assert_eq!(occupied.recipe(), alt);
    assert_eq!(occupied.parts().len(), 6);
}

#[test]
fn remote_and_derived_counters_survive_edits_and_decode() {
    assert_send_sync::<Factory>();
    let mut factory = chain();
    assert!(!factory.remote());
    factory.insert([0, 0, 1], Core).unwrap();
    factory.insert([5, 1, 0], Core).unwrap();
    assert!(factory.remote());
    assert_eq!(factory.remove([0, 0, 1]), Some(Core));
    assert!(factory.remote());
    assert_eq!(factory.remove([5, 1, 0]), Some(Core));
    assert!(!factory.remote());

    let encoded = factory.encode();
    let mut decoded = Factory::decode(&encoded).unwrap();
    assert_eq!(decoded, factory);
    assert!(!decoded.remote());
    assert!(decoded.insert([0, 1, 0], Motor).is_err());
    decoded.insert([0, 0, 1], Core).unwrap();
    let mut decoded = Factory::decode(&decoded.encode()).unwrap();
    assert!(decoded.remote());
    assert_eq!(decoded.remove([0, 0, 1]), Some(Core));
    assert!(!decoded.remote());

    let mut alt = with_recipe(alt_recipe());
    alt.insert([0, 0, 1], Core).unwrap();
    let encoded = alt.encode();
    assert!(encoded.starts_with("VXF2;"));
    let mut decoded = Factory::decode(&encoded).unwrap();
    assert_eq!(decoded.recipe(), alt_recipe());
    assert!(decoded.remote());
    assert!(decoded.insert([0, 1, 0], Motor).is_err());
    assert_eq!(decoded.remove([0, 0, 1]), Some(Core));
    assert!(!decoded.remote());

    let mut motor = chain();
    assert_eq!(motor.remove([0, 0, 0]), Some(Motor));
    assert!(motor.insert([0, 0, 0], Motor).is_ok());
    assert!(motor.insert([4, 1, 0], Motor).is_err());
}

#[test]
fn vxf2_round_trips_alternative_recipe_and_large_capacity() {
    let mut factory = with_recipe(alt_recipe());
    factory.input = 5;
    factory.fuel = 9;
    factory.output = 1;
    factory.progress = 3;
    let text = factory.encode();
    assert!(text.starts_with("VXF2;"));
    assert!(text.is_ascii());
    assert!(!text.contains("|"));
    assert!(!text.contains("\n"));
    assert!(!text.contains("\r"));
    let restored = Factory::decode(&text).unwrap();
    assert_eq!(restored, factory);
    assert_eq!(restored.recipe(), alt_recipe());
    assert_eq!(restored.encode(), text);
    assert!(Factory::decode(&text.replacen("VXF2", "VXF1", 1)).is_err());

    let big = Recipe {
        input_amount: 4,
        output_amount: 5,
        energy: 2,
        duration_ticks: 30,
        capacity: 4096,
        ..Recipe::default()
    };
    let mut factory = with_recipe(big);
    factory.input = 3000;
    factory.fuel = 4000;
    factory.output = 1500;
    factory.progress = 12;
    let text = factory.encode();
    assert!(text.starts_with("VXF2;"));
    let restored = Factory::decode(&text).unwrap();
    assert_eq!(restored, factory);
    assert_eq!(restored.recipe(), big);
    assert!(restored.input > CAPACITY);
    assert!(restored.fuel > CAPACITY);
    assert!(restored.output > CAPACITY);
}

#[test]
fn vxf2_decode_validates_recipe_and_state() {
    let mut factory = with_recipe(alt_recipe());
    factory.input = 5;
    factory.fuel = 9;
    factory.output = 1;
    factory.progress = 3;
    let text = factory.encode();
    assert!(Factory::decode(&text).is_ok());

    let input_field = format!("recipe_input={STONE}");
    let output_field = format!("recipe_output={SAND}");
    let cases = [
        ("recipe_capacity=50", "recipe_capacity=0"),
        ("recipe_capacity=50", "recipe_capacity=16385"),
        ("recipe_input_amount=2", "recipe_input_amount=0"),
        ("recipe_input_amount=2", "recipe_input_amount=51"),
        ("recipe_output_amount=3", "recipe_output_amount=0"),
        ("recipe_output_amount=3", "recipe_output_amount=51"),
        ("recipe_energy=4", "recipe_energy=0"),
        ("recipe_energy=4", "recipe_energy=51"),
        ("recipe_duration_ticks=7", "recipe_duration_ticks=0"),
        (input_field.as_str(), "recipe_input=0"),
        (output_field.as_str(), "recipe_output=65535"),
    ];
    for (old, new) in cases {
        let bad = text.replacen(old, new, 1);
        assert_ne!(bad, text, "no se encontró {old}");
        assert!(Factory::decode(&bad).is_err(), "{old} -> {new}");
    }

    let mut bad = factory.clone();
    bad.input = 51;
    assert!(Factory::decode(&bad.encode()).is_err());
    let mut bad = factory.clone();
    bad.fuel = 51;
    assert!(Factory::decode(&bad.encode()).is_err());
    let mut bad = factory.clone();
    bad.output = 51;
    assert!(Factory::decode(&bad.encode()).is_err());
    let mut bad = factory.clone();
    bad.progress = 7;
    assert!(Factory::decode(&bad.encode()).is_err());
}

#[test]
fn advance_consumes_and_produces_recipe_amounts() {
    let mut factory = with_recipe(alt_recipe());
    factory.input = 5;
    factory.fuel = 9;
    factory.advance(6);
    assert_eq!(
        (
            factory.input,
            factory.fuel,
            factory.output,
            factory.progress
        ),
        (5, 9, 0, 6)
    );
    assert!(factory.running());
    assert_eq!(factory.status(), "en marcha");
    factory.advance(1);
    assert_eq!(
        (
            factory.input,
            factory.fuel,
            factory.output,
            factory.progress
        ),
        (3, 5, 3, 0)
    );
    factory.advance(7);
    assert_eq!(
        (
            factory.input,
            factory.fuel,
            factory.output,
            factory.progress
        ),
        (1, 1, 6, 0)
    );
    assert!(!factory.running());
    assert_eq!(factory.status(), "sin combustible");
    factory.advance(10_000);
    assert_eq!(
        (
            factory.input,
            factory.fuel,
            factory.output,
            factory.progress
        ),
        (1, 1, 6, 0)
    );

    let mut bulk = with_recipe(alt_recipe());
    bulk.input = 20;
    bulk.fuel = 20;
    let mut steps = bulk.clone();
    bulk.advance(23);
    for _ in 0..23 {
        steps.advance(1);
    }
    assert_eq!(bulk, steps);

    let mut maximum = with_recipe(alt_recipe());
    maximum.input = 5;
    maximum.fuel = 9;
    let mut expected = maximum.clone();
    expected.advance(14);
    maximum.advance(u64::MAX);
    assert_eq!(maximum, expected);
    assert_eq!(
        (
            maximum.input,
            maximum.fuel,
            maximum.output,
            maximum.progress
        ),
        (1, 1, 6, 0)
    );
}

#[test]
fn thresholds_and_ticks_until_blocked_use_recipe_amounts() {
    let mut factory = with_recipe(alt_recipe());
    factory.input = 2;
    factory.fuel = 4;
    assert!(factory.running());
    assert_eq!(factory.ticks_until_blocked(), Some(7));

    factory.input = 1;
    assert_eq!(factory.status(), "sin entrada");
    assert!(!factory.running());
    assert_eq!(factory.ticks_until_blocked(), None);

    factory.input = 2;
    factory.fuel = 3;
    assert_eq!(factory.status(), "sin combustible");
    assert_eq!(factory.ticks_until_blocked(), None);

    factory.fuel = 4;
    factory.output = 48;
    assert_eq!(factory.status(), "salida llena");
    assert!(!factory.running());
    assert_eq!(factory.ticks_until_blocked(), None);

    factory.output = 47;
    assert_eq!(factory.ticks_until_blocked(), Some(7));

    factory.output = 0;
    factory.input = 4;
    factory.fuel = 8;
    factory.progress = 4;
    assert_eq!(factory.ticks_until_blocked(), Some(10));
    factory.advance(10);
    assert_eq!(
        (
            factory.input,
            factory.fuel,
            factory.output,
            factory.progress
        ),
        (0, 0, 6, 0)
    );

    let mut blocked = with_recipe(alt_recipe());
    blocked.input = 2;
    blocked.fuel = 4;
    blocked.remove([4, 0, 0]);
    assert_eq!(blocked.ticks_until_blocked(), None);
    assert!(!blocked.running());

    let mut defaults = chain();
    defaults.input = CAPACITY;
    defaults.fuel = CAPACITY;
    assert_eq!(defaults.ticks_until_blocked(), Some(144_000));
    defaults.progress = 50;
    defaults.input = 2;
    defaults.fuel = 2;
    assert_eq!(defaults.ticks_until_blocked(), Some(150));
}

#[test]
fn vxf2_save_mid_cycle_resumes_like_continuous() {
    let mut original = with_recipe(alt_recipe());
    original.input = 9;
    original.fuel = 12;
    original.advance(10);
    assert_eq!(
        (
            original.input,
            original.fuel,
            original.output,
            original.progress,
        ),
        (7, 8, 3, 3)
    );
    let saved = original.encode();
    assert!(saved.starts_with("VXF2;"));
    let restored = Factory::decode(&saved).unwrap();
    assert_eq!(restored, original);
    let mut continuous = original;
    continuous.advance(90);
    let mut resumed = restored;
    resumed.advance(90);
    assert_eq!(resumed, continuous);
    assert_eq!(resumed.recipe(), alt_recipe());
}
