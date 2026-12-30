//! Per-voice audio effects: gain, direct two-pole low-pass and high-pass filters
//! (Simper's zero-delay-feedback trapezoidal SVF), and a low-passed mono send to
//! the three shared reverb buses.
//!
//! Fixed-size state lives directly inside each mixer `Channel` with no heap
//! allocation on the audio thread. Parameters glide linearly across one output
//! buffer when changed live; a voice's first buffer starts directly on its
//! initial effects so a sound started silent or occluded is silent or filtered
//! from frame 0.
use mod_api::SoundEffects;
use std::f32::consts::{SQRT_2, TAU};

/// States below -300 dB are flushed to zero once per buffer to prevent subnormals.
const SUBNORMAL_FLOOR: f32 = 1e-15;

/// Open low-pass cutoff (bypass threshold).
const OPEN_LOWPASS: f32 = 20_000.0;

/// Smooth crossfade region at the bottom of the high-pass range so gliding to 0 Hz
/// never freezes DC in the integrator states.
const HP_FADE_HZ: f32 = 10.0;

/// Flush values below [`SUBNORMAL_FLOOR`] to exact zero.
#[inline]
fn flush(x: &mut f32) {
    if x.abs() < SUBNORMAL_FLOOR {
        *x = 0.0;
    }
}

/// Trapezoidal (zero-delay-feedback) state-variable filter state for one channel.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Svf {
    ic1eq: f32,
    ic2eq: f32,
}

/// Precomputed Butterworth (`Q = 1/sqrt(2)`, `k = sqrt(2)`) SVF coefficients.
#[derive(Clone, Copy, Debug)]
struct SvfCoeffs {
    a1: f32,
    a2: f32,
    a3: f32,
}

impl SvfCoeffs {
    #[inline]
    fn from_g(g: f32) -> Self {
        let a1 = 1.0 / (1.0 + g * (g + SQRT_2));
        let a2 = g * a1;
        let a3 = g * a2;
        Self { a1, a2, a3 }
    }

    #[inline]
    fn g_for_cutoff(cutoff_hz: f32, rate: f32) -> f32 {
        let capped = cutoff_hz.min(0.49 * rate).max(0.0);
        // Original: `(PI * capped / rate).tan()`.
        // Pole-factored rational approximation on y = 2 * capped / rate in [0, 0.98]
        // (max relative error < 1.7e-5 up to 0.49 * rate, avoiding out-of-line `tanf`).
        crate::fast_math::tan_unit_half_pi_f32(2.0 * capped / rate)
    }
}

impl Svf {
    #[inline]
    fn lowpass(&mut self, v0: f32, c: SvfCoeffs) -> f32 {
        let v3 = v0 - self.ic2eq;
        let v1 = c.a1 * self.ic1eq + c.a2 * v3;
        let v2 = self.ic2eq + c.a2 * self.ic1eq + c.a3 * v3;
        self.ic1eq = 2.0 * v1 - self.ic1eq;
        self.ic2eq = 2.0 * v2 - self.ic2eq;
        v2
    }

    #[inline]
    fn highpass(&mut self, v0: f32, c: SvfCoeffs) -> f32 {
        let v3 = v0 - self.ic2eq;
        let v1 = c.a1 * self.ic1eq + c.a2 * v3;
        let v2 = self.ic2eq + c.a2 * self.ic1eq + c.a3 * v3;
        self.ic1eq = 2.0 * v1 - self.ic1eq;
        self.ic2eq = 2.0 * v2 - self.ic2eq;
        v0 - SQRT_2 * v1 - v2
    }

    #[inline]
    fn flush(&mut self) {
        flush(&mut self.ic1eq);
        flush(&mut self.ic2eq);
    }

    #[inline]
    #[cfg(test)]
    fn is_zero(&self) -> bool {
        self.ic1eq == 0.0 && self.ic2eq == 0.0
    }

    #[inline]
    fn reset(&mut self) {
        self.ic1eq = 0.0;
        self.ic2eq = 0.0;
    }
}

/// Per-voice filter and reverb-send state stored inline in each mixer `Channel`.
#[derive(Clone, Copy, Debug)]
pub(super) struct VoiceFx {
    started: bool,
    current: SoundEffects,
    /// A callback may span multiple fixed-size send blocks.
    ramp: Option<FxBuffer>,
    lp: [Svf; 2],
    hp: [Svf; 2],
    send_lp: f32,
}

