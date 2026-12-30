//! `player_move`: a changed report is held for the mods, ruled on, and the inbox waits behind it.
use super::*;
pub(super) use crate::lan::guest::InboxItem;

pub(super) fn with_input_context<T>(run: impl FnOnce(&mut TickCtx<'_>) -> T) -> T {
    let mut world = World::new(horizon_world::registry::BlockStateId(0), 0);
    let mut next_entity = 2;
    let border = crate::worldborder::WorldBorder::default();
    run(&mut TickCtx {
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
    })
}

pub(super) fn at(x: f64) -> S {
    S::MovePlayerPos(play::MovePlayerPos {
        x,
        y: 64.0,
        z: 0.0,
        flags: 1,
    })
}

/// A report that moves and claims no ground.
pub(super) fn walking(x: f64) -> S {
    S::MovePlayerPos(play::MovePlayerPos {
        x,
        y: 64.0,
        z: 0.0,
        flags: 0,
    })
}

pub(super) fn turned(yaw: f32) -> S {
    S::MovePlayerRot(play::MovePlayerRot {
        yaw,
        pitch: 0.0,
        flags: 1,
    })
}

/// A hub at tick 10 whose guest 0 stands at `(0, 64, 0)`, entered its level at tick 0 and listens (or not).
pub(super) fn standing(listened: bool, inbox: Vec<S>) -> Hub {
    let (mut hub, _rx) = hub_with_a_guest();
    hub.moves_listened = listened;
    // Long after the guest entered its level (tick 0): its first tick there is long past.
    hub.ticks = 10;
    hub.guests.update(0, |g| {
        g.load_timeout = 0;
        g.position = [0.0, 64.0, 0.0];
        g.first_good = g.position;
        g.yaw = 0.0;
        g.pitch = 0.0;
        g.last_reported = (g.position, [0.0, 0.0]);
        g.ticks = 1;
        g.inbox.extend(inbox.into_iter().map(InboxItem::uncredited));
    });
    hub
}

pub(super) fn drain(hub: &mut Hub) -> Vec<HostEvent> {
    with_input_context(|ctx| hub.drain_packets(ctx))
}

pub(super) fn moves(events: &[HostEvent]) -> Vec<u32> {
    events
        .iter()
        .filter_map(|e| match e {
            HostEvent::PlayerMove(conn) => Some(*conn),
            _ => None,
        })
        .collect()
}

pub(super) fn tick_end() -> S {
    S::ClientTickEnd(horizon_protocol::packets::Empty)
}

/// The guest's accepted look as `[yaw, pitch]`.
fn look(hub: &Hub) -> [f32; 2] {
    [hub.guests[0].yaw, hub.guests[0].pitch]
}

#[test]
fn a_missing_displacement_echo_resynchronizes_instead_of_reapplying_the_move() {
    let mut hub = standing(false, vec![at(1.0)]);
    hub.guests.update(0, |g| {
        g.record_player_displacement(1, 10, g.position, [1.0, 64.0, 0.0], true);
    });
    hub.ticks = 31;
    drain(&mut hub);
    assert_eq!(hub.guests[0].position, [1.0, 64.0, 0.0]);
    assert!(hub.guests[0].awaiting_teleport.is_some());
}

#[test]
fn recheck_displaced_report_refusal_keeps_last_reported_at_guest_position() {
    use super::ground_claim_tests::air_only;
    use horizon_core::geometry::{Aabb, Vec3};
    use horizon_world::{
        block_collision::BlockCollisionRegistry, collision::CachedCollisionRegistry,
        registry::BlockStateId,
    };
    use std::sync::Arc;

    let (registry, table) = air_only();
    let cached = CachedCollisionRegistry::from_nbt(&table, &registry).unwrap();
    let collision = BlockCollisionRegistry::new(Arc::new(cached)).unwrap();
    let world = World::new(BlockStateId(0), 0);
    let border = crate::worldborder::WorldBorder::default();

    let mut hub = standing(true, vec![at(0.5)]);
    let conn = hub.guests[0].conn;
    assert_eq!(moves(&drain(&mut hub)), [conn]);

    hub.guests.update(0, |g| {
        g.record_player_displacement(1, 10, g.position, [2.0, 64.0, 0.0], true);
    });
    // Place a solid obstacle across the translated walk remainder [2.0 -> 2.5].
    hub.entity_colliders.push(Aabb::new(
        Vec3::new(2.3, 64.0, -1.0),
        Vec3::new(3.3, 66.0, 1.0),
    ));
    hub.recheck_displaced_report(conn, &world, &collision, border.geometry());

    let pending = hub.guests[0].pending_move.as_ref().unwrap();
    assert_eq!(pending.report.to, [2.0, 64.0, 0.0]);
    assert_eq!(hub.guests[0].last_reported.0, [2.0, 64.0, 0.0]);

    hub.resolve_move(conn, true);
    assert_eq!(hub.guests[0].position, [2.0, 64.0, 0.0]);
    assert_eq!(hub.guests[0].last_reported.0, [2.0, 64.0, 0.0]);

    // After acknowledging the displacement, a stationary report at the true position
    // must not be held as a change against a stale baseline.
    let ack = 1u64.to_be_bytes();
    hub.guests.update(0, |g| {
        g.displacements.acknowledge(&ack);
        g.inbox.push_back(InboxItem::uncredited(at(2.0)));
    });
    assert!(moves(&drain(&mut hub)).is_empty());
}

#[test]
fn recheck_displaced_report_refusal_restores_horizontal_collision_flag() {
    use super::ground_claim_tests::air_only;
    use horizon_core::geometry::{Aabb, Vec3};
    use horizon_world::{
        block_collision::BlockCollisionRegistry, collision::CachedCollisionRegistry,
        registry::BlockStateId,
    };
    use std::sync::Arc;

    let (registry, table) = air_only();
    let cached = CachedCollisionRegistry::from_nbt(&table, &registry).unwrap();
    let collision = BlockCollisionRegistry::new(Arc::new(cached)).unwrap();
    let world = World::new(BlockStateId(0), 0);
    let border = crate::worldborder::WorldBorder::default();

    for (initial_ground, initial_horizontal, packet_flags) in
        [(true, true, 0u8), (false, false, 3u8)]
    {
        let packet = S::MovePlayerPos(play::MovePlayerPos {
            x: 0.5,
            y: 64.0,
            z: 0.0,
            flags: packet_flags,
        });
        let mut hub = standing(true, vec![packet]);
        hub.guests.update(0, |g| {
            g.on_ground = initial_ground;
            g.rests_on_ground = initial_ground;
            g.horizontal_collision = initial_horizontal;
        });
        let conn = hub.guests[0].conn;
        assert_eq!(moves(&drain(&mut hub)), [conn]);

        hub.guests.update(0, |g| {
            g.record_player_displacement(1, 10, g.position, [2.0, 64.0, 0.0], initial_ground);
        });
        hub.entity_colliders.push(Aabb::new(
            Vec3::new(2.3, 64.0, -1.0),
            Vec3::new(3.3, 66.0, 1.0),
        ));
        hub.recheck_displaced_report(conn, &world, &collision, border.geometry());
        hub.resolve_move(conn, true);

        let g = &hub.guests[0];
        assert_eq!(g.on_ground, initial_ground);
        assert_eq!(g.horizontal_collision, initial_horizontal);
    }
}

#[test]
fn loading_blocks_movement_and_attacks_until_the_load_timeout_expires() {
    for (timeout, accepted) in [(2, false), (0, true)] {
        let mut hub = standing(false, vec![S::Attack(play::Attack { id: 7 }), walking(1.0)]);
        hub.guests.update(0, |g| {
            g.loaded = false;
            g.load_timeout = timeout;
        });
        let mut events = drain(&mut hub);
        // Delivering an attack yields before the following movement packet.
        events.extend(drain(&mut hub));
        assert_eq!(
            events.iter().any(|event| matches!(event,
            HostEvent::Packet(_, packet) if matches!(&**packet, S::Attack(_)))),
            accepted
        );
        assert_eq!(
            hub.guests[0].position,
            [if accepted { 1.0 } else { 0.0 }, 64.0, 0.0]
        );
        assert!(!hub.guests[0].loaded);
    }
}

#[test]
fn landing_blocks_actions_as_well_as_movement_until_cleared() {
    let dig = S::PlayerAction(play::PlayerAction {
        action: 0,
        pos: [1, 64, 0],
        direction: 1,
        sequence: 1,
    });
    for (landing, accepted) in [(true, false), (false, true)] {
        let mut hub = standing(false, vec![dig.clone(), walking(1.0)]);
        hub.guests.update(0, |g| {
            g.loaded = true;
            g.load_timeout = 0;
            g.landing = landing;
        });
        let mut events = drain(&mut hub);
        events.extend(drain(&mut hub));
        assert_eq!(
            events.iter().any(|event| matches!(event,
                HostEvent::Packet(_, packet) if matches!(&**packet, S::PlayerAction(_)))),
            accepted
        );
        assert_eq!(
            hub.guests[0].position,
            [if accepted { 1.0 } else { 0.0 }, 64.0, 0.0]
        );
    }
}

#[test]
fn landing_preserves_sprint_reports_but_blocks_other_player_commands() {
    let cmd = |action| {
        S::PlayerCommand(play::PlayerCommand {
            id: 1,
            action,
            data: 0,
        })
    };
    let mut hub = standing(false, vec![cmd(2), cmd(0), cmd(3), cmd(4), cmd(5), cmd(6)]);
    hub.guests.update(0, |g| {
        g.loaded = true;
        g.load_timeout = 0;
        g.landing = true;
        g.sprinting = true;
        g.client_sprinting = true;
    });
    let events = drain(&mut hub);
    assert!(!hub.guests[0].sprinting);
    assert!(!hub.guests[0].client_sprinting);
    let actions: Vec<i32> = events
        .iter()
        .filter_map(|event| match event {
            HostEvent::Packet(_, packet) => match &**packet {
                S::PlayerCommand(p) => Some(p.action),
                _ => None,
            },
            _ => None,
        })
        .collect();
    assert_eq!(actions, vec![2]);

    hub.guests
        .update(0, |g| g.inbox.push_back(InboxItem::uncredited(cmd(1))));
    let events = drain(&mut hub);
    assert!(hub.guests[0].sprinting);
    assert!(hub.guests[0].client_sprinting);
    assert!(events.iter().any(|event| matches!(
        event,
        HostEvent::Packet(_, packet) if matches!(&**packet, S::PlayerCommand(p) if p.action == 1)
    )));
}

#[test]
fn landing_acknowledges_discarded_predicted_interactions_without_running_them() {
    let cases = [
        (
            S::PlayerAction(play::PlayerAction {
                action: 0,
                pos: [1, 64, 0],
                direction: 1,
                sequence: 4,
            }),
            4,
        ),
        (
            S::UseItemOn(play::UseItemOn {
                hand: 0,
                pos: [1, 64, 0],
                face: 1,
                cursor: [0.5, 1.0, 0.5],
                inside: false,
                world_border: false,
                sequence: 7,
            }),
            7,
        ),
        (
            S::UseItem(play::UseItem {
                hand: 0,
                sequence: 9,
                yaw: 0.0,
                pitch: 0.0,
            }),
            9,
        ),
        (
            S::PlayerAction(play::PlayerAction {
                action: 4,
                pos: [0; 3],
                direction: 0,
                sequence: 0,
            }),
            -1,
        ),
    ];
    for (packet, expected_ack) in cases {
        let mut hub = standing(false, vec![packet]);
        hub.guests.update(0, |g| {
            g.loaded = true;
            g.load_timeout = 0;
            g.landing = true;
        });
        let events = drain(&mut hub);
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, HostEvent::Packet(_, _))),
            "landing hold must keep discarded interaction effects blocked"
        );
        assert_eq!(hub.guests[0].ack_up_to.get(), expected_ack);
    }
}

