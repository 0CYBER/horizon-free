//! Per-sound playback parameters, filtering, and shared reverb sends.
use crate::{SoundAttenuation, SoundSource};

/// Per-sound gain, filtering, and shared reverb sends carried on a [`SoundPlay`].
///
/// Every range is inclusive at both ends, and cutoffs are in hertz independent of the output's
/// sample rate (inside the mixer, direct-sound cutoffs stop at 0.49 × the output rate):
/// - `gain`: `0.0..=1.0` (`1.0` unchanged)
/// - `direct`: `0.0..=1.0` (`1.0` full direct signal)
/// - `lowpass`: `20.0..=20_000.0` Hz (`20_000.0` open)
/// - `highpass`: `0.0..=20_000.0` Hz (`0.0` off)
/// - `room`, `hall`, `cavern`: `0.0..=1.0` (`0.0` no send)
/// - `reverb_lowpass`: `20.0..=20_000.0` Hz (`20_000.0` open)
///
/// [`SoundEffects::valid`] refuses NaN, infinities, and out-of-range values without clamping.
#[derive(Clone, Copy, Debug, PartialEq, horizon_mod_api_macros::Wire)]
// exhaustive: mods build it with a literal and the game reads every field
pub struct SoundEffects {
    /// Overall gain multiplier applied to both direct sound and reverb sends (`0.0..=1.0`, `1.0` unchanged).
    pub gain: f32,
    /// Direct (dry) path gain (`0.0..=1.0`, `1.0` full direct signal).
    pub direct: f32,
    /// Two-pole low-pass cutoff on the direct sound in Hz (`20.0..=20_000.0`, `20_000.0` open).
    pub lowpass: f32,
    /// Two-pole high-pass cutoff on the direct sound in Hz (`0.0..=20_000.0`, `0.0` off).
    pub highpass: f32,
    /// Send level to the shared room reverb bus (0.6 s decay, 7000 Hz damping; `0.0..=1.0`, `0.0` off).
    pub room: f32,
    /// Send level to the shared hall reverb bus (1.8 s decay, 4500 Hz damping; `0.0..=1.0`, `0.0` off).
    pub hall: f32,
    /// Send level to the shared cavern reverb bus (4.0 s decay, 3000 Hz damping; `0.0..=1.0`, `0.0` off).
    pub cavern: f32,
    /// One-pole low-pass cutoff on the reverb send in Hz (`20.0..=20_000.0`, `20_000.0` open).
    pub reverb_lowpass: f32,
}

impl SoundEffects {
    /// No per-sound filtering or reverb sends: the sound plays through the unchanged plain path.
    pub const NONE: Self = Self {
        gain: 1.0,
        direct: 1.0,
        lowpass: 20_000.0,
        highpass: 0.0,
        room: 0.0,
        hall: 0.0,
        cavern: 0.0,
        reverb_lowpass: 20_000.0,
    };

    /// Whether every field is finite and within its inclusive range.
    ///
    /// Refuses NaN, infinities, and out-of-range values without clamping:
    /// - `gain`, `direct`, `room`, `hall`, `cavern`: `0.0..=1.0`
    /// - `lowpass`, `reverb_lowpass`: `20.0..=20_000.0` Hz
    /// - `highpass`: `0.0..=20_000.0` Hz
    pub fn valid(&self) -> bool {
        let unit = |v: f32| v.is_finite() && (0.0..=1.0).contains(&v);
        let lp = |v: f32| v.is_finite() && (20.0..=20_000.0).contains(&v);
        let hp = |v: f32| v.is_finite() && (0.0..=20_000.0).contains(&v);
        unit(self.gain)
            && unit(self.direct)
            && lp(self.lowpass)
            && hp(self.highpass)
            && unit(self.room)
            && unit(self.hall)
            && unit(self.cavern)
            && lp(self.reverb_lowpass)
    }
}

impl Default for SoundEffects {
    fn default() -> Self {
        Self::NONE
    }
}

/// A sound played on the client (`SoundInstance`: `getIdentifier`, `getSource`, `getVolume`,
/// `getPitch`, `getX`/`Y`/`Z`, `isLooping`, `getDelay`, `getAttenuation` and `isRelative`).
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct SoundPlay {
    /// The sound event (`minecraft:entity.pig.ambient`).
    pub identifier: String,
    /// The mixer group it plays on.
    pub source: SoundSource,
    /// Its own volume, before the source's and the master's.
    pub volume: f32,
    /// Its pitch, 1.0 unchanged.
    pub pitch: f32,
    /// Where it plays, in blocks; meaningless when `relative`.
    pub position: [f64; 3],
    /// It restarts when it ends.
    pub looping: bool,
    /// Ticks between a looping sound's repeats (`SoundInstance.getDelay`): 0 loops it
    /// seamlessly, more plays it again that many ticks after it ends.
    pub delay: i32,
    /// How it fades with distance.
    pub attenuation: SoundAttenuation,
    /// It plays at the listener, wherever they move.
    pub relative: bool,
    /// Per-sound gain, filtering, and shared reverb sends ([`SoundEffects::NONE`] by default).
    ///
    /// Applied from the first output buffer. Live `play_sound` edits (`starting == false`)
    /// glide across one output buffer. Ticking sounds refresh periodically; category volume
    /// changes can refresh any matching sound. An invalid edit stops the live channel.
    pub effects: SoundEffects,
}