impl Default for VoiceFx {
    fn default() -> Self {
        Self {
            started: false,
            current: SoundEffects::NONE,
            ramp: None,
            lp: [Svf::default(); 2],
            hp: [Svf::default(); 2],
            send_lp: 0.0,
        }
    }
}

/// Prepared per-buffer glide ramp for one voice.
#[derive(Clone, Copy, Debug)]
pub(super) struct FxBuffer {
    gain: f32,
    d_gain: f32,
    direct: f32,
    d_direct: f32,
    lp_active: bool,
    lp_wet: f32,
    d_lp_wet: f32,
    lp_g: f32,
    lp_g_mul: f32,
    lp_coeffs: SvfCoeffs,
    hp_active: bool,
    hp_wet: f32,
    d_hp_wet: f32,
    hp_g: f32,
    hp_g_mul: f32,
    hp_coeffs: SvfCoeffs,
    any_reverb: bool,
    send: [f32; 3],
    d_send: [f32; 3],
    send_lp_a: f32,
    d_send_lp_a: f32,
    send_lp_bypass: bool,
    target: SoundEffects,
}

impl VoiceFx {
    pub(super) fn new(initial: SoundEffects) -> Self {
        Self {
            current: initial,
            ..Self::default()
        }
    }

    pub(super) fn discard_sends(&mut self, target: &mut SoundEffects) {
        for settings in [target, &mut self.current] {
            settings.room = 0.0;
            settings.hall = 0.0;
            settings.cavern = 0.0;
        }
        self.send_lp = 0.0;
    }

    /// The initial settings are independent of live edits queued before playback.
    pub(super) fn begin_block(&mut self, live: SoundEffects, frames: usize, rate: u32) -> FxBuffer {
        if let Some(ramp) = self.ramp.take() {
            return ramp;
        }
        let target = if self.started { live } else { self.current };
        self.begin(target, frames, rate)
    }

    pub(super) fn finish_block(&mut self, buf: FxBuffer, last: bool) {
        if last {
            self.finish(&buf);
        } else {
            self.ramp = Some(buf);
        }
    }

    /// `finish` clears filter history when its target is plain.
    #[inline]
    pub(super) fn is_plain(&self, target: &SoundEffects) -> bool {
        *target == SoundEffects::NONE && self.current == SoundEffects::NONE
    }

    /// Record that a plain voice has played its first buffer, so any later live
    /// transition to non-`NONE` effects glides smoothly from `NONE`.
    #[inline]
    pub(super) fn mark_started_plain(&mut self) {
        self.started = true;
        self.current = SoundEffects::NONE;
    }

