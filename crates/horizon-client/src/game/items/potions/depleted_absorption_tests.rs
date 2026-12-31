use crate::game::{Game, commands::Target};

fn with_game(test: impl FnOnce(&mut Game<'_>)) {
    super::with_effect_game(204, None, test);
}
/// The mob in the level with UUID word `n`.
fn pig(game: &Game<'_>, n: i32) -> usize {
    super::effect_pig(game, 204, n)
}
/// Absorption's remaining ticks on the mob, if it has the effect.
fn absorption(game: &Game<'_>, i: usize) -> Option<i32> {
    game.mobs[i]
        .extra
        .effects
        .iter()
        .find(|e| e.id == "minecraft:absorption")
        .map(|e| e.duration)
}

/// Expected values from the official 26.3 server:
/// AbsorptionMobEffect.applyEffectTick is false once the amount is 0, so
/// MobEffectInstance.tickServer drops the effect on the mob's next tick,
/// before the duration counts down; with any amount left it stays.
#[test]
#[ignore = "daily"]
fn a_mob_loses_absorption_on_the_tick_after_it_is_used_up() {
    with_game(|game| {
        // name, UUID word, extra NBT, effect, hit
        let cases = [
            ("depleted", 1, "NoAI:1b", true, Some(4)),
            ("kept", 2, "NoAI:1b", true, None),
            ("partial", 3, "NoAI:1b", true, Some(2)),
            ("none", 4, "NoAI:1b", false, Some(4)),
            ("refused", 5, "NoAI:1b,Invulnerable:1b", true, Some(4)),
            ("ai", 6, "", true, Some(4)),
        ];
        for (name, n, extra, effect, _) in cases {
            let extra = if extra.is_empty() {
                String::new()
            } else {
                format!(",{extra}")
            };
            assert!(game.run_command(&format!(
                "summon minecraft:pig {}.5 200 4.5 {{UUID:[I;204,0,0,{n}],Tags:[\"h204_{name}\"],PersistenceRequired:1b,Silent:1b,Health:10f{extra}}}",
                2 * n
            )));
            if effect {
                assert!(game.run_command(&format!(
                    "effect give @e[tag=h204_{name},limit=1] minecraft:absorption 100 0"
                )));
            }
        }
        for (name, _, _, _, hit) in cases {
            if let Some(hit) = hit {
                let accepted = game.run_command(&format!(
                    "damage @e[tag=h204_{name},limit=1] {hit} minecraft:generic"
                ));
                assert_eq!(accepted, name != "refused", "{name}: damage result");
            }
        }
        // Setup controls, independent of the tick: amount, health, effect.
        for (name, n, _, effect, hit) in cases {
            let i = pig(game, n);
            let m = &game.mobs[i];
            let amount = match (effect, hit) {
                (false, _) => 0.0,
                (true, Some(h)) if name != "refused" => 4.0 - h as f32,
                _ => 4.0,
            };
            assert_eq!(m.absorption, amount, "{name}: absorption after the hit");
            let health = if !effect && hit.is_some() { 6.0 } else { 10.0 };
            assert_eq!(m.health, health, "{name}: health after the hit");
            assert_eq!(
                absorption(game, i),
                effect.then_some(2000),
                "{name}: effect before the tick"
            );
        }

        // One level tick (`tick_world` runs after `tick` has advanced the
        // clock): the kept effect counting 2000 -> 1999 shows the mobs ticked once.
        let time = game.world.game_time;
        game.tick_world(true).unwrap();
        assert_eq!(
            game.world.game_time, time,
            "the level tick leaves the clock to `tick`"
        );
        assert_eq!(
            absorption(game, pig(game, 2)),
            Some(1999),
            "the mobs ticked exactly once"
        );
        let mut failures = Vec::new();
        for (name, n, _, effect, _) in cases {
            let i = pig(game, n);
            let expected = match name {
                "depleted" | "ai" => None,
                _ if effect => Some(1999),
                _ => None,
            };
            if absorption(game, i) != expected {
                failures.push(format!(
                    "{name}: effect {:?}, expected {expected:?}",
                    absorption(game, i)
                ));
            }
            let saved = game
                .command_target_nbt(Target::Mob(game.mobs[i].id))
                .unwrap();
            let listed = matches!(saved.get("active_effects"), Some(horizon_core::nbt::Tag::List(l)) if !l.is_empty());
            if listed != expected.is_some() {
                failures.push(format!("{name}: saved active_effects {listed}"));
            }
        }
        for (name, n, _, _, _) in [cases[0], cases[5]] {
            let i = pig(game, n);
            if game.mobs[i].absorption != 0.0 || game.mobs[i].health != 10.0 {
                failures.push(format!("{name}: amount/health changed by the removal"));
            }
        }
        assert!(failures.is_empty(), "depleted absorption: {failures:#?}");
    });
}

/// The same for infinite effects (`MobEffectInstance.tickServer` asks
/// `applyEffectTick` by the mob's tickCount): a used-up infinite
/// Absorption goes, an unused one stays infinite, and another infinite
/// effect is untouched.
#[test]
#[ignore = "daily"]
fn infinite_absorption_goes_only_once_used_up() {
    with_game(|game| {
        // name, UUID word, infinite effects, hit
        let cases: [(&str, i32, &[&str], bool); 4] = [
            ("inf_depleted", 11, &["absorption"], true),
            ("inf_kept", 12, &["absorption"], false),
            ("inf_other", 13, &["speed"], true),
            ("inf_both", 14, &["speed", "absorption"], true),
        ];
        for (name, n, effects, _) in cases {
            assert!(game.run_command(&format!(
                "summon minecraft:pig {}.5 200 8.5 {{UUID:[I;204,0,0,{n}],Tags:[\"h204_{name}\"],PersistenceRequired:1b,Silent:1b,Health:10f,NoAI:1b}}",
                n - 9
            )));
            for effect in effects {
                assert!(game.run_command(&format!(
                    "effect give @e[tag=h204_{name},limit=1] minecraft:{effect} infinite 0"
                )));
            }
        }
        for (name, _, _, hit) in cases {
            if hit {
                assert!(game.run_command(&format!(
                    "damage @e[tag=h204_{name},limit=1] 4 minecraft:generic"
                )));
            }
        }
        let effect = |game: &Game<'_>, i: usize, id: &str| {
            game.mobs[i]
                .extra
                .effects
                .iter()
                .find(|e| e.id == id)
                .map(|e| e.duration)
        };
        for (name, n, effects, hit) in cases {
            let i = pig(game, n);
            let has = effects.contains(&"absorption");
            assert_eq!(
                game.mobs[i].absorption,
                if has && !hit { 4.0 } else { 0.0 },
                "{name}: amount"
            );
            assert_eq!(
                game.mobs[i].health,
                if hit && !has { 6.0 } else { 10.0 },
                "{name}: health"
            );
            assert_eq!(
                effect(game, i, "minecraft:absorption"),
                has.then_some(-1),
                "{name}: before"
            );
        }
        let mut failures = Vec::new();
        for tick in 1..=2 {
            game.tick_world(true).unwrap();
            for (name, n, effects, hit) in cases {
                let i = pig(game, n);
                let absorption = (effects.contains(&"absorption") && !hit).then_some(-1);
                let speed = effects.contains(&"speed").then_some(-1);
                let got = (
                    effect(game, i, "minecraft:absorption"),
                    effect(game, i, "minecraft:speed"),
                );
                if got != (absorption, speed) {
                    failures.push(format!(
                        "{name} tick {tick}: (absorption, speed) {got:?}, expected {:?}",
                        (absorption, speed)
                    ));
                }
            }
        }
        assert!(failures.is_empty(), "infinite absorption: {failures:#?}");
    });
}