#[test]
fn respawn_clears_stale_landing_and_tp_held() {
    let mut hub = standing(false, vec![]);
    hub.guests.update(0, |g| {
        g.landing = true;
        g.tp_held = true;
    });
    with_input_context(|ctx| {
        hub.respawn_with(0, [0.5, 64.0, 0.5], None, ctx, false);
    });
    assert!(!hub.guests[0].landing);
    assert!(!hub.guests[0].tp_held);
}

#[test]
fn respawn_clears_stale_collision_flags() {
    let mut hub = standing(false, vec![]);
    hub.guests.update(0, |g| {
        g.horizontal_collision = true;
        g.vertical_collision = true;
        g.vertical_collision_below = true;
    });
    with_input_context(|ctx| {
        hub.respawn_with(0, [0.5, 64.0, 0.5], None, ctx, false);
    });
    assert!(!hub.guests[0].horizontal_collision);
    assert!(!hub.guests[0].vertical_collision);
    assert!(!hub.guests[0].vertical_collision_below);

    // Credits return skips `prepare_respawn` inside `respawn_with`, so it must clear them too.
    hub.guests.update(0, |g| {
        g.horizontal_collision = true;
        g.vertical_collision = true;
        g.vertical_collision_below = true;
    });
    hub.begin_credits_respawn(0, [0.5, 64.0, 0.5]);
    assert!(!hub.guests[0].horizontal_collision);
    assert!(!hub.guests[0].vertical_collision);
    assert!(!hub.guests[0].vertical_collision_below);

    hub.guests.update(0, |g| {
        g.horizontal_collision = true;
        g.vertical_collision = true;
        g.vertical_collision_below = true;
    });
    with_input_context(|ctx| {
        hub.respawn_with(0, [0.5, 64.0, 0.5], None, ctx, false);
    });
    assert!(!hub.guests[0].horizontal_collision);
    assert!(!hub.guests[0].vertical_collision);
    assert!(!hub.guests[0].vertical_collision_below);
}