    /// Prepare per-buffer ramps and flush near-zero states to avoid subnormals.
    pub(super) fn begin(
        &mut self,
        target: SoundEffects,
        buffer_frames: usize,
        rate: u32,
    ) -> FxBuffer {
        for s in &mut self.lp {
            s.flush();
        }
        for s in &mut self.hp {
            s.flush();
        }
        flush(&mut self.send_lp);

        let from = if self.started { self.current } else { target };
        self.started = true;

        let rate_f = rate.max(1) as f32;
        let inv_n = if buffer_frames > 0 {
            1.0 / (buffer_frames as f32)
        } else {
            0.0
        };

        let lp_wet = f32::from(from.lowpass < OPEN_LOWPASS);
        let lp_target = f32::from(target.lowpass < OPEN_LOWPASS);
        let lp_active = lp_wet > 0.0 || lp_target > 0.0;
        if !lp_active {
            self.lp[0].reset();
            self.lp[1].reset();
        }
        let lp_g0 = if lp_active {
            SvfCoeffs::g_for_cutoff(from.lowpass, rate_f)
        } else {
            0.0
        };
        let lp_g1 = if lp_active {
            SvfCoeffs::g_for_cutoff(target.lowpass, rate_f)
        } else {
            0.0
        };

        let hp_active = from.highpass > 0.0 || target.highpass > 0.0;
        if !hp_active {
            self.hp[0].reset();
            self.hp[1].reset();
        }
        let hp_wet0 = (from.highpass / HP_FADE_HZ).clamp(0.0, 1.0);
        let hp_wet1 = (target.highpass / HP_FADE_HZ).clamp(0.0, 1.0);
        let hp_g0 = if hp_active {
            SvfCoeffs::g_for_cutoff(from.highpass.max(HP_FADE_HZ), rate_f)
        } else {
            0.0
        };
        let hp_g1 = if hp_active {
            SvfCoeffs::g_for_cutoff(target.highpass.max(HP_FADE_HZ), rate_f)
        } else {
            0.0
        };
        let lp_g_mul = if lp_active && lp_g0 != lp_g1 && lp_g0 > 0.0 {
            (lp_g1 / lp_g0).powf(inv_n)
        } else {
            1.0
        };
        let hp_g_mul = if hp_active && hp_g0 != hp_g1 && hp_g0 > 0.0 {
            (hp_g1 / hp_g0).powf(inv_n)
        } else {
            1.0
        };

        let send0 = [from.room, from.hall, from.cavern];
        let send1 = [target.room, target.hall, target.cavern];
        let any_reverb = send0.iter().any(|&v| v > 0.0) || send1.iter().any(|&v| v > 0.0);

        let send_lp_bypass =
            from.reverb_lowpass >= OPEN_LOWPASS && target.reverb_lowpass >= OPEN_LOWPASS;
        let one_pole_a = |hz: f32| {
            let capped = hz.min(0.49 * rate_f).max(1.0);
            // Original: `1.0 - (-TAU * capped / rate_f).exp()`.
            1.0 - crate::fast_math::exp_f32(-TAU * capped / rate_f)
        };
        let send_a0 = if send_lp_bypass {
            1.0
        } else {
            one_pole_a(from.reverb_lowpass)
        };
        let send_a1 = if send_lp_bypass {
            1.0
        } else {
            one_pole_a(target.reverb_lowpass)
        };

        FxBuffer {
            gain: from.gain,
            d_gain: (target.gain - from.gain) * inv_n,
            direct: from.direct,
            d_direct: (target.direct - from.direct) * inv_n,
            lp_active,
            lp_wet,
            d_lp_wet: (lp_target - lp_wet) * inv_n,
            lp_g: lp_g0,
            lp_g_mul,
            lp_coeffs: SvfCoeffs::from_g(lp_g0),
            hp_active,
            hp_wet: hp_wet0,
            d_hp_wet: (hp_wet1 - hp_wet0) * inv_n,
            hp_g: hp_g0,
            hp_g_mul,
            hp_coeffs: SvfCoeffs::from_g(hp_g0),
            any_reverb,
            send: send0,
            d_send: [
                (send1[0] - send0[0]) * inv_n,
                (send1[1] - send0[1]) * inv_n,
                (send1[2] - send0[2]) * inv_n,
            ],
            send_lp_a: send_a0,
            d_send_lp_a: (send_a1 - send_a0) * inv_n,
            send_lp_bypass,
            target,
        }
    }

    /// Commit the buffer's target as the starting point for the next buffer.
    #[inline]
    pub(super) fn finish(&mut self, buf: &FxBuffer) {
        self.current = buf.target;
        if buf.target.room == 0.0 && buf.target.hall == 0.0 && buf.target.cavern == 0.0 {
            self.send_lp = 0.0;
        }
        if buf.target.lowpass >= OPEN_LOWPASS {
            self.lp[0].reset();
            self.lp[1].reset();
        }
        if buf.target.highpass <= 0.0 {
            self.hp[0].reset();
            self.hp[1].reset();
        }
    }

    /// Process one stereo frame: returns `(direct_l, direct_r)` and accumulates
    /// into the three mono reverb send slices when active.
    #[inline]
    pub(super) fn process_stereo(
        &mut self,
        buf: &mut FxBuffer,
        dry: [f32; 2],
        mono_send: f32,
        frame_idx: usize,
        reverb_sends: &mut [&mut [f32]; 3],
    ) -> [f32; 2] {
        buf.advance();
        let g = buf.gain;
        let dir = g * buf.direct;
        let mut l = dry[0] * dir;
        let mut r = dry[1] * dir;

        if buf.lp_active {
            l = buf.lowpass(&mut self.lp[0], l);
            r = buf.lowpass(&mut self.lp[1], r);
        }
        if buf.hp_active {
            let hp_l = self.hp[0].highpass(l, buf.hp_coeffs);
            let hp_r = self.hp[1].highpass(r, buf.hp_coeffs);
            if buf.hp_wet < 1.0 {
                let wet = buf.hp_wet.clamp(0.0, 1.0);
                l += wet * (hp_l - l);
                r += wet * (hp_r - r);
            } else {
                l = hp_l;
                r = hp_r;
            }
        }

        if buf.any_reverb {
            let s_in = mono_send * g;
            let s = if buf.send_lp_bypass {
                self.send_lp = s_in;
                s_in
            } else {
                self.send_lp += buf.send_lp_a * (s_in - self.send_lp);
                self.send_lp
            };
            for bus in 0..3 {
                let send_gain = buf.send[bus];
                if send_gain > 0.0 {
                    reverb_sends[bus][frame_idx] += s * send_gain;
                }
            }
        }

        [l, r]
    }

