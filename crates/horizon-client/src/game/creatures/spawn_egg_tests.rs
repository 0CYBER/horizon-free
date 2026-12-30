//! Spawn eggs: the egg's components on its child, the block surface it spawns
//! on, and the zombie offspring's `CanPickUpLoot` roll.
use super::*;
use crate::game::Hit;
use horizon_client::mobs::Species;
use horizon_core::nbt::Tag;
use horizon_core::random::{EntityRandom, LegacyRandom, RandomSource};
use horizon_world::food::Difficulty;

fn game<'a>(resources: &'a mut Option<std::sync::Arc<crate::game::Resources>>) -> Option<Game<'a>> {
    std::env::var_os("HORIZON_TEST_RESOURCES")?;
    let mut game = crate::game::native_machines::tests::server_game(resources);
    game.build_registries();
    game.set_allow_commands(true);
    game.player = None;
    Some(game)
}

fn spawn(game: &mut Game<'_>, kind: &str) -> u32 {
    game.spawn_mob_spawned(kind, [4.5, 100.0, 4.5], SpawnSite::Plain)
        .unwrap()
}

#[test]
fn an_egg_child_takes_the_stacks_name_and_data() {
    let mut resources = None;
    let Some(mut game) = game(&mut resources) else {
        return;
    };
    let parent = spawn(&mut game, "minecraft:pig");
    let index = game.mobs.iter().position(|m| m.id == parent).unwrap();
    let mut egg = ItemStack::new("minecraft:pig_spawn_egg", 1);
    egg.data_mut().custom_name = Some(Tag::String("Porky".into()));
    egg.data_mut().set_other(
        "minecraft:custom_data",
        Some(Tag::compound([("audit", Tag::Int(7))])),
    );
    *game.held_mut() = Some(egg);
    assert!(game.spawn_egg_offspring(index));
    let child = game
        .mobs
        .iter()
        .position(|m| m.id != parent && m.species() == Species::Pig)
        .unwrap();
    assert_eq!(game.mobs[child].custom_name.as_deref(), Some("Porky"));
    let saved = game.mob_tree_nbt(child);
    assert_eq!(
        saved.get("data"),
        Some(&Tag::compound([("audit", Tag::Int(7))]))
    );
}

/// `SpawnEggItem.spawnOffspringFromSpawnEgg` breeds the parent with itself:
/// a villager parent's custom (datapack) type travels with its variant
/// index into the egg's offspring and out of its save.
#[test]
fn an_egg_child_inherits_a_parents_custom_villager_type() {
    let mut resources = None;
    let Some(mut game) = game(&mut resources) else {
        return;
    };
    let parent = spawn(&mut game, "minecraft:villager");
    let index = game.mobs.iter().position(|m| m.id == parent).unwrap();
    game.mobs[index].extra.villager_type = Some("example:mars".into());
    *game.held_mut() = Some(ItemStack::new("minecraft:villager_spawn_egg", 1));
    assert!(game.spawn_egg_offspring(index));
    let child = game
        .mobs
        .iter()
        .position(|m| m.id != parent && m.species() == Species::Villager)
        .unwrap();
    assert_eq!(
        game.mobs[child].extra.villager_type.as_deref(),
        Some("example:mars")
    );
    let saved =
        horizon_client::entity_nbt::mob_to_nbt(&game.mobs[child], [0; 4], None, None, |_| None);
    assert_eq!(
        saved.get("VillagerData").and_then(|data| data.get("type")),
        Some(&Tag::String("example:mars".into()))
    );
}

#[test]
fn a_block_egg_spawns_on_the_block_surface() {
    let mut resources = None;
    let Some(mut game) = game(&mut resources) else {
        return;
    };
    let slab = game
        .pack
        .assets
        .registry
        .default_state("minecraft:stone_slab")
        .unwrap();
    game.world.set(4, 100, 4, slab).unwrap();
    let mut stack = ItemStack::new("minecraft:pig_spawn_egg", 1);
    stack.data_mut().set_other(
        "minecraft:custom_data",
        Some(Tag::compound([("audit", Tag::Int(9))])),
    );
    *game.held_mut() = Some(stack.clone());
    game.crosshair
        .block
        .set(crate::game::client_targeting::Pick::Fixed(Some(Hit {
            pos: [4, 100, 4],
            face: [0, 1, 0],
            point: [4.5, 100.5, 4.5],
            inside: false,
        })));
    assert!(game.use_spawn_egg(&stack).unwrap());
    let pig = game
        .mobs
        .iter()
        .position(|m| m.species() == Species::Pig)
        .unwrap();
    assert_eq!(game.mobs[pig].position.y, 100.5);
    // `EntityType.create`'s `PostSpawnProcessor`: the egg's components too.
    assert_eq!(
        game.mob_tree_nbt(pig).get("data"),
        Some(&Tag::compound([("audit", Tag::Int(9))]))
    );
    // The dragon has no `mob_types` entry: `getYOffset` still uses its 16 by 8
    // box, so it lands on the slab's surface as well.
    let dragon = ItemStack::new("minecraft:ender_dragon_spawn_egg", 1);
    *game.held_mut() = Some(dragon.clone());
    game.crosshair
        .block
        .set(crate::game::client_targeting::Pick::Fixed(Some(Hit {
            pos: [4, 100, 4],
            face: [0, 1, 0],
            point: [4.5, 100.5, 4.5],
            inside: false,
        })));
    assert!(game.use_spawn_egg(&dragon).unwrap());
    assert_eq!(game.dragon.as_ref().unwrap().position.y, 100.5);
}

#[test]
fn an_egg_born_zombie_rolls_can_pick_up_loot_from_the_parent() {
    let mut resources = None;
    let Some(mut game) = game(&mut resources) else {
        return;
    };
    game.set_difficulty_forced(Difficulty::Hard as u8);
    let parent = spawn(&mut game, "minecraft:zombie");
    let index = game.mobs.iter().position(|m| m.id == parent).unwrap();
    let at = [
        game.mobs[index].position.x,
        game.mobs[index].position.y,
        game.mobs[index].position.z,
    ];
    let special = game.local_difficulty(at).special();
    assert!(special > 0.0, "hard difficulty has a special multiplier");
    let seed = (0..)
        .find(|&seed| {
            let mut r = LegacyRandom::new(seed);
            r.next_float() < 0.55 * special
        })
        .unwrap();
    game.mobs[index].random = EntityRandom::own(LegacyRandom::new(seed));
    let mut expected = game.mobs[index].random.clone();
    assert!(expected.next_float() < 0.55 * special);
    *game.held_mut() = Some(ItemStack::new("minecraft:zombie_spawn_egg", 1));
    assert!(game.spawn_egg_offspring(index));
    let child = game
        .mobs
        .iter()
        .find(|m| m.id != parent && m.species() == Species::Zombie)
        .unwrap();
    assert!(child.can_pick_up_loot());
    assert_eq!(
        game.mobs[index].random.next_float(),
        expected.next_float(),
        "the parent's random made the roll"
    );
}
