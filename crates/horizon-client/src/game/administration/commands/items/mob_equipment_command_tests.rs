use crate::game::Game;
use crate::game::commands::{Target, data::DataRef};
use horizon_client::chunk::Chunk;
use horizon_core::position::ChunkPos;
use std::sync::Arc;

fn with_game(test: impl FnOnce(&mut Game<'_>)) {
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    crate::game::resource_load::integrated_test_game!(
        game,
        root,
        std::path::PathBuf::from(std::env::var_os("HORIZON_HOME").unwrap())
            .join(format!("h025-{:?}", std::thread::current().id()))
    );
    game.build_registries();
    game.set_allow_commands(true);

    game.world
        .chunks
        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
    game.block_ticks
        .add_empty_chunk(ChunkPos::new(0, 0))
        .unwrap();
    assert!(game.run_command("difficulty normal"));
    assert!(game.run_command("forceload add 0 0"));
    test(&mut game);
}

#[test]
#[ignore = "daily"]
fn world_pack_enchantments_reach_actual_game_catalog() {
    use horizon_client::enchant::EffectContext;
    use horizon_core::random::LegacyRandom;
    with_game(|game| {
        let clock = game.world.game_time;
        game.world_root = std::path::PathBuf::from(std::env::var_os("HORIZON_HOME").unwrap())
            .join("enchantment-catalog-world");
        let pack = game.world_root.join("datapacks/catalog");
        let definitions = pack.join("data/wpenchant/enchantment");
        std::fs::create_dir_all(&definitions).unwrap();
        std::fs::write(
            pack.join("pack.mcmeta"),
            r#"{"pack":{"description":"World enchantment catalog fixture"}}"#,
        )
        .unwrap();
        let definition = serde_json::json!({
            "description": "World catalog loaded", "supported_items": "minecraft:diamond_sword",
            "weight": 1, "max_level": 1,
            "min_cost": {"base": 1, "per_level_above_first": 0},
            "max_cost": {"base": 1, "per_level_above_first": 0},
            "anvil_cost": 1, "slots": ["mainhand"],
            "effects": {"minecraft:damage": [{"effect": {"type": "minecraft:add", "value": 2.0}}]}
        });
        std::fs::write(
            definitions.join("loaded.json"),
            serde_json::to_vec(&definition).unwrap(),
        )
        .unwrap();
        std::fs::write(
            game.world_root.join("datapacks.json"),
            r#"{"enabled":["file/catalog"]}"#,
        )
        .unwrap();
        let functions = pack.join("data/wpenchant/function");
        std::fs::create_dir_all(&functions).unwrap();
        std::fs::write(functions.join("ready.mcfunction"), "return 1\n").unwrap();
        let features = game.level.enabled_features.clone();
        let stack = game.reload_datapacks(false, &features).unwrap();
        assert!(game.fns.store.functions.contains_key("wpenchant:ready"));
        let root = game.options.resources.clone();
        let prepared = game.prepare_world_reload(&stack, &root).unwrap();
        game.install_world_tables(prepared);
        game.run_native_advancement_grants();
        let raw_present = game
            .pack_files()
            .kind("enchantment")
            .any(|(id, files)| id == "wpenchant:loaded" && !files.is_empty());
        assert!(
            raw_present,
            "pack function admitted, but enchantment raw file absent; actual catalog entry present={}",
            game.stations()
                .enchantments
                .get("wpenchant:loaded")
                .is_some()
        );
        assert!(std::sync::Arc::ptr_eq(
            &game.items().enchantments,
            &game.stations().enchantments
        ));
        assert!(
            game.stations()
                .enchantments
                .get("minecraft:mending")
                .is_some()
        );
        assert!(
            game.stations()
                .enchantments
                .get("wpenchant:missing")
                .is_none()
        );
        let entry = game
            .stations()
            .enchantments
            .get("wpenchant:loaded")
            .expect("the active Game catalog must adopt the loaded world-pack definition");
        assert_eq!(entry.description, "World catalog loaded");
        assert_eq!(entry.max_level, 1);
        assert!(game.stations().enchantments.can_enchant(
            game.items(),
            "wpenchant:loaded",
            "minecraft:diamond_sword"
        ));
        assert!(!game.stations().enchantments.can_enchant(
            game.items(),
            "wpenchant:loaded",
            "minecraft:stone"
        ));
        assert_eq!(
            game.stations().enchantments.modify_value_with(
                "wpenchant:loaded",
                1,
                "minecraft:damage",
                &EffectContext::default(),
                &mut LegacyRandom::new(0),
                1.0
            ),
            3.0
        );
        assert_eq!(game.world.game_time, clock);
    });
}

fn actor(game: &mut Game<'_>, kind: &str, n: i32) -> (String, u32) {
    let uuid = format!("00000019-0000-0000-0000-{n:012x}");
    assert!(game.run_command(&format!("summon {kind} 4.5 200 5.5 {{UUID:[I;25,0,0,{n}],NoAI:1b,NoGravity:1b,Silent:1b,h025_raw:7,Tags:[h025]}}")), "{kind}/{n}: {:?}", game.ui.chat.recent_lines(3));
    let mob = game
        .mobs
        .iter()
        .find(|m| game.persist.uuid_of(m.id) == Some([25, 0, 0, n]))
        .unwrap();
    assert!(mob.no_ai);
    (uuid, mob.id)
}

#[test]
#[ignore = "daily"]
fn body_commands_reject_wrong_items_without_changing_head() {
    with_game(|game| {
        for (n, kind, slot, item) in [
            (1, "horse", "armor.body", "iron_horse_armor"),
            (2, "wolf", "armor.body", "wolf_armor"),
            (3, "husk", "armor.head", "iron_helmet"),
        ] {
            let (uuid, id) = actor(game, kind, n);
            assert!(game.run_command(&format!("item replace entity {uuid} {slot} with {item}")));
            let mob = game.mobs.iter().find(|m| m.id == id).unwrap();
            let actual = if slot == "armor.body" {
                &mob.extra.equipment[horizon_items::equipment::BODY]
            } else {
                &mob.extra.equipment[horizon_items::equipment::HEAD]
            };
            assert_eq!(
                actual.as_ref().map(|s| &*s.item),
                Some(format!("minecraft:{item}").as_str())
            );
        }
        for (n, kind) in [(4, "husk"), (5, "pig")] {
            let (uuid, id) = actor(game, kind, n);
            assert!(game.run_command(&format!("item replace entity {uuid} armor.head with stone")));
            assert!(
                !game.run_command(&format!(
                    "item replace entity {uuid} armor.body with diamond_chestplate"
                )),
                "body must reject a chest item"
            );
            let mob = game.mobs.iter().find(|m| m.id == id).unwrap();
            assert!(
                mob.extra
                    .slot_stack(horizon_items::equipment::BODY)
                    .is_none()
            );
            assert_eq!(mob.extra.head_id(), Some("minecraft:stone"));
            let saved = game.data_of(&DataRef::Entity(Target::Mob(id))).unwrap();
            assert!(saved.get("equipment").unwrap().get("body").is_none());
            assert_eq!(
                saved
                    .get("equipment")
                    .unwrap()
                    .get("head")
                    .unwrap()
                    .get("id"),
                Some(&horizon_core::nbt::Tag::String("minecraft:stone".into()))
            );
        }
    });
}

#[test]
#[ignore = "daily"]
fn saddle_commands_round_trip_existing_model_and_saved_equipment() {
    use super::Slot;
    use horizon_core::nbt::Tag;
    with_game(|game| {
        // Pig is the existing species saver; Husk needs the common projection.
        for (n, kind) in [(6, "pig"), (7, "husk")] {
            let (uuid, id) = actor(game, kind, n);
            assert!(game.slot_get(&Slot::Mob(id, "saddle")).is_none());
            assert!(game.run_command(&format!("item replace entity {uuid} armor.head with stone")));
            assert!(
                game.run_command(&format!("item replace entity {uuid} saddle with saddle")),
                "command must reach the existing saddle model"
            );
            assert_eq!(
                game.slot_get(&Slot::Mob(id, "saddle"))
                    .unwrap()
                    .item
                    .as_ref(),
                "minecraft:saddle"
            );
            let saved = game.data_of(&DataRef::Entity(Target::Mob(id))).unwrap();
            assert_eq!(
                saved
                    .get("equipment")
                    .unwrap()
                    .get("saddle")
                    .unwrap()
                    .get("id"),
                Some(&Tag::String("minecraft:saddle".into()))
            );
            assert_eq!(
                saved
                    .get("equipment")
                    .unwrap()
                    .get("head")
                    .unwrap()
                    .get("id"),
                Some(&Tag::String("minecraft:stone".into()))
            );
            assert_eq!(saved.get("h025_raw"), Some(&Tag::Int(7)));
            assert_eq!(saved.get("Silent"), Some(&Tag::Byte(1)));
            assert_eq!(
                saved.get("Tags"),
                Some(&Tag::List(vec![Tag::String("h025".into())]))
            );
            assert!(!game.run_command(&format!("item replace entity {uuid} saddle with stick")));
            assert_eq!(
                game.slot_get(&Slot::Mob(id, "saddle"))
                    .unwrap()
                    .item
                    .as_ref(),
                "minecraft:saddle"
            );
            assert!(game.run_command(&format!("item replace entity {uuid} saddle with air")));
            assert!(game.slot_get(&Slot::Mob(id, "saddle")).is_none());
        }
    });
}
/// `SulfurCube.getEquipmentSlotForItem`: a `#sulfur_cube_swallowable`
/// item is a body item, so the body's `SlotAccess` takes it (#12038).
#[test]
#[ignore = "daily"]
fn a_sulfur_cubes_body_takes_a_swallowable_block() {
    with_game(|game| {
        assert!(game.run_command("summon sulfur_cube 4.5 200 4.5 {NoAI:1b,Tags:[\"cube\"]}"));
        let body = |game: &Game<'_>| {
            let m = game
                .mobs
                .iter()
                .find(|m| m.kind.id == "minecraft:sulfur_cube");
            m.and_then(|m| {
                m.extra.equipment[horizon_items::equipment::BODY]
                    .as_ref()
                    .map(|stack| stack.item.clone())
            })
        };
        let replace = "item replace entity @e[tag=cube,limit=1] armor.body with";
        assert!(game.run_command(&format!("{replace} white_wool")));
        assert_eq!(body(game).as_deref(), Some("minecraft:white_wool"));
        // An item outside the tag stays out, and the body stays on.
        assert!(!game.run_command(&format!("{replace} diamond")));
        assert_eq!(body(game).as_deref(), Some("minecraft:white_wool"));
        // An empty stack always fits: the body comes off.
        assert!(game.run_command(&format!("{replace} air")));
        assert_eq!(body(game), None);
    });
}
/// `createEquipmentSlotAccess` asks `getEquipmentSlotForItem`, which asks the
/// entity's `canUseSlot`: a pig's and a strider's saddle is for a living adult
/// (`Pig.canUseSlot`, `Strider.canUseSlot`), a donkey's and a mule's for a
/// tamed adult (`AbstractHorse.canUseSlot`; `Camel.isTamed` is always true), a
/// nautilus's saddle and body for one its owner tamed
/// (`AbstractNautilus.canUseSlot`), a happy ghast's and a sulfur cube's body
/// for a living adult (`HappyGhast.canUseSlot`, `SulfurCube.canUseSlot`). A
/// horse, a skeleton horse, a zombie horse and the llamas override it back to
/// every slot. The player's body and saddle take the predicate too:
/// `Player.getSlot` hands them to `LivingEntity.getSlot` (#8277).
#[test]
#[ignore = "daily"]
fn item_commands_ask_the_species_can_use_slot() {
    fn spawn(game: &mut Game<'_>, n: i32, kind: &str, nbt: &str) -> String {
        let uuid = format!("00000019-0000-0000-0000-{n:012x}");
        let nbt = if nbt.is_empty() {
            String::new()
        } else {
            format!(",{nbt}")
        };
        assert!(
            game.run_command(&format!(
                "summon {kind} 4.5 200 5.5 {{UUID:[I;25,0,0,{n}],NoAI:1b,NoGravity:1b,Silent:1b{nbt}}}"
            )),
            "{kind}: {:?}",
            game.ui.chat.recent_lines(3)
        );
        uuid
    }
    with_game(|game| {
        const BABY: &str = "Age:-24000";
        const TAME: &str = "Tame:1b";
        const TAME_BABY: &str = "Tame:1b,Age:-24000";
        // `TamableAnimal.readAdditionalSaveData`: an owner tames, `Tame` alone does not.
        const OWNER: &str = "Owner:[I;1,2,3,4]";
        const OWNER_BABY: &str = "Owner:[I;1,2,3,4],Age:-24000";
        // A swallowable item whose component says it is for the chest.
        const SWALLOWABLE_CHEST: &str = r#"white_wool[minecraft:equippable={slot:"chest"}]"#;
        const NAUTILUS_ARMOR: &str = "iron_nautilus_armor";
        // (kind, NBT, slot, item): whether `/item replace` changes the slot.
        let cases = [
            ("pig", "", "saddle", "saddle", true),
            ("pig", BABY, "saddle", "saddle", false),
            ("strider", "", "saddle", "saddle", true),
            ("strider", BABY, "saddle", "saddle", false),
            ("donkey", "", "saddle", "saddle", false),
            ("donkey", TAME, "saddle", "saddle", true),
            ("donkey", TAME_BABY, "saddle", "saddle", false),
            ("mule", "", "saddle", "saddle", false),
            // `Camel.isTamed` is always true, and a camel husk is never a baby.
            ("camel", "", "saddle", "saddle", true),
            ("camel", BABY, "saddle", "saddle", false),
            ("camel_husk", "", "saddle", "saddle", true),
            ("camel_husk", BABY, "saddle", "saddle", true),
            ("horse", BABY, "saddle", "saddle", true),
            ("skeleton_horse", "", "saddle", "saddle", true),
            ("zombie_horse", "", "saddle", "saddle", true),
            ("llama", BABY, "saddle", "saddle", true),
            ("trader_llama", "", "saddle", "saddle", true),
            ("nautilus", "", "saddle", "saddle", false),
            ("nautilus", TAME, "saddle", "saddle", false),
            ("nautilus", OWNER, "saddle", "saddle", true),
            ("nautilus", OWNER, "armor.body", NAUTILUS_ARMOR, true),
            ("nautilus", OWNER_BABY, "saddle", "saddle", false),
            ("nautilus", OWNER_BABY, "armor.body", NAUTILUS_ARMOR, false),
            ("zombie_nautilus", OWNER, "saddle", "saddle", true),
            ("cow", "", "saddle", "saddle", true),
            ("nautilus", "", "armor.body", NAUTILUS_ARMOR, false),
            ("happy_ghast", "", "armor.body", "white_harness", true),
            ("happy_ghast", BABY, "armor.body", "white_harness", false),
            ("sulfur_cube", "", "armor.body", "iron_horse_armor", true),
            ("sulfur_cube", BABY, "armor.body", "iron_horse_armor", false),
            // A swallowable item is a body item without asking `canUseSlot`...
            ("sulfur_cube", BABY, "armor.body", "white_wool", true),
            // ...and a body item whatever `equippable` says (`SulfurCube.getEquipmentSlotForItem`).
            ("sulfur_cube", "", "armor.chest", SWALLOWABLE_CHEST, false),
            // The same stack is a chest item anywhere else.
            ("cow", "", "armor.chest", SWALLOWABLE_CHEST, true),
            ("cow", "", "armor.body", "iron_horse_armor", true),
            // Every other slot keeps `LivingEntity.canUseSlot`.
            ("donkey", "", "armor.chest", "iron_chestplate", true),
            ("pig", BABY, "armor.chest", "iron_chestplate", true),
        ];
        for (n, (kind, nbt, slot, item, takes)) in cases.into_iter().enumerate() {
            let uuid = spawn(game, 50 + n as i32, kind, nbt);
            assert_eq!(
                game.run_command(&format!("item replace entity {uuid} {slot} with {item}")),
                takes,
                "{kind}{{{nbt}}}: {slot} <- {item}"
            );
        }
        // `isAlive`: a dying pig's saddle is refused, and stays empty.
        let dying = spawn(game, 99, "pig", "");
        assert!(game.run_command(&format!("kill {dying}")));
        assert!(!game.run_command(&format!("item replace entity {dying} saddle with saddle")));
        let id = game
            .mobs
            .iter()
            .find(|m| game.persist.uuid_of(m.id) == Some([25, 0, 0, 99]))
            .map(|m| m.id)
            .expect("the dying pig is still in the world");
        assert!(game.slot_get(&super::Slot::Mob(id, "saddle")).is_none());
        // The player the commands run as: `@s` is them.
        game.player = Some(
            horizon_client::motion::PlayerMotion::new(
                game.motion,
                horizon_core::geometry::Vec3::new(4.5, 200.0, 4.5),
            )
            .unwrap(),
        );
        use horizon_items::equipment::{BODY, SADDLE};
        for (slot, index, item, takes) in [
            ("armor.body", BODY, "stone", false),
            ("armor.body", BODY, "iron_horse_armor", true),
            ("saddle", SADDLE, "stone", false),
            ("saddle", SADDLE, "saddle", true),
        ] {
            assert_eq!(
                game.run_command(&format!("item replace entity @s {slot} with {item}")),
                takes,
                "player: {slot} <- {item}"
            );
            let held: Option<std::sync::Arc<str>> =
                takes.then(|| format!("minecraft:{item}").into());
            assert_eq!(
                game.slot_get(&super::Slot::Equipment(index))
                    .map(|stack| stack.item),
                held,
                "player: {slot} after {item}"
            );
        }
    });
}
#[test]
#[ignore = "daily"]
fn effective_item_composition_rejects_before_destination_mutation() {
    use super::Slot;
    with_game(|game| {
        assert!(game.run_command("setblock 4 200 4 chest"));
        let slot = Slot::Block([4, 200, 4], 0);
        for item in [
            "iron_helmet[max_stack_size=2]",
            "iron_helmet[max_stack_size=99]",
            "stone[max_damage=10,max_stack_size=2]",
        ] {
            assert!(game.run_command(
                "item replace block 4 200 4 container.0 with emerald[custom_data={sentinel:86}] 4"
            ));
            let before = game.slot_get(&slot).unwrap();
            assert!(
                !game.run_command(&format!(
                    "item replace block 4 200 4 container.0 with {item}"
                )),
                "invalid effective composition must reject {item}"
            );
            assert_eq!(game.slot_get(&slot), Some(before));
        }
        for item in [
            "iron_helmet",
            "stone[max_stack_size=2]",
            "stone[max_stack_size=99]",
            "iron_helmet[!max_damage,max_stack_size=2]",
        ] {
            assert!(
                game.run_command(&format!(
                    "item replace block 4 200 4 container.0 with {item}"
                )),
                "valid effective composition must accept {item}"
            );
        }
    });
}

