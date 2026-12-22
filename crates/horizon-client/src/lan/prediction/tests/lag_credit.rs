//! A held turn (riding, sleeping) drops the replay but not its backlog credit: the replay that
//! starts again at the teleport ending it goes on with what was left, so dismounting or waking
//! over and over buys no new one.

use super::fuzz::*;
use super::*;
use crate::lan::prediction::turn::{Turn, turn};
use crate::test_fixtures::Vanilla;

#[test]
fn a_held_turn_keeps_the_spent_credit_for_the_next_replay() {
    let Some(f) = fixture() else {
        return;
    };
    let at = [23.5, 5.0, 3.5];
    let body = PlayerMotion::new(&f.motion, Vec3::new(at[0], at[1], at[2])).unwrap();
    let mut record = Record::default();
    let mut replay = None;
    let still = |_: &mut PlayerMotion, _: Keys, _: bool| Ok(());
    let inputs = |held: bool| Turn {
        held,
        waiting: false,
        position: at,
        tolerance: 0.03,
        blatant_speed: 0.25,
    };
    record.teleported(at, false);
    turn(&mut record, &mut replay, &body, inputs(false), still);
    replay.as_deref_mut().expect("a replay").lag_credit = 68;
    // Mounted (or asleep): the replay goes, the credit stays.
    turn(&mut record, &mut replay, &body, inputs(true), still);
    assert!(replay.is_none());
    // Dismounted: the teleport that ends it starts the replay again, with the credit left.
    record.teleported(at, false);
    turn(&mut record, &mut replay, &body, inputs(false), still);
    assert_eq!(replay.as_deref().expect("a replay").lag_credit, 68);
    // A fresh player, never held, starts with the full 200 ticks at 68.
    let (mut record, mut replay) = (Record::default(), None);
    record.teleported(at, false);
    turn(&mut record, &mut replay, &body, inputs(false), still);
    assert_eq!(replay.as_deref().expect("a replay").lag_credit, 13_600);
}

/// A client that keeps every pong back, or answers each 99 ticks late (one short of counting as
/// unanswered), with blocks changing where it goes, flies free only as long as its backlog credit
/// lasts. One that stands where the server has it is never counted.
#[test]
fn late_or_withheld_pongs_and_changes_nearby_excuse_no_longer_than_the_credit() {
    let Some(f) = fixture() else {
        return;
    };
    let at = [23.5, 40.0, 3.5];
    let body = PlayerMotion::new(&f.motion, Vec3::new(at[0], at[1], at[2])).unwrap();
    let still = |_: &mut PlayerMotion, _: Keys, _: bool| Ok(());
    for (flies, late_by) in [false, true]
        .into_iter()
        .flat_map(|flies| [(flies, None), (flies, Some(99))])
    {
        let (mut record, mut replay) = (Record::default(), None);
        record.teleported(at, false);
        let (mut early, mut late) = (0, 0);
        for tick in 1..=600_u64 {
            let x = at[0] + if flies { tick as f64 } else { 0.0 };
            record.changed_near(tick, [x.floor() as i32, 40, 3]);
            record.pinged(tick);
            if let Some(sent) = late_by.and_then(|by| tick.checked_sub(by))
                && sent > 0
            {
                assert!(record.pong(sent, sent));
            }
            record.moved(Some([x, at[1], at[2]]), None, 0);
            record.tick_end(0, false);
            let inputs = Turn {
                held: false,
                waiting: false,
                position: at,
                tolerance: 0.03,
                blatant_speed: 0.25,
            };
            let (over, _) = turn(&mut record, &mut replay, &body, inputs, still);
            let counted = over.map_or(0, |o| o.ticks + o.gross);
            if tick <= 200 {
                early += counted;
            } else if tick > 400 {
                late += counted;
            }
        }
        let case = format!("flies {flies}, late by {late_by:?}");
        assert_eq!(early, 0, "{case}: the lag spike's allowance");
        assert_eq!(late > 0, flies, "counted {late} ticks, {case}");
    }
}

/// An honest client's lag spike: its pongs stop for five seconds while it moves on through blocks
/// the server changed, then they all arrive. Nothing of it is counted, during or after.
#[test]
fn a_lag_spike_with_changes_nearby_is_not_counted() {
    let Some(f) = fixture() else {
        return;
    };
    let at = [23.5, 40.0, 3.5];
    let body = PlayerMotion::new(&f.motion, Vec3::new(at[0], at[1], at[2])).unwrap();
    let still = |_: &mut PlayerMotion, _: Keys, _: bool| Ok(());
    let (mut record, mut replay) = (Record::default(), None);
    record.teleported(at, false);
    let mut x = at[0];
    for tick in 1..=300_u64 {
        let spike = (101..=200).contains(&tick);
        if spike {
            x += 1.0;
            record.changed_near(tick, [x.floor() as i32, 40, 3]);
        }
        record.pinged(tick);
        if !spike {
            // The first answer after the spike answers for the whole of it.
            assert!(record.pong(tick, tick));
        }
        record.moved(Some([x, at[1], at[2]]), None, 0);
        record.tick_end(0, false);
        let inputs = Turn {
            held: false,
            waiting: false,
            position: at,
            tolerance: 0.03,
            blatant_speed: 0.25,
        };
        let (over, _) = turn(&mut record, &mut replay, &body, inputs, still);
        let counted = over.map_or(0, |o| o.ticks + o.gross);
        assert_eq!(counted, 0, "tick {tick}");
    }
}

/// A client in the air over a replay that stands still, so every block it moves is off.
struct Flier {
    record: Record,
    replay: Option<Box<Replay>>,
    body: PlayerMotion,
    x: f64,
    tick: u64,
}

