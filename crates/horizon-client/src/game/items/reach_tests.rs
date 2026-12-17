//! Live interaction range attribute tests: mid-tick modifier changes take effect immediately
//! for block/entity pick, menu validity, and attack/interaction reach checks.
use super::*;
use crate::game::lan_actions::guest_within_entity_range;
use horizon_client::{
    lan::{Joined, PlayerSender, guest::Guest},
    mobs::Mob,
    motion::PlayerMotion,
};
use horizon_core::geometry::Vec3;
use horizon_protocol::packets::configuration::ClientInformation;
use std::sync::{Arc, atomic::AtomicI32, mpsc};

#[test]
#[ignore = "daily"]
fn live_interaction_range_modifiers_take_effect_immediately_mid_tick() {
    let mut resources = None;
    let mut game = crate::game::game_tests::tests::server_game(&mut resources);
    // Defaults when no player body is present: survival 4.5 / 3.0, creative 5.0 / 5.0.
    game.player = None;
    game.creative = false;
    assert_eq!(game.block_interaction_range(), 4.5);
    assert_eq!(game.entity_interaction_range(), 3.0);
    game.creative = true;
    assert_eq!(game.block_interaction_range(), 5.0);
    assert_eq!(game.entity_interaction_range(), 5.0);

    // Live player body in survival at (8.5, 64.0, 2.5) looking along +z.
    game.creative = false;
    game.yaw = 0.0;
    game.pitch = 0.0;
    game.player =
        Some(PlayerMotion::new(game.motion, Vec3::new(8.5, 64.0, 2.5)).expect("a player"));
    assert_eq!(game.block_interaction_range(), 4.5);
    assert_eq!(game.entity_interaction_range(), 3.0);

    // Stone block at (8, 65, 9) is 6.5 blocks from eye z=2.5: outside survival 4.5,
    // inside 8.5 when a +4.0 modifier is added mid-tick.
    let stone = game
        .pack
        .assets
        .registry
        .default_state("minecraft:stone")
        .unwrap();
    let table = game
        .pack
        .assets
        .registry
        .default_state("minecraft:crafting_table")
        .unwrap();
    game.world.set(8, 65, 9, stone).unwrap();
    game.world.set(8, 65, 14, table).unwrap();

    assert!(game.pick().is_none());
    game.player
        .as_mut()
        .unwrap()
        .set_modifier(
            "minecraft:block_interaction_range",
            "test:block_reach",
            4.0,
            "add_value",
            true,
        )
        .unwrap();
    assert_eq!(game.block_interaction_range(), 8.5);
    assert_eq!(game.pick().map(|h| h.pos), Some([8, 65, 9]));

    // Crafting table menu at (8, 65, 14) is 11.5 blocks away: stays open under 8.5 + 4.0,
    // and closes immediately once the modifier is removed (4.5 + 4.0 = 8.5).
    game.craft_size = 3;
    game.craft_table = Some([8, 65, 14]);
    game.screen = Screen::Inventory;
    game.tick_craft_table();
    assert_eq!(game.craft_size, 3);
    assert_eq!(game.craft_table, Some([8, 65, 14]));

    game.player
        .as_mut()
        .unwrap()
        .set_modifier(
            "minecraft:block_interaction_range",
            "test:block_reach",
            4.0,
            "add_value",
            false,
        )
        .unwrap();
    assert_eq!(game.block_interaction_range(), 4.5);
    assert!(game.pick().is_none());
    game.tick_craft_table();
    assert_eq!(game.craft_table, None);
    assert!(game.screen == Screen::Playing);

    // Clear the stone block so the ray reaches the cow at (8.5, 64.5, 10.0) (~7.05 blocks
    // from eye z=2.5, y=65.62 inside cow y in [64.5, 65.9]: outside survival entity_reach
    // 3.0 and outside 3.0 + 3.0 = 6.0).
    let air = game.res.facts().air;
    game.world.set(8, 65, 9, air).unwrap();
    let cow_kind = game.res.mob_types().get("minecraft:cow").unwrap().clone();
    let cow_id = 42u32;
    game.mobs
        .push(Mob::new(cow_id, cow_kind, Vec3::new(8.5, 64.5, 10.0), 0.0));
    let bounds = game.mobs[0].bounds();

    assert!(game.mob_hit().is_none());
    assert!(!game.within_entity_range(cow_id as i32));
    assert!(!game.within_attack_range(&bounds));
    assert!(!game.within_entity_interaction_range(&bounds, 3.0));

    game.player
        .as_mut()
        .unwrap()
        .set_modifier(
            "minecraft:entity_interaction_range",
            "test:entity_reach",
            5.0,
            "add_value",
            true,
        )
        .unwrap();
    assert_eq!(game.entity_interaction_range(), 8.0);
    assert_eq!(
        game.mob_hit().map(|(i, _, _)| game.mobs[i].id),
        Some(cow_id)
    );
    assert!(game.within_entity_range(cow_id as i32));
    assert!(game.within_attack_range(&bounds));
    assert!(game.within_entity_interaction_range(&bounds, 3.0));

    game.player
        .as_mut()
        .unwrap()
        .set_modifier(
            "minecraft:entity_interaction_range",
            "test:entity_reach",
            5.0,
            "add_value",
            false,
        )
        .unwrap();
    assert_eq!(game.entity_interaction_range(), 3.0);
    assert!(game.mob_hit().is_none());
    assert!(!game.within_entity_range(cow_id as i32));
    assert!(!game.within_attack_range(&bounds));
    assert!(!game.within_entity_interaction_range(&bounds, 3.0));

    // Guest menu/block/entity reach checks also read the guest's live attributes.
    let (tx, _rx) = mpsc::channel();
    let mut guest = Guest::new(
        Joined {
            conn: 9,
            uuid: 9,
            name: "LiveReachGuest".into(),
            properties: Vec::new(),
            info: ClientInformation::new(9),
            brand: "test".into(),
            sender: PlayerSender::new(tx, Arc::default()),
            latency: Arc::new(AtomicI32::new(0)),
            address: "127.0.0.1:25565".parse().unwrap(),
            expected: false,
        },
        9,
        [8.5, 64.0, 2.5],
        0,
    );
    let mut guest_motion =
        PlayerMotion::new(game.motion, Vec3::new(8.5, 64.0, 2.5)).expect("guest motion");
    guest_motion
        .set_modifier(
            "minecraft:block_interaction_range",
            "test:guest_block_reach",
            4.0,
            "add_value",
            true,
        )
        .unwrap();
    guest_motion
        .set_modifier(
            "minecraft:entity_interaction_range",
            "test:guest_entity_reach",
            5.0,
            "add_value",
            true,
        )
        .unwrap();
    guest.motion = Some(Box::new(guest_motion));
    // A menu check can run before the guest's next player tick.
    guest.change_game_mode(1);
    assert!(guest.within_block_range([8, 65, 15], 4.0));
    assert_eq!(guest.entity_interaction_range(), 10.0);
    guest.change_game_mode(0);
    assert!(!guest.within_block_range([8, 65, 15], 4.0));
    assert_eq!(guest.entity_interaction_range(), 8.0);
    assert!(guest.within_block_range([8, 65, 14], 4.0));
    assert!(guest_within_entity_range(&guest, &bounds, 3.0));

    let motion = guest.motion.as_mut().unwrap();
    motion
        .set_modifier(
            "minecraft:block_interaction_range",
            "test:guest_block_reach",
            4.0,
            "add_value",
            false,
        )
        .unwrap();
    motion
        .set_modifier(
            "minecraft:entity_interaction_range",
            "test:guest_entity_reach",
            5.0,
            "add_value",
            false,
        )
        .unwrap();
    assert!(!guest.within_block_range([8, 65, 14], 4.0));
    assert!(!guest_within_entity_range(&guest, &bounds, 3.0));
}