#[test]
fn two_reports_in_one_tick_are_heard_in_order_each_from_the_one_before_when_both_pass() {
    let mut hub = standing(true, vec![turned(10.0), turned(20.0)]);
    let conn = hub.guests[0].conn;
    assert_eq!(moves(&drain(&mut hub)), [conn], "the first is held");
    assert_eq!(hub.guests[0].inbox.len(), 1, "the second keeps its place");
    assert_eq!(
        look(&hub),
        [0.0, 0.0],
        "nothing is applied before the ruling"
    );
    let first = hub.pending_move_report(conn).unwrap();
    assert_eq!(
        (first.from_rotation, first.to_rotation),
        ([0.0, 0.0], [10.0, 0.0])
    );
    hub.resolve_move(conn, true);
    assert_eq!(look(&hub), [10.0, 0.0]);
    assert_eq!(moves(&drain(&mut hub)), [conn]);
    let second = hub.pending_move_report(conn).unwrap();
    assert_eq!(
        (second.from_rotation, second.to_rotation),
        ([10.0, 0.0], [20.0, 0.0])
    );
    hub.resolve_move(conn, true);
    assert_eq!(look(&hub), [20.0, 0.0]);
    assert!(hub.guests[0].inbox.is_empty());
}

#[test]
fn a_veto_of_the_first_of_two_reports_in_one_tick_corrects_and_the_second_is_not_heard() {
    let mut hub = standing(true, vec![turned(10.0), turned(20.0)]);
    let conn = hub.guests[0].conn;
    assert_eq!(moves(&drain(&mut hub)), [conn]);
    hub.resolve_move(conn, false);
    assert_eq!(look(&hub), [0.0, 0.0], "the vetoed report is not applied");
    assert!(hub.guests[0].awaiting_teleport.is_some());
    // The second waited behind it, and meets the unconfirmed correction: no hearing. Vanilla's
    // `handleMovePlayer` still snaps the turn while `updateAwaitingTeleport` holds
    // (`absSnapRotationTo`), so the look follows the second report and the position stays.
    assert!(moves(&drain(&mut hub)).is_empty());
    assert!(hub.guests[0].pending_move.is_none());
    assert!(hub.guests[0].inbox.is_empty());
    assert!(hub.guests[0].awaiting_teleport.is_some());
    assert_eq!(look(&hub), [20.0, 0.0]);
}

