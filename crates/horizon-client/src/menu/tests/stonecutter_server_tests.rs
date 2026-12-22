//! A remote server's stonecutter list (#21322): `ClientboundUpdateRecipesPacket`'s
//! choices, not this game's own recipes, are what the stonecutter lists.

use super::*;
use crate::{
    crafting::Ingredient,
    recipe_book::{PacketNames, ServerRecipeProperties},
    stations::{StationRecipes, Stonecutting},
};
use horizon_protocol::packets::recipes::{HolderSet, SlotDisplay, UpdateRecipes};

/// The connection's item ids.
const ITEMS: [&str; 6] = [
    "minecraft:stone",
    "minecraft:stone_bricks",
    "minecraft:oak_log",
    "minecraft:oak_fence",
    "minecraft:birch_log",
    "minecraft:oak_slab",
];

fn cut(input: &str, result: &str) -> Stonecutting {
    Stonecutting {
        id: String::new(),
        input: Ingredient::of(vec![format!("minecraft:{input}")]),
        result: stack(result, 1).unwrap(),
        waiting: false,
    }
}

/// An input only the server's recipes take lists them in the server's order,
/// each showing the server's result, and a button's index picks the result
/// the server numbers it with.
#[test]
fn a_servers_stonecutter_list_is_the_one_listed() {
    let item = |id: i32| {
        ITEMS
            .get(usize::try_from(id).ok()?)
            .map(|n| (*n).to_owned())
    };
    let mut properties = ServerRecipeProperties::default();
    properties.replace(UpdateRecipes {
        properties: Vec::new(),
        stonecutter: vec![
            (HolderSet::Items(vec![0]), SlotDisplay::Item(1)),
            (HolderSet::Items(vec![2]), SlotDisplay::Item(3)),
            (HolderSet::Items(vec![4]), SlotDisplay::Item(3)),
            (
                HolderSet::Items(vec![2]),
                SlotDisplay::ItemStack(horizon_protocol::item::Stack::new(5, 2)),
            ),
        ],
    });
    let table: Arc<[Stonecutting]> = PacketNames {
        item: &item,
        category: &|_| None,
        tag: &|_| Vec::new(),
        dye: None,
        stack: None,
    }
    .stonecutting(&properties.stonecutter, true, &|sent| {
        item(sent.item).map(|n| ItemStack::new(&n, sent.count as u32))
    })
    .into();
    bare_env(|env| {
        let env = Env {
            stonecutting: Some(&table),
            ..*env
        };
        let mut menu = Menu::new(Kind::Stonecutter);
        menu.set_slot(&env, 0, stack("oak_log", 1));
        let shown: Vec<_> = menu
            .stone
            .recipes
            .iter()
            .map(|r| (&*r.result.item, r.result.count))
            .collect();
        assert_eq!(
            shown,
            [("minecraft:oak_fence", 1), ("minecraft:oak_slab", 2)]
        );
        assert!(menu.button(&env, 1));
        assert_eq!(menu.slot(1), stack("oak_slab", 2).as_ref());
    });
}

/// Without a server's list (a client of its own world, or before the first
/// packet) the game's own recipes are listed, as before.
#[test]
fn without_a_servers_list_the_stonecutter_lists_the_games_recipes() {
    bare_env(|env| {
        let mut local = StationRecipes::default();
        local.stonecutting.push(cut("oak_log", "oak_fence"));
        let env = Env {
            station_recipes: &local,
            ..*env
        };
        let mut menu = Menu::new(Kind::Stonecutter);
        menu.set_slot(&env, 0, stack("oak_log", 1));
        assert_eq!(grid(&menu), ["minecraft:oak_fence"]);
        assert!(menu.button(&env, 0));
        assert_eq!(menu.slot(1), stack("oak_fence", 1).as_ref());
    });
}

/// A server's empty list is its answer: the game's own recipes stay out.
#[test]
fn a_servers_empty_stonecutter_list_lists_nothing() {
    bare_env(|env| {
        let mut local = StationRecipes::default();
        local.stonecutting.push(cut("oak_log", "oak_fence"));
        let env = Env {
            station_recipes: &local,
            stonecutting: Some(&Arc::from([])),
            ..*env
        };
        let mut menu = Menu::new(Kind::Stonecutter);
        menu.set_slot(&env, 0, stack("oak_log", 1));
        assert!(menu.stone.recipes.is_empty());
        assert!(menu.button(&env, 0));
        assert_eq!(menu.slot(1), None);
    });
}