    /// Process one mono frame: returns filtered mono direct sample and accumulates
    /// into the three mono reverb send slices when active.
    #[inline]
    pub(super) fn process_mono(
        &mut self,
        buf: &mut FxBuffer,
        dry: f32,
        mono_send: f32,
        frame_idx: usize,
        reverb_sends: &mut [&mut [f32]; 3],
    ) -> f32 {
        buf.advance();
        let g = buf.gain;
        let mut m = dry * (g * buf.direct);

        if buf.lp_active {
            m = buf.lowpass(&mut self.lp[0], m);
        }
        if buf.hp_active {
            let hp_m = self.hp[0].highpass(m, buf.hp_coeffs);
            if buf.hp_wet < 1.0 {
                let wet = buf.hp_wet.clamp(0.0, 1.0);
                m += wet * (hp_m - m);
            } else {
                m = hp_m;
            }
        }

        if buf.any_reverb {
            let s_in = mono_send * g;
            let s = if buf.send_lp_bypass {
                self.send_lp = s_in;
                s_in
            } else {
                self.send_lp += buf.send_lp_a * (s_in - self.send_lp);
                self.send_lp
            };
            for bus in 0..3 {
                let send_gain = buf.send[bus];
                if send_gain > 0.0 {
                    reverb_sends[bus][frame_idx] += s * send_gain;
                }
            }
        }

        m
    }
}

impl FxBuffer {
    #[inline]
    fn lowpass(&self, filter: &mut Svf, dry: f32) -> f32 {
        let filtered = filter.lowpass(dry, self.lp_coeffs);
        if self.lp_wet >= 1.0 {
            filtered
        } else {
            dry + self.lp_wet.max(0.0) * (filtered - dry)
        }
    }
    #[inline]
    pub(super) fn any_reverb(&self) -> bool {
        self.any_reverb
    }

    #[inline]
    pub(super) fn reverb_bus_used(&self, bus: usize) -> bool {
        self.send[bus] > 0.0
            || match bus {
                0 => self.target.room > 0.0,
                1 => self.target.hall > 0.0,
                2 => self.target.cavern > 0.0,
                _ => false,
            }
    }

    #[inline]
    fn advance(&mut self) {
        self.gain += self.d_gain;
        self.direct += self.d_direct;
        self.lp_wet += self.d_lp_wet;
        if self.lp_g_mul != 1.0 {
            self.lp_g *= self.lp_g_mul;
            self.lp_coeffs = SvfCoeffs::from_g(self.lp_g);
        }
        if self.d_hp_wet != 0.0 {
            self.hp_wet += self.d_hp_wet;
        }
        if self.hp_g_mul != 1.0 {
            self.hp_g *= self.hp_g_mul;
            self.hp_coeffs = SvfCoeffs::from_g(self.hp_g);
        }
        if self.any_reverb {
            for i in 0..3 {
                self.send[i] += self.d_send[i];
            }
            self.send_lp_a += self.d_send_lp_a;
        }
    }
}

/// Source playback state for [`mix_fx_channel`] and [`mix_fx_gliding`].
pub(super) struct FxMixSource<'a> {
    pub(super) position: &'a mut f64,
    pub(super) state: &'a mut super::State,
    pub(super) looping: bool,
    pub(super) samples: &'a [f32],
    pub(super) source_channels: usize,
    pub(super) frames: usize,
}

/// Output buffer and reverb send slices for [`mix_fx_channel`] and [`mix_fx_gliding`].
pub(super) struct FxMixDest<'a, 'b> {
    pub(super) out: &'a mut [f32],
    pub(super) channels: usize,
    pub(super) reverb_sends: &'a mut [&'b mut [f32]; super::reverb::BUS_COUNT],
}

