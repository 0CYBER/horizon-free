//! Low Latency: the wait for the GPU and the display moved ahead of the input a frame reads.
//!
//! A frame applies the mouse, then the renderer waits for the frames before it: what it shows
//! is older by that wait. [`Pacer`] watches how long frames wait and has the next one start
//! that much later, before its input is read, so that it is ready just as the GPU gets to it.
//! A small wait is left on purpose: with none the GPU would run dry, which costs frame rate.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// The wait left in the slowest of the usual frames.
const MARGIN: f32 = 0.000_3;
/// A wait this short is only the cost of asking: the GPU was done already.
const NO_WAIT: f32 = 0.000_05;
/// [`MARGIN`] and [`NO_WAIT`] for the submit thread ([`Pacer::for_thread`]): its frames take a
/// fraction of a millisecond, and a late one costs only the time it is late by.
const THREAD_MARGIN: f32 = 0.000_04;
const THREAD_NO_WAIT: f32 = 0.000_01;
/// The longest a frame is held back.
const MAX_DELAY: f32 = 0.05;
/// How fast the delay and the average room follow. A frame starts as unevenly as the delay
/// changes, and one that only came close to being late gives no reason to change it at once.
const FOLLOW: f32 = 0.1;
/// What is kept of the reserve for slow frames from one frame to the next.
const KEEP: f32 = 0.995;

/// What is on; `HORIZON_LOW_LATENCY` picks one for A/B runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// `0`: neither.
    Off,
    /// `wait`: frames are held back, and two may still be queued on the GPU.
    Wait,
    /// `1`: frames are held back and one is queued at most.
    On,
}

/// What the Low Latency setting (`on`) asks for, unless `HORIZON_LOW_LATENCY` says. Read once.
pub fn mode(on: bool) -> Mode {
    static FORCED: OnceLock<Option<Mode>> = OnceLock::new();
    let forced = FORCED.get_or_init(|| match std::env::var("HORIZON_LOW_LATENCY").as_deref() {
        Ok("0") => Some(Mode::Off),
        Ok("wait") => Some(Mode::Wait),
        Ok("1") => Some(Mode::On),
        _ => None,
    });
    forced.unwrap_or(if on { Mode::On } else { Mode::Off })
}

/// How late a sleep may wake: Windows' high-resolution timer keeps to steps of half a
/// millisecond, which made frames start unevenly.
#[cfg(not(target_os = "linux"))]
const SLEEP_LATE: Duration = Duration::from_micros(600);
/// Linux wakes within microseconds, after its 50 µs timer slack at the most.
#[cfg(target_os = "linux")]
const SLEEP_LATE: Duration = Duration::from_micros(100);

/// Waits `time`: asleep, then awake for the end a sleep would miss.
pub fn hold(time: Duration) {
    let started = Instant::now();
    horizon_threads::sleep_high_res(time.saturating_sub(SLEEP_LATE));
    while started.elapsed() < time {
        std::hint::spin_loop();
    }
}

/// Measures how old a frame's input is once the GPU has drawn it (`HORIZON_LATENCY=1`): the
/// `input_age` of `horizon-ctl stats`. The display's own delay comes on top.
pub struct Probe {
    ages: Arc<Mutex<Vec<f32>>>,
    stop: Arc<AtomicBool>,
    poller: Option<JoinHandle<()>>,
}

impl Drop for Probe {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(poller) = self.poller.take() {
            let _ = poller.join();
        }
    }
}

impl Probe {
    pub fn from_env(device: &wgpu::Device) -> Option<Self> {
        if std::env::var("HORIZON_LATENCY").as_deref() != Ok("1") {
            return None;
        }
        let device = device.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        // wgpu runs callbacks only when polled: often enough to time them.
        let poller = std::thread::Builder::new()
            .name("latency probe".into())
            .spawn(move || {
                while !stopped.load(Ordering::Relaxed) && device.poll(wgpu::PollType::Poll).is_ok()
                {
                    horizon_threads::sleep_high_res(Duration::from_micros(200));
                }
            })
            .ok()?;
        Some(Self {
            ages: Arc::default(),
            stop,
            poller: Some(poller),
        })
    }

    /// Times the frame in `encoder`, whose input was read at `input`.
    pub fn frame(&self, encoder: &wgpu::CommandEncoder, input: Instant) {
        let ages = self.ages.clone();
        encoder.on_submitted_work_done(move || {
            let age = input.elapsed().as_secs_f32() * 1000.0;
            ages.lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(age);
        });
    }

    /// The ages in milliseconds measured since the last call.
    pub fn take(&self) -> impl Iterator<Item = f32> + use<> {
        let mut ages = self.ages.lock().unwrap_or_else(PoisonError::into_inner);
        std::mem::take(&mut *ages).into_iter()
    }
}

