//! Anticheat lag suppression (`MSPT > 40 ms` or post-stall grace) and cross-region operator alerts.
use super::*;
use crate::lan::Out;
use horizon_anticheat::{Check, CheckMode, Config};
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

/// The hover text of each alert in `rx`: where an alert keeps its detail.
fn decode_alert_hovers(rx: &std::sync::mpsc::Receiver<Out>) -> Vec<String> {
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
            if let C::SystemChat(p) = C::decode(id, reader.rest()).unwrap()
                && let Some(horizon_core::nbt::Tag::List(extra)) = p.content.get("extra")
                && let Some(horizon_core::nbt::Tag::String(v)) = extra
                    .first()
                    .and_then(|e| e.get("hover_event"))
                    .and_then(|h| h.get("value"))
            {
                out.push(v.to_string_lossy().to_string());
            }
        }
    }
    out
}

fn lag_test_config() -> Config {
    let mut config = Config {
        log: String::new(),
        alerts: true,
        alert_level: 2,
        ..Config::default()
    };
    config.prediction.mode = CheckMode::FlagAndTemporaryRestriction;
    config.prediction.restrict = 1.0;
    config.prediction.alert = 1.0;
    config.prediction.min_samples = 1;
    config.combat.mode = CheckMode::FlagAndTemporaryRestriction;
    config.combat.restrict = 1.0;
    config.combat.alert = 1.0;
    config.combat.min_samples = 1;
    config
}

#[test]
fn restrictions_suppressed_during_high_mspt_while_alerts_continue() {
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
    let restricted = hub.flag(0, Check::Prediction, 5.0, "high mspt test", &mut events);

    // Restriction is suppressed during high MSPT, and player is never kicked.
    assert!(
        !restricted,
        "restriction must be suppressed during high MSPT"
    );
    assert!(hub.guests[0].left_reason.is_empty());
    assert!(hub.guests[0].awaiting_teleport.is_none());

    // Console warning and operator chat alert are still emitted and annotated.
    assert!(events.iter().any(|e| matches!(
        e,
        HostEvent::Warn(msg)
            if msg.contains("[Anticheat]") && msg.contains("restriction suppressed (server lag)")
    )));
    let op_alerts = decode_alert_hovers(&op_rx);
    assert_eq!(op_alerts.len(), 1);
    assert!(op_alerts[0].contains("restriction suppressed (server lag)"));
}

#[test]
fn a_flag_below_the_alert_threshold_does_not_hide_the_alert_behind_it() {
    let (mut hub, _cheater_rx) = hub_with_a_guest();
    let op_rx = add_broadcast_test_guest(&mut hub, 2);
    hub.guests.update(1, |g| g.permission = 2);
    let mut config = lag_test_config();
    config.combat.alert = 3.0;
    hub.set_anticheat(config);
    let at = |hub: &mut Hub, now_ms| {
        let anticheat = hub.anticheat.as_mut().unwrap();
        anticheat.set_test_clock_ms(now_ms);
    };

    let mut events = Vec::new();
    at(&mut hub, 60_000.0);
    hub.flag(0, Check::Combat, 2.0, "below the threshold", &mut events);
    assert!(decode_alert_hovers(&op_rx).is_empty());
    at(&mut hub, 61_000.0);
    hub.flag(0, Check::Combat, 2.0, "over the threshold", &mut events);
    let alerts = decode_alert_hovers(&op_rx);
    assert_eq!(alerts.len(), 1, "the burst's first alert is sent");
    assert!(alerts[0].contains("over the threshold"));
    // The alert sent starts the cooldown.
    at(&mut hub, 62_000.0);
    hub.flag(0, Check::Combat, 2.0, "within the cooldown", &mut events);
    assert!(decode_alert_hovers(&op_rx).is_empty());
}