/// Mixes a settled channel through per-sound filtering and reverb sends.
#[cfg_attr(not(feature = "audio"), allow(dead_code))]
pub(super) fn mix_fx_channel(
    src: FxMixSource<'_>,
    dest: FxMixDest<'_, '_>,
    gains: [f32; 3],
    step: f64,
    fx: &mut VoiceFx,
    fx_buf: &mut FxBuffer,
) {
    let [left, right, gain] = gains;
    for (frame_idx, frame) in dest.out.chunks_mut(dest.channels).enumerate() {
        let mut i = *src.position as usize;
        if i + 1 >= src.frames {
            if src.looping && src.frames > 1 {
                *src.position = 0.0;
                i = 0;
            } else {
                *src.state = super::State::Stopped;
                break;
            }
        }
        let t = (*src.position - i as f64) as f32;
        if src.source_channels > 1 {
            let sl = src.samples[i * 2] + (src.samples[(i + 1) * 2] - src.samples[i * 2]) * t;
            let sr = src.samples[i * 2 + 1]
                + (src.samples[(i + 1) * 2 + 1] - src.samples[i * 2 + 1]) * t;
            let mono = (sl + sr) * 0.5;
            if dest.channels >= 2 {
                let [l, r] = fx.process_stereo(
                    fx_buf,
                    [sl * left, sr * right],
                    mono * gain,
                    frame_idx,
                    dest.reverb_sends,
                );
                frame[0] += l;
                frame[1] += r;
            } else {
                frame[0] += fx.process_mono(
                    fx_buf,
                    mono * gain,
                    mono * gain,
                    frame_idx,
                    dest.reverb_sends,
                );
            }
        } else {
            let s = src.samples[i] + (src.samples[i + 1] - src.samples[i]) * t;
            if dest.channels >= 2 {
                let [l, r] = fx.process_stereo(
                    fx_buf,
                    [s * left, s * right],
                    s * gain,
                    frame_idx,
                    dest.reverb_sends,
                );
                frame[0] += l;
                frame[1] += r;
            } else {
                frame[0] +=
                    fx.process_mono(fx_buf, s * gain, s * gain, frame_idx, dest.reverb_sends);
            }
        }
        *src.position += step;
    }
}

/// Glide parameters for [`mix_fx_gliding`].
pub(super) struct FxGlide {
    pub(super) from: super::Played,
    pub(super) to: super::Played,
    pub(super) glide: [f32; 2],
    pub(super) rate: u32,
}

/// Mixes a gliding channel through per-sound filtering and reverb sends.
#[cfg_attr(not(feature = "audio"), allow(dead_code))]
pub(super) fn mix_fx_gliding(
    src: FxMixSource<'_>,
    dest: FxMixDest<'_, '_>,
    g: FxGlide,
    fx: &mut VoiceFx,
    fx_buf: &mut FxBuffer,
) -> super::Played {
    let FxGlide {
        from,
        to,
        glide,
        rate,
    } = g;
    let rate = rate.max(1) as f32;
    let [k_gain, k_step] = glide.map(|seconds| 1.0 - (-1.0 / (seconds * rate)).exp());
    let mut gains = from.gains;
    let mut step = from.step;
    for (frame_idx, frame) in dest.out.chunks_mut(dest.channels).enumerate() {
        for (g, t) in gains.iter_mut().zip(to.gains) {
            *g += (t - *g) * k_gain;
        }
        step += (to.step - step) * f64::from(k_step);
        let mut i = *src.position as usize;
        if i + 1 >= src.frames {
            if src.looping && src.frames > 1 {
                *src.position = 0.0;
                i = 0;
            } else {
                *src.state = super::State::Stopped;
                break;
            }
        }
        let t = (*src.position - i as f64) as f32;
        let [left, right, gain] = gains;
        if src.source_channels > 1 {
            let sl = src.samples[i * 2] + (src.samples[(i + 1) * 2] - src.samples[i * 2]) * t;
            let sr = src.samples[i * 2 + 1]
                + (src.samples[(i + 1) * 2 + 1] - src.samples[i * 2 + 1]) * t;
            let mono = (sl + sr) * 0.5;
            if dest.channels >= 2 {
                let [l, r] = fx.process_stereo(
                    fx_buf,
                    [sl * left, sr * right],
                    mono * gain,
                    frame_idx,
                    dest.reverb_sends,
                );
                frame[0] += l;
                frame[1] += r;
            } else {
                frame[0] += fx.process_mono(
                    fx_buf,
                    mono * gain,
                    mono * gain,
                    frame_idx,
                    dest.reverb_sends,
                );
            }
        } else {
            let s = src.samples[i] + (src.samples[i + 1] - src.samples[i]) * t;
            if dest.channels >= 2 {
                let [l, r] = fx.process_stereo(
                    fx_buf,
                    [s * left, s * right],
                    s * gain,
                    frame_idx,
                    dest.reverb_sends,
                );
                frame[0] += l;
                frame[1] += r;
            } else {
                frame[0] +=
                    fx.process_mono(fx_buf, s * gain, s * gain, frame_idx, dest.reverb_sends);
            }
        }
        *src.position += step;
    }
    let arrived = gains
        .iter()
        .zip(to.gains)
        .all(|(g, t)| (g - t).abs() < super::SETTLED)
        && (step - to.step).abs() < 1e-6;
    if arrived {
        to
    } else {
        super::Played { gains, step }
    }
}

