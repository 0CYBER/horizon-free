//! Real rocket tick coverage for impact payloads and canceled explosions.
use super::*;
use crate::game::native_projectiles::impact_probe::{Action, point, with_probe};
use horizon_client::mobs::Mob;

fn launch(game: &mut Game<'_>, lifetime: i32) {
    let mut r = Rocket::remote(71, Vec3::new(0.5, 64.5, 0.5), Vec3::new(4.0, 0.0, 0.0));
    r.angled = true;
    r.owner = Some(Who::Player);
    r.left_owner = true;
    r.lifetime = lifetime;
    r.explosions.push(FireworkExplosion::default());
    game.rockets.push(r);
}

#[test]
#[ignore = "daily"]
fn rocket_hits_report_geometry_and_cancellation_skips_the_explosion() {
    for entity in [false, true] {
        for action in [Action::Allow, Action::Cancel] {
            with_probe(action, true, |game, observed| {
                if entity {
                    let kind = game.res.mob_types().get("minecraft:pig").unwrap().clone();
                    game.mobs
                        .push(Mob::new(72, kind, Vec3::new(3.0, 64.0, 0.5), 0.0));
                } else {
                    let stone = game
                        .pack
                        .assets
                        .registry
                        .default_state("minecraft:stone")
                        .unwrap();
                    game.world.set(2, 64, 0, stone).unwrap();
                }
                launch(game, 100);
                game.tick_rockets();
                let hits = observed.hits.lock().unwrap();
                assert_eq!(hits.len(), 1);
                let hit = &hits[0];
                assert_eq!(hit.projectile, 71);
                assert_eq!(hit.kind, "minecraft:firework_rocket");
                assert_eq!(hit.owner, 7);
                assert_eq!(hit.dimension, "minecraft:overworld");
                if entity {
                    assert_eq!(hit.entity, Some(72));
                    assert_eq!(hit.entity_kind, "minecraft:pig");
                    point(hit.at, [2.55, 64.5, 0.5]);
                } else {
                    assert_eq!(hit.entity, None);
                    assert_eq!(hit.block, [2, 64, 0]);
                    assert_eq!(hit.face, [-1, 0, 0]);
                    point(hit.at, [2.0, 64.5, 0.5]);
                }
                if matches!(action, Action::Cancel) {
                    assert_eq!(game.rockets.len(), 1);
                    assert!(game.entity(71).is_some());
                    assert_eq!(game.rockets[0].life, 1);
                    if entity {
                        assert_eq!(game.mobs[0].health, 10.0);
                    }
                } else {
                    assert!(game.rockets.is_empty());
                    if entity {
                        assert!(game.mobs[0].health < 10.0);
                    }
                }
            });
        }
    }
}

#[test]
#[ignore = "daily"]
fn rockets_skip_misses_deflections_and_a_closed_gate_but_keep_lifetime_expiry() {
    for case in 0..5 {
        let action = if case == 4 {
            Action::Allow
        } else {
            Action::Cancel
        };
        with_probe(action, case != 2, |game, observed| {
            if case == 1 {
                let kind = game
                    .res
                    .mob_types()
                    .get("minecraft:breeze")
                    .unwrap()
                    .clone();
                game.mobs
                    .push(Mob::new(72, kind, Vec3::new(3.0, 64.0, 0.5), 0.0));
            } else if case >= 2 {
                let stone = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:stone")
                    .unwrap();
                game.world.set(2, 64, 0, stone).unwrap();
            }
            launch(game, if case >= 3 { 0 } else { 100 });
            if case == 4 {
                // A plain rocket still reports its block hit, but does not
                // explode on that hit even when it is allowed.
                game.rockets[0].explosions.clear();
                game.rockets[0].lifetime = 100;
            }
            game.tick_rockets();
            assert_eq!(observed.hits.lock().unwrap().len(), usize::from(case >= 3));
            match case {
                1 => {
                    assert_eq!(game.rockets.len(), 1);
                    assert_eq!(game.rockets[0].velocity.x, -2.0);
                }
                2 | 3 => assert!(game.rockets.is_empty()),
                _ => assert_eq!(game.rockets.len(), 1),
            }
        });
    }
}

/// `FireworkRocketEntity.tick`: the accelerated movement is restored
/// (`setDeltaMovement(movement2)`) even when the move hit a wall, so a
/// plain rocket scraped along one keeps its 1.15 horizontal factor.
#[test]
#[ignore = "daily"]
fn a_rocket_keeps_its_accelerated_motion_after_hitting_a_wall() {
    with_probe(Action::Allow, true, |game, _observed| {
        let stone = game
            .pack
            .assets
            .registry
            .default_state("minecraft:stone")
            .unwrap();
        game.world.set(2, 64, 0, stone).unwrap();
        let mut r = Rocket::remote(71, Vec3::new(0.5, 64.5, 0.5), Vec3::new(2.0, 0.0, 0.0));
        r.owner = Some(Who::Player);
        r.left_owner = true;
        game.rockets.push(r);
        game.tick_rockets();
        assert_eq!(
            game.rockets.len(),
            1,
            "a plain rocket flies on past the wall"
        );
        let v = game.rockets[0].velocity;
        assert!((v.x - 2.3).abs() < 1e-9, "{v:?}");
        assert!((v.y - 0.04).abs() < 1e-12, "{v:?}");
        assert_eq!(v.z, 0.0);
    });
}