fn server_list(choices: &[(&str, &str)]) -> Arc<[Stonecutting]> {
    choices
        .iter()
        .map(|(input, result)| cut(input, result))
        .collect()
}

fn grid(menu: &Menu) -> Vec<String> {
    menu.stone
        .recipes
        .iter()
        .map(|r| r.result.item.to_string())
        .collect()
}

/// A recipe update while the menu is open (#21322): the server's own menu
/// keeps the list it made until its input changes, so the client's grid,
/// its result and the button index it sends keep following that list; a new
/// input lists from the new one.
#[test]
fn an_open_stonecutter_keeps_its_list_until_the_input_changes() {
    let before = server_list(&[("oak_log", "oak_fence"), ("oak_log", "oak_slab")]);
    let after = server_list(&[
        ("oak_log", "oak_stairs"),
        ("birch_log", "birch_fence"),
        ("oak_log", "oak_button"),
        ("oak_log", "oak_fence"),
    ]);
    bare_env(|env| {
        let listed_from = |stonecutting| Env {
            stonecutting: Some(stonecutting),
            ..*env
        };
        let (env_before, env_after) = (listed_from(&before), listed_from(&after));
        let mut menu = Menu::new(Kind::Stonecutter);
        menu.set_slot(&env_before, 0, stack("oak_log", 2));
        assert_eq!(grid(&menu), ["minecraft:oak_fence", "minecraft:oak_slab"]);
        // The update arrives; the open menu's next click runs with it.
        assert!(menu.button(&env_after, 1));
        assert_eq!(grid(&menu), ["minecraft:oak_fence", "minecraft:oak_slab"]);
        assert_eq!(menu.slot(1), stack("oak_slab", 1).as_ref());
        // A new input lists from the update.
        menu.set_slot(&env_after, 0, stack("birch_log", 1));
        menu.set_slot(&env_after, 0, stack("oak_log", 2));
        assert_eq!(
            grid(&menu),
            [
                "minecraft:oak_stairs",
                "minecraft:oak_button",
                "minecraft:oak_fence"
            ]
        );
        assert!(menu.button(&env_after, 1));
        assert_eq!(menu.slot(1), stack("oak_button", 1).as_ref());
    });
}

/// A `/reload` on this game while a menu is open (#21322): two recipes for
/// the same input swap places, and each button keeps making what it made
/// before, as the client that drew it expects; a new input lists the new
/// order.
#[test]
fn a_reload_keeps_an_open_stonecutters_recipes() {
    let mut before = StationRecipes::default();
    before.stonecutting.push(cut("oak_log", "oak_fence"));
    before.stonecutting.push(cut("oak_log", "oak_slab"));
    let mut after = StationRecipes::default();
    after.stonecutting.push(cut("oak_log", "oak_slab"));
    after.stonecutting.push(cut("oak_log", "oak_fence"));
    bare_env(|env| {
        let (env_before, env_after) = (
            Env {
                station_recipes: &before,
                ..*env
            },
            Env {
                station_recipes: &after,
                ..*env
            },
        );
        let mut menu = Menu::new(Kind::Stonecutter);
        menu.set_slot(&env_before, 0, stack("oak_log", 2));
        assert!(menu.button(&env_after, 0));
        assert_eq!(menu.slot(1), stack("oak_fence", 1).as_ref());
        menu.click(&env_after, 1, 0, Input::Pickup).unwrap();
        assert_eq!(
            menu.slot(1),
            stack("oak_fence", 1).as_ref(),
            "taken, made again"
        );
        assert!(menu.button(&env_after, 1));
        assert_eq!(menu.slot(1), stack("oak_slab", 1).as_ref());
        menu.set_slot(&env_after, 0, None);
        menu.set_slot(&env_after, 0, stack("oak_log", 1));
        assert_eq!(grid(&menu), ["minecraft:oak_slab", "minecraft:oak_fence"]);
    });
}