#[test]
#[ignore = "daily"]
fn effective_item_validation_view_uses_loaded_prototypes_and_typed_removals() {
    use horizon_core::nbt::Tag;
    with_game(|game| {
        let damage = "minecraft:max_damage".to_owned();
        let size = "minecraft:max_stack_size".to_owned();
        let helmet = game.items().get("minecraft:iron_helmet").unwrap();
        assert!(helmet.components.contains(&damage));
        let plain = game
            .item_validation_components("minecraft:iron_helmet", None)
            .unwrap();
        assert_eq!(
            plain.get(&damage),
            Some(&Tag::Int(helmet.max_damage as i32))
        );
        assert_eq!(plain.get(&size), Some(&Tag::Int(helmet.max_stack as i32)));
        let removed = game
            .item_validation_components(
                "minecraft:iron_helmet",
                Some("[!max_damage,max_stack_size=2,custom_data={keep:86}]"),
            )
            .unwrap();
        assert!(removed.get(&damage).is_none());
        assert_eq!(removed.get(&size), Some(&Tag::Int(2)));
        assert!(removed.get(&"minecraft:custom_data".to_owned()).is_some());
        let fallback = game
            .item_validation_components("minecraft:iron_helmet", Some("[!max_stack_size]"))
            .unwrap();
        assert!(fallback.get(&damage).is_some());
        assert_eq!(
            horizon_world::datafix::dynamic::as_int(fallback.get(&size), 1),
            1
        );
        let stone = game
            .item_validation_components("minecraft:stone", None)
            .unwrap();
        assert!(stone.get(&damage).is_none());
        assert_eq!(
            stone.get(&size),
            Some(&Tag::Int(
                game.items().get("minecraft:stone").unwrap().max_stack as i32
            ))
        );
    });
}
