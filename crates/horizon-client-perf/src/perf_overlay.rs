//! The performance overlay (Horizon's Overlay setting): frames per second,
//! frame, CPU, GPU and wait times, and a graph of recent frame times.
use horizon_client_render::{
    gfx::NotDrawn,
    graphics::Overlay,
    hud::{HudAtlas, HudBatch, HudGlyphScratch, rgba},
};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::fmt::Write as _;
use std::time::{Duration, Instant};

const HISTORY: usize = 160;
const DIGITS: [&str; 10] = ["0", "1", "2", "3", "4", "5", "6", "7", "8", "9"];

thread_local! {
    static OVERLAY_GLYPH_SCRATCH: RefCell<HudGlyphScratch> = RefCell::new(HudGlyphScratch::new());
}

struct StackStr<const N: usize> {
    buf: [u8; N],
    len: usize,
}
impl<const N: usize> StackStr<N> {
    #[inline]
    fn new() -> Self {
        Self {
            buf: [0; N],
            len: 0,
        }
    }
    #[inline]
    fn as_str(&self) -> &str {
        std::str::from_utf8(&self.buf[..self.len]).unwrap_or("")
    }
}
impl<const N: usize> std::fmt::Write for StackStr<N> {
    #[inline]
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        let bytes = s.as_bytes();
        let rem = N.saturating_sub(self.len);
        let take = bytes.len().min(rem);
        self.buf[self.len..self.len + take].copy_from_slice(&bytes[..take]);
        self.len += take;
        Ok(())
    }
}

/// When the last frame reached the screen, for timing the counters that describe
/// presented frames. A redraw pass that draws nothing (the swapchain gave it no
/// image) must not advance this clock, so short refusals fold into the next
/// presented frame's interval instead of timing that frame from the last empty
/// pass. A `Suspended`/`Occluded` refusal (a minimized or covered window, for
/// arbitrarily long) instead makes the first restored frame report `None`: the
/// clock advances past the gap without recording it as a frame time. Simulation
/// keeps its own per-pass delta; this clock is only for the frame-time/FPS
/// counters.
#[derive(Clone, Copy, Debug)]
pub struct PresentedClock {
    last_presented: Instant,
    /// A `Suspended`/`Occluded` pass was refused since the last presented frame.
    suspended: bool,
}
impl PresentedClock {
    pub fn new(start: Instant) -> Self {
        Self {
            last_presented: start,
            suspended: false,
        }
    }
    fn elapsed_at(&self, now: Instant) -> Duration {
        now.duration_since(self.last_presented)
    }
    /// A pass presented nothing: remember a `Suspended`/`Occluded` refusal (any
    /// other reason, or none where the renderer could not say, folds into the
    /// next presented frame's interval).
    pub fn on_skipped(&mut self, why: Option<NotDrawn>) {
        if matches!(why, Some(NotDrawn::Suspended | NotDrawn::Occluded)) {
            self.suspended = true;
        }
    }
    /// A pass presented a frame at `now`: advances the clock and returns the
    /// interval since the last presented frame to record for it — `None` when
    /// that interval spans a `Suspended`/`Occluded` refusal, so the gap is not
    /// recorded as a frame time. `export_step` is the synthetic frame step
    /// while exporting, reported instead of the wall interval.
    pub fn on_presented(
        &mut self,
        now: Instant,
        export_step: Option<Duration>,
    ) -> Option<Duration> {
        let elapsed = self.elapsed_at(now);
        self.last_presented = now;
        let suspended = self.suspended;
        self.suspended = false;
        match export_step {
            Some(step) => Some(step),
            None if suspended => None,
            None => Some(elapsed),
        }
    }
}

