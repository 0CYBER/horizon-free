//! The timer check's balance: how far a client's ticks are behind (positive) or ahead (negative) of the
//! server's clock, in milliseconds.
//!
//! The server adds the wall-clock time of each of its ticks, and every ServerboundClientTickEndPacket
//! takes away the length of one tick at the server's tick rate (vanilla's client ticks at that rate,
//! `TickRateManager.millisecondsPerTick`). The balance is capped at `max_lag_ms` *after* the tick's
//! packets are counted: a slow server tick that handles a second of packets at once also added that
//! second, and a quiet connection banks at most `max_lag_ms` for the burst that ends a lag spike.

use crate::TimerConfig;

/// Wall-clock window between counted timer flags, in milliseconds (10 seconds).
const FLAG_WINDOW_MS: f64 = 10_000.0;

#[derive(Clone, Debug)]
pub struct Balance {
    pub ms: f64,
    window_ms: f64,
}

impl Default for Balance {
    fn default() -> Self {
        Self {
            ms: 0.0,
            window_ms: FLAG_WINDOW_MS,
        }
    }
}

impl Balance {
    /// The start of a server tick that came `elapsed_ms` after the previous one.
    pub fn elapse(&mut self, elapsed_ms: f64, config: &TimerConfig) {
        if !self.ms.is_finite() {
            self.ms = 0.0;
        }
        if !self.window_ms.is_finite() {
            self.window_ms = FLAG_WINDOW_MS;
        }
        let elapsed = if elapsed_ms.is_finite() && elapsed_ms > 0.0 {
            elapsed_ms
        } else {
            0.0
        };
        let max_lag = if config.max_lag_ms.is_finite() && config.max_lag_ms >= 0.0 {
            config.max_lag_ms
        } else {
            0.0
        };
        self.ms = self.ms.min(max_lag) + elapsed;
        self.window_ms = (self.window_ms + elapsed).min(FLAG_WINDOW_MS);
    }

    /// Consumes the 10-second flag window if ready, returning whether this flag should count.
    pub fn take_flag_window(&mut self) -> bool {
        if self.window_ms >= FLAG_WINDOW_MS {
            self.window_ms = 0.0;
            true
        } else {
            false
        }
    }

    /// One client tick ended, at a tick rate of `tick_rate` a second. Some(how far ahead, in ms) when the
    /// client is further ahead than the tolerance; the balance starts again from zero then, so a
    /// sustained speed-up is flagged again each time it gets that far ahead.
    pub fn tick_end(&mut self, tick_rate: f32, config: &TimerConfig) -> Option<f64> {
        self.tick_end_with_context(tick_rate, 0.0, 50.0, config)
            .map(|(ahead, _)| ahead)
    }

    /// Context-aware `tick_end` that scales tolerance by measured connection `jitter_ms` and
    /// server tick duration (`server_tick_ms`), returning `Some((ahead_ms, effective_tolerance_ms))`.
    pub fn tick_end_with_context(
        &mut self,
        tick_rate: f32,
        jitter_ms: f64,
        server_tick_ms: f64,
        config: &TimerConfig,
    ) -> Option<(f64, f64)> {
        let rate = if tick_rate.is_finite() {
            tick_rate.max(1.0)
        } else {
            20.0
        };
        let jitter = if jitter_ms.is_finite() && jitter_ms > 0.0 {
            jitter_ms
        } else {
            0.0
        };
        let tick_ms = if server_tick_ms.is_finite() && server_tick_ms > 50.0 {
            server_tick_ms
        } else {
            50.0
        };
        let spike_extra = (tick_ms - 50.0).min(config.tick_spike_tolerance_ms.max(0.0));
        let effective_tol =
            config.tolerance_ms + jitter * config.jitter_factor.max(0.0) + spike_extra;
        self.ms -= 1000.0 / f64::from(rate);
        if self.ms < -effective_tol {
            let ahead = -self.ms;
            self.ms = 0.0;
            return Some((ahead, effective_tol));
        }
        None
    }

