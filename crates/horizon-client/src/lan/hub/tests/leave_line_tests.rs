//! The "left the game" line goes to the players who see the leaving player when it leaves, as the
//! hide or the grant stands then, not as the last list sync left it; and the leaving player's
//! place in each viewer's hidden list goes with it.
use super::*;

fn told_left(rx: &std::sync::mpsc::Receiver<crate::lan::Out>) -> bool {
    sent(rx)
        .iter()
        .any(|packet| matches!(packet, C::SystemChat(_)))
}

fn alice_leaves(hub: &mut Hub) {
    let i = hub.guests.iter().position(|g| g.conn == 2).unwrap();
    hub.remove_guest(i, "");
}

#[test]
fn a_player_hidden_before_the_sync_leaves_without_a_line_to_those_it_is_hidden_from() {
    let (mut hub, rx) = hub_with_a_guest();
    let _alice = add_alice(&mut hub);
    // Hidden from level 0 by the time it leaves; no tick has synced the lists yet.
    hub.hidden.insert(2, 4);
    while rx.try_recv().is_ok() {}
    alice_leaves(&mut hub);
    assert!(!told_left(&rx));
}

#[test]
fn a_player_shown_again_before_the_sync_leaves_with_its_line() {
    let (mut hub, rx) = hub_with_a_guest();
    let _alice = add_alice(&mut hub);
    // Hidden once and shown again, not synced yet: the viewer's record still has it hidden.
    hub.guests.update(0, |g| {
        g.tab_hidden.insert(2);
    });
    while rx.try_recv().is_ok() {}
    alice_leaves(&mut hub);
    assert!(told_left(&rx));
    assert!(!hub.guests[0].tab_hidden.contains(&2));
}
