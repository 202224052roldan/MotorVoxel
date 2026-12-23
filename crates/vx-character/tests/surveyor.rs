use vx_character::{
    asset::{Layer, Limits, Model},
    mesh::Outfit,
    motion::{Action, Animator, Motion},
};

const MODEL: &[u8] = include_bytes!("../assets/surveyor.json");
#[test]
fn local_resolution_and_layers() {
    let model = Model::parse(MODEL, Limits::default()).unwrap();
    assert_eq!(model.rig.bones().len(), 16);
    for grid in [12, 24, 48, 96] {
        let mesh = model
            .bake(Outfit {
                grid,
                layers: u16::MAX,
                skin: None,
                hand_only: false,
            })
            .unwrap();
        assert!(mesh
            .indices
            .iter()
            .all(|&i| (i as usize) < mesh.vertices.len()));
        assert_eq!(mesh.indices.len() % 6, 0);
        println!(
            "{} unidades, {} caras, {} B",
            grid,
            mesh.indices.len() / 6,
            mesh.vertices.len() * 16 + mesh.indices.len() * 4
        );
        let heights = mesh.vertices.iter().map(|v| {
            f32::from(v.position[1]) / 32. + model.rig.bones()[v.position[3] as usize].pivot[1]
        });
        let (lo, hi) = heights.fold((f32::MAX, f32::MIN), |(a, b), x| (a.min(x), b.max(x)));
        assert_eq!(lo, 0.);
        assert!((48.0..=60.).contains(&hi));
    }
    for layer in Layer::ALL {
        let mesh = model
            .bake(Outfit {
                grid: 48,
                layers: !layer.bit(),
                skin: None,
                hand_only: false,
            })
            .unwrap();
        assert!(!mesh.vertices.is_empty());
    }
}

#[test]
fn hand_tool_and_proportions() {
    let model = Model::parse(MODEL, Limits::default()).unwrap();
    let hand = |layers| {
        model
            .bake(Outfit {
                grid: 48,
                layers,
                skin: None,
                hand_only: true,
            })
            .unwrap()
    };
    let bare = hand(!Layer::Tool.bit());
    let tool = hand(u16::MAX);
    assert!(tool.indices.len() > bare.indices.len());
    assert!(tool.vertices.iter().all(|v| v.position[3] == 9));
    for height in [0.25, 1., 2., 4., 7.] {
        let mut a = Animator::new(&model.rig);
        for action in [
            Action::Place,
            Action::Micro,
            Action::Break,
            Action::Chisel,
            Action::Pickup,
            Action::Use,
            Action::Interact,
        ] {
            a.trigger(action);
            let m = Motion {
                height,
                speed: 4.3,
                target: Some(glam::Vec3::new(4., 1., 0.)),
                ..Motion::default()
            };
            for _ in 0..30 {
                a.advance(1. / 60., m, &model.rig, &model.clips, true);
                for (index, bone) in model.rig.bones().iter().enumerate().skip(1) {
                    let p = bone.parent.unwrap();
                    let expected = (glam::Vec3::from(bone.pivot)
                        - glam::Vec3::from(model.rig.bones()[p].pivot))
                    .length();
                    let delta = a.palette[index].w_axis - a.palette[p].w_axis;
                    assert!((delta.length() - expected).abs() < 1e-4);
                }
            }
            assert_eq!(a.action_weight(), 0.);
        }
    }
}
