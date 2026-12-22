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
