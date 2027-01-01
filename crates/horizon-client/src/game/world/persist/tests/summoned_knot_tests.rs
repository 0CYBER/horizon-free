use super::*;
use crate::game::commands::Target;

fn with_game(test: impl FnOnce(&mut Game<'_>)) {
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    crate::game::resource_load::integrated_test_game!(
        game,
        root,
        std::path::PathBuf::from(std::env::var_os("HORIZON_HOME").unwrap())
            .join(format!("h129-{:?}", std::thread::current().id()))
    );
    prepare_save_square(&mut game);
    assert!(game.run_command("summon pig 13.5 200 2.5 {UUID:[I;129,0,0,99],NoAI:1b,NoGravity:1b}"));
    game.world.random.set_seed(129);
    game.load_ticking_neighbourhood(0, 0);
    test(&mut game);
}
fn knot_id(game: &Game<'_>, n: i32) -> u32 {
    game.others
        .iter()
        .find(|o| game.persist.uuid_of(o.id) == Some([129, 0, 0, n]))
        .unwrap()
        .id
}
fn summon_knots(game: &mut Game<'_>) -> [u32; 3] {
    for x in [6, 14] {
        assert!(game.run_command(&format!("setblock {x} 200 6 oak_fence strict")));
    }
    for (n, x) in [(1, 6), (2, 10), (3, 14)] {
        assert!(game.run_command(&format!("summon leash_knot {x}.2 200.8 6.9 {{UUID:[I;129,0,0,{n}],CustomName:\"knot\",Tags:[\"h129\"]}}")));
    }
    [1, 2, 3].map(|n| knot_id(game, n))
}
#[test]
#[ignore = "daily"]
fn summoned_knots_adopt_normalized_position_and_save_common_defaults() {
    with_game(|game| {
        let clock = game.world.game_time;
        let ids = summon_knots(game);
        for (i, id) in ids.into_iter().enumerate() {
            let o = game.others.iter().find(|o| o.id == id).unwrap();
            assert_eq!(o.kind, "minecraft:leash_knot");
            assert_eq!(game.persist.uuid_of(id), Some([129, 0, 0, i as i32 + 1]));
            let expected = Vec3::new(6.5 + 4.0 * i as f64, 200.375, 6.5);
            assert_eq!(
                o.position, expected,
                "actual loaded model, not a getter-only answer"
            );
            let tag = game.command_target_nbt(Target::Other(id)).unwrap();
            assert_eq!(
                tag.get("Pos"),
                Some(&Tag::List(
                    expected
                        .components()
                        .map(|v| Tag::Double(v.to_bits()))
                        .to_vec()
                ))
            );
            for (key, value) in [
                ("Air", Tag::Short(300)),
                ("Invulnerable", Tag::Byte(0)),
                ("OnGround", Tag::Byte(0)),
                ("PortalCooldown", Tag::Int(0)),
                ("fall_distance", Tag::Double(0.0f64.to_bits())),
            ] {
                assert_eq!(tag.get(key), Some(&value), "{key}");
            }
            assert_eq!(
                tag.get("Tags"),
                Some(&Tag::List(vec![Tag::String("h129".into())]))
            );
            // The same real model, with no raw source, must still save defaults.
            let raw = game.persist.raw.remove(&id).unwrap();
            let fresh = game.command_target_nbt(Target::Other(id)).unwrap();
            assert_eq!(fresh.get("Air"), Some(&Tag::Short(300)));
            assert_eq!(fresh.get("Pos"), tag.get("Pos"));
            game.persist.raw.insert(id, raw);
        }
        assert_eq!(game.world.game_time, clock);
    });
}
#[test]
#[ignore = "daily"]
fn summoned_knots_check_actual_fence_support_on_tick_101() {
    with_game(|game| {
        let clock = game.world.game_time;
        let ids = summon_knots(game);
        assert!(
            game.run_command("summon marker 8.2 200.8 10.9 {UUID:[I;129,0,0,4],data:{audit:7}}")
        );
        let marker = game
            .others
            .iter()
            .find(|o| o.kind == "minecraft:marker")
            .unwrap()
            .id;
        let marker_before = game.command_target_nbt(Target::Other(marker)).unwrap();
        for tick in 1..=101 {
            game.tick().unwrap();
            assert_eq!(game.world.game_time, clock + tick);
            if tick == 1 {
                assert!(game.run_command("setblock 14 200 6 air strict"));
            }
            if tick <= 100 {
                assert!(
                    ids.iter().all(|id| game.others.iter().any(|o| o.id == *id)),
                    "alive through tick{tick}"
                );
            }
        }
        assert!(
            game.others.iter().any(|o| o.id == ids[0]),
            "actual fence survives"
        );
        assert!(
            !game.others.iter().any(|o| o.id == ids[1]),
            "unsupported actual entity gone at101"
        );
        assert!(
            !game.others.iter().any(|o| o.id == ids[2]),
            "removed support actual entity gone at101"
        );
        assert_eq!(
            game.command_target_nbt(Target::Other(marker)).unwrap(),
            marker_before
        );
        assert_eq!(
            game.mobs
                .iter()
                .find(|m| game.persist.uuid_of(m.id) == Some([129, 0, 0, 99]))
                .unwrap()
                .health,
            10.0
        );
        assert!(game.command_target_nbt(Target::Other(ids[1])).is_none());
        assert!(game.run_command("kill @e[type=leash_knot]"));
        assert!(!game.others.iter().any(|o| o.kind == "minecraft:leash_knot"));
    });
}
#[test]
#[ignore = "daily"]
fn negative_fractional_knot_position_uses_floor_before_centering() {
    with_game(|game| {
        // Chunk (-1, -1) is already loaded by the fixture's neighbourhood.
        assert!(game.world.chunks.contains_key(&(-1, -1)));
        assert!(game.run_command("setblock -2 199 -3 stone strict"));
        assert!(game.run_command("setblock -2 200 -3 oak_fence strict"));
        assert!(game.run_command("summon leash_knot -1.2 200.8 -2.1 {UUID:[I;129,0,0,5]}"));
        let id = knot_id(game, 5);
        assert_eq!(
            game.others.iter().find(|o| o.id == id).unwrap().position,
            Vec3::new(-1.5, 200.375, -2.5)
        );
    });
}
#[test]
#[ignore = "daily"]
fn explicit_knot_check_counts_only_running_entity_ticking_turns() {
    with_game(|game| {
        let ids = summon_knots(game);
        let clock = game.world.game_time;
        for _ in 0..100 {
            game.tick().unwrap();
        }
        assert!(ids.iter().all(|id| game.others.iter().any(|o| o.id == *id)));
        assert!(game.run_command("tick freeze"));
        for _ in 0..3 {
            game.tick().unwrap();
        }
        assert_eq!(game.world.game_time, clock + 100);
        assert!(ids.iter().all(|id| game.others.iter().any(|o| o.id == *id)));
        assert!(game.run_command("gamerule spectators_generate_chunks false"));
        assert!(game.run_command("gamemode spectator @s"));
        assert!(game.run_command("forceload remove all"));
        assert!(game.run_command("tick unfreeze"));
        for _ in 0..3 {
            game.tick().unwrap();
            assert!(!game.entity_ticking_area()(10, 6));
        }
        assert_eq!(game.world.game_time, clock + 103);
        assert!(ids.iter().all(|id| game.others.iter().any(|o| o.id == *id)));
        assert!(game.run_command("gamemode creative @s"));
        assert!(game.run_command("forceload add 0 0"));
        game.tick().unwrap();
        assert!(game.entity_ticking_area()(10, 6));
        assert!(game.others.iter().any(|o| o.id == ids[0]));
        assert!(
            !game.others.iter().any(|o| o.id == ids[1]),
            "101 eligible ticks, not elapsed world time"
        );
    });
}
#[test]
#[ignore = "daily"]
fn explicit_knot_removal_preserves_a_real_lead_created_knot() {
    with_game(|game| {
        use horizon_client::mobs::leash::Holder;
        assert!(game.run_command("tp @s 12.5 200 2.5"));
        assert!(game.run_command("item replace entity @s weapon.mainhand with lead"));
        assert!(game.run_command("setblock 14 200 2 oak_fence strict"));
        let pig = game
            .mobs
            .iter()
            .position(|m| game.persist.uuid_of(m.id) == Some([129, 0, 0, 99]))
            .unwrap();
        assert!(game.interact_leash(pig, "minecraft:lead"));
        assert!(game.use_knot([14, 200, 2], false));
        assert_eq!(game.mobs[pig].extra.leash, Some(Holder::Knot([14, 200, 2])));
        game.lan_assign_ids();
        let natural = game.knot_ids[&[14, 200, 2]];
        let ids = summon_knots(game);
        for _ in 0..101 {
            game.tick().unwrap();
        }
        game.lan_assign_ids();
        assert_eq!(game.knot_ids[&[14, 200, 2]], natural);
        let pig = game
            .mobs
            .iter()
            .find(|m| game.persist.uuid_of(m.id) == Some([129, 0, 0, 99]))
            .unwrap();
        assert_eq!(pig.extra.leash, Some(Holder::Knot([14, 200, 2])));
        assert!(!game.others.iter().any(|o| o.id == ids[1]));
    });
}

fn leash(game: &Game<'_>) -> Option<horizon_client::mobs::leash::Holder> {
    let pig = game
        .mobs
        .iter()
        .find(|m| game.persist.uuid_of(m.id) == Some([129, 0, 0, 99]));
    pig.unwrap().extra.leash
}
/// A summoned knot on the fence at `fence`, and the pig two blocks west of it tied to that fence.
fn tie_pig(game: &mut Game<'_>, fence: [i32; 3]) -> u32 {
    let [x, y, z] = fence;
    for command in [
        format!("setblock {x} {y} {z} oak_fence strict"),
        format!("summon leash_knot {x} {y} {z} {{UUID:[I;129,0,0,1]}}"),
        format!("tp @e[type=pig] {} {y} {z}.5", x - 2),
        format!("data merge entity @e[type=pig,limit=1] {{leash:[I;{x},{y},{z}]}}"),
    ] {
        assert!(game.run_command(&command), "{command}");
    }
    game.tick_leads();
    knot_id(game, 1)
}
#[test]
#[ignore = "daily"]
fn a_click_on_a_summoned_knot_takes_its_mob_and_discards_the_knot() {
    use horizon_client::mobs::leash::Holder;
    with_game(|game| {
        let fence = [6, 200, 6];
        let knot = tie_pig(game, fence);
        assert_eq!(leash(game), Some(Holder::Knot(fence)));
        assert!(game.natural_knot_ids().is_empty());
        assert!(game.run_command("tp @s 6.5 200 8.5"));
        assert!(game.use_knot_entity(fence, Some(knot)));
        assert_eq!(leash(game), Some(Holder::Player));
        assert!(!game.others.iter().any(|o| o.id == knot));
        // The fence has no knot left, so the next tie makes one.
        assert!(game.use_knot(fence, false));
        assert_eq!(game.natural_knot_ids().len(), 1);
    });
}
/// A summoned knot is not saved with its chunk. A lead on it stays tied, as one on a lead's own
/// knot does, and must not hang on the id of a knot that is gone.
#[test]
#[ignore = "daily"]
fn a_lead_outlives_the_summoned_knot_that_unloads_before_its_mob() {
    use horizon_client::mobs::leash::Holder;
    with_game(|game| {
        let fence = [16, 200, 6];
        let knot = tie_pig(game, fence);
        let chunk = game.world.chunks.remove(&(1, 0)).unwrap();
        game.unload_entities(&[chunk]);
        assert!(!game.others.iter().any(|o| o.id == knot));
        assert_eq!(leash(game), Some(Holder::Knot(fence)));
        assert_eq!(game.natural_knot(game.knot_ids[&fence]), Some(fence));
    });
}