#[test]
fn two_reports_in_one_tick_with_no_listener_are_committed_at_once_in_order() {
    let mut hub = standing(false, vec![turned(10.0), turned(20.0)]);
    assert!(moves(&drain(&mut hub)).is_empty());
    assert_eq!(look(&hub), [20.0, 0.0]);
    assert!(hub.guests[0].pending_move.is_none());
    assert!(hub.guests[0].inbox.is_empty());
}

#[test]
fn the_end_of_the_client_tick_and_the_next_report_keep_their_order_behind_a_held_report() {
    let mut hub = standing(true, vec![at(0.5), tick_end(), at(0.75)]);
    let conn = hub.guests[0].conn;
    assert_eq!(moves(&drain(&mut hub)), [conn]);
    assert_eq!(hub.guests[0].inbox.len(), 2, "tick end and report wait");
    assert!(
        hub.guests[0].position_this_tick,
        "the tick end has not been read"
    );
    hub.resolve_move(conn, true);
    assert_eq!(moves(&drain(&mut hub)), [conn]);
    let g = &hub.guests[0];
    assert!(
        !g.disconnect_pending,
        "the tick end was read before the report, so it is not a second position in one client tick"
    );
    assert_eq!(g.position, [0.5, 64.0, 0.0]);
    let second = hub.pending_move_report(conn).unwrap();
    assert_eq!(
        (second.from, second.to),
        ([0.5, 64.0, 0.0], [0.75, 64.0, 0.0])
    );
}

