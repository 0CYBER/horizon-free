//! Hidden (`player_hide` / `player_hide_node`) players must not leak through advancement or
//! death broadcasts, and viewers who cannot see them must not see them as attackable targets.
use super::*;
use crate::scoreboard::{Scoreboard, Visibility, death_message_reaches};

fn add_named_guest(
    hub: &mut Hub,
    conn: u32,
    name: &str,
    permission: u8,
) -> std::sync::mpsc::Receiver<crate::lan::Out> {
    let (tx, rx) = std::sync::mpsc::channel();
    let mut guest = Guest::new(
        Joined {
            conn,
            uuid: u128::from(conn),
            name: name.into(),
            properties: Vec::new(),
            info: horizon_protocol::packets::configuration::ClientInformation::new(8),
            brand: "vanilla".into(),
            sender: PlayerSender::new(tx, Arc::default()),
            latency: Arc::default(),
            address: "127.0.0.1:25565".parse().unwrap(),
            expected: false,
        },
        conn as i32,
        [0.5, 64.0, 0.5],
        8,
    );
    guest.placed = true;
    guest.permission = permission;
    guest.dimension = "minecraft:overworld".into();
    hub.guests.push(guest);
    rx
}

fn received_system_chat(rx: &std::sync::mpsc::Receiver<crate::lan::Out>) -> bool {
    sent(rx)
        .iter()
        .any(|packet| matches!(packet, C::SystemChat(_)))
}

fn drain(rxs: &[&std::sync::mpsc::Receiver<crate::lan::Out>]) {
    for rx in rxs {
        while rx.try_recv().is_ok() {}
    }
}

#[test]
fn hidden_advancement_broadcast_only_reaches_actor_and_seeing_viewers() {
    let (mut hub, normal_rx) = hub_with_a_guest();
    let alice_rx = add_alice(&mut hub);
    let staff_rx = add_named_guest(&mut hub, 3, "Staff", 3);
    let node_rx = add_named_guest(&mut hub, 4, "NodeViewer", 0);
    let msg = horizon_core::nbt::Tag::String("Alice has made the advancement [Stone Age]".into());

    // 1. Level-based hide (`player_hide` at level 3): Alice and Staff receive it; normal & node_viewer do not.
    hub.hidden.insert(2, 3);
    drain(&[&normal_rx, &alice_rx, &staff_rx, &node_rx]);
    hub.system_message_about(2, msg.clone(), |_| true);
    assert!(
        received_system_chat(&alice_rx),
        "hidden player sees own advancement"
    );
    assert!(
        received_system_chat(&staff_rx),
        "staff above hide level sees advancement"
    );
    assert!(
        !received_system_chat(&normal_rx),
        "normal viewer must not see hidden advancement"
    );
    assert!(
        !received_system_chat(&node_rx),
        "ungranted level-0 viewer must not see hidden advancement"
    );

    // 2. Node-based hide (`player_hide_node` at Hub::NODE_HIDDEN): Alice and NodeViewer (granted) see it; Staff & normal do not.
    hub.hidden.insert(2, Hub::NODE_HIDDEN);
    hub.update_guest(4, |g| {
        let mut sees = FxHashSet::default();
        sees.insert(2);
        g.tracker.set_sees_hidden(sees);
    });
    drain(&[&normal_rx, &alice_rx, &staff_rx, &node_rx]);
    hub.system_message_about(2, msg.clone(), |_| true);
    assert!(
        received_system_chat(&alice_rx),
        "node-hidden player sees own advancement"
    );
    assert!(
        received_system_chat(&node_rx),
        "node-granted viewer sees advancement"
    );
    assert!(
        !received_system_chat(&normal_rx),
        "normal viewer must not see node-hidden advancement"
    );
    assert!(
        !received_system_chat(&staff_rx),
        "op without node grant must not see node-hidden advancement"
    );

    // 3. Unhidden control: every placed guest receives it.
    hub.hidden.remove(&2);
    drain(&[&normal_rx, &alice_rx, &staff_rx, &node_rx]);
    hub.system_message_about(2, msg, |_| true);
    assert!(received_system_chat(&alice_rx));
    assert!(received_system_chat(&normal_rx));
    assert!(received_system_chat(&staff_rx));
    assert!(received_system_chat(&node_rx));
}

