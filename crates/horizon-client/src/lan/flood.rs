//! How connections end before play, counted for a report once a minute, and the public addresses
//! whose sockets keep closing without a byte: a block would act on those ([`STRIKES`] within
//! [`WINDOW`], for [`BLOCK_FOR`]), but this build only counts them. Nothing is refused here.

use std::{
    cell::Cell,
    collections::{HashMap, VecDeque},
    net::IpAddr,
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant},
};

/// Silent first-byte timeouts within [`WINDOW`] that would block an address.
pub(super) const STRIKES: usize = 8;
pub(super) const WINDOW: Duration = Duration::from_secs(60);
pub(super) const BLOCK_FOR: Duration = Duration::from_secs(600);
/// The most addresses the table keeps: past it, the oldest go, one that would be blocked last.
pub(super) const TRACKED: usize = 4096;
/// How often the report of the counts is due.
pub(super) const REPORT_EVERY: Duration = Duration::from_secs(60);

/// How a network connection's time before play ended: each connection's is counted once.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Outcome {
    /// Closed by the timeout before its first byte.
    Silent,
    /// Closed by the timeout in the handshake, a status exchange or the login.
    LoginTimeout,
    /// Closed by the timeout in configuration.
    ConfigTimeout,
    /// Its session didn't verify.
    VerifyFailed,
    /// Its session couldn't be checked: the session servers failed.
    VerifyUnavailable,
    /// Refused at once: its address had as many waiting as it may.
    CapRefused,
    /// Refused at once: its address had as many connections as it may, playing or not.
    PerAddressRefused,
    /// Refused at once: the server was full and no waiting connection could be closed.
    FullRefused,
    /// Closed by a full server to make room, before its first byte.
    EvictedSilent,
    /// Closed by a full server to make room, after some bytes.
    Evicted,
    /// A status or legacy ping that got its answer.
    StatusAnswered,
    ReachedPlay,
    /// Anything else: the client closed, or the server refused it for a normal reason.
    Other,
}

impl Outcome {
    const ALL: [Self; 13] = [
        Self::Silent,
        Self::LoginTimeout,
        Self::ConfigTimeout,
        Self::VerifyFailed,
        Self::VerifyUnavailable,
        Self::CapRefused,
        Self::PerAddressRefused,
        Self::FullRefused,
        Self::EvictedSilent,
        Self::Evicted,
        Self::StatusAnswered,
        Self::ReachedPlay,
        Self::Other,
    ];
    fn label(self) -> &'static str {
        match self {
            Self::Silent => "timeout with first byte not seen",
            Self::LoginTimeout => "login timeout",
            Self::ConfigTimeout => "configuration timeout",
            Self::VerifyFailed => "verification failed",
            Self::VerifyUnavailable => "verification unavailable",
            Self::CapRefused => "cap refused",
            Self::PerAddressRefused => "per-address refused",
            Self::FullRefused => "full refused",
            Self::EvictedSilent => "evicted with first byte not seen",
            Self::Evicted => "evicted after bytes",
            Self::StatusAnswered => "status answered",
            Self::ReachedPlay => "reached play",
            Self::Other => "other",
        }
    }
}

/// How far the connection this thread serves got, as its code says.
#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub(super) enum Stage {
    /// Nothing received yet.
    #[default]
    Silent,
    /// A first byte came, not yet a whole handshake.
    FirstByte,
    /// The handshake came: a status exchange or a login.
    Login,
    Configuration,
    /// A ping got its answer: what it came for, however it ends now.
    Answered,
    VerifyFailed,
    VerifyUnavailable,
}

thread_local! {
    static STAGE: Cell<Stage> = const { Cell::new(Stage::Silent) };
}

/// The connection this thread serves got to `stage`.
pub(super) fn reached(stage: Stage) {
    STAGE.set(stage);
}