/// The cutoff of the muffle's low-pass at full strength: the world heard through ringing ears.
const MUFFLED_CUTOFF: f32 = 300.0;
/// The cutoff it sweeps down from as its strength rises.
const OPEN_CUTOFF: f32 = 20_000.0;
/// How long the muffle takes to glide to a new level: a game tick's step (50 ms) would click.
const MUFFLE_GLIDE: f32 = 0.02;

/// A mod's muffle (`Audio::muffle`) in the mixer: the other sounds are mixed apart, low-passed by
/// two one-pole stages and turned down, then added to the sounds it leaves clear. While it is off
/// (never set, or faded out) the sounds mix straight into the output, as without it.
#[derive(Default)]
pub(super) struct Muffle {
    /// `[amount, lowpass]`, each 0 to 1, as the game's tick last set them.
    pub(super) target: [f32; 2],
    /// Where the output is now, gliding to `target`.
    pub(super) current: [f32; 2],
    /// The low-pass stages' state for the left and right output channels.
    pub(super) stages: [[f32; 2]; 2],
    /// The muffled sounds of one buffer, reused.
    pub(super) bus: Vec<f32>,
}

impl Muffle {
    pub(super) fn active(&self) -> bool {
        self.target != [0.0; 2] || self.current.iter().any(|v| *v > 1e-4)
    }
    /// Adds `bus` (the muffled sounds) to `data`, low-passed and turned down.
    pub(super) fn apply(&mut self, bus: &[f32], data: &mut [f32], channels: usize, rate: u32) {
        let rate = rate as f32;
        let glide = 1.0 - (-1.0 / (MUFFLE_GLIDE * rate)).exp();
        let pos_ln_muffle_ratio = (OPEN_CUTOFF / MUFFLED_CUTOFF).ln();
        let tau_open_over_rate = TAU * OPEN_CUTOFF / rate;
        let mut last_lowpass = f32::NAN;
        let mut a = 0.0f32;
        for (frame, muffled) in data.chunks_mut(channels).zip(bus.chunks(channels)) {
            for (current, target) in self.current.iter_mut().zip(self.target) {
                *current += (target - *current) * glide;
            }
            let [amount, lowpass] = self.current;
            let gain = 1.0 - amount;
            if lowpass != last_lowpass {
                // Original:
                //   let cutoff = OPEN_CUTOFF * (MUFFLED_CUTOFF / OPEN_CUTOFF).powf(lowpass);
                //   a = 1.0 - (-TAU * cutoff / rate).exp();
                // Rewritten as two branchless quarter-scaled Padé [3/3]^4 decays to avoid
                // out-of-line `powf`/`expf` calls and range-reduction branches in the 48 kHz loop.
                let ratio = crate::fast_math::exp_neg_pade33_q4(pos_ln_muffle_ratio * lowpass);
                a = 1.0 - crate::fast_math::exp_neg_pade33_q4(tau_open_over_rate * ratio);
                last_lowpass = lowpass;
            }
            for ((out, s), stage) in frame.iter_mut().zip(muffled).zip(&mut self.stages) {
                stage[0] += (s - stage[0]) * a;
                stage[1] += (stage[0] - stage[1]) * a;
                // Dry at no strength, so a muffle that only turns sounds down leaves them as they were.
                *out += (s + (stage[1] - s) * lowpass) * gain;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rms(samples: &[f32]) -> f32 {
        let sum: f32 = samples.iter().map(|s| s * s).sum();
        (sum / samples.len().max(1) as f32).sqrt()
    }

    fn sine_wave(freq_hz: f32, rate: u32, frames: usize) -> Vec<f32> {
        (0..frames)
            .map(|i| (TAU * freq_hz * (i as f32) / (rate as f32)).sin())
            .collect()
    }

    #[test]
    fn lowpass_attenuates_high_frequencies_and_passes_low_frequencies() {
        let rate = 48_000;
        let frames = 4096;
        let low = sine_wave(100.0, rate, frames);
        let high = sine_wave(8000.0, rate, frames);
        let fx_cfg = SoundEffects {
            lowpass: 600.0,
            ..SoundEffects::NONE
        };

        let run = |input: &[f32]| -> Vec<f32> {
            let mut fx = VoiceFx::default();
            let mut buf = fx.begin(fx_cfg, input.len(), rate);
            let mut s0 = vec![0.0; input.len()];
            let mut s1 = vec![0.0; input.len()];
            let mut s2 = vec![0.0; input.len()];
            let mut sends = [s0.as_mut_slice(), s1.as_mut_slice(), s2.as_mut_slice()];
            let mut out = Vec::with_capacity(input.len());
            for (i, &x) in input.iter().enumerate() {
                out.push(fx.process_stereo(&mut buf, [x, x], x, i, &mut sends)[0]);
            }
            fx.finish(&buf);
            out
        };

        let out_low = run(&low);
        let out_high = run(&high);
        // Steady-state second half
        let ratio_low = rms(&out_low[frames / 2..]) / rms(&low[frames / 2..]);
        let ratio_high = rms(&out_high[frames / 2..]) / rms(&high[frames / 2..]);
        assert!(
            ratio_low > 0.95,
            "100 Hz should pass a 600 Hz LP (got {ratio_low})"
        );
        assert!(
            ratio_high < 0.02,
            "8000 Hz should be strongly attenuated by 600 Hz LP (got {ratio_high})"
        );
    }

    #[test]
    fn highpass_attenuates_low_frequencies_and_passes_high_frequencies() {
        let rate = 48_000;
        let frames = 4096;
        let low = sine_wave(80.0, rate, frames);
        let high = sine_wave(4000.0, rate, frames);
        let fx_cfg = SoundEffects {
            highpass: 1000.0,
            ..SoundEffects::NONE
        };

        let run = |input: &[f32]| -> Vec<f32> {
            let mut fx = VoiceFx::default();
            let mut buf = fx.begin(fx_cfg, input.len(), rate);
            let mut s0 = vec![0.0; input.len()];
            let mut s1 = vec![0.0; input.len()];
            let mut s2 = vec![0.0; input.len()];
            let mut sends = [s0.as_mut_slice(), s1.as_mut_slice(), s2.as_mut_slice()];
            let mut out = Vec::with_capacity(input.len());
            for (i, &x) in input.iter().enumerate() {
                out.push(fx.process_stereo(&mut buf, [x, x], x, i, &mut sends)[0]);
            }
            fx.finish(&buf);
            out
        };

        let out_low = run(&low);
        let out_high = run(&high);
        let ratio_low = rms(&out_low[frames / 2..]) / rms(&low[frames / 2..]);
        let ratio_high = rms(&out_high[frames / 2..]) / rms(&high[frames / 2..]);
        assert!(
            ratio_low < 0.02,
            "80 Hz should be strongly attenuated by 1000 Hz HP (got {ratio_low})"
        );
        assert!(
            ratio_high > 0.95,
            "4000 Hz should pass a 1000 Hz HP (got {ratio_high})"
        );
    }

    #[test]
    fn opening_the_lowpass_reaches_dry_on_the_last_frame() {
        let mut fx = VoiceFx::default();
        let mut sends: [&mut [f32]; 3] = [&mut [], &mut [], &mut []];
        for cutoff in [1000.0, OPEN_LOWPASS] {
            let mut buf = fx.begin(
                SoundEffects {
                    lowpass: cutoff,
                    ..SoundEffects::NONE
                },
                256,
                48_000,
            );
            let mut out = 0.0;
            for i in 0..256 {
                let x = if i % 2 == 0 { -1.0 } else { 1.0 };
                out = fx.process_mono(&mut buf, x, x, i, &mut sends);
            }
            fx.finish(&buf);
            if cutoff == OPEN_LOWPASS {
                assert!((out - 1.0).abs() < 1e-5);
            } else {
                assert!(out.abs() < 0.01);
            }
        }
    }

    #[test]
    fn fading_the_last_send_discards_its_history_before_reenable() {
        let mut fx = VoiceFx::default();
        let wet = SoundEffects {
            room: 1.0,
            reverb_lowpass: 300.0,
            ..SoundEffects::NONE
        };
        let mut room = [0.0; 128];
        for (target, x) in [(wet, 1.0), (SoundEffects::NONE, 1.0), (wet, 0.0)] {
            room.fill(0.0);
            let mut buf = fx.begin(target, 128, 48_000);
            let mut sends: [&mut [f32]; 3] = [&mut room, &mut [], &mut []];
            for i in 0..128 {
                fx.process_mono(&mut buf, x, x, i, &mut sends);
            }
            fx.finish(&buf);
            if target == SoundEffects::NONE {
                assert!(room[0] > 0.5 && room[127] == 0.0);
                assert!(fx.is_plain(&SoundEffects::NONE));
            }
        }
        assert!(room.iter().all(|&s| s == 0.0));
    }

    #[test]
    fn rapid_cutoff_glide_stays_finite_and_click_free() {
        let rate = 48_000;
        let mut fx = VoiceFx::default();
        let mut s0 = vec![0.0; 256];
        let mut s1 = vec![0.0; 256];
        let mut s2 = vec![0.0; 256];
        let mut last = 0.0f32;
        let mut max_step = 0.0f32;
        for block in 0..20 {
            let target = SoundEffects {
                lowpass: if block % 2 == 0 { 150.0 } else { 15_000.0 },
                highpass: if block % 2 == 0 { 2000.0 } else { 0.0 },
                ..SoundEffects::NONE
            };
            let mut buf = fx.begin(target, 256, rate);
            let mut sends = [s0.as_mut_slice(), s1.as_mut_slice(), s2.as_mut_slice()];
            for i in 0..256 {
                let t = (block * 256 + i) as f32;
                let x = (TAU * 440.0 * t / rate as f32).sin() * 0.5;
                let y = fx.process_stereo(&mut buf, [x, x], x, i, &mut sends)[0];
                assert!(y.is_finite(), "SVF must remain finite under modulation");
                if block > 0 || i > 0 {
                    max_step = max_step.max((y - last).abs());
                }
                last = y;
            }
            fx.finish(&buf);
        }
        assert!(
            max_step < 0.25,
            "gliding filter cutoffs should not produce a click (max_step={max_step})"
        );
    }

    #[test]
    fn filter_and_send_state_rings_down_to_zero_not_to_subnormals() {
        let rate = 48_000;
        let mut fx = VoiceFx::default();
        let cfg = SoundEffects {
            lowpass: 800.0,
            highpass: 120.0,
            room: 0.5,
            reverb_lowpass: 1000.0,
            ..SoundEffects::NONE
        };
        let mut s0 = vec![0.0; 1024];
        let mut s1 = vec![0.0; 1024];
        let mut s2 = vec![0.0; 1024];
        // Excite with an impulse
        {
            let mut buf = fx.begin(cfg, 1024, rate);
            let mut sends = [s0.as_mut_slice(), s1.as_mut_slice(), s2.as_mut_slice()];
            fx.process_stereo(&mut buf, [1.0, 1.0], 1.0, 0, &mut sends);
            for i in 1..1024 {
                fx.process_stereo(&mut buf, [0.0, 0.0], 0.0, i, &mut sends);
            }
            fx.finish(&buf);
        }
        // Feed silence until states flush to exact zero
        for _ in 0..40 {
            let mut buf = fx.begin(cfg, 1024, rate);
            let mut sends = [s0.as_mut_slice(), s1.as_mut_slice(), s2.as_mut_slice()];
            for i in 0..1024 {
                fx.process_stereo(&mut buf, [0.0, 0.0], 0.0, i, &mut sends);
            }
            fx.finish(&buf);
        }
        // One final begin() flushes any remaining < 1e-15 values
        let _ = fx.begin(cfg, 1024, rate);
        assert!(fx.lp[0].is_zero());
        assert!(fx.lp[1].is_zero());
        assert!(fx.hp[0].is_zero());
        assert!(fx.hp[1].is_zero());
        assert_eq!(fx.send_lp, 0.0);
    }
}
