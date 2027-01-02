use super::super::api_values::TryIntoApi;
use super::super::native_entity_refs::tests::with_game;
use super::super::native_item_places::tests::{guest, open_to_lan};
use super::*;
use horizon_client::lan::{Out, PlayerSender};
use horizon_protocol::{
    buf::Reader,
    packets::play::{self, Clientbound as C, Serverbound as S},
};
use mod_api::{HostTransaction, ItemPlace, ItemResource, ServerHost};
use std::sync::{Arc, mpsc};

/// Guest 1 (UUID 123) on a world open to LAN, and what their client is sent.
fn watched_guest(game: &mut Game<'_>) -> mpsc::Receiver<Out> {
    open_to_lan(game);
    let (tx, rx) = mpsc::channel();
    let mut player = guest(1);
    player.sender = PlayerSender::new(tx, Arc::default());
    game.lan.as_mut().unwrap().hub.guests.push(player);
    rx
}

/// The packets sent since the last call.
fn sent(rx: &mpsc::Receiver<Out>) -> Vec<C> {
    rx.try_iter()
        .flat_map(|out| match out {
            Out::Packet(body) => vec![body],
            Out::Packets(bodies) => bodies,
            _ => Vec::new(),
        })
        .map(|body| {
            let mut reader = Reader::new(&body);
            let id = reader.varint().unwrap();
            C::decode(id, reader.rest()).unwrap()
        })
        .collect()
}

fn open(game: &mut Game<'_>, rows: u8, title: &str, replace: MenuReplace) -> i32 {
    let host: &mut dyn ServerHost = game;
    host.open_menu(
        123,
        rows,
        mod_api::Text::literal(title),
        Vec::new(),
        replace,
    )
    .unwrap()
    .unwrap()
}

#[test]
#[ignore = "daily"]
fn container_hooks_follow_actual_open_boundaries_without_a_tick() {
    use mod_api::{Hooks, ModEntry, Mods, PlayerContainerCloseEvent, PlayerContainerOpenEvent};
    use std::sync::Mutex;
    if super::super::native_entity_refs::tests::run_fresh_cases(
        "game::native_menus::tests::container_hooks_follow_actual_open_boundaries_without_a_tick",
        "HORIZON_CONTAINER_BOUNDARY_CASE",
        &["same_tick", "replace", "mount", "guest"],
    ) {
        return;
    }
    struct Watch {
        events: Arc<Mutex<Vec<(bool, String)>>>,
        packets: Arc<Mutex<Option<mpsc::Receiver<Out>>>>,
    }
    #[mod_api::__subscriptions]
    impl Hooks for Watch {
        fn player_container_open(
            &self,
            _host: &mut dyn ServerHost,
            event: &mut PlayerContainerOpenEvent<'_>,
        ) {
            // Both packets must precede the callback, not just the open's return.
            let packets = self.packets.lock().unwrap();
            let packets = sent(packets.as_ref().unwrap());
            let open = packets
                .iter()
                .find_map(|packet| match packet {
                    C::OpenScreen(p) => Some(p.container),
                    C::MountScreenOpen(p) => Some(p.container),
                    _ => None,
                })
                .unwrap();
            assert!(packets.iter().any(|packet| {
                matches!(packet, C::ContainerSetContent(p) if p.container == open)
            }));
            self.events
                .lock()
                .unwrap()
                .push((true, event.menu.to_string()));
        }
        fn player_container_close(
            &self,
            _host: &mut dyn ServerHost,
            event: &mut PlayerContainerCloseEvent<'_>,
        ) {
            self.events
                .lock()
                .unwrap()
                .push((false, event.menu.to_string()));
        }
    }
    let events = Arc::new(Mutex::new(Vec::new()));
    let packets = Arc::new(Mutex::new(None));
    let mods: Mods = vec![ModEntry::new(
        "watch",
        Box::new(Watch {
            events: events.clone(),
            packets: packets.clone(),
        }),
    )]
    .into();
    mod_platform::__private::install(mods.clone());
    crate::game::api_values::install_parts(&mods).unwrap();
    with_game(|game| {
        *packets.lock().unwrap() = Some(watched_guest(game));
        let case = std::env::var("HORIZON_CONTAINER_BOUNDARY_CASE").unwrap();
        // Own inventory and unsuccessful construction have no open boundary.
        game.lan_guest_packet(1, S::ContainerClose(play::ContainerClose { container: 0 }));
        game.lan_open_mount(1, u32::MAX);
        assert!(!game.lan_open_container(1, (0, 64, 0)));
        assert!(events.lock().unwrap().is_empty());
        if case == "mount" {
            game.mobs.push(horizon_client::mobs::Mob::new(
                31,
                game.res.mob_types().get("minecraft:horse").unwrap().clone(),
                horizon_core::geometry::Vec3::new(0.0, 0.0, 0.0),
                0.0,
            ));
            game.lan_open_mount(1, 31);
            assert_eq!(
                open_menu_of(game.lan.as_ref().unwrap(), 1),
                Some((1, "horizon:mount_inventory", None))
            );
            game.lan_guest_packet(1, S::ContainerClose(play::ContainerClose { container: 1 }));
            assert_eq!(
                *events.lock().unwrap(),
                vec![
                    (true, "horizon:mount_inventory".into()),
                    (false, "horizon:mount_inventory".into()),
                ]
            );
            return;
        }
        let first = if case == "guest" {
            let mut window = None;
            game.as_guest(1, |game| {
                window = Some(open(game, 1, "first", MenuReplace::CloseFirst));
            });
            window.unwrap()
        } else {
            open(game, 1, "first", MenuReplace::CloseFirst)
        };
        assert_eq!(first, 1);
        assert_eq!(
            open_menu_of(game.lan.as_ref().unwrap(), 1),
            Some((1, "minecraft:generic_9x1", None))
        );
        assert_eq!(
            *events.lock().unwrap(),
            vec![(true, "minecraft:generic_9x1".into())]
        );
        if case == "replace" {
            assert_eq!(open(game, 2, "second", MenuReplace::InPlace), 2);
            // A stale close must not notify the replacement.
            game.lan_guest_packet(1, S::ContainerClose(play::ContainerClose { container: 1 }));
            assert_eq!(
                *events.lock().unwrap(),
                vec![
                    (true, "minecraft:generic_9x1".into()),
                    (false, "minecraft:generic_9x1".into()),
                    (true, "minecraft:generic_9x2".into()),
                ]
            );
            game.close_menu(123);
            assert_eq!(
                *events.lock().unwrap(),
                vec![
                    (true, "minecraft:generic_9x1".into()),
                    (false, "minecraft:generic_9x1".into()),
                    (true, "minecraft:generic_9x2".into()),
                    (false, "minecraft:generic_9x2".into()),
                ]
            );
        } else {
            game.lan_guest_packet(
                1,
                S::ContainerClose(play::ContainerClose { container: first }),
            );
            assert_eq!(
                *events.lock().unwrap(),
                vec![
                    (true, "minecraft:generic_9x1".into()),
                    (false, "minecraft:generic_9x1".into()),
                ]
            );
        }
    });
}

