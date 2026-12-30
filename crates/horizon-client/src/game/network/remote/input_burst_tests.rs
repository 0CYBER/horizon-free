//! Bursts of key presses and clicks on a server's client: a player's act on the next tick in the
//! order they came, and a mod's loop of `click_mapping` acts 64 entries of each queue a tick, oldest
//! first, with nothing dropped below the queue's maximum.
use super::*;
use winit::event::MouseButton;
use winit::keyboard::KeyCode;

/// How many of each packet `packets` holds: punches, player actions (drops and swaps) and slot
/// changes, in that order.
fn counts(packets: &[String]) -> [usize; 3] {
    [
        "minecraft:punch",
        "minecraft:player_action",
        "minecraft:set_carried_item",
    ]
    .map(|id| packets.iter().filter(|p| *p == id).count())
}

/// A player's burst between two ticks, keys and buttons: as in vanilla's `Minecraft.handleKeybinds`,
/// the number key selects first, the drop keys and the swap act next in the order pressed (the first
/// drop telling the server of the new slot via `ensureHasSentCarriedItem`), and the click punches
/// after them. One press of each a tick for twenty ticks acts once a tick, on its own tick.
#[test]
#[ignore = "daily"]
fn a_players_burst_acts_on_the_next_tick_in_the_order_pressed() {
    with_pressing_game(|game, packets, _| {
        game.set_mode_id(1);
        game.forced_hit = None;
        game.inventory[game.selected] = Some(ItemStack::new("minecraft:stone", 64));
        game.key_pressed(KeyCode::Digit2, KeyCode::Digit2).unwrap();
        game.play_mouse(MouseButton::Left, true).unwrap();
        game.play_mouse(MouseButton::Left, false).unwrap();
        game.key_pressed(KeyCode::KeyQ, KeyCode::KeyQ).unwrap();
        game.key_pressed(KeyCode::KeyF, KeyCode::KeyF).unwrap();
        game.key_pressed(KeyCode::KeyQ, KeyCode::KeyQ).unwrap();
        assert_eq!(
            sent(packets),
            Vec::<String>::new(),
            "nothing before the tick"
        );
        game.remote_handle_input();
        assert_eq!(
            sent(packets),
            [
                "minecraft:set_carried_item",
                "minecraft:player_action",
                "minecraft:player_action",
                "minecraft:player_action",
                "minecraft:punch",
            ]
        );
        assert_eq!(game.selected, 1);

        for _ in 0..20 {
            game.play_mouse(MouseButton::Left, true).unwrap();
            game.play_mouse(MouseButton::Left, false).unwrap();
            game.key_pressed(KeyCode::KeyQ, KeyCode::KeyQ).unwrap();
            game.remote_handle_input();
            assert_eq!(
                sent(packets),
                ["minecraft:player_action", "minecraft:punch"]
            );
        }
    });
}

/// Number-key selection, swap (F) and drop (Q) act before attack/use in the same tick, matching
/// vanilla's `Minecraft.handleKeybinds` order (`pick` -> number keys -> F/Q/E -> attack/use/pick).
/// The swap goes out as pressed; the drop after it is the first to tell the server of the new slot.
#[test]
#[ignore = "daily"]
fn swap_and_drop_run_before_attack() {
    with_pressing_game(|game, packets, _| {
        game.set_mode_id(1);
        game.forced_hit = None;
        game.inventory[1] = Some(ItemStack::new("minecraft:stone", 64));
        game.play_mouse(MouseButton::Left, true).unwrap();
        game.play_mouse(MouseButton::Left, false).unwrap();
        game.key_pressed(KeyCode::Digit2, KeyCode::Digit2).unwrap();
        game.key_pressed(KeyCode::KeyF, KeyCode::KeyF).unwrap();
        game.key_pressed(KeyCode::KeyQ, KeyCode::KeyQ).unwrap();
        game.remote_handle_input();
        assert_eq!(
            sent(packets),
            [
                "minecraft:player_action",
                "minecraft:set_carried_item",
                "minecraft:player_action",
                "minecraft:punch",
            ]
        );
        assert_eq!(game.selected, 1);
    });
}