#[test]
fn a_veto_drops_the_report_and_corrects_the_client() {
    let mut hub = standing(true, vec![at(0.5)]);
    let conn = hub.guests[0].conn;
    drain(&mut hub);
    let counter = hub.guests[0].teleport_counter;
    hub.resolve_move(conn, false);
    let g = &hub.guests[0];
    assert_eq!(g.position, [0.0, 64.0, 0.0], "the report is not applied");
    assert_eq!(
        g.teleport_counter,
        counter + 1,
        "the client got the teleport correction"
    );
    assert_eq!(
        g.awaiting_teleport.map(|(_, at)| at),
        Some([0.0, 64.0, 0.0])
    );
    assert!(g.pending_move.is_none());
    assert!(g.moves.is_empty(), "its bookkeeping was skipped");
}

#[test]
fn a_report_that_changes_nothing_is_not_held() {
    let mut hub = standing(true, vec![at(0.0)]);
    let events = drain(&mut hub);
    assert!(moves(&events).is_empty(), "the same position is not heard");
    assert!(hub.guests[0].pending_move.is_none());
}

#[test]
fn a_turn_alone_is_held() {
    let mut hub = standing(true, vec![turned(30.0)]);
    let conn = hub.guests[0].conn;
    assert_eq!(moves(&drain(&mut hub)), [conn]);
    let report = hub.pending_move_report(conn).unwrap();
    assert_eq!(report.from, report.to, "only the look changed");
    assert_eq!(
        (report.from_rotation, report.to_rotation),
        ([0.0, 0.0], [30.0, 0.0])
    );
}

#[test]
fn with_no_listener_the_report_is_committed_in_place_and_nothing_is_held() {
    let mut hub = standing(false, vec![at(0.5)]);
    let events = drain(&mut hub);
    assert!(moves(&events).is_empty());
    let g = &hub.guests[0];
    assert_eq!(g.position, [0.5, 64.0, 0.0]);
    assert!(g.pending_move.is_none());
    assert!(g.inbox.is_empty());
}

/// What a vetoed report does to the counters: the server's own checks and the anticheat's record
/// of the client's ticks saw it before the hook, and the packets behind it are read after the ruling, in order.
#[test]
fn a_vetoed_report_is_counted_before_the_hook_and_adds_no_violation() {
    let mut hub = standing(true, vec![walking(0.5), tick_end()]);
    let config = horizon_anticheat::Config::default();
    hub.set_anticheat(config.clone());
    let conn = hub.guests[0].conn;
    assert_eq!(moves(&drain(&mut hub)), [conn]);
    let g = &hub.guests[0];
    assert_eq!(g.received_moves, 1, "the speed check's window counted it");
    assert_eq!(
        g.record.as_ref().map(|r| r.ended()),
        Some(0),
        "its tick end waits"
    );
    assert_eq!(
        g.anticheat.timer.ms, 0.0,
        "the timer has not read the tick end"
    );
    hub.resolve_move(conn, false);
    assert!(
        hub.guests[0].moves.is_empty(),
        "its bookkeeping was skipped"
    );
    assert!(moves(&drain(&mut hub)).is_empty());
    let g = &hub.guests[0];
    let record = g.record.as_ref().unwrap();
    assert_eq!(record.ended(), 1, "the tick end was read after the ruling");
    assert_eq!(
        record.ticks().last().and_then(|t| t.position),
        Some([0.5, 64.0, 0.0]),
        "the record holds what the client sent, vetoed or not"
    );
    assert_eq!(g.anticheat.timer.ms, -50.0, "one tick end of the timer");
    let now = hub.anticheat.as_deref().unwrap().now_ms(hub.ticks);
    for check in horizon_anticheat::Check::ALL {
        assert_eq!(g.anticheat.vl_at(&config, *check, now), 0.0, "{check:?}");
    }
}