#[test]
#[ignore = "daily"]
fn a_slot_written_outside_a_click_is_one_set_slot_at_the_next_sync() {
    with_game(|game| {
        let rx = watched_guest(game);
        let window = open(game, 1, "shop", MenuReplace::CloseFirst);
        assert_eq!(window, 1);
        let host: &mut dyn ServerHost = game;
        assert_eq!(host.menu(123, 2), None, "another window");
        assert_eq!(host.menu(124, 1), None, "another player");
        let menu = host.menu(123, 1).unwrap();
        assert_eq!(menu.container_id(host), Some(1));
        sent(&rx);

        let diamond = ItemStack::new("minecraft:diamond", 1)
            .try_into_api()
            .unwrap();
        let slot = ItemPlace::MenuSlot { menu, slot: 4 };
        let written = host.transaction(|host, tx| {
            Ok::<_, ()>(slot.insert(host, tx, &ItemResource::of(&diamond), 3))
        });
        assert_eq!(written, Ok(3));
        assert!(sent(&rx).is_empty(), "nothing before the tick's sync");

        game.lan.as_mut().unwrap().hub.sync_containers(&game.world);
        let packets = sent(&rx);
        assert_eq!(packets.len(), 1, "{packets:?}");
        let C::ContainerSetSlot(set) = &packets[0] else {
            panic!("{packets:?}");
        };
        // The open's content took state 1; this is the next.
        assert_eq!((set.container, set.state, set.slot), (1, 2, 4));
        assert_eq!(set.item.as_ref().map(|item| item.count), Some(3));
        game.lan.as_mut().unwrap().hub.sync_containers(&game.world);
        assert!(sent(&rx).is_empty(), "sent once");

        // Closed, the menu answers nothing.
        game.close_menu(123);
        let host: &mut dyn ServerHost = game;
        assert_eq!(host.menu(123, 1), None);
    });
}

/// `menu_set_items` sends the whole contents of the open menu in one packet for its window,
/// padded to its slots and cut at them, and the screen, the title and the cursor stay.
#[test]
#[ignore = "daily"]
fn a_menus_items_are_replaced_in_one_packet_without_reopening() {
    with_game(|game| {
        let rx = watched_guest(game);
        let api = |stack: &ItemStack| stack.clone().try_into_api().unwrap();
        let hundred = ItemStack::new("minecraft:stone", 100);
        let host: &mut dyn ServerHost = game;
        let window = host
            .open_menu(
                123,
                1,
                mod_api::Text::literal("shop"),
                vec![Some(api(&hundred))],
                MenuReplace::CloseFirst,
            )
            .unwrap()
            .unwrap();
        let packets = sent(&rx);
        let opened = packets
            .iter()
            .find_map(|packet| match packet {
                C::ContainerSetContent(content) => Some(content),
                _ => None,
            })
            .unwrap_or_else(|| panic!("{packets:?}"));
        assert_eq!(opened.items[0].as_ref().map(|item| item.count), Some(100));
        let stone = ItemStack::new("minecraft:stone", 3);
        let cursor = ItemStack::new("minecraft:dirt", 2);
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .guests
            .update(0, |g| g.carried = Some(cursor.clone()));
        sent(&rx);
        let host: &mut dyn ServerHost = game;
        // Two stacks, then enough empty slots to be cut at the menu's nine.
        let mut items = vec![None, Some(api(&stone))];
        items.resize(12, None);
        items[11] = Some(api(&stone));
        assert_eq!(host.menu_set_items(123, window, items), Ok(()));
        let guest = &game.lan.as_ref().unwrap().hub.guests[0];
        assert_eq!(guest.native_menu.len(), 9, "cut at the menu's slots");
        assert_eq!(guest.native_menu[1], Some(stone.clone()));
        assert_eq!(
            guest.native_menu[8], None,
            "the tenth to twelfth are dropped"
        );
        assert_eq!(guest.carried, Some(cursor), "the cursor stays");
        let packets = sent(&rx);
        assert_eq!(packets.len(), 1, "one packet: {packets:?}");
        let C::ContainerSetContent(content) = &packets[0] else {
            panic!("{packets:?}");
        };
        assert_eq!(content.container, window);
        assert_eq!(content.items.len(), 9 + 36, "the menu, then the inventory");
        assert_eq!(content.items[1].as_ref().map(|item| item.count), Some(3));
        assert!(
            content.items[0].is_none(),
            "padded and empty slots are empty"
        );
        assert!(content.carried.is_some(), "the cursor is sent with it");
        let host: &mut dyn ServerHost = game;
        assert!(host.menu(123, window).is_some(), "still the open menu");
    });
}

