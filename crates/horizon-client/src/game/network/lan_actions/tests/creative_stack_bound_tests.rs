//! The count a creative stack is held to: vanilla's codec range (`ItemStack.CODEC`'s
//! `ExtraCodecs.intRange(1, 99)`) refuses 100, and a native mod's larger stack size raises it.

#[test]
fn the_creative_count_bound_is_99_unless_a_modded_stack_size_is_larger() {
    assert_eq!(super::creative_stack_limit(64), 99);
    assert_eq!(super::creative_stack_limit(150), 150);
}

#[test]
#[ignore = "daily"]
fn creative_drop_and_slot_packets_follow_world_features_and_the_guest_limit() {
    use crate::game::native_guest_turn_tests::with_guests;
    use horizon_client::{items::ItemStack, lan::guest::CREATIVE};
    use horizon_protocol::packets::play::{Serverbound, SetCreativeModeSlot};
    use std::sync::Arc;

    with_guests(|game| {
        let mut items = game.items().clone();
        Arc::make_mut(&mut items.items)
            .get_mut("minecraft:stone")
            .unwrap()
            .required_features = vec!["minecraft:redstone_experiments".into()];
        game.server_items = Some(Arc::new(items));
        let hub = &mut game.lan.as_mut().unwrap().hub;
        hub.guests.update(0, |guest| guest.game_mode = CREATIVE);
        let stone = ItemStack::new("minecraft:stone", 2);
        let item = hub.stack(&Some(stone.clone()));
        let packet = |slot| {
            Serverbound::SetCreativeModeSlot(SetCreativeModeSlot {
                slot,
                item: item.clone(),
            })
        };
        game.lan_guest_packet(12, packet(36));
        game.lan_guest_packet(12, packet(-1));
        assert_eq!(game.lan.as_ref().unwrap().hub.guests[0].menu_slot(36), None);
        assert!(game.dropped.is_empty());

        game.level.enabled_features = [
            "minecraft:vanilla".to_string(),
            "minecraft:redstone_experiments".to_string(),
        ]
        .into();
        game.lan_guest_packet(12, packet(36));
        assert_eq!(
            game.lan.as_ref().unwrap().hub.guests[0].menu_slot(36),
            Some(stone)
        );
        // The rejected throw did not spend a drop. The server independently
        // allows 74 packets, not the client's 64, irrespective of stack size.
        for _ in 0..75 {
            game.lan_guest_packet(12, packet(-1));
        }
        assert_eq!(game.dropped.len(), 74);
    });
}