/// `Minecraft.gpuUtilization`: the share of a frame in which the GPU worked, in percent.
#[derive(Default)]
pub struct GpuUtilization {
    /// `TimerQuery.results`: the last three GPU times, in milliseconds.
    gpu_ms: [f32; 3],
    next: usize,
    percent: f64,
}
impl GpuUtilization {
    /// `TimerQuery.get` over the frame's duration. One pass: the GPU times that arrived in it,
    /// oldest first, and the time since the last presented frame, waits for the frame limit and
    /// the display included. With no GPU time, or no interval (nothing presented, or the first
    /// frame after a minimized window), the last answer stays.
    pub fn frame(&mut self, gpu_ms: &[f32], presented: Option<Duration>) {
        for &ms in gpu_ms {
            self.gpu_ms[self.next] = ms;
            self.next = (self.next + 1) % self.gpu_ms.len();
        }
        if let Some(presented) = presented
            && !gpu_ms.is_empty()
        {
            let sum: f64 = self.gpu_ms.iter().map(|&ms| f64::from(ms)).sum();
            let average = sum / self.gpu_ms.len() as f64;
            self.percent = average * 100.0 / (presented.as_secs_f64() * 1000.0);
        }
    }
    pub fn percent(&self) -> f64 {
        self.percent
    }
}

