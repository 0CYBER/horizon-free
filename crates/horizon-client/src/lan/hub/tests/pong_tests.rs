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
