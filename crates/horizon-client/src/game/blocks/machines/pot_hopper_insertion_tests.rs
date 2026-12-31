use super::*;
use crate::game::{game_tests::tests::server_game, spill};

fn count(game: &Game<'_>, pos: Pos, slot: usize) -> u32 {
    let Some(BlockEntity::Chest(slots)) = game.world.block_entities.get(&pos) else {
        panic!("actual command-created inventory missing at {pos:?}");
    };
    slots[slot].as_ref().map_or(0, |item| item.count)
}
fn pot(game: &Game<'_>, z: i32) -> (Tag, ItemStack) {
    let tag = spill::saved_entity(&game.world, [5, 200, z]).expect("actual saved pot");
    let item = save::item_from_nbt(tag.get("item").expect("positive actual item")).unwrap();
    (tag, item)
}

#[test]
#[ignore = "daily"]
fn actual_hopper_ticks_insert_into_the_saved_pot_slot() {
    let mut resources = None;
    let mut game = server_game(&mut resources);
    game.build_registries();
    game.set_allow_commands(true);
    game.block_ticks
        .add_empty_chunk(BlockPos::new(0, 0, 0).chunk())
        .unwrap();
    assert!(game.run_command("fill 0 199 0 15 199 15 stone"));
    let mut initial = Vec::new();
    for (z, id, target) in [
        (4, "wheat", "decorated_pot"),
        (8, "carrot", "decorated_pot"),
        (12, "wheat", "chest"),
    ] {
        let command = format!(
            "setblock 4 200 {z} hopper[facing=east,enabled=true]{{Items:[{{Slot:0b,id:\"minecraft:{id}\",count:40,components:{{\"minecraft:custom_data\":{{h282:1}}}}}},{{Slot:4b,id:\"minecraft:diamond\",count:2}}],TransferCooldown:0}}"
        );
        assert!(game.run_command(&command));
        let content = if target == "decorated_pot" {
            "item:{id:\"minecraft:wheat\",count:3,components:{\"minecraft:custom_data\":{h282:1}}}"
        } else {
            "Items:[{Slot:0b,id:\"minecraft:wheat\",count:3,components:{\"minecraft:custom_data\":{h282:1}}}]"
        };
        assert!(game.run_command(&format!("setblock 5 200 {z} {target}{{{content}}}")));
        assert_eq!(count(&game, (4, 200, z), 0), 40);
        assert_eq!(count(&game, (4, 200, z), 4), 2);
        if target == "decorated_pot" {
            assert!(!game.world.block_entities.contains_key(&(5, 200, z)));
            assert!(
                game.containers().view((5, 200, z), false).is_none(),
                "generic discovery stays unchanged"
            );
            let (tag, item) = pot(&game, z);
            assert_eq!(item.count, 3);
            assert_eq!(&*item.item, "minecraft:wheat");
            initial.push((z, tag, item));
        }
    }
    assert_eq!(count(&game, (5, 200, 12), 0), 3);
    let start = game.world.game_time;
    let mut failures = Vec::new();
    for elapsed in 1..=217 {
        game.world.game_time = start + elapsed;
        for z in [4, 8, 12] {
            game.tick_hopper((4, 200, z));
        }
        if [1, 9, 217].contains(&elapsed) {
            let n = ((elapsed - 1) / 8 + 1) as u32;
            assert_eq!(
                count(&game, (4, 200, 12), 0),
                40 - n,
                "ordinary hopper cadence"
            );
            assert_eq!(count(&game, (5, 200, 12), 0), 3 + n);
            assert_eq!(count(&game, (4, 200, 8), 0), 40, "different item rejected");
            assert_eq!(pot(&game, 8).1.count, 3);
            for z in [4, 8, 12] {
                assert_eq!(count(&game, (4, 200, z), 4), 2);
            }
            let (mut saved, item) = pot(&game, 4);
            let mut before = initial[0].1.clone();
            if let (Tag::Compound(a), Tag::Compound(b)) = (&mut saved, &mut before) {
                a.remove(&"item".into());
                b.remove(&"item".into());
            }
            assert_eq!(saved, before, "raw metadata preserved");
            assert!(item.same_item_same_components(&initial[0].2));
            let donor = count(&game, (4, 200, 4), 0);
            assert_eq!(donor + item.count, 43, "actual conserved inventory");
            assert!(game.containers().view((5, 200, 4), false).is_none());
            if donor != 40 - n || item.count != 3 + n {
                failures.push((elapsed, donor, item.count));
            }
        }
    }
    assert_eq!(game.world.game_time - start, 217);
    assert!(
        failures.is_empty(),
        "actual hopper/pot transfer missing: {failures:?}"
    );
}
#[test]
#[ignore = "daily"]
fn actual_hopper_pulls_from_the_saved_pot_slot() {
    let mut resources = None;
    let mut game = server_game(&mut resources);
    game.build_registries();
    game.set_allow_commands(true);
    game.block_ticks
        .add_empty_chunk(BlockPos::new(0, 0, 0).chunk())
        .unwrap();
    assert!(game.run_command("fill 0 199 0 15 199 15 stone"));
    assert!(
        game.run_command("setblock 5 201 4 decorated_pot{item:{id:\"minecraft:wheat\",count:2}}")
    );
    assert!(
        game.run_command("setblock 5 200 4 hopper[facing=down,enabled=true]{TransferCooldown:0}")
    );
    let start = game.world.game_time;
    for elapsed in 1..=9 {
        game.world.game_time = start + elapsed;
        game.tick_hopper((5, 200, 4));
    }
    let Some(BlockEntity::Chest(slots)) = game.world.block_entities.get(&(5, 200, 4)) else {
        panic!("hopper inventory missing");
    };
    let held: u32 = slots.iter().flatten().map(|s| s.count).sum();
    assert_eq!(held, 2, "the hopper took both items");
    let tag = spill::saved_entity(&game.world, [5, 201, 4]).expect("saved pot");
    assert!(tag.get("item").is_none(), "the pot is empty");
}
/// A pot's saved item is taken in against the world's item prototypes, as the
/// hopper's slots are: a hopper full of ore saved with a value equal to the
/// prototype (`max_stack_size:64`) still pulls the pot's ore saved the same way,
/// and a broken pot spills it as the same stack.
#[test]
#[ignore = "daily"]
fn a_pots_redundant_saved_value_stacks_with_the_hoppers() {
    let mut resources = None;
    let mut game = server_game(&mut resources);
    game.build_registries();
    game.set_allow_commands(true);
    game.block_ticks
        .add_empty_chunk(BlockPos::new(0, 0, 0).chunk())
        .unwrap();
    assert!(game.run_command("fill 0 199 0 15 199 15 stone"));
    let ore = r#"id:"minecraft:iron_ore",components:{"minecraft:max_stack_size":64}"#;
    let plain = |count| ItemStack::new("minecraft:iron_ore", count);
    assert!(game.run_command(&format!(
        "setblock 5 201 4 decorated_pot{{item:{{{ore},count:2}}}}"
    )));
    let tag = spill::saved_entity(&game.world, [5, 201, 4]).expect("saved pot");
    assert_eq!(pot_item(&tag, game.items()), Some(plain(2)));
    let slots = (0..5)
        .map(|slot| format!("{{Slot:{slot}b,{ore},count:10}}"))
        .collect::<Vec<_>>()
        .join(",");
    assert!(game.run_command(&format!(
        "setblock 5 200 4 hopper[facing=down,enabled=true]{{Items:[{slots}],TransferCooldown:0}}"
    )));
    let start = game.world.game_time;
    for elapsed in 1..=9 {
        game.world.game_time = start + elapsed;
        game.tick_hopper((5, 200, 4));
    }
    let Some(BlockEntity::Chest(slots)) = game.world.block_entities.get(&(5, 200, 4)) else {
        panic!("hopper inventory missing");
    };
    assert!(
        slots
            .iter()
            .flatten()
            .all(|s| s.same_item_same_components(&plain(1)))
    );
    let held: u32 = slots.iter().flatten().map(|s| s.count).sum();
    assert_eq!(held, 52, "the hopper took both of the pot's ore");
    // A pot broken with ore saved in it spills the world's stack.
    assert!(game.run_command(&format!(
        "setblock 7 200 4 decorated_pot{{item:{{{ore},count:3}}}}"
    )));
    assert!(game.run_command("setblock 7 200 4 air destroy"));
    let spilled: Vec<ItemStack> = game
        .spill
        .spawns
        .iter()
        .map(|s| s.stack.clone())
        .chain(game.dropped.iter().map(|e| e.stack.clone()))
        .filter(|s| &*s.item == "minecraft:iron_ore")
        .collect();
    assert!(!spilled.is_empty(), "the pot's ore spilled");
    assert!(
        spilled
            .iter()
            .all(|s| s.same_item_same_components(&plain(1)))
    );
}
