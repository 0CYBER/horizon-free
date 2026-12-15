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
    let node = mod_api::PermissionNode::new("staff.see", mod_api::PermissionValueType::Boolean);
    assert!(hub.set_node_hidden(2, Some(node)));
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
    assert!(hub.set_node_hidden(2, None));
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
    let node = mod_api::PermissionNode::new("staff.see", mod_api::PermissionValueType::Boolean);
    assert!(hub.set_node_hidden(2, Some(node)));
    hub.update_guest(4, |g| {
        let mut sees = FxHashSet::default();
        sees.insert(2);
        g.tracker.set_sees_hidden(sees);
    });
    assert!(!hub.viewer_sees_guest(hub.guest(1).unwrap(), hub.guest(2).unwrap()));
    assert!(!hub.viewer_sees_guest(hub.guest(3).unwrap(), hub.guest(2).unwrap()));
    assert!(hub.viewer_sees_guest(hub.guest(4).unwrap(), hub.guest(2).unwrap()));

    // Per-viewer entity hiding (`entity_set_visible_to(false)`) also blocks sight.
    assert!(hub.set_node_hidden(2, None));
    assert_eq!(hub.set_entity_hidden_from(1, 2, true), Some(true));
    assert!(!hub.viewer_sees_guest(hub.guest(1).unwrap(), hub.guest(2).unwrap()));
    assert!(hub.viewer_sees_guest(hub.guest(3).unwrap(), hub.guest(2).unwrap()));
}

#[test]
fn cross_region_node_vanish_syncs_tab_list_and_completion_with_sees_hidden() {
    let (mut hub_c, _c_dummy_rx) = hub_with_a_guest();
    // Drop the default guest from hub_c so Region C holds only Staff (conn 2, uuid 2).
    let _ = hub_c.guests.remove(0);
    let _staff_rx = add_named_guest(&mut hub_c, 2, "Staff", 3);
    hub_c.publish_guest(&hub_c.guests[0]);

    let mut hub_a = hub_c.region_shell();
    let normal_rx = add_named_guest(&mut hub_a, 3, "Normal", 0);
    let staff_viewer_rx = add_named_guest(&mut hub_a, 4, "StaffViewer", 0);
    hub_a.publish_guest(&hub_a.guests[0]);
    hub_a.publish_guest(&hub_a.guests[1]);

    // Staff runs `/vanish` in Region C (`player_hide_node`).
    let node = mod_api::PermissionNode::new("staff.see", mod_api::PermissionValueType::Boolean);
    assert!(hub_c.set_node_hidden(2, Some(node.clone())));

    // Region A pulls shared names, refreshes local `sees_hidden`, and runs `sync_hidden`.
    assert!(
        hub_a.sync_shared_names(),
        "Region A must observe node_hidden change from Region C"
    );
    assert_eq!(hub_a.hidden.get(&2), Some(&Hub::NODE_HIDDEN));
    assert_eq!(hub_a.node_hidden.get(&2), Some(&node));
    hub_a.update_guest(4, |g| {
        let mut sees = FxHashSet::default();
        sees.insert(2);
        g.tracker.set_sees_hidden(sees);
    });
    drain(&[&normal_rx, &staff_viewer_rx]);
    hub_a.sync_hidden();

    let normal_packets = sent(&normal_rx);
    assert!(
        normal_packets
            .iter()
            .any(|p| matches!(p, C::PlayerInfoRemove(r) if r.uuids == vec![2])),
        "normal player in Region A must receive PlayerInfoRemove for vanished Staff in Region C"
    );
    assert!(hub_a.guest(3).unwrap().tab_hidden.contains(&2));
    assert!(
        !hub_a
            .roster_player_names(hub_a.guest(3).unwrap())
            .contains(&"Staff".to_owned()),
        "normal player in Region A must not see vanished Staff in cross-region tab completion"
    );

    let viewer_packets = sent(&staff_viewer_rx);
    assert!(
        !viewer_packets
            .iter()
            .any(|p| matches!(p, C::PlayerInfoRemove(r) if r.uuids.contains(&2))),
        "granted StaffViewer in Region A must keep seeing vanished Staff without removal"
    );
    assert!(!hub_a.guest(4).unwrap().tab_hidden.contains(&2));
    assert!(
        hub_a
            .roster_player_names(hub_a.guest(4).unwrap())
            .contains(&"Staff".to_owned()),
        "granted StaffViewer in Region A must still see vanished Staff in tab completion"
    );

    // Unvanishing from another region (e.g. after Staff moves to Region A) clears shared state.
    assert!(hub_a.set_node_hidden(2, None));
    hub_a.update_guest(4, |g| {
        g.tracker.set_sees_hidden(FxHashSet::default());
    });
    drain(&[&normal_rx, &staff_viewer_rx]);
    hub_a.sync_hidden();

    let unhide_packets = sent(&normal_rx);
    assert!(
        unhide_packets.iter().any(|p| matches!(
            p,
            C::PlayerInfoUpdate(u) if u.entries.iter().any(|e| e.uuid == 2)
        )),
        "normal player in Region A must receive PlayerInfoUpdate when Staff unvanishes"
    );
    assert!(!hub_a.guest(3).unwrap().tab_hidden.contains(&2));
    assert!(
        hub_a
            .roster_player_names(hub_a.guest(3).unwrap())
            .contains(&"Staff".to_owned()),
        "normal player in Region A must see Staff in tab completion again after unvanish"
    );
    assert!(hub_c.sync_shared_names());
    assert!(!hub_c.hidden.contains_key(&2));
    assert!(!hub_c.node_hidden.contains_key(&2));
}

