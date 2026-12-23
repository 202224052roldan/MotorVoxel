//! AG-2 por la ruta jugable de rotura de bloques enteros y el hilo de simulación.

use super::*;
use std::time::{Duration, Instant};
use vx_core::gen::hydro::network::{NetworkParams, RiverNetwork};

#[test]
#[ignore = "hornea la red 1024 del juego y ejecuta el hilo de simulación a 20 Hz"]
fn ag2_romper_orillas_en_clasico() {
    let kind = WorldKind::VerticalBiomes;
    let seed = 20261027;
    let layer = Arc::new(RiverNetwork::bake(kind, seed, NetworkParams::default())).terrain_layer();
    // Orilla normal, acantilado de 56 bloques y brecha seca junto a una caída interna.
    for cell in [
        [8036, 399, -28566],
        [19949, 540, 31051],
        [-24740, 395, 21483],
    ] {
        let [x, y, z]: [i32; 3] = cell;
        let mut s = Streamer::new_lit_with_hydro(1, kind, seed, 1, Some(layer.clone()));
        let (cx, cz) = (x.div_euclid(32), z.div_euclid(32));
        for sx in cx - 1..=cx + 1 {
            for sz in cz - 1..=cz + 1 {
                let column = vx_core::gen::generate_column_with(kind, sx, sz, seed, Some(&*layer));
                for (i, sec) in column.into_iter().enumerate() {
                    s.loaded
                        .insert([sx, kind.sy_min() + i as i32, sz], Arc::new(sec));
                }
                s.loaded_cols.insert([sx, sz]);
            }
        }
        s.enable_water(&mut p54_image::backend()).unwrap();
        let (args, _) = crate::parse_args_with(
            ["vx-game", "--no-menu", "--vertical-classic", "--water"]
                .map(String::from)
                .to_vec(),
            &Default::default(),
        );
        let mut app = crate::App::new(args);
        app.hotbar = crate::inventory::Hotbar::empty();
        let eye = [x as f32 + 0.5, y as f32 + 1.9, z as f32 + 0.5];
        app.last_camera.eye = eye;
        app.look = glam::Vec3::new(eye[0], y as f32 + 0.5, eye[2]);
        let down = [0., -1., 0.];
        assert_eq!(s.select_shape_within(eye, down, 7.).unwrap().voxel, cell);
        assert_eq!(s.water_at(cell), 0);
        app.streamer = Some(s);
        app.break_selected("AG-2");
        let s = app.streamer.as_mut().unwrap();
        assert!(s.select_shape_within(eye, down, 1.8).is_none());
        let start = Instant::now();
        let mut ack = None;
        loop {
            s.sim_update();
            let (blocks, divergences, pending) = s.block_stats();
            assert_eq!(divergences, 0);
            if let Some(info) = s
                .sim_report()
                .filter(|_| pending == 0 && blocks.sequence > 0)
            {
                let confirmed = *ack.get_or_insert(info.tick);
                if info.tick >= confirmed + 2 && !s.water_active() {
                    let ticks = info.tick - confirmed + 1;
                    println!(
                        "orilla {cell:?}, {ticks} ticks, {} pasos",
                        s.water_stats().steps
                    );
                    assert_ne!(s.water_at(cell), 0, "orilla seca {cell:?}");
                    assert!(ticks < 40, "orilla {cell:?} tardó {ticks} ticks");
                    break;
                }
            }
            assert!(start.elapsed() < Duration::from_secs(15), "orilla {cell:?}");
            std::thread::sleep(Duration::from_millis(3));
        }
    }
}