/// How long to hold back the next frame, from the room the ones before it had: how long each
/// would have waited had it not been held back. Unlike the wait left, that does not depend on
/// the delay, so the delay does not chase its own changes.
#[derive(Clone, Copy, Debug)]
pub struct Pacer {
    margin: f32,
    no_wait: f32,
    delay: f32,
    /// The average room; `None` before the first frame.
    room: Option<f32>,
    /// How far below the average the least room lately was: a frame that takes that much
    /// longer to build still comes in time.
    reserve: f32,
}

impl Default for Pacer {
    fn default() -> Self {
        Self {
            margin: MARGIN,
            no_wait: NO_WAIT,
            delay: 0.0,
            room: None,
            reserve: 0.0,
        }
    }
}

impl Pacer {
    /// Paces the waits for the submit thread to be done with the frame before.
    pub fn for_thread() -> Self {
        Self {
            margin: THREAD_MARGIN,
            no_wait: THREAD_NO_WAIT,
            ..Self::default()
        }
    }

    /// How long the next frame is held back.
    pub fn delay(&self) -> Duration {
        Duration::from_secs_f32(self.delay)
    }

    /// Takes in a drawn frame that was blocked for `waited` by the GPU or the display after its
    /// input was read (only what starting later shortens, `Renderer::blocked`), and returns how
    /// long to wait before the next frame's input is read.
    pub fn frame(&mut self, waited: Duration) -> Duration {
        let waited = waited.as_secs_f32().min(MAX_DELAY);
        let room = waited + self.delay;
        let average = self.room.get_or_insert(room);
        self.reserve *= KEEP;
        if waited < self.no_wait {
            // Late by an unknown amount: it had less room than the delay. The delay goes down
            // fast, in case the GPU has less to do now.
            self.reserve = self.reserve.max(*average - self.delay);
            self.delay /= 2.0;
        } else {
            self.reserve = self.reserve.max(*average - room);
            *average += FOLLOW * (room - *average);
            let wanted = (*average - self.reserve - self.margin).clamp(0.0, MAX_DELAY);
            self.delay += FOLLOW * (wanted - self.delay);
        }
        self.delay()
    }

    /// Forgets the waits: the frames after a pause, a refused frame or a changed setting have
    /// nothing to do with the ones before.
    pub fn reset(&mut self) {
        *self = Self {
            margin: self.margin,
            no_wait: self.no_wait,
            ..Self::default()
        };
    }
}

/// Whether a frame handed to the submit thread is waited for before the next one reads its
/// input. While the GPU is the limit the thread saves nothing, and going on without that wait
/// keeps one more frame queued: its input is older by a whole GPU frame.
#[derive(Clone, Copy, Debug, Default)]
pub struct EarlyWait {
    on: bool,
    /// Frames in a row that spoke against `on`.
    against: u8,
}

impl EarlyWait {
    /// Frames in a row it takes to change: one slow frame says nothing about the limit.
    const FRAMES: u8 = 8;

    pub fn on(&self) -> bool {
        self.on
    }

