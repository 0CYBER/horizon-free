//! `ItemInHandRenderer.tick` re-equips a hand whose stack is not the one it shows: a stack
//! the server sends after a use vanilla's client ran itself (a snowball's throw) matches what
//! that client already holds, but one sent after a use it ran to no effect (a fire charge a
//! plugin throws from the air) does not, and the hand dips.
use crate::game::{Game, native_entity_refs::tests::with_game};
use horizon_client::first_person::Hand;
use super::tests::{connect_menu_test, spawn_menu_test};
use horizon_protocol::{
    item::Stack,
    packets::play::{Clientbound as C, SetPlayerInventory},
};

fn set_slot(game: &mut Game<'_>, item: &str, count: i32) {
    let stack = Some(Stack::new(game.item_id(item), count));
    game.handle_packet(C::SetPlayerInventory(SetPlayerInventory {
        slot: 0,
        item: stack,
    }))
    .unwrap();
}

/// The main hand's height after the server takes one of `item` from a held stack of 16
/// following a use, two ticks on.
fn height_after_use(game: &mut Game<'_>, item: &str) -> f32 {
    set_slot(game, item, 16);
    game.selected = 0;
    for _ in 0..20 {
        game.tick_hand();
    }
    assert_eq!(game.heights.main, 1.0, "{item} settles up");
    game.remote_use_item(Hand::Main);
    set_slot(game, item, 15);
    game.tick_hand();
    game.tick_hand();
    game.heights.main
}

#[test]
#[ignore = "daily"]
fn a_server_taken_stack_dips_the_hand_only_after_a_use_the_client_did_not_run() {
    with_game(|game| {
        let _connection = connect_menu_test(game);
        spawn_menu_test(game);
        assert!(height_after_use(game, "minecraft:fire_charge") < 1.0);
        assert_eq!(height_after_use(game, "minecraft:snowball"), 1.0);
    });
}
