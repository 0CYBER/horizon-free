//! The timer over a server stall: the client's ticks heard while the server is stuck in a tick, or
//! just after, are no sped-up client.
use super::*;
use horizon_anticheat::{Check, Config};
use std::time::{Duration, Instant};

/// The timer's level after the client's `ticks` tick ends are heard `stall_ms` into a server tick.
fn level_after(stall_ms: u64, ticks: usize) -> f32 {
    let (mut hub, _rx) = hub_with_a_guest();
    hub.set_anticheat(Config {
        log: String::new(),
        ..Config::default()
    });
    let mut events = Vec::new();
    hub.anticheat_tick(20.0);
    let ac = hub.anticheat.as_deref_mut().unwrap();
    ac.last_tick = Instant::now().checked_sub(Duration::from_millis(stall_ms));
    for _ in 0..ticks {
        hub.anticheat_tick_end(0, &mut events);
    }
    let anticheat = hub.anticheat.as_deref().unwrap();
    hub.guests[0]
        .anticheat
        .vl_at(&anticheat.config, Check::Timer, anticheat.now_ms(hub.ticks))
}

#[test]
fn the_ticks_a_client_sent_through_a_server_stall_are_not_flagged() {
    // 37 ticks in one server tick is 1.85 s of play: flagged when the tick was a moment ago...
    assert!(level_after(0, 37) > 0.0);
    // ...not when the server was stuck in it for 1.8 s, as on the 12-10 autosaves.
    assert_eq!(level_after(1800, 37), 0.0);
}