impl Flier {
    fn new(f: &Vanilla) -> Self {
        let at = [23.5, 40.0, 3.5];
        let body = PlayerMotion::new(&f.motion, Vec3::new(at[0], at[1], at[2])).unwrap();
        let mut record = Record::default();
        record.teleported(at, false);
        Self {
            record,
            replay: None,
            body,
            x: at[0],
            tick: 0,
        }
    }

    /// One server tick: the client has answered up to `answered`, flies on if `flies`, and has
    /// a block change near it if `change`. The ticks the prediction counts.
    fn step(&mut self, answered: Option<u64>, flies: bool, change: bool) -> u32 {
        self.tick += 1;
        if flies {
            self.x += 1.0;
        }
        if change {
            let cell = [self.x.floor() as i32, 40, 3];
            self.record.changed_near(self.tick, cell);
        }
        self.record.pinged(self.tick);
        if let Some(answered) = answered.filter(|&a| a > 0) {
            self.record.pong(answered, answered);
        }
        let at = [self.x, 40.0, 3.5];
        self.record.moved(Some(at), None, 0);
        self.record.tick_end(0, false);
        let inputs = Turn {
            held: false,
            waiting: false,
            position: at,
            tolerance: 0.03,
            blatant_speed: 0.25,
        };
        let still = |_: &mut PlayerMotion, _: Keys, _: bool| Ok(());
        let (over, _) = turn(
            &mut self.record,
            &mut self.replay,
            &self.body,
            inputs,
            still,
        );
        over.map_or(0, |o| o.ticks)
    }

    /// A step of a connection `late` pings behind.
    fn late(&mut self, late: u64, flies: bool, change: bool) -> u32 {
        self.step((self.tick + 1).checked_sub(late), flies, change)
    }

    fn credit(&self) -> u32 {
        self.replay.as_deref().expect("a replay").lag_credit
    }

    /// Spends the whole backlog credit, thirty pings behind, flying through changes.
    fn exhaust(&mut self) {
        for _ in 0..100 {
            assert_eq!(self.late(30, false, false), 0);
        }
        while self.credit() >= LAG_COST {
            assert_eq!(self.late(30, true, true), 0);
        }
    }
}

/// A slow connection that has spent all of its credit earns it back by moving as the server
/// does: a piston later on counts for nothing.
#[test]
fn a_slow_connection_recovers_its_credit() {
    let Some(f) = fixture() else {
        return;
    };
    let mut client = Flier::new(f);
    client.exhaust();
    for _ in 0..200 {
        assert_eq!(client.late(30, false, false), 0);
    }
    for tick in 0..60 {
        assert_eq!(client.late(30, tick < 10, tick == 0), 0, "tick {tick}");
    }
}

/// Five seconds without an answer, half a minute after the credit ran out.
#[test]
fn a_lag_spike_after_a_spent_credit_is_not_counted() {
    let Some(f) = fixture() else {
        return;
    };
    let mut client = Flier::new(f);
    client.exhaust();
    for _ in 0..600 {
        assert_eq!(client.late(30, false, false), 0);
    }
    let answered = client.tick - 30;
    for tick in 0..100 {
        assert_eq!(client.step(Some(answered), true, true), 0, "tick {tick}");
    }
    for _ in 0..100 {
        assert_eq!(client.late(30, false, false), 0);
    }
}

#[test]
fn a_client_that_stops_answering_earns_nothing_back() {
    let Some(f) = fixture() else {
        return;
    };
    let mut client = Flier::new(f);
    client.exhaust();
    client.late(30, false, false);
    let (answered, credit) = (client.tick - 30, client.credit());
    for _ in 0..1_200 {
        client.step(Some(answered), false, false);
    }
    assert_eq!(client.credit(), credit);
}

/// Forty client ticks heard at once push the one before them out of the record: with no newer
/// ping answered they still earn nothing.
#[test]
fn a_burst_of_ticks_with_no_newer_answer_earns_nothing() {
    let Some(f) = fixture() else {
        return;
    };
    let mut client = Flier::new(f);
    client.exhaust();
    client.late(30, false, false);
    let (answered, credit) = (client.tick - 30, client.credit());
    for _ in 1..40 {
        client.record.pong(answered, answered);
        client.record.moved(Some([client.x, 40.0, 3.5]), None, 0);
        client.record.tick_end(0, false);
    }
    client.step(Some(answered), false, false);
    assert_eq!(client.credit(), credit);
}

/// Ten minutes of answers 99 pings late, flying through changes all the time, or for two
/// seconds after one of every five: what is excused stays within the credit and what agreeing
/// ticks earn.
#[test]
fn late_answers_excuse_at_most_a_small_share_of_ten_minutes() {
    let Some(f) = fixture() else {
        return;
    };
    for spaced in [false, true] {
        let mut client = Flier::new(f);
        let (mut excused, mut agreeing) = (0, 0);
        for tick in 0..12_000_u64 {
            let flies = !spaced || tick % 100 < 40;
            let counted = client.late(99, flies, !spaced || tick % 100 == 0);
            if counted > 0 {
                // Set back to where the server has it.
                client.x = client.replay.as_deref().expect("a replay").agreed.x;
                client.record.teleported([client.x, 40.0, 3.5], false);
            } else if flies {
                excused += 1;
            } else {
                agreeing += 1;
            }
        }
        // The full credit, about a fifth of the agreeing ticks, and the start, before the
        // first answer has arrived.
        let most = 200 + agreeing / 5 + 200;
        assert!(excused <= most, "spaced {spaced}: {excused} over {most}");
    }
}
