//! Generic sound controls shared between the engine and crates above it.
use std::sync::atomic::{AtomicU32, Ordering};

/// Atomic gain multiplier in `0.0..=1.0` for mod-generated audio streams.
pub struct ModAudioGain(AtomicU32);

impl ModAudioGain {
    /// Construct a gain cell initialized to `gain` (clamped to `0.0..=1.0`; non-finite becomes `0.0`).
    pub const fn new(gain: f32) -> Self {
        Self(AtomicU32::new(clamp_gain(gain).to_bits()))
    }

    /// Read the current gain multiplier (`0.0..=1.0`).
    pub fn get(&self) -> f32 {
        f32::from_bits(self.0.load(Ordering::Relaxed))
    }

    /// Update the gain multiplier (clamped to `0.0..=1.0`; non-finite becomes `0.0`).
    pub fn set(&self, gain: f32) {
        self.0.store(clamp_gain(gain).to_bits(), Ordering::Relaxed);
    }
}

const fn clamp_gain(gain: f32) -> f32 {
    if !gain.is_finite() || gain <= 0.0 {
        0.0
    } else if gain >= 1.0 {
        1.0
    } else {
        gain
    }
}

static MOD_AUDIO_GAIN: ModAudioGain = ModAudioGain::new(1.0);

/// Current gain multiplier (`0.0..=1.0`) applied to mod-generated audio streams.
pub fn mod_audio_gain() -> f32 {
    MOD_AUDIO_GAIN.get()
}

/// Set the gain multiplier (`0.0..=1.0`) applied to mod-generated audio streams.
pub fn set_mod_audio_gain(gain: f32) {
    MOD_AUDIO_GAIN.set(gain);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gain_clamps_out_of_range_and_non_finite_values() {
        let cell = ModAudioGain::new(1.0);
        assert_eq!(cell.get(), 1.0);
        cell.set(0.35);
        assert_eq!(cell.get(), 0.35);
        cell.set(-2.0);
        assert_eq!(cell.get(), 0.0);
        cell.set(5.0);
        assert_eq!(cell.get(), 1.0);
        cell.set(f32::NAN);
        assert_eq!(cell.get(), 0.0);
        cell.set(f32::INFINITY);
        assert_eq!(cell.get(), 0.0);
        cell.set(f32::NEG_INFINITY);
        assert_eq!(cell.get(), 0.0);
    }
}