/// How the connection this thread served ended before play, with `result`.
pub(super) fn outcome(result: &Result<(), String>) -> Outcome {
    let timed_out = result
        .as_ref()
        .is_err_and(|e| *e == horizon_protocol::Error::timed_out().to_string());
    match (STAGE.take(), timed_out) {
        (Stage::Answered, _) => Outcome::StatusAnswered,
        (Stage::VerifyFailed, _) => Outcome::VerifyFailed,
        (Stage::VerifyUnavailable, _) => Outcome::VerifyUnavailable,
        (Stage::Silent, true) => Outcome::Silent,
        (Stage::FirstByte | Stage::Login, true) => Outcome::LoginTimeout,
        (Stage::Configuration, true) => Outcome::ConfigTimeout,
        _ => Outcome::Other,
    }
}

/// The time the counts read: the monotonic clock, set ahead by tests.
#[derive(Default)]
pub(super) struct Clock {
    ahead_ms: AtomicU64,
}

impl Clock {
    pub(super) fn now(&self) -> Instant {
        Instant::now() + Duration::from_millis(self.ahead_ms.load(Ordering::Relaxed))
    }
    #[cfg(test)]
    pub(super) fn advance(&self, by: Duration) {
        self.ahead_ms
            .fetch_add(by.as_millis() as u64, Ordering::Relaxed);
    }
}

/// The counts since the last report.
#[derive(Default)]
pub(super) struct Tally {
    outcomes: [usize; Outcome::ALL.len()],
    /// Network connections not playing yet, and the most of them since the last report.
    places: usize,
    peak: usize,
    /// Public addresses that crossed the would-block mark.
    crossed: usize,
    since: Option<Instant>,
}

/// What a report says besides the outcomes.
pub(super) struct Report {
    outcomes: [usize; Outcome::ALL.len()],
    peak: usize,
    crossed: usize,
}

impl Tally {
    pub(super) fn opened(&mut self) {
        self.places += 1;
        self.peak = self.peak.max(self.places);
    }
    /// A connection's time before play ended with `outcome`; `place`: it held a place.
    pub(super) fn closed(&mut self, outcome: Outcome, place: bool) {
        if place {
            self.places = self.places.saturating_sub(1);
        }
        self.outcomes[outcome as usize] += 1;
    }
    /// A public address crossed the would-block mark.
    pub(super) fn crossed(&mut self) {
        self.crossed += 1;
    }
    /// The counts to report, once [`REPORT_EVERY`] has passed since the last report and any
    /// connection ended; the next counts start from now.
    pub(super) fn due(&mut self, now: Instant) -> Option<Report> {
        let since = *self.since.get_or_insert(now);
        if now < since + REPORT_EVERY {
            return None;
        }
        self.since = Some(now);
        let peak = std::mem::replace(&mut self.peak, self.places);
        let outcomes = std::mem::take(&mut self.outcomes);
        let crossed = std::mem::take(&mut self.crossed);
        outcomes.iter().any(|&n| n > 0).then_some(Report {
            outcomes,
            peak,
            crossed,
        })
    }
    #[cfg(test)]
    pub(super) fn count(&self, outcome: Outcome) -> usize {
        self.outcomes[outcome as usize]
    }
    #[cfg(test)]
    pub(super) fn places(&self) -> usize {
        self.places
    }
}

impl Report {
    /// The report's line; at this moment, `waiting`: public addresses with 1, 2 and 3
    /// connections waiting, and `silent`: open connections whose first byte wasn't seen yet.
    pub(super) fn line(&self, waiting: [usize; 3], silent: usize) -> String {
        let outcomes = Outcome::ALL
            .iter()
            .map(|&o| format!("{} {}", o.label(), self.outcomes[o as usize]))
            .collect::<Vec<_>>()
            .join(", ");
        format!(
            "[lan] before play last minute: {outcomes}; peak {} waiting; now {silent} with first \
             byte not seen, public addresses waiting with 1/2/3: {}/{}/{}; {} address(es) crossed \
             the would-block mark",
            self.peak, waiting[0], waiting[1], waiting[2], self.crossed,
        )
    }
}

