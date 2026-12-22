//! `player_pong`: only a client's answer to a ping the server sent is told to the game, once,
//! with its id, in order.
use super::pending_move_tests::{drain, standing};
use super::*;
use horizon_protocol::packets::{configuration::Ping, play::Serverbound as S};

fn pongs(events: &[HostEvent]) -> Vec<(u32, i32)> {
    events
        .iter()
        .filter_map(|e| match e {
            HostEvent::Pong { conn, id } => Some((*conn, *id)),
            _ => None,
        })
        .collect()
}

/// The server pings guest 0 with `id`.
fn ping(hub: &Hub, id: i32) {
    hub.guests[0].send(&horizon_protocol::packets::play::Clientbound::Ping(Ping {
        id,
    }));
}

fn hub_with(inbox: Vec<S>, pings: &[i32]) -> Hub {
    let mut hub = standing(false, inbox);
    hub.pong_listened = true;
    for id in pings {
        ping(&hub, *id);
    }
    hub
}

#[test]
fn a_pong_answering_a_ping_is_told_to_the_game_in_order_with_its_id() {
    let mut hub = hub_with(
        vec![S::Pong(Ping { id: 7 }), S::Pong(Ping { id: -3 })],
        &[7, -3],
    );
    let conn = hub.guests[0].conn;
    assert_eq!(pongs(&drain(&mut hub)), [(conn, 7), (conn, -3)]);
}

#[test]
fn an_unsolicited_pong_queues_nothing() {
    let mut hub = hub_with(vec![S::Pong(Ping { id: 7 })], &[8]);
    assert!(pongs(&drain(&mut hub)).is_empty());
}

#[test]
fn a_repeated_pong_for_the_same_ping_queues_once() {
    let mut hub = hub_with(vec![S::Pong(Ping { id: 7 }); 3], &[7]);
    let conn = hub.guests[0].conn;
    assert_eq!(pongs(&drain(&mut hub)), [(conn, 7)]);
}

#[test]
fn the_pings_waiting_for_an_answer_stay_bounded() {
    let hub = hub_with(vec![], &[]);
    for id in 0..10_000 {
        ping(&hub, id);
    }
    assert_eq!(
        hub.guests[0].pings.lock().unwrap().len(),
        crate::lan::ping_ledger::MAX_PENDING
    );
}

#[test]
fn with_no_listener_a_pong_queues_nothing() {
    let mut hub = hub_with(vec![S::Pong(Ping { id: 7 })], &[7]);
    hub.pong_listened = false;
    assert!(pongs(&drain(&mut hub)).is_empty());
}

/// The anticheat's `prediction`: a client that answers none of the pings ending each server tick is
/// flagged once its answers are more than `UNANSWERED` behind unless diagnostic mode is on.
#[test]
fn a_client_that_leaves_the_pings_unanswered_is_flagged_by_prediction() {
    use crate::lan::prediction::record::UNANSWERED;
    use horizon_anticheat::{Check, Config};
    for (answers, diagnostic) in [(false, false), (true, false), (false, true)] {
        let (mut hub, _rx) = hub_with_a_guest();
        let mut settings = Config {
            log: String::new(),
            ..Config::default()
        };
        settings.prediction.log_only_unanswered = diagnostic;
        hub.set_anticheat(settings);
        let mut events = Vec::new();
        for _ in 0..UNANSWERED + 40 {
            hub.anticheat_tick_end(0, &mut events);
            hub.ticks += 1;
            hub.anticheat_ping();
            if answers {
                hub.anticheat_pong(0, hub.ticks as i32);
            }
        }
        let anticheat = hub.anticheat.as_deref().unwrap();
        let level = hub.guests[0].anticheat.vl_at(
            &anticheat.config,
            Check::Prediction,
            anticheat.now_ms(hub.ticks),
        );
        assert_eq!(
            level > 0.0,
            !answers && !diagnostic,
            "answers {answers}, diagnostic {diagnostic}"
        );
        if diagnostic {
            assert!(hub.guests[0].record.as_ref().unwrap().overdue().is_some());
            assert!(hub.guests[0].awaiting_teleport.is_none());
            hub.flag(0, Check::Prediction, 2.0, "movement", &mut events);
            let anticheat = hub.anticheat.as_deref().unwrap();
            let level = hub.guests[0].anticheat.vl_at(
                &anticheat.config,
                Check::Prediction,
                anticheat.now_ms(hub.ticks),
            );
            assert!(level > 0.0);
        }
    }
}

#[test]
fn chunk_pacing_gates_on_end_to_end_ping_backlog_and_preserves_high_rtt_links() {
    use horizon_client_render::chunk::Chunk;
    use std::net::{IpAddr, Ipv4Addr, SocketAddr};

    let (mut hub, _rx) = hub_with_a_guest();
    let mut world = World::new(horizon_world::registry::BlockStateId(0), 0);
    for x in 0..20 {
        let mut chunk = Chunk::empty(x, 0);
        chunk.lit = true;
        world.chunks.insert((x, 0), chunk.into());
    }
    hub.ticks = 10;
    hub.guests.update(0, |g| {
        g.loaded = true;
        g.address = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(192, 0, 2, 1)), 25565);
        g.placed_at = 0;
        g.max_unacknowledged = 4;
        g.chunks_per_tick = 18.0;
        g.chunk_queue = (0..20).map(|x| (x, 0)).collect();
        let rec = g.record.get_or_insert_default();
        for t in 1..=12 {
            rec.pinged(t);
        }
    });
    // Even with sender.pending == 0 (e.g. behind a loopback proxy), >= 12 excess unanswered
    // pings pauses chunk batches completely.
    assert!(hub.next_batch(0, &world, None).is_none());

    // Moderate excess backlog (6..12) throttles to 1 in-flight batch capped at 4 chunks.
    hub.guests.update(0, |g| {
        g.record.as_deref_mut().unwrap().pong(4, 12); // unanswered = 8, baseline = 0
        g.unacknowledged = 1;
    });
    assert!(
        hub.next_batch(0, &world, None).is_none(),
        "throttled link must wait while a batch is already unacknowledged"
    );
    hub.guests.update(0, |g| {
        g.unacknowledged = 0;
        g.batch_quota = 0.0;
    });
    let throttled = hub
        .next_batch(0, &world, None)
        .expect("throttled link still makes bounded forward progress when idle");
    assert_eq!(throttled.near.len(), 4);

    // High baseline RTT (e.g. 8 ticks = 400ms) with unanswered = 9 has excess = 1: full speed.
    hub.guests.update(0, |g| {
        g.chunk_baseline_pings = Some(8);
        g.batch_quota = 0.0;
    });
    let high_rtt = hub
        .next_batch(0, &world, None)
        .expect("healthy high-RTT link stays unthrottled");
    assert_eq!(high_rtt.near.len(), 18);
}