#[test]
fn restrictions_suppressed_during_post_stall_grace_and_resume_after_recovery() {
    let (mut hub, _rx) = hub_with_a_guest();
    hub.set_anticheat(lag_test_config());

    // A >250 ms stall arms the 40-tick post-stall grace window.
    hub.anticheat_tick(20.0);
    hub.anticheat_record_tick_duration(Duration::from_millis(300));

    // Advance 10 fast ticks so rolling MSPT drops below 40 ms, leaving only post-stall grace.
    for _ in 0..10 {
        hub.anticheat_tick(20.0);
        hub.anticheat_record_tick_duration(Duration::from_millis(5));
    }

    let mut events = Vec::new();
    let restricted = hub.flag(0, Check::Combat, 5.0, "post-stall test", &mut events);
    assert!(
        !restricted,
        "restriction must be suppressed during post-stall grace"
    );
    assert!(hub.guests[0].left_reason.is_empty());
    assert!(events.iter().any(|e| matches!(
        e,
        HostEvent::Warn(msg) if msg.contains("restriction suppressed (server lag)")
    )));

    // Advance past the 40-tick post-stall grace window with healthy ticks.
    for _ in 0..35 {
        hub.anticheat_tick(20.0);
        hub.anticheat_record_tick_duration(Duration::from_millis(5));
    }

    events.clear();
    let restricted = hub.flag(0, Check::Combat, 5.0, "after stall recovery", &mut events);
    assert!(
        restricted,
        "temporary restriction must resume after stall recovery"
    );
    assert!(hub.guests[0].left_reason.is_empty(), "never auto-kicks");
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
        alerts: true,
        alert_level: 2,
        ..Config::default()
    };
    config.combat.alert = 1.0;
    config.combat.min_samples = 1;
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
    assert!(server_op_alerts[0].contains("[AC]"));
    assert!(server_op_alerts[0].contains("failed combat"));

    // Operator in the flagging region receives the alert exactly once (no double-send via roster).
    let region_op_alerts = decode_system_chats(&region_op_rx);
    assert_eq!(region_op_alerts.len(), 1);
    assert!(region_op_alerts[0].contains("[AC]"));

    // Non-operator and hidden-chat operator in the other region receive nothing.
    assert!(decode_system_chats(&server_non_op_rx).is_empty());
    assert!(decode_system_chats(&server_hidden_op_rx).is_empty());
}

#[test]
fn combat_flags_use_the_configured_mode_again_after_breaker_cooldown() {
    let (mut hub, _rx) = hub_with_a_guest();
    let mut config = lag_test_config();
    config.circuit_breaker.enabled = true;
    config.circuit_breaker.max_distinct_players = 1;
    config.circuit_breaker.downgrade_to = CheckMode::LogOnly;
    let cooldown = config.circuit_breaker.cooldown_ms;
    hub.set_anticheat(config);

    let mut flag_at = |now| {
        hub.anticheat.as_mut().unwrap().set_test_clock_ms(now);
        hub.flag(0, Check::Combat, 5.0, "test", &mut Vec::new())
    };
    assert!(flag_at(1_000.0));
    assert!(!flag_at(1_001.0));
    assert!(flag_at(1_001.0 + cooldown));
}

/// The flag that trips the circuit breaker says the check is wrong: it kicks nobody. Without the
/// breaker the same flag does.
#[test]
fn the_flag_that_trips_the_breaker_does_not_kick() {
    let kicks = |breaker: bool| {
        let (mut hub, _rx) = hub_with_a_guest();
        let mut config = lag_test_config();
        config.punishment.allow_auto_kick = true;
        config.combat.auto_kick = true;
        config.combat.kick_vl = 1.0;
        config.combat.kick_min_confidence = 0.0;
        config.combat.kick_min_signals = 1;
        config.circuit_breaker.enabled = breaker;
        config.circuit_breaker.max_distinct_players = 1;
        hub.set_anticheat(config);
        hub.anticheat.as_mut().unwrap().set_test_clock_ms(1_000.0);
        let mut events = Vec::new();
        for _ in 0..3 {
            hub.flag(0, Check::Combat, 5.0, "test", &mut events);
        }
        !hub.guests[0].left_reason.is_empty()
    };
    assert!(kicks(false));
    assert!(!kicks(true));
}

/// `/anticheat alerts off` holds for the session: a moderator who comes back gets the alerts again.
#[test]
fn alerts_off_ends_when_the_moderator_leaves() {
    let (mut hub, _rx) = hub_with_a_guest();
    hub.set_anticheat(lag_test_config());
    let uuid = hub.guests[0].uuid;
    let alerts_on = |hub: &Hub| hub.anticheat.as_deref().unwrap().alerts_on_for(uuid);
    (hub.anticheat.as_deref().unwrap()).set_alerts_for(uuid, false);
    assert!(!alerts_on(&hub));
    hub.remove_guest(0, "left");
    assert!(alerts_on(&hub));
}
