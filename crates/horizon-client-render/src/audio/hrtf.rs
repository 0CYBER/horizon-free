//! The stereo headphone path of `Library.createAttributes` (ALC_SOFT_HRTF).
//! OpenAL Soft 1.25.2, docs/hrtf.txt: one field of minimum-phase left-ear
//! responses. The right ear mirrors the azimuth. See kemar.LICENSE.
use super::{PITCH_GLIDE, Played, SETTLED, State};

const DATA: &[u8] = include_bytes!("kemar.mhr");
const RATE: u32 = 48_000;
const TAPS: usize = 64;
const MAX_TAPS: usize = 128;
const MAX_DELAY: usize = 63;
const HISTORY: usize = MAX_TAPS + MAX_DELAY;
const ELEVATIONS: usize = 19;
const RINGS: &[u8] = DATA.split_at(18).1.split_at(ELEVATIONS).0;

struct Response {
    delay: f32,
    taps: [f32; MAX_TAPS],
}

pub(super) struct Bank {
    rate: u32,
    len: usize,
    starts: [usize; ELEVATIONS],
    responses: Vec<Response>,
}

/// Rate changes are infrequent. Keep the four most recently selected rates
/// (including the current one), never decode or resample in the callback.
#[derive(Default)]
pub(super) struct Banks {
    pub enabled: bool,
    cache: Vec<Bank>,
    active: bool,
}

impl Banks {
    pub fn select(&mut self, channels: usize, rate: u32) -> bool {
        let active = self.enabled && channels == 2;
        if self.active == active && (!active || self.cache[0].rate == rate) {
            return false;
        }
        self.active = active;
        if active {
            if let Some(i) = self.cache.iter().position(|bank| bank.rate == rate) {
                self.cache[..=i].rotate_right(1);
            } else {
                self.cache.truncate(3);
                self.cache.insert(0, Bank::new(rate));
            }
        }
        true
    }

    pub fn current(&self) -> Option<&Bank> {
        self.active.then(|| &self.cache[0])
    }
}

impl Bank {
    fn new(rate: u32) -> Self {
        assert_eq!(&DATA[..8], b"MinPHR03");
        assert_eq!(&DATA[8..12], &RATE.to_le_bytes());
        assert_eq!(&DATA[12..15], &[0, TAPS as u8, 1]);
        assert_eq!(DATA[17] as usize, ELEVATIONS);
        let mut count = 0;
        let starts = std::array::from_fn(|i| {
            let start = count;
            count += RINGS[i] as usize;
            start
        });
        let (pcm, delays) = DATA[18 + ELEVATIONS..].split_at(count * TAPS * 3);
        assert_eq!(delays.len(), count);
        let scale = rate as f32 / RATE as f32;
        let len = ((TAPS as f32 * scale).round() as usize).clamp(1, MAX_TAPS);
        // MinPHR03 stores quarter-sample delays. OpenAL scales them together
        // at high output rates so the longest still fits its delay line.
        let longest = (f32::from(*delays.iter().max().unwrap()) * scale).round();
        let compress = (4.0 * MAX_DELAY as f32 / longest).min(1.0);
        let weights = if rate == RATE {
            Vec::new()
        } else {
            resampler(rate, len)
        };
        let responses = pcm
            .as_chunks::<{ 3 * TAPS }>()
            .0
            .iter()
            .zip(delays)
            .map(|(bytes, &delay)| {
                let mut taps = [0.0; MAX_TAPS];
                for (tap, b) in taps.iter_mut().zip(bytes.as_chunks::<3>().0) {
                    *tap = i32::from_le_bytes([0, b[0], b[1], b[2]]) as f32 / 2_147_483_648.0;
                }
                if !weights.is_empty() {
                    let input: [f64; TAPS] = std::array::from_fn(|i| f64::from(taps[i]));
                    for (tap, row) in taps.iter_mut().zip(&weights) {
                        *tap = row.iter().zip(&input).map(|(a, b)| a * b).sum::<f64>() as f32;
                    }
                }
                let delay = ((f32::from(delay) * scale).round() * compress).round() * 0.25;
                Response { delay, taps }
            })
            .collect();
        Self {
            rate,
            len,
            starts,
            responses,
        }
    }