#[test]
fn a_mod_pong_leaves_the_chunk_baseline_alone() {
    let (mut hub, _rx) = hub_with_a_guest();
    hub.set_anticheat(horizon_anticheat::Config {
        log: String::new(),
        ..Default::default()
    });
    hub.ticks = 50;
    hub.guests.update(0, |g| {
        g.chunk_baseline_pings = Some(8);
        g.record.get_or_insert_default().pinged(50);
        g.inbox
            .push_back(InboxItem::uncredited(S::Pong(Ping { id: 9999 })));
    });
    let _ = drain(&mut hub);
    assert_eq!(hub.guests[0].chunk_baseline_pings, Some(8));
}

#[test]
fn chunk_batch_ack_ramps_smoothly_when_healthy_and_decays_when_congested() {
    use horizon_protocol::packets::play::ChunkBatchReceived;
    use std::net::{IpAddr, Ipv4Addr, SocketAddr};

    let (mut hub, _rx) = hub_with_a_guest();
    hub.guests.update(0, |g| {
        g.address = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(192, 0, 2, 1)), 25565);
        g.unacknowledged = 1;
    });
    // Healthy link: client asking for 64.0 ramps smoothly 9 -> 18 -> 36 -> 64 and window +1/ACK.
    for (expected_rate, expected_window) in [(18.0, 2), (36.0, 3), (64.0, 4)] {
        hub.guests.update(0, |g| {
            g.unacknowledged = 1;
            g.inbox
                .push_back(InboxItem::uncredited(S::ChunkBatchReceived(
                    ChunkBatchReceived {
                        chunks_per_tick: 64.0,
                    },
                )));
        });
        let _ = drain(&mut hub);
        assert_eq!(hub.guests[0].chunks_per_tick, expected_rate);
        assert_eq!(hub.guests[0].max_unacknowledged, expected_window);
    }

    // An ACK for a batch sent before a view jump only drains it.
    hub.guests.update(0, |g| {
        g.unacknowledged = 1;
        g.stale_batches = 1;
        g.chunks_per_tick = 9.0;
        g.inbox
            .push_back(InboxItem::uncredited(S::ChunkBatchReceived(
                ChunkBatchReceived {
                    chunks_per_tick: 64.0,
                },
            )));
    });
    let _ = drain(&mut hub);
    assert_eq!(hub.guests[0].chunks_per_tick, 9.0);
    assert_eq!(hub.guests[0].max_unacknowledged, 4);
    assert_eq!(hub.guests[0].unacknowledged, 0);
    hub.guests.update(0, |g| g.chunks_per_tick = 64.0);

    // Congested link (8 excess unanswered pings): ACK decays rate and in-flight window instead
    // of ramping up.
    hub.guests.update(0, |g| {
        let rec = g.record.get_or_insert_default();
        for t in 1..=8 {
            rec.pinged(t);
        }
        g.unacknowledged = 1;
        g.inbox
            .push_back(InboxItem::uncredited(S::ChunkBatchReceived(
                ChunkBatchReceived {
                    chunks_per_tick: 64.0,
                },
            )));
    });
    let _ = drain(&mut hub);
    assert_eq!(hub.guests[0].chunks_per_tick, 32.0);
    assert_eq!(hub.guests[0].max_unacknowledged, 3);
}

#[test]
fn teleport_view_jump_damps_chunk_burst_while_normal_walk_keeps_pace() {
    use std::net::{IpAddr, Ipv4Addr, SocketAddr};

    let (mut hub, _rx) = hub_with_a_guest();
    hub.guests.update(0, |g| {
        g.address = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(192, 0, 2, 1)), 25565);
        g.center = Some((0, 0));
        g.position = [24.0, 64.0, 8.0]; // chunk (1, 0): normal 1-chunk step
        g.max_unacknowledged = 10;
        g.chunks_per_tick = 64.0;
        g.batch_quota = 64.0;
        g.first_batch_sent = true;
    });
    hub.update_view(0, false);
    assert_eq!(hub.guests[0].max_unacknowledged, 10);
    assert_eq!(hub.guests[0].chunks_per_tick, 64.0);

    // Teleport 50 chunks away: resets to ACK-paced slow-start instead of blasting 10 x 64 chunks.
    hub.guests.update(0, |g| {
        g.position = [800.0, 64.0, 0.0]; // chunk (50, 0)
    });
    hub.update_view(0, false);
    assert_eq!(hub.guests[0].max_unacknowledged, 1);
    assert_eq!(hub.guests[0].chunks_per_tick, 9.0);
    assert_eq!(hub.guests[0].batch_quota, 9.0);

    // Dimension change resets center to None after first_batch_sent: also damps back to slow-start.
    hub.guests.update(0, |g| {
        g.center = None;
        g.max_unacknowledged = 10;
        g.chunks_per_tick = 64.0;
        g.batch_quota = 64.0;
    });
    hub.update_view(0, false);
    assert_eq!(hub.guests[0].max_unacknowledged, 1);
    assert_eq!(hub.guests[0].chunks_per_tick, 9.0);
}

