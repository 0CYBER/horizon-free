use crate::game::commands::items::Slot;
use crate::game::{Audio, Game, Options, Progress, Settings, load_resources};

fn with_game(check: impl FnOnce(&mut Game<'_>)) {
    with_float_providers(&[], check);
}

/// A game with these `context_float_provider`s in place of vanilla's.
fn with_float_providers(floats: &[(&str, &str)], check: impl FnOnce(&mut Game<'_>)) {
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let scratch = tempfile::tempdir().unwrap();
    let settings = Settings::default();
    let mut loaded = load_resources(
        horizon_assets::resource_source::ResourceRoot::directory(root.clone()),
        Vec::new(),
        None,
        &root,
        &settings,
        std::time::Instant::now(),
        false,
        crate::game::execution_role::ExecutionRole::IntegratedServer,
        &Progress::new(),
        &mut |_, _| unreachable!(),
    )
    .unwrap();
    if !floats.is_empty() {
        let dir = scratch.path().join("data/minecraft/context_float_provider");
        std::fs::create_dir_all(&dir).unwrap();
        for (name, provider) in floats {
            std::fs::write(dir.join(format!("{name}.json")), provider).unwrap();
        }
        let resources = std::sync::Arc::get_mut(&mut loaded.resources).unwrap();
        resources.rest.get_mut().unwrap().providers =
            horizon_client::providers::Providers::load(scratch.path());
    }
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.clone();
    options.game_dir = Some(scratch.path().to_path_buf());
    options.execution_role = crate::game::execution_role::ExecutionRole::IntegratedServer;
    let mut game = Game::new(
        &loaded.resources,
        loaded.pack,
        loaded.gui.unwrap(),
        options,
        settings,
        Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
            root.clone(),
        )),
        None,
    )
    .unwrap();
    game.build_registries();

    game.set_allow_commands(true);
    game.world.chunks.insert(
        (0, 0),
        std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
    );
    game.block_ticks
        .add_empty_chunk(horizon_core::position::ChunkPos::new(0, 0))
        .unwrap();
    assert!(game.run_command("forceload add 0 0"));
    check(&mut game);
}

#[test]
#[ignore = "daily"]
fn item_replace_jukebox_accepts_music_disc_cat() {
    with_game(|game| {
        assert!(game.run_command("setblock 4 200 4 jukebox"));
        assert!(
            game.run_command(
                "item replace block 4 200 4 container.0 with minecraft:music_disc_cat"
            )
        );
        assert_eq!(
            game.slot_get(&Slot::Block([4, 200, 4], 0))
                .map(|s| (s.item.to_string(), s.count)),
            Some(("minecraft:music_disc_cat".into(), 1))
        );
    });
}