#[derive(Default)]
struct Entry {
    /// The strikes within [`WINDOW`] of the last, oldest first.
    strikes: VecDeque<Instant>,
    would_block_until: Option<Instant>,
}

impl Entry {
    fn would_block(&self, now: Instant) -> bool {
        self.would_block_until.is_some_and(|until| now < until)
    }
    fn last(&self) -> Option<Instant> {
        self.strikes.back().copied()
    }
    fn live(&self, now: Instant) -> bool {
        self.would_block(now)
            || self
                .last()
                .is_some_and(|last| now.saturating_duration_since(last) < WINDOW)
    }
}

/// Silent first-byte timeouts by public address (an IPv6 address by its /64, `address_key`),
/// and the addresses a block would act on.
#[derive(Default)]
pub(super) struct Guard {
    entries: HashMap<IpAddr, Entry>,
}

impl Guard {
    /// A silent first-byte timeout from `ip` at `now`; true when it makes the address cross the
    /// would-block mark. Those of an address that would already be blocked don't lengthen it.
    pub(super) fn strike(&mut self, ip: IpAddr, now: Instant) -> bool {
        let ip = super::address_key(ip);
        if !self.entries.contains_key(&ip) && self.entries.len() >= TRACKED {
            self.make_room(now);
        }
        let entry = self.entries.entry(ip).or_default();
        if entry.would_block(now) {
            return false;
        }
        entry
            .strikes
            .retain(|&at| now.saturating_duration_since(at) < WINDOW);
        entry.strikes.push_back(now);
        if entry.strikes.len() < STRIKES {
            return false;
        }
        entry.strikes.clear();
        entry.would_block_until = Some(now + BLOCK_FOR);
        true
    }

    /// The addresses a block would act on at `now`.
    #[cfg(test)]
    pub(super) fn would_block(&self, now: Instant) -> usize {
        self.entries
            .values()
            .filter(|entry| entry.would_block(now))
            .count()
    }