#[test]
fn hidden_death_broadcast_respects_both_vanish_and_team_visibility() {
    let (mut hub, normal_rx) = hub_with_a_guest();
    let alice_rx = add_alice(&mut hub);
    let staff_other_rx = add_named_guest(&mut hub, 3, "StaffOther", 3);
    let staff_teammate_rx = add_named_guest(&mut hub, 4, "StaffTeam", 3);

    let mut board = Scoreboard::default();
    let team = board.add_team("red");
    team.death_message_visibility = Visibility::HideForOwnTeam;
    board.add_to_team("Alice", "red");
    board.add_to_team("StaffTeam", "red");

    let msg = horizon_core::nbt::Tag::String("Alice fell from a high place".into());

    // Hidden at level 3 with HideForOwnTeam: StaffOther sees it, normal cannot see Alice,
    // and StaffTeam is excluded by scoreboard team visibility.
    hub.hidden.insert(2, 3);
    drain(&[&normal_rx, &alice_rx, &staff_other_rx, &staff_teammate_rx]);
    hub.system_message_about(2, msg.clone(), |other| {
        death_message_reaches(&board, "Alice", other)
    });
    assert!(
        received_system_chat(&staff_other_rx),
        "seeing viewer outside team receives death"
    );
    assert!(
        !received_system_chat(&normal_rx),
        "normal viewer must not receive hidden player death"
    );
    assert!(
        !received_system_chat(&staff_teammate_rx),
        "teammate excluded by HideForOwnTeam"
    );
    assert!(
        !received_system_chat(&alice_rx),
        "HideForOwnTeam also hides from own team"
    );

    // With Visibility::Always, Alice herself and StaffOther/StaffTeam hear it; normal still does not.
    board
        .teams
        .iter_mut()
        .find(|t| t.name == "red")
        .unwrap()
        .death_message_visibility = Visibility::Always;
    drain(&[&normal_rx, &alice_rx, &staff_other_rx, &staff_teammate_rx]);
    hub.system_message_about(2, msg.clone(), |other| {
        death_message_reaches(&board, "Alice", other)
    });
    assert!(
        received_system_chat(&alice_rx),
        "hidden player receives own death under Always"
    );
    assert!(received_system_chat(&staff_other_rx));
    assert!(received_system_chat(&staff_teammate_rx));
    assert!(
        !received_system_chat(&normal_rx),
        "normal viewer still must not receive hidden death"
    );

    // Unhidden control: normal viewer receives it again.
    hub.hidden.remove(&2);
    drain(&[&normal_rx, &alice_rx, &staff_other_rx, &staff_teammate_rx]);
    hub.system_message_about(2, msg, |other| {
        death_message_reaches(&board, "Alice", other)
    });
    assert!(received_system_chat(&normal_rx));
    assert!(received_system_chat(&staff_other_rx));
}

#[test]
fn viewer_sees_guest_blocks_unseen_hidden_and_entity_hidden_targets() {
    let (mut hub, _normal_rx) = hub_with_a_guest();
    let _alice_rx = add_alice(&mut hub);
    let _staff_rx = add_named_guest(&mut hub, 3, "Staff", 3);
    let _node_rx = add_named_guest(&mut hub, 4, "NodeViewer", 0);

    // Unhidden: everyone sees Alice.
    assert!(hub.viewer_sees_guest(hub.guest(1).unwrap(), hub.guest(2).unwrap()));
    assert!(hub.viewer_sees_guest(hub.guest(3).unwrap(), hub.guest(2).unwrap()));

    // Level-hidden at 3: normal (0) cannot see Alice; Staff (3) can.
    hub.hidden.insert(2, 3);
    assert!(!hub.viewer_sees_guest(hub.guest(1).unwrap(), hub.guest(2).unwrap()));
    assert!(hub.viewer_sees_guest(hub.guest(3).unwrap(), hub.guest(2).unwrap()));

    // Node-hidden: only granted NodeViewer sees Alice.
    hub.hidden.insert(2, Hub::NODE_HIDDEN);
    hub.update_guest(4, |g| {
        let mut sees = FxHashSet::default();
        sees.insert(2);
        g.tracker.set_sees_hidden(sees);
    });
    assert!(!hub.viewer_sees_guest(hub.guest(1).unwrap(), hub.guest(2).unwrap()));
    assert!(!hub.viewer_sees_guest(hub.guest(3).unwrap(), hub.guest(2).unwrap()));
    assert!(hub.viewer_sees_guest(hub.guest(4).unwrap(), hub.guest(2).unwrap()));

    // Per-viewer entity hiding (`entity_set_visible_to(false)`) also blocks sight.
    hub.hidden.remove(&2);
    assert_eq!(hub.set_entity_hidden_from(1, 2, true), Some(true));
    assert!(!hub.viewer_sees_guest(hub.guest(1).unwrap(), hub.guest(2).unwrap()));
    assert!(hub.viewer_sees_guest(hub.guest(3).unwrap(), hub.guest(2).unwrap()));
}