#[test]
fn list_reply_for_includes_far_region_players_and_filters_hidden_for_viewers() {
    // Global server hub holds 0 local guests while players live in worker regions A and C.
    let (mut hub_server, _dummy_rx) = hub_with_a_guest();
    let _ = hub_server.guests.remove(0);

    let mut hub_a = hub_server.region_shell();
    let _alice_rx = add_named_guest(&mut hub_a, 10, "Alice", 0);
    let _normal_rx = add_named_guest(&mut hub_a, 11, "Normal", 0);
    hub_a.publish_guest(&hub_a.guests[0]);
    hub_a.publish_guest(&hub_a.guests[1]);

    let mut hub_c = hub_server.region_shell();
    let _staff_rx = add_named_guest(&mut hub_c, 12, "Staff", 3);
    let _bob_rx = add_named_guest(&mut hub_c, 13, "Bob", 0);
    hub_c.publish_guest(&hub_c.guests[0]);
    hub_c.publish_guest(&hub_c.guests[1]);

    let node = mod_api::PermissionNode::new("staff.see", mod_api::PermissionValueType::Boolean);
    assert!(hub_c.set_node_hidden(12, Some(node)));
    assert!(hub_server.sync_shared_names());
    assert!(hub_a.sync_shared_names());
    hub_a.update_guest(10, |g| {
        let mut sees = FxHashSet::default();
        sees.insert(12);
        g.tracker.set_sees_hidden(sees);
    });

    let list_count = |tag: &horizon_core::nbt::Tag| -> i32 {
        let Some(horizon_core::nbt::Tag::List(args)) = tag.get("with") else {
            panic!("expected list reply arguments");
        };
        let horizon_core::nbt::Tag::Int(count) = args[0] else {
            panic!("expected integer player count");
        };
        count
    };

    // Server console (viewer = None) sees all 4 players even with 0 local guests.
    assert_eq!(hub_server.online_count(), 0);
    let server_reply = hub_server.list_reply_for(None, false);
    assert_eq!(list_count(&server_reply), 4);
    assert_eq!(
        hub_server
            .visible_online_players(None)
            .into_iter()
            .map(|(_, n)| n)
            .collect::<Vec<_>>(),
        vec!["Alice", "Normal", "Staff", "Bob"]
    );

    // Non-privileged player in Region A sees local + far non-hidden players (3), not vanished Staff.
    let normal_reply = hub_a.list_reply_for(hub_a.guest(11), false);
    assert_eq!(list_count(&normal_reply), 3);
    assert_eq!(
        hub_a
            .visible_online_players(hub_a.guest(11))
            .into_iter()
            .map(|(_, n)| n)
            .collect::<Vec<_>>(),
        vec!["Alice", "Normal", "Bob"]
    );

    // Node-granted viewer in Region A sees vanished Staff in Region C too (4).
    let alice_reply = hub_a.list_reply_for(hub_a.guest(10), false);
    assert_eq!(list_count(&alice_reply), 4);

    // Vanished Staff in Region C still sees themselves and every other region's players (4).
    let staff_reply = hub_c.list_reply_for(hub_c.guest(12), false);
    assert_eq!(list_count(&staff_reply), 4);
}

