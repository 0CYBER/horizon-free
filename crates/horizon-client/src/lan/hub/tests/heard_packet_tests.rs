//! `serverbound_packet`: a listened packet is held for the game's ruling, in order, and the ruling
//! decides whether the hub handles it.
use super::pending_move_tests::*;
use super::*;

/// A guest at `(0, 64, 0)` with `inbox` waiting and a listener on its packets.
fn listening(inbox: Vec<S>) -> Hub {
    let mut hub = standing(false, inbox);
    hub.packets_listened = true;
    hub
}

fn sign_update() -> S {
    S::SignUpdate(play::SignUpdate {
        pos: [0, 64, 0],
        lines: [
            "hello".to_string(),
            String::new(),
            String::new(),
            String::new(),
        ],
        front: true,
    })
}

fn heard(events: &[HostEvent]) -> Vec<u32> {
    events
        .iter()
        .filter_map(|e| match e {
            HostEvent::PacketHeard(conn) => Some(*conn),
            _ => None,
        })
        .collect()
}

#[test]
fn a_packet_waits_for_the_ruling_and_the_next_is_asked_only_after_it() {
    let mut hub = listening(vec![walking(1.0), tick_end()]);
    let conn = hub.guests[0].conn;
    assert_eq!(heard(&drain(&mut hub)), [conn], "the first is held");
    assert!(hub.packets_paused());
    assert_eq!(
        hub.guests[0].position,
        [0.0, 64.0, 0.0],
        "nothing applied yet"
    );
    assert_eq!(hub.guests[0].inbox.len(), 1, "the second keeps its place");
    let (_, packet) = hub.heard_packet(conn).unwrap();
    assert!(matches!(packet, S::MovePlayerPos(p) if p.x == 1.0));
    hub.rule_packet(conn, true);
    assert!(hub.heard_packet(conn).is_none());
    // The passed packet is handled unasked, then the next one is held.
    assert_eq!(heard(&drain(&mut hub)), [conn]);
    assert_eq!(hub.guests[0].position, [1.0, 64.0, 0.0]);
    let (_, packet) = hub.heard_packet(conn).unwrap();
    assert!(matches!(packet, S::ClientTickEnd(_)));
}

/// `Minecraft.startUseItem` tries the main hand, then the off hand, in one client tick: a
/// listener ruling on the off-hand use hands it back to the same turn, not the next one
/// (#29184). The move behind both still waits.
#[test]
fn a_click_split_by_a_ruling_keeps_both_hands_in_the_same_turn() {
    let use_on = S::UseItemOn(play::UseItemOn {
        hand: 0,
        pos: [0, 64, 0],
        face: 1,
        cursor: [0.5, 1.0, 0.5],
        inside: false,
        world_border: false,
        sequence: 1,
    });
    let use_item = S::UseItem(play::UseItem {
        hand: 1,
        sequence: 2,
        yaw: 0.0,
        pitch: 0.0,
    });
    let mut hub = listening(vec![use_on, use_item, turned(30.0)]);
    let conn = hub.guests[0].conn;
    let handed = |events: &[HostEvent], what: fn(&S) -> bool| {
        events
            .iter()
            .any(|e| matches!(e, HostEvent::Packet(_, p) if what(p)))
    };
    assert_eq!(heard(&drain(&mut hub)), [conn], "the main hand is held");
    hub.rule_packet(conn, true);
    let events = drain(&mut hub);
    assert_eq!(heard(&events), [conn], "the off hand is held");
    assert!(
        handed(&events, |p| matches!(p, S::UseItemOn(_))),
        "the approved main hand was not handled"
    );
    hub.rule_packet(conn, true);
    let events = drain(&mut hub);
    assert!(
        handed(&events, |p| matches!(p, S::UseItem(_))),
        "the approved off hand waited for the next tick"
    );
    assert_eq!(
        hub.guests[0].inbox.len(),
        1,
        "the move behind the click did not wait"
    );
}

#[test]
fn a_cancelled_packet_is_dropped_and_the_ones_behind_it_go_on() {
    let mut hub = listening(vec![walking(1.0), turned(30.0)]);
    let conn = hub.guests[0].conn;
    assert_eq!(heard(&drain(&mut hub)), [conn]);
    hub.rule_packet(conn, false);
    assert_eq!(hub.guests[0].inbox.len(), 1);
    assert_eq!(heard(&drain(&mut hub)), [conn], "the turn is asked next");
    assert_eq!(
        hub.guests[0].position,
        [0.0, 64.0, 0.0],
        "the move never happened"
    );
    hub.rule_packet(conn, true);
    drain(&mut hub);
    assert_eq!(hub.guests[0].yaw, 30.0);
    assert_eq!(hub.guests[0].position, [0.0, 64.0, 0.0]);
}

#[test]
fn a_filtered_body_listener_holds_only_the_packets_it_selected() {
    let mut hub = standing(
        false,
        vec![walking(1.0), sign_update(), turned(30.0), tick_end()],
    );
    hub.body_packet_ids
        .push(horizon_protocol::ids::play::serverbound::SIGN_UPDATE);
    let conn = hub.guests[0].conn;
    let events = drain(&mut hub);
    assert_eq!(heard(&events), [conn], "the selected sign update is held");
    assert_eq!(
        hub.guests[0].position,
        [1.0, 64.0, 0.0],
        "the unselected move before it was handled in place"
    );
    assert_eq!(hub.guests[0].inbox.len(), 2);
    let (_, packet) = hub.heard_packet(conn).unwrap();
    assert!(matches!(packet, S::SignUpdate(_)));
    hub.rule_packet(conn, true);
    let events = drain(&mut hub);
    assert!(heard(&events).is_empty());
    assert_eq!(hub.guests[0].yaw, 30.0, "the unselected turn behind it ran");
    assert_eq!(hub.guests[0].inbox.len(), 0);
}