#[test]
fn dimension_passes_ping_once_without_advancing_the_deadline_clock() {
    use horizon_anticheat::Config;
    let (mut hub, _rx) = hub_with_a_guest();
    hub.set_anticheat(Config {
        log: String::new(),
        ..Config::default()
    });
    hub.guests.update(0, |g| {
        g.loaded = true;
        g.record = Some(Default::default());
    });
    hub.ticks = 50;
    hub.config.dimension = "minecraft:the_nether".into();
    hub.anticheat_ping();
    assert_eq!(hub.guests[0].record.as_ref().unwrap().last_pinged(), None);
    hub.config.dimension = "minecraft:overworld".into();
    hub.anticheat_ping();
    assert_eq!(
        hub.guests[0].record.as_ref().unwrap().last_pinged(),
        Some(50)
    );
    hub.anticheat_ping();
    assert_eq!(hub.ticks, 50);
    assert_eq!(
        hub.guests[0].record.as_ref().unwrap().last_pinged(),
        Some(50)
    );

    let (mut server_hub, _rx2) = hub_with_a_guest();
    server_hub.set_anticheat(Config {
        log: String::new(),
        ..Config::default()
    });
    server_hub.ticks = 40;
    hub.copy_region_settings(&server_hub);
    assert_eq!(hub.ticks, 50);
    hub.ticks += 1;
    hub.anticheat_ping();
    assert_eq!(
        hub.guests[0].record.as_ref().unwrap().last_pinged(),
        Some(51)
    );
}

#[test]
fn a_transferred_record_accepts_an_outstanding_ping_from_a_faster_region() {
    use horizon_anticheat::Config;
    let (mut hub, _rx) = hub_with_a_guest();
    hub.set_anticheat(Config {
        log: String::new(),
        ..Config::default()
    });
    hub.ticks = 40;
    hub.guests
        .update(0, |g| g.record.get_or_insert_default().pinged(50));
    hub.anticheat_pong(0, 51);
    assert_eq!(hub.guests[0].record.as_ref().unwrap().seen(), None);
    hub.anticheat_pong(0, 50);
    assert_eq!(hub.guests[0].record.as_ref().unwrap().seen(), Some(50));
    assert_eq!(hub.ticks, 40);
}

#[test]
fn anticheat_ping_only_pings_guests_in_hub_dimension() {
    use horizon_anticheat::Config;
    let (mut hub, rx) = hub_with_a_guest();
    let config = Config {
        log: String::new(),
        ..Config::default()
    };
    hub.set_anticheat(config);
    hub.guests.update(0, |g| {
        g.dimension = "minecraft:the_end".into();
        g.record.get_or_insert_default();
    });
    hub.config.dimension = "minecraft:overworld".into();
    hub.ticks = 10;
    hub.anticheat_ping();
    assert_eq!(hub.guests[0].record.as_ref().unwrap().unanswered(), 0);
    assert!(rx.try_recv().is_err());

    hub.config.dimension = "minecraft:the_end".into();
    hub.ticks = 11;
    hub.anticheat_ping();
    assert_eq!(hub.guests[0].record.as_ref().unwrap().unanswered(), 1);
    assert!(rx.try_recv().is_ok());
}

#[test]
fn awaiting_teleport_resend_waits_for_congested_backlog() {
    use horizon_anticheat::Config;
    use horizon_protocol::packets::play::{AcceptTeleportation, MovePlayerPos};
    let (mut hub, _rx) = hub_with_a_guest();
    let config = Config {
        log: String::new(),
        ..Config::default()
    };
    hub.set_anticheat(config);
    hub.guests.update(0, |g| {
        g.loaded = true;
        g.load_timeout = 0;
        g.landing = false;
    });
    assert!(hub.guests[0].client_loaded());
    hub.ticks = 100;
    hub.resend_teleport(0, Some([10.0, 64.0, 10.0]));
    let first_id = hub.guests[0].awaiting_teleport.unwrap().0;

    // Simulate 40 unanswered pings (queue delay > 20 ticks).
    hub.guests.update(0, |g| {
        let rec = g.record.get_or_insert_default();
        for t in 1..=40 {
            rec.pinged(t);
        }
    });
    // 25 ticks later: must NOT rotate teleport_counter while backlog is 40 ticks.
    hub.ticks = 125;
    hub.guests.update(0, |g| {
        g.inbox
            .push_back(InboxItem::uncredited(S::MovePlayerPos(MovePlayerPos {
                x: 10.0,
                y: 64.0,
                z: 10.0,
                flags: 1,
            })));
    });
    let _ = drain(&mut hub);
    assert_eq!(
        hub.guests[0].awaiting_teleport.map(|(id, _)| id),
        Some(first_id),
        "teleport ID rotated while outbound queue was congested"
    );

    // Delayed AcceptTeleportation(first_id) now clears awaiting_teleport cleanly.
    hub.guests.update(0, |g| {
        g.inbox
            .push_back(InboxItem::uncredited(S::AcceptTeleportation(
                AcceptTeleportation {
                    id: first_id,
                    x: 10.0,
                    y: 64.0,
                    z: 10.0,
                    yaw: 0.0,
                    pitch: 0.0,
                },
            )));
    });
    let _ = drain(&mut hub);
    assert!(hub.guests[0].awaiting_teleport.is_none());
}

