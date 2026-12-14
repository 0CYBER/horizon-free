//! What a bot can tell of its own pull-backs and deaths (horizon-rust/horizon#16273): `pulled_back` alone says how
//! often the server sent a bot back, not why. A roam or walk bot can't see blocks, so one that walks into a wall is
//! sent back every tick until it picks another goal; those are the bot's, not the server's. What a run wants to know
//! is the rest: the pull-backs that come with the join (chunks still arriving, the first moves, a hand-off between
//! regions) and the ones out of the blue.
//!
//! Each pull-back is one of:
//! - `early`: within [`EARLY`] of the bot's join or last respawn;
//! - `repeat`: later, but within [`REPEAT`] of the pull-back before: the same wall again;
//! - `isolated`: neither. These are the ones to look at in the server's `[pullback]` lines.
//!
//! `jump` counts the pull-backs (of any kind) that put the bot more than [`JUMP`] blocks sideways from where its last
//! move said it was: the server had it somewhere older, as after a hand-off or lost moves, not one step refused.
use serde_json::{Value, json};
use std::{
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

/// A pull-back this soon after the bot joined, or after its last respawn, belongs to the join.
pub const EARLY: Duration = Duration::from_secs(10);
/// A pull-back this soon after the one before is the bot walking into the same wall again.
pub const REPEAT: Duration = Duration::from_secs(2);
/// A death this soon after the bot joined, or after its last respawn, is an early death.
pub const EARLY_DEATH: Duration = Duration::from_secs(30);
/// Sideways blocks from where its last move said the bot was. A walking step is 0.28 and the server hears the moves
/// some ticks late, so a bot that is only a few steps ahead of the server's answer stays under it.
pub const JUMP: f64 = 2.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Early,
    Repeat,
    Isolated,
}

/// The kind of a pull-back `since_life` after the bot's join or respawn (None: not known yet, so the join's) and
/// `since_pull` after the previous pull-back, if there was one.
pub fn classify(since_life: Option<Duration>, since_pull: Option<Duration>) -> Kind {
    if since_life.is_none_or(|d| d < EARLY) {
        Kind::Early
    } else if since_pull.is_some_and(|d| d < REPEAT) {
        Kind::Repeat
    } else {
        Kind::Isolated
    }
}

/// The sideways distance between two positions.
pub fn sideways(a: [f64; 3], b: [f64; 3]) -> f64 {
    (a[0] - b[0]).hypot(a[2] - b[2])
}

#[derive(Default)]
pub struct Pulls {
    early: AtomicU64,
    repeat: AtomicU64,
    isolated: AtomicU64,
    jump: AtomicU64,
    deaths_early: AtomicU64,
    /// When the bot joined or last respawned, and when it was last pulled back.
    times: Mutex<(Option<Instant>, Option<Instant>)>,
}

impl Pulls {
    fn times(&self) -> std::sync::MutexGuard<'_, (Option<Instant>, Option<Instant>)> {
        self.times
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The bot joined or respawned: a new life starts.
    pub fn begin_life(&self) {
        self.begin_life_at(Instant::now());
    }

    fn begin_life_at(&self, now: Instant) {
        self.times().0 = Some(now);
    }

    /// The server sent the bot back, `sideways` blocks from where its last move said it was.
    pub fn note(&self, sideways: f64) -> Kind {
        self.note_at(Instant::now(), sideways)
    }

    fn note_at(&self, now: Instant, sideways: f64) -> Kind {
        let mut times = self.times();
        let since = |t: Option<Instant>| t.map(|t| now.saturating_duration_since(t));
        let kind = classify(since(times.0), since(times.1));
        times.1 = Some(now);
        drop(times);
        let counter = match kind {
            Kind::Early => &self.early,
            Kind::Repeat => &self.repeat,
            Kind::Isolated => &self.isolated,
        };
        counter.fetch_add(1, Ordering::Relaxed);
        if sideways > JUMP {
            self.jump.fetch_add(1, Ordering::Relaxed);
        }
        kind
    }

    /// The bot died (SetHealth 0), and will respawn: whether it was soon after its join or its last respawn.
    pub fn died(&self) -> bool {
        self.died_at(Instant::now())
    }

    fn died_at(&self, now: Instant) -> bool {
        let early = self
            .times()
            .0
            .is_none_or(|t| now.saturating_duration_since(t) < EARLY_DEATH);
        if early {
            self.deaths_early.fetch_add(1, Ordering::Relaxed);
        }
        self.begin_life_at(now);
        early
    }

