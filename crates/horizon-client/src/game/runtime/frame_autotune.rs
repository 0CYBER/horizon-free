//! What the settings' automatic modes decide from each rendered frame: GPU Culling's Auto
//! (`autotune`) and Dynamic Resolution (`dynamic_resolution`). `SlowdownWatch` only watches: it
//! logs a frame rate that fell far at unchanged settings.

use super::options::FrameLimit;
use horizon_client::autotune::GpuCullingAuto;
use horizon_client::dynamic_resolution::{DynamicResolution, Pace};
use horizon_client::gfx::Renderer;
use horizon_client::graphics::{GpuCullingMode, Graphics};
use horizon_client::perf_overlay::FrameGraph;
use horizon_client::window::FrameContext;
use std::collections::VecDeque;

/// One rendered frame of `r`, its CPU and whole time in milliseconds. `settled`: the player is
/// in a world that has loaded, the only frames either mode counts (a chunk load's slow frames
/// would read as a slow scene).
pub(super) fn observe(
    g: &Graphics,
    settled: bool,
    (culling, dynamic): (&mut GpuCullingAuto, &mut DynamicResolution),
    graph: &mut FrameGraph,
    r: &mut Renderer,
    (cpu_ms, frame_ms): (f32, f32),
) {
    // The performance overlay names the scale while it moves on its own.
    graph.dynamic_scale = g
        .dynamic_resolution
        .then(|| dynamic.scale(g.resolution_scale));
    if !settled {
        return;
    }
    let gpu_ms = r.gpu_times.last().copied();
    // GPU Culling's Auto, only where it can be switched.
    if g.gpu_culling == GpuCullingMode::Auto
        && horizon_client::graphics::gpu_culling_offer()
            .reason()
            .is_none()
        && let Some(on) = culling.observe(cpu_ms, gpu_ms, frame_ms)
    {
        log::info!(
            "Horizon: GPU Culling Auto turns it {} ({})",
            if on { "on" } else { "off" },
            culling.state()
        );
        if r.set_gpu_culling(on).is_err() {
            culling.reset();
        }
    }
    // Dynamic Resolution: gentle while a shader pack runs (its history starts over at each
    // change), quick for Horizon's own renderer.
    if g.dynamic_resolution {
        let pace = if r.shader_pack_kind().is_some() {
            Pace::Gentle
        } else {
            Pace::Quick
        };
        if let Some(scale) =
            dynamic.observe(gpu_ms, frame_ms, g.resolution_scale, g.target_fps, pace)
        {
            // Debug only: it changes as often as the scene does, which would flood the log.
            log::debug!("Horizon: Dynamic Resolution sets the world to {scale}%");
            apply_world_post(r, g, scale);
        }
    }
}

/// The world's resolution scale in percent: Dynamic Resolution's where it is on, else the
/// setting's.
pub(super) fn world_scale(g: &Graphics, dynamic: &DynamicResolution) -> u32 {
    if g.dynamic_resolution {
        dynamic.scale(g.resolution_scale)
    } else {
        g.resolution_scale
    }
}

/// The world's post-processing settings, at the resolution scale `scale` (percent).
pub(super) fn apply_world_post(r: &mut Renderer, g: &Graphics, scale: u32) {
    r.set_world_post(
        scale as f32 / 100.0,
        g.fxaa,
        g.taa,
        g.upscaling.ratio(),
        g.upscaling_sharpness as f32 / 100.0,
    );
}

/// Automatic settings need a settled scene. The slowdown watch counts frames that
/// load terrain too: in flight some terrain is always loading.
pub(super) fn frame_activity(
    context: Option<FrameContext>,
    screen: super::Screen,
    terrain_loading: impl FnOnce() -> bool,
    loading_or_overlay: bool,
) -> (bool, bool) {
    let in_game = screen == super::Screen::Playing;
    let settled = in_game && !terrain_loading();
    let active = in_game && context.is_some_and(|c| playing(c, loading_or_overlay));
    (settled, active)
}

/// Background windows, idle players and screens can all change the frame rate.
fn playing(c: FrameContext, loading_or_overlay: bool) -> bool {
    c.has_level
        && !c.has_screen
        && !loading_or_overlay
        && c.focused
        && !c.iconified
        && c.now_ms - c.latest_input_ms < 60_000
}

