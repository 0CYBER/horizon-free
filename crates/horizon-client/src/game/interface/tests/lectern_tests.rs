//! Lectern placement and the `block_change` game event of a book going on or
//! off (`LecternBlock.getStateForPlacement`, `LecternBlock.placeBook` and
//! `LecternBlockEntity.onBookItemRemove`).
use super::super::game_tests::tests::server_game;
use super::Game;
use crate::game::{Hit, sculk::TEST_POSTED_EVENTS};
use horizon_client::{
    containers::{BlockEntity, Lectern},
    items::ItemStack,
    mobs::Who,
};

/// A lectern at `pos`: the state's `has_book`, and the entity's book.
fn lectern(game: &mut Game<'_>, pos: [i32; 3], has_book: bool, book: Option<ItemStack>) {
    let registry = &game.pack.assets.registry;
    let default = registry.default_state("minecraft:lectern").unwrap();
    let mut state = registry.state(default).unwrap().clone();
    state
        .properties
        .insert("has_book".into(), has_book.to_string());
    let state = registry.id(&state).unwrap();
    game.world.set(pos[0], pos[1], pos[2], state).unwrap();
    game.world.block_entities.insert(
        (pos[0], pos[1], pos[2]),
        BlockEntity::Lectern(Lectern { book, page: 0 }),
    );
}

/// The lectern item `/give` hands out with a written book in its
/// `block_entity_data`.
fn lectern_item() -> ItemStack {
    let text = r#"{"minecraft:block_entity_data":{id:"minecraft:lectern",Book:{id:"minecraft:written_book",count:1,components:{"minecraft:written_book_content":{title:"t",author:"a",pages:["p1","p2"]}}}}}"#;
    let components = horizon_core::nbt::parse_snbt(text).expect("snbt").0;
    let (damage, extra) = horizon_client::item_data::decode_components(Some(&components));
    ItemStack {
        damage,
        extra,
        ..ItemStack::new("minecraft:lectern", 1)
    }
}

fn click(pos: [i32; 3]) -> Hit {
    Hit {
        pos,
        face: [0, 1, 0],
        point: [f64::from(pos[0]) + 0.5, f64::from(pos[1]), 0.5],
        inside: false,
    }
}

/// The `has_book` of the lectern state at `pos`, and what a comparator beside
/// it reads (`LecternBlock.getAnalogOutputSignal`).
fn state_at(game: &Game<'_>, pos: [i32; 3]) -> (String, i32) {
    let registry = &game.pack.assets.registry;
    let state = game.world.block(pos[0], pos[1], pos[2]);
    let has_book = registry
        .state(state)
        .unwrap()
        .properties
        .get("has_book")
        .cloned()
        .unwrap_or_default();
    let at = horizon_core::position::BlockPos::new(pos[0], pos[1], pos[2]);
    let comparator = super::lectern_signal(&game.world, registry, state, at).expect("a lectern");
    (has_book, comparator)
}

/// `LecternBlock.getStateForPlacement`: the state's `has_book` comes from the
/// item's `block_entity_data.Book` for a placer who may use game-master blocks
/// (`minecraft:lectern` is in `BlockEntityTypes.OP_ONLY_CUSTOM_DATA`, so the
/// block entity only takes the book for one too), and not for anyone else.
#[test]
#[ignore = "daily"]
fn a_placed_lectern_takes_has_book_from_its_item() {
    let mut resources = None;
    let mut game = server_game(&mut resources);
    game.set_mode_id(1);
    game.ui.registries.permission = 2;
    *game.held_mut() = Some(lectern_item());
    assert!(game.use_hand(Some(&click([8, 64, 8]))).unwrap());
    assert!(
        matches!(game.world.block_entities.get(&(8, 64, 8)), Some(BlockEntity::Lectern(l)) if l.book.is_some())
    );
    // A two-page book on page 0: `floor(0 / 1 * 14) + 1`.
    assert_eq!(state_at(&game, [8, 64, 8]), ("true".into(), 1));

    // The same item from a placer who may not use game-master blocks gains
    // neither the state nor the block entity book, so the comparator reads 0.
    game.ui.registries.permission = 0;
    *game.held_mut() = Some(lectern_item());
    assert!(game.use_hand(Some(&click([10, 64, 8]))).unwrap());
    assert!(
        matches!(game.world.block_entities.get(&(10, 64, 8)), Some(BlockEntity::Lectern(l)) if l.book.is_none())
    );
    assert_eq!(state_at(&game, [10, 64, 8]), ("false".into(), 0));
}

