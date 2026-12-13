//! Vanilla 26.3: an armor stand breaks only from damage
//! (`ArmorStand.causeDamage` breaks at 0.5 health or below, reached by a
//! hurt); a stand loaded or merged at zero health is not broken but counted
//! by `LivingEntity.tickDeath` and discarded at `DeathTime` 20, dropping
//! nothing.
use super::*;

fn game<'a>(resources: &'a mut Option<std::sync::Arc<crate::game::Resources>>) -> Game<'a> {
    let mut game = crate::game::game_tests::tests::server_game(resources);
    game.build_registries();
    game.set_allow_commands(true);
    game.level.health = 20.0;
    game.player = Some(
        horizon_client::motion::PlayerMotion::new(game.motion, Vec3::new(14.5, 200.0, 14.5))
            .unwrap(),
    );
    game.block_ticks
        .add_empty_chunk(BlockPos::new(0, 0, 0).chunk())
        .unwrap();
    assert!(game.run_command("forceload add 0 0"));
    assert!(game.run_command("fill 0 199 0 15 199 15 stone"));
    game
}

fn say(game: &mut Game<'_>, command: &str) -> (bool, String) {
    game.chat_capture = Some(Vec::new());
    let ok = game.run_command(command);
    let said = game.chat_capture.take().unwrap_or_default();
    (
        ok,
        said.iter().map(horizon_client::text::Text::plain).collect(),
    )
}

const HELMET: &str =
    "execute if entity @e[type=item,nbt={Item:{id:\"minecraft:diamond_helmet\"}}]";

/// A stand saved at 0.1 health simply exists: ticking does not break it,
/// only a damaging hurt does (`causeDamage` through `in_fire` on a burning
/// stand).
#[test]
#[ignore = "daily"]
fn a_low_health_stand_survives_ticking_until_damaged() {
    let _language =
        horizon_client::lang::isolate_publication(horizon_client::lang::Language::of("en_us", []));
    let mut resources = None;
    let mut game = game(&mut resources);
    assert!(game.run_command(
        "summon armor_stand 8.5 200.0 8.5 {NoGravity:1b,Health:0.1f,Fire:100s,UUID:[I;31337,0,0,2],\
         equipment:{head:{id:\"minecraft:diamond_helmet\",count:1}}}"
    ));
    assert_eq!(game.armor_stands.len(), 1);
    for _ in 0..25 {
        game.tick_armor_stands().unwrap();
    }
    assert_eq!(game.armor_stands.len(), 1, "low health alone does not break it");
    assert_eq!(game.armor_stands[0].health, 0.1);
    assert_eq!(game.armor_stands[0].death_time, 0);
    // A damaging hurt breaks it, loot and equipment and all.
    let uuid = "00007a69-0000-0000-0000-000000000002";
    assert!(!game.run_command(&format!("damage {uuid} 1 minecraft:in_fire")));
    assert!(game.armor_stands.is_empty(), "the hurt breaks the stand");
    assert!(game.run_command(HELMET), "its helmet pops");
}

/// `LivingEntity.tickDeath`: a stand loaded at zero health counts its
/// `DeathTime` up each tick and is discarded at 20, dropping nothing; the
/// count is the live one the save writes.
#[test]
#[ignore = "daily"]
fn a_zero_health_stand_expires_without_drops() {
    let _language =
        horizon_client::lang::isolate_publication(horizon_client::lang::Language::of("en_us", []));
    let mut resources = None;
    let mut game = game(&mut resources);
    assert!(game.run_command(
        "summon armor_stand 8.5 200.0 8.5 {NoGravity:1b,Health:0.0f,UUID:[I;31337,0,0,3],\
         equipment:{head:{id:\"minecraft:diamond_helmet\",count:1}}}"
    ));
    assert_eq!(game.armor_stands.len(), 1);
    for tick in 1..20 {
        game.tick_armor_stands().unwrap();
        assert_eq!(game.armor_stands.len(), 1, "still counting at tick {tick}");
        assert_eq!(game.armor_stands[0].death_time, tick);
    }
    let uuid = "00007a69-0000-0000-0000-000000000003";
    let (_, said) = say(&mut game, &format!("data get entity {uuid} DeathTime"));
    assert!(said.ends_with(": 19s"), "the save's DeathTime is live: {said}");
    game.tick_armor_stands().unwrap();
    assert!(game.armor_stands.is_empty(), "discarded at DeathTime 20");
    assert!(
        !game.run_command(HELMET),
        "expiry drops no equipment (or loot)"
    );
    assert!(
        !game.run_command("execute if entity @e[type=item]"),
        "expiry drops nothing at all"
    );
    // A saved DeathTime counts down from where the save left it.
    assert!(game.run_command(
        "summon armor_stand 8.5 200.0 8.5 {NoGravity:1b,Health:0.0f,DeathTime:19s,UUID:[I;31337,0,0,4]}"
    ));
    assert_eq!(game.armor_stands[0].death_time, 19);
    game.tick_armor_stands().unwrap();
    assert!(game.armor_stands.is_empty(), "one more tick discards it");
}

/// `/data merge` to zero health is a load at zero health: the stand counts
/// down and expires drop-free, it is not broken.
#[test]
#[ignore = "daily"]
fn a_stand_merged_to_zero_health_expires_without_drops() {
    let mut resources = None;
    let mut game = game(&mut resources);
    assert!(game.run_command(
        "summon armor_stand 8.5 200.0 8.5 {NoGravity:1b,Health:20f,UUID:[I;31337,0,0,5],\
         equipment:{head:{id:\"minecraft:diamond_helmet\",count:1}}}"
    ));
    let uuid = "00007a69-0000-0000-0000-000000000005";
    assert!(game.run_command(&format!(
        "data merge entity {uuid} {{Health:0.0f}}"
    )));
    assert_eq!(game.armor_stands[0].health, 0.0);
    for _ in 0..19 {
        game.tick_armor_stands().unwrap();
    }
    assert_eq!(game.armor_stands.len(), 1);
    assert_eq!(game.armor_stands[0].death_time, 19);
    game.tick_armor_stands().unwrap();
    assert!(game.armor_stands.is_empty(), "discarded at DeathTime 20");
    assert!(!game.run_command(HELMET), "expiry drops nothing");
}
