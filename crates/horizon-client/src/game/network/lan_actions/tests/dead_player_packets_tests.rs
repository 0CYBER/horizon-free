//! A dead player (on the death screen, `waitingForRespawn` in vanilla):
//! `ServerGamePacketListenerImpl` drops only the handlers behind
//! `hasClientLoaded`, runs the rest as for a living player, and answers a
//! container click by sending the menu again with no click made
//! (`handleContainerClick`'s `isDeadOrDying` branch).

use super::*;
use horizon_client::{containers::BlockEntity, items::ItemStack, signs::SignData};

#[test]
fn a_dead_players_gated_packets_are_dropped_and_the_rest_run() {
    use horizon_protocol::packets::custom_payload::CustomPayload;
    let dropped = [
        S::MovePlayerPos(play::MovePlayerPos {
            x: 0.0,
            y: 0.0,
            z: 0.0,
            flags: 0,
        }),
        S::MovePlayerPosRot(play::MovePlayerPosRot {
            x: 0.0,
            y: 0.0,
            z: 0.0,
            yaw: 0.0,
            pitch: 0.0,
            flags: 0,
        }),
        S::MovePlayerRot(play::MovePlayerRot {
            yaw: 0.0,
            pitch: 0.0,
            flags: 0,
        }),
        S::MovePlayerStatus(play::MovePlayerStatus { flags: 0 }),
        S::PlayerInput(play::PlayerInput { flags: 0 }),
        S::PlayerAction(play::PlayerAction {
            action: 0,
            pos: [0; 3],
            direction: 0,
            sequence: 0,
        }),
        S::UseItemOn(play::UseItemOn {
            hand: 0,
            pos: [0; 3],
            face: 1,
            cursor: [0.5, 1.0, 0.5],
            inside: false,
            world_border: false,
            sequence: 0,
        }),
        S::UseItem(play::UseItem {
            hand: 0,
            yaw: 0.0,
            pitch: 0.0,
            sequence: 0,
        }),
        S::Attack(play::Attack { id: 1 }),
        S::Interact(play::Interact {
            id: 1,
            hand: 0,
            location: [0.0; 3],
            secondary: false,
        }),
        S::PlayerCommand(play::PlayerCommand {
            id: 0,
            action: 1,
            data: 0,
        }),
        S::MoveVehicle(play::MoveVehicleRequest {
            position: [0.0; 3],
            yaw: 0.0,
            pitch: 0.0,
            on_ground: false,
        }),
        S::SpectatorAction(play::SpectatorAction { target: Some(1) }),
        // No vanilla handler: Horizon's own channels keep the gate (the
        // passage channel is answered before this table).
        S::CustomPayload(CustomPayload {
            channel: "test:channel".into(),
            data: Vec::new(),
        }),
    ];
    for packet in &dropped {
        assert_eq!(
            dead_guest_packet(packet),
            DeadGuestPacket::Drop,
            "{packet:?} runs while dead"
        );
    }

    let runs = [
        S::SetCarriedItem(play::SetCarriedItem { slot: 3 }),
        S::SetCreativeModeSlot(play::SetCreativeModeSlot {
            slot: -1,
            item: None,
        }),
        S::SignUpdate(play::SignUpdate {
            pos: [0; 3],
            lines: ["a", "", "", ""].map(String::from),
            front: true,
        }),
        S::PlaceRecipe(horizon_protocol::packets::recipes::PlaceRecipe {
            container: 0,
            recipe: 1,
            use_max: false,
        }),
        S::Punch(horizon_protocol::packets::Empty),
        S::PaddleBoat(play::PaddleBoat {
            left: true,
            right: false,
        }),
        S::ClientCommand(play::ClientCommand { action: 0 }),
        S::ChatCommand(play::ChatCommand {
            command: "spawn".into(),
        }),
        S::ContainerClose(play::ContainerClose { container: 0 }),
        S::RenameItem(play::RenameItem {
            name: "x".into(),
        }),
    ];
    for packet in &runs {
        assert_eq!(
            dead_guest_packet(packet),
            DeadGuestPacket::Run,
            "{packet:?} is dropped while dead"
        );
    }

    assert_eq!(
        dead_guest_packet(&S::ContainerClick(play::ContainerClick {
            container: 0,
            state: 0,
            slot: 0,
            button: 0,
            input: 0,
            changed: Vec::new(),
            carried: None,
        })),
        DeadGuestPacket::ResendMenu,
        "a dead player's container click is answered with the menu, no click"
    );
}

