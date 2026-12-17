use horizon_client::{entities::ItemEntity, items::ItemStack, lan::entity::States, mobs::Mob};
use horizon_core::geometry::Vec3;
use horizon_protocol::entity_data::{Value, serializer};

/// Host `lan_entities` emits `Entity.DATA_NO_GRAVITY` (index 5) with a `false` default
/// for both mobs and dropped items, and `/data merge` toggling `NoGravity` on an item
/// marks `needs_sync` so idle-tracking does not skip it.
#[test]
#[ignore = "daily"]
fn host_syncs_no_gravity_for_mobs_and_dropped_items() {
    crate::game::native_guest_turn_tests::with_guests(|game| {
        let pig_type = game.res.mob_types().get("minecraft:pig").unwrap().clone();
        let mob_id = 500u32;
        let mut pig = Mob::new(mob_id, pig_type, Vec3::new(0.5, 70.0, 0.5), 0.0);
        pig.no_gravity = true;
        game.mobs.push(pig);

        let item_id = 501u32;
        let mut item = ItemEntity::new(
            item_id,
            ItemStack::new("minecraft:stone", 1),
            Vec3::new(1.5, 70.0, 0.5),
            Vec3::ZERO,
            0.0,
        );
        item.no_gravity = true;
        game.dropped.push(item);

        let mut states = States::default();
        game.lan_entities(&mut states, false, 0, None);
        let mob_state = states
            .as_slice()
            .iter()
            .find(|e| e.id == mob_id as i32)
            .expect("pig state");
        let item_state = states
            .as_slice()
            .iter()
            .find(|e| e.id == item_id as i32)
            .expect("item state");
        assert!(
            mob_state
                .meta
                .contains(&(5, serializer::BOOLEAN, Value::Bool(true)))
        );
        assert!(
            mob_state
                .defaults
                .contains(&(5, serializer::BOOLEAN, Value::Bool(false)))
        );
        assert!(
            item_state
                .meta
                .contains(&(5, serializer::BOOLEAN, Value::Bool(true)))
        );
        assert!(
            item_state
                .defaults
                .contains(&(5, serializer::BOOLEAN, Value::Bool(false)))
        );

        // Clearing the flag omits index 5 from `meta` while keeping the `false` default
        // so `ServerEntity` sends the reset packet.
        game.mobs
            .iter_mut()
            .find(|m| m.id == mob_id)
            .unwrap()
            .no_gravity = false;
        game.dropped
            .iter_mut()
            .find(|d| d.id == item_id)
            .unwrap()
            .needs_sync = false;
        game.set_allow_commands(true);
        let _ =
            game.run_command("data merge entity @e[type=minecraft:item,limit=1] {NoGravity:0b}");
        let updated_item = game.dropped.iter().find(|d| d.id == item_id).unwrap();
        assert!(!updated_item.no_gravity);
        assert!(
            updated_item.needs_sync,
            "changing NoGravity marks the item dirty so idle-tracking does not skip it"
        );

        game.lan_entities(&mut states, false, 0, None);
        let mob_state = states
            .as_slice()
            .iter()
            .find(|e| e.id == mob_id as i32)
            .expect("pig state");
        let item_state = states
            .as_slice()
            .iter()
            .find(|e| e.id == item_id as i32)
            .expect("item state");
        assert!(!mob_state.meta.iter().any(|(i, _, _)| *i == 5));
        assert!(
            mob_state
                .defaults
                .contains(&(5, serializer::BOOLEAN, Value::Bool(false)))
        );
        assert!(!item_state.meta.iter().any(|(i, _, _)| *i == 5));
        assert!(
            item_state
                .defaults
                .contains(&(5, serializer::BOOLEAN, Value::Bool(false)))
        );
    });
}
