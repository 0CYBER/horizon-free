//! Autoclicker (`[anticheat.autoclicker]`, default `log_only`): clicks at a rate no hand holds.
//!
//! The client handles its clicks once per client tick, so what arrives is how many each tick had,
//! not when the button went down. A clicker of one rate leaves the most even pattern the ticks
//! allow: after any number of ticks its count is within a click of rate times ticks. A hand's small
//! errors add up instead, and over [`WINDOW`] ticks its count drifts from any one rate.
//!
//! What it can't tell: a click in every tick (20 a second) looks the same from a macro and from
//! drag clicking, so an almost steady row is no evidence; and a clicker that varies its interval
//! about as much as a hand does passes.
use crate::AutoclickerConfig;

/// Client ticks a pattern is judged over: 10 s.
const WINDOW: usize = 200;
/// Ticks between two looks at a full window.
const STEP: u8 = 20;
/// This many ticks without a click end the pattern.
const GAP: u8 = 20;
/// A window needs this many ticks unlike the usual one to show a pattern at all.
const MIN_UNLIKE: usize = WINDOW / 20;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AutoclickerFoul {
    pub clicks_per_second: f64,
    /// How far, in clicks, the count strays from one steady rate: under 1 for a perfect clicker.
    pub drift_clicks: f64,
}

/// The clicks of a player's last client ticks.
#[derive(Clone, Debug)]
pub struct ClickTracker {
    /// Clicks of each tick, a ring whose oldest is at `head`.
    ticks: [u8; WINDOW],
    head: usize,
    len: usize,
    /// Clicks of the tick being heard.
    now: u8,
    quiet: u8,
    until_look: u8,
}

impl Default for ClickTracker {
    fn default() -> Self {
        Self {
            ticks: [0; WINDOW],
            head: 0,
            len: 0,
            now: 0,
            quiet: 0,
            until_look: 0,
        }
    }
}

impl ClickTracker {
    pub fn click(&mut self) {
        self.now = self.now.saturating_add(1);
    }

    /// ServerboundClientTickEndPacket: the tick's clicks are all heard.
    pub fn tick_end(&mut self, cfg: &AutoclickerConfig) -> Option<AutoclickerFoul> {
        let clicks = std::mem::take(&mut self.now);
        if clicks > 0 {
            self.quiet = 0;
        } else if self.len == 0 {
            return None;
        } else {
            self.quiet += 1;
            if self.quiet >= GAP {
                *self = Self::default();
                return None;
            }
        }
        if self.len < WINDOW {
            self.ticks[self.len] = clicks;
            self.len += 1;
        } else {
            self.ticks[self.head] = clicks;
            self.head = (self.head + 1) % WINDOW;
        }
        self.until_look = self.until_look.saturating_sub(1);
        if self.len < WINDOW || self.until_look > 0 {
            return None;
        }
        self.until_look = STEP;
        self.judge(cfg)
    }

    fn judge(&self, cfg: &AutoclickerConfig) -> Option<AutoclickerFoul> {
        let total: u32 = self.ticks.iter().map(|&n| u32::from(n)).sum();
        let per_tick = f64::from(total) / WINDOW as f64;
        let clicks_per_second = per_tick * 20.0;
        if clicks_per_second < cfg.min_clicks_per_second {
            return None;
        }
        let usual = per_tick.round() as u8;
        if self.ticks.iter().filter(|&&n| n != usual).count() < MIN_UNLIKE {
            return None;
        }
        let drift_clicks = self.drift(per_tick);
        (drift_clicks <= cfg.max_drift_clicks).then_some(AutoclickerFoul {
            clicks_per_second,
            drift_clicks,
        })
    }