impl SoundPlay {
    /// Sound event `identifier` at the listener, not fading with distance, on the interface
    /// source at volume and pitch 1 (`SimpleSoundInstance.forUI`).
    pub fn ui(identifier: &str) -> Self {
        Self {
            identifier: identifier.to_owned(),
            source: SoundSource::Ui,
            volume: 1.0,
            pitch: 1.0,
            position: [0.0; 3],
            looping: false,
            delay: 0,
            attenuation: SoundAttenuation::None,
            relative: true,
            effects: SoundEffects::NONE,
        }
    }
    /// Sound event `identifier` at `position` on `source`, fading with distance, at volume
    /// and pitch 1 (`SimpleSoundInstance`'s positioned constructor).
    pub fn at(identifier: &str, source: SoundSource, position: [f64; 3]) -> Self {
        Self {
            identifier: identifier.to_owned(),
            source,
            volume: 1.0,
            pitch: 1.0,
            position,
            looping: false,
            delay: 0,
            attenuation: SoundAttenuation::Linear,
            relative: false,
            effects: SoundEffects::NONE,
        }
    }
    /// The same sound at `volume`.
    pub fn with_volume(self, volume: f32) -> Self {
        Self { volume, ..self }
    }
    /// The same sound at `pitch`.
    pub fn with_pitch(self, pitch: f32) -> Self {
        Self { pitch, ..self }
    }
    /// The same sound looping, `delay` ticks between its repeats.
    pub fn looping(self, delay: i32) -> Self {
        Self {
            looping: true,
            delay,
            ..self
        }
    }
    /// The same sound with per-sound filtering and shared reverb sends.
    pub fn with_effects(self, effects: SoundEffects) -> Self {
        Self { effects, ..self }
    }
}

#[cfg(test)]
mod tests {
    use super::SoundEffects;
    use crate::wire::{Reader, Wire, Writer};

    #[test]
    fn valid_accepts_inclusive_bounds_and_refuses_out_of_range_and_non_finite() {
        assert!(SoundEffects::NONE.valid());
        assert_eq!(SoundEffects::default(), SoundEffects::NONE);
        assert!(
            SoundEffects {
                gain: 0.0,
                direct: 0.0,
                lowpass: 20.0,
                highpass: 0.0,
                room: 0.0,
                hall: 0.0,
                cavern: 0.0,
                reverb_lowpass: 20.0,
            }
            .valid()
        );
        assert!(
            SoundEffects {
                gain: 1.0,
                direct: 1.0,
                lowpass: 20_000.0,
                highpass: 20_000.0,
                room: 1.0,
                hall: 1.0,
                cavern: 1.0,
                reverb_lowpass: 20_000.0,
            }
            .valid()
        );

        let unit_bad = [-0.001, 1.001, f32::NAN, f32::INFINITY, f32::NEG_INFINITY];
        for bad in unit_bad {
            assert!(
                !SoundEffects {
                    gain: bad,
                    ..SoundEffects::NONE
                }
                .valid()
            );
            assert!(
                !SoundEffects {
                    direct: bad,
                    ..SoundEffects::NONE
                }
                .valid()
            );
            assert!(
                !SoundEffects {
                    room: bad,
                    ..SoundEffects::NONE
                }
                .valid()
            );
            assert!(
                !SoundEffects {
                    hall: bad,
                    ..SoundEffects::NONE
                }
                .valid()
            );
            assert!(
                !SoundEffects {
                    cavern: bad,
                    ..SoundEffects::NONE
                }
                .valid()
            );
        }
        let lp_bad = [
            19.999,
            20_000.1,
            -1.0,
            0.0,
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
        ];
        for bad in lp_bad {
            assert!(
                !SoundEffects {
                    lowpass: bad,
                    ..SoundEffects::NONE
                }
                .valid()
            );
            assert!(
                !SoundEffects {
                    reverb_lowpass: bad,
                    ..SoundEffects::NONE
                }
                .valid()
            );
        }
        let hp_bad = [-0.001, 20_000.1, f32::NAN, f32::INFINITY, f32::NEG_INFINITY];
        for bad in hp_bad {
            assert!(
                !SoundEffects {
                    highpass: bad,
                    ..SoundEffects::NONE
                }
                .valid()
            );
        }
    }

    #[test]
    fn wire_golden_bytes_preserve_nan_and_infinities_bit_for_bit() {
        let nan = f32::from_bits(0x7fc1_2345);
        let value = SoundEffects {
            gain: 0.5,
            direct: nan,
            lowpass: f32::INFINITY,
            highpass: f32::NEG_INFINITY,
            room: 0.25,
            hall: 0.75,
            cavern: 1.0,
            reverb_lowpass: 4000.0,
        };
        let mut w = Writer::default();
        value.put(&mut w);
        let bytes = w.into_bytes();
        let mut expected = Vec::with_capacity(32);
        for f in [
            0.5f32,
            nan,
            f32::INFINITY,
            f32::NEG_INFINITY,
            0.25,
            0.75,
            1.0,
            4000.0,
        ] {
            expected.extend_from_slice(&f.to_le_bytes());
        }
        assert_eq!(bytes, expected);
        let mut r = Reader::new(&bytes);
        let decoded = SoundEffects::take(&mut r).expect("decode SoundEffects");
        assert_eq!(decoded.gain.to_bits(), value.gain.to_bits());
        assert_eq!(decoded.direct.to_bits(), value.direct.to_bits());
        assert_eq!(decoded.lowpass.to_bits(), value.lowpass.to_bits());
        assert_eq!(decoded.highpass.to_bits(), value.highpass.to_bits());
        assert_eq!(decoded.room.to_bits(), value.room.to_bits());
        assert_eq!(decoded.hall.to_bits(), value.hall.to_bits());
        assert_eq!(decoded.cavern.to_bits(), value.cavern.to_bits());
        assert_eq!(
            decoded.reverb_lowpass.to_bits(),
            value.reverb_lowpass.to_bits()
        );
        assert!(!decoded.valid());
    }
}