/// Only query the monitor when presentation can wait for it, including a FIFO fallback.
pub(super) fn synced_refresh(
    mode: wgpu::PresentMode,
    refresh: impl FnOnce() -> Option<u32>,
) -> Option<u32> {
    match mode {
        wgpu::PresentMode::Fifo | wgpu::PresentMode::FifoRelaxed | wgpu::PresentMode::AutoVsync => {
            refresh()
        }
        _ => None,
    }
}

/// The frame time one verdict covers, in milliseconds.
const WINDOW_MS: f32 = 10_000.0;
/// Verdicts kept: ten minutes.
const HISTORY: usize = 60;
/// Verdicts in a row that must be slow, so a short look at a heavy scene doesn't count.
const SLOW_WINDOWS: usize = 3;
/// Verdicts needed before those to know what is usual.
const USUAL_WINDOWS: usize = 6;
/// How many times the usual time is a slowdown.
const TIMES_SLOWER: f32 = 5.0;
/// Below this many milliseconds a frame is still playable, however fast it was before.
const SLOW_MS: f32 = 33.0;
/// How long the passes are timed before the line is written, in milliseconds.
const TIMING_MS: f32 = 5_000.0;

/// What must stay the same for two times to compare: the settings, the render distance, the
/// dimension, the image's size and the shader pack's load (`Renderer::pack_loads`).
type Setup = (Graphics, i32, &'static str, [u32; 2], u32, bool);

/// Notices, once per run, that the game got far slower than it was in the last ten minutes with
/// nothing changed, and logs what a bug report needs: such a slowdown is gone after a restart, and
/// players rarely have the F3 screen or a capture of it.
#[derive(Default)]
pub(super) struct SlowdownWatch {
    setup: Option<Setup>,
    /// Effective frame limit and synchronized display rate in millihertz.
    pacing: (i32, Option<u32>),
    /// CPU, GPU, wait and presentation interval since the last verdict.
    window: [Vec<f32>; 4],
    window_ms: f32,
    /// Each verdict's medians, oldest first.
    history: VecDeque<[f32; 4]>,
    /// The slowdown found, and for how long the passes are timed yet.
    found: Option<(Slowdown, f32)>,
    done: bool,
}

/// Usual and current medians of CPU, GPU, wait and presentation interval in milliseconds.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Slowdown {
    usual: [f32; 4],
    now: [f32; 4],
}

impl SlowdownWatch {
    /// Whether the renderer should time its passes, for the line.
    pub(super) fn times_passes(&self) -> bool {
        self.found.is_some()
    }

    /// Another world is another baseline.
    pub(super) fn leave_world(&mut self) {
        *self = Self {
            done: self.done,
            ..Self::default()
        };
    }