    /// Takes in a frame that had `room` (its wait for the GPU and how long it was held back),
    /// and the time the submit thread took for one, `submit`. Returns whether it changed.
    ///
    /// The early wait puts `submit` back into each frame, so it starts only where the room
    /// covers that, and ends where the GPU no longer makes a frame wait.
    pub fn frame(&mut self, room: Duration, submit: Duration) -> bool {
        let needed = if self.on { Duration::ZERO } else { submit };
        let gpu_limits = room > needed + Duration::from_secs_f32(NO_WAIT);
        if gpu_limits == self.on {
            self.against = 0;
            return false;
        }
        self.against += 1;
        if self.against < Self::FRAMES {
            return false;
        }
        *self = Self {
            on: gpu_limits,
            against: 0,
        };
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_are_waited_for_early_only_while_the_gpu_is_the_limit() {
        let us = Duration::from_micros;
        let submit = us(200);
        let mut early = EarlyWait::default();
        let mut feed = |room, frames| {
            for _ in 0..frames {
                early.frame(us(room), submit);
            }
            early.on()
        };
        // Less room than the submission takes: waiting for it would cost frame rate.
        assert!(!feed(150, 100));
        // One slow GPU frame changes nothing, a GPU-bound view does.
        assert!(!feed(2000, 1));
        assert!(!feed(0, 1));
        assert!(feed(1200, 20));
        // The submission is part of the frame now, so there is less room; it stays.
        assert!(feed(150, 100));
        assert!(feed(0, 1));
        assert!(feed(150, 1));
        assert!(!feed(0, 20));
    }

    /// A GPU that takes `gpu` seconds a frame and a CPU that takes `cpu`, with one frame
    /// queued at most. Returns the mean frame time and the mean age of the input when its
    /// frame is done, over the last half of `frames`.
    fn run(
        paced: bool,
        frames: usize,
        cpu: impl Fn(usize) -> f32,
        gpu: impl Fn(usize) -> f32,
    ) -> (f32, f32) {
        let mut pacer = Pacer::default();
        let (mut now, mut done, mut delay) = (0.0_f32, 0.0_f32, 0.0_f32);
        let (mut started, mut age) = (0.0, 0.0);
        for i in 0..frames {
            if i == frames / 2 {
                started = done;
            }
            now += delay;
            let input = now;
            now += cpu(i);
            let waited = (done - now).max(0.0);
            now += waited;
            done = now + gpu(i);
            if i >= frames / 2 {
                age += done - input;
            }
            if paced {
                delay = pacer.frame(Duration::from_secs_f32(waited)).as_secs_f32();
            }
        }
        let counted = (frames - frames / 2) as f32;
        ((done - started) / counted, age / counted)
    }

    #[test]
    fn a_gpu_bound_game_reads_input_later_at_the_same_frame_rate() {
        let (plain_time, plain_age) = run(false, 2000, |_| 0.002, |_| 0.010);
        let (time, age) = run(true, 2000, |_| 0.002, |_| 0.010);
        assert!(time < plain_time * 1.01, "{time} against {plain_time}");
        // 2 ms of CPU and 10 ms of GPU work are the least there is; unpaced it is 20 ms.
        assert!(plain_age > 0.0195, "{plain_age}");
        assert!(age < 0.0135, "{age}");
    }

    #[test]
    fn short_waits_for_the_submit_thread_move_ahead_of_the_input() {
        // 0.17 ms of room a frame, give or take 0.01 ms: too short for the GPU's pacer.
        let left = |mut pacer: Pacer| {
            let (mut delay, mut waits) = (0.0_f32, 0.0_f32);
            for i in 0..2000 {
                let room = if i % 2 == 0 { 0.000_16 } else { 0.000_18 };
                let waited = room - delay;
                assert!(waited > 0.0, "frame {i} is late");
                delay = pacer.frame(Duration::from_secs_f32(waited)).as_secs_f32();
                if i >= 1000 {
                    waits += waited / 1000.0;
                }
            }
            waits
        };
        assert!(left(Pacer::default()) > 0.000_16);
        assert!(left(Pacer::for_thread()) < 0.000_07);
    }

    #[test]
    fn a_cpu_bound_game_is_never_held_back() {
        let plain = run(false, 2000, |_| 0.008, |_| 0.003);
        assert_eq!(run(true, 2000, |_| 0.008, |_| 0.003), plain);
    }

    #[test]
    fn a_delay_ends_soon_after_the_gpu_catches_up() {
        // Looking away from a heavy view: counted from the frame the load changes.
        let cpu = |i: usize| if i < 100 { 0.002 } else { 0.008 };
        let gpu = |i: usize| if i < 100 { 0.030 } else { 0.003 };
        let (plain, _) = run(false, 200, cpu, gpu);
        let (paced, _) = run(true, 200, cpu, gpu);
        let lost = (paced - plain) * 100.0;
        assert!(lost < 0.08, "{lost} s lost over the change");
    }

    #[test]
    fn slow_frames_that_still_come_in_time_leave_the_delay_steady() {
        // 8 ms of room, and now and then a frame that takes 0.6 ms longer to build.
        let mut pacer = Pacer::default();
        let mut delay = 0.0_f32;
        let mut largest_step = 0.0_f32;
        for i in 0..2000 {
            let room = if i % 40 == 0 { 0.0074 } else { 0.008 };
            let next = pacer
                .frame(Duration::from_secs_f32((room - delay).max(0.0)))
                .as_secs_f32();
            if i >= 1000 {
                largest_step = largest_step.max((next - delay).abs());
            }
            delay = next;
        }
        assert!(largest_step < 0.000_05, "{largest_step}");
        assert!(delay > 0.0065, "{delay}");
    }

    #[test]
    fn slow_frames_in_pairs_keep_the_rate() {
        // Two late frames in a row, again and again: slower than the GPU, so the room is gone.
        let cpu = |i: usize| if i % 20 < 2 { 0.012 } else { 0.002 };
        let (plain, _) = run(false, 6000, cpu, |_| 0.010);
        let (paced, _) = run(true, 6000, cpu, |_| 0.010);
        assert!(paced < plain * 1.01, "{paced} against {plain}");
    }

    #[test]
    fn uneven_frames_keep_their_rate() {
        // Every eighth frame takes three times as long, as one with chunk uploads does.
        let cpu = |i: usize| if i % 8 == 0 { 0.006 } else { 0.002 };
        let (plain_time, plain_age) = run(false, 4000, cpu, |_| 0.010);
        let (time, age) = run(true, 4000, cpu, |_| 0.010);
        assert!(time < plain_time * 1.03, "{time} against {plain_time}");
        assert!(age < plain_age, "{age} against {plain_age}");
    }
}
