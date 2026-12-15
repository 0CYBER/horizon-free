//! `ServerGamePacketListenerImpl.handleUseItemOn` (26.3): the item is used on the block only while no teleport waits
//! for the client's acceptance (`awaitingPositionFromClient == null && level.mayInteract(player, pos)`); otherwise
//! nothing is used and the two blocks are sent back as they are. Needs prepared resources (`HORIZON_TEST_RESOURCES`).
use crate::game::lan_mobs::view_tests::game_of;
use crate::game::*;

#[test]
#[ignore = "daily"]
fn a_block_is_not_placed_while_a_teleport_waits_for_its_acceptance() {
    let mut resources = None;
    let (mut game, _received) = game_of(&mut resources, &[(2, "Placer", 4.5)]);
    game.tick_guests();
    let gi = {
        let host = game.lan.as_mut().unwrap();
        host.hub.update_guest(2, |g| {
            let selected = g.selected;
            g.inventory[selected] =
                Some(horizon_client::items::ItemStack::new("minecraft:stone", 4));
        });
        host.hub.guests.iter().position(|g| g.conn == 2).unwrap()
    };
    // On top of the floor (stone at y 99) one block east of the player, who stands at (4.5, 100, 8.5).
    let hit = Hit {
        pos: [5, 99, 8],
        face: [0, 1, 0],
        point: [5.5, 100.0, 8.5],
        inside: false,
    };
    let air = game.world.block(5, 100, 8);
    let await_teleport = |game: &mut Game, on: bool| {
        game.lan.as_mut().unwrap().hub.guests.update(gi, |g| {
            g.awaiting_teleport = on.then_some((7, g.position));
        });
    };
    await_teleport(&mut game, true);
    let _ = game.guest_use_item_on(2, gi, hit, Hand::Main);
    assert_eq!(
        game.world.block(5, 100, 8),
        air,
        "placed while a teleport waited for its acceptance"
    );
    // The acceptance behind the use in the same batch has cleared the state by the time the game handles the use: the
    // answer taken when the packet was read still refuses it.
    await_teleport(&mut game, false);
    game.lan
        .as_mut()
        .unwrap()
        .hub
        .guests
        .update(gi, |g| g.use_on_waiting = Some(true));
    let _ = game.guest_use_item_on(2, gi, hit, Hand::Main);
    assert_eq!(
        game.world.block(5, 100, 8),
        air,
        "placed although the use was read before the acceptance"
    );
    let _ = game.guest_use_item_on(2, gi, hit, Hand::Main);
    assert_ne!(
        game.world.block(5, 100, 8),
        air,
        "not placed once the teleport was accepted"
    );
}