#[test]
fn chunk_batch_backpressure_and_congested_mob_throttling() {
    use crate::lan::entity::EntityState;
    use horizon_client_render::chunk::Chunk;
    use horizon_protocol::ids::play::clientbound as pid;
    use horizon_protocol::packets::play::ChunkBatchReceived;
    use std::net::{IpAddr, Ipv4Addr, SocketAddr};
    use std::sync::atomic::Ordering;

    let (mut hub, rx) = hub_with_a_guest();
    // Smooth max_unacknowledged ramp: 1 -> 2 (not jumping 1 -> 10 on first ACK).
    assert_eq!(hub.guests[0].max_unacknowledged, 1);
    hub.guests.update(0, |g| {
        g.inbox
            .push_back(InboxItem::uncredited(S::ChunkBatchReceived(
                ChunkBatchReceived {
                    chunks_per_tick: 64.0,
                },
            )));
    });
    let _ = drain(&mut hub);
    assert_eq!(hub.guests[0].max_unacknowledged, 2);

    // Pause next_batch when network guest pending >= 256 KiB.
    let mut world = World::new(horizon_world::registry::BlockStateId(0), 0);
    let mut chunk = Chunk::empty(0, 0);
    chunk.lit = true;
    world.chunks.insert((0, 0), chunk.into());
    hub.guests.update(0, |g| {
        g.loaded = true;
        g.address = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(192, 0, 2, 1)), 25565);
        g.placed_at = 0;
        g.unacknowledged = 0;
        g.chunk_queue.clear();
        g.chunk_queue.push((0, 0));
        g.sender.pending.store(300 << 10, Ordering::Relaxed);
    });
    hub.ticks = 10;
    assert!(hub.next_batch(0, &world, None).is_none());
    hub.guests[0].sender.pending.store(0, Ordering::Relaxed);
    assert!(hub.next_batch(0, &world, None).is_some());

    // Congested viewer throttles redundant non-player living-mob motion/head updates
    // while never dropping player updates.
    hub.guests.update(0, |g| {
        g.position = [0.5, 64.0, 0.5];
        g.sent_chunks.insert((0, 0));
    });
    hub.entity_types.insert("minecraft:sheep".into(), 100);
    hub.entity_types.insert("minecraft:player".into(), 149);
    let mut sheep = EntityState::default();
    sheep.reset(500, 500, "minecraft:sheep");
    sheep.position = [2.0, 64.0, 2.0];
    sheep.stepped = true;
    sheep.velocity = [0.2, 0.0, 0.1];
    sheep.head_yaw = 45.0;
    let mut player = EntityState::default();
    player.reset(501, 501, "minecraft:player");
    player.position = [2.0, 64.0, 2.0];
    player.stepped = true;
    player.velocity = [0.2, 0.0, 0.1];
    player.head_yaw = 45.0;

    let mut next_entity = 1000;
    let border = crate::worldborder::WorldBorder::default();
    let initial = [sheep.clone(), player.clone()];
    let mut ctx = TickCtx {
        sea_level: 63,
        world: &mut world,
        entities: &initial,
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
    // Initial pairing tick (uncongested)
    hub.guests[0].sender.pending.store(0, Ordering::Relaxed);
    hub.track_entities(&mut ctx);
    while rx.try_recv().is_ok() {}

    // Next 3 ticks (uncongested baseline): verify sheep emits motion/head updates normally
    // (living mobs have update_interval = 3).
    let mut baseline_sheep = 0usize;
    for step in 0..3u64 {
        sheep.velocity = [0.25 + step as f64 * 0.05, 0.0, 0.15];
        sheep.head_yaw = 60.0 + step as f32 * 15.0;
        sheep.needs_sync = true;
        player.velocity = [0.25 + step as f64 * 0.05, 0.0, 0.15];
        player.head_yaw = 60.0 + step as f32 * 15.0;
        player.needs_sync = true;
        let baseline = [sheep.clone(), player.clone()];
        let mut ctx_base = TickCtx {
            sea_level: 63,
            world: &mut world,
            entities: &baseline,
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
        hub.ticks = 11 + step;
        hub.track_entities(&mut ctx_base);
        while let Ok(out) = rx.try_recv() {
            let bodies: Vec<Vec<u8>> = match out {
                crate::lan::Out::Packet(b) => vec![b],
                crate::lan::Out::Packets(bs) => bs,
                _ => continue,
            };
            for body in bodies {
                let mut r = horizon_protocol::buf::Reader::new(&body);
                let Ok(pkt_id) = r.varint() else { continue };
                if matches!(pkt_id, pid::SET_ENTITY_MOTION | pid::ROTATE_HEAD) {
                    let Ok(eid) = r.varint() else { continue };
                    if eid == 500 {
                        baseline_sheep += 1;
                    }
                }
            }
        }
    }
    assert!(
        baseline_sheep > 0,
        "uncongested baseline should emit sheep motion/head updates"
    );

    // Next 3 ticks under severe congestion: mutate velocity & head yaw for both.
    hub.guests[0]
        .sender
        .pending
        .store(300 << 10, Ordering::Relaxed);
    let mut sheep_motion_or_head = 0usize;
    let mut player_motion_or_head = 0usize;
    for step in 0..3u64 {
        sheep.velocity = [0.45 + step as f64 * 0.05, 0.0, -0.15];
        sheep.head_yaw = 120.0 + step as f32 * 15.0;
        sheep.needs_sync = true;
        player.velocity = [0.45 + step as f64 * 0.05, 0.0, -0.15];
        player.head_yaw = 120.0 + step as f32 * 15.0;
        player.needs_sync = true;
        let entities = [sheep.clone(), player.clone()];
        let mut ctx = TickCtx {
            sea_level: 63,
            world: &mut world,
            entities: &entities,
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
        hub.ticks = 14 + step;
        hub.track_entities(&mut ctx);
        while let Ok(out) = rx.try_recv() {
            let bodies: Vec<Vec<u8>> = match out {
                crate::lan::Out::Packet(b) => vec![b],
                crate::lan::Out::Packets(bs) => bs,
                _ => continue,
            };
            for body in bodies {
                let mut r = horizon_protocol::buf::Reader::new(&body);
                let Ok(pkt_id) = r.varint() else { continue };
                let eid = r.varint().unwrap_or(-1);
                if matches!(pkt_id, pid::SET_ENTITY_MOTION | pid::ROTATE_HEAD) {
                    if eid == 500 {
                        sheep_motion_or_head += 1;
                    } else if eid == 501 {
                        player_motion_or_head += 1;
                    }
                }
            }
        }
    }
    assert_eq!(
        sheep_motion_or_head, 0,
        "severe congestion must suppress non-player living-mob motion/head spam"
    );
    assert!(
        player_motion_or_head > 0,
        "player motion/head packets must never be throttled"
    );
}

/// 209 mobs for 400 ticks at a held load, then 100 ticks stopped and the drain: what is saved, and
/// how old what the client holds gets. The send queue's counter is set each tick, since nothing in
/// a test takes from it.
#[test]
fn dense_mob_farm_constrained_link_reduces_outbound_bytes_without_culling() {
    use crate::lan::entity::EntityState;
    use std::collections::HashMap;
    use std::sync::atomic::Ordering;
    const MOVING: u64 = 400;
    const STILL: u64 = 100;

    let run = |pending: usize| {
        let (mut hub, rx) = hub_with_a_guest();
        let mut world = World::new(horizon_world::registry::BlockStateId(0), 0);
        hub.guests.update(0, |g| {
            g.position = [8.0, 64.0, 8.0];
            for cx in -4..=4 {
                for cz in -4..=4 {
                    g.sent_chunks.insert((cx, cz));
                }
            }
        });
        hub.entity_types.insert("minecraft:sheep".into(), 100);
        let mut mobs: Vec<EntityState> = (0..209usize)
            .map(|i| {
                let mut e = EntityState::default();
                let id = 1000 + i as i32;
                e.reset(id, id as u128, "minecraft:sheep");
                e.position = [4.0 + (i % 15) as f64, 64.0, 4.0 + (i / 15) as f64];
                e.stepped = true;
                e
            })
            .collect();
        let border = crate::worldborder::WorldBorder::default();
        let mut next_entity = 5000u32;
        let mut bytes = 0usize;
        // (id, kind) -> (tick, body) of the last one delivered.
        let mut last: HashMap<(i32, i32), (u64, Vec<u8>)> = HashMap::new();
        let mut oldest: HashMap<i32, u64> = HashMap::new();
        // Spawn tick, then moving, still under the same load, then the drain.
        for tick in 0..=MOVING + STILL + 3 {
            let drain = tick > MOVING + STILL;
            hub.guests[0].sender.pending.store(
                if tick == 0 || drain { 0 } else { pending },
                Ordering::Relaxed,
            );
            if tick <= MOVING {
                for (i, m) in mobs.iter_mut().enumerate() {
                    let phase = (tick + i as u64) as f64;
                    let stop = tick == MOVING;
                    if !stop {
                        m.position[0] += (phase * 0.37).sin() * 0.04;
                        m.position[2] += (phase * 0.53).cos() * 0.04;
                    }
                    m.velocity = if stop {
                        [0.0; 3]
                    } else {
                        [
                            (phase * 0.21).cos() * 0.08,
                            0.0,
                            (phase * 0.29).sin() * 0.08,
                        ]
                    };
                    m.head_yaw = ((tick * 17 + i as u64 * 13) % 360) as f32;
                    m.needs_sync = true;
                }
            } else {
                for m in &mut mobs {
                    m.needs_sync = false;
                }
            }
            let mut ctx = TickCtx {
                sea_level: 63,
                world: &mut world,
                entities: &mut mobs,
                next_entity: &mut next_entity,
                spawn: [8.0, 64.0, 8.0],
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
            hub.ticks = tick + 1000;
            hub.track_entities(&mut ctx);
            while let Ok(out) = rx.try_recv() {
                let bodies: Vec<Vec<u8>> = match out {
                    crate::lan::Out::Packet(b) => vec![b],
                    crate::lan::Out::Packets(bs) => bs,
                    _ => continue,
                };
                for body in bodies {
                    if tick == 0 {
                        continue;
                    }
                    bytes += body.len() + 2;
                    let mut r = horizon_protocol::buf::Reader::new(&body);
                    let kind = r.varint().unwrap();
                    use horizon_protocol::ids::play::clientbound as pid;
                    if kind == pid::SET_ENTITY_MOTION || kind == pid::ROTATE_HEAD {
                        let id = r.varint().unwrap();
                        last.insert((id, kind), (tick, body.clone()));
                    }
                    // A position sync carries the head angle too.
                    if kind == pid::ENTITY_POSITION_SYNC
                        && let Ok(C::EntityPositionSync(p)) = C::decode(kind, &body[r.position()..])
                    {
                        let head = C::RotateHead(horizon_protocol::packets::play::RotateHead {
                            id: p.id,
                            head_yaw: horizon_protocol::buf::pack_degrees(p.head_yaw),
                        });
                        last.insert((p.id, pid::ROTATE_HEAD), (tick, head.encode()));
                    }
                }
            }
            // Age of what the client holds while the mobs keep changing.
            if (1..MOVING).contains(&tick) {
                for i in 0..209 {
                    use horizon_protocol::ids::play::clientbound as pid;
                    for kind in [pid::SET_ENTITY_MOTION, pid::ROTATE_HEAD] {
                        let age = tick - last.get(&(1000 + i, kind)).map_or(0, |l| l.0);
                        let worst = oldest.entry(kind).or_default();
                        *worst = (*worst).max(age);
                    }
                }
            }
        }
        (bytes, last, oldest)
    };

    let (free_bytes, free_last, _) = run(0);
    for (name, pending) in [("free", 0), ("mild", 128 << 10), ("severe", 300 << 10)] {
        let (bytes, last, oldest) = run(pending);
        use horizon_protocol::ids::play::clientbound as pid;
        for (what, kind) in [
            ("motion", pid::SET_ENTITY_MOTION),
            ("head", pid::ROTATE_HEAD),
        ] {
            // The final state: wrong at the client, or how long after the mobs stopped it arrived
            // before the load ended.
            let (mut wrong, mut never_under_load, mut slowest) = (0, 0, 0);
            for (key, (_, body)) in free_last.iter().filter(|(k, _)| k.1 == kind) {
                match last.get(key) {
                    Some((at, got)) if got == body => {
                        if *at > MOVING + STILL && pending != 0 {
                            never_under_load += 1;
                        } else {
                            slowest = slowest.max(at.saturating_sub(MOVING));
                        }
                    }
                    _ => wrong += 1,
                }
            }
            let held = if name == "severe" { 20 } else { 4 };
            let oldest = oldest.get(&kind).copied().unwrap_or(0);
            assert!(oldest < held, "{name} {what}: held {oldest} ticks");
            assert!(
                slowest < held,
                "{name} {what}: the last change took {slowest} ticks"
            );
            assert_eq!((never_under_load, wrong), (0, 0), "{name} {what}");
        }
        let saved = 100 - 100 * bytes / free_bytes;
        let least = match name {
            "mild" => 40,
            "severe" => 80,
            _ => 0,
        };
        assert!(
            saved >= least,
            "{name}: {saved}% saved of {free_bytes} bytes"
        );
    }
}

#[test]
fn awaiting_teleport_causal_ping_barrier_survives_40s_stall_and_resends_after_barrier() {
    use horizon_anticheat::Config;
    use horizon_protocol::packets::play::{AcceptTeleportation, MovePlayerPos};
    let (mut hub, _rx) = hub_with_a_guest();
    hub.set_anticheat(Config {
        log: String::new(),
        ..Config::default()
    });
    hub.guests.update(0, |g| {
        g.loaded = true;
        g.load_timeout = 0;
        g.landing = false;
        g.placed = true;
        g.record.get_or_insert_default();
    });
    assert!(hub.guests[0].client_loaded());
    hub.ticks = 100;
    hub.resend_teleport(0, Some([10.0, 64.0, 10.0]));
    let first_id = hub.guests[0].awaiting_teleport.unwrap().0;
    assert_eq!(hub.guests[0].teleport_barrier_ping, None);

    // Tick-end ping stamps the causal FIFO barrier strictly after the teleport.
    hub.anticheat_ping();
    assert_eq!(hub.guests[0].teleport_barrier_ping, Some(100));

    // Simulate a 40-second (800-tick) downlink stall with moves arriving every second:
    // the teleport ID must NEVER rotate while the client has not answered ping 100.
    for tick in 101..=900 {
        hub.ticks = tick;
        hub.anticheat_ping();
        if tick % 20 == 0 {
            hub.guests.update(0, |g| {
                g.inbox
                    .push_back(InboxItem::uncredited(S::MovePlayerPos(MovePlayerPos {
                        x: 10.0,
                        y: 64.0,
                        z: 10.0,
                        flags: 1,
                    })));
                g.inbox
                    .push_back(InboxItem::uncredited(S::ClientTickEnd(Default::default())));
            });
            let _ = drain(&mut hub);
            assert_eq!(
                hub.guests[0].awaiting_teleport.map(|(id, _)| id),
                Some(first_id),
                "teleport ID rotated at tick {tick} before barrier ping 100 was answered"
            );
        }
    }

    // Once the client answers ping 100 WITHOUT having confirmed the teleport, vanilla's
    // 20-tick resend kicks in and rotates the teleport ID.
    hub.guests.update(0, |g| {
        g.inbox
            .push_back(InboxItem::uncredited(S::Pong(Ping { id: 100 })));
        g.inbox
            .push_back(InboxItem::uncredited(S::MovePlayerPos(MovePlayerPos {
                x: 10.0,
                y: 64.0,
                z: 10.0,
                flags: 1,
            })));
        g.inbox
            .push_back(InboxItem::uncredited(S::ClientTickEnd(Default::default())));
    });
    let _ = drain(&mut hub);
    let second_id = hub.guests[0].awaiting_teleport.unwrap().0;
    assert_ne!(
        second_id, first_id,
        "missing AcceptTeleportation after passing barrier ping must resend"
    );
    assert_eq!(hub.guests[0].teleport_barrier_ping, None);

    // Accepting the resent id clears both awaiting_teleport and teleport_barrier_ping.
    // Ping 900 left before the resend, so only the next tick's ping can be its barrier.
    hub.ticks = 901;
    hub.anticheat_ping();
    assert_eq!(hub.guests[0].teleport_barrier_ping, Some(901));
    hub.guests.update(0, |g| {
        g.inbox
            .push_back(InboxItem::uncredited(S::AcceptTeleportation(
                AcceptTeleportation {
                    id: second_id,
                    x: 10.0,
                    y: 64.0,
                    z: 10.0,
                    yaw: 0.0,
                    pitch: 0.0,
                },
            )));
    });
    let _ = drain(&mut hub);
    assert!(hub.guests[0].awaiting_teleport.is_none());
    assert_eq!(hub.guests[0].teleport_barrier_ping, None);
}

#[test]
fn awaiting_teleport_fallback_respects_long_backlog_and_high_rtt_without_10s_cap() {
    use horizon_protocol::packets::play::MovePlayerPos;
    use std::sync::atomic::Ordering;

    // Anticheat disabled (no ping barrier): high KeepAlive RTT / queued bytes still prevent
    // premature teleport ID rotation past 10 seconds.
    let (mut hub, _rx) = hub_with_a_guest();
    hub.guests.update(0, |g| {
        g.loaded = true;
        g.load_timeout = 0;
        g.landing = false;
        g.latency.store(8_000, Ordering::Relaxed); // 8s RTT -> ~340 tick wait
    });
    assert!(hub.guests[0].client_loaded());
    hub.ticks = 100;
    hub.resend_teleport(0, Some([10.0, 64.0, 10.0]));
    let first_id = hub.guests[0].awaiting_teleport.unwrap().0;

    // 15 seconds (300 ticks) later: still under 2*RTT + 20 ticks, must NOT rotate.
    hub.ticks = 400;
    hub.guests.update(0, |g| {
        g.inbox
            .push_back(InboxItem::uncredited(S::MovePlayerPos(MovePlayerPos {
                x: 10.0,
                y: 64.0,
                z: 10.0,
                flags: 1,
            })));
        g.inbox
            .push_back(InboxItem::uncredited(S::ClientTickEnd(Default::default())));
    });
    let _ = drain(&mut hub);
    assert_eq!(
        hub.guests[0].awaiting_teleport.map(|(id, _)| id),
        Some(first_id),
        "fallback rotated before 2*RTT elapsed"
    );

    // Once RTT drops to normal, resend triggers after 20 ticks.
    hub.guests[0].latency.store(50, Ordering::Relaxed);
    hub.ticks = 401;
    hub.guests.update(0, |g| {
        g.inbox
            .push_back(InboxItem::uncredited(S::MovePlayerPos(MovePlayerPos {
                x: 10.0,
                y: 64.0,
                z: 10.0,
                flags: 1,
            })));
        g.inbox
            .push_back(InboxItem::uncredited(S::ClientTickEnd(Default::default())));
    });
    let _ = drain(&mut hub);
    assert_ne!(
        hub.guests[0].awaiting_teleport.map(|(id, _)| id),
        Some(first_id),
        "uncongested fallback must resend after 20 ticks"
    );
}

#[test]
fn overdue_unanswered_pings_flag_without_sending_teleport_setback() {
    use crate::lan::prediction::record::UNANSWERED;
    use horizon_anticheat::{Check, CheckMode, Config};

    let (mut hub, _rx) = hub_with_a_guest();
    let mut config = Config {
        log: String::new(),
        ..Config::default()
    };
    config.prediction.mode = CheckMode::FlagAndTemporaryRestriction;
    config.prediction.restrict = 1.0;
    config.prediction.min_samples = 1;
    hub.set_anticheat(config);
    hub.guests.update(0, |g| {
        g.loaded = true;
        g.load_timeout = 0;
        g.landing = false;
        g.placed = true;
        g.record.get_or_insert_default();
    });
    assert!(hub.guests[0].client_loaded());

    let mut events = Vec::new();
    for _ in 0..UNANSWERED + 40 {
        hub.anticheat_tick_end(0, &mut events);
        hub.ticks += 1;
        hub.anticheat_ping();
    }

    let config = &hub.anticheat.as_deref().unwrap().config;
    let level = hub.guests[0]
        .anticheat
        .vl(config, Check::Prediction, hub.ticks);
    assert!(level > 0.0, "overdue pings must still flag prediction VL");
    assert!(
        hub.guests[0].awaiting_teleport.is_none(),
        "overdue unanswered pings must not issue a teleport setback into a stalled link"
    );
}

#[test]
fn tiny_relative_moves_arrive_without_drift_across_congestion_changes() {
    use crate::lan::entity::Tracker;
    use horizon_protocol::packets::play::{MoveEntity, MoveEntityPos, VecDelta};
    let mobs = [17].into_iter().collect();
    let mut tracker = Tracker::default();
    let mut viewer = [0.0; 3];
    let mut server = [0.0; 3];
    let mut positions = std::collections::VecDeque::from([[0.0; 3]]);
    let mut rng = 16807_u32;
    for tick in 0..4096_u64 {
        let mut out = vec![];
        if tick % 16 < 12 {
            let step = std::array::from_fn(|_| {
                rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
                (rng % 513) as i16 - 256
            });
            for (s, d) in server.iter_mut().zip(step) {
                *s += f64::from(d) / 4096.0;
            }
            out.push(
                C::MoveEntityPos(MoveEntityPos(MoveEntity {
                    id: 17,
                    delta: Some(VecDelta::Stepped(vec![(step, 1)], true)),
                    rotation: None,
                    on_ground: true,
                }))
                .encode()
                .into(),
            );
        }
        match tick % 83 {
            0..=73 => mob_flow::pace(&mut tracker, &mut out, &mobs, tick, true),
            74..=78 => mob_flow::pace(&mut tracker, &mut out, &mobs, tick, false),
            _ => mob_flow::flush(&mut tracker, &mut out),
        }
        for body in out {
            let mut r = horizon_protocol::buf::Reader::new(&body);
            let C::MoveEntityPos(p) = C::decode(r.varint().unwrap(), r.rest()).unwrap() else {
                panic!("move")
            };
            viewer = p.0.delta.unwrap().end(viewer);
        }
        // The viewer may lag by at most three ticks under severe congestion
        // or one tick under moderate congestion. Any skipped delta would
        // leave it off the recorded trajectory even after the queue drains.
        positions.push_front(server);
        positions.truncate(4);
        let lag = match tick % 83 {
            0..=73 => 3,
            74..=78 => 1,
            _ => 0,
        };
        assert!(
            positions.iter().take(lag + 1).any(|&p| p == viewer),
            "tick {tick}: viewer {viewer:?}, server {server:?}"
        );
        if tick % 16 == 15 || lag == 0 {
            assert_eq!(viewer, server, "tick {tick}");
        }
    }
}

#[test]
fn a_held_head_turn_arrives_once_the_mob_holds_still() {
    use crate::lan::entity::Tracker;
    use horizon_protocol::packets::play::RotateHead;
    let mobs = [17].into_iter().collect();
    let head = |yaw| -> crate::lan::Body {
        C::RotateHead(RotateHead {
            id: 17,
            head_yaw: yaw,
        })
        .encode()
        .into()
    };
    for drain_by_flush in [false, true] {
        let mut tracker = Tracker::default();
        for yaw in [1, 2] {
            let mut out = vec![head(yaw)];
            mob_flow::pace(&mut tracker, &mut out, &mobs, 1, true);
            assert!(out.is_empty());
        }
        let mut out = vec![];
        if drain_by_flush {
            mob_flow::flush(&mut tracker, &mut out);
        } else {
            for tick in 2..6 {
                let mut sent = vec![];
                mob_flow::pace(&mut tracker, &mut sent, &mobs, tick, false);
                out.append(&mut sent);
            }
        }
        assert_eq!(out.len(), 1);
        assert_eq!(&out[0][..], &head(2)[..]);
    }
}

#[test]
fn a_landing_mobs_zero_velocity_goes_with_its_position_sync() {
    use crate::lan::entity::Tracker;
    use horizon_protocol::packets::play::{EntityPositionSync, PositionPath, SetEntityMotion};
    let mobs = [17].into_iter().collect();
    let stopped: crate::lan::Body = C::SetEntityMotion(SetEntityMotion {
        id: 17,
        velocity: [0.0; 3],
    })
    .encode()
    .into();
    let landed: crate::lan::Body = C::EntityPositionSync(EntityPositionSync {
        id: 17,
        path: PositionPath::Linear([1.0, 64.0, 1.0]),
        yaw: 0.0,
        pitch: 0.0,
        head_yaw: 0.0,
        on_ground: true,
    })
    .encode()
    .into();
    let mut tracker = Tracker::default();
    let mut out = vec![stopped.clone(), landed.clone()];
    mob_flow::pace(&mut tracker, &mut out, &mobs, 1, true);
    // The stop goes at once, ahead of the landing.
    assert_eq!(out.len(), 2);
    assert_eq!(&out[0][..], &stopped[..]);
    assert_eq!(&out[1][..], &landed[..]);
}

#[test]
fn held_turns_and_motion_arrive_within_their_periods_and_a_stop_at_once() {
    use crate::lan::entity::Tracker;
    use horizon_protocol::packets::play::{RotateHead, SetEntityMotion};
    let mobs = [17].into_iter().collect();
    let motion = |x: f64| -> crate::lan::Body {
        C::SetEntityMotion(SetEntityMotion {
            id: 17,
            velocity: [x, 0.0, 0.0],
        })
        .encode()
        .into()
    };
    let mut tracker = Tracker::default();
    let (mut heads, mut motions) = (vec![], vec![]);
    for tick in 0..100_u64 {
        let head: crate::lan::Body = C::RotateHead(RotateHead {
            id: 17,
            head_yaw: (tick % 90) as i8,
        })
        .encode()
        .into();
        let mut out = vec![head, motion(1.0)];
        mob_flow::pace(&mut tracker, &mut out, &mobs, tick, true);
        for body in out {
            if body[..] == motion(1.0)[..] {
                motions.push(tick);
            } else {
                heads.push(tick);
            }
        }
    }
    let sent = vec![3, 23, 43, 63, 83];
    assert_eq!((motions, heads), (sent.clone(), sent));
    let mut out = vec![motion(0.0)];
    mob_flow::pace(&mut tracker, &mut out, &mobs, 100, true);
    assert_eq!(out.len(), 1);
    assert_eq!(&out[0][..], &motion(0.0)[..]);
    let mut rest = vec![];
    mob_flow::flush(&mut tracker, &mut rest);
    assert!(
        rest.iter().all(|b| b[..] != motion(1.0)[..]),
        "the stop replaced it"
    );
}

#[test]
fn a_held_turn_arrives_though_its_own_tick_was_skipped() {
    use crate::lan::entity::Tracker;
    use horizon_protocol::packets::play::RotateHead;
    let mobs = [17].into_iter().collect();
    let mut tracker = Tracker::default();
    let mut arrived = vec![];
    // Mob 17's own ticks are 3, 23, 43 and 63, and the region skips them all.
    for tick in (4..70_u64).filter(|tick| tick % 20 != 3) {
        let mut out = vec![
            C::RotateHead(RotateHead {
                id: 17,
                head_yaw: tick as i8,
            })
            .encode()
            .into(),
        ];
        mob_flow::pace(&mut tracker, &mut out, &mobs, tick, true);
        if !out.is_empty() {
            arrived.push(tick);
        }
    }
    assert_eq!(arrived, [24, 45, 66]);
}

#[test]
fn a_newer_head_angle_drops_the_held_turn() {
    use crate::lan::entity::Tracker;
    use horizon_protocol::head_rotation_sync::{self, Head, Message};
    use horizon_protocol::packets::custom_payload::CustomPayload;
    use horizon_protocol::packets::play::{EntityPositionSync, PositionPath, RotateHead};
    let mobs = [17].into_iter().collect();
    let turn: crate::lan::Body = C::RotateHead(RotateHead {
        id: 17,
        head_yaw: 1,
    })
    .encode()
    .into();
    let sync: crate::lan::Body = C::EntityPositionSync(EntityPositionSync {
        id: 17,
        path: PositionPath::Linear([1.0, 64.0, 1.0]),
        yaw: 0.0,
        pitch: 0.0,
        head_yaw: 90.0,
        on_ground: true,
    })
    .encode()
    .into();
    let exact: crate::lan::Body = C::CustomPayload(CustomPayload {
        channel: head_rotation_sync::CHANNEL.into(),
        data: head_rotation_sync::encode(&Message {
            heads: vec![Head { id: 17, yaw: 90.0 }],
        })
        .unwrap(),
    })
    .encode()
    .into();
    for newer in [sync, exact] {
        let mut tracker = Tracker::default();
        let mut out = vec![turn.clone()];
        mob_flow::pace(&mut tracker, &mut out, &mobs, 1, true);
        let mut out = vec![newer.clone()];
        mob_flow::pace(&mut tracker, &mut out, &mobs, 2, true);
        mob_flow::flush(&mut tracker, &mut out);
        assert_eq!(out.len(), 1);
        assert_eq!(&out[0][..], &newer[..]);
    }
}
