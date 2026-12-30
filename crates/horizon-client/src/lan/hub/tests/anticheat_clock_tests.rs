//! Violation-level decay and alert pacing in the hub count milliseconds of the server's wall
//! clock, not server ticks assumed to be 50 ms each.
use super::*;
use horizon_anticheat::{Check, Config};

#[test]
fn combat_decay_and_alert_pacing_count_wall_clock_not_server_ticks() {
    let (mut hub, _rx) = hub_with_a_guest();
    let mut config = Config {
        log: String::new(),
        ..Config::default()
    };
    config.combat.decay = 1.0;
    config.combat.alert = 1.0;
    config.combat.min_samples = 1;
    hub.set_anticheat(config);
    hub.anticheat.as_mut().unwrap().set_test_clock_ms(0.0);

    let mut events = Vec::new();
    hub.flag(0, Check::Combat, 2.5, "test", &mut events);
    assert!(
        !events.is_empty(),
        "the first flag reaches the alert threshold"
    );

    // At 100 ticks a second, 20 server ticks are only 0.2 s of wall time. Counting ticks as
    // 50 ms each would make them a full second: the alert would repeat.
    hub.ticks += 20;
    hub.anticheat.as_mut().unwrap().set_test_clock_ms(200.0);
    events.clear();
    hub.flag(0, Check::Combat, 0.5, "test", &mut events);
    assert!(
        events.is_empty(),
        "alerts are paced a second of the wall clock apart"
    );

    // Decay is 1.0 a second: 2.5 + 0.5 flagged at 200 ms, less 0.4 s of decay at 600 ms.
    let level = |hub: &Hub, now: f64| {
        let ac = hub.anticheat.as_ref().unwrap();
        hub.guests[0]
            .anticheat
            .vl_at(&ac.config, Check::Combat, now)
    };
    assert!((level(&hub, 600.0) - (2.5 - 0.2 + 0.5 - 0.4)).abs() < 1e-3);

    hub.anticheat.as_mut().unwrap().set_test_clock_ms(999.0);
    hub.flag(0, Check::Combat, 0.5, "test", &mut events);
    assert!(
        events.is_empty(),
        "the alert interval is still open at 999 ms"
    );

    hub.anticheat.as_mut().unwrap().set_test_clock_ms(1_000.0);
    hub.flag(0, Check::Combat, 0.5, "test", &mut events);
    assert!(
        !events.is_empty(),
        "the one-second alert cooldown has elapsed"
    );
}

#[test]
fn changing_settings_keeps_the_clock_shared_with_existing_regions() {
    let (mut hub, _rx) = hub_with_a_guest();
    let mut config = Config::default();
    hub.set_anticheat(config.clone());
    let mut region = hub.region_shell();
    let mut busy = hub.region_shell();
    hub.anticheat
        .as_mut()
        .unwrap()
        .set_test_clock_ms(3_600_000.0);
    config.combat.decay = 1.5;
    hub.set_anticheat(config);
    region.copy_region_settings(&hub);
    hub.queued_region_settings().unwrap()(&mut busy);
    for h in [&hub, &region, &busy] {
        assert_eq!(h.anticheat.as_ref().unwrap().now_ms(0), 3_600_000.0);
    }
    hub.anticheat
        .as_mut()
        .unwrap()
        .set_test_clock_ms(3_601_000.0);
    region.copy_region_settings(&hub);
    hub.queued_region_settings().unwrap()(&mut busy);
    for h in [&region, &busy] {
        assert_eq!(h.anticheat.as_ref().unwrap().now_ms(0), 3_601_000.0);
    }
}
