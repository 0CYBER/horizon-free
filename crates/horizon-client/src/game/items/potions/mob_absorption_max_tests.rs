use crate::game::Game;
use horizon_client::effects::EffectInstance;
use horizon_client::{chunk::Chunk, motion::PlayerMotion};
use horizon_core::geometry::Vec3;
use std::sync::Arc;

fn with_game(test: impl FnOnce(&mut Game<'_>)) {
    super::with_effect_game(203, Some("scoreboard objectives add h203 dummy"), test);
}
fn pig(game: &Game<'_>, n: i32) -> usize {
    super::effect_pig(game, 203, n)
}
/// `/attribute ... max_absorption get`, read back through a score.
fn max_absorption(game: &mut Game<'_>, tag: &str) -> i32 {
    assert!(game.run_command(&format!(
        "execute store result score #max h203 run attribute @e[tag={tag},limit=1] minecraft:max_absorption get"
    )));
    (0..=64)
        .find(|v| game.run_command_quietly(&format!("execute if score #max h203 matches {v}")))
        .unwrap_or(-1)
}

/// The player's golden hearts go with what raised `max_absorption`, not
/// with the Absorption effect: with a base of 20 they outlive the effect,
/// and a lower maximum cuts them (`LivingEntity.onAttributeUpdated`).
#[test]
#[ignore = "daily"]
fn a_players_absorption_stays_within_its_maximum_without_the_effect() {
    with_game(|game| {
        let hearts = |game: &Game<'_>| game.player.as_ref().unwrap().health.absorption();
        // The end of the player's tick (`LivingEntity.refreshDirtyAttributes`).
        let tick = |game: &mut Game<'_>| {
            game.player.as_mut().unwrap().refresh_attributes().unwrap();
        };
        let effect_ends = |game: &mut Game<'_>| {
            game.potions.effects.clear();
            for _ in 0..3 {
                game.apply_effect_status();
            }
        };
        game.reset_entity_residency();
        crate::game::native_entity_refs::tests::bind_local_player(game, 1, 1);
        game.apply_effect_status();
        game.add_player_effect(EffectInstance::new("absorption", 600, 1));
        assert_eq!(hearts(game), 8.0);
        effect_ends(game);
        assert_eq!(hearts(game), 0.0, "the effect's own hearts go with it");

        assert!(game.run_command("attribute @s minecraft:max_absorption base set 20"));
        game.add_player_effect(EffectInstance::new("absorption", 600, 1));
        effect_ends(game);
        assert_eq!(hearts(game), 8.0, "no effect, but room for them");

        assert!(game.run_command("attribute @s minecraft:max_absorption base set 6"));
        assert_eq!(hearts(game), 8.0, "not before the tick ends");
        tick(game);
        assert_eq!(hearts(game), 6.0, "cut to the new maximum");
        assert!(game.run_command("attribute @s minecraft:max_absorption base reset"));
        tick(game);
        assert_eq!(hearts(game), 0.0);

        let modifier = "attribute @s minecraft:max_absorption modifier";
        assert!(game.run_command(&format!("{modifier} add test:room 6 add_value")));
        game.add_player_effect(EffectInstance::new("absorption", 600, 1));
        effect_ends(game);
        assert_eq!(hearts(game), 6.0, "room for six of the eight");
        assert!(game.run_command(&format!("{modifier} remove test:room")));
        tick(game);
        assert_eq!(hearts(game), 0.0, "gone with the modifier");
    });
}

/// `LivingEntity.refreshDirtyAttributes` runs once, late in the tick: a maximum that a
/// command lowers and another raises again within the tick costs no hearts, one that
/// stays lower does. A rider's tick (`Entity.rideTick`) and a spectator's run it too.
#[test]
#[ignore = "daily"]
fn a_guests_hearts_are_cut_at_the_end_of_the_tick() {
    use crate::game::{commands::Target, living_attributes::AttributeWrite};
    crate::game::native_entity_refs::tests::with_game(|game| {
        crate::game::native_player_death::tests::add_guest(game);
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let at = Vec3::new(2.5, 200.0, 2.5);
        game.boats
            .push(crate::game::boats::Boat::new(71, "oak".into(), at, 0.0));
        game.next_entity = game.next_entity.max(72);
        for (name, attribute, absorption) in [
            ("golden hearts", "minecraft:max_absorption", true),
            ("health", "minecraft:max_health", false),
        ] {
            let base = |game: &mut Game<'_>, value| {
                let done =
                    game.write_attribute(Target::Guest(1), attribute, AttributeWrite::Base(value));
                assert_eq!(done, Some(true));
            };
            let hearts = |game: &mut Game<'_>| {
                game.as_guest(1, |game| {
                    let health = &game.player.as_ref().unwrap().health;
                    if absorption {
                        health.absorption()
                    } else {
                        health.health()
                    }
                })
            };
            for (mode, vehicle, spectator) in [
                ("on foot", None, false),
                ("riding", Some(71), false),
                ("spectating", None, true),
            ] {
                let what = format!("{name}, {mode}");
                game.lan.as_mut().unwrap().hub.guests.update(0, |guest| {
                    guest.position = [at.x, at.y, at.z];
                    guest.vehicle = vehicle;
                    guest.game_mode = if spectator { 3 } else { 0 };
                });
                base(game, 20.0);
                game.guest_server_tick(1);
                game.as_guest(1, |game| {
                    let player = game.player.as_mut().unwrap();
                    player.set_health(8.0, absorption).unwrap();
                });
                base(game, 4.0);
                base(game, 20.0);
                game.guest_server_tick(1);
                assert_eq!(
                    hearts(game),
                    Some(8.0),
                    "{what}: lowered and raised in one tick"
                );
                base(game, 4.0);
                assert_eq!(hearts(game), Some(8.0), "{what}: before the tick ends");
                game.guest_server_tick(1);
                assert_eq!(hearts(game), Some(4.0), "{what}: after it");
                assert_eq!(game.lan.as_ref().unwrap().hub.guests[0].vehicle, vehicle);
            }
        }
    });
}