/// A client's menu that listed before the server's table arrived lists again
/// from it when the table comes; one listed from a server's table keeps its
/// list through any later update (#21322).
#[test]
fn a_list_made_before_the_servers_table_is_made_again() {
    let mut own = StationRecipes::default();
    own.stonecutting.push(cut("oak_log", "oak_fence"));
    let first = server_list(&[("oak_log", "oak_slab")]);
    let second = server_list(&[("oak_log", "oak_stairs")]);
    bare_env(|env| {
        let before_any = Env {
            station_recipes: &own,
            ..*env
        };
        let with = |table| Env {
            stonecutting: Some(table),
            ..before_any
        };
        // One click's session: the slots copied in, then the state put back.
        let session = |env: &Env, kept: &Menu| {
            let mut menu = Menu::new(Kind::Stonecutter);
            menu.set_slot(env, 0, stack("oak_log", 1));
            menu.stone_restore(env, kept.data[0], kept.stone.clone());
            menu
        };
        let mut menu = Menu::new(Kind::Stonecutter);
        menu.set_slot(&before_any, 0, stack("oak_log", 1));
        assert_eq!(grid(&menu), ["minecraft:oak_fence"]);
        let menu = session(&with(&first), &menu);
        assert_eq!(grid(&menu), ["minecraft:oak_slab"]);
        let menu = session(&with(&second), &menu);
        assert_eq!(grid(&menu), ["minecraft:oak_slab"]);
    });
}

fn damaged_sword_only() -> Stonecutting {
    let items = Items::for_tests(Default::default());
    Stonecutting {
        id: "test:damaged".into(),
        input: Ingredient::parse(
            &serde_json::json!({"type":"neoforge:components","items":"minecraft:diamond_sword","components":{"minecraft:damage":5}}),
            &items,
        )
        .unwrap(),
        result: stack("diamond", 1).unwrap(),
        waiting: false,
    }
}

/// A player of this game's own world: an undamaged sword lists no recipe
/// that takes only damaged ones, and a shift-click doesn't put it in the
/// input for one (#21322).
#[test]
fn a_local_stonecutter_tests_the_whole_input() {
    let mut own = StationRecipes::default();
    own.stonecutting.push(damaged_sword_only());
    bare_env(|env| {
        let env = Env {
            station_recipes: &own,
            ..*env
        };
        let mut menu = Menu::new(Kind::Stonecutter);
        menu.set_slot(&env, 0, stack("diamond_sword", 1));
        assert!(menu.stone.recipes.is_empty());
        menu.set_slot(&env, 0, None);
        menu.set_slot(&env, 2, stack("diamond_sword", 1));
        menu.click(&env, 2, 0, Input::QuickMove).unwrap();
        assert_eq!(menu.slot(0), None);
        let mut damaged = stack("diamond_sword", 1);
        damaged.as_mut().unwrap().damage = 5;
        menu.set_slot(&env, 2, damaged);
        menu.click(&env, 2, 0, Input::QuickMove).unwrap();
        assert_eq!(grid(&menu), ["minecraft:diamond"]);
    });
}

