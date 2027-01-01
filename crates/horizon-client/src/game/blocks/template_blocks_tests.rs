//! A content block file with only `{ "template": "minecraft:<block>" }` behaves as that vanilla
//! block wherever the game asks which block it is (#32085). Needs prepared resources. Each test
//! runs in a process of its own: a process has one block entity type table.
use super::stations::Kind;
use crate::game::{Game, Hit};
use horizon_client::{
    containers::{BlockEntity, ModContainer},
    items::ItemStack,
};
use horizon_core::position::BlockPos;
use std::{path::PathBuf, sync::Arc};

/// Runs this test alone in a child process; false in the parent, once the child has passed.
fn in_child(test: &str) -> bool {
    const FLAG: &str = "HORIZON_TEMPLATE_BLOCKS_CHILD";
    if std::env::var_os(FLAG).is_some() {
        return true;
    }
    let scratch = tempfile::tempdir().unwrap();
    let name = format!("game::template_blocks_tests::{test}");
    let mut child = std::process::Command::new(std::env::current_exe().unwrap());
    child
        .args(["--ignored", "--exact", &name, "--nocapture"])
        .current_dir(&scratch)
        .env(FLAG, "1")
        .env("HORIZON_NO_AUDIO", "1");
    for key in ["HORIZON_HOME", "XDG_DATA_HOME", "XDG_CONFIG_HOME"] {
        child.env(key, scratch.path().join(key));
    }
    assert!(child.status().unwrap().success(), "{test}");
    false
}