/// The `player_move_packet` events of `events`: `(conn, to, to_rotation, flags)`.
fn packets(events: &[HostEvent]) -> Vec<(u32, [f64; 3], [f32; 2], (bool, bool, bool))> {
    events
        .iter()
        .filter_map(|e| match e {
            HostEvent::PlayerMovePacket {
                conn,
                to,
                to_rotation,
                on_ground,
                has_position,
                has_rotation,
            } => Some((
                *conn,
                *to,
                *to_rotation,
                (*on_ground, *has_position, *has_rotation),
            )),
            _ => None,
        })
        .collect()
}

#[test]
fn a_packet_that_changes_nothing_is_heard_as_a_packet_and_not_as_a_move() {
    let mut hub = standing(false, vec![at(0.0)]);
    hub.move_packets_listened = true;
    let conn = hub.guests[0].conn;
    let events = drain(&mut hub);
    assert!(moves(&events).is_empty(), "player_move keeps its rule");
    assert_eq!(
        packets(&events),
        [(conn, [0.0, 64.0, 0.0], [0.0, 0.0], (true, true, false))]
    );
}

#[test]
fn a_status_only_packet_is_heard_with_neither_position_nor_rotation() {
    let status = S::MovePlayerStatus(play::MovePlayerStatus { flags: 0 });
    let mut hub = standing(false, vec![status]);
    hub.move_packets_listened = true;
    let conn = hub.guests[0].conn;
    assert_eq!(
        packets(&drain(&mut hub)),
        [(conn, [0.0, 64.0, 0.0], [0.0, 0.0], (false, false, false))]
    );
}

#[test]
fn a_turn_is_heard_as_a_rotation_without_a_position() {
    let mut hub = standing(true, vec![turned(30.0)]);
    hub.move_packets_listened = true;
    let conn = hub.guests[0].conn;
    let events = drain(&mut hub);
    assert_eq!(moves(&events), [conn], "a turn is also a player_move");
    assert_eq!(
        packets(&events),
        [(conn, [0.0, 64.0, 0.0], [30.0, 0.0], (true, false, true))]
    );
}

#[test]
fn a_walking_packet_keeps_the_clients_ground_flag_and_no_listener_hears_nothing() {
    let mut hub = standing(false, vec![walking(1.0)]);
    hub.move_packets_listened = true;
    let events = drain(&mut hub);
    assert!(matches!(
        packets(&events).as_slice(),
        [(_, [x, _, _], _, (false, true, false))] if *x == 1.0
    ));
    let mut hub = standing(false, vec![walking(1.0)]);
    assert!(packets(&drain(&mut hub)).is_empty());
}

#[test]
fn the_first_tick_in_a_level_is_not_heard_as_a_packet() {
    let mut hub = standing(false, vec![at(1.0)]);
    hub.move_packets_listened = true;
    hub.guests.update(0, |g| g.level_entered = 9);
    assert!(packets(&drain(&mut hub)).is_empty());
}

/// A status-only packet whose ground flag follows `n`: it passes the one-position-a-tick guard
/// each time, so a client can send any number of them.
fn status(n: usize) -> S {
    S::MovePlayerStatus(play::MovePlayerStatus {
        flags: u8::from(n.is_multiple_of(3)),
    })
}

