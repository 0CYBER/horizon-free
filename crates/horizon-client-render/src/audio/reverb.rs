//! Shared feedback-delay-network (FDN) reverb buses (`room`, `hall`, `cavern`).
//!
//! Each bus is an eight-line Jot-style FDN with an orthogonal Hadamard mixing
//! matrix, per-line RT60 decay gains, and a one-pole damping low-pass inside
//! each feedback loop. Delay buffers are pre-allocated once up to [`MAX_RATE`]
//! so changing output sample rates or running in the audio callback never
//! allocates. An idle bus costs one boolean check per buffer.
use std::f32::consts::{FRAC_1_SQRT_2, TAU};

/// Number of shared reverb buses: `0 = room`, `1 = hall`, `2 = cavern`.
pub(super) const BUS_COUNT: usize = 3;

/// Number of delay lines in each FDN bus.
const LINES: usize = 8;

/// Highest sample rate for which delay lines are pre-allocated (192 kHz).
pub(super) const MAX_RATE: u32 = 192_000;

/// Maximum frames processed per chunk so send buffers never grow on huge callbacks.
pub(super) const SEND_BLOCK_FRAMES: usize = 1024;

/// 1 / sqrt(8): orthogonal normalization for 8-line Hadamard and I/O scaling.
const NORM_8: f32 = FRAC_1_SQRT_2 * 0.5;

/// States below -300 dB are flushed to zero at the end of each buffer.
const SUBNORMAL_FLOOR: f32 = 1e-15;

/// Peak output below which a bus with no input counts toward draining to idle.
const IDLE_PEAK: f32 = 1e-7;

/// Fixed acoustic specification of one reverb bus.
#[derive(Clone, Copy, Debug)]
pub(super) struct BusSpec {
    /// 60 dB decay time in seconds (below the damping frequency).
    pub(super) rt60_s: f32,
    /// In-loop one-pole low-pass damping frequency in Hz (-3 dB per pass).
    pub(super) damping_hz: f32,
    /// Mutually spread delay lengths in milliseconds for the 8 FDN lines.
    pub(super) delays_ms: [f32; LINES],
}

/// The three fixed shared reverb buses.
pub(super) const SPECS: [BusSpec; BUS_COUNT] = [
    // Room: 0.6 s decay, 7000 Hz damping
    BusSpec {
        rt60_s: 0.6,
        damping_hz: 7000.0,
        delays_ms: [17.3, 21.1, 25.7, 30.7, 35.9, 41.9, 47.9, 54.1],
    },
    // Hall: 1.8 s decay, 4500 Hz damping
    BusSpec {
        rt60_s: 1.8,
        damping_hz: 4500.0,
        delays_ms: [29.3, 34.9, 41.3, 48.7, 56.3, 64.7, 73.9, 83.9],
    },
    // Cavern: 4.0 s decay, 3000 Hz damping
    BusSpec {
        rt60_s: 4.0,
        damping_hz: 3000.0,
        delays_ms: [43.1, 52.3, 61.9, 73.3, 85.7, 99.1, 113.9, 129.7],
    },
];

/// Orthogonal 8-point Walsh-Hadamard transform (`H_8 / sqrt(8)`).
#[inline]
fn hadamard8(x: &mut [f32; LINES]) {
    for i in (0..LINES).step_by(2) {
        let (a, b) = (x[i], x[i + 1]);
        x[i] = a + b;
        x[i + 1] = a - b;
    }
    for i in (0..LINES).step_by(4) {
        for j in 0..2 {
            let (a, b) = (x[i + j], x[i + j + 2]);
            x[i + j] = a + b;
            x[i + j + 2] = a - b;
        }
    }
    for j in 0..4 {
        let (a, b) = (x[j], x[j + 4]);
        x[j] = a + b;
        x[j + 4] = a - b;
    }
    for v in x.iter_mut() {
        *v *= NORM_8;
    }
}

/// Pre-allocated capacity in samples for one delay line at [`MAX_RATE`].
fn line_capacity(delay_ms: f32) -> usize {
    ((delay_ms * (MAX_RATE as f32) / 1000.0).ceil() as usize).max(1)
}

/// One shared 8-line FDN reverb bus.
pub(super) struct Reverb {
    spec: BusSpec,
    rate: u32,
    lines: [Box<[f32]>; LINES],
    lens: [usize; LINES],
    pos: [usize; LINES],
    gains: [f32; LINES],
    lp: [f32; LINES],
    damp_a: f32,
    active: bool,
    silent_frames: usize,
    max_len: usize,
}