    fn counts(&self) -> [u64; 5] {
        [
            self.early.load(Ordering::Relaxed),
            self.repeat.load(Ordering::Relaxed),
            self.isolated.load(Ordering::Relaxed),
            self.jump.load(Ordering::Relaxed),
            self.deaths_early.load(Ordering::Relaxed),
        ]
    }
}

fn report_of(c: [u64; 5]) -> Value {
    json!({
        "early": c[0],
        "repeat": c[1],
        "isolated": c[2],
        "jump": c[3],
        "deaths_early": c[4],
    })
}

/// One bot's counts for the report.
pub fn report(pulls: &Pulls) -> Value {
    report_of(pulls.counts())
}

/// The counts of every bot added up.
pub fn total<'a>(pulls: impl IntoIterator<Item = &'a Pulls>) -> Value {
    let mut sum = [0u64; 5];
    for p in pulls {
        for (s, c) in sum.iter_mut().zip(p.counts()) {
            *s += c;
        }
    }
    report_of(sum)
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: fn(u64) -> Duration = Duration::from_secs;

    #[test]
    fn a_pull_back_is_early_repeated_or_isolated() {
        // Within 10 s of the join, whatever came before it.
        assert_eq!(classify(Some(S(3)), None), Kind::Early);
        assert_eq!(classify(Some(S(9)), Some(S(1))), Kind::Early);
        // No life started yet: the join's.
        assert_eq!(classify(None, None), Kind::Early);
        // Later: the same wall again within 2 s, or out of the blue.
        assert_eq!(
            classify(Some(S(10)), Some(Duration::from_millis(1999))),
            Kind::Repeat
        );
        assert_eq!(classify(Some(S(60)), Some(S(2))), Kind::Isolated);
        assert_eq!(classify(Some(S(60)), None), Kind::Isolated);
    }

    #[test]
    fn a_bot_that_hits_a_wall_late_in_its_life_has_one_isolated_pull_back_then_repeats() {
        let pulls = Pulls::default();
        let start = Instant::now();
        pulls.begin_life_at(start);
        // The join's own pull-back, then a wall the bot keeps walking into a minute later, a step each tick.
        assert_eq!(pulls.note_at(start + S(4), 0.3), Kind::Early);
        let wall = start + S(60);
        assert_eq!(pulls.note_at(wall, 0.3), Kind::Isolated);
        assert_eq!(
            pulls.note_at(wall + Duration::from_millis(50), 0.3),
            Kind::Repeat
        );
        assert_eq!(
            pulls.note_at(wall + Duration::from_millis(100), 0.3),
            Kind::Repeat
        );
        // Out of the blue again, and the server had the bot 12 blocks off.
        assert_eq!(pulls.note_at(wall + S(30), 12.0), Kind::Isolated);
        assert_eq!(pulls.counts(), [1, 2, 2, 1, 0]);
    }

    #[test]
    fn a_respawn_starts_a_new_life_for_both_pull_backs_and_deaths() {
        let pulls = Pulls::default();
        let start = Instant::now();
        pulls.begin_life_at(start);
        // 40 s in: not an early death. The respawn restarts the clock.
        assert!(!pulls.died_at(start + S(40)));
        assert_eq!(pulls.note_at(start + S(45), 0.1), Kind::Early);
        // 20 s after the respawn: an early death.
        assert!(pulls.died_at(start + S(60)));
        // 100 s after that one, no.
        assert!(!pulls.died_at(start + S(160)));
        assert_eq!(pulls.counts(), [1, 0, 0, 0, 1]);
    }

    #[test]
    fn the_total_adds_every_bot_up() {
        let (a, b) = (Pulls::default(), Pulls::default());
        let start = Instant::now();
        a.begin_life_at(start);
        b.begin_life_at(start);
        a.note_at(start + S(1), 0.0);
        b.note_at(start + S(1), 5.0);
        b.note_at(start + S(50), 0.0);
        let sum = total([&a, &b]);
        assert_eq!(
            sum,
            json!({"early": 2, "repeat": 0, "isolated": 1, "jump": 1, "deaths_early": 0})
        );
        assert_eq!(report(&a)["early"], 1);
    }

    #[test]
    fn sideways_ignores_the_height() {
        assert_eq!(sideways([0.0, 64.0, 0.0], [3.0, 90.0, 4.0]), 5.0);
    }
}