    /// The spread of (clicks so far - rate * ticks so far), for the rate that makes it smallest.
    fn drift(&self, mean: f64) -> f64 {
        // Whole numbers of 1/ONE click, which the compiler works through several at a time: the
        // most a window holds, 200 ticks of 255 clicks, fits.
        const ONE: f64 = 32768.0;
        let (newest, oldest) = self.ticks.split_at(self.head);
        let mut so_far = [0_i32; WINDOW];
        let mut sum = 0;
        for (at, &clicks) in so_far.iter_mut().zip(oldest.iter().chain(newest)) {
            sum += i32::from(clicks) * ONE as i32;
            *at = sum;
        }
        let spread = |rate: f64| {
            let rate = (rate * ONE) as i32;
            // Before the first tick both are 0.
            let (mut low, mut high, mut even) = (0, 0, 0);
            for &sum in &so_far {
                even += rate;
                low = low.min(sum - even);
                high = high.max(sum - even);
            }
            f64::from(high - low) / ONE
        };
        // Convex in the rate, and the best one is next to the mean: narrow it down.
        let near = 3.0 / WINDOW as f64;
        let (mut low, mut high) = (mean - near, mean + near);
        for _ in 0..20 {
            let third = (high - low) / 3.0;
            if spread(low + third) < spread(high - third) {
                high -= third;
            } else {
                low += third;
            }
        }
        spread(f64::midpoint(low, high))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Plays clicks at these times (ms) through client ticks of 50 ms: how often it is flagged.
    fn flags(clicks: impl IntoIterator<Item = f64>) -> usize {
        let cfg = AutoclickerConfig::default();
        let (mut tracker, mut tick, mut flags) = (ClickTracker::default(), 0, 0);
        for at in clicks {
            while tick < (at / 50.0) as u64 {
                flags += usize::from(tracker.tick_end(&cfg).is_some());
                tick += 1;
            }
            tracker.click();
        }
        flags
    }

    /// 20 s of clicks `mean` ms apart, each interval up to `spread` of it longer or shorter.
    fn clicks(mean: f64, spread: f64, mut seed: u64) -> impl Iterator<Item = f64> {
        let mut at = 7.0;
        std::iter::from_fn(move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            let unit = (seed % 2001) as f64 / 1000.0 - 1.0;
            at += mean * (1.0 + spread * unit);
            Some(at)
        })
        .take_while(|at| *at < 20_000.0)
    }

    #[test]
    fn a_clicker_of_one_rate_is_flagged_again_and_again() {
        for cps in [8.5, 10.0, 11.0, 12.5, 14.0, 16.0, 19.0, 23.0, 30.0] {
            let flags = flags(clicks(1000.0 / cps, 0.0, 1));
            assert!(flags >= 8, "{cps} a second: {flags} flags");
        }
    }

    /// A hand's intervals vary by 15 % and more; 25 % either way here is a standard deviation of 14 %.
    #[test]
    fn a_hand_is_not_flagged() {
        for seed in 1..=200_u64 {
            let cps = 8.0 + (seed % 15) as f64;
            for spread in [0.25, 0.5] {
                let flags = flags(clicks(1000.0 / cps, spread, seed * 7919));
                assert_eq!(flags, 0, "{cps} a second, spread {spread}, seed {seed}");
            }
        }
    }

    #[test]
    fn a_click_in_every_tick_is_no_evidence() {
        assert_eq!(flags((0..400).map(|t| f64::from(t) * 50.0 + 5.0)), 0);
        // Nor with a tick left out now and then.
        let nearly = (0..400).filter(|t| t % 40 != 0);
        assert_eq!(flags(nearly.map(|t| f64::from(t) * 50.0 + 5.0)), 0);
    }

    /// Building with the use key held swings the arm every fourth tick.
    #[test]
    fn a_held_use_key_is_too_slow_to_judge() {
        assert_eq!(flags((0..100).map(|t| f64::from(t) * 200.0 + 5.0)), 0);
    }

    #[test]
    fn a_pause_starts_the_window_again() {
        let burst = |from: f64| (0..80).map(move |n| from + f64::from(n) * 70.0);
        // Two bursts of 5.6 s, either side of 1.2 s without a click.
        assert_eq!(flags(burst(0.0).chain(burst(6_800.0))), 0);
    }
}