impl Reverb {
    pub(super) fn new(spec: BusSpec) -> Self {
        let lines = std::array::from_fn(|i| vec![0.0f32; line_capacity(spec.delays_ms[i])].into());
        let mut bus = Self {
            spec,
            rate: 0,
            lines,
            lens: [1; LINES],
            pos: [0; LINES],
            gains: [0.0; LINES],
            lp: [0.0; LINES],
            damp_a: 1.0,
            active: false,
            silent_frames: 0,
            max_len: 1,
        };
        bus.configure(48_000);
        bus
    }

    /// Total heap-allocated sample slots across all 8 delay lines.
    #[cfg(test)]
    pub(super) fn allocated_samples(&self) -> usize {
        self.lines.iter().map(|l| l.len()).sum()
    }

    /// Configure delay lengths, per-line RT60 gains and loop damping for `rate`
    /// without allocating.
    fn configure(&mut self, rate: u32) {
        let rate = rate.max(1);
        if self.rate == rate {
            return;
        }
        self.rate = rate;
        let rate_f = rate as f32;
        let mut max_len = 1usize;
        for i in 0..LINES {
            let cap = self.lines[i].len();
            let len = ((self.spec.delays_ms[i] * rate_f / 1000.0).round() as usize).clamp(1, cap);
            self.lens[i] = len;
            max_len = max_len.max(len);
            let tau = (len as f32) / rate_f;
            self.gains[i] = 10.0f32.powf(-3.0 * tau / self.spec.rt60_s);
        }
        self.max_len = max_len;
        let damp_fc = self.spec.damping_hz.min(0.49 * rate_f).max(1.0);
        self.damp_a = 1.0 - (-TAU * damp_fc / rate_f).exp();
        // An active ring's samples and read cursor belong to the previous rate.
        if self.active {
            self.clear_state();
        }
    }

    fn clear_state(&mut self) {
        for line in &mut self.lines {
            line.fill(0.0);
        }
        self.pos = [0; LINES];
        self.lp = [0.0; LINES];
        self.silent_frames = 0;
        self.active = false;
    }

    #[inline]
    pub(super) fn is_active(&self) -> bool {
        self.active
    }

    /// Process `frames` mono send samples and add the stereo (or mono) reverb
    /// return into `out`.
    pub(super) fn run(
        &mut self,
        send: &[f32],
        pending: bool,
        out: &mut [f32],
        channels: usize,
        rate: u32,
    ) {
        let has_input = pending && send.iter().any(|&s| s != 0.0);
        self.configure(rate);
        if !self.active && !has_input {
            return;
        }
        if has_input {
            self.active = true;
            self.silent_frames = 0;
        }
        let frames = send.len();
        let mut peak = 0.0f32;
        for (f, &input) in send.iter().enumerate() {
            let mut tap = [0.0f32; LINES];
            for i in 0..LINES {
                let idx = self.pos[i];
                let delayed = self.lines[i][idx];
                self.lp[i] += self.damp_a * (delayed - self.lp[i]);
                tap[i] = self.lp[i] * self.gains[i];
            }
            let l =
                (tap[0] - tap[1] + tap[2] - tap[3] + tap[4] - tap[5] + tap[6] - tap[7]) * NORM_8;
            let r =
                (tap[0] + tap[1] - tap[2] - tap[3] + tap[4] + tap[5] - tap[6] - tap[7]) * NORM_8;
            let base = f * channels;
            if channels >= 2 {
                out[base] += l;
                out[base + 1] += r;
            } else {
                out[base] += (l + r) * 0.5;
            }
            peak = peak.max(l.abs()).max(r.abs());

            hadamard8(&mut tap);
            let inject = input * NORM_8;
            for i in 0..LINES {
                let idx = self.pos[i];
                self.lines[i][idx] = tap[i] + inject;
                let next = idx + 1;
                self.pos[i] = if next >= self.lens[i] { 0 } else { next };
            }
        }

        for lp in &mut self.lp {
            if lp.abs() < SUBNORMAL_FLOOR {
                *lp = 0.0;
            }
        }

        if !has_input {
            if peak < IDLE_PEAK {
                self.silent_frames = self.silent_frames.saturating_add(frames);
                if self.silent_frames >= self.max_len {
                    self.clear_state();
                }
            } else {
                self.silent_frames = 0;
            }
        }
    }
}