    /// The tick rate changed or the player arrived: start again.
    pub fn reset(&mut self) {
        self.ms = 0.0;
        self.window_ms = FLAG_WINDOW_MS;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `seconds` of server ticks of `server_ms` each, with `per_tick` client ticks handled in each.
    fn run(b: &mut Balance, server_ms: f64, per_tick: f64, seconds: f64) -> usize {
        run_at(b, 20.0, server_ms, per_tick, seconds)
    }

    /// [`run`] at the tick rate `rate` (`/tick rate`), which the client's ticks follow.
    fn run_at(b: &mut Balance, rate: f32, server_ms: f64, per_tick: f64, seconds: f64) -> usize {
        let c = TimerConfig::default();
        let mut owed = 0.0;
        let mut flags = 0;
        for _ in 0..(seconds * 1000.0 / server_ms) as usize {
            b.elapse(server_ms, &c);
            owed += per_tick;
            while owed >= 1.0 {
                owed -= 1.0;
                flags += usize::from(b.tick_end(rate, &c).is_some());
            }
        }
        flags
    }

    /// At another tick rate a vanilla client ticks at the rate the server sent it, and each of its
    /// ticks is worth `1000 / rate` ms: never flagged on time, flagged again and again 1.5 times as fast.
    #[test]
    fn the_balance_follows_the_tick_rate() {
        for rate in [10.0_f32, 60.0] {
            let tick_ms = 1000.0 / f64::from(rate);
            assert_eq!(
                run_at(&mut Balance::default(), rate, tick_ms, 1.0, 600.0),
                0,
                "on time at {rate}"
            );
            // Half a tick ahead every server tick: 75 flags in a minute at 10 a second, 94 at 60.
            let flags = run_at(&mut Balance::default(), rate, tick_ms, 1.5, 60.0);
            assert!(flags >= 50, "1.5 times as fast at {rate}: {flags} flags");
        }
        // The rate counts: at 10 a second, a client sending 20 ticks a second is twice as fast.
        assert!(run_at(&mut Balance::default(), 10.0, 100.0, 2.0, 60.0) >= 50);
    }

    #[test]
    fn a_vanilla_client_is_never_flagged() {
        let mut b = Balance::default();
        assert_eq!(run(&mut b, 50.0, 1.0, 600.0), 0);
        // A server that runs at 10 ticks a second handles two client ticks in each.
        assert_eq!(run(&mut b, 100.0, 2.0, 600.0), 0);
    }

    #[test]
    fn a_slow_server_tick_with_its_backlog_is_not_flagged() {
        let (mut b, c) = (Balance::default(), TimerConfig::default());
        b.elapse(3000.0, &c);
        for _ in 0..60 {
            assert_eq!(b.tick_end(20.0, &c), None);
        }
    }

    #[test]
    fn a_short_network_stall_is_not_flagged() {
        let (mut b, c) = (Balance::default(), TimerConfig::default());
        // 800 ms with nothing arriving, then the 16 ticks sent meanwhile.
        for _ in 0..16 {
            b.elapse(50.0, &c);
        }
        b.elapse(50.0, &c);
        for _ in 0..17 {
            assert_eq!(b.tick_end(20.0, &c), None);
        }
    }

    /// A quiet connection banks at most `max_lag_ms` (1000) and the tick that ends the stall: with
    /// the tolerance (300), the ticks sent during a stall of up to 1.35 s are not flagged, and those
    /// of a longer one are (docs/anticheat.md, the timer row).
    #[test]
    fn a_stall_banks_at_most_max_lag_ms() {
        let flagged = |ticks: usize| {
            let (mut b, c) = (Balance::default(), TimerConfig::default());
            // `ticks` server ticks with nothing arriving, then the client ticks sent meanwhile.
            for _ in 0..ticks {
                b.elapse(50.0, &c);
            }
            (0..ticks).any(|_| b.tick_end(20.0, &c).is_some())
        };
        assert!(!flagged(26), "a 1.3 s stall");
        assert!(flagged(28), "a 1.4 s stall");
    }

    #[test]
    fn a_sped_up_client_is_flagged_again_and_again() {
        let mut b = Balance::default();
        // 10 % faster: 5 ms ahead each tick, 300 ms after 3 s, so close to 20 flags a minute.
        let flags = run(&mut b, 50.0, 1.1, 60.0);
        assert!((15..=20).contains(&flags), "{flags}");
        // Twice as fast: a flag every 7 ticks.
        assert!(run(&mut Balance::default(), 50.0, 2.0, 10.0) >= 25);
    }

    #[test]
    fn a_pause_cant_be_saved_for_a_burst() {
        let (mut b, c) = (Balance::default(), TimerConfig::default());
        for _ in 0..200 {
            b.elapse(50.0, &c);
        }
        let flagged = (0..60).any(|_| b.tick_end(20.0, &c).is_some());
        assert!(flagged);
    }

    #[test]
    fn non_finite_or_negative_elapsed_never_poisons_balance() {
        let (mut b, c) = (Balance::default(), TimerConfig::default());
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -100.0] {
            b.elapse(bad, &c);
            assert!(b.ms.is_finite());
        }
        assert_eq!(b.tick_end(20.0, &c), None);
    }
}