    /// The table is full: drops what has expired, then the address struck longest ago, one
    /// that would be blocked only when all are.
    fn make_room(&mut self, now: Instant) {
        self.entries.retain(|_, entry| entry.live(now));
        if self.entries.len() < TRACKED {
            return;
        }
        let oldest = self
            .entries
            .iter()
            .min_by_key(|(_, entry)| (entry.would_block(now), entry.last()))
            .map(|(&ip, _)| ip);
        if let Some(ip) = oldest {
            self.entries.remove(&ip);
        }
    }

    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.entries.len()
    }

    #[cfg(test)]
    pub(super) fn strikes(&self, ip: IpAddr) -> usize {
        self.entries
            .get(&super::address_key(ip))
            .map_or(0, |entry| entry.strikes.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(n: u32) -> IpAddr {
        IpAddr::V4(std::net::Ipv4Addr::from(0xCB00_7100 + n))
    }

    #[test]
    fn eight_silent_timeouts_in_a_minute_would_block_for_ten_minutes() {
        let mut guard = Guard::default();
        let start = Instant::now();
        for n in 0..STRIKES as u64 - 1 {
            assert!(!guard.strike(ip(1), start + Duration::from_secs(n)));
        }
        assert_eq!(guard.would_block(start + Duration::from_secs(7)), 0);
        assert!(
            guard.strike(ip(1), start + Duration::from_secs(7)),
            "crossed"
        );
        let blocked = start + Duration::from_secs(7);
        assert_eq!(
            guard.would_block(blocked + BLOCK_FOR - Duration::from_secs(1)),
            1
        );
        // Strikes while it would be blocked don't lengthen it, nor cross again.
        assert!(!guard.strike(ip(1), blocked + Duration::from_secs(30)));
        assert_eq!(guard.would_block(blocked + BLOCK_FOR), 0);
        guard.strike(ip(1), blocked + BLOCK_FOR);
        assert_eq!(guard.strikes(ip(1)), 1, "after it, the count starts over");
    }

    #[test]
    fn silent_timeouts_from_one_slash_64_cross_together() {
        let mut guard = Guard::default();
        let start = Instant::now();
        let host = |n: u64| format!("2001:db8:1:2::{n:x}").parse().unwrap();
        for n in 0..STRIKES as u64 - 1 {
            assert!(!guard.strike(host(n), start));
        }
        assert_eq!(guard.would_block(start), 0);
        assert!(
            guard.strike(host(0xffff), start),
            "the /64 crossed, however many addresses it came from"
        );
        assert_eq!(guard.would_block(start), 1);
        assert!(
            !guard.strike("2001:db8:1:3::1".parse().unwrap(), start),
            "another /64 starts over"
        );
        // Asked by any address of the /64: crossed, so the count started over.
        assert_eq!(guard.strikes(host(1)), 0);
    }

    #[test]
    fn strikes_further_apart_than_the_window_dont_block() {
        let mut guard = Guard::default();
        let start = Instant::now();
        for n in 0..STRIKES as u64 * 3 {
            guard.strike(ip(1), start + Duration::from_secs(n * 10));
        }
        assert_eq!(guard.would_block(start + Duration::from_secs(240)), 0);
    }

    #[test]
    fn the_table_is_bounded_and_keeps_blocks_longest() {
        let mut guard = Guard::default();
        let start = Instant::now();
        for _ in 0..STRIKES {
            guard.strike(ip(0), start);
        }
        for n in 1..TRACKED as u32 * 2 {
            guard.strike(ip(n), start + Duration::from_millis(u64::from(n)));
            assert!(guard.len() <= TRACKED);
        }
        assert_eq!(guard.would_block(start + Duration::from_secs(10)), 1);
        assert_eq!(guard.strikes(ip(1)), 0, "the oldest strike went");
        // Once expired, entries go as soon as room is needed.
        guard.strike(ip(u32::MAX >> 9), start + BLOCK_FOR + WINDOW);
        assert_eq!(guard.len(), 1);
    }

    #[test]
    fn an_outcome_comes_from_the_stage_and_the_end() {
        let timed_out = Err(horizon_protocol::Error::timed_out().to_string());
        let closed = Err(horizon_protocol::Error::end_of_stream().to_string());
        assert_eq!(outcome(&timed_out), Outcome::Silent);
        assert_eq!(outcome(&closed), Outcome::Other);
        for (stage, end, expected) in [
            (Stage::FirstByte, &timed_out, Outcome::LoginTimeout),
            (Stage::Login, &timed_out, Outcome::LoginTimeout),
            (Stage::Configuration, &timed_out, Outcome::ConfigTimeout),
            (Stage::Answered, &timed_out, Outcome::StatusAnswered),
            (Stage::VerifyFailed, &Ok(()), Outcome::VerifyFailed),
            (
                Stage::VerifyUnavailable,
                &Ok(()),
                Outcome::VerifyUnavailable,
            ),
            (Stage::Login, &Ok(()), Outcome::Other),
        ] {
            reached(stage);
            assert_eq!(outcome(end), expected, "{stage:?}");
        }
        assert_eq!(
            outcome(&timed_out),
            Outcome::Silent,
            "taken: the next starts silent"
        );
    }

    #[test]
    fn a_report_is_due_once_a_minute_and_only_with_something_to_say() {
        let mut tally = Tally::default();
        let start = Instant::now();
        assert!(tally.due(start).is_none(), "the first minute starts");
        tally.opened();
        tally.opened();
        tally.closed(Outcome::Silent, true);
        assert!(tally.due(start + Duration::from_secs(59)).is_none());
        let report = tally.due(start + REPORT_EVERY).expect("a minute passed");
        assert_eq!(report.peak, 2);
        assert_eq!(report.outcomes[Outcome::Silent as usize], 1);
        assert!(
            tally.due(start + REPORT_EVERY * 2).is_none(),
            "nothing ended in the next minute"
        );
        tally.closed(Outcome::Other, true);
        assert_eq!(tally.due(start + REPORT_EVERY * 3).unwrap().peak, 1);
    }
}
