use crate::game::Game;

fn with_game(test: impl FnOnce(&mut Game<'_>)) {
    super::with_effect_game(205, None, test);
}
fn pig(game: &Game<'_>, n: i32) -> usize {
    super::effect_pig(game, 205, n)
}
fn health(game: &Game<'_>, n: i32) -> f32 {
    game.mobs[pig(game, n)].health
}
fn boost(game: &Game<'_>, n: i32) -> Option<(i32, i32)> {
    let i = pig(game, n);
    game.mobs[i]
        .extra
        .effects
        .iter()
        .find(|e| e.id == "minecraft:health_boost")
        .map(|e| (e.duration, e.amplifier))
}

/// Expected values from the official 26.3 server: Health Boost II adds 8
/// to max_health without healing; Instant Health heals up to it on the next
/// tick; removing the effect (`/effect clear`, or running out) clamps
/// Health to the maximum without it (LivingEntity.onAttributeUpdated).
#[test]
#[ignore = "daily"]
fn health_boost_heals_to_its_maximum_and_clamps_when_it_goes() {
    with_game(|game| {
        // name, UUID word, Health, setup
        let cases: [(&str, i32, f32, &[&str]); 5] = [
            (
                "boost",
                1,
                10.0,
                &["effect give @e[tag=T,limit=1] minecraft:health_boost 100 1"],
            ),
            (
                "expiry",
                2,
                10.0,
                &["effect give @e[tag=T,limit=1] minecraft:health_boost 2 1"],
            ),
            ("noboost", 3, 10.0, &[]),
            ("heal", 5, 5.0, &[]),
            (
                "base",
                6,
                10.0,
                &["attribute @e[tag=T,limit=1] minecraft:max_health base set 14"],
            ),
        ];
        for (name, n, h, setup) in cases {
            let tag = format!("h205_{name}");
            assert!(game.run_command(&format!(
                "summon minecraft:pig {}.5 200 4.5 {{UUID:[I;205,0,0,{n}],Tags:[\"{tag}\"],PersistenceRequired:1b,Silent:1b,NoAI:1b,Health:{h}f}}",
                2 * n
            )));
            for c in setup {
                assert!(game.run_command(&c.replace('T', &tag)), "{name}: {c}");
            }
        }
        // Setup controls: the effect is there, nothing healed on the add.
        assert_eq!(boost(game, 1), Some((2000, 1)));
        assert_eq!(boost(game, 2), Some((40, 1)));
        for (_, n, h, _) in cases {
            assert_eq!(health(game, n), h, "UUID {n}: no heal on the add");
        }
        for (name, ..) in cases {
            let level = if name == "heal" { 0 } else { 1 };
            assert!(game.run_command(&format!(
                "effect give @e[tag=h205_{name},limit=1] minecraft:instant_health 1 {level}"
            )));
        }
        game.tick_world(true).unwrap();
        // The one tick: the boosts counted down once.
        assert_eq!(boost(game, 1), Some((1999, 1)), "the mobs ticked once");
        let mut failures = Vec::new();
        let check = |game: &Game<'_>,
                     failures: &mut Vec<String>,
                     phase: &str,
                     expected: [(i32, f32); 5]| {
            for (n, h) in expected {
                if health(game, n) != h {
                    failures.push(format!(
                        "{phase}: UUID {n} Health {}, expected {h}",
                        health(game, n)
                    ));
                }
            }
        };
        check(
            game,
            &mut failures,
            "healed",
            [(1, 18.0), (2, 18.0), (3, 10.0), (5, 9.0), (6, 14.0)],
        );
        assert!(game.run_command("effect clear @e[tag=h205_boost,limit=1] minecraft:health_boost"));
        check(
            game,
            &mut failures,
            "cleared",
            [(1, 10.0), (2, 18.0), (3, 10.0), (5, 9.0), (6, 14.0)],
        );
        for _ in 0..40 {
            game.tick_world(true).unwrap();
        }
        if boost(game, 2).is_some() {
            failures.push("expiry: the effect did not run out in 40 ticks".into());
        }
        check(
            game,
            &mut failures,
            "expired",
            [(1, 10.0), (2, 10.0), (3, 10.0), (5, 9.0), (6, 14.0)],
        );
        assert!(failures.is_empty(), "mob health boost: {failures:#?}");
    });
}

/// Sulfur cube sizing writes an attribute base (`set_size` -> `set_base`),
/// so Health Boost adds to that base without healing, as in the command
/// parity corpus. Taming still owns the wolf's cached maximum outside the
/// model; that maximum and its current health remain unchanged.
#[test]
#[ignore = "daily"]
fn health_boost_adds_to_size_attributes_and_keeps_the_tame_maximum() {
    with_game(|game| {
        // tag, UUID word, summon, amplifier
        let cases = [
            // size 3: attribute base and cache 12; Health Boost II adds 8
            ("h205_cube", 20, "sulfur_cube 4.5 200 8.5 {Size:2", 1),
            // size 5: attribute base and cache 20; Health Boost II adds 8
            ("h205_cube_equal", 22, "sulfur_cube 6.5 200 8.5 {Size:4", 1),
            // tame: max-health base 40; Health Boost II adds 8
            ("h205_wolf", 21, "wolf 8.5 200 8.5 {", 1),
            // tame: Health Boost VIII adds 32 to the tame base
            ("h205_wolf_equal", 23, "wolf 10.5 200 8.5 {", 7),
        ];
        let mut ids = Vec::new();
        for (tag, n, summon, _) in cases {
            let sep = if summon.ends_with('{') { "" } else { "," };
            assert!(game.run_command(&format!(
                "summon minecraft:{summon}{sep}UUID:[I;205,0,0,{n}],Tags:[\"{tag}\"],NoAI:1b,PersistenceRequired:1b,Silent:1b}}"
            )));
            let i = pig(game, n);
            if tag.starts_with("h205_wolf") {
                horizon_client::mobs::tame::set_tame(&mut game.mobs[i], true);
            }
            ids.push(i);
        }
        let state = |game: &Game<'_>| -> Vec<(f32, f32)> {
            ids.iter()
                .map(|&i| (game.mobs[i].attrs.max_health, game.mobs[i].health))
                .collect()
        };
        let before = state(game);
        assert_eq!(
            before.iter().map(|s| s.0).collect::<Vec<_>>(),
            [12.0, 20.0, 40.0, 40.0]
        );
        assert_eq!(
            horizon_client::mobs::finalize::max_health(&game.mobs[ids[1]]),
            20.0,
            "sizing installs the cube's actual max-health attribute base"
        );
        for (tag, _, _, amp) in cases {
            assert!(game.run_command(&format!(
                "effect give @e[tag={tag},limit=1] minecraft:health_boost 100 {amp}"
            )));
        }
        assert_eq!(
            horizon_client::mobs::finalize::max_health(&game.mobs[ids[3]]),
            72.0,
            "health boost adds to the tamed wolf's attribute base"
        );
        assert_eq!(
            state(game),
            [
                (20.0, before[0].1),
                (28.0, before[1].1),
                (48.0, before[2].1),
                (72.0, before[3].1),
            ],
            "size and tame attributes gain the modifier without healing"
        );
        for (tag, _, _, _) in cases {
            assert!(game.run_command(&format!(
                "effect clear @e[tag={tag},limit=1] minecraft:health_boost"
            )));
        }
        assert_eq!(state(game), before, "and after the clear");
    });
}