#[test]
fn tick_level_sync_closes_stale_node_sight_and_marks_node_sight_dirty() {
    let (mut hub_b, _dummy_rx) = hub_with_a_guest();
    let _ = hub_b.guests.remove(0);
    let _staff_rx = add_named_guest(&mut hub_b, 2, "Staff", 3);
    hub_b.publish_guest(&hub_b.guests[0]);

    let mut hub_a = hub_b.region_shell();
    let viewer_rx = add_named_guest(&mut hub_a, 3, "NodeViewer", 0);
    hub_a.publish_guest(&hub_a.guests[0]);

    let node = mod_api::PermissionNode::new("staff.see", mod_api::PermissionValueType::Boolean);
    assert!(hub_a.set_node_hidden(2, Some(node.clone())));
    hub_a.update_guest(3, |g| {
        let mut sees = FxHashSet::default();
        sees.insert(2);
        g.tracker.set_sees_hidden(sees);
    });
    let _ = hub_a.take_node_sight_dirty();
    assert!(hub_a.sees_from(hub_a.guest(3).unwrap(), 2));
    assert!(!hub_a.node_sight_dirty());

    let mut world = World::new(horizon_world::registry::BlockStateId(0), 0);
    let border = crate::worldborder::WorldBorder::default();
    let mut next_entity = 100;
    let mut ctx = TickCtx {
        sea_level: 63,
        world: &mut world,
        entities: &[],
        next_entity: &mut next_entity,
        spawn: [0.5, 64.0, 0.5],
        spawn_angle: [0.0; 2],
        spawn_dimension: "minecraft:overworld",
        difficulty: 2,
        difficulty_locked: false,
        clock_rate: 1.0,
        tick_rate: 20.0,
        tick_frozen: false,
        tick_steps: Default::default(),
        collision: None,
        border: &border,
        streaming: None,
    };

    // Direction 1: Hub B replaces the node hide with a plain level hide (level 3).
    // Run only Hub A's tick sync (no `refresh_node_sight`), leaving stale `sees_hidden(2)`.
    hub_b.set_hidden(2, Some(3));
    drain(&[&viewer_rx]);
    let _ = hub_a.tick_level(&mut ctx);

    assert!(
        !hub_a.sees_from(hub_a.guest(3).unwrap(), 2),
        "stale tracker.sees_hidden must not bypass a plain level hide before refresh_node_sight"
    );
    assert!(
        hub_a.guest(3).unwrap().tab_hidden.contains(&2),
        "tick_level's sync_hidden must hide the level-hidden player from the stale node viewer"
    );
    assert!(
        sent(&viewer_rx)
            .iter()
            .any(|p| matches!(p, C::PlayerInfoRemove(r) if r.uuids == vec![2])),
        "tick_level must emit PlayerInfoRemove when node hide becomes plain level hide"
    );
    assert!(
        hub_a.node_sight_dirty(),
        "tick_level must retain the node_sight_dirty signal when a node hide is replaced"
    );
    assert!(hub_a.take_node_sight_dirty());
    assert!(!hub_a.node_sight_dirty());

    // Direction 2: Hub B sets a node hide -> Hub A's tick sync marks node_sight_dirty.
    hub_a.update_guest(3, |g| {
        g.tracker.set_sees_hidden(FxHashSet::default());
    });
    assert!(hub_b.set_node_hidden(2, Some(node)));
    let _ = hub_a.tick_level(&mut ctx);

    assert!(hub_a.node_hidden.contains_key(&2));
    assert!(
        hub_a.node_sight_dirty(),
        "tick_level must set node_sight_dirty when another hub sets a node hide"
    );
    assert!(hub_a.take_node_sight_dirty());
    assert!(!hub_a.node_sight_dirty());
}

#[test]
fn clear_node_hidden_clears_newly_synced_shared_hides_without_leaking() {
    let (mut hub_a, _dummy_rx) = hub_with_a_guest();
    let mut hub_b = hub_a.region_shell();
    let node = mod_api::PermissionNode::new("staff.see", mod_api::PermissionValueType::Boolean);

    assert!(hub_a.set_node_hidden(10, Some(node.clone())));
    assert!(hub_b.set_node_hidden(20, Some(node)));
    hub_b.set_hidden(30, Some(3));

    // Hub A clears all node hides without having synced Hub B's node hide for 20 yet.
    hub_a.clear_node_hidden();

    assert!(hub_a.node_hidden.is_empty());
    assert!(
        !hub_a.hidden.contains_key(&10) && !hub_a.hidden.contains_key(&20),
        "both local and newly synced shared node hides must be cleared from hidden"
    );
    assert_eq!(
        hub_a.hidden.get(&30),
        Some(&3),
        "plain level hides must remain intact"
    );

    assert!(hub_b.sync_shared_names());
    assert!(hub_b.node_hidden.is_empty());
    assert!(!hub_b.hidden.contains_key(&10) && !hub_b.hidden.contains_key(&20));
    assert_eq!(hub_b.hidden.get(&30), Some(&3));
}

#[test]
fn far_list_uses_server_username_while_tab_list_keeps_profile_name_override() {
    let (mut hub_a, _dummy_rx) = hub_with_a_guest();
    let _ = hub_a.guests.remove(0);
    let _bob_rx = add_named_guest(&mut hub_a, 10, "Bob", 0);
    hub_a.update_guest(10, |g| g.profile_name = Some("Zed".into()));
    hub_a.publish_guest(&hub_a.guests[0]);

    let hub_b = hub_a.region_shell();
    assert_eq!(
        hub_b.visible_online_players(None),
        vec![(10, "Bob".to_owned())],
        "remote /list must report the server username rather than the tab-list profile override"
    );
    assert_eq!(
        hub_b.lan.shared.roster_info(10).and_then(|info| info.name),
        Some("Zed".to_owned()),
        "tab-list roster info must keep the profile_name override"
    );
}