/// `SetItemCountFunction` takes any `ContextIntProvider`, and `Registry.byNameCodec` reads a type
/// without a namespace as `minecraft`'s.
#[test]
#[ignore = "daily"]
fn item_modify_reads_binomial_counts_and_types_without_a_namespace() {
    with_game(|game| {
        assert!(game.run_command("setblock 4 200 4 chest"));
        for (modifier, count) in [
            (r#"{type:"set_count",count:5}"#, 5),
            (
                r#"{type:"minecraft:set_count",count:{type:"minecraft:binomial",n:10,p:1.0}}"#,
                10,
            ),
            (
                r#"{type:"set_count",count:{type:"uniform",min:{type:"binomial",n:7,p:1.0},max:7}}"#,
                7,
            ),
            (
                r#"{type:"set_count",count:{type:"conditional",condition:{type:"all_of",terms:[]},on_true:7,on_false:3}}"#,
                7,
            ),
            (
                r#"{type:"set_count",count:{type:"number_dispatcher",cases:[{condition:{type:"any_of",terms:[]},value:7}],default:3}}"#,
                3,
            ),
            (
                r#"{type:"set_count",count:{type:"weighted_list",distribution:[{data:7,weight:1}]}}"#,
                7,
            ),
            (r#"{type:"set_count",count:{type:"constant",value:3}}"#, 3),
        ] {
            assert!(
                game.run_command("item replace block 4 200 4 container.0 with minecraft:stone")
            );
            assert!(game.run_command(&format!("item modify block 4 200 4 container.0 {modifier}")));
            assert_eq!(
                game.slot_get(&Slot::Block([4, 200, 4], 0)).map(|s| s.count),
                Some(count),
                "{modifier}"
            );
        }
    });
}

/// `LimitCount` and `SetItemDamageFunction` take any number provider, and one that divides by zero
/// reads as 0, as does a storage that holds none. `Mth.nextFloat` takes the minimum of a range that
/// runs backwards.
#[test]
#[ignore = "daily"]
fn item_modify_limits_and_damages_by_number_providers() {
    let three = r#"{type:"minecraft:constant",value:3}"#;
    let twenty = r#"{type:"minecraft:constant",value:20}"#;
    let half = r#"{type:"minecraft:constant",value:0.5}"#;
    let zero = r#"{type:"minecraft:div",left:1,right:0}"#;
    let stored = r#"{type:"minecraft:storage",storage:"test:numbers",path:"a"}"#;
    let picked = format!(
        r#"{{type:"conditional",condition:{{type:"any_of",terms:[]}},on_true:5,on_false:{three}}}"#
    );
    let limit = |limit: &str| format!(r#"{{type:"minecraft:limit_count",limit:{limit}}}"#);
    let damage = |damage: &str| format!(r#"{{type:"minecraft:set_damage",damage:{damage}}}"#);
    let backwards = r#"{"type":"uniform","min":0.5,"max":-99.0}"#;
    with_float_providers(&[("backwards", backwards)], |game| {
        assert!(game.run_command("setblock 4 200 4 chest"));
        for (item, modifier, expected) in [
            ("stone 10", limit("{max:3}"), (3, 0)),
            ("stone 10", limit("{min:20}"), (20, 0)),
            ("stone 10", limit("{min:4,max:16}"), (10, 0)),
            ("stone 10", limit("{min:20,max:5}"), (20, 0)),
            ("stone 10", limit(&format!("{{max:{three}}}")), (3, 0)),
            ("stone 10", limit(&format!("{{min:{twenty}}}")), (20, 0)),
            ("stone 10", limit(&format!("{{max:{picked}}}")), (3, 0)),
            (
                "stone 10",
                limit(&format!(r#"{{max:{{type:"add",inputs:[{picked}]}}}}"#)),
                (3, 0),
            ),
            ("stone 10", limit(&format!("{{max:{zero}}}")), (0, 0)),
            ("stone 10", limit(&format!("{{max:{stored}}}")), (0, 0)),
            ("iron_sword", damage("0.5"), (1, 125)),
            ("iron_sword", damage(half), (1, 125)),
            (
                "iron_sword",
                damage(&format!(r#"{{type:"uniform",min:{half},max:{half}}}"#)),
                (1, 125),
            ),
            ("iron_sword", damage(backwards), (1, 125)),
            ("iron_sword", damage(r#""backwards""#), (1, 125)),
            (
                "iron_sword",
                damage(r#"{type:"minecraft:mul",inputs:[0.5,1.0]}"#),
                (1, 125),
            ),
            (
                "iron_sword",
                damage(r#"{type:"minecraft:div",left:1.0,right:0.0}"#),
                (1, 250),
            ),
        ] {
            assert!(game.run_command(&format!(
                "item replace block 4 200 4 container.0 with minecraft:{item}"
            )));
            assert!(game.run_command(&format!("item modify block 4 200 4 container.0 {modifier}")));
            let found = game
                .slot_get(&Slot::Block([4, 200, 4], 0))
                .map(|s| (s.count, s.damage));
            assert_eq!(found.unwrap_or_default(), expected, "{modifier}");
        }
        // `ContextFloatProviders.DIRECT_CODEC`: a number or a provider with its `type`.
        assert!(
            game.run_command("item replace block 4 200 4 container.0 with minecraft:iron_sword")
        );
        let untyped = damage("{min:0.5,max:0.5}");
        assert!(!game.run_command(&format!("item modify block 4 200 4 container.0 {untyped}")));
        let kept = game.slot_get(&Slot::Block([4, 200, 4], 0)).unwrap();
        assert_eq!((kept.count, kept.damage), (1, 0));
    });
}

/// `StoredNumberAccess.getNumericTag`: a path that finds one number reads it, through
/// `Number.intValue` or `floatValue`; anything else is the fallback.
#[test]
#[ignore = "daily"]
fn item_modify_reads_numbers_from_command_storage() {
    with_game(|game| {
        assert!(game.run_command("setblock 4 200 4 chest"));
        assert!(game.run_command(
            r#"data merge storage test:numbers {a:4,d:3.9d,half:0.5f,text:"9",many:[1,2]}"#
        ));
        let stored = |path: &str| {
            format!(r#"{{type:"storage",storage:"test:numbers",path:"{path}",fallback:6}}"#)
        };
        let count = |n: &str| format!(r#"{{type:"set_count",count:{n}}}"#);
        for (item, modifier, expected) in [
            ("stone", count(&stored("a")), (4, 0)),
            ("stone", count(&stored("d")), (3, 0)),
            ("stone", count(&stored("text")), (6, 0)),
            ("stone", count(&stored("many[]")), (6, 0)),
            ("stone", count(&stored("unset")), (6, 0)),
            // `NbtPathArgument` reads up to a space.
            ("stone", count(&stored("a b")), (4, 0)),
            (
                "stone 10",
                format!(
                    r#"{{type:"limit_count",limit:{{max:{{type:"add",inputs:[{},1]}}}}}}"#,
                    stored("a")
                ),
                (5, 0),
            ),
            (
                "iron_sword",
                format!(r#"{{type:"set_damage",damage:{}}}"#, stored("half")),
                (1, 125),
            ),
        ] {
            assert!(game.run_command(&format!(
                "item replace block 4 200 4 container.0 with minecraft:{item}"
            )));
            assert!(game.run_command(&format!("item modify block 4 200 4 container.0 {modifier}")));
            let found = game
                .slot_get(&Slot::Block([4, 200, 4], 0))
                .map(|s| (s.count, s.damage));
            assert_eq!(found, Some(expected), "{modifier}");
        }
        // `StoredNumberAccess.MAP_CODEC` needs both fields, and a path that parses.
        for fields in [
            r#"storage:"test:numbers""#,
            r#"path:"a""#,
            r#"storage:"test:numbers",path:"a..b""#,
            r#"storage:"Not An Id",path:"a""#,
        ] {
            let modifier = count(&format!(r#"{{type:"storage",{fields}}}"#));
            assert!(
                !game.run_command(&format!("item modify block 4 200 4 container.0 {modifier}")),
                "{modifier}"
            );
        }
        assert!(game.run_command(&format!(
            r#"item modify block 4 200 4 container.0 {{type:"set_enchantments",enchantments:{{"minecraft:unbreaking":{}}}}}"#,
            stored("d")
        )));
        let sword = game.slot_get(&Slot::Block([4, 200, 4], 0)).unwrap();
        assert_eq!(
            sword.crafting_enchantments(),
            [("minecraft:unbreaking".into(), 3)]
        );
    });
}

#[test]
#[ignore = "daily"]
fn loot_empty_replace_jukebox_preserves_music_disc_13() {
    with_game(|game| {
        assert!(game.run_command("setblock 4 200 4 jukebox"));
        assert!(
            game.run_command("item replace block 4 200 4 container.0 with minecraft:music_disc_13")
        );
        assert_eq!(
            game.slot_get(&Slot::Block([4, 200, 4], 0))
                .unwrap()
                .item
                .as_ref(),
            "minecraft:music_disc_13"
        );
        assert!(game.run_command(r#"loot replace block 4 200 4 container.0 1 loot {"pools":[]}"#));
        assert_eq!(
            game.slot_get(&Slot::Block([4, 200, 4], 0))
                .map(|s| (s.item.to_string(), s.count)),
            Some(("minecraft:music_disc_13".into(), 1))
        );
    });
}

#[test]
#[ignore = "daily"]
fn loot_replace_furnace_fuel_refuses_non_fuel() {
    with_game(|game| {
        assert!(game.run_command("setblock 4 200 4 furnace"));
        assert!(game.run_command("item replace block 4 200 4 container.1 with minecraft:coal 3"));
        assert!(game.run_command(r#"loot replace block 4 200 4 container.1 1 loot {"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:diamond"}]}]}"#));
        assert_eq!(
            game.slot_get(&Slot::Block([4, 200, 4], 1))
                .map(|s| (s.item.to_string(), s.count)),
            Some(("minecraft:coal".into(), 3))
        );
    });
}

#[test]
#[ignore = "daily"]
fn item_replace_from_chest_caps_furnace_stacks() {
    with_game(|game| {
        assert!(game.run_command("setblock 4 200 4 furnace"));
        // A saved chest stack may hold 99 of a 64-maximum item. Copying it
        // with `/item replace ... from ...` (loot generation would split an
        // over-limit roll into 64+36 first, so it never reaches the writer
        // over the limit) must store the furnace `setItem` limitSize: 64,
        // in the input and fuel alike.
        assert!(game.run_command(
            r#"setblock 8 200 4 chest{Items:[{Slot:0b,id:"minecraft:coal",count:99},{Slot:1b,id:"minecraft:cobblestone",count:99}]}"#
        ));
        let source = |game: &mut Game<'_>, i| {
            game.slot_get(&Slot::Block([8, 200, 4], i))
                .map(|s| (s.item.to_string(), s.count))
        };
        assert_eq!(source(game, 0), Some(("minecraft:coal".into(), 99)));
        assert_eq!(source(game, 1), Some(("minecraft:cobblestone".into(), 99)));
        assert!(
            game.run_command(
                "item replace block 4 200 4 container.0 from block 8 200 4 container.1"
            )
        );
        assert_eq!(
            game.slot_get(&Slot::Block([4, 200, 4], 0))
                .map(|s| (s.item.to_string(), s.count)),
            Some(("minecraft:cobblestone".into(), 64))
        );
        assert!(
            game.run_command(
                "item replace block 4 200 4 container.1 from block 8 200 4 container.0"
            )
        );
        assert_eq!(
            game.slot_get(&Slot::Block([4, 200, 4], 1))
                .map(|s| (s.item.to_string(), s.count)),
            Some(("minecraft:coal".into(), 64))
        );
        // The copy leaves the source stacks untouched.
        assert_eq!(source(game, 0), Some(("minecraft:coal".into(), 99)));
        assert_eq!(source(game, 1), Some(("minecraft:cobblestone".into(), 99)));
    });
}

#[test]
#[ignore = "daily"]
fn loot_replace_clears_empty_position_and_writes_following_real_item() {
    with_game(|game| {
        assert!(game.run_command("setblock 4 200 4 chest"));
        assert!(game.run_command("item replace block 4 200 4 container.0 with minecraft:stone 5"));
        assert!(game.run_command("item replace block 4 200 4 container.1 with minecraft:stick 3"));
        assert!(game.run_command(
            r#"loot replace block 4 200 4 container.0 2 loot {"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:iron_ingot","modifier":{"type":"minecraft:set_count","count":0}}]},{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:diamond"}]}]}"#,
        ));
        assert_eq!(game.slot_get(&Slot::Block([4, 200, 4], 0)), None);
        assert_eq!(
            game.slot_get(&Slot::Block([4, 200, 4], 1))
                .map(|s| (s.item.to_string(), s.count)),
            Some(("minecraft:diamond".into(), 1))
        );
    });
}

#[test]
#[ignore = "daily"]
fn item_commands_bypass_block_acceptance() {
    with_game(|game| {
        for slot in [1, 2] {
            // Destroy first so repeated rows also place a fresh container.
            assert!(game.run_command("setblock 4 200 4 furnace destroy"));
            assert!(game.run_command(&format!(
                "item replace block 4 200 4 container.{slot} with minecraft:diamond 2"
            )));
            assert_eq!(
                game.slot_get(&Slot::Block([4, 200, 4], slot))
                    .map(|s| (s.item.to_string(), s.count)),
                Some(("minecraft:diamond".into(), 2))
            );
            assert!(game.run_command(&format!(
                r#"item modify block 4 200 4 container.{slot} {{"type":"minecraft:set_count","count":3}}"#
            )));
            assert_eq!(
                game.slot_get(&Slot::Block([4, 200, 4], slot))
                    .map(|s| (s.item.to_string(), s.count)),
                Some(("minecraft:diamond".into(), 3))
            );
        }
        for modify in [false, true] {
            assert!(game.run_command("setblock 4 200 4 jukebox destroy"));
            assert!(game.run_command(
                "item replace block 4 200 4 container.0 with minecraft:music_disc_cat"
            ));
            let command = if modify {
                r#"item modify block 4 200 4 container.0 {"type":"minecraft:set_count","count":0}"#
            } else {
                "item replace block 4 200 4 container.0 with minecraft:air"
            };
            assert!(game.run_command(command));
            assert!(game.slot_get(&Slot::Block([4, 200, 4], 0)).is_none());
        }
    });
}

#[test]
#[ignore = "daily"]
fn empty_loot_preserves_restricted_slots_but_clears_chest() {
    with_game(|game| {
        for (block, slot, item) in [
            ("furnace", 1, "coal"),
            ("furnace", 2, "iron_ingot"),
            ("brewing_stand", 0, "potion"),
            ("chiseled_bookshelf", 0, "book"),
            ("crafter{disabled_slots:[I;0]}", 0, "diamond"),
            ("chest", 0, "diamond"),
        ] {
            // An unchanged block state makes `setblock ... replace` fail.
            assert!(game.run_command(&format!("setblock 4 200 4 {block} destroy")));
            assert!(game.run_command(&format!(
                "item replace block 4 200 4 container.{slot} with minecraft:{item}"
            )));
            assert!(game.run_command(&format!(
                r#"loot replace block 4 200 4 container.{slot} 1 loot {{"pools":[]}}"#
            )));
            let actual = game
                .slot_get(&Slot::Block([4, 200, 4], slot))
                .map(|s| (s.item.to_string(), s.count));
            let expected = if block == "chest" {
                None
            } else {
                Some((format!("minecraft:{item}"), 1))
            };
            assert_eq!(actual, expected, "{block} slot {slot}");
        }
        assert!(game.run_command("setblock 4 200 4 chest destroy"));
        assert!(game.run_command(r#"loot replace block 4 200 4 container.0 1 loot {"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:diamond"}]}]}"#));
        assert_eq!(
            game.slot_get(&Slot::Block([4, 200, 4], 0))
                .map(|s| (s.item.to_string(), s.count)),
            Some(("minecraft:diamond".into(), 1))
        );
    });
}

/// `loot replace` with a `mine` source takes a drop only into a slot that accepts it
/// (`Container.canPlaceItem`): a furnace's fuel slot takes the coal an ore drops, refuses the
/// raw iron another ore drops and keeps what it held, while the input slot takes the raw iron.
#[test]
#[ignore = "daily"]
fn loot_replace_mine_fills_an_accepting_slot_and_leaves_a_refusing_one() {
    with_game(|game| {
        let slot = |game: &mut Game<'_>, n| {
            game.slot_get(&Slot::Block([4, 200, 4], n))
                .map(|s| (s.item.to_string(), s.count))
        };
        assert!(game.run_command("setblock 4 200 4 furnace"));
        // Accepts: a diamond pickaxe mines one coal out of coal ore, and coal is fuel.
        assert!(game.run_command("setblock 6 200 4 coal_ore"));
        assert!(game.run_command(
            "loot replace block 4 200 4 container.1 1 mine 6 200 4 minecraft:diamond_pickaxe"
        ));
        assert_eq!(slot(game, 1), Some(("minecraft:coal".into(), 1)));
        // Refuses: iron ore drops raw iron, which is not fuel; the coal stays.
        assert!(game.run_command("setblock 6 200 4 iron_ore"));
        assert!(game.run_command(
            "loot replace block 4 200 4 container.1 1 mine 6 200 4 minecraft:diamond_pickaxe"
        ));
        assert_eq!(slot(game, 1), Some(("minecraft:coal".into(), 1)));
        // The same drop goes into the input slot, which takes anything.
        assert!(game.run_command(
            "loot replace block 4 200 4 container.0 1 mine 6 200 4 minecraft:diamond_pickaxe"
        ));
        assert_eq!(slot(game, 0), Some(("minecraft:raw_iron".into(), 1)));
    });
}

/// The same for a `kill` source: a sheared sheep's loot is mutton, which a furnace's input slot
/// takes and its fuel slot refuses, leaving the coal there.
#[test]
#[ignore = "daily"]
fn loot_replace_kill_fills_an_accepting_slot_and_leaves_a_refusing_one() {
    with_game(|game| {
        let slot = |game: &mut Game<'_>, n| {
            game.slot_get(&Slot::Block([4, 200, 4], n))
                .map(|s| (s.item.to_string(), s.count))
        };
        assert!(game.run_command("setblock 4 200 4 furnace"));
        assert!(game.run_command("summon minecraft:sheep 8 200 8 {Sheared:1b,NoAI:1b}"));
        assert!(game.run_command("item replace block 4 200 4 container.1 with minecraft:coal 3"));
        // Refuses: mutton is not fuel.
        assert!(game.run_command(
            "loot replace block 4 200 4 container.1 1 kill @e[type=minecraft:sheep,limit=1]"
        ));
        assert_eq!(slot(game, 1), Some(("minecraft:coal".into(), 3)));
        // Accepts: the input slot takes the mutton (one or two of it).
        assert!(game.run_command(
            "loot replace block 4 200 4 container.0 1 kill @e[type=minecraft:sheep,limit=1]"
        ));
        let (item, count) = slot(game, 0).expect("the input slot took the drop");
        assert_eq!(item, "minecraft:mutton");
        assert!((1..=2).contains(&count), "{count}");
    });
}

fn run(game: &mut Game<'_>, command: &str) -> (bool, String) {
    game.chat_capture = Some(Vec::new());
    let ok = game.run_command(command);
    let said = game.chat_capture.take().unwrap_or_default();
    let said = said
        .iter()
        .map(|t| t.component().to_string())
        .collect::<Vec<_>>()
        .join("\n");
    (ok, said)
}

/// `LootCommand`: `mine <pos>` with no tool mines with an empty hand (`ItemStack.EMPTY`), whoever runs it;
/// `mainhand` reads the source's hand (`getSourceHandItem`); a source that is not a living entity gets
/// `commands.drop.no_held_items`, and one without an entity `permissions.requires.entity`.
#[test]
#[ignore = "daily"]
fn loot_mine_reads_a_hand_only_when_named_and_only_a_living_ones() {
    use crate::game::commands::{Target, execute::Source};
    use horizon_client::containers::BlockEntity;

    with_game(|game| {
        let slot = |game: &Game<'_>| {
            let Some(BlockEntity::Chest(items)) = game.world.block_entities.get(&(12, 200, 4))
            else {
                panic!("the chest the test placed");
            };
            items[0].clone()
        };
        assert!(game.run_command("fill 0 199 0 15 199 15 stone"));
        game.command_source = Some(Source {
            silent: false,
            ..game.server_source()
        });
        assert!(game.run_command("setblock 12 200 4 chest strict"));
        assert!(game.run_command("setblock 4 200 4 grass_block strict"));
        assert!(
            game.run_command("summon armor_stand 8.5 200 8.5 {UUID:[I;62,0,0,1],NoGravity:1b}")
        );
        assert!(game.run_command("summon marker 9.5 200 9.5 {UUID:[I;63,0,0,1]}"));
        let stand = "execute as 0000003e-0000-0000-0000-000000000001 run ";
        assert!(game.run_command(
            "item replace entity 0000003e-0000-0000-0000-000000000001 weapon.mainhand with \
             diamond_shovel[enchantments={silk_touch:1}]"
        ));
        let mine = "loot replace block 12 200 4 container.0 mine 4 200 4";
        // The stand's silk touch shovel, named: the grass block itself.
        assert!(run(game, &format!("{stand}{mine} mainhand")).0);
        assert_eq!(
            slot(game).map(|s| s.item.to_string()).as_deref(),
            Some("minecraft:grass_block")
        );
        // No tool named: an empty hand, so dirt, though the stand holds the shovel.
        assert!(run(game, &format!("{stand}{mine}")).0);
        assert_eq!(
            slot(game).map(|s| s.item.to_string()).as_deref(),
            Some("minecraft:dirt")
        );
        // A marker holds nothing. The marker is made the command's source directly: run through
        // `execute as`, the failed command prints nothing here, so its message could not be read.
        let marker = game
            .others
            .iter()
            .find(|o| o.kind == "minecraft:marker")
            .unwrap()
            .id;
        let server = game.command_source;
        game.command_source = server.map(|s| Source {
            entity: Some(Target::Other(marker)),
            ..s
        });
        let (ok, said) = run(game, &format!("{mine} mainhand"));
        assert!(
            !ok && said.contains("commands.drop.no_held_items"),
            "{said}"
        );
        // The server's own source has no entity.
        game.command_source = server;
        let (ok, said) = run(game, &format!("{mine} offhand"));
        assert!(
            !ok && said.contains("permissions.requires.entity"),
            "{said}"
        );
        assert_eq!(
            slot(game).map(|s| s.item.to_string()).as_deref(),
            Some("minecraft:dirt")
        );
    });
}

#[test]
#[ignore = "daily"]
fn loot_replace_uses_live_world_pack_tables() {
    use horizon_client::command::{Registries, network, vanilla};
    use horizon_client::lan::commands::CommandTree;
    use horizon_items::equipment::MAINHAND;
    use horizon_protocol::{
        buf::{Codec, Reader, Writer},
        packets::play::Commands,
        registry::Builtin,
    };

    const TABLE: &str = "loot_fixture:biome/plains";
    const COMMAND: &str = "loot replace entity @s weapon.mainhand loot ";

    with_game(|game| {
        let scratch = tempfile::tempdir().unwrap();
        game.world_root = scratch.path().to_path_buf();
        let pack = scratch.path().join("datapacks/loot_fixture");
        let tables = pack.join("data/loot_fixture/loot_table/biome");
        std::fs::create_dir_all(&tables).unwrap();
        std::fs::write(
            pack.join("pack.mcmeta"),
            r#"{"pack":{"description":"Loot command fixture"}}"#,
        )
        .unwrap();
        std::fs::write(
            tables.join("plains.json"),
            r#"{"type":"minecraft:chest","pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:dirt"}]}]}"#,
        )
        .unwrap();

        let root = game.options.resources.clone();
        let packs = game.open_world_datapacks(&[]).unwrap();
        game.open_world_tables(&packs, &root).unwrap();
        game.load_server_loot();
        game.load_world_state().unwrap();
        game.set_allow_commands(true);

        // The wire tree has the argument type, but not the world's reloadable registry.
        let builtin = Builtin::load(&Builtin::find(&root).unwrap()).unwrap();
        let permission = 2;
        let packet = CommandTree::load(&root)
            .unwrap()
            .packet(permission, false, &builtin);
        let mut wire = Writer::new();
        Commands::write(&packet, &mut wire);
        let packet = Commands::read(&mut Reader::new(&wire.data)).unwrap();
        let client = network::from_packet(&packet, vanilla::dispatcher());
        // The client receives its permission separately from ClientboundCommandsPacket.
        // Without game-master permission, @s is refused before the loot argument is read.
        let reg = Registries {
            permission,
            ..Default::default()
        };
        let parse = client.parse(&format!("{COMMAND}{TABLE}"), &reg);
        assert!(parse.is_valid(), "{parse:#?}");
        let prefix = format!("{COMMAND}loot_fixture:biome/pla");
        let parse = client.parse(&prefix, &reg);
        let (range, local, asks_server) =
            client.client_suggestions_asking(&parse, prefix.len(), &reg);
        assert!(
            asks_server && local.is_empty(),
            "expected a server request, got {local:?} at {range:?} for {parse:#?}"
        );
        let suggestions = |game: &Game<'_>| {
            let d = &game.ui.dispatcher.0;
            let reg = &game.ui.registries;
            let parse = d.parse(&prefix, reg);
            d.client_suggestions(&parse, prefix.len(), reg).1
        };
        assert!(suggestions(game).iter().any(|entry| entry.text == TABLE));

        assert!(
            game.run_command(
                r#"summon armor_stand 8.5 200 8.5 {Tags:["loot_fixture"],NoGravity:1b}"#
            )
        );
        let as_stand = format!("execute as @e[tag=loot_fixture,limit=1] run {COMMAND}");
        let command = format!("{as_stand}{TABLE}");
        assert!(game.run_command(&command));
        let assert_slot = |game: &Game<'_>| {
            let hand = game.armor_stands[0].equipment.get(MAINHAND).unwrap();
            assert_eq!((hand.item.as_ref(), hand.count), ("minecraft:dirt", 1));
        };
        assert_slot(game);

        assert!(game.run_command(r#"datapack disable "file/loot_fixture""#));
        assert!(suggestions(game).is_empty());
        let (ok, feedback) = run(game, &command);
        assert!(!ok);
        assert!(
            feedback.contains("argument.resource_or_id.no_such_element"),
            "{feedback}"
        );
        assert_slot(game);
    });
}

#[test]
#[ignore = "daily"]
fn loot_replace_entity_skips_a_missing_slot() {
    with_game(|game| {
        assert!(game.run_command("summon minecraft:pig 8.5 200 8.5 {NoAI:1b}"));
        let (ok, feedback) = run(
            game,
            "loot replace entity @e[type=minecraft:pig,limit=1] container.1 fish minecraft:entities/pig 0 0 0 mainhand",
        );
        assert!(ok, "{feedback}");
        assert!(
            feedback.contains("commands.drop.success.multiple") && feedback.contains("[0]"),
            "{feedback}"
        );
        assert!(game.run_command("setblock 12 200 4 chest"));
        let (ok, feedback) = run(
            game,
            "loot replace block 12 200 4 container.99 loot minecraft:entities/pig",
        );
        assert!(!ok, "{feedback}");
        assert!(feedback.contains("container.99"), "{feedback}");
    });
}

/// `LootCommand.setSlots` counts on by slot id: `armor.chest` (102) refuses the apples, and the
/// bread goes to 103, the head. 104 is no slot.
#[test]
#[ignore = "daily"]
fn loot_replace_entity_goes_on_past_a_named_slot() {
    with_game(|game| {
        assert!(game.run_command("summon minecraft:cow 8.5 200 8.5 {NoAI:1b}"));
        let (ok, feedback) = run(
            game,
            r#"loot replace entity @e[type=minecraft:cow,limit=1] armor.chest 3 loot {"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:apple"}]},{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:bread"}]}]}"#,
        );
        assert!(ok, "{feedback}");
        assert!(feedback.contains("item.minecraft.bread"), "{feedback}");
        assert!(game.run_command("execute if items entity @e[type=cow] armor.head bread"));
        assert!(!game.run_command("execute if items entity @e[type=cow] armor.chest *"));
    });
}

#[test]
#[ignore = "daily"]
fn loot_mine_air_names_the_block_not_its_id() {
    with_game(|game| {
        assert!(game.run_command("setblock 12 200 4 chest"));
        assert!(!game.run_command("loot replace block 12 200 4 container.0 mine 4 200 4"));
        let lines = game.ui.chat.recent_lines(4);
        assert!(
            lines.iter().any(|l| l == "Block Air has no loot table"),
            "{lines:?}"
        );
    });
}

#[test]
#[ignore = "daily"]
fn block_container_takes_hotbar_and_inventory_slot_names() {
    with_game(|game| {
        assert!(game.run_command("setblock 4 200 4 chest"));
        assert!(
            game.run_command("item replace block 4 200 4 inventory.9 with minecraft:warped_planks")
        );
        assert_eq!(
            game.slot_get(&Slot::Block([4, 200, 4], 18))
                .map(|s| (s.item.to_string(), s.count)),
            Some(("minecraft:warped_planks".into(), 1))
        );
        assert!(game.run_command("item replace block 4 200 4 hotbar.0 with minecraft:stone"));
        assert_eq!(
            game.slot_get(&Slot::Block([4, 200, 4], 0))
                .map(|s| (s.item.to_string(), s.count)),
            Some(("minecraft:stone".into(), 1))
        );
        assert!(
            game.run_command("loot replace block 4 200 4 hotbar.1 loot minecraft:entities/pig")
        );
        assert_eq!(
            game.slot_get(&Slot::Block([4, 200, 4], 1))
                .map(|s| s.item.to_string()),
            Some("minecraft:porkchop".into())
        );
        // A counted `hotbar.8` continues by slot id into id 9, clearing the
        // stone there (the pig table yields one stack).
        assert!(game.run_command("item replace block 4 200 4 container.9 with minecraft:stone"));
        assert!(
            game.run_command("loot replace block 4 200 4 hotbar.8 2 loot minecraft:entities/pig")
        );
        assert_eq!(
            game.slot_get(&Slot::Block([4, 200, 4], 8))
                .map(|s| s.item.to_string()),
            Some("minecraft:porkchop".into())
        );
        assert_ne!(
            game.slot_get(&Slot::Block([4, 200, 4], 9))
                .map(|s| s.item.to_string()),
            Some("minecraft:stone".into())
        );
    });
}

/// `AbstractChestBoat.getSlot` and `AbstractMinecartContainer.getSlot` are both
/// `getChestVehicleSlot`: any slot id below the container's size.
#[test]
#[ignore = "daily"]
fn chest_boats_and_container_carts_take_commands_by_slot_id() {
    with_game(|game| {
        for kind in ["oak_chest_boat", "chest_minecart"] {
            assert!(game.run_command(&format!(
                "summon {kind} 4.5 200 4.5 {{NoGravity:1b,Tags:[\"{kind}\"]}}"
            )));
            let target = format!("@e[tag={kind},limit=1]");
            for (slot, item) in [
                ("contents", "stone"),
                ("hotbar.1", "dirt"),
                ("inventory.0", "sand"),
                ("container.26", "gravel"),
            ] {
                assert!(
                    game.run_command(&format!("item replace entity {target} {slot} with {item}")),
                    "{kind} {slot}"
                );
            }
            for (slot, item) in [(0, "stone"), (1, "dirt"), (9, "sand"), (26, "gravel")] {
                assert!(
                    game.run_command(&format!(
                        "execute if items entity {target} container.{slot} {item}"
                    )),
                    "{kind} {slot}"
                );
            }
            assert!(
                !game.run_command(&format!(
                    "item replace entity {target} container.27 with stone"
                )),
                "{kind}"
            );
            // LootCommand.setSlots counts on from slot id 0: stone and dirt go.
            assert!(game.run_command(&format!(
                "loot replace entity {target} contents 2 loot {{\"pools\":[]}}"
            )));
            for slot in [0, 1] {
                assert!(
                    !game.run_command(&format!(
                        "execute if items entity {target} container.{slot} *"
                    )),
                    "{kind} {slot}"
                );
            }
        }
        // An edit under an open menu reaches the boat a save reads.
        let boat = game.boats.iter().position(|b| b.chest).unwrap();
        game.open_chest_boat_container(boat);
        assert!(game.run_command(
            "item replace entity @e[tag=oak_chest_boat,limit=1] contents with diamond"
        ));
        assert_eq!(
            game.boats[boat].items[0]
                .as_ref()
                .map(|s| s.item.to_string()),
            Some("minecraft:diamond".into())
        );
        // A plain boat holds nothing.
        assert!(game.run_command("summon oak_boat 8.5 200 8.5 {NoGravity:1b,Tags:[\"plain\"]}"));
        assert!(
            !game.run_command("item replace entity @e[tag=plain,limit=1] container.0 with stone")
        );
    });
}

#[test]
#[ignore = "daily"]
fn decorated_pot_is_a_one_slot_container_for_commands() {
    with_game(|game| {
        assert!(game.run_command("setblock 4 200 4 decorated_pot"));
        assert!(game.run_command("execute if slots block 4 200 4 container.*"));
        assert!(game.run_command("item replace block 4 200 4 container.0 with minecraft:stone"));

        assert_eq!(
            game.slot_get(&Slot::Block([4, 200, 4], 0))
                .map(|s| (s.item.to_string(), s.count)),
            Some(("minecraft:stone".into(), 1))
        );
    });
}

#[test]
#[ignore = "daily"]
fn item_replace_into_a_stands_armor_star_reaches_the_head() {
    with_game(|game| {
        assert!(game.run_command(
            r#"summon minecraft:armor_stand 8.5 200 8.5 {Tags:["stand_armor_star"],NoGravity:1b}"#
        ));
        assert!(game.run_command(
            "item replace entity @e[type=minecraft:armor_stand,limit=1] armor.* with minecraft:stone_brick_wall[glider={}] 1"
        ));
        let stand = game.armor_stands.first().expect("the summoned stand");
        assert_eq!(
            stand
                .equipment
                .get(horizon_items::equipment::HEAD)
                .map(|s| s.item.to_string()),
            Some("minecraft:stone_brick_wall".into())
        );
    });
}

fn comparator_pending(game: &Game<'_>) -> bool {
    use horizon_core::{position::BlockPos, ticks::TickTypeId};
    let state = game.world.block(5, 200, 4);
    let kind = TickTypeId(u32::from(game.res.behaviours().block(state).0));
    game.block_ticks
        .blocks
        .has_scheduled(BlockPos::new(5, 200, 4), kind)
}

fn beside_comparator(game: &mut Game<'_>, block: &str) {
    assert!(game.run_command("setblock 5 199 4 stone"));
    assert!(game.run_command(&format!("setblock 4 200 4 {block}")));
    assert!(game.run_command("setblock 5 200 4 comparator[facing=west]"));
    assert!(!comparator_pending(game));
}

#[test]
#[ignore = "daily"]
fn block_command_hopper_replacement_leaves_comparator_asleep() {
    with_game(|game| {
        beside_comparator(game, "hopper");
        assert!(game.run_command(
            r#"setblock 8 200 4 chest{Items:[{Slot:0b,id:"minecraft:stone",count:99}]}"#
        ));
        assert_eq!(
            game.slot_get(&Slot::Block([8, 200, 4], 0)).unwrap().count,
            99
        );
        assert!(
            game.run_command(
                "item replace block 4 200 4 container.0 from block 8 200 4 container.0"
            )
        );
        assert_eq!(
            game.slot_get(&Slot::Block([4, 200, 4], 0)).unwrap().count,
            64
        );
        assert!(!comparator_pending(game));
    });
}

const LOADED_FURNACE: &str = r#"furnace{Items:[{Slot:0b,id:"minecraft:stone",count:1}]}"#;

#[test]
#[ignore = "daily"]
fn block_command_same_furnace_input_leaves_comparator_asleep() {
    with_game(|game| {
        beside_comparator(game, LOADED_FURNACE);
        assert!(game.run_command("item replace block 4 200 4 container.0 with stone 64"));
        assert_eq!(
            game.slot_get(&Slot::Block([4, 200, 4], 0)).unwrap().count,
            64
        );
        assert!(!comparator_pending(game));
    });
}

#[test]
#[ignore = "daily"]
fn block_command_loot_insert_wakes_furnace_comparator() {
    with_game(|game| {
        beside_comparator(game, LOADED_FURNACE);
        assert!(game.run_command(r#"loot insert 4 200 4 loot {"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:coal"}]}]}"#));
        let fuel = game.slot_get(&Slot::Block([4, 200, 4], 1)).unwrap();
        assert_eq!(fuel.item.as_ref(), "minecraft:coal");
        assert!(comparator_pending(game));
    });
}

#[test]
#[ignore = "daily"]
fn block_command_furnace_output_wakes_the_hopper_below() {
    with_game(|game| {
        let below = (4, 199, 4);
        assert!(game.run_command("setblock 4 199 4 hopper"));
        beside_comparator(game, "furnace");
        game.world.block_entities.sleep(below);
        assert!(game.run_command("item replace block 4 200 4 container.2 with stone"));
        assert!(!game.world.block_entities.is_asleep(&below));
        assert!(!comparator_pending(game));
        game.tick_hopper(below);
        let taken = game.slot_get(&Slot::Block([4, 199, 4], 0)).unwrap();
        assert_eq!(taken.item.as_ref(), "minecraft:stone");
    });
}

#[test]
#[ignore = "daily"]
fn block_command_full_matching_hopper_tracks_loot_and_signals() {
    with_game(|game| {
        beside_comparator(game, "hopper");
        for slot in 0..5 {
            assert!(game.run_command(&format!(
                "item replace block 4 200 4 container.{slot} with stone 64"
            )));
        }
        assert!(!comparator_pending(game));
        assert!(game.run_command("scoreboard objectives add drops dummy"));
        game.run_command(r#"execute store result score #r drops run loot insert 4 200 4 loot {"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:stone"}]}]}"#);
        assert_eq!(game.score.board.score("#r", "drops").unwrap().value, 1);
        for slot in 0..5 {
            assert_eq!(
                game.slot_get(&Slot::Block([4, 200, 4], slot))
                    .unwrap()
                    .count,
                64
            );
        }
        assert!(comparator_pending(game));
    });
}

#[test]
#[ignore = "daily"]
fn block_command_only_signals_the_addressed_chest_half() {
    with_game(|game| {
        assert!(game.run_command("setblock 4 200 5 chest[facing=east,type=right]"));
        beside_comparator(game, "chest[facing=east,type=left]");
        assert_eq!(game.chest_other_half((4, 200, 4)), Some((4, 200, 5)));
        assert!(game.run_command("item replace block 4 200 5 container.0 with stone 64"));
        assert!(!comparator_pending(game));
        assert!(game.run_command(r#"loot insert 4 200 5 loot {"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:coal"}]}]}"#));
        assert!(!comparator_pending(game));
        assert!(game.run_command("item replace block 4 200 4 container.0 with stone 64"));
        assert!(comparator_pending(game));
    });
}

#[test]
#[ignore = "daily"]
fn block_command_loads_only_the_name_and_lock_the_entity_supports() {
    with_game(|game| {
        assert!(game.run_command("setblock 4 199 4 stone"));
        for (block, name, lock) in [
            ("campfire", false, false),
            ("jukebox", false, false),
            ("bell", false, false),
            ("chiseled_bookshelf", false, false),
            ("player_head", false, false),
            ("white_banner", true, false),
            ("enchanting_table", true, false),
            ("command_block", true, false),
            ("beacon", true, true),
            ("chest", true, true),
        ] {
            assert!(
                game.run_command(&format!("setblock 4 200 4 {block}")),
                "{block}"
            );
            assert!(
                game.run_command(
                    r#"data merge block 4 200 4 {CustomName:"Test",lock:{items:"minecraft:stick"}}"#
                ),
                "{block}"
            );
            let tag = game.block_entity_nbt([4, 200, 4]).unwrap();
            assert_eq!(tag.get("CustomName").is_some(), name, "{block} name");
            assert_eq!(tag.get("lock").is_some(), lock, "{block} lock");
        }
    });
}

#[test]
#[ignore = "daily"]
fn command_copy_limits_base_containers_and_shelves() {
    with_game(|game| {
        assert!(game.run_command(
            r#"setblock 8 200 4 chest{Items:[{Slot:0b,id:"minecraft:stone",count:99}]}"#
        ));
        for block in [
            "chest",
            "trapped_chest",
            "barrel",
            "shulker_box",
            "dispenser",
            "dropper",
            "crafter",
            "brewing_stand",
            "oak_shelf",
        ] {
            assert!(game.run_command(&format!("setblock 4 200 4 {block}")));
            assert!(game.run_command(
                "item replace block 4 200 4 container.0 from block 8 200 4 container.0"
            ));
            let stored = game.slot_get(&Slot::Block([4, 200, 4], 0)).unwrap();
            assert_eq!(stored.count, 64, "{block}");
        }
        assert_eq!(
            game.slot_get(&Slot::Block([8, 200, 4], 0)).unwrap().count,
            99
        );
    });
}

#[test]
#[ignore = "daily"]
fn shelf_command_writes_post_an_activation_per_set_changed() {
    use crate::game::sculk::TEST_POSTED_EVENTS;
    with_game(|game| {
        assert!(game.run_command("setblock 4 200 4 oak_shelf"));
        let insert = r#"loot insert 4 200 4 loot {"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:stone"}]}]}"#;
        // An empty slot calls setItem then blockDistribute's setChanged.
        // Merging grows the existing stack and only calls the latter.
        for (command, expected) in [
            (insert, 2),
            (insert, 1),
            ("item replace block 4 200 4 container.0 with coal", 1),
        ] {
            TEST_POSTED_EVENTS.with(|events| *events.borrow_mut() = Some(Vec::new()));
            assert!(game.run_command(command));
            let events = TEST_POSTED_EVENTS.with(|events| events.borrow_mut().take().unwrap());
            let activations = events
                .iter()
                .filter(|(event, pos, _)| {
                    *event == "minecraft:block_activate" && *pos == [4.5, 200.5, 4.5]
                })
                .count();
            assert_eq!(activations, expected, "{command}");
        }
    });
}

const INNER: &str = r#"{type:"contents",component:"container",slot_source:{type:"slot_range",slots:"container.0"}}"#;

#[test]
#[ignore = "daily"]
fn empty_contents_selection_leaves_the_parent_untouched() {
    with_game(|game| {
        beside_comparator(
            game,
            r#"chest{Items:[{Slot:0b,id:"minecraft:stone",count:99}]}"#,
        );
        let slot = Slot::Block([4, 200, 4], 0);
        let before = game.slot_get(&slot).unwrap();
        assert_eq!(before.count, 99);
        assert!(!game.run_command(&format!(
            r#"item modify block 4 200 4 {INNER} {{type:"minecraft:set_count",count:7}}"#
        )));
        assert_eq!(game.slot_get(&slot).unwrap(), before);
        assert!(!comparator_pending(game));
    });
}

#[test]
#[ignore = "daily"]
fn nested_edits_preserve_oversized_parents_without_signalling() {
    use crate::game::sculk::TEST_POSTED_EVENTS;
    with_game(|game| {
        assert!(game.run_command("setblock 5 199 4 stone"));
        for block in ["chest", "hopper", "furnace", "oak_shelf"] {
            assert!(game.run_command(&format!(
                r#"setblock 4 200 4 {block}{{Items:[{{Slot:0b,id:"minecraft:stone",count:99}}]}}"#
            )));
            assert!(game.run_command("setblock 5 200 4 comparator[facing=west]"));
            assert!(!comparator_pending(game));
            let slot = Slot::Block([4, 200, 4], 0);
            assert_eq!(game.slot_get(&slot).unwrap().count, 99, "{block}");
            TEST_POSTED_EVENTS.with(|events| *events.borrow_mut() = Some(Vec::new()));
            for (command, expected) in [
                (
                    format!("item replace block 4 200 4 {INNER} with diamond"),
                    1,
                ),
                (
                    format!(
                        r#"item modify block 4 200 4 {INNER} {{type:"minecraft:set_count",count:7}}"#
                    ),
                    7,
                ),
            ] {
                assert!(game.run_command(&command), "{block}: {command}");
                let parent = game.slot_get(&slot).unwrap();
                assert_eq!(parent.count, 99, "{block}");
                let inner = &parent.data().unwrap().container[0].1;
                assert_eq!(inner.item.as_ref(), "minecraft:diamond");
                assert_eq!(inner.count, expected);
                assert!(!comparator_pending(game), "{block}");
            }
            let events = TEST_POSTED_EVENTS.with(|events| events.borrow_mut().take().unwrap());
            assert!(
                !events
                    .iter()
                    .any(|(event, _, _)| *event == "minecraft:block_activate")
            );
            assert!(game.run_command("setblock 5 200 4 air"));
        }

        game.player = Some(
            horizon_client::motion::PlayerMotion::new(
                game.motion,
                horizon_core::geometry::Vec3::new(4.5, 200.0, 4.5),
            )
            .unwrap(),
        );
        game.ender_items = vec![None; 27];
        game.ender_items[0] = Some(horizon_client::items::ItemStack::new("minecraft:stone", 99));
        let ender = INNER.replace("container.0", "enderchest.0");
        assert!(game.run_command(&format!("item replace entity @s {ender} with diamond")));
        let parent = game.slot_get(&Slot::Ender(0)).unwrap();
        assert_eq!(parent.count, 99);
        assert_eq!(
            parent.data().unwrap().container[0].1.item.as_ref(),
            "minecraft:diamond"
        );
    });
}

/// `AbstractFurnaceBlockEntity.setItem` calls `setChanged` only for the input
/// slot, so writing the fuel or result slot leaves a comparator asleep.
#[test]
#[ignore = "daily"]
fn item_replace_furnace_fuel_and_result_leave_the_comparator() {
    for kind in ["furnace", "blast_furnace", "smoker"] {
        with_game(|game| {
            beside_comparator(game, kind);
            for (slot, item) in [(1, "lava_bucket 1"), (2, "raw_iron 9")] {
                assert!(game.run_command(&format!(
                    "item replace block 4 200 4 container.{slot} with minecraft:{item}"
                )));
                assert!(!comparator_pending(game), "{kind} slot {slot}: the write");
                for tick in 0..4 {
                    game.tick_furnace((4, 200, 4)).unwrap();
                    assert!(!comparator_pending(game), "{kind} slot {slot}: tick {tick}");
                }
            }
            // The input slot does call `setChanged`.
            assert!(
                game.run_command(
                    "item replace block 4 200 4 container.0 with minecraft:raw_iron 1"
                )
            );
            assert!(comparator_pending(game), "{kind}: input");
        });
    }
}
