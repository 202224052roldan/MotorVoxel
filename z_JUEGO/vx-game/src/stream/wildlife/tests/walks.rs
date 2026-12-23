use super::*;
use vx_core::sim::behavior::distance_sq;
use vx_core::sim::body::State;

#[test]
fn tras_la_captura_hay_reposo_paseo_y_olfateo_sin_otra_presa() {
    for species in ["wolf", "lynx"] {
        let mut sim = hunt_scene(&[("rabbit", 12), (species, 5)]);
        let mut caught = None;
        let mut distance = 0;
        let mut sniffed = false;
        for n in 1..=360 {
            let out = tick(&mut sim, n, &[]);
            // La parcela se despierta en su turno de la ronda de 25 ticks.
            let Some(hunter) = out.behaviors.last() else {
                continue;
            };
            let feet = out.bodies.last().unwrap().1.feet();
            if hunter.action.strike {
                caught = Some((n, feet));
            }
            if let Some((start, origin)) = caught {
                assert!(hunter.hunger < 10);
                assert_eq!(out.bodies.len(), 1);
                if n - start < 60 {
                    assert_eq!(feet, origin);
                } else {
                    distance = distance.max(distance_sq(feet, origin));
                    sniffed |= out.rabbits[0].sniffing;
                }
            }
        }
        assert!(distance > (B as u64).pow(2) && sniffed, "{species}");
    }
}

#[test]
fn lobos_se_reagrupan_y_linces_exploran_por_separado() {
    for species in ["wolf", "lynx"] {
        let mut sim = hunt_scene(&[(species, 9), (species, 21)]);
        let mut repeat = hunt_scene(&[(species, 9), (species, 21)]);
        let mut positions = Vec::new();
        for n in 1..=109 {
            let out = tick(&mut sim, n, &[]);
            let other = tick(&mut repeat, n, &[]);
            assert_eq!(out.bodies, other.bodies);
            assert_eq!(out.rabbits, other.rabbits);
            if n == 24 || n == 109 {
                positions.push([0, 1].map(|i| out.bodies[i].1.feet()));
            }
        }
        let [a, b] = positions[1];
        assert_ne!(positions[0][0], a);
        assert_ne!(positions[0][1], b);
        let d = distance_sq(a, b);
        assert!(d > 0);
        if species == "wolf" {
            assert!(d < (10 * B as u64).pow(2), "{positions:?}");
            // Comprobar una vuelta completa en terreno libre, incluso sin presas.
            let mut last = a;
            for n in 110..=109 + 8 * 132 {
                sim.run_phase(Phase::Entities, n, &[]);
                if (n - 109).is_multiple_of(132) {
                    let now = sim.publish(n).bodies[0].1.feet();
                    assert_ne!(now, last, "patrulla inmóvil en el tick {n}");
                    last = now;
                }
            }
        } else {
            // El destino del primer lince no depende de que haya otro cerca.
            let mut solo = hunt_scene(&[(species, 9)]);
            run(&mut solo, 109);
            assert_eq!(solo.publish(109).bodies[0].1.feet(), a);
        }
    }
}

#[test]
fn el_conejo_curiosea_sin_gastar_pasto_y_el_hambre_o_peligro_interrumpen() {
    for danger in [false, true] {
        let mut sim = hunt_scene(&[("rabbit", 16)]);
        let mut walked = false;
        let mut sniffed = false;
        for n in 1..=180 {
            let out = tick(&mut sim, n, &[]);
            if let Some((id, body)) = out.bodies.first() {
                walked |= body.velocity() != [0; 3];
                if out.rabbits[0].sniffing {
                    sniffed = true;
                    assert!(capture(&mut sim).food.empty.is_empty());
                    let cmd = if danger {
                        Cmd::Observer(body.feet())
                    } else {
                        Cmd::Body(BodyCommand::Hunger(*id, 60))
                    };
                    let next = tick(&mut sim, n + 1, &[cmd]);
                    assert!(!next.rabbits[0].sniffing);
                    let s = &next.behaviors[0];
                    assert_eq!(
                        s.profile.behavior.as_ref().unwrap().states[s.mind.unwrap().state()],
                        if danger { "huir" } else { "buscar" }
                    );
                    break;
                }
            }
        }
        assert!(walked && sniffed);
    }
}

#[test]
fn paseo_no_se_lanza_al_vacio_ni_al_agua_ni_a_una_seccion_ausente() {
    for outside in [AIR, WATER] {
        let terrain = Section::from_fn(|x, y, z| {
            if x == 31 && z == 16 {
                if y == 0 {
                    GRASS
                } else {
                    AIR
                }
            } else if y <= 1 {
                outside
            } else {
                AIR
            }
        });
        let mut sim = start(hunt_population(&[("lynx", 31)]), terrain);
        for n in 1..=360 {
            let out = tick(&mut sim, n, &[]);
            if n >= 25 {
                let body = out.bodies[0].1;
                assert_eq!(body.state(), State::Grounded);
                assert!(!body.touched_water());
                assert_eq!(body.feet()[1], B);
            }
        }
    }
}