    /// One presented frame of `r`: its CPU and whole time in milliseconds, or `None` for one that
    /// doesn't count (a screen open, a window in the background, an idle player).
    pub(super) fn frame(
        &mut self,
        (g, render_distance, dimension, vsync): (&Graphics, i32, &'static str, bool),
        r: &Renderer,
        auto: &GpuCullingAuto,
        limit: FrameLimit,
        refresh: Option<u32>,
        times: Option<(f32, f32)>,
    ) {
        if self.done {
            return;
        }
        let Some((cpu_ms, frame_ms)) = times else {
            self.interrupt();
            return;
        };
        let size = [r.config.width, r.config.height];
        let pack = r.pack_loads();
        let same = self.setup.as_ref().is_some_and(|s| {
            s.0 == *g
                && (s.1, s.2, s.3, s.4, s.5) == (render_distance, dimension, size, pack, vsync)
        });
        if !same {
            *self = Self {
                setup: Some((g.clone(), render_distance, dimension, size, pack, vsync)),
                ..Self::default()
            };
        }
        self.set_pacing(limit.value, refresh);
        let wait_ms = r.last_wait.as_secs_f32() * 1000.0;
        let times = [Some(cpu_ms), r.gpu_times.last().copied(), Some(wait_ms)];
        if let Some(slowdown) = self.observe(times, frame_ms) {
            log::warn!(
                "Horizon: {}",
                slowdown_line(slowdown, r, limit, g.gpu_culling, auto)
            );
        }
    }

    /// A mod's zero cap skips presentation, so the watch never sees it in `frame`.
    pub(super) fn mod_skipped(&mut self) {
        self.set_pacing(0, None);
    }

    /// A cap can change without a graphics setting changing (a mod or another monitor).
    /// Keep the sample buffers, but never compare across different pacing.
    fn set_pacing(&mut self, limit: i32, refresh: Option<u32>) {
        if self.pacing != (limit, refresh) {
            self.pacing = (limit, refresh);
            self.window.iter_mut().for_each(Vec::clear);
            self.window_ms = 0.0;
            self.history.clear();
            self.found = None;
        }
    }

    /// The game is not being played now: passes being timed for the line stop costing time. The
    /// next verdict starts them again if it is still slow then.
    fn interrupt(&mut self) {
        if self.found.take().is_some() {
            self.window.iter_mut().for_each(Vec::clear);
        }
    }

    /// One frame's CPU, GPU (where it was read) and waiting time; a slowdown once its passes were
    /// timed.
    fn observe(&mut self, [cpu, gpu, wait]: [Option<f32>; 3], frame_ms: f32) -> Option<Slowdown> {
        if self.done {
            return None;
        }
        for (window, time) in self.window.iter_mut().zip([cpu, gpu, wait, Some(frame_ms)]) {
            window.extend(time);
        }
        if let Some((slowdown, left_ms)) = &mut self.found {
            *left_ms -= frame_ms;
            if *left_ms > 0.0 {
                return None;
            }
            // A burst can straddle the three windows and end before capture starts.
            // Keep the one report for a capture that actually measured the slowdown.
            let captured = self.window.each_mut().map(|w| median(w));
            if !(0..4)
                .any(|i| slowdown.is_slow(i, slowdown.now[i]) && slowdown.is_slow(i, captured[i]))
            {
                self.interrupt();
                return None;
            }
            let slowdown = *slowdown;
            *self = Self {
                done: true,
                ..Self::default()
            };
            return Some(slowdown);
        }
        self.window_ms += frame_ms;
        if self.window_ms < WINDOW_MS {
            return None;
        }
        self.window_ms = 0.0;
        self.history.push_back(self.window.each_mut().map(|w| {
            let middle = median(w);
            w.clear();
            middle
        }));
        if self.history.len() > HISTORY {
            self.history.pop_front();
        }
        self.found = self.slowdown().map(|s| (s, TIMING_MS));
        None
    }

    /// The last verdicts against the ones before them, if any time is far slower.
    fn slowdown(&self) -> Option<Slowdown> {
        let before = self.history.len().checked_sub(SLOW_WINDOWS)?;
        if before < USUAL_WINDOWS {
            return None;
        }
        let of = |range: std::ops::Range<usize>, i: usize| -> Vec<f32> {
            self.history.range(range).map(|m| m[i]).collect()
        };
        let usual = [0, 1, 2, 3].map(|i| median(&mut of(0..before, i)));
        // The quickest of them: every one has to be slow.
        let now = [0, 1, 2, 3].map(|i| {
            let recent = of(before..self.history.len(), i);
            recent.into_iter().fold(f32::INFINITY, f32::min)
        });
        // A usual time of 0 was never measured.
        let slowdown = Slowdown { usual, now };
        (0..4)
            .any(|i| slowdown.is_slow(i, now[i]))
            .then_some(slowdown)
    }
}

impl Slowdown {
    fn is_slow(&self, i: usize, ms: f32) -> bool {
        self.usual[i] > 0.0 && ms >= SLOW_MS && ms >= self.usual[i] * TIMES_SLOWER
    }
}

/// The middle value; 0 of none (a GPU whose times can't be read).
fn median(values: &mut [f32]) -> f32 {
    if values.is_empty() {
        return 0.0;
    }
    let middle = values.len() / 2;
    *values.select_nth_unstable_by(middle, f32::total_cmp).1
}

/// The log's line: the times, then the slowest passes and what holds memory.
fn slowdown_line(
    Slowdown { usual, now }: Slowdown,
    r: &Renderer,
    limit: FrameLimit,
    mode: GpuCullingMode,
    auto: &GpuCullingAuto,
) -> String {
    let phase = if mode == GpuCullingMode::Auto {
        auto.state()
    } else {
        "manual"
    };
    let mb = |bytes: u64| bytes / (1024 * 1024);
    let mut passes = r.own_pass_times();
    passes.extend(r.shader_pass_times());
    passes.sort_by(|a, b| b.1.total_cmp(&a.1));
    let passes: Vec<_> = passes
        .iter()
        .take(12)
        .map(|(name, ms)| format!("{name} {ms:.2}"))
        .collect();
    let video = r.gpu_memory_by_label().map_or("unknown".to_owned(), |m| {
        let labels: Vec<_> = m
            .labels
            .iter()
            .take(6)
            .map(|(name, bytes)| format!("{name} {}", mb(*bytes)))
            .collect();
        format!(
            "{} of {} MB used ({})",
            mb(m.allocated),
            mb(m.reserved),
            labels.join(", ")
        )
    });
    let resident = horizon_threads::process_memory::resident_bytes()
        .map_or("unknown".to_owned(), |b| format!("{} MB", mb(b)));
    format!(
        "the game got much slower at the same settings. Milliseconds a frame, usual -> now: \
         CPU {:.1} -> {:.1}, GPU {:.1} -> {:.1}, waiting {:.1} -> {:.1}, presented {:.1} -> {:.1}. \
         FPS cap {limit}, present {:?}, GPU culling {mode:?} (enabled {}, phase {phase}, trial {}), \
         host terrain {} MiB. Slowest GPU passes: {}. \
         Video memory: {video}. Process memory: {resident}",
        usual[0],
        now[0],
        usual[1],
        now[1],
        usual[2],
        now[2],
        usual[3],
        now[3],
        r.config.present_mode,
        r.gpu_culling(),
        phase == "trial",
        mb(r.host_terrain_bytes()),
        if passes.is_empty() {
            "not timed".to_owned()
        } else {
            passes.join(", ")
        },
    )
}

#[cfg(test)]
mod tests {
    use super::{FrameContext, SlowdownWatch, playing};
    use horizon_client::window::InactivityFpsLimit;