/// A count above the item's limit is only shown: the client gets the number, and take-all,
/// shift-click and a mod's own transaction get no more than the real stack.
#[test]
#[ignore = "daily"]
fn a_shown_menu_count_is_never_a_stack_count() {
    with_game(|game| {
        let rx = watched_guest(game);
        let stone = ItemStack::new("minecraft:stone", 9999)
            .try_into_api()
            .unwrap();
        let host: &mut dyn ServerHost = game;
        let window = host
            .open_menu(
                123,
                1,
                mod_api::Text::literal("shop"),
                vec![Some(stone.clone())],
                MenuReplace::CloseFirst,
            )
            .unwrap()
            .unwrap();
        let count_sent = |packets: &[C]| {
            packets.iter().find_map(|packet| match packet {
                C::ContainerSetContent(content) => {
                    Some(content.items[0].as_ref().map(|item| item.count))
                }
                _ => None,
            })
        };
        assert_eq!(count_sent(&sent(&rx)), Some(Some(9999)));
        // PICKUP, then QUICK_MOVE: the click is the mod's to answer, and the menu goes back.
        for input in [0, 1] {
            game.lan_guest_packet(
                1,
                S::ContainerClick(play::ContainerClick {
                    container: window,
                    state: 1,
                    slot: 0,
                    button: 0,
                    input,
                    changed: Vec::new(),
                    carried: None,
                }),
            );
            assert_eq!(count_sent(&sent(&rx)), Some(Some(9999)));
        }
        let guest = &game.lan.as_ref().unwrap().hub.guests[0];
        assert_eq!(guest.carried, None);
        assert!(guest.inventory.iter().all(Option::is_none));
        assert_eq!(guest.native_menu[0].as_ref().map(|s| s.count), Some(64));
        let resource = mod_api::ItemResource::of(&stone);
        let host: &mut dyn ServerHost = game;
        let menu = host.menu(123, window).unwrap();
        let slot = ItemPlace::MenuSlot { menu, slot: 0 };
        let taken =
            host.transaction(|host, tx| Ok::<_, ()>(slot.extract(host, tx, &resource, 9999)));
        assert_eq!(taken, Ok(64));
        game.lan.as_mut().unwrap().hub.sync_containers(&game.world);
        let cleared = sent(&rx);
        assert!(
            cleared.iter().any(|packet| matches!(
                packet,
                C::ContainerSetSlot(set) if set.slot == 0 && set.item.is_none()
            )),
            "{cleared:?}"
        );
    });
}

/// Each refusal has its own name and sends and changes nothing: another window or none
/// open, no such player, a stack the game refuses, and a client.
#[test]
#[ignore = "daily"]
fn each_menu_items_refusal_has_its_own_name_and_sends_nothing() {
    use mod_api::{MenuItemsRefusal, StackWriteError};
    with_game(|game| {
        let rx = watched_guest(game);
        let api = |stack: ItemStack| stack.try_into_api().unwrap();
        let one = vec![Some(api(ItemStack::new("minecraft:stone", 1)))];
        let host: &mut dyn ServerHost = game;
        assert_eq!(
            host.menu_set_items(123, 1, one.clone()),
            Err(MenuItemsRefusal::NotOpen),
            "no menu open"
        );
        let window = open(game, 1, "shop", MenuReplace::CloseFirst);
        sent(&rx);
        let before = game.lan.as_ref().unwrap().hub.guests[0].native_menu.clone();
        let host: &mut dyn ServerHost = game;
        assert_eq!(
            host.menu_set_items(123, window + 1, one.clone()),
            Err(MenuItemsRefusal::NotOpen),
            "another window"
        );
        assert_eq!(
            host.menu_set_items(999, window, one.clone()),
            Err(MenuItemsRefusal::NoPlayer)
        );
        let mut too_many = api(ItemStack::new("minecraft:stone", 1));
        too_many.set_count(10000).unwrap();
        assert_eq!(
            host.menu_set_items(123, window, vec![Some(too_many)]),
            Err(MenuItemsRefusal::Stack(StackWriteError::CountExceeded {
                maximum: 9999
            }))
        );
        let mut malformed = api(ItemStack::new("minecraft:stone", 100));
        malformed
            .set_components(
                [(
                    horizon_core::nbt::JavaString::from("minecraft:max_stack_size"),
                    horizon_core::nbt::Tag::Int(-1),
                )]
                .into(),
            )
            .unwrap();
        assert_eq!(
            host.menu_set_items(123, window, vec![Some(malformed)]),
            Err(MenuItemsRefusal::Stack(StackWriteError::InvalidMaximum))
        );
        assert!(sent(&rx).is_empty(), "nothing was sent");
        assert_eq!(
            game.lan.as_ref().unwrap().hub.guests[0].native_menu,
            before,
            "nothing was changed"
        );
        let mut most = api(ItemStack::new("minecraft:stone", 1));
        most.set_count(9999).unwrap();
        {
            let host: &mut dyn ServerHost = game;
            assert_eq!(host.menu_set_items(123, window, vec![Some(most)]), Ok(()));
        }
        let packets = sent(&rx);
        let C::ContainerSetContent(content) = &packets[0] else {
            panic!("{packets:?}");
        };
        assert_eq!(content.items[0].as_ref().map(|item| item.count), Some(9999));
        game.options.execution_role = crate::game::execution_role::ExecutionRole::Client;
        let (client, _server) = horizon_protocol::connection::Pipe::pair();
        game.connect_local(client, "MenuItemsRefusalTest").unwrap();
        let host: &mut dyn ServerHost = game;
        assert_eq!(
            host.menu_set_items(123, window, one),
            Err(MenuItemsRefusal::Client)
        );
    });
}