/// The four dead-player packets that used to vanish: the sign text the death
/// screen's editor close sends is saved, the hotbar slot change is kept, the
/// inventory click is answered with the inventory again and no click made,
/// and a gated packet (dropping the held item) still does nothing.
#[test]
#[ignore = "daily"]
fn a_dead_guests_sign_slot_and_menu_click_follow_vanilla() {
    crate::game::native_entity_refs::tests::with_game(|game| {
        crate::game::native_item_places::tests::open_to_lan(game);
        let mut player = crate::game::native_item_places::tests::guest(1);
        player.dead = true;
        player.health = 0.0;
        player.dimension = "minecraft:overworld".into();
        player.inventory[0] = Some(ItemStack::new("minecraft:stone", 8));
        let uuid = player.uuid;
        game.world.block_entities.insert(
            (1, 64, 1),
            BlockEntity::Sign(SignData {
                allowed_editor: Some(uuid),
                ..SignData::default()
            }),
        );
        let host = game.lan.as_mut().unwrap();
        host.hub.guests.push(player);
        host.play.entry(1).or_default();

        // handleSetCarriedItem: the slot change is kept through the death.
        game.lan_guest_packet(1, S::SetCarriedItem(play::SetCarriedItem { slot: 3 }));
        let guest = game.lan.as_ref().unwrap().hub.guest(1).unwrap();
        assert_eq!(guest.selected, 3, "the dead player's hotbar slot");

        // handleSignUpdate: the editor's removal sends the text, and it lands.
        game.lan_guest_packet(
            1,
            S::SignUpdate(play::SignUpdate {
                pos: [1, 64, 1],
                lines: ["dead hands", "", "", ""].map(String::from),
                front: true,
            }),
        );
        let Some(BlockEntity::Sign(sign)) = game.world.block_entities.get(&(1, 64, 1)) else {
            panic!("the sign is gone");
        };
        assert_eq!(sign.front.lines[0], "dead hands", "the dead player's text");

        // handleContainerClick: the inventory menu is sent again (its state
        // moves on) and the click itself changes nothing.
        let state = game.lan.as_ref().unwrap().hub.guest(1).unwrap().menu_state;
        game.lan_guest_packet(
            1,
            S::ContainerClick(play::ContainerClick {
                container: 0,
                state,
                slot: 36,
                button: 0,
                input: 0,
                changed: Vec::new(),
                carried: None,
            }),
        );
        let guest = game.lan.as_ref().unwrap().hub.guest(1).unwrap();
        assert_eq!(guest.menu_state, state + 1, "the menu was sent again");
        assert!(guest.carried.is_none(), "the click picked nothing up");
        assert_eq!(
            guest.inventory[0].as_ref().map(|s| s.count),
            Some(8),
            "the clicked slot kept its stack"
        );

        // handlePlayerAction is behind hasClientLoaded: a dead player drops
        // nothing.
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .guests
            .update_connection(1, |guest| {
                guest.inventory[3] = Some(ItemStack::new("minecraft:stone", 8));
            })
            .unwrap();
        game.lan_guest_packet(
            1,
            S::PlayerAction(play::PlayerAction {
                action: 4,
                pos: [0; 3],
                direction: 0,
                sequence: 0,
            }),
        );
        let guest = game.lan.as_ref().unwrap().hub.guest(1).unwrap();
        assert_eq!(
            guest.inventory[3].as_ref().map(|s| s.count),
            Some(8),
            "the dead player dropped the held stack"
        );
        assert!(game.dropped.is_empty(), "a dead player dropped an item");
    });
}

/// A dead creative player throwing a stack out of the creative screen
/// (`SetCreativeModeSlot` with a slot below 0) drops it from the body, as
/// vanilla does: `handleSetCreativeModeSlot` is not behind `hasClientLoaded`.
#[test]
#[ignore = "daily"]
fn a_dead_creative_guest_throws_a_stack_out_of_the_creative_screen() {
    crate::game::native_entity_refs::tests::with_game(|game| {
        crate::game::native_item_places::tests::open_to_lan(game);
        let mut player = crate::game::native_item_places::tests::guest(1);
        player.dead = true;
        player.health = 0.0;
        player.dimension = "minecraft:overworld".into();
        player.game_mode = horizon_client::lan::guest::CREATIVE;
        let item = {
            let host = game.lan.as_mut().unwrap();
            let item = host.hub.stack(&Some(ItemStack::new("minecraft:stone", 2)));
            host.hub.guests.push(player);
            host.play.entry(1).or_default();
            item
        };
        game.lan_guest_packet(
            1,
            S::SetCreativeModeSlot(play::SetCreativeModeSlot {
                slot: -1,
                item: item.clone(),
            }),
        );
        assert_eq!(game.dropped.len(), 1);
        let dropped = game.dropped.last().unwrap();
        assert_eq!(&*dropped.stack.item, "minecraft:stone");
        assert_eq!(dropped.stack.count, 2);

        let index = game.guest_index(1).unwrap();
        for _ in 0..20 {
            game.guest_tick_death(index);
        }
        let guest = game.lan.as_ref().unwrap().hub.guest(1).unwrap();
        assert_eq!(guest.death_time, 20);
        assert!(!guest.body_present());
        assert_eq!(game.dropped.len(), 1);

        // The second throw is after the twentieth death tick removed the body.
        game.lan_guest_packet(
            1,
            S::SetCreativeModeSlot(play::SetCreativeModeSlot {
                slot: -1,
                item: item.clone(),
            }),
        );
        assert_eq!(game.dropped.len(), 2);
        let dropped = game.dropped.last().unwrap();
        assert_eq!(&*dropped.stack.item, "minecraft:stone");
        assert_eq!(dropped.stack.count, 2);
    });
}
