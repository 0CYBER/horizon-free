//! World interaction checks (`[anticheat.world_interaction]`, default `log_only`):
//! Fast-break, Nuker (multiple distinct survival breaks in one tick), and Scaffold/Fast-Place.
//! Zero heap allocations.
use crate::WorldInteractionConfig;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum WorldFoul {
    FastBreak {
        observed_ticks: f64,
        expected_ticks: f64,
    },
    Nuker {
        same_tick_breaks: u16,
    },
    Scaffold {
        places_in_window: u16,
    },
}

/// How many client ticks after a dig's START or STOP its swings still belong to the held attack:
/// `MultiPlayerGameMode.destroyDelay` keeps the client swinging for 5 ticks before the next START.
const DIG_SWING_TICKS: u64 = 6;

/// A client's dig packets where they arrive, in its own ticks. The game judges a dig later, when
/// a burst has already brought its START and STOP together; the client's tick ends between the two
/// still say how long it dug.
#[derive(Clone, Debug, Default)]
pub struct DigPackets {
    client_ticks: u64,
    start: Option<([i32; 3], u64)>,
    held: bool,
    last_dig: Option<u64>,
    stops: [Option<([i32; 3], u64)>; 4],
    next_stop: usize,
}

impl DigPackets {
    /// The client ticks heard.
    pub fn client_ticks(&self) -> u64 {
        self.client_ticks
    }

    pub fn tick_end(&mut self) {
        self.client_ticks = self.client_ticks.saturating_add(1);
    }

    pub fn start(&mut self, pos: [i32; 3]) {
        self.start = Some((pos, self.client_ticks));
        self.held = true;
        self.last_dig = Some(self.client_ticks);
    }

    pub fn stop(&mut self, pos: [i32; 3]) {
        self.held = false;
        self.last_dig = Some(self.client_ticks);
        self.stops[self.next_stop] = self
            .start
            .filter(|&(started, _)| started == pos)
            .map(|(_, tick)| (pos, self.client_ticks - tick));
        self.next_stop = (self.next_stop + 1) % self.stops.len();
    }

    /// An ABORT, or an attack on an entity: the button digs nothing any more.
    pub fn released(&mut self) {
        self.held = false;
        self.last_dig = None;
    }

    /// The START on `pos` broke its block at once: no STOP or ABORT ends that dig.
    pub fn broke_at_once(&mut self, pos: [i32; 3]) {
        if self.start.is_some_and(|(started, _)| started == pos) {
            self.held = false;
        }
    }

    /// Whether a swing now is the held attack mining, not a click.
    pub fn mining(&self) -> bool {
        self.held
            || self
                .last_dig
                .is_some_and(|tick| self.client_ticks - tick <= DIG_SWING_TICKS)
    }

    /// The client ticks between the START and the STOP heard on `pos`, the longest when several
    /// wait; none when no matching pair was heard.
    pub fn take_stop(&mut self, pos: [i32; 3]) -> Option<u64> {
        let mut spent = None;
        for stop in &mut self.stops {
            if let Some((_, ticks)) = stop.take_if(|(stopped, _)| *stopped == pos) {
                spent = spent.max(Some(ticks));
            }
        }
        spent
    }
}

#[derive(Clone, Debug, Default)]
pub struct WorldTracker {
    dig_pos: Option<[i32; 3]>,
    dig_start_tick: u64,
    /// The client tick of the last START, by [`crate::Player::action_tick`].
    pub started: u64,
    /// The fastest progress per tick seen during the dig.
    dig_best: f32,
    break_tick: u64,
    breaks_this_tick: u16,
    place_window_start: u64,
    places_in_window: u16,
}

impl WorldTracker {
    pub fn on_dig_start(&mut self, tick: u64, pos: [i32; 3]) {
        self.dig_pos = Some(pos);
        self.dig_start_tick = tick;
        self.dig_best = 0.0;
    }

    /// The progress a tick of the dig on `pos` makes now. The dig is judged by its fastest tick: a
    /// player in the air, or whose Haste ran out, when the STOP comes dug faster before.
    pub fn on_dig_progress(&mut self, pos: [i32; 3], per_tick_progress: f32) {
        if self.dig_pos == Some(pos) && per_tick_progress.is_finite() {
            self.dig_best = self.dig_best.max(per_tick_progress);
        }
    }

    /// A STOP on the block the last START named, whether or not the server takes it as a break: one
    /// sent early only leaves the server to finish the dig alone. `client_ticks` is how long the
    /// client itself says it dug ([`DigPackets::take_stop`]); without it nothing is judged.
    pub fn on_dig_stop(
        &mut self,
        tick: u64,
        pos: [i32; 3],
        per_tick_progress: f32,
        client_ticks: Option<u64>,
        ping_ms: u16,
        cfg: &WorldInteractionConfig,
    ) -> Option<WorldFoul> {
        if self.dig_pos != Some(pos) {
            return None;
        }
        self.on_dig_progress(pos, per_tick_progress);
        self.dig_pos = None;
        let client_ticks = client_ticks?;
        if self.dig_best <= 0.0 || self.dig_best >= 1.0 {
            return None;
        }
        let expected = (1.0 / f64::from(self.dig_best)).ceil();
        // Vanilla allows 0.7x server progress on stop-dig; also grant ping ticks margin.
        let ping_ticks = f64::from(ping_ms) / 50.0;
        let min_allowed = (expected * cfg.fast_break_factor - ping_ticks - 2.0).max(1.0);
        let observed = tick.saturating_sub(self.dig_start_tick).max(client_ticks) as f64;
        (expected >= 6.0 && observed < min_allowed).then_some(WorldFoul::FastBreak {
            observed_ticks: observed,
            expected_ticks: min_allowed,
        })
    }

