use super::*;
use crate::game::native_entity_refs::tests::with_game;
#[test]
#[ignore = "daily"]
fn registered_presence_uses_actual_catalog_and_stack_patch() {
    with_game(|game| {
        game.build_registries();
        game.set_allow_commands(true);
        let key = "minecraft:jukebox_playable";
        assert!(
            game.items()
                .get("minecraft:music_disc_cat")
                .unwrap()
                .components
                .iter()
                .any(|k| k == key)
        );
        assert!(
            !game
                .items()
                .get("minecraft:stone")
                .unwrap()
                .components
                .iter()
                .any(|k| k == key)
        );
        // Supply the synthetic chunk before forceload's synchronous load barrier.
        game.world.chunks.insert(
            (0, 0),
            std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
        );
        assert!(game.run_command("forceload add 0 0 15 15"));
        assert!(game.world.loaded(4, 4));
        assert!(game.run_command("setblock 4 199 4 stone"));
        assert!(game.run_command("setblock 4 200 4 chest{Items:[{Slot:0b,id:\"minecraft:music_disc_cat\",count:1},{Slot:1b,id:\"minecraft:stone\",count:1},{Slot:2b,id:\"minecraft:stone\",count:1,components:{\"minecraft:jukebox_playable\":\"minecraft:cat\",\"minecraft:custom_data\":{h193:1}}},{Slot:3b,id:\"minecraft:music_disc_cat\",count:1,components:{\"!minecraft:jukebox_playable\":{},\"minecraft:custom_data\":{h193:1}}}]}"));
        assert!(game.run_command("scoreboard objectives add h193 dummy"));
        let clock = game.world.game_time;
        let horizon_client::containers::BlockEntity::Chest(stacks) =
            game.world.block_entities.get(&(4, 200, 4)).unwrap()
        else {
            panic!("actual chest missing")
        };
        let stacks = stacks.clone();
        assert_eq!(stacks.len(), 27);
        assert!(
            stacks[0].as_ref().unwrap().extra.is_none(),
            "plain modeled stack has no patch"
        );
        assert!(
            stacks[2]
                .as_ref()
                .unwrap()
                .extra
                .as_ref()
                .unwrap()
                .other(key)
                .is_some()
        );
        assert!(
            stacks[3]
                .as_ref()
                .unwrap()
                .extra
                .as_ref()
                .unwrap()
                .other("!minecraft:jukebox_playable")
                .is_some()
        );
        let saved = game.block_entity_nbt([4, 200, 4]).unwrap();
        let mut failures = Vec::new();
        for (slot, present) in [true, false, true, false].into_iter().enumerate() {
            let stack = stacks[slot].as_ref().unwrap();
            assert_eq!(stack.count, 1);
            for neg in [false, true] {
                let expected = present != neg;
                let term = format!("{}minecraft:jukebox_playable", if neg { "!" } else { "" });
                let predicate = ItemInput {
                    id: String::new(),
                    tag: false,
                    any: true,
                    components: Some(format!("[{term}]")),
                };
                if game.stack_matches(&predicate, stack) != expected {
                    failures.push(format!("direct slot{slot} {term}"));
                }
                for sign in ["if", "unless"] {
                    for (name, n) in [("r", 91), ("s", 17)] {
                        assert!(
                            game.run_command(&format!("scoreboard players set #{name} h193 {n}"))
                        );
                    }
                    let accepted = game.run_command(&format!("execute store result score #r h193 store success score #s h193 {sign} items block 4 200 4 container.{slot} *[{term}]"));
                    let yes = if sign == "if" { expected } else { !expected };
                    let score = |name| game.score.board.score(name, "h193").unwrap().value;
                    if (accepted, score("#r"), score("#s")) != (yes, i32::from(yes), i32::from(yes))
                    {
                        failures.push(format!("command slot{slot} {sign} {term}"));
                    }
                }
            }
        }
        let plain = ItemStack::new("minecraft:music_disc_cat", 1);
        assert!(plain.extra.is_none());
        let p = ItemInput {
            id: String::new(),
            tag: false,
            any: true,
            components: Some("[minecraft:jukebox_playable]".into()),
        };
        if !game.stack_matches(&p, &plain) {
            failures.push("no-raw modeled prototype".into());
        }
        assert_eq!(
            game.block_entity_nbt([4, 200, 4]).unwrap(),
            saved,
            "read-only saved inventory"
        );
        assert_eq!(game.world.game_time, clock, "zero actor ticks");
        assert!(game.world.loaded(4, 4));
        assert!(
            failures.is_empty(),
            "actual effective component presence mismatches: {failures:?}"
        );
    });
}
