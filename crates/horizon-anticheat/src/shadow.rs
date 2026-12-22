//! Blatant's shadow score: what a kick would do that weighs each gross tick by how far over its
//! limit it went, and counts the gross ticks of the last minutes. It only logs ("would kick"), so
//! it can be judged against the players the blatant check kicked, and the ones it cleared, before
//! it acts.
//!
//! Blatant's own level weighs every gross tick 1 and decays, so a speed cheat a little over the
//! limit, or one that rests between bursts, never reaches its kick; and a player whose moves the
//! replay gets wrong for a few seconds gets as far as one that blinks ten blocks.

use crate::BlatantConfig;
use std::collections::VecDeque;

/// A player's shadow score.
#[derive(Clone, Debug, Default)]
pub struct Shadow {
    level: f32,
    /// The time in milliseconds of the last gross tick: the level decays from there.
    at: f64,
    /// The times in milliseconds of the gross ticks within the window, oldest first (at most
    /// `shadow_ticks` of them).
    recent: VecDeque<f64>,
}

/// What the shadow score would have kicked for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WouldKick {
    /// The level, and whether it reached `shadow_kick`.
    pub level: f32,
    pub by_level: bool,
    /// The gross ticks within the window, and whether they reached `shadow_ticks`.
    pub recent: u32,
    pub by_count: bool,
}

impl Shadow {
    /// `ticks` gross ticks weighing `weight` together, at server tick `now` (20 a second). A
    /// would-be kick starts the score again, as a kick ends the session.
    pub fn add(
        &mut self,
        config: &BlatantConfig,
        ticks: u32,
        weight: f32,
        now: u64,
    ) -> Option<WouldKick> {
        self.add_at(config, ticks, weight, now as f64 * crate::TICK_MS)
    }

    /// Record gross ticks at the same elapsed milliseconds used for violation levels.
    pub fn add_at(
        &mut self,
        config: &BlatantConfig,
        ticks: u32,
        weight: f32,
        now: f64,
    ) -> Option<WouldKick> {
        if !self.level.is_finite() || self.level < 0.0 {
            self.level = 0.0;
        }
        let seconds = ((now - self.at) / crate::SECOND_MS).max(0.0) as f32;
        let weight = if weight.is_finite() && weight > 0.0 {
            weight
        } else {
            0.0
        };
        let decay = if config.shadow_decay.is_finite() && config.shadow_decay >= 0.0 {
            config.shadow_decay
        } else {
            0.0
        };
        self.level = (self.level - decay * seconds).max(0.0) + weight;
        self.at = now;
        let window = f64::from(config.shadow_window_s) * crate::SECOND_MS;
        while self.recent.front().is_some_and(|&t| now - t >= window) {
            self.recent.pop_front();
        }
        let kept = config.shadow_ticks as usize;
        for _ in 0..(ticks as usize).min(kept) {
            self.recent.push_back(now);
        }
        while self.recent.len() > kept {
            self.recent.pop_front();
        }
        let by_level = config.shadow_kick > 0.0 && self.level >= config.shadow_kick;
        let by_count = kept > 0 && self.recent.len() >= kept;
        if !(by_level || by_count) {
            return None;
        }
        let would = WouldKick {
            level: self.level,
            by_level,
            recent: self.recent.len() as u32,
            by_count,
        };
        *self = Shadow::default();
        Some(would)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> BlatantConfig {
        BlatantConfig {
            shadow_kick: 28.0,
            shadow_decay: 0.3,
            shadow_ticks: 40,
            shadow_window_s: 600,
            ..BlatantConfig::default()
        }
    }

    #[test]
    fn shadow_decay_and_window_use_elapsed_milliseconds() {
        let c = BlatantConfig {
            shadow_ticks: 2,
            shadow_window_s: 1,
            shadow_decay: 1.0,
            ..config()
        };
        let mut s = Shadow::default();
        assert_eq!(s.add_at(&c, 1, 2.0, 0.0), None);
        assert_eq!(s.add_at(&c, 1, 2.0, 1_000.0), None);
        let result = s.add_at(&c, 1, 1.0, 1_500.0).unwrap();
        assert_eq!(result.level, 3.5);
        assert_eq!(result.recent, 2);
    }

    /// A blink of ten blocks weighs 5 a tick: six such ticks in a second would kick, where
    /// blatant's own level, at 1 a tick, is at 6.
    #[test]
    fn far_ticks_weigh_more() {
        let c = config();
        let mut s = Shadow::default();
        assert_eq!(s.add(&c, 5, 25.0, 100), None);
        let would = s.add(&c, 1, 5.0, 110).unwrap();
        assert!(would.by_level && !would.by_count, "{would:?}");
    }

    /// A gross tick a minute weighs nothing to a level that decays 18 a minute, but 40 of them in
    /// ten minutes is a cheat that rests between its bursts.
    #[test]
    fn gross_ticks_kept_up_within_the_window_kick() {
        let c = config();
        let mut s = Shadow::default();
        // 39 ticks of 1, 15 s apart: under 10 minutes, the level never above 1.
        for i in 0..39 {
            assert_eq!(s.add(&c, 1, 1.0, i * 300), None, "tick {i}");
        }
        let would = s.add(&c, 1, 1.0, 39 * 300).unwrap();
        assert!(
            would.by_count && !would.by_level && would.recent == 40,
            "{would:?}"
        );
        // At a tick every 16 s the window never holds 40: 40 ticks span more than ten minutes.
        let mut s = Shadow::default();
        assert!((0..200).all(|i| s.add(&c, 1, 1.0, i * 320).is_none()));
    }

    #[test]
    fn at_0_both_are_off() {
        let c = BlatantConfig {
            shadow_kick: 0.0,
            shadow_ticks: 0,
            ..config()
        };
        let mut s = Shadow::default();
        assert!((0..1000).all(|i| s.add(&c, 10, 50.0, i).is_none()));
    }

    #[test]
    fn non_finite_weight_never_poisons_shadow_level() {
        let c = config();
        let mut s = Shadow::default();
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -5.0] {
            assert_eq!(s.add(&c, 1, bad, 10), None);
        }
        assert_eq!(s.add(&c, 1, 5.0, 20), None);
    }
}