#[test]
#[ignore = "daily"]
fn a_menu_opened_in_place_sends_no_close_returns_the_cursor_and_ignores_the_old_window() {
    with_game(|game| {
        let rx = watched_guest(game);
        let closes = |packets: &[C]| -> Vec<i32> {
            packets
                .iter()
                .filter_map(|p| match p {
                    C::ContainerClose(close) => Some(close.container),
                    _ => None,
                })
                .collect()
        };
        let opens = |packets: &[C]| -> Vec<(i32, horizon_core::nbt::Tag)> {
            packets
                .iter()
                .filter_map(|p| match p {
                    C::OpenScreen(open) => Some((open.container, open.title.clone())),
                    _ => None,
                })
                .collect()
        };
        // From the inventory nothing is open, so nothing closes.
        assert_eq!(open(game, 1, "one", MenuReplace::CloseFirst), 1);
        let packets = sent(&rx);
        assert_eq!(closes(&packets), Vec::<i32>::new());
        assert_eq!(opens(&packets).len(), 1);

        let stone = ItemStack::new("minecraft:stone", 4);
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .guests
            .update(0, |g| g.carried = Some(stone.clone()));
        game.lan.as_mut().unwrap().hub.native_menu_events.clear();
        assert_eq!(open(game, 2, "two", MenuReplace::InPlace), 2);
        let packets = sent(&rx);
        assert_eq!(
            closes(&packets),
            Vec::<i32>::new(),
            "no close: the mouse stays"
        );
        assert_eq!(
            opens(&packets),
            vec![(2, component_nbt(&Text::literal("two").component()))]
        );
        let g = &game.lan.as_ref().unwrap().hub.guests[0];
        assert_eq!(g.carried, None, "the cursor stack went back");
        assert_eq!(
            g.inventory.iter().flatten().cloned().collect::<Vec<_>>(),
            vec![stone]
        );
        assert_eq!(g.menu.as_ref().map(|m| (m.window, m.size)), Some((2, 18)));
        assert!(
            matches!(
                game.lan.as_ref().unwrap().hub.native_menu_events.as_slice(),
                [NativeMenuEvent::Closed {
                    uuid: 123,
                    window: 1,
                    ..
                }]
            ),
            "the old menu closed on the server"
        );

        // The old window's click and close land on nothing.
        game.lan.as_mut().unwrap().hub.native_menu_events.clear();
        game.lan_guest_packet(
            1,
            S::ContainerClick(play::ContainerClick {
                container: 1,
                state: 1,
                slot: 0,
                button: 0,
                input: 0,
                changed: Vec::new(),
                carried: None,
            }),
        );
        game.lan_guest_packet(1, S::ContainerClose(play::ContainerClose { container: 1 }));
        assert_eq!(
            game.lan.as_ref().unwrap().hub.native_menu_events,
            Vec::new()
        );
        let host: &mut dyn ServerHost = game;
        assert_eq!(host.menu(123, 1), None);
        assert!(host.menu(123, 2).is_some(), "the new menu stays open");

        // The default sends the close first.
        sent(&rx);
        assert_eq!(open(game, 3, "three", MenuReplace::CloseFirst), 3);
        let packets = sent(&rx);
        assert_eq!(closes(&packets), vec![2]);
        assert_eq!(opens(&packets).len(), 1);
        let close_at = packets
            .iter()
            .position(|p| matches!(p, C::ContainerClose(_)))
            .unwrap();
        let open_at = packets
            .iter()
            .position(|p| matches!(p, C::OpenScreen(_)))
            .unwrap();
        assert!(close_at < open_at);
    });
}

/// The content mod menu type the mod-menu tests open: a prepared registry slot
/// (`minecraft:generic_9x1`) for a synthetic definition, in the fresh process each case
/// runs in, which keeps the one-shot menu table out of other fixtures.
const MOD_MENU: &str = "minecraft:generic_9x1";

fn register_mod_menu() {
    assert!(horizon_client::containers::register_mod_menu_types([(
        MOD_MENU.into(),
        9,
        0,
        Vec::new(),
        Vec::new(),
        None,
        None,
    )]));
}

/// [`watched_guest`] on a Horizon client that reads a menu opened with no block, and the
/// key of [`MOD_MENU`].
fn mod_menu_guest(game: &mut Game<'_>) -> (mpsc::Receiver<Out>, mod_api::MenuKey) {
    let rx = watched_guest(game);
    game.lan.as_mut().unwrap().hub.guests.update(0, |g| {
        g.brand = "horizon".into();
        g.sender.menu_extra_rev = 1;
    });
    let key = mod_api::__private::menu_keys()
        .into_iter()
        .find(|key| mod_api::__private::menu_key_id(*key).as_deref() == Some(MOD_MENU))
        .unwrap();
    (rx, key)
}

#[test]
#[ignore = "daily"]
fn portable_ender_chest_refusals_leave_the_previous_window_alone() {
    struct Veto;
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for Veto {
        fn container_opened(
            &self,
            _: &mut dyn ServerHost,
            _: &mut mod_api::ContainerOpenedEvent<'_>,
        ) -> mod_api::Flow {
            mod_api::Flow::Cancel
        }
    }
    with_game(|game| {
        let rx = watched_guest(game);
        game.lan.as_mut().unwrap().hub.guests.push(guest(2));
        let player = game.player(123).unwrap();
        let other = game.player(124).unwrap();
        let old = open(game, 1, "old", MenuReplace::CloseFirst);
        sent(&rx);
        game.as_guest(1, |game| {
            game.as_guest(2, |game| assert!(!player.open_ender_chest(game)))
                .unwrap();
        })
        .unwrap();
        let stale = mod_api::__private::game::player_ref(other.entity(), player.uuid());
        assert!(!stale.open_ender_chest(game));
        mod_platform::testing::with_mods(
            vec![mod_api::ModEntry::new("veto", Box::new(Veto))].into(),
            || assert!(!player.open_ender_chest(game)),
        );
        assert_eq!(game.guest_open_windows(1), [old]);
        assert!(!game.guest_window_open(2));
        assert!(
            !sent(&rx)
                .iter()
                .any(|p| matches!(p, C::ContainerClose(_) | C::OpenScreen(_)))
        );
    });
}

#[test]
#[ignore = "daily"]
fn portable_ender_chest_checks_health_before_and_after_the_open_hook() {
    struct DrainOnOpen(mod_api::LivingRef);
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for DrainOnOpen {
        fn container_opened(
            &self,
            host: &mut dyn ServerHost,
            _: &mut mod_api::ContainerOpenedEvent<'_>,
        ) -> mod_api::Flow {
            assert!(self.0.set_health(host, 0.0));
            mod_api::Flow::Continue
        }
    }
    struct DrainOnClose(mod_api::LivingRef);
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for DrainOnClose {
        fn player_container_close(
            &self,
            host: &mut dyn ServerHost,
            _: &mut mod_api::PlayerContainerCloseEvent<'_>,
        ) {
            assert!(self.0.set_health(host, 0.0));
        }
    }
    with_game(|game| {
        let rx = watched_guest(game);
        let player = game.player(123).unwrap();
        let living = game.living(player.entity()).unwrap();
        let old = open(game, 1, "old", MenuReplace::CloseFirst);
        sent(&rx);

        let drain = mod_api::ModEntry::new("drain", Box::new(DrainOnOpen(living)));
        mod_platform::testing::with_mods(vec![drain].into(), || {
            assert!(!player.open_ender_chest(game));
        });
        assert_eq!(living.health(game), Some(0.0));
        assert!(!game.lan.as_ref().unwrap().hub.guest(1).unwrap().dead);
        assert!(!player.open_ender_chest(game));

        // Revival is visible before the guest record catches up. The rest of
        // the item use can still take that health away before the turn ends.
        game.as_guest(1, |game| {
            assert!(living.set_health(game, 1.0));
            assert!(player.open_ender_chest(game));
            assert!(living.set_health(game, 0.0));
        })
        .unwrap();
        assert_eq!(game.guest_open_windows(1), [old]);
        assert!(
            !sent(&rx)
                .iter()
                .any(|p| matches!(p, C::ContainerClose(_) | C::OpenScreen(_)))
        );

        game.as_guest(1, |game| {
            assert!(living.set_health(game, 1.0));
            assert!(player.open_ender_chest(game));
        })
        .unwrap();
        assert!(sent(&rx).iter().any(|p| matches!(p, C::OpenScreen(_))));

        let drain = mod_api::ModEntry::new("drain", Box::new(DrainOnClose(living)));
        mod_platform::testing::with_mods(vec![drain].into(), || {
            game.as_guest(1, |game| assert!(player.open_ender_chest(game)))
                .unwrap();
        });
        assert_eq!(living.health(game), Some(0.0));
        assert!(!game.guest_window_open(1));
        assert!(!sent(&rx).iter().any(|p| matches!(p, C::OpenScreen(_))));
    });
}