    /// A survival block the player's digging removed, by a START that broke it at once, a STOP or a
    /// dig the server finished. `tick` is the client's ([`crate::Player::action_tick`]): a vanilla
    /// client breaks at most one block in each, however many of them one server tick hears.
    pub fn on_block_broken(
        &mut self,
        tick: u64,
        cfg: &WorldInteractionConfig,
    ) -> Option<WorldFoul> {
        if self.break_tick != tick {
            self.break_tick = tick;
            self.breaks_this_tick = 0;
        }
        self.breaks_this_tick = self.breaks_this_tick.saturating_add(1);
        (self.breaks_this_tick > cfg.max_breaks_per_tick).then_some(WorldFoul::Nuker {
            same_tick_breaks: self.breaks_this_tick,
        })
    }

    /// Checks sustained abnormal block placement bursts (e.g. scaffold/fast-place), in the ticks
    /// of [`Self::on_block_broken`].
    pub fn on_block_place(&mut self, tick: u64, cfg: &WorldInteractionConfig) -> Option<WorldFoul> {
        if crate::second_over(self.place_window_start, tick) || self.places_in_window == 0 {
            self.place_window_start = tick;
            self.places_in_window = 1;
            return None;
        }
        self.places_in_window = self.places_in_window.saturating_add(1);
        (self.places_in_window > cfg.max_places_per_second).then_some(WorldFoul::Scaffold {
            places_in_window: self.places_in_window,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const POS: [i32; 3] = [0, 64, 0];

    /// A dig of `ticks` server ticks and `client_ticks` client ticks at 0.05 a tick (20 to break).
    fn dig(ticks: u64, client_ticks: Option<u64>, at_stop: f32) -> Option<WorldFoul> {
        let mut wt = WorldTracker::default();
        wt.on_dig_start(100, POS);
        wt.on_dig_progress(POS, 0.05);
        let cfg = WorldInteractionConfig::default();
        wt.on_dig_stop(100 + ticks, POS, at_stop, client_ticks, 20, &cfg)
    }

    #[test]
    fn normal_mining_and_placing_never_flag() {
        let cfg = WorldInteractionConfig::default();
        let mut wt = WorldTracker::default();
        assert_eq!(dig(20, Some(20), 0.05), None);
        assert_eq!(wt.on_block_broken(120, &cfg), None);
        for t in 0..8 {
            assert_eq!(wt.on_block_place(200 + t * 2, &cfg), None);
        }
    }

    /// The first block came before the client's first tick end, on the server's clock.
    #[test]
    fn a_window_ends_when_the_clients_own_clock_takes_over() {
        let cfg = WorldInteractionConfig::default();
        let mut wt = WorldTracker::default();
        assert_eq!(wt.on_block_place(1_000_000, &cfg), None);
        for t in 1..200 {
            assert_eq!(wt.on_block_place(t, &cfg), None, "client tick {t}");
        }
    }

    #[test]
    fn an_early_stop_is_caught_and_counts_no_break() {
        assert!(matches!(
            dig(1, Some(1), 0.05),
            Some(WorldFoul::FastBreak { .. })
        ));
        let cfg = WorldInteractionConfig::default();
        let mut wt = WorldTracker::default();
        for x in 0..5 {
            wt.on_dig_start(200, [x, 64, 0]);
            wt.on_dig_stop(200, [x, 64, 0], 0.05, Some(0), 20, &cfg);
        }
        for _ in 0..cfg.max_breaks_per_tick {
            assert_eq!(wt.on_block_broken(200, &cfg), None);
        }
        assert!(matches!(
            wt.on_block_broken(200, &cfg),
            Some(WorldFoul::Nuker { .. })
        ));
    }

    #[test]
    fn an_early_stop_with_an_honest_reason_is_not_flagged() {
        // Off the ground when the STOP comes: a fifth of the speed it dug at.
        assert_eq!(dig(20, Some(20), 0.01), None);
        // START and STOP in one burst after a stall: the client's tick ends tell the time.
        assert_eq!(dig(0, Some(20), 0.05), None);
        // No pair heard on arrival: nothing to judge by.
        assert_eq!(dig(0, None, 0.05), None);
    }

    #[test]
    fn dig_packets_tell_held_mining_from_clicks() {
        let mut digs = DigPackets::default();
        assert!(!digs.mining());
        digs.start(POS);
        for _ in 0..200 {
            digs.tick_end();
            assert!(digs.mining(), "attack held on a slow block");
        }
        digs.stop(POS);
        assert_eq!(digs.take_stop(POS), Some(200));
        assert_eq!(digs.take_stop(POS), None);
        for _ in 0..DIG_SWING_TICKS {
            digs.tick_end();
            assert!(digs.mining(), "the pause before the next block");
        }
        digs.tick_end();
        assert!(!digs.mining());
        digs.start(POS);
        digs.released();
        assert!(!digs.mining(), "an abort or an attack");
        digs.start(POS);
        digs.broke_at_once(POS);
        for _ in 0..=DIG_SWING_TICKS {
            digs.tick_end();
        }
        assert!(!digs.mining(), "an instant break has no end packet");
    }
}