/// One fixture's host and client (#21322): a tag listed in an array, an
/// input with a component test ahead of a plain one, and plain recipes. A
/// remote player's menu on the host numbers its buttons as their client's
/// packet-built menu does, input by input and button by button; the host's
/// recipe still decides what a button makes.
#[test]
fn a_remote_players_list_on_the_host_is_the_clients() {
    use crate::lan::{data::SyncData, recipes};
    use horizon_protocol::{
        buf::{Codec, Reader},
        packets::configuration::{RegistryTags, TagEntry},
        registry::Ids,
    };
    let names = [
        "minecraft:air",
        "minecraft:oak_planks",
        "minecraft:birch_planks",
        "minecraft:stick",
        "minecraft:diamond_sword",
        "minecraft:diamond",
        "minecraft:oak_slab",
    ];
    let items = Items::for_tests(Default::default()).with_tags(
        None,
        Some(std::collections::HashMap::from([(
            "minecraft:planks".to_owned(),
            vec![names[1].to_owned(), names[2].to_owned()],
        )])),
        None,
        None,
    );
    let files = [
        (
            "test:a_planks",
            serde_json::json!({"type":"minecraft:stonecutting","ingredient":["#planks"],"result":{"id":"minecraft:stick","count":2}}),
        ),
        (
            "test:b_damaged",
            serde_json::json!({"type":"minecraft:stonecutting","ingredient":{"type":"neoforge:components","items":"minecraft:diamond_sword","components":{"minecraft:damage":5}},"result":{"id":"minecraft:diamond"}}),
        ),
        (
            "test:c_oak",
            serde_json::json!({"type":"minecraft:stonecutting","ingredient":"minecraft:oak_planks","result":{"id":"minecraft:oak_slab","count":2}}),
        ),
        (
            "test:d_sword",
            serde_json::json!({"type":"minecraft:stonecutting","ingredient":"minecraft:diamond_sword","result":{"id":"minecraft:stick"}}),
        ),
    ];
    let mut host = StationRecipes::default();
    for (id, file) in &files {
        let Some(crate::stations::ParsedStationRecipe::Stonecutting(recipe)) =
            crate::stations::ParsedStationRecipe::parse((*id).to_owned(), file, &items)
        else {
            panic!("{id} is a stonecutting recipe");
        };
        host.stonecutting.push(recipe);
    }
    let mut sync = SyncData::empty();
    sync.builtin.registries.insert(
        "minecraft:item".into(),
        Ids::from_names(names.iter().map(|n| (*n).to_owned()).collect()),
    );
    sync.tags.registries.push(RegistryTags {
        registry: "minecraft:item".into(),
        tags: vec![TagEntry {
            name: "minecraft:planks".into(),
            ids: vec![1, 2],
        }],
    });
    let all = recipes::network_copy_for_tests(&files, &items);
    let guest: Arc<[Stonecutting]> = recipes::remote_stonecutting(&all, &sync).into();
    // The client reads the packet the host sends, with the same ids and tags.
    let bytes = recipes::update_recipes(&all, &sync, &Default::default());
    let packet = UpdateRecipes::read(&mut Reader::new(&bytes)).unwrap();
    let item = |id: i32| {
        names
            .get(usize::try_from(id).ok()?)
            .map(|n| (*n).to_owned())
    };
    let tag = |tag: &str| match tag {
        "minecraft:planks" => vec![names[1].to_owned(), names[2].to_owned()],
        _ => Vec::new(),
    };
    let client: Arc<[Stonecutting]> = PacketNames {
        item: &item,
        category: &|_| None,
        tag: &tag,
        dye: None,
        stack: None,
    }
    .stonecutting(&packet.stonecutter, true, &|sent| {
        Some(crate::item_sync::from_network(
            sent,
            &sync.builtin,
            &sync.dynamic,
        ))
    })
    .into();
    bare_env(|env| {
        let on_host = Env {
            station_recipes: &host,
            stonecutting: Some(&guest),
            ..*env
        };
        let on_client = Env {
            stonecutting: Some(&client),
            ..*env
        };
        let mut damaged = stack("diamond_sword", 1);
        damaged.as_mut().unwrap().damage = 5;
        let inputs = [
            (
                stack("oak_planks", 1),
                vec!["minecraft:stick", "minecraft:oak_slab"],
            ),
            (stack("birch_planks", 1), vec!["minecraft:stick"]),
            (
                stack("diamond_sword", 1),
                vec!["minecraft:diamond", "minecraft:stick"],
            ),
            (damaged, vec!["minecraft:diamond", "minecraft:stick"]),
        ];
        for (input, listed) in inputs {
            let (mut host_menu, mut client_menu) =
                (Menu::new(Kind::Stonecutter), Menu::new(Kind::Stonecutter));
            host_menu.set_slot(&on_host, 0, input.clone());
            client_menu.set_slot(&on_client, 0, input.clone());
            assert_eq!(grid(&client_menu), listed, "{input:?} on the client");
            assert_eq!(grid(&host_menu), listed, "{input:?} on the host");
            for button in 0..listed.len() {
                assert!(host_menu.button(&on_host, button as i32));
                let made = host_menu.slot(1).map(|s| s.item.to_string());
                // Only the undamaged sword fails the damaged-only recipe.
                let fails = input.as_ref().is_some_and(|s| s.damage == 0)
                    && listed[button] == "minecraft:diamond";
                let expected = (!fails).then(|| listed[button].to_owned());
                assert_eq!(made, expected, "{input:?}, button {button}");
            }
        }
    });
}