/// `Projectile.lastDeflectedBy`: a breeze turns a rocket back once. Thrown
/// at the same breeze again the rocket passes through — no second reverse,
/// no further draw from its random, no `onHit`.
#[test]
#[ignore = "daily"]
fn a_rocket_is_not_deflected_twice_by_the_same_breeze() {
    with_probe(Action::Allow, true, |game, observed| {
        let kind = game
            .res
            .mob_types()
            .get("minecraft:breeze")
            .unwrap()
            .clone();
        game.mobs
            .push(Mob::new(72, kind, Vec3::new(3.0, 64.0, 0.5), 0.0));
        launch(game, 100);
        game.tick_rockets();
        assert_eq!(game.rockets.len(), 1);
        assert_eq!(game.rockets[0].velocity.x, -2.0, "turned back once");
        let after_first = game.rockets[0].random.clone().next_float();

        // The same rocket, thrown at the same breeze again.
        game.rockets[0].position = Vec3::new(0.5, 64.5, 0.5);
        game.rockets[0].velocity = Vec3::new(4.0, 0.0, 0.0);
        game.tick_rockets();
        assert_eq!(game.rockets.len(), 1, "no onHit discard");
        assert_eq!(
            game.rockets[0].velocity.x, 4.0,
            "not deflected a second time"
        );
        assert_eq!(
            game.rockets[0].random.clone().next_float(),
            after_first,
            "no second draw from the rocket's random"
        );
        assert_eq!(observed.hits.lock().unwrap().len(), 0);
    });
}

/// `Projectile.hitTargetOrDeflectSelf` on a rocket hitting Breezes: the
/// first hit reverses it (one draw, the yaw turning), a repeat hit on the
/// same breeze still reports the deflection but turns and draws nothing.
#[test]
#[ignore = "run by tools/test_firework_deflect_parity.py"]
fn firework_deflect_parity_fixture() {
    use horizon_core::random::{EntityRandom, LegacyRandom, RandomSource};
    use std::io::Write;
    let input =
        std::fs::read_to_string(std::env::var("HORIZON_FIREWORK_DEFLECT_INPUT").unwrap()).unwrap();
    let mut out =
        std::fs::File::create(std::env::var("HORIZON_FIREWORK_DEFLECT_OUTPUT").unwrap()).unwrap();
    for line in input.lines() {
        let parts: Vec<_> = line.split_whitespace().collect();
        let seed: i64 = parts[0].parse().unwrap();
        let yaw: f32 = parts[1].parse().unwrap();
        let mut r = Rocket::remote(
            71,
            Vec3::ZERO,
            Vec3::new(
                parts[2].parse().unwrap(),
                parts[3].parse().unwrap(),
                parts[4].parse().unwrap(),
            ),
        );
        r.random = EntityRandom::own(LegacyRandom::new(seed));
        r.rotation = [yaw, 0.0];
        let mut old_yaw = yaw;
        let mut trace = Vec::new();
        for target in &parts[5..] {
            let id: u32 = target.parse::<u32>().unwrap() + 10;
            let turned = r.deflect_reverse(id);
            let sounds = i32::from(turned.is_some());
            // A repeat hit on the same breeze returns the deflection
            // without deflecting again (`hitTargetOrDeflectSelf`).
            let deflection = if turned.is_some() || r.last_deflected_by == Some(id) {
                "REVERSE"
            } else {
                "NONE"
            };
            if let Some(rotation) = turned {
                r.rotation[0] += rotation;
                old_yaw += rotation;
            }
            trace.push(format!(
                "{:016x},{:016x},{:016x}:{:08x}:{:08x}:{sounds}:{deflection}",
                r.velocity.x.to_bits(),
                r.velocity.y.to_bits(),
                r.velocity.z.to_bits(),
                r.rotation[0].to_bits(),
                old_yaw.to_bits(),
            ));
        }
        trace.push(format!(
            "next:{:08x}",
            r.random.clone().next_float().to_bits()
        ));
        writeln!(out, "{}", trace.join(" ")).unwrap();
    }
}

/// `FireworkRocketEntity.tick` free flight against a wall: the accelerated
/// motion is restored after the move even when the wall stopped it.
#[test]
#[ignore = "run by tools/test_firework_deflect_parity.py"]
fn firework_wall_parity_fixture() {
    use std::io::Write;
    let input =
        std::fs::read_to_string(std::env::var("HORIZON_FIREWORK_WALL_INPUT").unwrap()).unwrap();
    let mut out =
        std::fs::File::create(std::env::var("HORIZON_FIREWORK_WALL_OUTPUT").unwrap()).unwrap();
    for line in input.lines() {
        let p: Vec<_> = line.split_whitespace().collect();
        let wall_x: i32 = p[0].parse().unwrap();
        let mut rocket = Rocket::remote(
            71,
            Vec3::new(
                p[2].parse().unwrap(),
                p[3].parse().unwrap(),
                p[4].parse().unwrap(),
            ),
            Vec3::new(
                p[5].parse().unwrap(),
                p[6].parse().unwrap(),
                p[7].parse().unwrap(),
            ),
        );
        rocket.horizontal_collision = p[1] == "1";
        rocket.owner = Some(Who::Player);
        rocket.left_owner = true;
        rocket.lifetime = 100;
        with_probe(Action::Allow, true, |game, _observed| {
            let stone = game
                .pack
                .assets
                .registry
                .default_state("minecraft:stone")
                .unwrap();
            game.world.set(wall_x, 64, 0, stone).unwrap();
            game.rockets.push(rocket);
            game.tick_rockets();
            assert_eq!(
                game.rockets.len(),
                1,
                "a plain rocket flies on past the wall"
            );
            let r = &game.rockets[0];
            writeln!(
                out,
                "{:016x},{:016x},{:016x}:{:016x},{:016x},{:016x}:{}",
                r.position.x.to_bits(),
                r.position.y.to_bits(),
                r.position.z.to_bits(),
                r.velocity.x.to_bits(),
                r.velocity.y.to_bits(),
                r.velocity.z.to_bits(),
                i32::from(r.horizontal_collision),
            )
            .unwrap();
        });
    }
}
