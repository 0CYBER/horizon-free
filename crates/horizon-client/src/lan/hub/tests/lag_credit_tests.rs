//! The replay's backlog credit through what drops the replay: a respawn and a level change top a
//! spent credit up to one honest lag burst (140 ticks at 68 each) at most once in 10 minutes, and a
//! reconnect within those 10 minutes comes back with the credit it left with.
use super::pending_move_tests::with_input_context;
use super::*;
use crate::lan::prediction::LagCredit;

/// One honest lag burst: 140 ticks at 68 each.
const FLOOR: u32 = 9_520;
/// 10 minutes of hub ticks.
const TEN_MINUTES: u64 = 12_000;

fn spent(hub: &mut Hub) {
    hub.guests.update(0, |g| {
        g.record.get_or_insert_default().lag.left = Some(0);
    });
}

fn left(hub: &Hub) -> Option<u32> {
    hub.guests[0].record.as_ref().and_then(|r| r.lag.left)
}

#[test]
fn a_respawn_or_a_level_change_tops_a_spent_credit_up_once_in_ten_minutes() {
    let drops: [fn(&mut Hub); 2] = [
        |hub| with_input_context(|ctx| hub.respawn(0, [0.5, 64.0, 0.5], None, ctx)),
        |hub| {
            with_input_context(|ctx| hub.change_level(0, [0.5, 64.0, 0.5], 0.0, None, true, 0, ctx))
        },
    ];
    for (k, drop) in drops.into_iter().enumerate() {
        let (mut hub, _rx) = hub_with_a_guest();
        hub.ticks = 1_000;
        spent(&mut hub);
        drop(&mut hub);
        assert_eq!(left(&hub), Some(FLOOR), "drop {k}: topped up");
        // Spent again at once: the next drop within 10 minutes tops nothing up.
        spent(&mut hub);
        hub.ticks += TEN_MINUTES - 1;
        drop(&mut hub);
        assert_eq!(left(&hub), Some(0), "drop {k}: once in 10 minutes");
        hub.ticks += 1;
        drop(&mut hub);
        assert_eq!(left(&hub), Some(FLOOR), "drop {k}: again after 10 minutes");
        // A credit above the floor is kept as it is.
        hub.guests
            .update(0, |g| g.record.as_mut().unwrap().lag.left = Some(FLOOR + 1));
        hub.ticks += TEN_MINUTES;
        drop(&mut hub);
        assert_eq!(left(&hub), Some(FLOOR + 1), "drop {k}: above the floor");
    }
}

/// A new connection of player `uuid` (a reconnect, or a second login).
fn joined(uuid: u128, conn: u32) -> crate::lan::Joined {
    let (tx, _rx) = std::sync::mpsc::channel();
    crate::lan::Joined {
        conn,
        uuid,
        name: "Bob".into(),
        properties: Vec::new(),
        info: horizon_protocol::packets::configuration::ClientInformation::new(8),
        brand: "vanilla".into(),
        sender: crate::lan::PlayerSender::new(tx, std::sync::Arc::default()),
        latency: std::sync::Arc::new(std::sync::atomic::AtomicI32::new(0)),
        address: "127.0.0.1:25565".parse().unwrap(),
        expected: false,
    }
}

#[test]
fn a_reconnect_within_ten_minutes_comes_back_with_the_credit_it_left_with() {
    // Left with a credit above the floor, spent below it but topped up a minute before, spent
    // with no top-up for 10 minutes; back 5 seconds later, or 10 minutes later.
    for (k, (lag, back_after, back)) in [
        (Some(FLOOR + 68), None, 100, Some(FLOOR + 68)),
        (Some(0), Some(50_000 - 1_200), 100, Some(0)),
        (Some(0), Some(50_000 - TEN_MINUTES), 100, Some(FLOOR)),
        (Some(0), None, TEN_MINUTES, None),
    ]
    .into_iter()
    .map(|(left, topped_up, after, back)| (LagCredit { left, topped_up }, after, back))
    .enumerate()
    {
        let (mut hub, _rx) = hub_with_a_guest();
        hub.set_anticheat(horizon_anticheat::Config::default());
        hub.ticks = 50_000;
        let uuid = hub.guests[0].uuid;
        hub.guests
            .update(0, |g| g.record.get_or_insert_default().lag = lag);
        hub.remove_guest(0, "left");
        hub.ticks += back_after;
        // Admitted: the credit is on its record before any packet of its is heard.
        with_input_context(|ctx| hub.admit(joined(uuid, 2), ctx));
        assert_eq!(left(&hub), back, "leave {k}");
    }
}

#[test]
fn a_second_login_goes_on_with_the_lower_credit_and_the_last_top_up() {
    let (mut hub, _rx) = hub_with_a_guest();
    hub.set_anticheat(horizon_anticheat::Config::default());
    hub.ticks = 50_000;
    let uuid = hub.guests[0].uuid;
    // Topped up a minute ago and spent since.
    hub.guests.update(0, |g| {
        g.record.get_or_insert_default().lag = LagCredit {
            left: Some(0),
            topped_up: Some(50_000 - 1_200),
        };
    });
    // The same player logs in again before the first connection is gone.
    with_input_context(|ctx| hub.admit(joined(uuid, 2), ctx));
    hub.remove_guest(0, "logged in from another location");
    assert_eq!(hub.guests[0].conn, 2);
    assert_eq!(left(&hub), Some(0));
    // Nor does a respawn right after it top the credit up again within the 10 minutes.
    with_input_context(|ctx| hub.respawn(0, [0.5, 64.0, 0.5], None, ctx));
    assert_eq!(left(&hub), Some(0));
    // A second login of a player whose last top-up is older gets the floor, as a reconnect does.
    let (mut hub, _rx) = hub_with_a_guest();
    hub.set_anticheat(horizon_anticheat::Config::default());
    hub.ticks = 50_000;
    spent(&mut hub);
    with_input_context(|ctx| hub.admit(joined(uuid, 2), ctx));
    hub.remove_guest(0, "logged in from another location");
    assert_eq!(left(&hub), Some(FLOOR));
}
