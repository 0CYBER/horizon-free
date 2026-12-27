use super::*;
use horizon_client::{chunk::Chunk, containers::BlockEntity, save};
use horizon_core::nbt::{Compound, Tag};
use std::sync::Arc;

fn slot(game: &Game<'_>, index: usize) -> ItemStack {
    let Some(BlockEntity::Chest(items)) = game.world.block_entities.get(&(12, 200, 4)) else {
        panic!("actual command-created chest required");
    };
    items[index]
        .clone()
        .expect("actual inventory slot must be occupied")
}

fn decorations(stack: &ItemStack) -> Option<Tag> {
    save::item_to_nbt(stack)
        .get("components")?
        .get("minecraft:pot_decorations")
        .cloned()
}

#[test]
#[ignore = "daily"]
fn loot_mine_copies_actual_empty_and_right_pot_components_into_the_chest() {
    let root = std::path::PathBuf::from(
        std::env::var_os("HORIZON_TEST_RESOURCES").expect("prepared resources required"),
    );
    let mut resources = None;
    let mut game = crate::game::game_tests::tests::loaded_game(
        &mut resources,
        root,
        crate::game::execution_role::ExecutionRole::IntegratedServer,
    );
    game.build_registries();
    game.set_allow_commands(true);
    game.world
        .chunks
        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
    game.block_ticks
        .add_empty_chunk(ChunkPos::new(0, 0))
        .unwrap();
    assert!(game.run_command("forceload add 0 0"));
    assert!(game.run_command("fill 0 199 0 15 199 15 stone"));
    assert!(
        game.run_command(
            "setblock 12 200 4 chest[facing=north,type=single,waterlogged=false] strict"
        )
    );
    assert!(game.run_command("item replace block 12 200 4 container.26 with minecraft:diamond 7"));
    assert!(game.run_command("item replace block 12 200 4 container.2 with minecraft:decorated_pot[minecraft:pot_decorations={}] 1"));
    let empty = Tag::Compound(Compound::new());
    assert_eq!(
        (&*slot(&game, 26).item, slot(&game, 26).count),
        ("minecraft:diamond", 7)
    );
    assert_eq!(
        decorations(&slot(&game, 2)),
        Some(empty.clone()),
        "direct-item parser/encoder positive control"
    );
    assert!(
        slot(&game, 2)
            .extra
            .as_ref()
            .unwrap()
            .pot_decorations
            .is_some()
    );
    let start = game.world.game_time;
    let right = "minecraft:angler_pottery_sherd";
    let mut failures = Vec::new();
    for (x, nbt, decorated) in [
        (4, "", false),
        (
            7,
            r#"{sherds:{right:{id:"minecraft:angler_pottery_sherd"}}}"#,
            true,
        ),
    ] {
        assert!(game.run_command(&format!(
            "setblock {x} 200 4 decorated_pot[facing=north,cracked=false,waterlogged=false]{nbt} strict"
        )));
        let pos = [x, 200, 4];
        let state = game.world.block(x, 200, 4);
        let actual = game.pack.assets.registry.state(state).unwrap();
        assert_eq!(&*actual.name, "minecraft:decorated_pot");
        assert_eq!(
            actual.properties.get("cracked").map(String::as_str),
            Some("false")
        );
        assert_eq!(
            game.world.block(x, 199, 4),
            game.pack
                .assets
                .registry
                .default_state("minecraft:stone")
                .unwrap()
        );
        let before = game.pot_data(pos).expect("actual source block entity read");
        assert_eq!(
            before.get("id"),
            Some(&Tag::String("minecraft:decorated_pot".into()))
        );
        for (key, value) in [("x", x), ("y", 200), ("z", 4)] {
            assert_eq!(before.get(key), Some(&Tag::Int(value)));
        }
        if decorated {
            assert_eq!(
                before
                    .get("sherds")
                    .and_then(|t| t.get("right"))
                    .and_then(|t| t.get("id")),
                Some(&Tag::String(right.into())),
                "actual admitted source sherd"
            );
        } else {
            assert!(before.get("sherds").is_none());
        }
        assert!(before.get("item").is_none() && before.get("LootTable").is_none());
        assert!(game.run_command("item replace block 12 200 4 container.0 with minecraft:stone 3"));
        let initial = slot(&game, 0);
        assert_eq!((&*initial.item, initial.count), ("minecraft:stone", 3));
        assert!(game.run_command(&format!(
            "loot replace block 12 200 4 container.0 1 mine {x} 200 4"
        )));
        let out = slot(&game, 0);
        assert_eq!(
            (&*out.item, out.count),
            ("minecraft:decorated_pot", 1),
            "inventory is the count authority"
        );
        let expected = if decorated {
            Tag::compound([("right", Tag::compound([("id", Tag::String(right.into()))]))])
        } else {
            empty.clone()
        };
        if decorations(&out) != Some(expected) {
            failures.push(format!(
                "source {x}: actual saved output pot_decorations missing/wrong"
            ));
        }
        let modeled = out.extra.as_ref().and_then(|d| d.pot_decorations.as_ref());
        if modeled.is_none_or(|sides| {
            sides.iter().enumerate().any(|(i, item)| {
                if decorated && i == 2 {
                    item.as_ref()
                        .is_none_or(|s| &*s.item != right || s.count != 1)
                } else {
                    item.is_some()
                }
            })
        }) {
            failures.push(format!(
                "source {x}: actual output component state missing/wrong"
            ));
        }
        assert_eq!(
            game.pot_data(pos),
            Some(before),
            "mine leaves the actual source unchanged"
        );
        assert_eq!(game.world.block(x, 200, 4), state);
        assert_eq!(
            (&*slot(&game, 26).item, slot(&game, 26).count),
            ("minecraft:diamond", 7)
        );
        assert_eq!(decorations(&slot(&game, 2)), Some(empty.clone()));
        assert_eq!(game.world.game_time, start);
    }
    assert!(game.run_command("setblock 10 200 4 dirt strict"));
    assert!(game.run_command("loot replace block 12 200 4 container.0 1 mine 10 200 4"));
    let plain = slot(&game, 0);
    assert_eq!((&*plain.item, plain.count), ("minecraft:dirt", 1));
    assert!(decorations(&plain).is_none());
    assert_eq!(game.world.game_time, start);
    assert!(
        failures.is_empty(),
        "actual loot-mine component-copy failures: {failures:#?}"
    );
}
#[test]
#[ignore = "daily"]
fn loot_mine_uses_the_actual_stand_or_server_executor_presence() {
    let root = std::path::PathBuf::from(
        std::env::var_os("HORIZON_TEST_RESOURCES").expect("prepared resources required"),
    );
    let mut resources = None;
    let mut game = crate::game::game_tests::tests::loaded_game(
        &mut resources,
        root,
        crate::game::execution_role::ExecutionRole::IntegratedServer,
    );
    game.build_registries();
    game.set_allow_commands(true);
    game.world
        .chunks
        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
    game.block_ticks
        .add_empty_chunk(ChunkPos::new(0, 0))
        .unwrap();
    assert!(game.run_command("forceload add 0 0"));
    assert!(game.run_command("fill 0 199 0 15 199 15 stone"));

    game.command_source = Some(crate::game::commands::execute::Source {
        silent: false,
        ..game.server_source()
    });
    assert!(game.source_entity().is_none());
    assert!(game.run_command("execute unless entity @s"));
    assert!(game.run_command("setblock 12 200 4 chest strict"));
    assert!(game.run_command("setblock 2 200 4 snow[layers=1] strict"));
    assert!(game.run_command("setblock 4 200 4 dirt strict"));
    assert!(game.run_command("item replace block 12 200 4 container.26 with diamond 7"));
    assert!(game.run_command("item replace block 12 200 4 container.2 with diamond_shovel"));
    assert_eq!(&*slot(&game, 2).item, "minecraft:diamond_shovel");
    assert!(game.run_command("execute if items block 12 200 4 container.2 #minecraft:shovels"));
    assert!(
        game.run_command(
            "summon armor_stand 8.5 200 8.5 {UUID:[I;60,0,0,1],Health:20f,NoGravity:1b}"
        )
    );
    let stand = "0000003c-0000-0000-0000-000000000001";
    assert!(game.run_command(&format!("execute as {stand} if entity @s[type=armor_stand,nbt={{UUID:[I;60,0,0,1],Health:20f,NoGravity:1b,Pos:[8.5d,200d,8.5d]}}]")));
    let id = game
        .armor_stands
        .iter()
        .find(|s| game.persist.uuids.get(&s.id) == Some(&[60, 0, 0, 1]))
        .unwrap()
        .id;
    let before_stand = game.command_target_nbt(Target::Stand(id)).unwrap();
    assert_eq!(
        before_stand.get("UUID"),
        Some(&Tag::IntArray(vec![60, 0, 0, 1]))
    );
    let clock = game.world.game_time;
    // Unconditional dirt proves both sources really execute the same path.
    for (as_stand, x, expected) in [
        (false, 4, "minecraft:dirt"),
        (true, 4, "minecraft:dirt"),
        (false, 2, "minecraft:emerald"),
        (true, 2, "minecraft:snowball"),
    ] {
        assert!(game.source_entity().is_none());
        assert!(game.run_command("item replace block 12 200 4 container.0 with emerald 4"));
        let before = slot(&game, 0);
        let state = game.world.block(x, 200, 4);
        let prefix = if as_stand {
            format!("execute as {stand} run ")
        } else {
            String::new()
        };
        assert!(game.run_command(&format!(
            "{prefix}loot replace block 12 200 4 container.0 mine {x} 200 4 diamond_shovel"
        )));
        let actual = slot(&game, 0);
        assert_eq!(
            &*actual.item, expected,
            "executor stand={as_stand}, block x={x}"
        );
        if !as_stand && x == 2 {
            assert_eq!(actual, before);
        } else {
            assert_eq!(actual.count, 1);
        }
        assert_eq!(
            (&*slot(&game, 26).item, slot(&game, 26).count),
            ("minecraft:diamond", 7)
        );
        assert_eq!(&*slot(&game, 2).item, "minecraft:diamond_shovel");
        assert_eq!(game.world.block(x, 200, 4), state);
        assert_eq!(
            game.command_target_nbt(Target::Stand(id)).unwrap(),
            before_stand
        );
        assert_eq!(game.world.game_time, clock);
    }
}