    /// Interpolate on the two bounding elevation rings, each with its own
    /// azimuth spacing. Blend delays separately to avoid smearing the onset.
    fn filter(&self, [right, up, forward]: [f32; 3]) -> Filter {
        use std::f32::consts::{PI, TAU};
        // Original:
        //   let elevation = up.atan2(right.hypot(forward)) / PI + 0.5;
        //   let azimuth = right.atan2(forward) / TAU;
        // Direction is unit-scale, so `(right * right + forward * forward).sqrt()`
        // avoids `hypotf`'s overflow-scaling slow path, and Padé [5/4] `atan2_f32`
        // stays within 6e-8 rad of `f32::atan2`.
        let horiz = (right * right + forward * forward).sqrt();
        let elevation = crate::fast_math::atan2_f32(up, horiz) / PI + 0.5;
        let row = elevation * (ELEVATIONS - 1) as f32;
        let lo = (row as usize).min(ELEVATIONS - 2);
        let azimuth = crate::fast_math::atan2_f32(right, forward) / TAU;
        let mut filter = Filter::default();
        for (ear, angle) in filter.ears.iter_mut().zip([azimuth, -azimuth]) {
            let mut delay = 0.0;
            for (r, weight) in [(lo, 1.0 - (row - lo as f32)), (lo + 1, row - lo as f32)] {
                let n = usize::from(RINGS[r]);
                let col = angle.rem_euclid(1.0) * n as f32;
                let first = col as usize;
                for (c, fraction) in [(first, 1.0 - col.fract()), (first + 1, col.fract())] {
                    let w = weight * fraction;
                    if w != 0.0 {
                        let ir = &self.responses[self.starts[r] + c % n];
                        delay += w * ir.delay;
                        for (dst, src) in ear.taps[..self.len].iter_mut().zip(&ir.taps) {
                            *dst += w * src;
                        }
                    }
                }
            }
            ear.delay = delay.round_ties_even() as usize;
        }
        filter
    }
}

/// OpenAL Soft's 180 dB Kaiser-windowed sinc. Impulses are only 64 samples,
/// so form the small matrix once per rate, rather than a full polyphase bank.
fn resampler(rate: u32, len: usize) -> Vec<[f64; TAPS]> {
    use std::f64::consts::{PI, TAU};
    fn i0(x: f64) -> f64 {
        let (mut sum, mut term) = (1.0, 1.0);
        let mut k = 1.0;
        while term >= sum * 1e-14 {
            term *= (x / (2.0 * k)).powi(2);
            sum += term;
            k += 1.0;
        }
        sum
    }
    let (mut a, mut b) = (RATE, rate);
    while b != 0 {
        (a, b) = (b, a % b);
    }
    let p = f64::from(rate / a);
    let q = f64::from(RATE / a);
    let cutoff = 0.94 / p.max(q);
    let half = ((180.0 - 7.95) * p.max(q) / (2.0 * 2.285 * TAU * 0.03)).ceil();
    let beta = 0.1102 * (180.0 - 8.7);
    let norm = cutoff * p / i0(beta);
    (0..len)
        .map(|i| {
            std::array::from_fn(|j| {
                let x = i as f64 * q - j as f64 * p;
                let z = PI * cutoff * x;
                let sinc = if x == 0.0 { 1.0 } else { z.sin() / z };
                norm * sinc * i0(beta * (1.0 - (x / half).powi(2)).sqrt())
            })
        })
        .collect()
}

struct Ear {
    taps: [f32; MAX_TAPS],
    delay: usize,
}

impl Default for Ear {
    fn default() -> Self {
        Self {
            taps: [0.0; MAX_TAPS],
            delay: 0,
        }
    }
}

#[derive(Default)]
struct Filter {
    ears: [Ear; 2],
}

