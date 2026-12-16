//! Anticheat lag suppression (`MSPT > 40 ms` or post-stall grace) and cross-region operator alerts.
use super::*;
use crate::lan::Out;
use horizon_anticheat::{Check, Config};
use std::time::Duration;

fn decode_system_chats(rx: &std::sync::mpsc::Receiver<Out>) -> Vec<String> {
    let mut out = Vec::new();
    for item in rx.try_iter() {
        let bodies = match item {
            Out::Packet(b) => vec![b],
            Out::Packets(bs) => bs,
            Out::Disconnect(_) => continue,
        };
        for body in bodies {
            let mut reader = horizon_protocol::buf::Reader::new(&body);
            let id = reader.varint().unwrap();
            if let C::SystemChat(p) = C::decode(id, reader.rest()).unwrap() {
                out.push(horizon_protocol::text::plain(
                    &p.content,
                    &Default::default(),
                ));
            }
        }
    }
    out
}

fn lag_test_config() -> Config {
    let mut config = Config {
        log: String::new(),
        strikes: String::new(),
        alerts: true,
        alert_level: 2,
        ..Config::default()
    };
    config.prediction.setback = 1.0;
    config.prediction.alert = 1.0;
    config.prediction.kick = 2.0;
    config.prediction.ban_after = 1;
    config.combat.setback = 1.0;
    config.combat.alert = 1.0;
    config.combat.kick = 2.0;
    config.combat.ban_after = 2;
    config
}

#[test]
fn kick_and_ban_suppressed_during_high_mspt_while_setback_and_alerts_continue() {
    let (mut hub, _cheater_rx) = hub_with_a_guest();
    let op_rx = add_broadcast_test_guest(&mut hub, 2);
    hub.guests.update(1, |g| g.permission = 2);
    hub.set_anticheat(lag_test_config());

    // Push rolling MSPT above 40 ms (20 ticks at 45 ms).
    for _ in 0..20 {
        hub.anticheat_tick(20.0);
        hub.anticheat_record_tick_duration(Duration::from_millis(45));
    }

    let mut events = Vec::new();
    let cancelled = hub.flag(0, Check::Prediction, 5.0, "high mspt test", &mut events);

    // Setback still applies, but kick and ban are suppressed.
    assert!(cancelled, "setback should still cancel the move");
    assert!(
        hub.guests[0].left_reason.is_empty(),
        "player must not be kicked during high MSPT"
    );
    assert!(
        hub.guests[0].awaiting_teleport.is_some(),
        "setback teleport must still be sent during high MSPT"
    );
    assert!(
        !events.iter().any(|e| matches!(e, HostEvent::Ban { .. })),
        "player must not be banned during high MSPT"
    );
    assert!(
        !hub.anticheat_reject_cooldown(999, hub.guests[0].uuid),
        "suppressed kick must not record a kick cooldown"
    );

    // Console warning and operator chat alert are still emitted and annotated.
    assert!(events.iter().any(|e| matches!(
        e,
        HostEvent::Warn(msg)
            if msg.contains("[Anticheat]") && msg.contains("kick suppressed (server lag)")
    )));
    let op_alerts = decode_system_chats(&op_rx);
    assert_eq!(op_alerts.len(), 1);
    assert!(op_alerts[0].contains("[Anticheat]"));
    assert!(op_alerts[0].contains("kick suppressed (server lag)"));
}

#[test]
fn kick_and_ban_suppressed_during_post_stall_grace_and_resumes_after_recovery() {
    let (mut hub, _rx) = hub_with_a_guest();
    hub.set_anticheat(lag_test_config());

    // A >250 ms stall arms the 40-tick post-stall grace window.
    hub.anticheat_tick(20.0);
    hub.anticheat_record_tick_duration(Duration::from_millis(300));

    // Advance 10 fast ticks so rolling MSPT drops below 40 ms ((300 + 50) / 11 = 31.8 ms),
    // leaving only the post-stall grace window active.
    for _ in 0..10 {
        hub.anticheat_tick(20.0);
        hub.anticheat_record_tick_duration(Duration::from_millis(5));
    }

    let mut events = Vec::new();
    let cancelled = hub.flag(0, Check::Combat, 5.0, "post-stall test", &mut events);
    assert!(cancelled, "combat setback still drops attacks");
    assert!(
        hub.guests[0].left_reason.is_empty(),
        "kick must be suppressed during post-stall grace"
    );
    assert!(
        !events.iter().any(|e| matches!(e, HostEvent::Ban { .. })),
        "ban must be suppressed during post-stall grace"
    );
    assert!(events.iter().any(|e| matches!(
        e,
        HostEvent::Warn(msg) if msg.contains("kick suppressed (server lag)")
    )));

    // Advance past the 40-tick post-stall grace window with healthy ticks.
    for _ in 0..35 {
        hub.anticheat_tick(20.0);
        hub.anticheat_record_tick_duration(Duration::from_millis(5));
    }

    events.clear();
    hub.flag(0, Check::Combat, 5.0, "after stall recovery", &mut events);
    assert!(
        !hub.guests[0].left_reason.is_empty(),
        "normal kick must resume once post-stall grace expires"
    );
    // Strike count must be 1 of 2, proving the suppressed flag recorded zero strikes.
    assert!(events.iter().any(|e| matches!(
        e,
        HostEvent::Warn(msg) if msg.contains("kicked (1 of 2 before a ban)")
    )));
}

