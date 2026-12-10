//! Where the hub sends a player's command tree on its own (PlayerList.sendPlayerPermissionLevel):
//! right after the operator-level entity event, and on a join before the recipe book, held
//! arrivals included. Only a game that gates mod commands by permission node defers it.
use super::pending_move_tests::with_input_context;
use super::*;
use horizon_protocol::ids::play::clientbound;

/// The packet ids guest 0 was sent, with the operator-level entity event as `LEVEL`.
fn sent_ids(rx: &std::sync::mpsc::Receiver<crate::lan::Out>) -> Vec<i32> {
    let mut ids = Vec::new();
    while let Ok(out) = rx.try_recv() {
        let bodies = match out {
            crate::lan::Out::Packet(body) => vec![body],
            crate::lan::Out::Packets(bodies) => bodies,
            crate::lan::Out::Disconnect(_) => continue,
        };
        for body in bodies {
            let Ok(id) = horizon_protocol::buf::Reader::new(&body).varint() else {
                continue;
            };
            let level = id == clientbound::ENTITY_EVENT
                && body.last().is_some_and(|event| (24..=28).contains(event));
            ids.push(if level { LEVEL } else { id });
        }
    }
    ids
}

const LEVEL: i32 = -1;

fn position(ids: &[i32], id: i32) -> usize {
    ids.iter()
        .position(|sent| *sent == id)
        .unwrap_or_else(|| panic!("packet {id} not sent: {ids:?}"))
}

fn assert_join_order(ids: &[i32]) {
    let level = position(ids, LEVEL);
    assert_eq!(ids.get(level + 1), Some(&clientbound::COMMANDS), "{ids:?}");
    assert!(
        position(ids, clientbound::COMMANDS) < position(ids, clientbound::RECIPE_BOOK_SETTINGS)
    );
}

#[test]
fn a_join_sends_the_tree_after_the_level_event_and_before_the_recipe_book() {
    let (mut hub, rx) = hub_with_a_guest();
    while rx.try_recv().is_ok() {}
    hub.guests.update(0, |g| g.placed = false);
    with_input_context(|ctx| hub.place_new_player(1, ctx));
    assert_join_order(&sent_ids(&rx));
}

#[test]
fn a_held_arrival_gets_its_tree_at_the_join_too() {
    let (mut hub, rx) = hub_with_a_guest();
    while rx.try_recv().is_ok() {}
    hub.guests.update(0, |g| {
        g.placed = false;
        g.expected = true;
    });
    with_input_context(|ctx| hub.place_new_player(1, ctx));
    assert!(hub.guests[0].held);
    assert_join_order(&sent_ids(&rx));
}