#[test]
fn with_no_listener_nothing_is_held() {
    let mut hub = standing(false, vec![walking(1.0), tick_end()]);
    assert!(heard(&drain(&mut hub)).is_empty());
    assert!(!hub.packets_paused());
    assert_eq!(hub.guests[0].position, [1.0, 64.0, 0.0]);
}

#[test]
fn a_ruling_for_nobody_changes_nothing() {
    let mut hub = listening(vec![walking(1.0)]);
    let conn = hub.guests[0].conn;
    hub.rule_packet(conn, true);
    hub.rule_packet(conn + 100, false);
    assert!(hub.heard_packet(conn).is_none());
    assert_eq!(hub.guests[0].inbox.len(), 1);
    // A ruling for another connection does not release the held packet.
    assert_eq!(heard(&drain(&mut hub)), [conn]);
    hub.rule_packet(conn + 100, true);
    assert!(hub.heard_packet(conn).is_some());
}

#[test]
fn a_packet_held_for_a_guest_who_left_is_dropped_with_its_ruling() {
    let mut hub = listening(vec![walking(1.0)]);
    let conn = hub.guests[0].conn;
    assert_eq!(heard(&drain(&mut hub)), [conn]);
    hub.guests.remove(0);
    assert!(hub.heard_packet(conn).is_none(), "no player to name");
    hub.rule_packet(conn, true);
    assert!(hub.guests.is_empty());
    assert!(hub.heard.is_none(), "the slot is free again");
}

#[test]
fn an_acknowledgement_kept_through_a_freeze_is_not_asked_of_the_listeners() {
    let mut hub = listening(vec![tick_end(), walking(1.0)]);
    let conn = hub.guests[0].conn;
    hub.keep_acknowledgements(0, &mut Vec::new());
    assert_eq!(hub.guests[0].inbox.len(), 1, "only the tick end is kept");
    // Kept again on the next frozen tick, it stays exempt.
    hub.keep_acknowledgements(0, &mut Vec::new());
    assert_eq!(hub.guests[0].inbox.len(), 1);
    assert!(
        heard(&drain(&mut hub)).is_empty(),
        "the kept packet is not held"
    );
    assert!(hub.heard_packet(conn).is_none());
    assert!(hub.guests[0].inbox.is_empty());
}

#[test]
fn a_chunk_miss_from_a_frozen_player_queues_the_column_again() {
    use horizon_protocol::chunk_ref::{self, Chunk, Message};
    let miss = Message::Miss(Chunk {
        x: 3,
        z: -2,
        hash: 7,
    });
    let mut capability = crate::lan::chunk_ref::Capability::default();
    capability.query(1);
    capability.receive(&chunk_ref::answer(&[7])).unwrap();
    let mut hub = standing(
        false,
        vec![S::CustomPayload(
            horizon_protocol::packets::configuration::CustomPayload {
                channel: chunk_ref::CHANNEL.into(),
                data: chunk_ref::encode(&miss),
            },
        )],
    );
    hub.guests.update(0, |g| {
        g.sender.chunk_holds = capability.holds();
        g.sent_chunks.insert((3, -2));
        g.referenced.insert((3, -2), 7);
    });
    hub.keep_acknowledgements(0, &mut Vec::new());
    assert!(!hub.guests[0].sent_chunks.contains(&(3, -2)));
    assert_eq!(hub.guests[0].chunk_queue.first(), Some(&(3, -2)));
}

#[test]
fn a_rewritten_packet_takes_the_place_of_the_held_one() {
    let mut hub = listening(vec![walking(1.0)]);
    let conn = hub.guests[0].conn;
    assert_eq!(heard(&drain(&mut hub)), [conn]);
    hub.replace_heard_packet(conn, walking(5.0));
    let (_, packet) = hub.heard_packet(conn).unwrap();
    assert!(matches!(packet, S::MovePlayerPos(p) if p.x == 5.0));
    // A replacement for a guest nothing is held for changes nothing.
    hub.replace_heard_packet(conn + 1, walking(9.0));
    let (_, packet) = hub.heard_packet(conn).unwrap();
    assert!(matches!(packet, S::MovePlayerPos(p) if p.x == 5.0));
}

#[test]
fn a_held_packet_goes_with_its_player_to_the_game_they_are_handed_to() {
    let keys = |flags| S::PlayerInput(play::PlayerInput { flags });
    let mut from = listening(vec![keys(1), keys(9)]);
    let conn = from.guests[0].conn;
    assert_eq!(heard(&drain(&mut from)), [conn]);
    // Something read before it hands the player to another game: the ruling finds nobody here.
    let moved = from.hand_guests(&[conn]);
    from.rule_packet(conn, true);
    let mut to = standing(false, vec![]);
    to.guests.take_rows();
    to.guests.extend(moved);
    assert_eq!(to.guests[0].inbox.len(), 2);
    drain(&mut to);
    assert_eq!(to.guests[0].input, 9, "both reports were handled, in order");
    // The game that let them go passes nothing unasked when they come back.
    let back = to.hand_guests(&[conn]);
    from.guests.extend(back);
    from.guests
        .update(0, |g| g.inbox.push_back(InboxItem::uncredited(keys(0))));
    assert_eq!(heard(&drain(&mut from)), [conn]);
}