/// An integrated server's owner clicks in the window that runs it, which
/// lists this game's recipes by their whole input test: the server takes the
/// owner's button by that list, so it makes what the window shows. A remote
/// guest's button follows the packet's list (#21322).
#[test]
fn the_integrated_owners_button_makes_what_the_window_shows() {
    let mut own = StationRecipes::default();
    own.stonecutting.push(damaged_sword_only());
    own.stonecutting.push(Stonecutting {
        id: "test:plain".into(),
        ..cut("diamond_sword", "stick")
    });
    let mut sync = crate::lan::data::SyncData::empty();
    sync.stonecutting = [
        Stonecutting {
            id: "test:damaged".into(),
            ..cut("diamond_sword", "diamond")
        },
        Stonecutting {
            id: "test:plain".into(),
            ..cut("diamond_sword", "stick")
        },
    ]
    .into();
    let (owner, guest) = (7, 8);
    bare_env(|env| {
        let window = Env {
            station_recipes: &own,
            ..*env
        };
        let mut shown = Menu::new(Kind::Stonecutter);
        shown.set_slot(&window, 0, stack("diamond_sword", 1));
        assert_eq!(grid(&shown), ["minecraft:stick"]);
        let on_server = |player| Env {
            stonecutting: crate::lan::hub::stonecutter_table(Some(owner), player, &sync),
            ..window
        };
        let mut owners = Menu::new(Kind::Stonecutter);
        owners.set_slot(&on_server(owner), 0, stack("diamond_sword", 1));
        assert!(owners.button(&on_server(owner), 0));
        assert_eq!(owners.slot(1), stack("stick", 1).as_ref());
        let mut guests = Menu::new(Kind::Stonecutter);
        guests.set_slot(&on_server(guest), 0, stack("diamond_sword", 1));
        assert_eq!(grid(&guests), ["minecraft:diamond", "minecraft:stick"]);
    });
}

/// The table the game makes on each recipe or tag packet
/// (`refresh_server_stonecutting`): from the recipes and the tags the
/// connection received, a tag's items as the server sent them.
fn table_after(
    properties: &ServerRecipeProperties,
    received: &horizon_protocol::registry::Dynamic,
) -> Option<Arc<[Stonecutting]>> {
    let item = |id: i32| {
        ITEMS
            .get(usize::try_from(id).ok()?)
            .map(|n| (*n).to_owned())
    };
    let tag = |name: &str| {
        received
            .tag("minecraft:item", name)
            .unwrap_or_default()
            .iter()
            .filter_map(|&id| item(id))
            .collect()
    };
    let names = PacketNames {
        item: &item,
        category: &|_| None,
        tag: &tag,
        dye: None,
        stack: None,
    };
    properties.stonecutting_table(received, &names, &|_| None)
}

fn tags(
    registry: &str,
    entries: &[(&str, &[i32])],
) -> horizon_protocol::packets::configuration::UpdateTags {
    use horizon_protocol::packets::configuration::{RegistryTags, TagEntry, UpdateTags};
    UpdateTags {
        registries: vec![RegistryTags {
            registry: registry.into(),
            tags: entries
                .iter()
                .map(|(name, ids)| TagEntry {
                    name: (*name).into(),
                    ids: ids.to_vec(),
                })
                .collect(),
        }],
    }
}

fn recipes(stonecutter: Vec<(HolderSet, SlotDisplay)>) -> ServerRecipeProperties {
    let mut properties = ServerRecipeProperties::default();
    properties.replace(UpdateRecipes {
        properties: Vec::new(),
        stonecutter,
    });
    properties
}

fn listed(stone: &Stonecutter) -> Vec<String> {
    stone
        .recipes
        .iter()
        .map(|r| r.result.item.to_string())
        .collect()
}

/// An empty `UpdateTags`, then recipes whose inputs are item ids: they need
/// no tag, so the stonecutter lists the server's choices, not this game's
/// (#21322).
#[test]
fn item_id_inputs_list_after_an_empty_tag_update() {
    let mut received = horizon_protocol::registry::Dynamic::default();
    received.add_tags(&horizon_protocol::packets::configuration::UpdateTags {
        registries: Vec::new(),
    });
    let properties = recipes(vec![(HolderSet::Items(vec![2]), SlotDisplay::Item(3))]);
    let table = table_after(&properties, &received);
    let mut own = StationRecipes::default();
    own.stonecutting.push(cut("oak_log", "oak_slab"));
    bare_env(|env| {
        let env = Env {
            station_recipes: &own,
            stonecutting: table.as_ref(),
            ..*env
        };
        let stone = Stonecutter::listed(&env, stack("oak_log", 1).as_ref());
        assert_eq!(listed(&stone), ["minecraft:oak_fence"]);
    });
}