/// A mod's loop queues 150 attack clicks, 150 drops and 70 number keys before a tick: each tick
/// acts on 64 of each queue, oldest first, until all have acted. The number keys select the slot
/// of the last press each tick takes, and the tick's first drop tells the server of it.
#[test]
#[ignore = "daily"]
fn a_mods_burst_acts_64_entries_of_each_queue_a_tick() {
    with_pressing_game(|game, packets, triggered| {
        game.set_mode_id(1);
        game.forced_hit = None;
        game.inventory[game.selected] = Some(ItemStack::new("minecraft:stone", 64));
        for _ in 0..150 {
            assert_eq!(game.click_mapping("key.attack"), Ok(()));
            assert_eq!(game.click_mapping("key.drop"), Ok(()));
        }
        for press in 0..70 {
            let key = if press < 64 {
                "key.hotbar.4"
            } else {
                "key.hotbar.7"
            };
            assert_eq!(game.click_mapping(key), Ok(()));
        }
        let mut ticks = Vec::new();
        let mut selected = Vec::new();
        for _ in 0..4 {
            game.remote_handle_input();
            ticks.push(counts(&sent(packets)));
            selected.push(game.selected);
        }
        assert_eq!(ticks, [[64, 64, 1], [64, 64, 1], [22, 22, 0], [0, 0, 0]]);
        assert_eq!(selected, [3, 6, 6, 6]);
        assert_eq!(triggered.lock().unwrap().len(), 150);
    });
}

/// A queue holds 1024 entries at most: a mod's 1100th drop, attack click or number key is refused
/// and the call returns as usual; the 1024 queued act over the next ticks.
#[test]
#[ignore = "daily"]
fn a_full_queue_refuses_the_entry_and_the_call_returns() {
    with_pressing_game(|game, packets, triggered| {
        game.set_mode_id(1);
        game.forced_hit = None;
        game.inventory[game.selected] = Some(ItemStack::new("minecraft:stone", 64));
        for _ in 0..1100 {
            assert_eq!(game.click_mapping("key.drop"), Ok(()));
            assert_eq!(game.click_mapping("key.attack"), Ok(()));
            assert_eq!(game.click_mapping("key.hotbar.2"), Ok(()));
        }
        assert_eq!(
            game.remote.as_ref().unwrap().pending_keys.entries().len(),
            1024
        );
        assert_eq!(game.hand_input.hotbar.presses.entries().len(), 1024);
        let mut acted = [0; 3];
        for _ in 0..17 {
            game.remote_handle_input();
            let tick = counts(&sent(packets));
            acted[0] += tick[0];
            acted[1] += tick[1];
        }
        acted[2] = triggered.lock().unwrap().len();
        assert_eq!(acted, [1024, 1024, 1024]);
        assert!(game.hand_input.hotbar.presses.entries().is_empty());
    });
}

/// Pressing Q in creative multiplayer sends only the drop `player_action` and does not emit a
/// surplus `set_creative_mode_slot` during the end-of-tick creative diff (`remote_send_state`)
/// or `send_creative_slots`.
#[test]
#[ignore = "daily"]
fn creative_drop_does_not_emit_surplus_set_creative_mode_slot() {
    with_pressing_game(|game, packets, _| {
        game.set_mode_id(1);
        game.creative = true;
        game.selected = 2;
        game.inventory[2] = Some(ItemStack::new("minecraft:stone", 5));
        game.remote_synced();
        game.remote_drop(false);
        game.remote_send_state(0);
        game.send_creative_slots();
        let sent_packets = sent(packets);
        assert!(
            sent_packets.iter().any(|p| p == "minecraft:player_action"),
            "expected drop player_action: {sent_packets:?}"
        );
        assert!(
            !sent_packets
                .iter()
                .any(|p| p == "minecraft:set_creative_mode_slot"),
            "creative drop must not emit SetCreativeModeSlot: {sent_packets:?}"
        );
        assert_eq!(game.inventory[2].as_ref().map(|s| s.count), Some(4));

        // Dropping the whole stack also omits SetCreativeModeSlot.
        game.remote_drop(true);
        game.remote_send_state(1);
        game.send_creative_slots();
        let sent_packets = sent(packets);
        assert!(
            sent_packets.iter().any(|p| p == "minecraft:player_action"),
            "expected drop-all player_action: {sent_packets:?}"
        );
        assert!(
            !sent_packets
                .iter()
                .any(|p| p == "minecraft:set_creative_mode_slot"),
            "creative drop-all must not emit SetCreativeModeSlot: {sent_packets:?}"
        );
        assert!(game.inventory[2].is_none());
    });
}