/// The three shared reverb buses and their fixed-size mono send buffers.
pub(super) struct Reverbs {
    pub(super) buses: [Reverb; BUS_COUNT],
    pub(super) sends: [Box<[f32]>; BUS_COUNT],
    pending: [bool; BUS_COUNT],
}

impl Default for Reverbs {
    fn default() -> Self {
        Self {
            buses: [
                Reverb::new(SPECS[0]),
                Reverb::new(SPECS[1]),
                Reverb::new(SPECS[2]),
            ],
            sends: std::array::from_fn(|_| vec![0.0f32; SEND_BLOCK_FRAMES].into()),
            pending: [false; BUS_COUNT],
        }
    }
}

/// Allocate the delay lines on the control thread, only for players using sends.
#[derive(Default)]
pub(super) struct Owners(pub(super) crate::fast_hash::FxHashMap<u8, Reverbs>);

impl super::Mixer {
    pub(super) fn discard_tails(&mut self, owner: u8) {
        self.reverbs.0.remove(&owner);
        // Preserve the short dry release that prevents a click at the cut.
        for r in &mut self.released {
            if r.owner == owner
                && let Some((target, fx)) = &mut r.fx
            {
                fx.discard_sends(target);
            }
        }
    }
}

impl Owners {
    pub(super) fn prepare(&mut self, owner: u8, effects: mod_api::SoundEffects) {
        if effects.room > 0.0 || effects.hall > 0.0 || effects.cavern > 0.0 {
            self.0.entry(owner).or_default();
        }
    }

    pub(super) fn any_active(&self) -> bool {
        self.0
            .values()
            .any(|r| r.buses.iter().any(Reverb::is_active))
    }

    pub(super) fn slices(
        &mut self,
        owner: u8,
        fx: &super::fx::FxBuffer,
        frames: usize,
    ) -> [&mut [f32]; BUS_COUNT] {
        if !fx.any_reverb() {
            return [&mut [], &mut [], &mut []];
        }
        let r = self
            .0
            .get_mut(&owner)
            .expect("sends prepared before playback");
        for (i, pending) in r.pending.iter_mut().enumerate() {
            if !*pending && fx.reverb_bus_used(i) {
                r.sends[i][..frames].fill(0.0);
                *pending = true;
            }
        }
        let [a, b, c] = &mut r.sends;
        [&mut a[..frames], &mut b[..frames], &mut c[..frames]]
    }