#[test]
fn normal_kick_and_ban_resume_after_mspt_recovers() {
    let (mut hub, _rx) = hub_with_a_guest();
    hub.set_anticheat(lag_test_config());

    // Lag above 40 ms -> ban_after=1 is suppressed.
    for _ in 0..20 {
        hub.anticheat_tick(20.0);
        hub.anticheat_record_tick_duration(Duration::from_millis(45));
    }
    let mut events = Vec::new();
    hub.flag(0, Check::Prediction, 5.0, "while lagging", &mut events);
    assert!(hub.guests[0].left_reason.is_empty());
    assert!(!events.iter().any(|e| matches!(e, HostEvent::Ban { .. })));

    // Recover rolling MSPT below 40 ms (20 ticks at 10 ms).
    for _ in 0..20 {
        hub.anticheat_tick(20.0);
        hub.anticheat_record_tick_duration(Duration::from_millis(10));
    }
    events.clear();
    hub.flag(
        0,
        Check::Prediction,
        5.0,
        "after mspt recovery",
        &mut events,
    );
    assert!(
        events.iter().any(|e| matches!(e, HostEvent::Ban { .. })),
        "normal ban must resume once MSPT recovers"
    );
    assert!(events.iter().any(|e| matches!(
        e,
        HostEvent::Warn(msg) if msg.contains(", banned")
    )));
}

#[test]
fn anticheat_alerts_route_across_regions_without_double_sending() {
    let (mut server, server_op_rx) = hub_with_a_guest();
    server.guests.update(0, |g| g.permission = 2);
    let server_non_op_rx = add_broadcast_test_guest(&mut server, 2);
    server.guests.update(1, |g| g.permission = 0);
    let server_hidden_op_rx = add_broadcast_test_guest(&mut server, 3);
    server.guests.update(2, |g| {
        g.permission = 3;
        g.info.chat_visibility = 2;
    });

    let mut config = Config {
        log: String::new(),
        strikes: String::new(),
        alerts: true,
        alert_level: 2,
        ..Config::default()
    };
    config.combat.alert = 1.0;
    config.combat.kick = 100.0;
    server.set_anticheat(config);
    server.publish_roster();

    let mut region = server.region_shell();
    let _cheater_rx = add_broadcast_test_guest(&mut region, 90);
    region.guests.update(0, |g| g.permission = 0);
    let region_op_rx = add_broadcast_test_guest(&mut region, 91);
    region.guests.update(1, |g| g.permission = 2);
    region.publish_roster();

    let mut events = Vec::new();
    region.flag(
        0,
        Check::Combat,
        5.0,
        "cross-region alert test",
        &mut events,
    );

    // Operator in another region (server hub) receives the alert once.
    let server_op_alerts = decode_system_chats(&server_op_rx);
    assert_eq!(server_op_alerts.len(), 1);
    assert!(server_op_alerts[0].contains("[Anticheat]"));
    assert!(server_op_alerts[0].contains("cross-region alert test"));

    // Operator in the flagging region receives the alert exactly once (no double-send via roster).
    let region_op_alerts = decode_system_chats(&region_op_rx);
    assert_eq!(region_op_alerts.len(), 1);
    assert!(region_op_alerts[0].contains("[Anticheat]"));

    // Non-operator and hidden-chat operator in the other region receive nothing.
    assert!(decode_system_chats(&server_non_op_rx).is_empty());
    assert!(decode_system_chats(&server_hidden_op_rx).is_empty());
}