#[test]
#[ignore = "daily"]
fn portable_ender_chest_uses_the_item_users_live_slots() {
    use mod_api::{HostSide, InteractionResult, ItemPart, Registrar, RegistrationContext};

    if super::super::native_entity_refs::tests::run_fresh_cases(
        "game::native_menus::tests::portable_ender_chest_uses_the_item_users_live_slots",
        "HORIZON_PORTABLE_ENDER_CHILD",
        &["use"],
    ) {
        return;
    }
    struct Portable;
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for Portable {
        fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
            let key = r.item_key("minecraft:stick");
            r.item_part(key, Portable);
        }
    }
    #[mod_api::horizon_part]
    impl ItemPart for Portable {
        fn use_item(
            &self,
            host: HostSide<'_>,
            event: &mut mod_api::UseItemEvent<'_>,
        ) -> Option<InteractionResult> {
            let HostSide::Server(host) = host else {
                return Some(InteractionResult::Consume);
            };
            let player = host.player(event.player)?;
            assert!(player.open_ender_chest(host));
            // The use still has a result to put in the inventory after asking to open.
            let stone = host
                .item_from_snbt(r#"{id:"minecraft:stone",count:5}"#)
                .unwrap();
            player.set_inventory_slot(host, 9, Some(stone)).unwrap();
            Some(InteractionResult::SuccessServer)
        }
    }
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new("portable", Box::new(Portable))].into();
    mod_platform::__private::install(mods.clone());
    crate::game::api_values::install_parts(&mods).unwrap();
    with_game(|game| {
        let rx = watched_guest(game);
        let player = game.player(123).unwrap();
        let stick = ItemStack::new("minecraft:stick", 1);
        let apples = ItemStack::new("minecraft:apple", 2);
        let diamonds = ItemStack::new("minecraft:diamond", 7);
        game.lan.as_mut().unwrap().hub.guests.update(0, |g| {
            g.selected = 3;
            g.inventory[3] = Some(stick.clone());
            g.ender_items[26] = Some(diamonds.clone());
            g.carried = Some(apples.clone());
        });
        game.lan_guest_packet(
            1,
            S::UseItem(play::UseItem {
                hand: 0,
                sequence: 1,
                yaw: 0.0,
                pitch: -90.0,
            }),
        );
        let host = game.lan.as_ref().unwrap();
        let menu = host.hub.guest(1).unwrap().menu.as_ref().unwrap();
        let window = menu.window;
        assert_eq!(
            open_menu_of(host, 1),
            Some((window, "minecraft:generic_9x3", None))
        );
        let packets = sent(&rx);
        let first = packets
            .iter()
            .find_map(|p| match p {
                C::ContainerSetContent(p) if p.container == window => Some(p),
                _ => None,
            })
            .unwrap();
        assert_eq!(first.items.len(), 63);
        assert_eq!(first.items[26].as_ref().map(|s| s.count), Some(7));
        assert_eq!(first.items[27].as_ref().map(|s| s.count), Some(5));
        assert_eq!(first.items[54 + 3].as_ref().map(|s| s.count), Some(1));
        assert_eq!(first.carried.as_ref().map(|s| s.count), Some(2));

        game.lan_guest_packet(
            1,
            S::ContainerClick(play::ContainerClick {
                container: window,
                state: first.state,
                slot: 26,
                button: 0,
                input: 0,
                changed: Vec::new(),
                carried: None,
            }),
        );
        let guest = game.lan.as_ref().unwrap().hub.guest(1).unwrap();
        assert_eq!(guest.ender_items[26], Some(apples));
        assert_eq!(guest.carried, Some(diamonds.clone()));
        assert_eq!(guest.inventory[3], Some(stick));
        assert!(player.open_ender_chest(game));
        let guest = game.lan.as_ref().unwrap().hub.guest(1).unwrap();
        let next = guest.menu.as_ref().unwrap().window;
        assert_ne!(next, window);
        assert!(guest.carried.is_none());
        assert!(guest.inventory.iter().flatten().any(|s| *s == diamonds));
        assert!(
            sent(&rx)
                .iter()
                .any(|p| matches!(p, C::ContainerClose(c) if c.container == window))
        );
        game.lan_guest_packet(
            1,
            S::ContainerClose(play::ContainerClose { container: next }),
        );
        assert!(!game.guest_window_open(1));
    });
}