/// The game with a content mod whose block `bench:<name>` is templated on each vanilla `name`,
/// as are `bench:own_<name>`, with a menu of its own, and `bench:entity_<name>`, with a block
/// entity of its own and no menu.
fn with_templates(templates: &[&str], test: impl FnOnce(&mut Game<'_>)) {
    let scratch = tempfile::tempdir().unwrap();
    let module = scratch.path().join("module");
    let blocks = module.join("data/bench/horizon/block");
    let menus = module.join("data/bench/horizon/menu");
    let tags = module.join("data/minecraft/tags/block");
    std::fs::create_dir_all(&blocks).unwrap();
    std::fs::create_dir_all(&menus).unwrap();
    std::fs::create_dir_all(&tags).unwrap();
    std::fs::write(
        module.join("horizon-mod.toml"),
        "id = 'bench'\nname = 'Bench'\nversion = '1.0'\napi = '0.2'\nside = 'both'\ncapabilities = ['registries']\n",
    )
    .unwrap();
    for name in templates {
        std::fs::write(
            blocks.join(format!("{name}.json")),
            format!(r#"{{"template": "minecraft:{name}"}}"#),
        )
        .unwrap();
        std::fs::write(
            blocks.join(format!("own_{name}.json")),
            format!(r#"{{"template": "minecraft:{name}", "menu": "bench:own"}}"#),
        )
        .unwrap();
        std::fs::write(
            blocks.join(format!("entity_{name}.json")),
            format!(r#"{{"template": "minecraft:{name}"}}"#),
        )
        .unwrap();
    }
    std::fs::write(menus.join("own.json"), r#"{"slots": 27}"#).unwrap();
    // `BaseRailBlock.isRail` asks the tag, which a mod's rail joins as in vanilla.
    let rails: Vec<_> = templates
        .iter()
        .filter(|name| name.ends_with("rail"))
        .map(|name| format!("bench:{name}"))
        .collect();
    if !rails.is_empty() {
        let rails = serde_json::json!({ "values": rails });
        std::fs::write(tags.join("rails.json"), rails.to_string()).unwrap();
    }
    let package = horizon_mod_package::Package::read(&module).unwrap();
    let mut content = horizon_mod_package::Content::read(&module, &package.manifest).unwrap();
    content
        .block_entity_types
        .push(horizon_mod_package::content::BlockEntityType {
            id: "bench:entity".into(),
            blocks: templates
                .iter()
                .map(|name| format!("bench:entity_{name}"))
                .collect(),
        });
    let mods = [horizon_client::mod_content::ContentMod {
        id: "bench".into(),
        content,
        jars: Vec::new(),
    }];
    let root = scratch.path().join("resources");
    horizon_client::mod_content::build(
        &PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap()),
        std::path::Path::new(""),
        &mods,
        &root,
        &horizon_mod_package::enabled::EnabledMods::new([("bench".into(), mod_api::Side::Both)]),
    )
    .unwrap();
    crate::game::mods::register_block_entity_types(&root, &mods).unwrap();
    crate::game::native_guest_turn_tests::with_guests_at(root, |game| {
        game.world
            .chunks
            .insert((0, 0), Arc::new(horizon_client::chunk::Chunk::empty(0, 0)));
        game.block_ticks
            .add_empty_chunk(horizon_core::position::ChunkPos::new(0, 0))
            .unwrap();
        test(game);
    });
}

const AT: [i32; 3] = [3, 64, 4];
const KEY: (i32, i32, i32) = (AT[0], AT[1], AT[2]);

/// Places `block` in its default state, with `properties` and its block entity, at `at`.
fn place_at(game: &mut Game<'_>, at: [i32; 3], block: &str, properties: &[(&str, &str)]) {
    let registry = &game.pack.assets.registry.clone();
    let mut state = registry
        .state(registry.default_state(block).unwrap())
        .unwrap()
        .clone();
    for (name, value) in properties {
        state
            .properties
            .insert((*name).to_owned(), (*value).to_owned());
    }
    let key = (at[0], at[1], at[2]);
    game.world.block_entities.remove(&key);
    game.world
        .set(at[0], at[1], at[2], registry.id(&state).unwrap())
        .unwrap();
    if let Some(entity) = BlockEntity::for_block(block) {
        game.world.block_entities.insert(key, entity);
    }
}

fn place(game: &mut Game<'_>, block: &str) {
    place_at(game, AT, block, &[]);
}

/// A right click on the north face, where a chiseled bookshelf has its front.
fn click(game: &mut Game<'_>, held: Option<&str>) -> bool {
    let [x, y, z] = AT.map(f64::from);
    let hit = Hit {
        pos: AT,
        inside: false,
        face: [0, 0, -1],
        point: [x + 0.9, y + 0.9, z],
    };
    *game.held_mut() = held.map(|item| ItemStack::new(item, 1));
    game.forced_hit = Some(hit);
    let used = game.use_hand(Some(&hit)).unwrap();
    game.forced_hit = None;
    used
}

fn property(game: &Game<'_>, name: &str) -> String {
    let state = game.world.block(AT[0], AT[1], AT[2]);
    game.pack.assets.registry.state(state).unwrap().properties[name].clone()
}

/// A block that declares a menu opens it, not its template's, and takes nothing as its template.
fn opens_its_own_menu(game: &mut Game<'_>, name: &str) {
    place(game, &format!("bench:own_{name}"));
    let state = game.world.block(AT[0], AT[1], AT[2]);
    let menu = ModContainer {
        slots: 27,
        menu: Some("minecraft:generic_9x3".to_owned()),
        ..Default::default()
    };
    game.world
        .block_entities
        .set_mod_containers([(state.0, Arc::new(menu))].into_iter().collect());
    assert!(game.block_opens_menu_at(AT), "{name}");
    assert!(click(game, None), "{name}");
    assert_eq!(game.container, Some(KEY), "{name}");
    assert!(game.station.is_none(), "{name}");
    assert_eq!(game.world.block(AT[0], AT[1], AT[2]), state, "{name}");
    game.close_container();
    game.world
        .block_entities
        .set_mod_containers(Default::default());
}

#[test]
#[ignore = "daily"]
fn a_content_block_opens_its_templates_menu() {
    if !in_child("a_content_block_opens_its_templates_menu") {
        return;
    }
    let stations = [
        ("anvil", Kind::Anvil, Some("anvil")),
        ("beacon", Kind::Beacon, Some("beacon")),
        (
            "cartography_table",
            Kind::Cartography,
            Some("cartography_table"),
        ),
        ("grindstone", Kind::Grindstone, Some("grindstone")),
        ("loom", Kind::Loom, Some("loom")),
        ("smithing_table", Kind::Smithing, Some("smithing_table")),
        ("stonecutter", Kind::Stonecutter, Some("stonecutter")),
    ];
    let names: Vec<_> = stations
        .iter()
        .map(|s| s.0)
        .chain(["crafting_table"])
        .collect();
    with_templates(&names, |game| {
        for (name, kind, stat) in stations {
            place(game, &format!("bench:{name}"));
            // A beacon's block entity is not inherited, so neither is its menu.
            let kind = (name != "beacon").then_some(kind);
            // The use, then a spectator's click, which awards nothing.
            click(game, None);
            assert_eq!(game.station.take().map(|s| s.kind), kind, "{name}");
            game.spectator_open_menu(AT);
            let open = game.station.take().map(|s| s.kind);
            assert_eq!(open, kind, "{name} for a spectator");
            let (Some(stat), Some(_)) = (stat, kind) else {
                continue;
            };
            let stat = format!("minecraft:interact_with_{stat}");
            assert_eq!(game.stats.get("custom", &stat), 1, "{name}");

            // A guest's menu stays open: the block is still that station.
            game.as_guest(12, |game| assert!(click(game, None), "{name}"));
            let host = game.lan.as_ref().unwrap();
            let station = host.menus.get(&12).and_then(|m| m.station.as_ref());
            assert!(
                game.lan_station_valid(&host.hub.guests[0], station.unwrap()),
                "{name}"
            );
            game.guest_close_all(12);
        }

        // An open table looks at how far the player stands.
        let at = horizon_core::geometry::Vec3::new(3.5, 64.0, 6.5);
        game.player = Some(crate::game::PlayerMotion::new(game.motion, at).unwrap());
        place(game, "bench:crafting_table");
        assert!(click(game, None));
        assert_eq!((game.craft_size, game.craft_table), (3, Some(AT)));
        assert!(game.lan_table_valid(&game.lan.as_ref().unwrap().hub.guests[0], AT));
        game.tick_craft_table();
        assert_eq!(game.craft_table, Some(AT), "it stays open");
        place(game, "minecraft:stone");
        game.tick_craft_table();
        assert_eq!(game.craft_table, None, "a replaced table closes");

        opens_its_own_menu(game, "loom");

        // A block entity of its own and no menu: nothing opens, by hand or for a spectator.
        for name in names.iter().filter(|name| **name != "beacon") {
            place(game, &format!("bench:entity_{name}"));
            assert!(!game.block_opens_menu_at(AT), "{name}");
            click(game, None);
            game.spectator_open_menu(AT);
            assert!(game.station.is_none(), "{name}");
            assert_eq!(game.craft_table, None, "{name}");
            assert_eq!(game.container, None, "{name}");
        }
    });
}

#[test]
#[ignore = "daily"]
fn a_content_block_takes_what_its_template_takes() {
    if !in_child("a_content_block_takes_what_its_template_takes") {
        return;
    }
    let names = [
        "composter",
        "jukebox",
        "lectern",
        "chiseled_bookshelf",
        "crafter",
        "campfire",
        "soul_campfire",
        "beehive",
        "bee_nest",
    ];
    with_templates(&names, |game| {
        for namespace in ["minecraft", "bench"] {
            let block = |name: &str| format!("{namespace}:{name}");
            // By hand, then from a hopper above. A pumpkin pie always adds a layer.
            place(game, &block("composter"));
            assert!(click(game, Some("minecraft:pumpkin_pie")), "{namespace}");
            assert_eq!(property(game, "level"), "1", "{namespace}");
            let above = (AT[0], AT[1] + 1, AT[2]);
            place_at(game, [above.0, above.1, above.2], "minecraft:hopper", &[]);
            game.world
                .block_entities
                .get_mut(&above)
                .unwrap()
                .slots_mut()[0] = Some(ItemStack::new("minecraft:pumpkin_pie", 1));
            // The last round's hopper left its cooldown here.
            game.block_activity.hoppers.clear();
            game.hopper_try_move_items(above);
            assert_eq!(property(game, "level"), "2", "{namespace}");
            place_at(game, [above.0, above.1, above.2], "minecraft:air", &[]);

            place(game, &block("jukebox"));
            assert!(click(game, Some("minecraft:music_disc_13")), "{namespace}");
            assert_eq!(property(game, "has_record"), "true", "{namespace}");
            assert!(click(game, None), "{namespace}: the disc comes out");
            assert_eq!(property(game, "has_record"), "false", "{namespace}");

            place(game, &block("lectern"));
            assert!(click(game, Some("minecraft:writable_book")), "{namespace}");
            assert_eq!(property(game, "has_book"), "true", "{namespace}");
            let state = game.world.block(AT[0], AT[1], AT[2]);
            assert_eq!(
                super::books::lectern_signal(
                    &game.world,
                    &game.pack.assets.registry,
                    state,
                    BlockPos::new(AT[0], AT[1], AT[2]),
                ),
                Some(15),
                "{namespace}"
            );
            assert!(click(game, None), "{namespace}");
            assert!(game.book.take().is_some(), "{namespace}: the book opens");

            place(game, &block("chiseled_bookshelf"));
            assert!(click(game, Some("minecraft:book")), "{namespace}");
            let books = (0..6).filter(|i| property(game, &format!("slot_{i}_occupied")) == "true");
            assert_eq!(books.count(), 1, "{namespace}");

            place(game, &block("crafter"));
            let Some(BlockEntity::Crafter(crafter)) = game.world.block_entities.get_mut(&KEY)
            else {
                panic!("{namespace}: no crafter");
            };
            crafter.items[0] = Some(ItemStack::new("minecraft:oak_log", 1));
            let state = game.world.block(AT[0], AT[1], AT[2]);
            game.dispense_from(BlockPos::new(AT[0], AT[1], AT[2]), state)
                .unwrap();
            assert!(
                matches!(game.world.block_entities.get(&KEY), Some(BlockEntity::Crafter(c)) if c.items[0].is_none()),
                "{namespace}: the crafter used the log"
            );

            for name in ["campfire", "soul_campfire"] {
                place(game, &block(name));
                assert!(click(game, Some("minecraft:beef")), "{namespace}:{name}");
                assert!(
                    matches!(game.world.block_entities.get(&KEY), Some(BlockEntity::Campfire(c)) if c.items[0].is_some()),
                    "{namespace}:{name} took no food"
                );
                assert!(click(game, Some("minecraft:iron_shovel")));
                assert_eq!(property(game, "lit"), "false", "{namespace}:{name}");
            }

            for name in ["beehive", "bee_nest"] {
                for item in ["minecraft:shears", "minecraft:glass_bottle"] {
                    place_at(game, AT, &block(name), &[("honey_level", "5")]);
                    assert!(click(game, Some(item)), "{namespace}:{name}");
                    assert_eq!(property(game, "honey_level"), "0", "{namespace}:{name}");
                }
            }
        }
        for name in names {
            // These two open the storage they inherit, whatever menu they declare.
            if !matches!(name, "chiseled_bookshelf" | "crafter") {
                opens_its_own_menu(game, name);
            }
        }
        place(game, "bench:own_chiseled_bookshelf");
        let empty = game.world.block(AT[0], AT[1], AT[2]);
        click(game, Some("minecraft:book"));
        assert_eq!(game.world.block(AT[0], AT[1], AT[2]), empty);
    });
}

#[test]
#[ignore = "daily"]
fn a_content_rail_drives_carts_as_its_template() {
    use crate::game::minecarts::{CartKind, Minecart};
    if !in_child("a_content_rail_drives_carts_as_its_template") {
        return;
    }
    with_templates(&["rail", "powered_rail", "activator_rail"], |game| {
        // The speed and the hopper's switch after one tick on the rail.
        let mut run = |rail: &str| {
            place(game, "minecraft:air");
            let registry = &game.pack.assets.registry.clone();
            let state = registry.default_state(rail).unwrap();
            let mut on = registry.state(state).unwrap().clone();
            let states = if on.properties.contains_key("powered") {
                on.properties.insert("powered".into(), "true".into());
                vec![state, registry.id(&on).unwrap()]
            } else {
                vec![state]
            };
            states
                .into_iter()
                .map(|state| {
                    game.world.set(AT[0], AT[1], AT[2], state).unwrap();
                    let [x, y, z] = AT.map(f64::from);
                    let at = horizon_core::geometry::Vec3::new(x + 0.5, y + 0.0625, z + 0.5);
                    let mut cart = Minecart::new(1, CartKind::Hopper, at);
                    cart.velocity.z = 0.1;
                    game.carts.clear();
                    game.carts.push(cart);
                    game.tick_carts();
                    let cart = &game.carts[0];
                    (cart.velocity.z.to_bits(), cart.enabled)
                })
                .collect::<Vec<_>>()
        };
        for name in ["rail", "powered_rail", "activator_rail"] {
            let vanilla = run(&format!("minecraft:{name}"));
            assert_eq!(run(&format!("bench:{name}")), vanilla, "{name}");
            // Off and on differ, so the rail did something.
            assert!(vanilla.len() == 1 || vanilla[0] != vanilla[1], "{name}");
        }
    });
}
