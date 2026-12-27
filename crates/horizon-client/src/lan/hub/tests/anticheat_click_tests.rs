//! `autoclicker`: clicks counted per client tick, and attack held on a block, where `continueAttack`
//! swings the arm every tick it mines.
use super::pending_move_tests::{InboxItem, drain, standing, tick_end};
use super::*;
use horizon_anticheat::{Check, Config};
use horizon_protocol::packets::Empty;

const POS: [i32; 3] = [1, 64, 0];

fn hub() -> Hub {
    let mut hub = standing(false, Vec::new());
    let mut config = Config {
        log: String::new(),
        ..Config::default()
    };
    config.timer.enabled = false;
    hub.set_anticheat(config);
    hub
}

fn dig(action: i32) -> S {
    S::PlayerAction(play::PlayerAction {
        action,
        pos: POS,
        direction: 1,
        sequence: 1,
    })
}

/// One client tick, 50 ms after the last: `packets`, then a swing.
fn tick(hub: &mut Hub, packets: Vec<S>) {
    tick_with_swings(hub, packets, 1);
}

fn tick_with_swings(hub: &mut Hub, packets: Vec<S>, swings: usize) {
    hub.ticks += 1;
    let now = hub.ticks as f64 * 50.0;
    hub.anticheat.as_mut().unwrap().set_test_clock_ms(now);
    hub.guests.update(0, |g| {
        let swings = std::iter::repeat_with(|| S::Punch(Empty)).take(swings);
        let packets = packets.into_iter().chain(swings).chain([tick_end()]);
        g.inbox.extend(packets.map(InboxItem::uncredited));
    });
    drain(hub);
}

fn level(hub: &Hub) -> f32 {
    let ac = hub.anticheat.as_deref().unwrap();
    let at = ac.now_ms(hub.ticks);
    hub.guests[0]
        .anticheat
        .vl_at(&ac.config, Check::Autoclicker, at)
}

#[test]
fn attack_held_on_a_block_is_no_autoclicker() {
    let mut hub = hub();
    tick(&mut hub, vec![dig(0)]);
    for _ in 0..100 {
        tick(&mut hub, Vec::new());
    }
    // Block after block, with the client's five ticks between them.
    for _ in 0..20 {
        tick(&mut hub, vec![dig(3)]);
        for _ in 0..5 {
            tick(&mut hub, Vec::new());
        }
        tick(&mut hub, vec![dig(0)]);
    }
    assert_eq!(level(&hub), 0.0);
}

#[test]
fn a_steady_rate_after_digging_is_still_caught() {
    let mut hub = hub();
    tick(&mut hub, vec![dig(0)]);
    tick(&mut hub, vec![dig(2)]);
    // 13 clicks a second, as the client's ticks have them.
    for t in 0..220 {
        tick_with_swings(&mut hub, Vec::new(), (t + 1) * 13 / 20 - t * 13 / 20);
    }
    assert!(level(&hub) > 0.0);
}