#[test]
fn more_packets_than_the_budget_are_told_over_the_next_ticks_in_order() {
    let total = MOVE_PACKET_BUDGET + 3;
    let mut hub = standing(false, (0..total).map(status).collect());
    hub.move_packets_listened = true;
    let first = packets(&drain(&mut hub));
    assert_eq!(
        first.len(),
        MOVE_PACKET_BUDGET,
        "exactly the budget in one tick"
    );
    // The next tick has no new packet: the rest still comes, in order.
    hub.ticks += 1;
    let second = packets(&drain(&mut hub));
    assert_eq!(second.len(), 3);
    let grounds: Vec<bool> = first.iter().chain(&second).map(|p| p.3.0).collect();
    let want: Vec<bool> = (0..total).map(|n| n % 3 == 0).collect();
    assert_eq!(grounds, want);
    hub.ticks += 1;
    assert!(packets(&drain(&mut hub)).is_empty());
}

#[test]
fn the_queue_of_packets_over_the_budget_is_bounded_and_drops_the_oldest() {
    let total = MOVE_PACKET_BUDGET + MOVE_PACKET_QUEUE + 5;
    let mut hub = standing(false, (0..total).map(status).collect());
    hub.move_packets_listened = true;
    assert_eq!(packets(&drain(&mut hub)).len(), MOVE_PACKET_BUDGET);
    assert_eq!(hub.guests[0].move_packet_queue.len(), MOVE_PACKET_QUEUE);
    // The 5 oldest of those over the budget were dropped: the queue starts at packet 13.
    let want = (MOVE_PACKET_BUDGET + 5).is_multiple_of(3);
    assert_eq!(hub.guests[0].move_packet_queue[0].on_ground, want);
}

#[test]
fn waiting_packets_are_dropped_when_the_guest_is_frozen_for_a_transfer() {
    let total = MOVE_PACKET_BUDGET + 3;
    let mut hub = standing(false, (0..total).map(status).collect());
    hub.move_packets_listened = true;
    assert_eq!(packets(&drain(&mut hub)).len(), MOVE_PACKET_BUDGET);
    assert_eq!(hub.guests[0].move_packet_queue.len(), 3);
    hub.guests.update(0, |g| g.held = true);
    hub.ticks += 1;
    assert!(
        packets(&drain(&mut hub)).is_empty(),
        "a frozen guest is not heard"
    );
    assert!(hub.guests[0].move_packet_queue.is_empty());
}

/// `handlePlayerPositionChange` calls `jumpFromGround` on a move up off the
/// ground with no spectator exemption: a spectator's server copy jumps too
/// (its jump statistic and exhaustion are the copy's, as any player's).
#[test]
fn a_spectator_move_up_off_the_ground_jumps() {
    let up = S::MovePlayerPos(play::MovePlayerPos {
        x: 0.0,
        y: 64.5,
        z: 0.0,
        flags: 0,
    });
    let mut hub = standing(false, vec![up]);
    hub.guests.update(0, |g| {
        g.on_ground = true;
        g.change_game_mode(3);
    });
    assert!(hub.guests[0].spectator());
    let events = drain(&mut hub);
    assert!(
        events.iter().any(|e| matches!(e, HostEvent::Jump { .. })),
        "a spectator's move up off the ground jumps"
    );
}

/// The packet's `horizontalCollision` claim (flags bit 1) reaches the server
/// body's `setOnGroundWithMovement`, kept on the committed move.
#[test]
fn the_packet_horizontal_collision_claim_is_kept_on_the_move() {
    for (flags, want) in [(3, true), (1, false)] {
        let packet = S::MovePlayerPos(play::MovePlayerPos {
            x: 1.0,
            y: 64.0,
            z: 0.0,
            flags,
        });
        let mut hub = standing(false, vec![packet]);
        let _ = drain(&mut hub);
        let moves = &hub.guests[0].moves;
        assert_eq!(moves.len(), 1, "flags {flags}");
        assert_eq!(moves[0].horizontal_collision, want, "flags {flags}");
        assert_eq!(moves[0].on_ground, flags & 1 != 0, "flags {flags}");
    }
}

#[test]
fn waiting_packets_from_before_a_level_change_are_dropped() {
    let total = MOVE_PACKET_BUDGET + 3;
    let mut hub = standing(false, (0..total).map(status).collect());
    hub.move_packets_listened = true;
    assert_eq!(packets(&drain(&mut hub)).len(), MOVE_PACKET_BUDGET);
    let entered = hub.ticks;
    hub.guests.update(0, |g| g.level_entered = entered);
    hub.ticks += 1;
    assert!(packets(&drain(&mut hub)).is_empty());
    assert!(hub.guests[0].move_packet_queue.is_empty());
}

