//! A player's replay at one server tick: what the game runs for each guest (`Game::guest_replay`),
//! and what the anticheat's recorder plays again from a window file ([`super::window`]).
use super::record::Record;
use super::{Over, Replay};
use crate::motion::PlayerMotion;
use crate::sprint::Keys;

/// What the server knows of the player at its tick, besides its record and its body.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Turn {
    /// What moves the player isn't its own movement (a vehicle, a bed), or the server holds it:
    /// the replay starts again at the teleport that ends it (dismountTo, stopSleeping, respawn).
    pub held: bool,
    /// A teleport not yet accepted (a setback): the client still moves on its own until it hears
    /// it, and the replay follows, but nothing counts.
    pub waiting: bool,
    /// The server's own position for the player, where a replay that lost the record starts again.
    pub position: [f64; 3],
    /// The prediction's tolerance and the blatant check's speed, infinite where a check is off.
    pub tolerance: f64,
    pub blatant_speed: f64,
}

/// How the turn went, for the recorder: whether the replay was made anew from the server's copy
/// of the player, and how many client ticks the replay it ended with played.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Turned {
    pub fresh: bool,
    pub plays: u64,
}

/// The record's ticks since the server's last tick, played again; the ticks that landed off, when
/// they count. `server` is the server's copy of the player.
pub fn turn(
    record: &mut Record,
    replay: &mut Option<Box<Replay>>,
    server: &PlayerMotion,
    turn: Turn,
    run: impl FnMut(&mut PlayerMotion, Keys, bool) -> crate::Result<()>,
) -> (Option<Over>, Turned) {
    let mut run = run;
    let mut turned = Turned::default();
    let mut from = replay.as_deref().map(|r| r.played);
    // What a replay made anew keeps of the last one: its credit for backlogs. A setback (a
    // teleport), a lost record, riding or sleeping must not hand a client that keeps its pongs
    // back a new one: while no replay plays, the record keeps it.
    let credit = replay.as_deref().map(|r| r.lag_credit).or(record.lag.left);
    let paid = replay.as_deref().and_then(|r| r.paid);
    if let Some(restart) = record.take_restart() {
        // What the client keeps through a teleport (its jump delay, a glide...) is the last
        // replay's, once it has played the ticks before it. The client's motion through the
        // teleport is its own (an End gateway's), and a replay that was excused when the teleport
        // came may be off in what it can't see: either way the replay finds the client again.
        let mut excused = restart.kept_motion;
        let kept = replay.take().and_then(|mut replay| {
            let finished = replay.finish(record, server, &restart, &mut run);
            excused |= replay.excused();
            finished.then_some(replay)
        });
        let mut next = kept.unwrap_or_else(|| {
            turned.fresh = true;
            from = Some(restart.ended);
            let mut next = Box::new(Replay::new(server, &restart).dressed(record));
            next.lag_credit = credit.unwrap_or(next.lag_credit);
            next.paid = paid;
            record.lag.left = None;
            next
        });
        next.restart(&restart);
        if excused {
            next.excuse();
        }
        *replay = Some(next);
    }
    if turn.held {
        if let Some(held) = replay.take() {
            record.lag.left = Some(held.lag_credit);
        }
        return (None, turned);
    }
    let Some(r) = replay.as_deref_mut() else {
        return (None, turned);
    };
    // Rebase missing or unplayable history, excused until the moves agree.
    let caught = r.catch_up_with(record, server, turn.tolerance, turn.blatant_speed, &mut run);
    turned.plays = from.map_or(0, |from| r.played.saturating_sub(from));
    let Some(over) = caught else {
        let (credit, paid) = (r.lag_credit, r.paid);
        let mut rebased = Box::new(Replay::rebased(server, turn.position, record));
        rebased.lag_credit = credit;
        rebased.paid = paid;
        *replay = Some(rebased);
        turned = Turned {
            fresh: true,
            plays: 0,
        };
        return (None, turned);
    };
    if (over.ticks == 0 && over.gross == 0) || turn.waiting {
        return (None, turned);
    }
    (Some(over), turned)
}
