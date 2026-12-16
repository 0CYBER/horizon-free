//! `player_ender_chest` and `player_set_ender_chest_slot` against real LAN guests, through the
//! public player handle.

use super::native_guest_turn_tests::with_guests;
use mod_api::{Host, ItemStack, PlayerDataRefusal, StackWriteError, prelude::*};

fn api_item(game: &super::Game<'_>, snbt: &str) -> Option<ItemStack> {
    let host: &dyn Host = game;
    host.item_from_snbt(snbt)
}

const BOOK: &str = r#"{id:"minecraft:written_book",count:1,components:{"minecraft:written_book_content":{title:{raw:"Log"},author:"guest13",pages:[{raw:"one"}]}}}"#;

/// Ender chest slots are written and read back by number, out of the player's turn and in
/// it, components and all, and each player has their own.
#[test]
#[ignore = "daily"]
fn ender_chest_slots_are_read_and_written() {
    with_guests(|game| {
        let players = game.players().server_players();
        let (a, b) = (players[0], players[1]);
        let book = api_item(game, BOOK).unwrap();
        let pearls = api_item(game, r#"{id:"minecraft:ender_pearl",count:16}"#).unwrap();
        assert_eq!(b.ender_chest(game), Some(Vec::new()));
        assert_eq!(b.set_ender_chest_slot(game, 26, Some(book.clone())), Ok(()));
        game.as_guest(12, |game| {
            assert_eq!(
                a.set_ender_chest_slot(game, 0, Some(pearls.clone())),
                Ok(())
            );
            assert_eq!(a.ender_chest(game), Some(vec![(0, pearls.clone())]));
            assert_eq!(b.ender_chest(game), Some(vec![(26, book.clone())]));
        })
        .unwrap();
        assert_eq!(b.ender_chest(game), Some(vec![(26, book.clone())]));
        assert_eq!(a.ender_chest(game), Some(vec![(0, pearls)]));
        assert_eq!(b.set_ender_chest_slot(game, 26, None), Ok(()));
        assert_eq!(b.ender_chest(game), Some(Vec::new()));
    });
}

/// Each refusal has its own name and writes nothing: a slot past 26 (never a panic), a stack
/// the item does not allow, a dead player, and a handle whose player has left.
#[test]
#[ignore = "daily"]
fn each_ender_chest_refusal_has_its_own_name_and_writes_nothing() {
    with_guests(|game| {
        let b = game.players().server_players()[1];
        let book = api_item(game, BOOK).unwrap();
        assert_eq!(
            b.set_ender_chest_slot(game, 27, Some(book.clone())),
            Err(PlayerDataRefusal::SlotOutOfRange { slot: 27, last: 26 })
        );
        assert_eq!(
            b.set_ender_chest_slot(game, u32::MAX, None),
            Err(PlayerDataRefusal::SlotOutOfRange {
                slot: u32::MAX,
                last: 26
            })
        );
        let mut too_many = api_item(game, r#"{id:"minecraft:diamond_sword"}"#).unwrap();
        too_many.set_count(2).unwrap();
        assert_eq!(
            b.set_ender_chest_slot(game, 0, Some(too_many)),
            Err(PlayerDataRefusal::Stack(StackWriteError::CountExceeded {
                maximum: 1
            }))
        );
        assert_eq!(b.ender_chest(game), Some(Vec::new()));
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .guests
            .update_connection(13, |g| g.dead = true);
        assert_eq!(
            b.set_ender_chest_slot(game, 0, Some(book.clone())),
            Err(PlayerDataRefusal::Dead)
        );
        assert_eq!(b.ender_chest(game), Some(Vec::new()));
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .guests
            .update_connection(13, |g| g.dead = false);
        let index = game
            .lan
            .as_ref()
            .unwrap()
            .hub
            .guests
            .connection_index(13)
            .unwrap();
        game.lan.as_mut().unwrap().hub.guests.remove(index);
        assert_eq!(
            b.set_ender_chest_slot(game, 0, Some(book)),
            Err(PlayerDataRefusal::Stale)
        );
    });
}

/// A stack written to an ender chest slot the player's open ender chest menu shows replaces
/// the old one in that menu slot, and clicking the slot picks up the new stack.
#[test]
#[ignore = "daily"]
fn a_written_slot_is_what_the_open_ender_chest_menu_shows_and_clicks() {
    use horizon_client::lan::menu::Slots;
    use horizon_protocol::packets::play::{ContainerClick, Serverbound};
    with_guests(|game| {
        let b = game.players().server_players()[1];
        let old = api_item(game, r#"{id:"minecraft:ender_pearl",count:5}"#).unwrap();
        let new = api_item(game, BOOK).unwrap();
        let hub = &mut game.lan.as_mut().unwrap().hub;
        hub.open_menu_window(
            13,
            "minecraft:generic_9x3",
            None,
            horizon_core::nbt::Tag::String("test".into()),
            None,
            Slots::Ender,
            vec![None; 27],
            None,
        );
        let window = hub.guest(13).unwrap().menu.as_ref().unwrap().window;
        assert_eq!(b.set_ender_chest_slot(game, 3, Some(old)), Ok(()));
        assert_eq!(b.set_ender_chest_slot(game, 3, Some(new)), Ok(()));
        let hub = &game.lan.as_ref().unwrap().hub;
        let guest = hub.guest(13).unwrap();
        let shown = Slots::Ender.get(&game.world, guest, 3).unwrap();
        assert_eq!(shown.item.as_ref(), "minecraft:written_book");
        game.lan_guest_packet(
            13,
            Serverbound::ContainerClick(ContainerClick {
                container: window,
                state: 0,
                slot: 3,
                button: 0,
                input: 0,
                changed: Vec::new(),
                carried: None,
            }),
        );
        let guest = game.lan.as_ref().unwrap().hub.guest(13).unwrap();
        assert_eq!(
            guest.carried,
            Some(shown),
            "the click picked up the written stack"
        );
        assert_eq!(guest.ender_items[3], None, "the old stack is gone");
    });
}

/// The local player's open ender chest menu holds a copy that closing writes back over the
/// chest: a write made while it is open goes into that copy and survives the close.
#[test]
#[ignore = "daily"]
fn a_write_while_the_local_ender_chest_is_open_survives_closing_it() {
    use horizon_client::containers::BlockEntity;
    with_guests(|game| {
        let key = (1, 64, 1);
        let old = horizon_client::items::ItemStack::new("minecraft:ender_pearl", 5);
        let new = horizon_client::items::ItemStack::new("minecraft:diamond", 2);
        game.ender_items = vec![None; 27];
        game.ender_items[3] = Some(old);
        game.open_ender_chest(key);
        assert!(game.slot_set(&super::commands::items::Slot::Ender(3), Some(new.clone())));
        let Some(BlockEntity::Chest(open)) = game.world.block_entities.get(&key) else {
            panic!("the open copy")
        };
        assert_eq!(
            open[3],
            Some(new.clone()),
            "the menu shows the written stack"
        );
        game.close_ender_chest();
        assert_eq!(game.ender_items[3], Some(new), "closing keeps it");
    });
}

/// A block entity replaced under the open ender chest is not the open copy: while the
/// original entity is still there a save picks up its live copy, but after a replacement
/// neither a save nor closing copies the replacement over the player's items, and a slot
/// write lands in the player's inventory only.
#[test]
#[ignore = "daily"]
fn a_replaced_ender_chest_entity_does_not_overwrite_the_open_copy() {
    use horizon_client::containers::BlockEntity;
    with_guests(|game| {
        let key = (1, 64, 1);
        let pearl = horizon_client::items::ItemStack::new("minecraft:ender_pearl", 5);
        let diamond = horizon_client::items::ItemStack::new("minecraft:diamond", 2);
        let written = horizon_client::items::ItemStack::new("minecraft:stone", 1);
        game.ender_items = vec![None; 27];
        game.ender_items[3] = Some(pearl.clone());
        game.open_ender_chest(key);
        if let Some(BlockEntity::Chest(open)) = game.world.block_entities.get_mut(&key) {
            open[3] = Some(diamond.clone());
        }
        game.sync_level();
        assert_eq!(
            game.ender_items[3],
            Some(diamond.clone()),
            "the open copy is what a save sees"
        );
        let before = game.world.block_entities.generation(&key);
        let mut replacement = vec![None; 27];
        replacement[3] = Some(pearl.clone());
        game.world
            .block_entities
            .replace(key, BlockEntity::Chest(replacement));
        assert_ne!(
            game.world.block_entities.generation(&key),
            before,
            "a replacement is a new instance"
        );
        assert!(game.slot_set(
            &super::commands::items::Slot::Ender(3),
            Some(written.clone())
        ));
        let Some(BlockEntity::Chest(current)) = game.world.block_entities.get(&key) else {
            panic!("the replacement copy")
        };
        assert_eq!(current[3], Some(pearl), "the replacement is untouched");
        game.sync_level();
        assert_eq!(
            game.ender_items[3],
            Some(written.clone()),
            "a save keeps the player's items"
        );
        game.close_ender_chest();
        assert_eq!(
            game.ender_items[3],
            Some(written),
            "closing keeps the player's items"
        );
    });
}

/// `SimpleContainer.setItem`: a stack written to an ender chest slot is limited to the
/// container max, `min(99, stack.getMaxStackSize())` — 100 dirt become 64, 2 shields 1,
/// as the GUI path already did through the menu's put. The stack's own effective max
/// counts in any numeric form: a byte `max_stack_size=99` admits 99.
#[test]
#[ignore = "daily"]
fn an_over_max_stack_written_to_an_ender_slot_is_limited_to_the_container_max() {
    with_guests(|game| {
        game.ender_items = vec![None; 27];
        assert!(game.slot_set(
            &super::commands::items::Slot::Ender(0),
            Some(horizon_client::items::ItemStack::new("minecraft:dirt", 100)),
        ));
        assert_eq!(game.ender_items[0].as_ref().map(|s| s.count), Some(64));
        assert!(game.slot_set(
            &super::commands::items::Slot::Ender(1),
            Some(horizon_client::items::ItemStack::new("minecraft:shield", 2)),
        ));
        assert_eq!(game.ender_items[1].as_ref().map(|s| s.count), Some(1));
        let mut wide = horizon_client::items::ItemStack::new("minecraft:dirt", 100);
        wide.data_mut().set_other(
            "minecraft:max_stack_size",
            Some(horizon_core::nbt::Tag::Byte(99)),
        );
        assert!(game.slot_set(
            &super::commands::items::Slot::Ender(2),
            Some(wide),
        ));
        assert_eq!(game.ender_items[2].as_ref().map(|s| s.count), Some(99));
    });
}

/// Only an ender chest reports a menu owner, although both chests open the same screen.
/// Only a successful ender chest open is heard by the post hook.
#[test]
#[ignore = "daily"]
fn an_ender_chest_open_is_heard_and_a_chest_open_is_not() {
    use horizon_client::chunk::Chunk;
    use mod_api::BlockUpdateFlags;
    use std::sync::{Arc, Mutex};
    with_guests(|game| {
        game.options.dedicated = Some(Vec::new());
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let level = game.level("minecraft:overworld").unwrap();
        let ender = [0, 64, 0];
        let chest = [2, 64, 0];
        for (pos, block) in [(ender, "minecraft:ender_chest"), (chest, "minecraft:chest")] {
            let state = game.pack.assets.registry.default_state(block).unwrap();
            assert_eq!(
                game.level_set_block(level, pos, state, BlockUpdateFlags::NEIGHBORS),
                Ok(true)
            );
        }
        let guest_uuid = game.lan.as_ref().unwrap().hub.guest(12).unwrap().uuid;
        type Open = (u128, String, Option<[i32; 3]>, Option<String>);
        #[derive(Default)]
        struct Seen {
            opening: Vec<Open>,
            opened: Vec<(u128, [i32; 3])>,
        }
        struct Enders(Arc<Mutex<Seen>>);
        #[mod_api::__subscriptions]
        impl mod_api::Hooks for Enders {
            fn container_opening(
                &self,
                _: &mut dyn mod_api::ServerHost,
                event: &mut mod_api::ContainerOpeningEvent<'_>,
            ) -> mod_api::Flow {
                let mut seen = self.0.lock().unwrap();
                let owner = event.menu_owner.map(str::to_owned);
                // Veto the second ender chest attempt, with the regular chest still open.
                let repeat = owner.is_some() && seen.opening.iter().any(|open| open.3.is_some());
                seen.opening
                    .push((event.player, event.kind.to_owned(), event.pos, owner));
                if repeat {
                    mod_api::Flow::Cancel
                } else {
                    mod_api::Flow::Continue
                }
            }

            fn ender_chest_opened(
                &self,
                _: &mut dyn mod_api::ServerHost,
                event: &mut mod_api::EnderChestOpenedEvent,
            ) {
                self.0
                    .lock()
                    .unwrap()
                    .opened
                    .push((event.player, event.pos));
            }
        }
        struct StopLegacy;
        #[mod_api::__subscriptions]
        impl mod_api::Hooks for StopLegacy {
            fn container_opened(
                &self,
                _: &mut dyn mod_api::ServerHost,
                _: &mut mod_api::ContainerOpenedEvent<'_>,
            ) -> mod_api::Flow {
                mod_api::Flow::Cancel
            }
        }
        let seen = Arc::new(Mutex::new(Seen::default()));
        let window = |game: &super::Game<'_>, pos| {
            let guest = game.lan.as_ref().unwrap().hub.guest(12).unwrap();
            let menu = guest.menu.as_ref().unwrap();
            assert_eq!(menu.pos, Some(pos));
            assert_eq!(&*menu.registry_id, "minecraft:generic_9x3");
            menu.window
        };
        let ender_key = (ender[0], ender[1], ender[2]);
        let chest_key = (chest[0], chest[1], chest[2]);
        mod_platform::testing::with_mods(
            vec![mod_api::ModEntry::new(
                "enders",
                Box::new(Enders(seen.clone())),
            )]
            .into(),
            || {
                assert!(game.lan_open_container(12, ender_key));
                let ender_window = window(game, ender_key);
                assert!(game.lan_open_container(12, chest_key));
                let chest_window = window(game, chest_key);
                assert_ne!(chest_window, ender_window);
                assert!(game.lan_open_container(12, ender_key));
                assert_eq!(window(game, chest_key), chest_window);
            },
        );
        let chest_window = window(game, chest_key);
        mod_platform::testing::with_mods(
            vec![
                mod_api::ModEntry::new("enders", Box::new(Enders(seen.clone()))),
                mod_api::ModEntry::new("stop_legacy", Box::new(StopLegacy)),
            ]
            .into(),
            || {
                assert!(game.lan_open_container(12, ender_key));
                assert_eq!(window(game, chest_key), chest_window);
            },
        );
        let seen = seen.lock().unwrap();
        let generic = "minecraft:generic_9x3";
        assert_eq!(
            seen.opening,
            vec![
                (
                    guest_uuid,
                    generic.into(),
                    Some(ender),
                    Some("guest12".into())
                ),
                (guest_uuid, generic.into(), Some(chest), None),
                (
                    guest_uuid,
                    generic.into(),
                    Some(ender),
                    Some("guest12".into())
                ),
            ]
        );
        assert_eq!(seen.opened, vec![(guest_uuid, ender)]);
    });
}

/// A stack mods can't be handed (an item id the registry doesn't know) is left out of the ender
/// chest read, and the rest is still read.
#[test]
#[ignore = "daily"]
fn an_unknown_item_leaves_the_rest_of_the_ender_chest_readable() {
    with_guests(|game| {
        let b = game.players().server_players()[1];
        let pearls = api_item(game, r#"{id:"minecraft:ender_pearl",count:16}"#).unwrap();
        assert_eq!(b.set_ender_chest_slot(game, 1, Some(pearls.clone())), Ok(()));
        let host = game.lan.as_mut().unwrap();
        let index = host.hub.guests.iter().position(|g| g.conn == 13).unwrap();
        host.hub.guests.update(index, |g| {
            g.ender_items[0] = Some(horizon_client::items::ItemStack::new("missing:item", 1));
        });
        assert_eq!(b.ender_chest(game), Some(vec![(1, pearls)]));
    });
}