#[test]
#[ignore = "daily"]
fn the_first_mod_menu_packet_uses_the_openers_turn() {
    if super::super::native_entity_refs::tests::run_fresh_cases(
        "game::native_menus::tests::the_first_mod_menu_packet_uses_the_openers_turn",
        "HORIZON_ITEM_OPEN_CHILD",
        &["mod", "chest"],
    ) {
        return;
    }
    register_mod_menu();
    with_game(|game| {
        let (rx, key) = mod_menu_guest(game);
        game.carried = Some(ItemStack::new("minecraft:coal", 12));
        let window = game
            .as_guest(1, |game| {
                game.inventory[9] = Some(ItemStack::new("minecraft:stone", 7));
                game.inventory[3] = Some(ItemStack::new("minecraft:shulker_box", 1));
                game.carried = Some(ItemStack::new("minecraft:apple", 2));
                if std::env::var("HORIZON_ITEM_OPEN_CHILD").unwrap() == "mod" {
                    let player = game.player(123).unwrap();
                    player
                        .open_mod_menu(
                            game,
                            key,
                            mod_api::Text::literal("pack"),
                            Vec::new(),
                            None,
                            MenuReplace::CloseFirst,
                        )
                        .unwrap()
                        .unwrap()
                } else {
                    open(game, 1, "pack", MenuReplace::CloseFirst)
                }
            })
            .unwrap();
        let packets = sent(&rx);
        let first = packets
            .iter()
            .find_map(|packet| match packet {
                C::ContainerSetContent(p) if p.container == window => Some(p),
                _ => None,
            })
            .unwrap();
        assert_eq!(first.items[9].as_ref().map(|s| s.count), Some(7));
        assert_eq!(first.items[9 + 27 + 3].as_ref().map(|s| s.count), Some(1));
        assert_eq!(first.carried.as_ref().map(|s| s.count), Some(2));
        assert_eq!(game.carried.as_ref().map(|s| s.count), Some(12));
    });
}

#[test]
#[ignore = "daily"]
fn a_mod_menu_opened_in_place_sends_no_close_and_still_closes_the_old_menu() {
    use mod_api::{PlayerContainerCloseEvent, PlayerContainerOpenEvent};
    use std::sync::Mutex;
    const CASE: &str = "HORIZON_MOD_MENU_REPLACE_CHILD";
    if super::super::native_entity_refs::tests::run_fresh_cases(
        "game::native_menus::tests::a_mod_menu_opened_in_place_sends_no_close_and_still_closes_the_old_menu",
        CASE,
        &["close_first", "in_place"],
    ) {
        return;
    }
    // What the mods heard, in order.
    static HEARD: Mutex<Vec<String>> = Mutex::new(Vec::new());
    struct Listen;
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for Listen {
        fn player_container_open(
            &self,
            _: &mut dyn ServerHost,
            event: &mut PlayerContainerOpenEvent<'_>,
        ) {
            HEARD.lock().unwrap().push(format!("open {}", event.menu));
        }
        fn player_container_close(
            &self,
            _: &mut dyn ServerHost,
            event: &mut PlayerContainerCloseEvent<'_>,
        ) {
            HEARD.lock().unwrap().push(format!("close {}", event.menu));
        }
    }
    let heard = || std::mem::take(&mut *HEARD.lock().unwrap());
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new("listen", Box::new(Listen))].into();
    mod_platform::__private::install(mods.clone());
    crate::game::api_values::install_parts(&mods).unwrap();
    let replace = match std::env::var(CASE).unwrap().as_str() {
        "close_first" => MenuReplace::CloseFirst,
        _ => MenuReplace::InPlace,
    };
    register_mod_menu();
    with_game(|game| {
        let (rx, key) = mod_menu_guest(game);
        // Where the game keeps what the mods last heard the player open.
        game.lan.as_mut().unwrap().play.entry(1).or_default();
        let player = game.player(123).unwrap();
        assert_eq!(open(game, 3, "old", MenuReplace::CloseFirst), 1);
        assert_eq!(heard(), ["open minecraft:generic_9x3"]);
        sent(&rx);
        let stone = ItemStack::new("minecraft:stone", 4);
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .guests
            .update(0, |g| g.carried = Some(stone.clone()));

        let window = game
            .player_open_mod_menu(player, key, Text::literal("new"), vec![7], None, replace)
            .unwrap()
            .unwrap();
        assert_eq!(window, 2);
        // The old menu's close, heard once, before anything of the new one.
        assert_eq!(
            heard(),
            [
                "close minecraft:generic_9x3".to_owned(),
                format!("open {MOD_MENU}")
            ]
        );
        let packets: Vec<String> = sent(&rx)
            .iter()
            .map(|p| match p {
                C::ContainerClose(close) => format!("close {}", close.container),
                C::CustomPayload(payload) => format!("payload {}", payload.channel),
                C::OpenScreen(open) => format!("open {}", open.container),
                C::ContainerSetContent(content) => format!(
                    "content {} state {} slots {}",
                    content.container,
                    content.state,
                    content.items.len()
                ),
                other => format!("{other:?}"),
            })
            .collect();
        // The client's close of the old window for `CloseFirst` only (queued before the
        // removal, as `closeContainer` does), the inventory with the cursor stack back in
        // it, then the new menu's extra data, screen and contents.
        let mut expected = vec![
            "content 0 state 1 slots 46",
            "payload horizon:menu_extra",
            "open 2",
            "content 2 state 1 slots 45",
        ];
        if replace == MenuReplace::CloseFirst {
            expected.insert(0, "close 1");
        }
        assert_eq!(packets, expected);
        let g = &game.lan.as_ref().unwrap().hub.guests[0];
        assert_eq!(g.carried, None, "the cursor stack went back");
        assert_eq!(
            g.inventory.iter().flatten().cloned().collect::<Vec<_>>(),
            vec![stone]
        );
        assert_eq!(g.menu.as_ref().map(|m| (m.window, m.size)), Some((2, 9)));
        assert!(
            matches!(
                game.lan.as_ref().unwrap().hub.native_menu_events.as_slice(),
                [NativeMenuEvent::Closed {
                    uuid: 123,
                    window: 1,
                    ..
                }]
            ),
            "the old menu closed on the server"
        );

        // Both notifications were delivered inline, without a second close.
        assert!(heard().is_empty());
    });
}

