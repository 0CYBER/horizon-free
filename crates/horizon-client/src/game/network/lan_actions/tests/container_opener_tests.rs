use super::{Game, MenuOpen};
use crate::game::native_guest_turn_tests::with_guests;
use horizon_client::chunk::Chunk;
use mod_api::{
    BlockUpdateFlags, ContainerOpenedEvent, Flow, Hooks, InventoryBlockStartEvent, ModEntry,
    PlayerContainerCloseEvent, PlayerContainerOpenEvent, ServerHost, VanillaGameEventEvent,
};
use std::sync::{Arc, Mutex};

fn place(game: &mut Game<'_>, pos: [i32; 3], block: &str) {
    let level = game.level("minecraft:overworld").unwrap();
    let state = game.pack.assets.registry.default_state(block).unwrap();
    assert_eq!(
        game.level_set_block(level, pos, state, BlockUpdateFlags::NEIGHBORS),
        Ok(true)
    );
}

#[test]
#[ignore = "daily"]
fn failed_guest_uses_never_start_or_compensate_an_opener() {
    const VETO: [i32; 3] = [0, 64, 0];
    const REFUSE: [i32; 3] = [2, 64, 0];
    const STALE: [i32; 3] = [4, 64, 0];
    struct Guard(Arc<Mutex<Vec<String>>>);
    #[mod_api::__subscriptions]
    impl Hooks for Guard {
        fn container_opened(
            &self,
            _: &mut dyn ServerHost,
            event: &mut ContainerOpenedEvent<'_>,
        ) -> Flow {
            if event.pos == Some(VETO) {
                return Flow::Cancel;
            }
            Flow::Continue
        }
        fn inventory_block_start(
            &self,
            host: &mut dyn ServerHost,
            event: &mut InventoryBlockStartEvent<'_>,
        ) -> Flow {
            if event.pos == REFUSE {
                return Flow::Cancel;
            }
            if event.pos == STALE {
                let level = host.level("minecraft:overworld").unwrap();
                let state = host.block_state_id("minecraft:shulker_box").unwrap();
                assert_eq!(
                    level.set_block(host, STALE, state, BlockUpdateFlags::NEIGHBORS),
                    Ok(true)
                );
            }
            Flow::Continue
        }
        fn vanilla_game_event(
            &self,
            _: &mut dyn ServerHost,
            event: &mut VanillaGameEventEvent<'_>,
        ) -> Flow {
            if matches!(
                event.event,
                "minecraft:container_open" | "minecraft:container_close"
            ) {
                assert_eq!(event.cause, Some(12));
                self.0.lock().unwrap().push(event.event.to_owned());
            }
            Flow::Continue
        }
    }
    let events = Arc::default();
    let mods = vec![ModEntry::new("guard", Box::new(Guard(Arc::clone(&events))))].into();
    mod_platform::testing::with_mods(mods, || {
        with_guests(|game| {
            game.options.dedicated = Some(Vec::new());
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            for (at, block, result) in [
                (VETO, "minecraft:chest", MenuOpen::Cancelled),
                (REFUSE, "minecraft:ender_chest", MenuOpen::Refused),
                (STALE, "minecraft:chest", MenuOpen::Stale),
            ] {
                let key = (at[0], at[1], at[2]);
                place(game, at, block);
                game.audio.heard.clear();
                game.as_guest(12, |game| game.open_block_effect_menu(at))
                    .unwrap();
                assert!(game.lan.as_ref().unwrap().hub.guests[0].menu.is_none());
                assert!(!game.block_activity.lid_openers.contains_key(&key));
                assert_eq!(
                    game.be_anims.shulkers.get(&at).map_or(0, |s| s.open_count),
                    0
                );
                assert!(game.audio.heard.is_empty(), "{:?}", game.audio.heard);
                assert!(events.lock().unwrap().is_empty());
                if at == STALE {
                    place(game, at, block);
                }
                assert_eq!(game.open_block_menu(12, key), result);
            }
            // Positive control for the same listener, including the final close.
            let at = [6, 64, 0];
            place(game, at, "minecraft:ender_chest");
            game.as_guest(12, |game| game.open_block_effect_menu(at))
                .unwrap();
            assert_eq!(game.block_activity.lid_openers.get(&(6, 64, 0)), Some(&1));
            game.guest_close_all(12);
            assert!(!game.block_activity.lid_openers.contains_key(&(6, 64, 0)));
            assert_eq!(
                *events.lock().unwrap(),
                ["minecraft:container_open", "minecraft:container_close"]
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn replacing_the_block_or_menu_during_open_keeps_the_original_shulker_sound() {
    const SWAP_BLOCK: [i32; 3] = [0, 64, 0];
    const SWAP_MENU: [i32; 3] = [2, 64, 0];
    const OTHER: [i32; 3] = [4, 64, 0];
    struct Swap(Arc<Mutex<Vec<(bool, String)>>>);
    #[mod_api::__subscriptions]
    impl Hooks for Swap {
        fn vanilla_game_event(
            &self,
            host: &mut dyn ServerHost,
            event: &mut VanillaGameEventEvent<'_>,
        ) -> Flow {
            if event.event != "minecraft:container_open" {
                return Flow::Continue;
            }
            let level = host.level("minecraft:overworld").unwrap();
            let pos = event.pos.map(|x| x.floor() as i32);
            if pos == SWAP_BLOCK {
                let state = host.block_state_id("minecraft:barrel").unwrap();
                assert_eq!(
                    level.set_block(host, pos, state, BlockUpdateFlags::NEIGHBORS),
                    Ok(true)
                );
            } else if pos == SWAP_MENU {
                let other = host.block_entity(level, OTHER).unwrap();
                let player = host.player(12).unwrap();
                assert_eq!(player.open_menu(host, other), Ok(true));
            }
            Flow::Continue
        }
        fn player_container_open(
            &self,
            _: &mut dyn ServerHost,
            event: &mut PlayerContainerOpenEvent<'_>,
        ) {
            self.0.lock().unwrap().push((true, event.menu.to_owned()));
        }
        fn player_container_close(
            &self,
            _: &mut dyn ServerHost,
            event: &mut PlayerContainerCloseEvent<'_>,
        ) {
            self.0.lock().unwrap().push((false, event.menu.to_owned()));
        }
    }
    let events = Arc::default();
    let mods = vec![ModEntry::new("swap", Box::new(Swap(Arc::clone(&events))))].into();
    mod_platform::testing::with_mods(mods, || {
        with_guests(|game| {
            game.options.dedicated = Some(Vec::new());
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            place(game, OTHER, "minecraft:chest");
            for at in [SWAP_BLOCK, SWAP_MENU] {
                place(game, at, "minecraft:shulker_box");
                game.audio.capture = Some(Vec::new());
                game.as_guest(12, |game| game.open_block_effect_menu(at))
                    .unwrap();
                let captured = game.audio.capture.take().unwrap();
                let sounds: Vec<_> = captured
                    .iter()
                    .map(|s| (s.event.as_str(), s.position))
                    .collect();
                let center = at.map(|x| f64::from(x) + 0.5);
                if at == SWAP_BLOCK {
                    assert_eq!(sounds, [("minecraft:block.shulker_box.open", center)]);
                    assert!(events.lock().unwrap().is_empty());
                    assert!(game.lan.as_ref().unwrap().hub.guests[0].menu.is_none());
                } else {
                    assert_eq!(
                        sounds,
                        [
                            ("minecraft:block.shulker_box.close", center),
                            ("minecraft:block.chest.open", [4.5, 64.5, 0.5]),
                            ("minecraft:block.shulker_box.open", center),
                        ]
                    );
                    assert_eq!(game.block_activity.lid_openers.get(&(4, 64, 0)), Some(&1));
                    game.guest_close_all(12);
                    assert_eq!(
                        *events.lock().unwrap(),
                        [
                            (true, "minecraft:generic_9x3".into()),
                            (false, "minecraft:generic_9x3".into())
                        ]
                    );
                }
            }

            // The local use has no guest hand-off. A removed provider must
            // not re-open the inventory after the listener closed its menu.
            place(game, SWAP_BLOCK, "minecraft:shulker_box");
            game.audio.heard.clear();
            game.open_block_effect_menu(SWAP_BLOCK);
            assert_eq!(game.screen, super::Screen::Playing);
            assert!(game.container.is_none());
            assert_eq!(game.audio.heard["minecraft:block.shulker_box.open"], 1);
            assert!(!game.audio.heard.contains_key("minecraft:block.barrel.open"));
        });
    });
}

#[test]
#[ignore = "daily"]
fn breaking_an_open_chest_clears_lid_animation_for_replacement() {
    const CHEST: [i32; 3] = [0, 64, 0];
    const SHULKER: [i32; 3] = [2, 64, 0];
    with_guests(|game| {
        game.options.dedicated = Some(Vec::new());
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));

        place(game, CHEST, "minecraft:chest");
        game.open_block_effect_menu(CHEST);
        assert_eq!(game.block_activity.lid_openers.get(&(0, 64, 0)), Some(&1));
        game.tick_chest_lid(CHEST);
        assert!(game.chest_lid(CHEST, 1.0) > 0.0);

        place(game, CHEST, "minecraft:air");
        assert!(game.container.is_none());
        assert_eq!(game.screen, super::Screen::Playing);
        assert!(!game.block_activity.lid_openers.contains_key(&(0, 64, 0)));
        assert!(!game.be_anims.chests.contains_key(&CHEST));

        place(game, CHEST, "minecraft:chest");
        game.tick_chest_lid(CHEST);
        assert_eq!(game.chest_lid(CHEST, 1.0), 0.0);

        place(game, SHULKER, "minecraft:shulker_box");
        game.open_block_effect_menu(SHULKER);
        assert!(game.be_anims.shulkers.contains_key(&SHULKER));
        assert!(game.world.shulkers.contains_key(&SHULKER));

        place(game, SHULKER, "minecraft:air");
        assert!(!game.be_anims.shulkers.contains_key(&SHULKER));
        assert!(!game.world.shulkers.contains_key(&SHULKER));
    });
}
