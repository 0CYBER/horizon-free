//! The "left the game" line goes to the players who see the leaving player when it leaves, as the
//! hide or the grant stands then, not as the last list sync left it; and the leaving player's
//! entry and entity go only from those who had them.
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
    hub.set_hidden(2, Some(4));
    while rx.try_recv().is_ok() {}
    alice_leaves(&mut hub);
    assert!(!told_left(&rx));
}

#[test]
fn a_player_shown_again_before_the_sync_leaves_with_its_line() {
    let (mut hub, rx) = hub_with_a_guest();
    let _alice = add_alice(&mut hub);
    // Hidden once and shown again, not synced yet: the viewer's list still lacks it.
    hub.set_hidden(2, Some(4));
    hub.publish_roster();
    hub.sync_tab_lists();
    hub.set_hidden(2, None);
    while rx.try_recv().is_ok() {}
    alice_leaves(&mut hub);
    assert!(told_left(&rx));
}

#[test]
fn a_hidden_player_leaves_without_a_trace_for_those_it_is_hidden_from() {
    let (mut hub, rx) = hub_with_a_guest();
    let _alice = add_alice(&mut hub);
    hub.set_hidden(2, Some(4));
    hub.publish_roster();
    hub.sync_tab_lists();
    while rx.try_recv().is_ok() {}
    alice_leaves(&mut hub);
    assert!(!sent(&rx).iter().any(|packet| matches!(
        packet,
        C::PlayerInfoRemove(_) | C::RemoveEntities(_) | C::SystemChat(_)
    )));
}

fn vanish(hub: &mut Hub, name: &str) {
    let node = mod_api::PermissionNode::new(name, mod_api::PermissionValueType::Boolean);
    assert!(hub.set_node_hidden(2, Some(node)));
}

#[test]
fn a_vanished_players_horn_is_not_heard() {
    let (mut hub, rx) = hub_with_a_guest();
    let _alice = add_alice(&mut hub);
    vanish(&mut hub, "staff-tools.vanish.see");
    hub.guests.update(0, |g| g.position = [0.0; 3]);
    let sound = crate::audio::CapturedSound {
        event: "fixture:horn".into(),
        fixed_range: None,
        position: [0.0; 3],
        volume: 1.0,
        pitch: 1.0,
        source: 6,
        entity: Some(hub.guests[1].entity_id as u32),
        except_entity: None,
    };
    while rx.try_recv().is_ok() {}
    hub.captured_sound(&sound, Some(2));
    assert!(sent(&rx).is_empty());
}

/// A viewer's removals of an entry and of entities.
fn removals(rx: &std::sync::mpsc::Receiver<crate::lan::Out>) -> (usize, usize) {
    let packets = sent(rx);
    let count = |pick: fn(&C) -> bool| packets.iter().filter(|p| pick(p)).count();
    (
        count(|p| matches!(p, C::PlayerInfoRemove(_))),
        count(|p| matches!(p, C::RemoveEntities(_))),
    )
}

/// Vanished and gone before a sync: those who had the entry lose it and the entity, once.
#[test]
fn a_staff_member_who_vanishes_and_leaves_before_the_sync_is_taken_off_the_lists() {
    let (mut hub, rx) = hub_with_a_guest();
    let mut region = hub.region_shell();
    let far = add_alice(&mut region);
    region.guests.update(0, |g| (g.conn, g.uuid) = (3, 3));
    hub.guests.update(0, |g| g.placed = true);
    let _alice = add_alice(&mut hub);
    for hub in [&mut hub, &mut region] {
        hub.publish_roster();
    }
    for hub in [&mut hub, &mut region] {
        hub.sync_tab_lists();
    }
    vanish(&mut hub, "staff-tools.vanish.see");
    while rx.try_recv().is_ok() || far.try_recv().is_ok() {}
    alice_leaves(&mut hub);
    assert_eq!(removals(&rx), (1, 1));
    region.sync_shared_names();
    region.sync_tab_lists();
    // No region tracks another's players.
    assert_eq!(removals(&far), (1, 0));
    for hub in [&mut hub, &mut region] {
        hub.sync_tab_lists();
    }
    assert_eq!((removals(&rx), removals(&far)), ((0, 0), (0, 0)));
}