/// Transposed FIR: the history contains the contributions already in flight
/// to each ear. A source turn never moves a previously emitted sample.
pub(super) struct Voice {
    direction: Option<[f32; 3]>,
    current: Filter,
    previous: Filter,
    fade: usize,
    fade_len: usize,
    pending: [[f32; HISTORY]; 2],
    cursor: usize,
    tail: usize,
}

impl Voice {
    pub fn new() -> Box<Self> {
        Box::new(Self {
            direction: None,
            current: Filter::default(),
            previous: Filter::default(),
            fade: 0,
            fade_len: 0,
            pending: [[0.0; HISTORY]; 2],
            cursor: 0,
            tail: 0,
        })
    }

    pub fn aim(&mut self, bank: &Bank, direction: [f32; 3], frames: usize) {
        if self.direction == Some(direction) {
            return;
        }
        if self.direction.is_some() {
            self.fade_len = frames.min(128);
            self.fade = self.fade_len;
            std::mem::swap(&mut self.current, &mut self.previous);
        }
        self.direction = Some(direction);
        self.current = bank.filter(direction);
    }

    pub fn clear(&mut self) {
        if self.ringing() {
            self.pending = [[0.0; HISTORY]; 2];
            self.tail = 0;
        }
        self.direction = None;
        self.fade = 0;
    }

    pub fn ringing(&self) -> bool {
        self.tail != 0
    }

    pub fn add(&mut self, bank: &Bank, sample: f32, frame: &mut [f32]) {
        let mut apply = |filter: &Filter, value: f32| {
            if value == 0.0 {
                return;
            }
            for (pending, ear) in self.pending.iter_mut().zip(&filter.ears) {
                let start = (self.cursor + ear.delay) % HISTORY;
                let (head, end) = pending.split_at_mut(start);
                let (first, rest) = ear.taps[..bank.len].split_at(bank.len.min(end.len()));
                for (out, tap) in end.iter_mut().zip(first) {
                    *out += value * tap;
                }
                for (out, tap) in head.iter_mut().zip(rest) {
                    *out += value * tap;
                }
                self.tail = self.tail.max(ear.delay + bank.len);
            }
        };
        if self.fade != 0 {
            let old = sample * self.fade as f32 / self.fade_len as f32;
            apply(&self.previous, old);
            apply(&self.current, sample - old);
            self.fade -= 1;
        } else {
            apply(&self.current, sample);
        }
        for (out, pending) in frame.iter_mut().zip(&mut self.pending) {
            *out += std::mem::take(&mut pending[self.cursor]);
        }
        self.cursor = (self.cursor + 1) % HISTORY;
        self.tail = self.tail.saturating_sub(1);
    }

    pub fn mix(
        &mut self,
        bank: &Bank,
        position: &mut f64,
        state: &mut State,
        looping: bool,
        samples: &[f32],
        out: &mut [f32],
        from: Played,
        to: Played,
        glide: f32,
    ) -> Played {
        let mut gain = from.gains[2];
        let mut step = from.step;
        let [kg, kp] = [glide, PITCH_GLIDE].map(|s| 1.0 - (-1.0 / (s * bank.rate as f32)).exp());
        for frame in out.as_chunks_mut::<2>().0 {
            if *position as usize >= samples.len() {
                if looping && samples.len() > 1 {
                    *position = 0.0;
                } else if self.ringing() {
                    self.add(bank, 0.0, frame);
                    continue;
                } else {
                    *state = State::Stopped;
                    break;
                }
            }
            gain += (to.gains[2] - gain) * kg;
            step += (to.step - step) * f64::from(kp);
            let i = *position as usize;
            let next = samples.get(i + 1).copied().unwrap_or(samples[i]);
            let sample = samples[i] + (next - samples[i]) * (*position - i as f64) as f32;
            self.add(bank, sample * gain, frame);
            *position += step;
        }
        if (gain - to.gains[2]).abs() < SETTLED && (step - to.step).abs() < 1e-6 {
            to
        } else {
            Played {
                gains: [gain; 3],
                step,
            }
        }
    }
}