#[test]
#[ignore = "daily"]
fn mod_menu_backend_payload_and_refusals() {
    if super::super::native_entity_refs::tests::run_fresh_cases(
        "game::native_menus::tests::mod_menu_backend_payload_and_refusals",
        "HORIZON_MOD_MENU_BACKEND_CHILD",
        &["backend"],
    ) {
        return;
    }
    register_mod_menu();
    with_game(|game| {
        let (rx, key) = mod_menu_guest(game);
        let player = game.player(123).unwrap();
        let old = open(game, 1, "old", MenuReplace::CloseFirst);
        sent(&rx);
        let bytes = vec![0, 255, 17];
        let window = game
            .player_open_mod_menu(
                player,
                key,
                Text::literal("new"),
                bytes.clone(),
                None,
                MenuReplace::CloseFirst,
            )
            .unwrap()
            .unwrap();
        assert_eq!(window, old + 1);
        let packets = sent(&rx);
        let payload_at = packets
            .iter()
            .position(|p| {
                matches!(p,
                    C::CustomPayload(p) if p.channel == horizon_protocol::menu_extra::CHANNEL
                )
            })
            .unwrap();
        let open_at = packets
            .iter()
            .position(|p| {
                matches!(p,
                    C::OpenScreen(p) if p.container == window
                )
            })
            .unwrap();
        assert!(payload_at < open_at, "extra data must precede its window");
        let C::CustomPayload(payload) = &packets[payload_at] else {
            unreachable!()
        };
        assert_eq!(
            horizon_protocol::menu_extra::decode(&payload.data).unwrap(),
            horizon_protocol::menu_extra::Message {
                window,
                pos: None,
                data: bytes
            }
        );
        assert_eq!(
            game.lan.as_ref().unwrap().hub.guests[0]
                .menu
                .as_ref()
                .map(|m| (m.window, m.pos)),
            Some((window, None))
        );

        for (revision, extra, expected) in [
            (1, vec![0; 33 * 1024], mod_api::OpenMenuError::TooLarge),
            (0, vec![1], mod_api::OpenMenuError::PlayerUnavailable),
        ] {
            game.lan.as_mut().unwrap().hub.guests.update(0, |g| {
                g.sender.menu_extra_rev = revision;
            });
            game.lan.as_mut().unwrap().hub.native_menu_events.clear();
            assert_eq!(
                game.player_open_mod_menu(
                    player,
                    key,
                    Text::literal("refused"),
                    extra,
                    None,
                    MenuReplace::InPlace,
                ),
                Err(expected)
            );
            assert_eq!(
                game.lan.as_ref().unwrap().hub.guests[0]
                    .menu
                    .as_ref()
                    .map(|m| m.window),
                Some(window),
                "refusal preserves the current menu"
            );
            assert!(game.lan.as_ref().unwrap().hub.native_menu_events.is_empty());
            assert!(sent(&rx).is_empty(), "refusal sends neither close nor open");
        }
    });
}

#[test]
fn menu_clicks_map_to_the_inventory_below() {
    // A 6-row chest: 54 slots, then the inventory's 27, then the hotbar.
    assert_eq!(native_menu_inventory_slot(54, 3), None);
    assert_eq!(native_menu_inventory_slot(54, 54), Some(9));
    assert_eq!(native_menu_inventory_slot(54, 80), Some(35));
    assert_eq!(native_menu_inventory_slot(54, 81), Some(0));
    assert_eq!(native_menu_inventory_slot(54, 89), Some(8));
    assert_eq!(native_menu_inventory_slot(54, 90), None);
    assert_eq!(native_menu_inventory_slot(54, -999), None);
    assert_eq!(native_menu_inventory_slot(9, 9), Some(9));
}

/// A block's menu opened in the guest's own turn (a mod opening it from their click) shows
/// their inventory from its first packet on.
#[test]
#[ignore = "daily"]
fn a_block_menu_opened_in_the_guests_turn_shows_their_own_items() {
    use crate::game::lan_actions::MenuOpen;
    with_game(|game| {
        let rx = watched_guest(game);
        let conn = game.lan.as_ref().unwrap().hub.guests[0].conn;
        let barrel = game.pack.assets.registry.default_state("minecraft:barrel");
        let mut chunk = horizon_client::chunk::Chunk::empty(0, 0);
        chunk.set(1, 64, 1, barrel.unwrap().0);
        game.world.chunks.insert((0, 0), std::sync::Arc::new(chunk));
        let items = horizon_client::containers::BlockEntity::Chest(vec![None; 27]);
        game.world.block_entities.insert((1, 64, 1), items);
        game.inventory[5] = Some(ItemStack::new("minecraft:dirt", 4));
        game.lan.as_mut().unwrap().hub.guests.update(0, |guest| {
            guest.inventory[5] = Some(ItemStack::new("minecraft:stone", 9));
        });
        sent(&rx);
        let opened = game.as_guest(conn, |game| {
            game.open_block_menu(conn, (1, 64, 1)) == MenuOpen::Opened
        });
        assert_eq!(opened, Some(true));
        let packets = sent(&rx);
        let content = packets
            .iter()
            .find_map(|packet| match packet {
                C::ContainerSetContent(content) if content.container != 0 => Some(content),
                _ => None,
            })
            .unwrap_or_else(|| panic!("{packets:?}"));
        // The barrel's 27, the inventory's 27, then the hotbar.
        let shown = content.items[27 + 27 + 5].as_ref().map(|item| item.count);
        assert_eq!(shown, Some(9), "their own stone, not the host's dirt");
        assert_eq!(
            game.inventory[5].as_ref().map(|stack| stack.count),
            Some(4),
            "the host has theirs back"
        );
    });
}