fn record_events(record: bool) {
    TEST_POSTED_EVENTS.with(|e| *e.borrow_mut() = record.then(Vec::new));
}

/// The `block_change` game events posted since `record_events(true)`, with
/// their position and source entity.
fn block_changes() -> Vec<(&'static str, [f64; 3], Option<Who>)> {
    TEST_POSTED_EVENTS.with(|e| {
        let events = e.borrow();
        let changes = events.as_ref().unwrap().iter();
        changes
            .filter(|(e, _, _)| *e == "minecraft:block_change")
            .copied()
            .collect()
    })
}

/// `LecternBlock.placeBook` -> `resetBookState` with the player as the source
/// entity, and `LecternBlockEntity.onBookItemRemove` -> `resetBookState(null,
/// ...)`: one `block_change` at the lectern each way, and `has_book` follows.
#[test]
#[ignore = "daily"]
fn a_book_going_on_or_off_posts_one_block_change() {
    let mut resources = None;
    let mut game = server_game(&mut resources);
    let key = (8, 64, 8);
    lectern(&mut game, [8, 64, 8], false, None);
    *game.held_mut() = Some(ItemStack::new("minecraft:written_book", 1));
    record_events(true);
    assert!(game.use_hand(Some(&click([8, 64, 8]))).unwrap());
    assert_eq!(
        block_changes(),
        [(
            "minecraft:block_change",
            [8.5, 64.5, 8.5],
            Some(Who::Player)
        )]
    );
    assert_eq!(state_at(&game, [8, 64, 8]).0, "true");

    // Taking it back off through the lectern's menu.
    record_events(true);
    let mut menu = game.lectern_menu(key).expect("the lectern's menu");
    menu.set_slot(&game.menu_env(), 0, None);
    game.lectern_menu_done(key, &menu);
    assert_eq!(
        block_changes(),
        [("minecraft:block_change", [8.5, 64.5, 8.5], None)]
    );
    assert_eq!(state_at(&game, [8, 64, 8]).0, "false");
    record_events(false);
}

/// `LecternBlock.placeBook` -> `resetBookState(true)`: a book onto a lectern
/// a command left `powered=true, has_book=false` clears `POWERED` in the
/// same state write as `HAS_BOOK`, and the block below is updated from the
/// lectern, so the powered copper bulb under it drops its power at once.
#[test]
#[ignore = "daily"]
fn placing_a_book_clears_powered_and_the_bulb_below() {
    let mut resources = None;
    let mut game = server_game(&mut resources);
    let pos = [8, 64, 8];
    let below = [8, 63, 8];
    let registry = &game.pack.assets.registry.clone();
    let default = registry.default_state("minecraft:lectern").unwrap();
    let mut state = registry.state(default).unwrap().clone();
    state.properties.insert("powered".into(), "true".into());
    state.properties.insert("has_book".into(), "false".into());
    let powered = registry.id(&state).unwrap();
    game.world.set(pos[0], pos[1], pos[2], powered).unwrap();
    game.world.block_entities.insert(
        (pos[0], pos[1], pos[2]),
        BlockEntity::Lectern(Lectern {
            book: None,
            page: 0,
        }),
    );
    let bulb_default = registry.default_state("minecraft:copper_bulb").unwrap();
    let mut bulb = registry.state(bulb_default).unwrap().clone();
    bulb.properties.insert("powered".into(), "true".into());
    bulb.properties.insert("lit".into(), "true".into());
    let powered_bulb = registry.id(&bulb).unwrap();
    game.world
        .set(below[0], below[1], below[2], powered_bulb)
        .unwrap();

    let book = ItemStack::new("minecraft:written_book", 1);
    assert!(game.use_lectern(pos, Some(&book)), "the book goes on");

    let state = game.world.block(pos[0], pos[1], pos[2]);
    let props = &registry.state(state).unwrap().properties;
    assert_eq!(props.get("powered").map(String::as_str), Some("false"));
    assert_eq!(props.get("has_book").map(String::as_str), Some("true"));

    let bulb_state = game.world.block(below[0], below[1], below[2]);
    let bulb_props = &registry.state(bulb_state).unwrap().properties;
    assert_eq!(
        bulb_props.get("powered").map(String::as_str),
        Some("false"),
        "the bulb below heard the lectern stop signalling"
    );
}

