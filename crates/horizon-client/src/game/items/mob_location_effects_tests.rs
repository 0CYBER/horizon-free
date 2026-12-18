//! A mob's worn enchantments run their location effects (#20827), as
//! `LivingEntity.baseTick` does for every living entity: Frost Walker boots
//! freeze the water around a zombie's feet, and Soul Speed boots give it its
//! speed on soul sand until they come off.
use crate::game::Game;
use crate::game::native_machines::tests::server_game;
use horizon_client::chunk::Chunk;
use horizon_client::items::ItemStack;
use horizon_client::motion::PlayerMotion;
use horizon_core::geometry::Vec3;
use horizon_core::position::ChunkPos;
use std::sync::Arc;

fn game_over<'a>(
    floor: &str,
    boots: &str,
    resources: &'a mut Option<std::sync::Arc<crate::game::Resources>>,
) -> Game<'a> {
    let mut game = server_game(resources);
    game.build_registries();
    game.set_allow_commands(true);
    game.world
        .chunks
        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
    game.block_ticks
        .add_empty_chunk(ChunkPos::new(0, 0))
        .unwrap();
    assert!(game.run_command(&format!("fill 0 99 0 15 99 15 {floor}")));
    // Peaceful refuses to summon a monster.
    assert!(game.run_command("difficulty normal"));
    game.chat_capture = Some(Vec::new());
    let summoned = game.run_command(&format!(
        "summon minecraft:zombie 8.5 100 8.5 {{NoAI:1b,NoGravity:1b,IsBaby:0b,PersistenceRequired:1b,\
         equipment:{{feet:{{id:\"minecraft:iron_boots\",components:{{\"minecraft:enchantments\":{{{boots}}}}}}}}}}}"
    ));
    let said: Vec<String> = game
        .chat_capture
        .take()
        .unwrap_or_default()
        .iter()
        .map(horizon_client::text::Text::plain)
        .collect();
    assert!(summoned, "{said:?}");
    // Standing on the floor, as a walk there would leave it.
    game.mobs[0].on_ground = true;
    game
}

#[test]
#[ignore = "daily"]
fn frost_walker_boots_freeze_the_water_under_a_zombie() {
    let mut resources = None;
    let mut game = game_over("water", "\"minecraft:frost_walker\":2", &mut resources);
    game.tick_creatures().unwrap();
    // `replace_disk` around the feet, one block down: radius 4 at level 2.
    for (x, z) in [(8, 8), (5, 8), (8, 11)] {
        assert!(
            game.run_command(&format!(
                "execute if block {x} 99 {z} minecraft:frosted_ice"
            )),
            "frosted ice at {x} 99 {z}"
        );
    }
    assert!(game.run_command("execute if block 2 99 8 minecraft:water"));
}

#[test]
#[ignore = "daily"]
fn soul_speed_boots_speed_a_zombie_on_soul_sand_until_they_come_off() {
    let mut resources = None;
    let mut game = game_over("soul_sand", "\"minecraft:soul_speed\":1", &mut resources);
    let walking = game.mobs[0].movement_speed();
    game.tick_creatures().unwrap();
    let m = &game.mobs[0];
    // Soul Speed I: `movement_speed` + 0.0405 (`add_value`, before the multipliers).
    let expected = walking + 0.0405 * m.speed_bonus();
    assert!(
        (m.movement_speed() - expected).abs() < 1e-9,
        "{} on soul sand, {expected} expected",
        m.movement_speed()
    );
    assert!(game.run_command("item replace entity @e[type=zombie] armor.feet with minecraft:air"));
    game.tick_creatures().unwrap();
    assert_eq!(
        game.mobs[0].movement_speed(),
        walking,
        "the boots took it with them"
    );
}

/// `collectEquipmentChanges` runs a newly worn stack's location effects only
/// when it is not broken: broken Frost Walker boots put on standing still
/// freeze nothing, intact ones freeze the water underfoot at once.
#[test]
#[ignore = "daily"]
fn broken_frost_walker_boots_newly_worn_freeze_nothing() {
    let mut resources = None;
    let mut game = game_over("water", "\"minecraft:frost_walker\":2", &mut resources);
    let mut player = PlayerMotion::new(game.motion, Vec3::new(8.5, 100.0, 8.5)).unwrap();
    player.ground.on_ground = true;
    game.player = Some(player);
    let max_damage = game.items().get("minecraft:iron_boots").unwrap().max_damage;
    let mut boots = ItemStack::new("minecraft:iron_boots", 1);
    boots.enchant("minecraft:frost_walker", 2);
    boots.damage = max_damage;
    game.armor[3] = Some(boots);
    // Newly worn (changed) but standing still: only the change run applies.
    game.location_changed_effects([8.5, 100.0, 8.5], true, false);
    assert!(game.run_command("execute if block 8 99 8 minecraft:water"));
    game.armor[3].as_mut().unwrap().damage = 0;
    game.location_changed_effects([8.5, 100.0, 8.5], true, false);
    assert!(game.run_command("execute if block 8 99 8 minecraft:frosted_ice"));
}