/// `handleContainerClick` runs before the `handleContainerClose` behind it: a click whose menu
/// the player closes in the same tick still reaches the mod with the menu open.
#[test]
#[ignore = "daily"]
fn a_click_before_a_close_in_one_tick_finds_its_menu_open() {
    use horizon_protocol::packets::play::{self, Serverbound as S};
    use mod_api::{Hooks, MenuClickedEvent, MenuClosedEvent, ModEntry};
    use std::sync::Mutex;

    struct Watch(Arc<Mutex<Vec<&'static str>>>);
    #[mod_api::__subscriptions]
    impl Hooks for Watch {
        fn menu_clicked(&self, host: &mut dyn ServerHost, event: &mut MenuClickedEvent) {
            let open = host.menu(event.uuid, event.window).is_some();
            let heard = if open { "click" } else { "click on nothing" };
            self.0.lock().unwrap().push(heard);
        }
        fn menu_closed(&self, _: &mut dyn ServerHost, _: &mut MenuClosedEvent) {
            self.0.lock().unwrap().push("close");
        }
    }

    let seen = Arc::new(Mutex::new(Vec::new()));
    let watch = ModEntry::new("clicks", Box::new(Watch(seen.clone())));
    mod_platform::testing::with_mods(vec![watch].into(), || {
        with_game(|game| {
            let _rx = watched_guest(game);
            let window = open(game, 1, "clicks", MenuReplace::CloseFirst);
            let click = play::ContainerClick {
                container: window,
                state: 0,
                slot: 4,
                button: 0,
                input: 0,
                changed: Vec::new(),
                carried: None,
            };
            let close = play::ContainerClose { container: window };
            game.lan_guest_packet(1, S::ContainerClick(click));
            game.lan_guest_packet(1, S::ContainerClose(close));
            game.run_native_menu_events();
        });
    });
    assert_eq!(*seen.lock().unwrap(), ["click", "close"]);
}

/// A mod answers a click with another menu. The old menu's close, right behind the click or later,
/// leaves the new one open with what is on its cursor.
#[test]
#[ignore = "daily"]
fn a_close_for_a_replaced_menu_leaves_the_new_ones_cursor() {
    use horizon_protocol::packets::play::{self, Serverbound as S};
    use mod_api::{Hooks, MenuClickedEvent, ModEntry};

    struct Next;
    #[mod_api::__subscriptions]
    impl Hooks for Next {
        fn menu_clicked(&self, host: &mut dyn ServerHost, event: &mut MenuClickedEvent) {
            let title = mod_api::Text::literal("next");
            let window = host
                .open_menu(event.uuid, 1, title, Vec::new(), MenuReplace::CloseFirst)
                .unwrap();
            let menu = host.menu(event.uuid, window.unwrap()).unwrap();
            let stone = ItemStack::new("minecraft:stone", 1).try_into_api().unwrap();
            let stone = ItemResource::of(&stone);
            let cursor = ItemPlace::PlayerCursor { menu };
            let put = host.transaction(|host, tx| Ok::<_, ()>(cursor.insert(host, tx, &stone, 3)));
            assert_eq!(put, Ok(3));
        }
    }

    let next = ModEntry::new("next", Box::new(Next));
    mod_platform::testing::with_mods(vec![next].into(), || {
        with_game(|game| {
            let _rx = watched_guest(game);
            let first = open(game, 1, "first", MenuReplace::CloseFirst);
            let click = play::ContainerClick {
                container: first,
                state: 0,
                slot: 4,
                button: 0,
                input: 0,
                changed: Vec::new(),
                carried: None,
            };
            game.lan_guest_packet(1, S::ContainerClick(click));
            for when in ["behind the click", "later"] {
                let close = play::ContainerClose { container: first };
                game.lan_guest_packet(1, S::ContainerClose(close));
                let guest = game.lan.as_ref().unwrap().hub.guest(1).unwrap();
                let window = guest.menu.as_ref().map(|m| m.window);
                assert!(window.is_some_and(|w| w != first), "{when}: {window:?}");
                let carried = guest.carried.as_ref().map(|c| c.count);
                assert_eq!(carried, Some(3), "{when}");
            }
        });
    });
}

/// A close can arrive after another menu has reused the same window number. The
/// old contents are observable, but neither old slots nor the number can edit the new menu.
#[test]
#[ignore = "daily"]
fn a_close_reads_its_own_final_slots_after_the_window_number_wraps() {
    use mod_api::{Hooks, MenuClosedEvent, MenuItemsRefusal, ModEntry};
    use std::sync::Mutex;

    type Counts = Vec<Option<u32>>;
    struct Watch(Arc<Mutex<Vec<Counts>>>);
    #[mod_api::__subscriptions]
    impl Hooks for Watch {
        fn menu_closed(&self, host: &mut dyn ServerHost, event: &mut MenuClosedEvent) {
            let (uuid, window) = (event.uuid, event.window);
            assert!(host.closed_menu_contents(uuid + 1, window).is_none());
            assert!(host.closed_menu_contents(uuid, window + 1).is_none());
            assert!(host.menu(uuid, window).is_none());
            let live = host.player(uuid).and_then(|p| p.container_menu(host));
            assert_ne!(live.and_then(|m| m.container_id(host)), Some(window));
            host.close_menu(uuid);
            assert_eq!(
                host.menu_set_items(uuid, window, Vec::new()),
                Err(MenuItemsRefusal::NotOpen)
            );
            let items = host.closed_menu_contents(uuid, window).unwrap();
            assert_eq!(host.closed_menu_contents(uuid, window).unwrap(), items);
            let counts = items
                .iter()
                .map(|s| s.as_ref().map(|stack| stack.count()))
                .collect();
            self.0.lock().unwrap().push(counts);
        }
    }

    let seen = Arc::new(Mutex::new(Vec::new()));
    let watch = ModEntry::new("trade", Box::new(Watch(seen.clone())));
    mod_platform::testing::with_mods(vec![watch].into(), || {
        with_game(|game| {
            let _rx = watched_guest(game);
            let first = open(game, 1, "trade", MenuReplace::CloseFirst);
            let old = game.menu(123, first).unwrap();
            let stone = |n| ItemStack::new("minecraft:stone", n);
            game.menu_set_items(123, first, vec![None, Some(stone(3)), Some(stone(9999))])
                .unwrap();
            assert!(game.closed_menu_contents(123, first).is_none());
            let hub = &mut game.lan.as_mut().unwrap().hub;
            hub.container_closed(1, first);
            // ServerPlayer.nextContainerCounter wraps after window 100.
            hub.update_guest(1, |g| g.next_window = 100).unwrap();
            let next = open(game, 1, "next", MenuReplace::CloseFirst);
            assert_eq!(next, first);
            game.menu_set_items(123, next, vec![None, Some(stone(7))])
                .unwrap();

            let slot = ItemPlace::MenuSlot { menu: old, slot: 1 };
            let resource = ItemResource::of(&stone(1).try_into_api().unwrap());
            let host: &mut dyn ServerHost = game;
            let taken =
                host.transaction(|host, tx| Ok::<_, ()>(slot.extract(host, tx, &resource, 64)));
            assert_eq!(taken, Ok(0));
            game.run_native_menu_events();
            assert!(game.closed_menu_contents(123, first).is_none());
            assert_eq!(game.menu_slot(old, 1), None);
            let current = game.menu(123, next).unwrap();
            assert_eq!(game.menu_slot(current, 1), Some(Some(stone(7))));
            game.close_menu(123);
            game.run_native_menu_events();
            assert!(game.closed_menu_contents(123, next).is_none());
            assert_eq!(
                *seen.lock().unwrap(),
                [
                    vec![None, Some(3), Some(64), None, None, None, None, None, None],
                    vec![None, Some(7), None, None, None, None, None, None, None],
                ]
            );
        });
    });
}