/// Sprint hits on targets whose `Entity.hurtClient` returns true (boats, minecarts, End crystals,
/// shulker bullets) slow the attacker's horizontal velocity by 0.6 and end sprinting; targets
/// whose `hurtClient` is false (primed TNT) leave sprint and velocity untouched.
#[test]
#[ignore = "daily"]
fn sprint_hit_on_boat_cart_crystal_or_shulker_bullet_slows_attacker() {
    with_pressing_game(|game, _, _| {
        game.boats.push(crate::game::boats::Boat::new(
            801,
            "oak".into(),
            Vec3::new(0.0, 65.0, 2.0),
            0.0,
        ));
        game.carts.push(crate::game::minecarts::Minecart::new(
            802,
            crate::game::minecarts::CartKind::Rideable,
            Vec3::new(0.0, 65.0, 2.0),
        ));
        game.crystals.push(crate::game::dragon::Crystal {
            attachment_lifetime: Default::default(),
            join: Default::default(),
            id: 803,
            position: Vec3::new(0.0, 65.0, 2.0),
            show_bottom: false,
            time: 0,
            beam: None,
            invulnerable: false,
            fire_ticks: 0,
            fall: (false, 0.0),
            motion: Vec3::ZERO,
            rotation: [0.0, 0.0],
        });
        let mut bullet = horizon_client::projectiles::Projectile::new(
            horizon_client::projectiles::ProjectileKind::ShulkerBullet {
                target: None,
                dir: Some(1),
                steps: 0,
                delta: [0.0; 3],
                seed: 0,
            },
            Vec3::new(0.0, 65.0, 2.0),
            None,
        );
        bullet.id = 804;
        game.creatures.projectiles.push(bullet);
        game.add_primed_tnt(
            horizon_core::position::BlockPos::new(0, 65, 2),
            0.0,
            80,
            None,
            None,
        );
        let tnt_id = game.tnts[0].id as i32;

        for (label, id, should_slow) in [
            ("boat", 801, true),
            ("minecart", 802, true),
            ("end_crystal", 803, true),
            ("shulker_bullet", 804, true),
            ("primed_tnt", tnt_id, false),
        ] {
            game.hand_strength.ticker = 20;
            let p = game.player.as_mut().unwrap();
            p.sprinting = true;
            p.velocity = Vec3::new(1.0, 0.25, -0.5);
            assert!(game.remote_attack_entity(id, 2.0), "{label}");
            let p = game.player.as_ref().unwrap();
            if should_slow {
                assert!(!p.sprinting, "{label} should stop sprinting");
                assert!(
                    (p.velocity.x - 0.6).abs() < 1e-6,
                    "{label}: {:?}",
                    p.velocity
                );
                assert!(
                    (p.velocity.y - 0.25).abs() < 1e-6,
                    "{label}: {:?}",
                    p.velocity
                );
                assert!(
                    (p.velocity.z - -0.3).abs() < 1e-6,
                    "{label}: {:?}",
                    p.velocity
                );
            } else {
                assert!(p.sprinting, "{label} must not stop sprinting");
                assert!(
                    (p.velocity.x - 1.0).abs() < 1e-6,
                    "{label}: {:?}",
                    p.velocity
                );
            }
        }
    });
}