    const ACTIVE: FrameContext = FrameContext {
        inactivity: InactivityFpsLimit::Afk,
        iconified: false,
        focused: true,
        exclusive_fullscreen: false,
        now_ms: 0,
        latest_input_ms: 0,
        has_level: true,
        has_screen: false,
        has_overlay: false,
    };

    #[test]
    fn minimized_window_is_excluded() {
        let c = FrameContext {
            iconified: true,
            ..ACTIVE
        };
        assert!(!playing(c, false));
    }

    #[test]
    fn unfocused_window_is_excluded() {
        let c = FrameContext {
            focused: false,
            ..ACTIVE
        };
        assert!(!playing(c, false));
    }

    #[test]
    fn inactivity_limit_is_excluded() {
        let c = FrameContext {
            now_ms: 61_000,
            ..ACTIVE
        };
        assert!(!playing(c, false));
    }

    #[test]
    fn pause_menu_is_excluded() {
        let c = FrameContext {
            has_screen: true,
            ..ACTIVE
        };
        assert!(!playing(c, false));
    }

    #[test]
    fn loading_over_play_is_excluded() {
        assert!(!playing(ACTIVE, true));
    }

    #[test]
    fn menu_only_limit_is_excluded() {
        let c = FrameContext {
            has_level: false,
            ..ACTIVE
        };
        assert!(!playing(c, false));
    }

    fn vsync(millihertz: u32) -> Option<u32> {
        super::synced_refresh(wgpu::PresentMode::Fifo, || Some(millihertz))
    }

    fn baseline() -> SlowdownWatch {
        let mut watch = SlowdownWatch::default();
        watch.set_pacing(260, vsync(240_000));
        assert_eq!(play(&mut watch, 60, 3.0), 0);
        watch
    }