#[derive(Default)]
pub struct FrameGraph {
    /// Frame, CPU, GPU and wait milliseconds of recent frames, oldest first.
    frames: VecDeque<(f32, f32, f32, f32)>,
    /// The resolution scale Dynamic Resolution has the world at, in percent, while it is on:
    /// the numbers above were measured at a resolution that moves.
    pub dynamic_scale: Option<u32>,
}
impl FrameGraph {
    /// One presented frame's times. `wait_ms`: the render thread blocked on the GPU or the
    /// display (acquiring, presenting, the submit thread), in the frame but in neither the
    /// CPU's time nor the GPU's. GPU timestamps arrive asynchronously, a frame or more
    /// behind the frame that submits them, so a pass with no fresh sample (`gpu_ms: None`)
    /// repeats the last known GPU time instead of reporting 0; `frame_ms` is the interval
    /// since the last presented frame, so the held value is never paired with the tiny
    /// interval of an empty pass.
    pub fn record(&mut self, frame_ms: f32, cpu_ms: f32, gpu_ms: Option<f32>, wait_ms: f32) {
        let gpu = gpu_ms.unwrap_or_else(|| self.frames.back().map_or(0.0, |f| f.2));
        if self.frames.len() == HISTORY {
            self.frames.pop_front();
        }
        self.frames.push_back((frame_ms, cpu_ms, gpu, wait_ms));
    }
    pub fn draw(&self, mode: Overlay, batch: &mut HudBatch, atlas: &HudAtlas) {
        if mode == Overlay::Off || self.frames.is_empty() {
            return;
        }
        let mut sum_frame = 0.0f32;
        let mut sum_cpu = 0.0f32;
        let mut sum_gpu = 0.0f32;
        let mut sum_wait = 0.0f32;
        let mut worst = 0.0f32;
        for &(f, c, g, w) in &self.frames {
            sum_frame += f;
            sum_cpu += c;
            sum_gpu += g;
            sum_wait += w;
            worst = worst.max(f);
        }
        let inv_n = 1.0 / self.frames.len() as f32;
        let (frame, cpu, gpu, wait) = (
            sum_frame * inv_n,
            sum_cpu * inv_n,
            sum_gpu * inv_n,
            sum_wait * inv_n,
        );
        let mut line0 = StackStr::<64>::new();
        match self.dynamic_scale {
            Some(scale) => {
                let _ = write!(line0, "{:.0} fps  res {scale}%", 1000.0 / frame.max(0.001));
            }
            None => {
                let _ = write!(line0, "{:.0} fps", 1000.0 / frame.max(0.001));
            }
        }
        let mut line1 = StackStr::<64>::new();
        let _ = write!(line1, "frame {frame:.1} ms  max {worst:.1}");
        let lines = [line0.as_str(), line1.as_str()];
        // The times on a line of their own, each right-aligned in a slot as wide as the widest
        // two-digit time, so neither they nor the box move as they change.
        let mut cpu_s = StackStr::<16>::new();
        let mut gpu_s = StackStr::<16>::new();
        let mut wait_s = StackStr::<16>::new();
        let _ = write!(cpu_s, "{cpu:.1}");
        let _ = write!(gpu_s, "{gpu:.1}");
        let _ = write!(wait_s, "{wait:.1}");
        let times = [
            ("cpu ", cpu_s.as_str()),
            ("  gpu ", gpu_s.as_str()),
            ("  wait ", wait_s.as_str()),
        ];
        let digit = DIGITS
            .iter()
            .map(|d| atlas.font.width(d))
            .fold(0.0f32, f32::max);
        let min_slot = 3.0 * digit + atlas.font.width(".");
        let time_widths = times.map(|(label, value)| {
            let lw = atlas.font.width(label);
            let vw = atlas.font.width(value);
            (lw, vw, min_slot.max(vw))
        });
        let times_width =
            time_widths.iter().map(|&(lw, _, sw)| lw + sw).sum::<f32>() + atlas.font.width(" ms");
        let rows = lines.len() + 1;
        let width = 120.0f32.max(
            lines
                .iter()
                .map(|l| atlas.font.width(l))
                .fold(times_width, f32::max)
                + 6.0,
        );
        let x = batch.width - width - 2.0;
        let graph = if mode == Overlay::Graph { 42.0 } else { 0.0 };
        batch.fill(
            atlas,
            x,
            2.0,
            width,
            4.0 + rows as f32 * 10.0 + graph,
            rgba(0, 0, 0, 144),
        );
        OVERLAY_GLYPH_SCRATCH.with(|cell| {
            let mut scratch = cell.borrow_mut();
            for (i, &line) in lines.iter().enumerate() {
                let color = if i == 0 {
                    rgba(255, 255, 255, 255)
                } else {
                    rgba(200, 200, 200, 255)
                };
                batch.text_with_scratch(
                    atlas,
                    line,
                    x + 3.0,
                    4.0 + i as f32 * 10.0,
                    color,
                    true,
                    &mut scratch,
                );
            }
            let grey = rgba(200, 200, 200, 255);
            let y = 4.0 + lines.len() as f32 * 10.0;
            let mut tx = x + 3.0;
            for (&(label, value), &(lw, vw, sw)) in times.iter().zip(&time_widths) {
                batch.text_with_scratch(atlas, label, tx, y, grey, true, &mut scratch);
                tx += lw + sw;
                batch.text_with_scratch(atlas, value, tx - vw, y, grey, true, &mut scratch);
            }
            batch.text_with_scratch(atlas, " ms", tx, y, grey, true, &mut scratch);
        });
        if mode != Overlay::Graph {
            return;
        }
        // Bars of frame time on a 0..33 ms scale; lines at 60 and 30 fps.
        let (gy, gh) = (4.0 + rows as f32 * 10.0 + 2.0, 36.0);
        let scale = gh / 33.3;
        let bar = (width - 6.0) / HISTORY as f32;
        for (i, &(ms, cpu, _, _)) in self.frames.iter().enumerate() {
            let height = (ms * scale).min(gh);
            let bx = x + 3.0 + i as f32 * bar;
            let color = if ms > 33.3 {
                rgba(240, 90, 80, 255)
            } else if ms > 16.7 {
                rgba(240, 200, 90, 255)
            } else {
                rgba(110, 210, 120, 255)
            };
            batch.fill(atlas, bx, gy + gh - height, bar.max(1.0), height, color);
            let cpu_height = (cpu * scale).min(height);
            batch.fill(
                atlas,
                bx,
                gy + gh - cpu_height,
                bar.max(1.0),
                cpu_height,
                rgba(80, 140, 230, 200),
            );
        }
        for target in [16.7, 33.3] {
            let ly = gy + gh - target * scale;
            batch.fill(
                atlas,
                x + 3.0,
                ly,
                width - 6.0,
                1.0,
                rgba(255, 255, 255, 90),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(start: Instant, ms: u64) -> Instant {
        start + Duration::from_millis(ms)
    }

    #[test]
    fn short_refusals_fold_into_the_next_presented_frame() {
        let start = Instant::now();
        let mut clock = PresentedClock::new(start);
        let shown = |clock: &mut PresentedClock, ms: u64| clock.on_presented(at(start, ms), None);
        assert_eq!(shown(&mut clock, 16), Some(Duration::from_millis(16)));
        // Swapchain refusals present nothing and leave the clock where it was.
        clock.on_skipped(Some(NotDrawn::Outdated));
        clock.on_skipped(Some(NotDrawn::AcquireTimeout));
        clock.on_skipped(None);
        // The next shown frame is timed from the last shown one (32 ms to 48 ms),
        // not from a refused pass in between.
        assert_eq!(shown(&mut clock, 48), Some(Duration::from_millis(32)));
        // While exporting, the synthetic step is reported instead of the interval.
        clock.on_skipped(Some(NotDrawn::Lost));
        assert_eq!(
            clock.on_presented(at(start, 64), Some(Duration::from_millis(33))),
            Some(Duration::from_millis(33))
        );
        assert_eq!(shown(&mut clock, 80), Some(Duration::from_millis(16)));
    }

    #[test]
    fn gpu_utilization_is_the_gpus_share_of_the_whole_frame() {
        let mut gpu = GpuUtilization::default();
        let frame = |ms: u64| Some(Duration::from_millis(ms));
        // The average is over three times, the ones not measured yet as 0.
        gpu.frame(&[6.0], frame(20));
        assert_eq!(gpu.percent(), 10.0);
        // A limit of 50 frames a second.
        gpu.frame(&[6.0, 6.0], frame(20));
        assert_eq!(gpu.percent(), 30.0);
        // VSync on a slower display: the same work in a longer frame.
        gpu.frame(&[6.0], frame(40));
        assert_eq!(gpu.percent(), 15.0);
        // One slow frame counts for a third, until three newer ones replaced it.
        gpu.frame(&[18.0], frame(20));
        assert_eq!(gpu.percent(), 50.0);
        gpu.frame(&[6.0, 6.0], frame(20));
        assert_eq!(gpu.percent(), 50.0);
        gpu.frame(&[6.0], frame(20));
        assert_eq!(gpu.percent(), 30.0);
        // No GPU time arrived.
        gpu.frame(&[], frame(10));
        assert_eq!(gpu.percent(), 30.0);
        // The first frame after a minimized window has no interval, but its GPU time counts.
        gpu.frame(&[12.0], None);
        assert_eq!(gpu.percent(), 30.0);
        gpu.frame(&[6.0], frame(20));
        assert_eq!(gpu.percent(), 40.0);
    }

    #[test]
    fn a_suspended_or_occluded_gap_is_not_recorded_as_a_frame_time() {
        let start = Instant::now();
        let mut clock = PresentedClock::new(start);
        let shown = |clock: &mut PresentedClock, ms: u64| clock.on_presented(at(start, ms), None);
        assert_eq!(shown(&mut clock, 16), Some(Duration::from_millis(16)));
        // Minimized for a minute: the first restored frame records nothing …
        clock.on_skipped(Some(NotDrawn::Suspended));
        assert_eq!(shown(&mut clock, 60_016), None);
        // … the clock still advanced, so the next frame measures cleanly.
        assert_eq!(shown(&mut clock, 60_032), Some(Duration::from_millis(16)));
        // An occluded window in between behaves the same way.
        clock.on_skipped(Some(NotDrawn::Occluded));
        clock.on_skipped(Some(NotDrawn::AcquireTimeout));
        assert_eq!(shown(&mut clock, 120_032), None);
        assert_eq!(shown(&mut clock, 120_048), Some(Duration::from_millis(16)));
    }
}