/// Whether the game is told of `PlayerAction` `action` sent while landing, by a teleport's hold or another trip.
fn landing_action_heard(action: i32, tp_held: bool) -> (bool, Option<bool>) {
    let mut hub = standing(
        false,
        vec![S::PlayerAction(play::PlayerAction {
            action,
            pos: [0; 3],
            direction: 0,
            sequence: 0,
        })],
    );
    hub.guests.update(0, |g| {
        g.loaded = true;
        g.load_timeout = 0;
        g.landing = true;
        g.tp_held = tp_held;
        g.heard_use = Some(true);
    });
    let heard = drain(&mut hub).iter().any(|event| {
        matches!(event, HostEvent::Packet(_, packet)
            if matches!(&**packet, S::PlayerAction(p) if p.action == action))
    });
    (heard, hub.guests[0].heard_use)
}

#[test]
fn landing_hears_the_client_let_go_of_an_item() {
    for action in [6, 7] {
        for tp_held in [false, true] {
            assert_eq!(landing_action_heard(action, tp_held), (true, None));
        }
    }
}

#[test]
fn a_teleports_hold_hears_drops_and_hand_swaps_and_a_portal_trip_does_not() {
    for action in [4, 5, 8] {
        assert!(landing_action_heard(action, true).0, "action {action}");
        assert!(!landing_action_heard(action, false).0, "action {action}");
    }
}

#[test]
fn what_came_with_a_player_is_done_before_their_new_input_is_read() {
    let slot = |slot| S::SetCarriedItem(play::SetCarriedItem { slot });
    let mut hub = standing(false, vec![slot(2), slot(3)]);
    let conn = hub.guests[0].conn;
    let slots = |events: &[HostEvent]| {
        let packets = events
            .iter()
            .filter(|event| matches!(event, HostEvent::Packet(..)));
        packets.count()
    };
    hub.guests.update(0, |g| {
        g.unhandled = vec![HostEvent::Packet(conn, Box::new(slot(1)))];
        g.use_on_waits.push_back(true);
    });
    assert_eq!(slots(&drain(&mut hub)), 0);
    assert_eq!(hub.guests[0].use_on_waits, [true], "read with what came");
    assert_eq!(
        hub.guests[0].inbox.len(),
        2,
        "still queued, with its credit"
    );
    hub.guests.update(0, |g| g.unhandled.clear());
    assert_eq!(slots(&drain(&mut hub)), 2);
}

#[test]
fn landing_tells_the_client_a_use_it_ignored_is_not_on() {
    let (mut hub, rx) = hub_with_a_guest();
    hub.guests.update(0, |g| {
        g.loaded = true;
        g.load_timeout = 0;
        g.landing = true;
        g.inbox
            .push_back(InboxItem::uncredited(S::UseItem(play::UseItem {
                hand: 1,
                sequence: 3,
                yaw: 0.0,
                pitch: 0.0,
            })));
    });
    while rx.try_recv().is_ok() {}
    drain(&mut hub);
    let id = hub.guests[0].entity_id;
    let told = rx.try_iter().any(|out| {
        let crate::lan::Out::Packet(body) = out else {
            return false;
        };
        let mut r = horizon_protocol::buf::Reader::new(&body);
        let packet = r.varint().unwrap();
        matches!(C::decode(packet, r.rest()), Ok(C::SetEntityData(p))
            if p.id == id && p.values.contains(&(8, serializer::BYTE, Value::Byte(0))))
    });
    assert!(
        told,
        "LivingEntity.DATA_LIVING_ENTITY_FLAGS without the use bit"
    );
}

#[test]
fn a_respawned_player_holds_no_key() {
    let mut hub = standing(false, vec![]);
    hub.guests.update(0, |g| g.input = 1);
    with_input_context(|ctx| {
        hub.respawn_with(0, [0.5, 64.0, 0.5], None, ctx, false);
    });
    assert_eq!(hub.guests[0].input, 0);
}