/// A recipe packet with no stonecutter choices, before any tags: the open
/// stonecutter lists nothing, not this game's recipes (#21322).
#[test]
fn an_empty_server_list_before_any_tags_lists_nothing() {
    let received = horizon_protocol::registry::Dynamic::default();
    let table = table_after(&recipes(Vec::new()), &received);
    let mut own = StationRecipes::default();
    own.stonecutting.push(cut("oak_log", "oak_slab"));
    bare_env(|env| {
        let env = Env {
            station_recipes: &own,
            stonecutting: table.as_ref(),
            ..*env
        };
        let stone = Stonecutter::listed(&env, stack("oak_log", 1).as_ref());
        assert!(listed(&stone).is_empty());
    });
}

/// Block tags, then recipes with a `#logs` input, then item tags (#21322):
/// the choice waits until the item tags come, the open stonecutter lists it
/// then, and lists again only that once.
#[test]
fn a_tag_input_waits_for_the_item_tags() {
    let mut received = horizon_protocol::registry::Dynamic::default();
    received.add_tags(&tags("minecraft:block", &[("minecraft:logs", &[9])]));
    let properties = recipes(vec![(
        HolderSet::Tag("minecraft:logs".into()),
        SlotDisplay::Item(3),
    )]);
    let waiting = table_after(&properties, &received);
    assert!(waiting.as_ref().is_some_and(|t| t[0].waiting));
    received.add_tags(&tags("minecraft:item", &[("minecraft:logs", &[2])]));
    let complete = table_after(&properties, &received);
    received.add_tags(&tags("minecraft:block", &[]));
    let later = table_after(&properties, &received);
    bare_env(|env| {
        fn with<'a>(env: &Env<'a>, table: &'a Option<Arc<[Stonecutting]>>) -> Env<'a> {
            Env {
                stonecutting: table.as_ref(),
                ..*env
            }
        }
        let log = stack("oak_log", 1);
        let mut stone = Stonecutter::listed(&with(env, &waiting), log.as_ref());
        assert!(listed(&stone).is_empty());
        let mut relisted = 0;
        for table in [&complete, &later] {
            if stone.relists(&with(env, table)) {
                relisted += 1;
                stone = Stonecutter::listed(&with(env, table), log.as_ref());
            }
        }
        assert_eq!(listed(&stone), ["minecraft:oak_fence"]);
        assert_eq!(relisted, 1);
    });
}

/// `#logs` ahead of an explicit oak log recipe, while the item tags are on
/// their way (#21322): the server numbers both for an oak log, but the client
/// shows only the second, so a click on it is refused, selecting and sending
/// nothing. Once the tags came and the list was made again, button 1 is the
/// explicit recipe on both sides.
#[test]
fn a_list_waiting_for_tags_takes_no_click() {
    let mut received = horizon_protocol::registry::Dynamic::default();
    let properties = recipes(vec![
        (
            HolderSet::Tag("minecraft:logs".into()),
            SlotDisplay::Item(1),
        ),
        (HolderSet::Items(vec![2]), SlotDisplay::Item(3)),
    ]);
    let pending = table_after(&properties, &received);
    received.add_tags(&tags("minecraft:item", &[("minecraft:logs", &[2])]));
    let complete = table_after(&properties, &received);
    // The host's own numbering: both recipes for an oak log.
    let host = server_list(&[("oak_log", "stone_bricks"), ("oak_log", "oak_fence")]);
    bare_env(|env| {
        let with = |table| Env {
            stonecutting: Some(table),
            ..*env
        };
        let pending = with(pending.as_ref().unwrap());
        let mut menu = Menu::new(Kind::Stonecutter);
        menu.set_slot(&pending, 0, stack("oak_log", 1));
        assert_eq!(grid(&menu), ["minecraft:oak_fence"]);
        // What `stonecutter_recipe_click` sends only when the menu takes it.
        assert!(!menu.button(&pending, 0), "no button packet");
        assert_eq!((menu.data[0], menu.slot(1)), (-1, None));
        let complete = with(complete.as_ref().unwrap());
        assert!(menu.stone.relists(&complete));
        let input = menu.slot(0).cloned();
        menu.stone = Stonecutter::listed(&complete, input.as_ref());
        assert_eq!(
            grid(&menu),
            ["minecraft:stone_bricks", "minecraft:oak_fence"]
        );
        assert!(menu.button(&complete, 1));
        assert_eq!(menu.slot(1), stack("oak_fence", 1).as_ref());
        let mut on_host = Menu::new(Kind::Stonecutter);
        on_host.set_slot(&with(&host), 0, stack("oak_log", 1));
        assert!(on_host.button(&with(&host), 1));
        assert_eq!(on_host.slot(1), stack("oak_fence", 1).as_ref());
    });
}