fn library(game: &mut Game<'_>) {
    use crate::game::native_item_places::tests::{guest, open_to_lan};
    use horizon_client::chunk::Chunk;
    use std::sync::Arc;

    open_to_lan(game);
    game.world
        .chunks
        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
    lectern(
        game,
        [8, 64, 8],
        true,
        Some(ItemStack::new("minecraft:written_book", 1)),
    );
    for conn in [1, 2] {
        let mut reader = guest(conn);
        reader.position = [8.5, 64.0, 7.5];
        game.lan.as_mut().unwrap().hub.guests.push(reader);
        game.lan_open_lectern(conn, (8, 64, 8));
    }
}

fn take_book(game: &mut Game<'_>, conn: u32) {
    let window = game.lan.as_ref().unwrap().play[&conn]
        .lectern
        .as_ref()
        .unwrap()
        .window;
    game.lan_station_button(conn, window, 3);
}

#[test]
#[ignore = "daily"]
fn a_library_can_refuse_a_guest_take_and_hears_only_the_successful_removal() {
    use crate::game::native_entity_refs::tests::with_game;
    use mod_api::{
        Flow, Hooks, ModEntry, PlayerTakeLecternBookEvent, PlayerTakeLecternBookPreEvent,
        ServerHost,
    };
    use std::sync::{Arc, Mutex};

    struct Library(Arc<Mutex<Vec<u128>>>);
    #[mod_api::__subscriptions]
    impl Hooks for Library {
        fn player_take_lectern_book_pre(
            &self,
            host: &mut dyn ServerHost,
            event: &mut PlayerTakeLecternBookPreEvent<'_>,
        ) -> Flow {
            if host.player(123) == Some(event.player)
                && event.lectern.position(host) == Some([8, 64, 8])
                && event.book.item().id(host) == "minecraft:written_book"
            {
                return Flow::Cancel;
            }
            Flow::Continue
        }

        fn player_take_lectern_book(
            &self,
            _host: &mut dyn ServerHost,
            event: &mut PlayerTakeLecternBookEvent<'_>,
        ) {
            assert_eq!(event.pos, [8, 64, 8]);
            assert_eq!(event.book, "minecraft:written_book");
            self.0.lock().unwrap().push(event.player);
        }
    }

    let borrowers = Arc::new(Mutex::new(Vec::new()));
    let library_mod = ModEntry::new("library", Box::new(Library(borrowers.clone())));
    mod_platform::testing::with_mods(vec![library_mod].into(), || {
        with_game(|game| {
            library(game);
            take_book(game, 1);
            assert_eq!(state_at(game, [8, 64, 8]).0, "true");
            let book = ItemStack::new("minecraft:written_book", 1);
            assert_eq!(game.lectern_menu((8, 64, 8)).unwrap().slot(0), Some(&book));
            assert!(
                game.lan.as_ref().unwrap().hub.guests[0]
                    .inventory
                    .iter()
                    .all(Option::is_none)
            );
            assert!(borrowers.lock().unwrap().is_empty());

            take_book(game, 2);
            assert_eq!(state_at(game, [8, 64, 8]).0, "false");
            let reader = &game.lan.as_ref().unwrap().hub.guests[1];
            assert_eq!(
                reader.inventory.iter().flatten().collect::<Vec<_>>(),
                [&book]
            );
            assert_eq!(*borrowers.lock().unwrap(), [124]);
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_library_can_refuse_lectern_slot_clicks() {
    use crate::game::native_entity_refs::tests::with_game;
    use horizon_protocol::packets::play::ContainerClick;
    use mod_api::{Flow, Hooks, ModEntry, PlayerTakeLecternBookPreEvent, ServerHost};

    struct Library;
    #[mod_api::__subscriptions]
    impl Hooks for Library {
        fn player_take_lectern_book_pre(
            &self,
            host: &mut dyn ServerHost,
            event: &mut PlayerTakeLecternBookPreEvent<'_>,
        ) -> Flow {
            if host.player(123) == Some(event.player) {
                return Flow::Cancel;
            }
            Flow::Continue
        }
    }

    let policy = ModEntry::new("library", Box::new(Library));
    mod_platform::testing::with_mods(vec![policy].into(), || {
        with_game(|game| {
            library(game);
            for conn in [1, 2] {
                let window = game.lan.as_ref().unwrap().play[&conn]
                    .lectern
                    .as_ref()
                    .unwrap()
                    .window;
                assert!(game.lan_lectern_click(
                    conn,
                    &ContainerClick {
                        container: window,
                        state: 0,
                        slot: 0,
                        button: 0,
                        input: 0,
                        changed: vec![],
                        carried: None,
                    }
                ));
                let book = ItemStack::new("minecraft:written_book", 1);
                let reader = game.lan.as_ref().unwrap().hub.guest(conn).unwrap();
                let on_lectern = game.lectern_menu((8, 64, 8)).unwrap();
                if conn == 1 {
                    assert_eq!(on_lectern.slot(0), Some(&book));
                    assert!(reader.carried.is_none());
                } else {
                    assert!(on_lectern.slot(0).is_none());
                    assert_eq!(reader.carried.as_ref(), Some(&book));
                }
            }
        });
    });
}

fn replace_book(host: &mut dyn mod_api::ServerHost, lectern: mod_api::BlockEntityRef) {
    let horizon_core::nbt::Tag::Compound(data) =
        horizon_core::nbt::parse_snbt(r#"{Book:{id:"minecraft:writable_book",count:1}}"#)
            .unwrap()
            .0
    else {
        unreachable!()
    };
    assert_eq!(lectern.replace_data(host, data), Ok(true));
}

fn replacement_stays_on_lectern(republish: mod_api::ModEntry) {
    use crate::game::native_entity_refs::tests::with_game;
    mod_platform::testing::with_mods(vec![republish].into(), || {
        with_game(|game| {
            library(game);
            take_book(game, 1);
            let menu = game.lectern_menu((8, 64, 8)).unwrap();
            assert_eq!(
                menu.slot(0).unwrap().item.as_ref(),
                "minecraft:writable_book"
            );
            assert!(
                game.lan.as_ref().unwrap().hub.guests[0]
                    .inventory
                    .iter()
                    .all(Option::is_none)
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_listener_replacing_the_book_does_not_hand_out_either_copy() {
    use mod_api::{Flow, Hooks, ModEntry, PlayerTakeLecternBookPreEvent, ServerHost};

    struct Republish;
    #[mod_api::__subscriptions]
    impl Hooks for Republish {
        fn player_take_lectern_book_pre(
            &self,
            host: &mut dyn ServerHost,
            event: &mut PlayerTakeLecternBookPreEvent<'_>,
        ) -> Flow {
            replace_book(host, event.lectern);
            Flow::Continue
        }
    }
    replacement_stays_on_lectern(ModEntry::new("republish", Box::new(Republish)));
}

#[test]
#[ignore = "daily"]
fn a_replacement_during_guest_turn_restoration_stays_on_the_lectern() {
    use mod_api::{
        Flow, FoodLevelChangedEvent, Hooks, ModEntry, PlayerTakeLecternBookPreEvent, ServerHost,
    };

    struct Republish;
    #[mod_api::__subscriptions]
    impl Hooks for Republish {
        fn player_take_lectern_book_pre(
            &self,
            host: &mut dyn ServerHost,
            event: &mut PlayerTakeLecternBookPreEvent<'_>,
        ) -> Flow {
            assert!(event.player.set_food_level(host, 7));
            Flow::Continue
        }
        fn food_level_changed(
            &self,
            host: &mut dyn ServerHost,
            _event: &mut FoodLevelChangedEvent<'_>,
        ) -> Flow {
            let level = host.level("minecraft:overworld").unwrap();
            let lectern = host.block_entity(level, [8, 64, 8]).unwrap();
            replace_book(host, lectern);
            Flow::Continue
        }
    }
    replacement_stays_on_lectern(ModEntry::new("republish", Box::new(Republish)));
}