/// `ItemsClientHost::give_stack` preserves components, respects the stack's own
/// `minecraft:max_stack_size`, returns any remainder, refuses outside creative mode or without a
/// player without sending packets, and immediately emits `SetCreativeModeSlot` (including while a
/// server menu is open) without duplicating on the next tick's sync.
#[test]
#[ignore = "daily"]
fn creative_give_stack_preserves_components_respects_stack_limit_and_syncs_immediately() {
    use crate::game::api_values::TryIntoApi;
    use mod_api::prelude::{ItemsClientHost, ItemsHost};
    use mod_api::{CreativeGiveError, Identifier, StackWriteError};

    with_pressing_game(|game, packets, _| {
        // The fixture puts a stick in the selected slot; start from the empty inventory the
        // assertions and the insertion below assume.
        game.inventory.iter_mut().for_each(|slot| *slot = None);
        let snbt = r#"{id:"minecraft:stone",count:3,components:{"minecraft:max_stack_size":4,"minecraft:custom_name":"Marked","minecraft:custom_data":{tag:7b}}}"#;
        let stack = ItemsHost::item_from_snbt(game, snbt).expect("valid SNBT stack");

        // Survival mode is refused and sends nothing.
        game.set_mode_id(0);
        game.creative = false;
        assert_eq!(
            ItemsClientHost::give_stack(game, &stack),
            Err(CreativeGiveError::NotCreative)
        );
        assert!(sent(packets).is_empty());
        assert!(game.inventory.iter().all(Option::is_none));

        // Creative mode: give 3 of the max-4 component-carrying stack into empty selected slot.
        game.set_mode_id(1);
        game.creative = true;
        game.selected = 0;
        game.remote_synced();
        assert_eq!(ItemsClientHost::give_stack(game, &stack), Ok(None));

        // Immediate sync sent SetCreativeModeSlot without waiting for remote_send_state.
        let immediate = sent(packets);
        assert_eq!(
            immediate
                .iter()
                .filter(|p| p.as_str() == "minecraft:set_creative_mode_slot")
                .count(),
            1,
            "expected immediate SetCreativeModeSlot: {immediate:?}"
        );
        // Next tick's sync must not send a duplicate.
        game.remote_send_state(0);
        let after_tick = sent(packets);
        assert!(
            !after_tick
                .iter()
                .any(|p| p == "minecraft:set_creative_mode_slot"),
            "unexpected duplicate SetCreativeModeSlot on tick: {after_tick:?}"
        );

        // Components survived in slot 0.
        let slot0 = game.inventory[0].as_ref().expect("slot 0 filled");
        assert_eq!(slot0.count, 3);
        assert_eq!(slot0.max_stack_size(game.items()), 4);
        assert_eq!(slot0.try_into_api().unwrap(), stack);

        // Fill slots 1..36 with dirt so only 1 space remains in slot 0 (limit 4, NOT 64).
        for slot in &mut game.inventory[1..36] {
            *slot = Some(ItemStack::new("minecraft:dirt", 64));
        }
        game.remote_synced();

        // Simulate an open server menu; give_stack must still sync immediately.
        game.remote
            .as_mut()
            .unwrap()
            .menu
            .set(Some((1, "minecraft:generic_9x3".into())));

        let remainder = ItemsClientHost::give_stack(game, &stack)
            .expect("partial fit should succeed")
            .expect("2 items should remain");
        assert_eq!(game.inventory[0].as_ref().map(|s| s.count), Some(4));
        assert_eq!(remainder.count(), 2);
        let expected_rem = ItemsHost::item_from_snbt(
            game,
            r#"{id:"minecraft:stone",count:2,components:{"minecraft:max_stack_size":4,"minecraft:custom_name":"Marked","minecraft:custom_data":{tag:7b}}}"#,
        )
        .unwrap();
        assert_eq!(remainder, expected_rem);

        let while_menu_open = sent(packets);
        assert_eq!(
            while_menu_open
                .iter()
                .filter(|p| p.as_str() == "minecraft:set_creative_mode_slot")
                .count(),
            1,
            "give_stack must sync immediately even while a server menu is open: {while_menu_open:?}"
        );

        // Now completely full: returns full remainder and sends nothing.
        let full_remainder = ItemsClientHost::give_stack(game, &stack)
            .expect("full inventory returns remainder")
            .expect("all 3 items should remain");
        assert_eq!(full_remainder, stack);
        assert!(
            sent(packets).is_empty(),
            "full inventory must not send SetCreativeModeSlot"
        );

        // Full inventory with a damaged damageable stack returns it as remainder rather than
        // voiding it via creative `Inventory.add` (`instabuild = true`).
        let damaged_sword = ItemsHost::item_from_snbt(
            game,
            r#"{id:"minecraft:diamond_sword",count:1,components:{"minecraft:damage":10}}"#,
        )
        .expect("damaged diamond sword");
        let damaged_remainder = ItemsClientHost::give_stack(game, &damaged_sword)
            .expect("full inventory returns damaged remainder")
            .expect("damaged sword must not be voided");
        assert_eq!(damaged_remainder, damaged_sword);
        assert!(
            sent(packets).is_empty(),
            "full inventory damaged stack must not send SetCreativeModeSlot"
        );

        // Count exceeding the stack's own max_stack_size is refused at the write boundary.
        let over_limit = ItemsHost::item_from_snbt(
            game,
            r#"{id:"minecraft:stone",count:5,components:{"minecraft:max_stack_size":4}}"#,
        )
        .unwrap();
        assert_eq!(
            ItemsClientHost::give_stack(game, &over_limit),
            Err(CreativeGiveError::Stack(StackWriteError::CountExceeded {
                maximum: 4
            }))
        );
        assert!(sent(packets).is_empty());

        // Pending menu click predicted slot 1 empty (while r.synced still has 64 dirt) and
        // also predicted slot 3 empty. Giving 64 dirt restores slot 1 to its last-synced value,
        // so it must still send SetCreativeModeSlot for slot 1 without flushing slot 3.
        game.inventory[1] = Some(ItemStack::new("minecraft:dirt", 64));
        game.inventory[3] = Some(ItemStack::new("minecraft:dirt", 64));
        game.remote_synced();
        game.inventory[1] = None;
        game.inventory[3] = None;
        let dirt_64 =
            ItemsHost::item_from_snbt(game, r#"{id:"minecraft:dirt",count:64}"#).expect("dirt");
        assert_eq!(ItemsClientHost::give_stack(game, &dirt_64), Ok(None));
        assert_eq!(game.inventory[1].as_ref().map(|s| s.count), Some(64));
        let restored_sent = sent(packets);
        assert_eq!(
            restored_sent
                .iter()
                .filter(|p| p.as_str() == "minecraft:set_creative_mode_slot")
                .count(),
            1,
            "give restoring a predicted-empty slot to its synced value must still send SetCreativeModeSlot (and not flush slot 3): {restored_sent:?}"
        );

        // Legacy give wrapper still works and syncs immediately, sending only the slot it
        // filled: slot 3 holds an unsynced menu prediction the give must not flush.
        game.inventory[1] = None;
        game.inventory[3] = Some(ItemStack::new("minecraft:dirt", 64));
        game.remote_synced();
        game.inventory[3] = None;
        let stone_key = ItemsHost::item_key(game, &Identifier::parse("minecraft:stone").unwrap())
            .expect("stone key");
        assert_eq!(ItemsClientHost::give(game, stone_key, 2), Ok(()));
        assert_eq!(game.inventory[1].as_ref().map(|s| s.count), Some(2));
        let legacy_sent = sent(packets);
        assert_eq!(
            legacy_sent
                .iter()
                .filter(|p| p.as_str() == "minecraft:set_creative_mode_slot")
                .count(),
            1,
            "legacy give must sync only its own slot: {legacy_sent:?}"
        );

        // Items whose required features are not enabled on the remote connection must not emit
        // SetCreativeModeSlot (matching `send_creative_slot` / `handleCreativeModeItemAdd`).
        let mut gated_items = game.items().clone();
        std::sync::Arc::make_mut(&mut gated_items.items)
            .get_mut("minecraft:stone")
            .expect("stone item")
            .required_features = vec!["minecraft:redstone_experiments".into()];
        game.server_items = Some(std::sync::Arc::new(gated_items));
        game.inventory[1] = None;
        game.remote_synced();
        assert_eq!(ItemsClientHost::give_stack(game, &stack), Ok(None));
        assert!(
            sent(packets).is_empty(),
            "disabled-feature item must not emit SetCreativeModeSlot"
        );
        // Once the connection enables the feature, give_stack syncs immediately.
        game.remote.as_mut().unwrap().features = [
            "minecraft:vanilla".to_string(),
            "minecraft:redstone_experiments".to_string(),
        ]
        .into();
        game.inventory[1] = None;
        game.remote_synced();
        assert_eq!(ItemsClientHost::give_stack(game, &stack), Ok(None));
        let enabled_sent = sent(packets);
        assert_eq!(
            enabled_sent
                .iter()
                .filter(|p| p.as_str() == "minecraft:set_creative_mode_slot")
                .count(),
            1,
            "enabled-feature item must emit SetCreativeModeSlot: {enabled_sent:?}"
        );

        // Missing player is refused as Unavailable without sending anything.
        game.player = None;
        assert_eq!(
            ItemsClientHost::give_stack(game, &stack),
            Err(CreativeGiveError::Unavailable)
        );
        assert!(sent(packets).is_empty());
    });
}