/// Golden hearts saved under a running Absorption effect are still there
/// when the world opens again: the body's equipment goes on before the
/// effect's modifier does, and must not cut them.
#[test]
#[ignore = "daily"]
fn saved_absorption_survives_a_new_body_while_its_effect_lasts() {
    with_game(|game| {
        game.reset_entity_residency();
        crate::game::native_entity_refs::tests::bind_local_player(game, 1, 1);
        game.add_player_effect(EffectInstance::new("absorption", 600, 1));
        game.player.as_mut().unwrap().set_health(5.0, true).unwrap();
        game.sync_level();
        for (effect, hearts) in [(true, 5.0), (false, 0.0)] {
            game.restore_effects();
            if !effect {
                game.potions.effects.clear();
            }
            let mut body = PlayerMotion::new(game.motion, Vec3::ZERO).unwrap();
            let mut pending = true;
            body.load_saved_state_once(&mut pending, &game.level)
                .unwrap();
            assert_eq!(body.health.absorption(), 5.0, "as saved");
            game.player = Some(body);
            game.equip_new_body();
            let left = game.player.as_ref().unwrap().health.absorption();
            assert_eq!(left, hearts, "effect: {effect}");
        }
    });
}

/// Expected values from the official 26.3 server: Absorption adds
/// 4 * (amplifier + 1) to max_absorption; its add raises the amount to at
/// least that much within the maximum; when it goes, the amount is
/// clamped to the maximum left (LivingEntity.onAttributeUpdated), so a
/// base-20 mob keeps it and a base-0 one loses it.
#[test]
#[ignore = "daily"]
fn absorption_follows_the_max_absorption_it_adds_and_leaves() {
    with_game(|game| {
        // name, UUID word, base max_absorption, amplifier, duration seconds
        let cases = [
            ("b0_clear", 1, None, 1, 100),
            ("b0_expiry", 2, None, 0, 1),
            ("b20_clear", 3, Some(20), 1, 100),
            ("b20_expiry", 4, Some(20), 0, 1),
            ("b20_upgrade", 5, Some(20), 0, 100),
        ];
        for (name, n, base, amp, secs) in cases {
            let tag = format!("h203_{name}");
            assert!(game.run_command(&format!(
                "summon minecraft:pig {}.5 200 4.5 {{UUID:[I;203,0,0,{n}],Tags:[\"{tag}\"],PersistenceRequired:1b,Silent:1b,NoAI:1b,Health:10f}}",
                2 * n
            )));
            if let Some(b) = base {
                assert!(game.run_command(&format!(
                    "attribute @e[tag={tag},limit=1] minecraft:max_absorption base set {b}"
                )));
            }
            assert!(game.run_command(&format!(
                "effect give @e[tag={tag},limit=1] minecraft:absorption {secs} {amp}"
            )));
        }
        assert!(game.run_command(
            "effect give @e[tag=h203_b20_upgrade,limit=1] minecraft:absorption 100 1"
        ));
        let mut failures = Vec::new();
        let mut expect = |game: &mut Game<'_>, phase: &str, rows: [(&str, i32, f32, i32); 5]| {
            for (name, n, amount, max) in rows {
                let i = pig(game, n);
                if game.mobs[i].absorption != amount {
                    failures.push(format!(
                        "{phase} {name}: amount {}, expected {amount}",
                        game.mobs[i].absorption
                    ));
                }
                let got = max_absorption(game, &format!("h203_{name}"));
                if got != max {
                    failures.push(format!(
                        "{phase} {name}: max_absorption {got}, expected {max}"
                    ));
                }
            }
        };
        expect(
            game,
            "added",
            [
                ("b0_clear", 1, 8.0, 8),
                ("b0_expiry", 2, 4.0, 4),
                ("b20_clear", 3, 8.0, 28),
                ("b20_expiry", 4, 4.0, 24),
                ("b20_upgrade", 5, 8.0, 28),
            ],
        );
        for tag in ["h203_b0_clear", "h203_b20_clear"] {
            assert!(game.run_command(&format!(
                "effect clear @e[tag={tag},limit=1] minecraft:absorption"
            )));
        }
        expect(
            game,
            "cleared",
            [
                ("b0_clear", 1, 0.0, 0),
                ("b0_expiry", 2, 4.0, 4),
                ("b20_clear", 3, 8.0, 20),
                ("b20_expiry", 4, 4.0, 24),
                ("b20_upgrade", 5, 8.0, 28),
            ],
        );
        for _ in 0..25 {
            game.tick_world(true).unwrap();
        }
        expect(
            game,
            "expired",
            [
                ("b0_clear", 1, 0.0, 0),
                ("b0_expiry", 2, 0.0, 0),
                ("b20_clear", 3, 8.0, 20),
                ("b20_expiry", 4, 4.0, 20),
                ("b20_upgrade", 5, 8.0, 28),
            ],
        );
        assert!(failures.is_empty(), "mob absorption maximum: {failures:#?}");
    });
}