    pub(super) fn run(&mut self, frames: usize, out: &mut [f32], channels: usize, rate: u32) {
        for r in self.0.values_mut() {
            for (i, bus) in r.buses.iter_mut().enumerate() {
                let pending = std::mem::take(&mut r.pending[i]);
                if !pending && !bus.is_active() {
                    continue;
                }
                let send = &mut r.sends[i][..frames];
                if !pending {
                    send.fill(0.0);
                }
                bus.run(send, pending, out, channels, rate);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changing_rate_drops_old_delay_samples_but_reopening_at_the_same_rate_does_not() {
        let mut bus = Reverb::new(SPECS[0]);
        let mut out = [0.0; 1024];
        bus.run(&[1.0; 1024], true, &mut out, 1, 96_000);
        bus.run(&[0.0; 1024], false, &mut out, 1, 96_000);
        assert!(out.iter().any(|s| s.abs() > 0.01));
        for rate in [48_000, 96_000] {
            out.fill(0.0);
            bus.run(&[0.0; 1024], true, &mut out, 1, rate);
            assert!(out.iter().all(|&s| s == 0.0));
            assert!(!bus.is_active());
        }
    }

    #[test]
    fn reverb_memory_is_fixed_and_never_reallocates_at_any_rate() {
        let mut reverbs = Reverbs::default();
        let initial: [usize; BUS_COUNT] =
            std::array::from_fn(|i| reverbs.buses[i].allocated_samples());
        let expected: [usize; BUS_COUNT] =
            std::array::from_fn(|i| SPECS[i].delays_ms.iter().map(|&ms| line_capacity(ms)).sum());
        assert_eq!(initial, expected);

        for rate in [8_000, 22_050, 44_100, 48_000, 96_000, 192_000, 384_000] {
            let mut out = vec![0.0f32; 256 * 2];
            let send = vec![0.0f32; 256];
            for (i, bus) in reverbs.buses.iter_mut().enumerate() {
                bus.run(&send, true, &mut out, 2, rate);
                assert_eq!(bus.allocated_samples(), expected[i]);
            }
        }
    }

    #[test]
    fn reverb_decay_matches_documented_rt60_and_damping() {
        let rate = 48_000u32;
        for (idx, spec) in SPECS.iter().enumerate() {
            // Excite with a short low-frequency burst (well below damping_hz) and measure
            // energy decay over half of RT60 (expect ~30 dB drop, i.e., ~0.001 in energy).
            let mut bus = Reverb::new(*spec);
            let block = 1024usize;
            let mut send = vec![0.0f32; block];
            for (i, s) in send.iter_mut().enumerate().take(256) {
                *s = (TAU * 150.0 * (i as f32) / (rate as f32)).sin();
            }
            let mut out = vec![0.0f32; block * 2];
            bus.run(&send, true, &mut out, 2, rate);

            let silence = vec![0.0f32; block];
            let total_frames = ((spec.rt60_s * 0.75) * (rate as f32)) as usize;
            let mut recorded = Vec::with_capacity(total_frames);
            while recorded.len() < total_frames {
                out.fill(0.0);
                bus.run(&silence, false, &mut out, 2, rate);
                for frame in out.as_chunks::<2>().0 {
                    recorded.push(frame[0]);
                }
            }

            // Compare RMS in a window at t1 = 0.15 * rt60 vs t2 = 0.65 * rt60 (dt = 0.5 * rt60 => -30 dB)
            let win = (0.05 * rate as f32) as usize;
            let t1 = ((0.15 * spec.rt60_s) * rate as f32) as usize;
            let t2 = ((0.65 * spec.rt60_s) * rate as f32) as usize;
            let rms = |slice: &[f32]| -> f32 {
                (slice.iter().map(|s| s * s).sum::<f32>() / slice.len() as f32).sqrt()
            };
            let r1 = rms(&recorded[t1..t1 + win]);
            let r2 = rms(&recorded[t2..t2 + win]);
            let db_drop = 20.0 * (r1 / r2.max(1e-12)).log10();
            assert!(
                (db_drop - 30.0).abs() < 4.5,
                "bus {idx} (rt60={}s): expected ~30 dB drop over 0.5*rt60, got {db_drop:.2} dB",
                spec.rt60_s
            );
        }

        // Verify damping: high-frequency burst decays faster than low-frequency burst in the same bus
        let spec = SPECS[2]; // cavern: 3000 Hz damping
        let measure_tail = |freq_hz: f32| -> f32 {
            let mut bus = Reverb::new(spec);
            let block = 1024usize;
            let mut send = vec![0.0f32; block];
            for (i, s) in send.iter_mut().enumerate().take(256) {
                *s = (TAU * freq_hz * (i as f32) / (rate as f32)).sin();
            }
            let mut out = vec![0.0f32; block * 2];
            bus.run(&send, true, &mut out, 2, rate);
            let silence = vec![0.0f32; block];
            for _ in 0..40 {
                out.fill(0.0);
                bus.run(&silence, false, &mut out, 2, rate);
            }
            (out.iter().map(|s| s * s).sum::<f32>() / out.len() as f32).sqrt()
        };
        let low_tail = measure_tail(200.0);
        let high_tail = measure_tail(10_000.0);
        assert!(
            high_tail < low_tail * 0.2,
            "high frequencies should damp much faster than low frequencies (low={low_tail}, high={high_tail})"
        );
    }

    #[test]
    fn the_loop_low_pass_rings_down_to_zero_not_to_subnormals() {
        let mut bus = Reverb::new(SPECS[0]); // room: 0.6 s
        let rate = 48_000u32;
        let block = 1024usize;
        let mut send = vec![0.0f32; block];
        send[0] = 1.0;
        let mut out = vec![0.0f32; block * 2];
        bus.run(&send, true, &mut out, 2, rate);
        assert!(bus.is_active());

        let silence = vec![0.0f32; block];
        for _ in 0..200 {
            out.fill(0.0);
            bus.run(&silence, false, &mut out, 2, rate);
        }
        assert!(!bus.is_active(), "room reverb should drain to idle");
        assert!(bus.lp.iter().all(|&v| v == 0.0));
    }
}