    #[test]
    fn streaming_terrain_during_flight_allows_confirmation() {
        let mut watch = baseline();
        let mut reports = 0;
        for frame in 0..800 {
            let streaming = frame % 40 == 0;
            let (_, active) = super::frame_activity(
                Some(ACTIVE),
                crate::game::Screen::Playing,
                || streaming,
                false,
            );
            if active {
                reports += usize::from(watch.observe([None; 3], 50.0).is_some());
            } else {
                watch.interrupt();
            }
        }
        assert_eq!(reports, 1);
    }

    #[test]
    fn mod_skips_between_presentations_preserve_the_warning() {
        let mut watch = baseline();
        for _ in 0..400 {
            watch.mod_skipped();
            watch.set_pacing(260, vsync(240_000));
            assert_eq!(watch.observe([None; 3], 104.0), None);
        }
        assert_eq!(play(&mut watch, 60, 3.0), 0);
        assert_eq!(presentations(&mut watch, 56.0), 1);
    }

    #[test]
    fn intended_fps_cap_starts_a_new_baseline() {
        let mut watch = baseline();
        watch.set_pacing(20, vsync(240_000));
        assert_eq!(presentations(&mut watch, 50.0), 0);
    }

    #[test]
    fn vsync_on_a_slower_monitor_starts_a_new_baseline() {
        let mut watch = baseline();
        watch.set_pacing(260, vsync(24_000));
        assert_eq!(presentations(&mut watch, 1000.0 / 24.0), 0);
    }

    fn presentations(watch: &mut SlowdownWatch, ms: f32) -> usize {
        (0..1800)
            .filter(|_| {
                watch
                    .observe([Some(2.0), Some(2.0), Some(1.0)], ms)
                    .is_some()
            })
            .count()
    }

    #[test]
    fn slow_presentations_warn_once_even_with_fast_components() {
        assert!(playing(ACTIVE, false));
        assert_eq!(presentations(&mut baseline(), 56.0), 1);
    }

    /// `seconds` of frames whose GPU time is `gpu_ms`; how many slowdowns were reported.
    fn play(watch: &mut SlowdownWatch, seconds: u32, gpu_ms: f32) -> usize {
        let frame_ms = gpu_ms.max(4.0);
        let frames = (seconds as f32 * 1000.0 / frame_ms).ceil() as usize;
        (0..frames)
            .filter(|_| {
                watch
                    .observe([Some(2.0), Some(gpu_ms), Some(0.1)], frame_ms)
                    .is_some()
            })
            .count()
    }

    #[test]
    fn recovery_before_capture_preserves_the_report_for_a_later_slowdown() {
        let mut watch = SlowdownWatch::default();
        assert_eq!(play(&mut watch, 60, 3.0), 0);
        for (frames, gpu) in [(49, 3.0), (202, 60.0), (49, 3.0)] {
            for _ in 0..frames {
                assert_eq!(watch.observe([None, Some(gpu), None], 100.0), None);
            }
        }
        assert!(watch.times_passes());
        // Both the GPU time and the presentation interval recover during capture.
        assert_eq!(play(&mut watch, 5, 3.0), 0);
        assert!(!watch.times_passes());
        assert_eq!(play(&mut watch, 60, 60.0), 1);
    }

    #[test]
    fn a_lasting_slowdown_is_reported_once_and_a_short_one_never() {
        let mut watch = SlowdownWatch::default();
        assert_eq!(play(&mut watch, 300, 3.0), 0);
        // A short look at something heavy.
        assert_eq!(play(&mut watch, 15, 60.0), 0);
        assert_eq!(play(&mut watch, 60, 3.0), 0);
        // Seven times slower, but still a good frame rate.
        assert_eq!(play(&mut watch, 60, 21.0), 0);
        assert_eq!(play(&mut watch, 60, 3.0), 0);
        assert!(!watch.times_passes());
        // It stays slow: its passes are timed, but not while the game is paused.
        while !watch.times_passes() {
            assert_eq!(play(&mut watch, 1, 60.0), 0);
        }
        watch.interrupt();
        assert!(!watch.times_passes());
        // Back in the game it is still slow: timed again, then reported.
        assert_eq!(play(&mut watch, 60, 60.0), 1);
        assert!(!watch.times_passes());
        assert_eq!(play(&mut watch, 300, 3.0), 0);
        assert_eq!(play(&mut watch, 60, 60.0), 0);
    }
}
