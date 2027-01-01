//! Window sizing and frame pacing of 26.3: `Window.calculateScale` and
//! `setGuiScale`, `MouseHandler`'s scaled positions, `FramerateLimitTracker`,
//! `FramerateLimiter`, the vsync present-mode choice and the fullscreen
//! request/state pair.

/// `Window.calculateScale`: the largest scale that leaves at least 320x240
/// GUI pixels, capped by `max_scale` (0 = automatic); an odd result is bumped
/// to even when unicode is enforced.
pub fn calculate_scale(framebuffer: [i32; 2], max_scale: i32, enforce_unicode: bool) -> i32 {
    let [width, height] = framebuffer;
    let mut scale = 1;
    while scale != max_scale
        && scale < width
        && scale < height
        && width / (scale + 1) >= 320
        && height / (scale + 1) >= 240
    {
        scale += 1;
    }
    if enforce_unicode && scale % 2 != 0 {
        scale += 1;
    }
    scale
}

/// `Window.setGuiScale`: the GUI-scaled size of a framebuffer.
pub fn gui_scaled_size(framebuffer: [i32; 2], gui_scale: i32) -> [i32; 2] {
    let scaled = |v: i32| (f64::from(v) / f64::from(gui_scale)).ceil() as i32;
    [scaled(framebuffer[0]), scaled(framebuffer[1])]
}

/// The GUI dimensions shared by screen layout and resize notifications.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GuiSize {
    pub scale: u32,
    pub size: [u32; 2],
}

impl GuiSize {
    pub fn new(framebuffer: [u32; 2], max_scale: u32, enforce_unicode: bool) -> Self {
        let framebuffer = framebuffer.map(|v| v as i32);
        let scale = calculate_scale(framebuffer, max_scale as i32, enforce_unicode);
        Self {
            scale: scale as u32,
            size: gui_scaled_size(framebuffer, scale).map(|v| v as u32),
        }
    }
}

/// `MouseHandler.getScaledXPos`/`getScaledYPos`.
pub fn scaled_pos(pos: f64, gui_scaled: i32, screen: i32) -> f64 {
    pos * f64::from(gui_scaled) / f64::from(screen)
}

/// `InactivityFpsLimit`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InactivityFpsLimit {
    Minimized,
    Afk,
}

/// `FramerateLimitTracker.FramerateThrottleReason`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThrottleReason {
    None,
    WindowIconified,
    LongAfk,
    ShortAfk,
    OutOfLevelMenu,
}

/// What `FramerateLimitTracker` looks at.
#[derive(Clone, Copy, Debug)]
pub struct FrameContext {
    pub inactivity: InactivityFpsLimit,
    pub iconified: bool,
    pub focused: bool,
    pub exclusive_fullscreen: bool,
    pub now_ms: i64,
    pub latest_input_ms: i64,
    pub has_level: bool,
    pub has_screen: bool,
    pub has_overlay: bool,
}

/// `getThrottleReason`.
pub fn throttle_reason(c: FrameContext) -> ThrottleReason {
    if !c.iconified && (c.focused || !c.exclusive_fullscreen) {
        if c.inactivity == InactivityFpsLimit::Afk {
            let afk = c.now_ms - c.latest_input_ms;
            if afk > 600_000 {
                return ThrottleReason::LongAfk;
            }
            if afk > 60_000 {
                return ThrottleReason::ShortAfk;
            }
        }
        if c.has_level || (!c.has_screen && !c.has_overlay) {
            ThrottleReason::None
        } else {
            ThrottleReason::OutOfLevelMenu
        }
    } else {
        ThrottleReason::WindowIconified
    }
}

/// `getFramerateLimit`.
pub fn framerate_limit(option_limit: i32, c: FrameContext) -> i32 {
    match throttle_reason(c) {
        ThrottleReason::None => option_limit,
        ThrottleReason::WindowIconified | ThrottleReason::LongAfk => 10,
        ThrottleReason::ShortAfk => option_limit.min(30),
        ThrottleReason::OutOfLevelMenu => 60,
    }
}

/// `isHeavilyThrottled`.
pub fn heavily_throttled(reason: ThrottleReason) -> bool {
    matches!(
        reason,
        ThrottleReason::WindowIconified | ThrottleReason::LongAfk
    )
}

/// Present modes the renderer can choose between.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PresentMode {
    Fifo,
    Mailbox,
    Immediate,
}

/// `GpuSurface.PresentMode.getSupportedVsyncMode`: vsync means Fifo first,
/// then the other tear-free mode (Mailbox) and only then Immediate, for a
/// surface that offers no Fifo; otherwise the first of Immediate, Mailbox,
/// Fifo that is supported.
pub fn vsync_present_mode(supported: &[PresentMode], vsync: bool) -> Option<PresentMode> {
    let preferred: &[PresentMode] = if vsync {
        &[
            PresentMode::Fifo,
            PresentMode::Mailbox,
            PresentMode::Immediate,
        ]
    } else {
        &[
            PresentMode::Immediate,
            PresentMode::Mailbox,
            PresentMode::Fifo,
        ]
    };
    preferred.iter().copied().find(|m| supported.contains(m))
}

/// The present mode for the VSync option and Horizon's present-mode setting
/// (`None` for Auto). VSync on means Fifo first, in a window and in
/// fullscreen alike, as in vanilla, falling back to Mailbox and then
/// Immediate on a surface that offers no Fifo rather than configuring a
/// mode it does not offer. With VSync off, explicit Mailbox falls back to
/// tear-free Fifo rather than Immediate where Fifo is offered, and to
/// vanilla's choice where a surface offers neither tear-free mode; other
/// modes fall back to vanilla's choice when unavailable.
pub fn chosen_present_mode(
    supported: &[PresentMode],
    vsync: bool,
    setting: Option<PresentMode>,
) -> Option<PresentMode> {
    match setting {
        Some(PresentMode::Mailbox) if !vsync => [PresentMode::Mailbox, PresentMode::Fifo]
            .into_iter()
            .find(|mode| supported.contains(mode))
            .or_else(|| vsync_present_mode(supported, vsync)),
        Some(mode) if !vsync && supported.contains(&mode) => Some(mode),
        _ => vsync_present_mode(supported, vsync),
    }
}

/// `FramerateLimiter.limitDisplayFPS` with an injectable clock so the sleep
/// and spin decisions are testable.
#[derive(Clone, Debug)]
pub struct FramerateLimiter {
    last_frame_time: i64,
    average_overshoot_ns: i64,
    last_framerate_limit: i32,
}

/// Time source of the limiter.
pub trait LimiterClock {
    fn nanos(&mut self) -> i64;
    /// `LockSupport.parkNanos`.
    fn park(&mut self, nanos: i64);
    /// `Thread.onSpinWait`.
    fn spin(&mut self);
    /// `Thread.interrupted`: an interrupted limiter skips that sleep.
    fn interrupted(&mut self) -> bool {
        false
    }
}

/// The real clock: `System.nanoTime` from a fixed origin, sleeping for
/// `LockSupport.parkNanos` and a CPU spin hint for `Thread.onSpinWait`.
#[derive(Clone, Copy, Debug)]
pub struct SystemClock {
    origin: std::time::Instant,
}
impl Default for SystemClock {
    fn default() -> Self {
        Self {
            origin: std::time::Instant::now(),
        }
    }
}
impl LimiterClock for SystemClock {
    fn nanos(&mut self) -> i64 {
        i64::try_from(self.origin.elapsed().as_nanos()).unwrap_or(i64::MAX)
    }
    fn park(&mut self, nanos: i64) {
        let end = self.nanos().saturating_add(nanos);
        park_in_steps(
            end,
            || self.nanos(),
            |step| {
                horizon_threads::sleep_high_res(std::time::Duration::from_nanos(step as u64));
            },
        );
    }
    fn spin(&mut self) {
        std::hint::spin_loop();
    }
}

/// The longest single sleep of [`SystemClock::park`].
const PARK_STEP_NS: i64 = 1_000_000;

/// Sleeps until `now()` reaches `end`, at most [`PARK_STEP_NS`] at a time. macOS lets
/// a sleep run late by a share of its length (timer coalescing: 1.8-3.5 ms on a 14 ms
/// sleep, 0.25 ms on 1 ms), more than the limiter's overshoot margin can learn (capped
/// at 2 ms): a 60 FPS cap gave frames of 17-20 ms. Short steps keep the lateness to
/// the last step's.
fn park_in_steps(end: i64, mut now: impl FnMut() -> i64, mut sleep: impl FnMut(i64)) {
    loop {
        let left = end - now();
        if left <= 0 {
            return;
        }
        sleep(left.min(PARK_STEP_NS));
    }
}

/// The real clock without busy waiting: where vanilla spins on
/// `Thread.onSpinWait` for the last half millisecond, this sleeps in short
/// steps, so a capped frame rate leaves the core idle.
#[derive(Clone, Copy, Debug, Default)]
pub struct SleepingClock(pub SystemClock);
impl LimiterClock for SleepingClock {
    fn nanos(&mut self) -> i64 {
        self.0.nanos()
    }
    fn park(&mut self, nanos: i64) {
        self.0.park(nanos);
    }
    fn spin(&mut self) {
        horizon_threads::sleep_high_res(std::time::Duration::from_micros(50));
    }
}

/// `Minecraft.runTick`'s frame-limiter step: only limits below 260
/// (the "unlimited" setting) pace frames.
pub fn end_frame(
    limiter: &mut FramerateLimiter,
    framerate_limit: i32,
    clock: &mut impl LimiterClock,
) {
    if framerate_limit < 260 {
        limiter.limit_display_fps(framerate_limit, clock);
    }
}

/// [`end_frame`] on a fixed grid of frame slots ([`FramerateLimiter::limit_on_grid`]):
/// Horizon's Efficient pacing.
pub fn end_frame_on_grid(
    limiter: &mut FramerateLimiter,
    framerate_limit: i32,
    clock: &mut impl LimiterClock,
) {
    if framerate_limit < 260 {
        limiter.limit_on_grid(framerate_limit, clock);
    }
}

impl FramerateLimiter {
    pub fn new(now_ns: i64) -> Self {
        Self::with_state(now_ns, 0, 0)
    }
    /// The limiter's static state: `lastFrameTime`, `averageOvershootNs`
    /// and `lastFramerateLimit`.
    pub fn with_state(
        last_frame_time: i64,
        average_overshoot_ns: i64,
        last_framerate_limit: i32,
    ) -> Self {
        Self {
            last_frame_time,
            average_overshoot_ns,
            last_framerate_limit,
        }
    }
    pub fn average_overshoot_ns(&self) -> i64 {
        self.average_overshoot_ns
    }
    pub fn last_framerate_limit(&self) -> i32 {
        self.last_framerate_limit
    }
    pub fn limit_display_fps(&mut self, framerate_limit: i32, clock: &mut impl LimiterClock) {
        let target_time_per_frame = 1_000_000_000 / i64::from(framerate_limit);
        let target_time_ns = self.last_frame_time + target_time_per_frame;
        if framerate_limit != self.last_framerate_limit {
            self.average_overshoot_ns = 0;
            self.last_framerate_limit = framerate_limit;
        }
        self.wait_until(target_time_ns, clock);
        self.last_frame_time = clock.nanos();
    }
    /// Horizon's Efficient pacing: [`Self::limit_display_fps`]'s wait, but each frame's
    /// slot starts where the last one's ended (its deadline), not when the thread woke
    /// up. Vanilla's way adds every late wake-up to the frame (on the Mac, 50 us sleeps
    /// running 0.2 ms late made a 144 FPS cap 139); on a fixed grid the cap holds on
    /// average. A frame that ends past its slot, or wakes up more than half a frame
    /// late, starts the grid again from now: no frame is rushed out to catch up.
    pub fn limit_on_grid(&mut self, framerate_limit: i32, clock: &mut impl LimiterClock) {
        let period = 1_000_000_000 / i64::from(framerate_limit);
        if framerate_limit != self.last_framerate_limit {
            self.average_overshoot_ns = 0;
            self.last_framerate_limit = framerate_limit;
        }
        let deadline = self.last_frame_time + period;
        if clock.nanos() >= deadline {
            self.last_frame_time = clock.nanos();
            return;
        }
        self.wait_until(deadline, clock);
        let woke = clock.nanos();
        self.last_frame_time = if woke - deadline > period / 2 {
            woke
        } else {
            deadline
        };
    }
    /// `limitDisplayFPS`'s wait: sleep to within the learned overshoot and half a
    /// millisecond of `target_time_ns`, then spin.
    fn wait_until(&mut self, target_time_ns: i64, clock: &mut impl LimiterClock) {
        loop {
            let remaining = target_time_ns - clock.nanos();
            if remaining <= 0 {
                break;
            }
            if remaining > self.average_overshoot_ns + 500_000 {
                let sleep_start = clock.nanos();
                let expected = remaining - self.average_overshoot_ns - 500_000;
                if !clock.interrupted() {
                    clock.park(expected);
                    let duration = clock.nanos() - sleep_start;
                    let overshoot = duration - expected;
                    if overshoot > 0 && overshoot < 25_000_000 {
                        self.average_overshoot_ns = (0.1 * overshoot as f64
                            + 0.9 * self.average_overshoot_ns as f64)
                            as i64;
                        self.average_overshoot_ns = self.average_overshoot_ns.min(2_000_000);
                    }
                }
            } else {
                clock.spin();
            }
        }
    }
    pub fn last_frame_time(&self) -> i64 {
        self.last_frame_time
    }
}

/// blaze3d `Window`'s `fullscreenRequested` / `fullscreen` pair. The window
/// system has the last word: a change it makes on its own (a compositor
/// shortcut, a window rule) is adopted by the Fullscreen option
/// (`Window.updateFullscreenState` -> `Minecraft.fullscreenStateChanged`), and
/// the window is only asked to change when the option itself changes
/// (`Window.updateFullscreenIfChanged`), never re-forced to the option.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FullscreenState {
    /// The state the window system last reported (`Window.fullscreen`).
    actual: bool,
    /// The state last asked of the window system, or adopted from it.
    requested: bool,
    /// `Window.exclusiveFullscreen`.
    exclusive: bool,
    /// `Window.preferredFullscreenVideoMode`.
    mode: Option<VideoMode>,
    /// `Window.dirty`: the preferred mode changed and the screen has not been left yet.
    mode_dirty: bool,
}

impl FullscreenState {
    /// A window created windowed or, when `requested`, asked to be fullscreen.
    pub fn new(requested: bool) -> Self {
        Self {
            actual: false,
            requested,
            exclusive: false,
            mode: None,
            mode_dirty: false,
        }
    }

    /// `Window.updateFullscreenIfChanged` with the exclusive option and preferred mode: asks the
    /// window to enter, leave or change its fullscreen only when one of them changed.
    /// `in_video_screen` holds a changed mode back until the Video Settings screen closes
    /// (`changeFullscreenVideoMode`).
    pub fn apply(
        &mut self,
        window: &winit::window::Window,
        wanted: bool,
        exclusive: bool,
        preferred: Option<VideoMode>,
        in_video_screen: bool,
    ) {
        let request = self.request(wanted);
        let reapply = self.set_exclusive(exclusive);
        self.set_preferred_mode(preferred);
        let mode_change = !in_video_screen && self.take_mode_change();
        match request {
            Some(false) => window.set_fullscreen(None),
            Some(true) => enter_fullscreen(
                window,
                fullscreen_request(window, exclusive, preferred.as_ref()),
            ),
            None if reapply || mode_change => enter_fullscreen(
                window,
                fullscreen_request(window, exclusive, preferred.as_ref()),
            ),
            None => {}
        }
    }

    /// `Window.setExclusiveFullscreen`: true when the option changed while fullscreen is
    /// requested, so the window has to enter the other kind of fullscreen at once.
    pub fn set_exclusive(&mut self, exclusive: bool) -> bool {
        let changed = self.exclusive != exclusive;
        self.exclusive = exclusive;
        changed && self.requested
    }

    /// `Window.setPreferredFullscreenVideoMode`: a changed mode waits for `take_mode_change`.
    pub fn set_preferred_mode(&mut self, mode: Option<VideoMode>) {
        if self.mode != mode {
            self.mode = mode;
            self.mode_dirty = true;
        }
    }

    /// `Window.changeFullscreenVideoMode` (the Video Settings screen closing): true once when
    /// a changed mode has to be applied to a fullscreen window.
    pub fn take_mode_change(&mut self) -> bool {
        let apply = self.requested && self.mode_dirty;
        if apply {
            self.mode_dirty = false;
        }
        apply
    }

    /// `Window.updateFullscreenIfChanged`: the state to ask of the window
    /// when the option `wanted` differs from what was last asked or adopted.
    pub fn request(&mut self, wanted: bool) -> Option<bool> {
        (wanted != self.requested).then(|| {
            self.requested = wanted;
            wanted
        })
    }

    /// `Window.updateFullscreenState`: the window now reports `now`; returns
    /// it when it changed, for the option to adopt.
    pub fn observe(&mut self, now: bool) -> Option<bool> {
        (now != self.actual).then(|| {
            self.actual = now;
            self.requested = now;
            now
        })
    }
}

/// `VideoMode`: one display mode of a monitor, as `fullscreenResolution` in options.txt keeps it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VideoMode {
    pub width: i32,
    pub height: i32,
    pub red_bits: i32,
    pub green_bits: i32,
    pub blue_bits: i32,
    pub refresh_rate: f32,
}

impl VideoMode {
    /// `VideoMode.read`: the JSON object `write` makes; any other string is None.
    pub fn read(text: &str) -> Option<Self> {
        let number = |key: &str| -> Option<f64> {
            let at = text.find(&format!("\"{key}\""))? + key.len() + 2;
            let rest = text[at..].trim_start().strip_prefix(':')?.trim_start();
            let end = rest
                .find(|c: char| !(c.is_ascii_digit() || matches!(c, '-' | '+' | '.' | 'e' | 'E')))
                .unwrap_or(rest.len());
            rest[..end].parse().ok()
        };
        if !text.trim_start().starts_with('{') {
            return None;
        }
        Some(Self {
            width: number("width")? as i32,
            height: number("height")? as i32,
            red_bits: number("red_bits")? as i32,
            green_bits: number("green_bits")? as i32,
            blue_bits: number("blue_bits")? as i32,
            refresh_rate: number("refresh_rate")? as f32,
        })
    }

    /// `VideoMode.write`: the Codec's JSON through Gson (a float prints as `60.0`).
    pub fn write(&self) -> String {
        let rate = if self.refresh_rate == self.refresh_rate.trunc() {
            format!("{:.1}", self.refresh_rate)
        } else {
            self.refresh_rate.to_string()
        };
        format!(
            "{{\"width\":{},\"height\":{},\"red_bits\":{},\"green_bits\":{},\"blue_bits\":{},\"refresh_rate\":{rate}}}",
            self.width, self.height, self.red_bits, self.green_bits, self.blue_bits
        )
    }

    /// `VideoMode.refreshRateLabel`: a whole rate without decimals, any other with two.
    pub fn refresh_rate_label(&self) -> String {
        if self.refresh_rate == self.refresh_rate.round_ties_even() {
            (self.refresh_rate as i32).to_string()
        } else {
            format!("{:.2}", self.refresh_rate)
        }
    }

    /// The colour depth `options.fullscreen.entry` shows.
    pub fn bits(&self) -> i32 {
        self.red_bits + self.green_bits + self.blue_bits
    }

    /// A winit mode: its depth is the total, split evenly over the channels.
    pub fn from_winit(mode: &winit::monitor::VideoModeHandle) -> Self {
        let depth = i32::from(mode.bit_depth());
        let size = mode.size();
        Self {
            width: size.width as i32,
            height: size.height as i32,
            red_bits: depth / 3,
            green_bits: depth / 3,
            blue_bits: depth - 2 * (depth / 3),
            refresh_rate: mode.refresh_rate_millihertz() as f32 / 1000.0,
        }
    }
}

/// `Monitor.videoModes`: the modes a monitor offers.
pub fn monitor_video_modes(monitor: &winit::monitor::MonitorHandle) -> Vec<VideoMode> {
    monitor
        .video_modes()
        .map(|m| VideoMode::from_winit(&m))
        .collect()
}

/// The video modes of the window's monitor, listed once per monitor. Listing them takes tens of
/// milliseconds on Windows, and settings apply at every step of a dragged slider: listing them
/// each time made the slider stutter.
#[derive(Debug)]
pub struct VideoModeList<M = winit::monitor::MonitorHandle> {
    listed: Option<M>,
}

impl<M> Default for VideoModeList<M> {
    fn default() -> Self {
        Self { listed: None }
    }
}

impl<M: PartialEq> VideoModeList<M> {
    /// The modes of `monitor` when it is not the monitor listed last, else `None` (the list
    /// stands). No monitor lists none.
    pub fn refresh(
        &mut self,
        monitor: Option<M>,
        list: impl FnOnce(&M) -> Vec<VideoMode>,
    ) -> Option<Vec<VideoMode>> {
        if monitor.is_some() && monitor == self.listed {
            return None;
        }
        let modes = monitor.as_ref().map(list).unwrap_or_default();
        self.listed = monitor;
        Some(modes)
    }
}

/// `Monitor.currentMode`: the monitor's desktop mode; winit has no such query, so the mode of
/// the monitor's own size with the highest refresh rate and depth.
fn monitor_current_mode(
    monitor: &winit::monitor::MonitorHandle,
) -> Option<winit::monitor::VideoModeHandle> {
    let size = monitor.size();
    monitor
        .video_modes()
        .filter(|m| m.size() == size)
        .max_by_key(|m| (m.refresh_rate_millihertz(), m.bit_depth()))
}

/// `window.set_fullscreen(Some(fullscreen))`. On Windows a maximized window leaves its maximized
/// state first: winit keeps a maximized window's client area inside the work area, so a
/// borderless fullscreen kept the taskbar over its bottom and pushed its top off screen (#9984).
pub fn enter_fullscreen(window: &winit::window::Window, fullscreen: winit::window::Fullscreen) {
    #[cfg(target_os = "windows")]
    if window.is_maximized() {
        window.set_maximized(false);
    }
    window.set_fullscreen(Some(fullscreen));
}

/// Borderless fullscreen on the window's own monitor (the primary one when it has none).
pub fn borderless_fullscreen(window: &winit::window::Window) -> winit::window::Fullscreen {
    winit::window::Fullscreen::Borderless(
        window
            .current_monitor()
            .or_else(|| window.primary_monitor()),
    )
}

/// A window created fullscreen that the system also marked maximized enters it again
/// unmaximized ([`enter_fullscreen`]); only Windows does that.
pub fn settle_created_fullscreen(window: &winit::window::Window, fullscreen: bool) {
    if cfg!(target_os = "windows") && fullscreen && window.is_maximized() {
        enter_fullscreen(window, borderless_fullscreen(window));
    }
}

/// Whether losing the focus minimizes the window, as vanilla's does: it leaves SDL's
/// `SDL_HINT_VIDEO_MINIMIZE_ON_FOCUS_LOSS` at "auto", which minimizes an exclusive fullscreen
/// window. Only Windows needs it: winit makes the exclusive window topmost there, so it kept
/// covering the window Alt+Tab went to (#29249).
fn minimizes_on_focus_loss(exclusive: bool, windows: bool) -> bool {
    exclusive && windows
}

/// Minimizes a window that lost the focus if it is one that would stay over the others
/// ([`minimizes_on_focus_loss`]). A hidden window (`--offscreen`) is left alone.
pub fn minimize_on_focus_lost(window: &winit::window::Window) {
    let exclusive = matches!(
        window.fullscreen(),
        Some(winit::window::Fullscreen::Exclusive(_))
    );
    if minimizes_on_focus_loss(exclusive, cfg!(target_os = "windows"))
        && window.is_visible() != Some(false)
    {
        window.set_minimized(true);
    }
}

/// Whether exclusive fullscreen can be asked for: winit ignores `Fullscreen::Exclusive` on
/// Wayland, so a Wayland window asks for borderless on its monitor instead (#22192).
fn exclusive_fullscreen_askable(exclusive: bool, wayland: bool) -> bool {
    exclusive && !wayland
}

fn window_on_wayland(window: &winit::window::Window) -> bool {
    use winit::raw_window_handle::{HasDisplayHandle, RawDisplayHandle};
    matches!(
        window.display_handle().map(|h| h.as_raw()),
        Ok(RawDisplayHandle::Wayland(_))
    )
}

/// A display mode as [`keeps_desktop_mode`] compares it: its size in physical pixels and its
/// refresh rate in millihertz.
type PixelMode = (winit::dpi::PhysicalSize<u32>, u32);

/// A monitor's size and, where the system tells it, its refresh rate.
type DesktopMode = (winit::dpi::PhysicalSize<u32>, Option<u32>);

/// The desktop's mode on `monitor`. `live` is what the monitor reports now, which while the
/// window holds an exclusive mode is that mode, so the one `seen` before then stands.
fn desktop_mode<M: PartialEq>(
    seen: &mut Option<(M, DesktopMode)>,
    monitor: M,
    live: DesktopMode,
    holds_exclusive: bool,
) -> DesktopMode {
    match seen {
        Some((of, desktop)) if holds_exclusive && *of == monitor => *desktop,
        _ => {
            *seen = Some((monitor, live));
            live
        }
    }
}

/// Whether exclusive fullscreen on a Mac leaves the display in the mode it is in, so that the
/// window takes the screen as borderless fullscreen does (#16768): with no mode `wanted`, or
/// with one the `desktop` already shows.
///
/// Why: a Mac's Retina display lists two modes of the same pixel size. A 5K iMac's desktop
/// can be 2048x1152 points drawn at 2x, 4096x2304 pixels; its twin is 4096x2304 points at 1x.
/// winit lists modes with `CGDisplayCopyAllDisplayModes` and no options, which leaves the
/// Retina one out, and tells sizes in pixels. So the only mode that looked like the desktop's
/// was the 1x twin, and "stay in the desktop's mode" switched the display to it. Everything
/// measured in points then covered half the width and height it had: the game sat in the
/// bottom left (AppKit's origin) under a black area, and the pointer couldn't reach its menus.
///
/// `desktop` is the monitor's size with its refresh rate, `None` where the system doesn't tell
/// the rate: then the size alone decides, as a mode of the same size can't be told from the
/// desktop's.
fn keeps_desktop_mode(wanted: Option<PixelMode>, desktop: DesktopMode) -> bool {
    wanted.is_none_or(|(size, rate)| {
        size == desktop.0 && desktop.1.is_none_or(|desktop_rate| desktop_rate == rate)
    })
}

/// `Window.applyFullscreen`: the fullscreen the window asks for. Exclusive fullscreen takes
/// `Monitor.getPreferredVideoMode` (the preferred mode if the monitor has it, else the desktop
/// mode); a monitor with no usable mode falls back to borderless, as vanilla does. On a Mac the
/// desktop mode is kept rather than set ([`keeps_desktop_mode`]).
pub fn fullscreen_request(
    window: &winit::window::Window,
    exclusive: bool,
    preferred: Option<&VideoMode>,
) -> winit::window::Fullscreen {
    use winit::window::Fullscreen;
    let monitor = window
        .current_monitor()
        .or_else(|| window.primary_monitor());
    if !exclusive_fullscreen_askable(exclusive, window_on_wayland(window)) {
        return Fullscreen::Borderless(monitor);
    }
    let Some(monitor) = monitor else {
        return Fullscreen::Borderless(None);
    };
    let wanted = preferred.and_then(|p| {
        monitor
            .video_modes()
            .find(|m| VideoMode::from_winit(m) == *p)
    });
    // Only macOS lists the Retina twin's pixel size without the Retina mode itself; elsewhere a
    // mode of the desktop's size is the desktop's, and setting it changes nothing on screen.
    if cfg!(target_os = "macos") && {
        thread_local! {
            static SEEN: std::cell::RefCell<Option<(winit::monitor::MonitorHandle, DesktopMode)>> =
                const { std::cell::RefCell::new(None) };
        }
        let desktop = SEEN.with_borrow_mut(|seen| {
            desktop_mode(
                seen,
                monitor.clone(),
                (monitor.size(), monitor.refresh_rate_millihertz()),
                matches!(window.fullscreen(), Some(Fullscreen::Exclusive(_))),
            )
        });
        keeps_desktop_mode(
            wanted
                .as_ref()
                .map(|m| (m.size(), m.refresh_rate_millihertz())),
            desktop,
        )
    } {
        return Fullscreen::Borderless(Some(monitor));
    }
    match wanted.or_else(|| monitor_current_mode(&monitor)) {
        Some(mode) => Fullscreen::Exclusive(mode),
        None => Fullscreen::Borderless(Some(monitor)),
    }
}

/// The PNG the windows show as their icon, given once at startup by the layer that brands the
/// game (the engine has none of its own).
static ICON_PNG: std::sync::OnceLock<&'static [u8]> = std::sync::OnceLock::new();

/// Give the windows their icon, a PNG: call it before the first window opens. A second call
/// keeps the first icon.
pub fn set_icon_png(png: &'static [u8]) {
    let _ = ICON_PNG.set(png);
}

/// The icon given to [`set_icon_png`], if any.
pub fn icon_png() -> Option<&'static [u8]> {
    ICON_PNG.get().copied()
}

/// The icon for the window's title bar and the task bar (X11 and Windows; Wayland takes it from
/// the `.desktop` entry, macOS from the app bundle). `None` with no icon given, or one that
/// can't be read.
pub fn icon() -> Option<winit::window::Icon> {
    decode_icon(icon_png()?)
}

/// A window icon from an RGBA, RGB or palette PNG (expanded to RGBA), None when it does not decode.
pub fn decode_icon(png: &[u8]) -> Option<winit::window::Icon> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(png));
    decoder.ignore_checksums(true);
    decoder.set_transformations(png::Transformations::ALPHA | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;
    let mut bytes = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut bytes).ok()?;
    if info.color_type != png::ColorType::Rgba {
        return None;
    }
    bytes.truncate(info.buffer_size());
    winit::window::Icon::from_rgba(bytes, info.width, info.height).ok()
}

/// Apply the icon given to [`set_icon_png`] and the vanilla minimum inner size (320x240) to a window.
/// Windows has a separate taskbar icon slot from the small window icon; requiring a given icon to
/// decode there prevents a generic taskbar icon from appearing.
pub fn with_icon(attributes: winit::window::WindowAttributes) -> winit::window::WindowAttributes {
    #[cfg(not(target_os = "windows"))]
    let icon = icon();
    #[cfg(target_os = "windows")]
    let icon =
        icon_png().map(|png| decode_icon(png).expect("the window icon must decode on Windows"));

    // Vanilla 26.3 Window.createWindow: SDL_SetWindowMinimumSize(windowHandle, 320, 240).
    let attributes =
        attributes.with_min_inner_size(winit::dpi::LogicalSize::new(320.0f64, 240.0f64));
    let attributes = attributes.with_window_icon(icon.clone());
    #[cfg(target_os = "windows")]
    let attributes =
        winit::platform::windows::WindowAttributesExtWindows::with_taskbar_icon(attributes, icon);
    // The game is played sideways, without the clock over it, also in an app that turns (the
    // launcher, which loads the game into its own process).
    #[cfg(target_os = "ios")]
    let attributes = {
        use winit::platform::ios::{ValidOrientations, WindowAttributesExtIOS};
        attributes
            .with_valid_orientations(ValidOrientations::Landscape)
            .with_prefers_status_bar_hidden(true)
            .with_prefers_home_indicator_hidden(true)
    };
    attributes
}

/// The screen a window is on: its size in physical pixels, its refresh rate where the OS gives
/// it, and its scale. For `horizon-ctl status` and the performance statistics' `system.display`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Display {
    pub width: u32,
    pub height: u32,
    pub refresh_hz: Option<u32>,
    pub scale: f64,
}

/// The screen `window` is on, else the primary one, else the only one: right after the window
/// is made, Wayland doesn't say yet which screen it is on.
pub fn monitor(window: &winit::window::Window) -> Option<winit::monitor::MonitorHandle> {
    let only = || {
        let mut all = window.available_monitors();
        all.next().filter(|_| all.next().is_none())
    };
    window
        .current_monitor()
        .or_else(|| window.primary_monitor())
        .or_else(only)
}

/// [`monitor`]'s size, refresh rate and scale.
pub fn display(window: &winit::window::Window) -> Option<Display> {
    monitor(window).map(|m| Display {
        width: m.size().width,
        height: m.size().height,
        refresh_hz: m.refresh_rate_millihertz().map(|r| r.div_ceil(1000)),
        scale: m.scale_factor(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #16768, with the modes a 5K iMac lists: its desktop is 4096x2304 pixels at 59 Hz (2048x1152
    /// points at 2x), and the listed mode of that size is the 1x one.
    #[test]
    fn a_mac_keeps_its_desktop_mode_in_exclusive_fullscreen() {
        let size = winit::dpi::PhysicalSize::<u32>::new;
        let desktop = (size(4096, 2304), Some(59_000));
        assert!(keeps_desktop_mode(None, desktop), "no mode picked");
        assert!(
            keeps_desktop_mode(Some((size(4096, 2304), 59_000)), desktop),
            "the desktop's own size, whose listed mode is the 1x twin"
        );
        assert!(
            !keeps_desktop_mode(Some((size(1920, 1080), 59_000)), desktop),
            "another resolution is still set"
        );
        assert!(
            !keeps_desktop_mode(Some((size(4096, 2304), 30_000)), desktop),
            "another refresh rate is still set"
        );
        assert!(
            keeps_desktop_mode(Some((size(4096, 2304), 59_000)), (size(4096, 2304), None)),
            "a display that doesn't tell its rate is judged by size"
        );
    }

    /// While an exclusive mode is set, the monitor reports that mode as its own: the desktop's
    /// is still the one seen before, so asking for the set mode again doesn't drop it.
    #[test]
    fn an_exclusive_mode_is_not_taken_for_the_desktop() {
        let size = winit::dpi::PhysicalSize::<u32>::new;
        let (desktop, set) = (
            (size(4096, 2304), Some(59_000)),
            (size(1920, 1080), Some(59_000)),
        );
        let mut seen = None;
        assert_eq!(desktop_mode(&mut seen, 1, desktop, false), desktop);
        assert_eq!(desktop_mode(&mut seen, 1, set, true), desktop);
        assert_eq!(
            desktop_mode(&mut seen, 2, set, true),
            set,
            "another monitor"
        );
        assert_eq!(desktop_mode(&mut seen, 2, desktop, false), desktop);
    }

    #[test]
    fn shared_gui_size_applies_unicode_and_rounds_up() {
        assert_eq!(
            GuiSize::new([960, 720], 3, false),
            GuiSize {
                scale: 3,
                size: [320, 240]
            }
        );
        assert_eq!(
            GuiSize::new([960, 720], 3, true),
            GuiSize {
                scale: 4,
                size: [240, 180]
            }
        );
        assert_eq!(
            GuiSize::new([1921, 1081], 0, false),
            GuiSize {
                scale: 4,
                size: [481, 271]
            }
        );
        assert_eq!(
            GuiSize::new([853, 479], 0, true),
            GuiSize {
                scale: 2,
                size: [427, 240]
            }
        );
        assert_eq!(
            GuiSize::new([3840, 2160], 0, true),
            GuiSize {
                scale: 10,
                size: [384, 216]
            }
        );
    }

    #[test]
    fn video_mode_round_trips_the_options_json() {
        let mode = VideoMode {
            width: 1920,
            height: 1080,
            red_bits: 8,
            green_bits: 8,
            blue_bits: 8,
            refresh_rate: 60.0,
        };
        let text = mode.write();
        assert_eq!(
            text,
            r#"{"width":1920,"height":1080,"red_bits":8,"green_bits":8,"blue_bits":8,"refresh_rate":60.0}"#
        );
        assert_eq!(VideoMode::read(&text), Some(mode));
        assert_eq!(VideoMode::read("1920x1080"), None);
        assert_eq!(VideoMode::read(r#"{"width":1}"#), None);
    }
    #[test]
    fn refresh_rate_label_is_whole_or_two_decimals() {
        let mut mode = VideoMode::read(
            r#"{"width":1,"height":1,"red_bits":8,"green_bits":8,"blue_bits":8,"refresh_rate":144.0}"#,
        )
        .unwrap();
        assert_eq!(mode.refresh_rate_label(), "144");
        mode.refresh_rate = 59.94;
        assert_eq!(mode.refresh_rate_label(), "59.94");
        assert_eq!(mode.bits(), 24);
    }
    #[test]
    fn the_window_icon_decodes() {
        assert!(decode_icon(horizon_theme::ICON_PNG).is_some());
    }

    #[test]
    fn exclusive_fullscreen_is_askable_only_when_exclusive_and_not_wayland() {
        assert!(exclusive_fullscreen_askable(true, false));
        assert!(!exclusive_fullscreen_askable(true, true));
        assert!(!exclusive_fullscreen_askable(false, false));
        assert!(!exclusive_fullscreen_askable(false, true));
    }

    #[test]
    fn only_exclusive_fullscreen_on_windows_minimizes_when_focus_is_lost() {
        assert!(
            minimizes_on_focus_loss(true, true),
            "Windows exclusive fullscreen stays on top without it"
        );
        assert!(
            !minimizes_on_focus_loss(false, true),
            "borderless already lets the other window show"
        );
        assert!(
            !minimizes_on_focus_loss(true, false),
            "other systems switch away from exclusive fullscreen"
        );
        assert!(!minimizes_on_focus_loss(false, false));
    }

    #[test]
    fn fullscreen_can_be_reentered_after_leaving() {
        for exclusive in [false, true] {
            let mut f = FullscreenState::new(true);
            if exclusive {
                f.set_exclusive(true);
            }
            assert_eq!(f.request(false), Some(false));
            assert_eq!(f.request(true), Some(true));
            assert_eq!(f.request(false), Some(false));
            assert_eq!(f.request(true), Some(true));
        }
    }

    #[test]
    fn exclusive_fullscreen_reapplies_only_while_fullscreen_is_requested() {
        let mut f = FullscreenState::new(false);
        assert!(!f.set_exclusive(true));
        assert!(!f.set_exclusive(true));
        assert_eq!(f.request(true), Some(true));
        assert!(f.set_exclusive(false));
        assert!(!f.set_exclusive(false));
    }
    #[test]
    fn a_changed_video_mode_applies_once_when_fullscreen() {
        let mode = VideoMode::read(
            r#"{"width":1,"height":1,"red_bits":8,"green_bits":8,"blue_bits":8,"refresh_rate":60.0}"#,
        );
        let mut f = FullscreenState::new(false);
        f.set_preferred_mode(mode);
        assert!(!f.take_mode_change());
        f.request(true);
        f.set_preferred_mode(mode);
        assert!(f.take_mode_change());
        assert!(!f.take_mode_change());
    }
    #[test]
    fn fullscreen_follows_the_option_only_when_it_changes() {
        let mut f = FullscreenState::new(false);
        // Settings applied again with nothing changed: the window is left alone.
        assert_eq!(f.request(false), None);
        // The compositor makes the window fullscreen on its own: the option adopts it,
        // and applying the settings afterwards does not undo it.
        assert_eq!(f.observe(true), Some(true));
        assert_eq!(f.request(true), None);
        assert_eq!(f.observe(true), None);
        // F11: one request, not repeated while the compositor catches up.
        assert_eq!(f.request(false), Some(false));
        assert_eq!(f.request(false), None);
        assert_eq!(f.observe(false), Some(false));
        assert_eq!(f.request(false), None);
    }

    #[test]
    fn fullscreen_requests_changed_before_the_compositor_answers() {
        // Created fullscreen from options.txt.
        let mut f = FullscreenState::new(true);
        assert_eq!(f.request(true), None);
        assert_eq!(f.observe(true), Some(true));
        // Toggled twice before any configure: the second request cancels the first.
        assert_eq!(f.request(false), Some(false));
        assert_eq!(f.request(true), Some(true));
        assert_eq!(f.observe(true), None);
        // A compositor that refuses leaves the option where the player put it.
        assert_eq!(f.request(false), Some(false));
        assert_eq!(f.request(false), None);
    }

    struct Virtual {
        now: i64,
        oversleep: i64,
    }
    impl LimiterClock for Virtual {
        fn nanos(&mut self) -> i64 {
            self.now
        }
        fn park(&mut self, nanos: i64) {
            self.now += nanos + self.oversleep;
        }
        fn spin(&mut self) {
            self.now += 1000;
        }
    }

    #[test]
    fn scale_matches_the_320_by_240_rule() {
        assert_eq!(calculate_scale([854, 480], 0, false), 2);
        assert_eq!(calculate_scale([1920, 1080], 0, false), 4);
        assert_eq!(calculate_scale([1920, 1080], 3, false), 3);
        assert_eq!(calculate_scale([1920, 1080], 3, true), 4);
        assert_eq!(gui_scaled_size([1921, 1081], 4), [481, 271]);
    }
    /// A clock whose sleeps run late by a quarter of their length, as macOS's do,
    /// sleeping as [`SystemClock::park`] does.
    struct Coalescing {
        now: std::cell::Cell<i64>,
    }
    impl LimiterClock for Coalescing {
        fn nanos(&mut self) -> i64 {
            self.now.get()
        }
        fn park(&mut self, nanos: i64) {
            let now = &self.now;
            park_in_steps(
                now.get() + nanos,
                || now.get(),
                |step| {
                    now.set(now.get() + step + step / 4);
                },
            );
        }
        fn spin(&mut self) {
            self.now.set(self.now.get() + 1000);
        }
    }
    #[test]
    fn a_frame_cap_holds_when_sleeps_run_late() {
        let mut clock = Coalescing {
            now: std::cell::Cell::new(0),
        };
        let mut limiter = FramerateLimiter::new(0);
        let mut last = 0;
        for frame in 0..120 {
            // The frame's own work.
            clock.now.set(clock.now.get() + 2_000_000);
            limiter.limit_display_fps(60, &mut clock);
            let period = clock.now.get() - last;
            last = clock.now.get();
            assert!(
                (16_666_666..16_666_666 + 100_000).contains(&period),
                "frame {frame}: {period} ns"
            );
        }
    }
    /// A clock whose sleeps and spins each run up to `late` ns late (a different
    /// share each time), as a loaded machine's do.
    struct Late {
        now: i64,
        late: i64,
        seed: u64,
    }
    impl Late {
        fn new(late: i64) -> Self {
            Self {
                now: 0,
                late,
                seed: 0x9e37_79b9_7f4a_7c15,
            }
        }
        fn lateness(&mut self) -> i64 {
            self.seed ^= self.seed << 13;
            self.seed ^= self.seed >> 7;
            self.seed ^= self.seed << 17;
            (self.seed % 1000) as i64 * self.late / 1000
        }
    }
    impl LimiterClock for Late {
        fn nanos(&mut self) -> i64 {
            self.now
        }
        fn park(&mut self, nanos: i64) {
            self.now += nanos + self.lateness();
        }
        fn spin(&mut self) {
            self.now += 50_000 + self.lateness();
        }
    }
    /// Frame periods of 144 FPS frames whose work takes `work(frame)` ns.
    fn grid_periods(late: i64, work: impl Fn(usize) -> i64) -> Vec<i64> {
        let mut clock = Late::new(late);
        let mut limiter = FramerateLimiter::new(0);
        let mut ends = Vec::new();
        for frame in 0..300 {
            clock.now += work(frame);
            limiter.limit_on_grid(144, &mut clock);
            ends.push(clock.now);
        }
        ends.windows(2).map(|w| w[1] - w[0]).collect()
    }
    #[test]
    fn the_grid_holds_the_cap_when_wake_ups_run_late() {
        let period = 1_000_000_000 / 144;
        for late in [0, 50_000, 200_000, 1_000_000] {
            let periods = grid_periods(late, |_| 2_000_000);
            let mean = periods[10..].iter().sum::<i64>() / (periods.len() - 10) as i64;
            assert!(
                (mean - period).abs() < 10_000,
                "{late} ns late: mean period {mean} ns"
            );
            // Each slot waits at least half a frame: the grid never rushes one out.
            assert!(
                periods.iter().all(|&p| p > period / 2),
                "{late} ns late: {periods:?}"
            );
        }
        // Vanilla's way adds the lateness to the frames: the cap isn't held.
        let mut clock = Late::new(400_000);
        let mut limiter = FramerateLimiter::new(0);
        for _ in 0..300 {
            clock.now += 2_000_000;
            limiter.limit_display_fps(144, &mut clock);
        }
        assert!(
            clock.now / 300 > period + 50_000,
            "vanilla: {} ns",
            clock.now / 300
        );
    }
    #[test]
    fn a_long_frame_starts_the_grid_again_without_a_burst() {
        let period = 1_000_000_000 / 144;
        // Frame 100 works 30 ms: four slots go by.
        let periods = grid_periods(
            50_000,
            |frame| if frame == 100 { 30_000_000 } else { 2_000_000 },
        );
        assert!(periods[99] >= 30_000_000);
        for (i, &p) in periods.iter().enumerate().skip(100) {
            // On the grid a slot is a late wake-up (50 us at most) short or long.
            assert!(
                (period - 100_000..period + 100_000).contains(&p),
                "frame {}: {p} ns",
                i + 1
            );
        }
    }
    #[test]
    fn limiter_paces_frames_at_the_target() {
        let mut limiter = FramerateLimiter::new(0);
        let mut clock = Virtual {
            now: 1_000_000,
            oversleep: 200_000,
        };
        limiter.limit_display_fps(100, &mut clock);
        assert!(clock.now >= 10_000_000);
        assert!(clock.now < 10_000_000 + 1_000_000);
    }
    #[test]
    fn vsync_only_uses_fifo() {
        let all = [
            PresentMode::Mailbox,
            PresentMode::Fifo,
            PresentMode::Immediate,
        ];
        assert_eq!(vsync_present_mode(&all, true), Some(PresentMode::Fifo));
        assert_eq!(
            vsync_present_mode(&all, false),
            Some(PresentMode::Immediate)
        );
        assert_eq!(
            vsync_present_mode(&[PresentMode::Fifo], false),
            Some(PresentMode::Fifo)
        );
        // Regression guard: GLES capabilities report [Fifo, Immediate] without Mailbox.
        assert_eq!(
            vsync_present_mode(&[PresentMode::Fifo, PresentMode::Immediate], false),
            Some(PresentMode::Immediate)
        );
        // A surface with no Fifo (some Linux GL/Wayland caps) keeps VSync
        // tear-free with Mailbox rather than reporting no mode, which the
        // caller used to turn into a forced, unsupported Fifo (#21436).
        assert_eq!(
            vsync_present_mode(&[PresentMode::Mailbox, PresentMode::Immediate], true),
            Some(PresentMode::Mailbox)
        );
        assert_eq!(
            vsync_present_mode(&[PresentMode::Immediate], true),
            Some(PresentMode::Immediate)
        );
        assert_eq!(vsync_present_mode(&[], true), None);
        assert_eq!(vsync_present_mode(&[], false), None);
    }
    #[test]
    fn vsync_on_waits_for_the_display_whatever_the_present_mode() {
        use PresentMode::*;
        let all = [Mailbox, Fifo, Immediate];
        for setting in [None, Some(Fifo), Some(Mailbox), Some(Immediate)] {
            assert_eq!(chosen_present_mode(&all, true, setting), Some(Fifo));
        }
        assert_eq!(chosen_present_mode(&all, false, None), Some(Immediate));
        assert_eq!(
            chosen_present_mode(&all, false, Some(Mailbox)),
            Some(Mailbox)
        );
        assert_eq!(chosen_present_mode(&all, false, Some(Fifo)), Some(Fifo));
        // A surface without Mailbox can still honor the explicit tear-free choice.
        let without_mailbox = [Fifo, Immediate];
        assert_eq!(
            chosen_present_mode(&without_mailbox, false, Some(Mailbox)),
            Some(Fifo)
        );
        assert_eq!(
            chosen_present_mode(&without_mailbox, false, None),
            Some(Immediate)
        );
        // Neither tear-free mode offered: vanilla's choice, not no mode.
        assert_eq!(
            chosen_present_mode(&[Immediate], false, Some(Mailbox)),
            Some(Immediate)
        );
        // VSync on a surface with no Fifo keeps to Mailbox.
        assert_eq!(chosen_present_mode(&[Mailbox], true, None), Some(Mailbox));
    }

    #[test]
    fn video_modes_are_listed_again_only_for_another_monitor() {
        let mode = |width| VideoMode {
            width,
            height: 1080,
            red_bits: 8,
            green_bits: 8,
            blue_bits: 8,
            refresh_rate: 60.0,
        };
        let mut list = VideoModeList::default();
        let mut listings = 0;
        let mut modes = |monitor: &i32| {
            listings += 1;
            vec![mode(*monitor)]
        };
        assert_eq!(list.refresh(Some(1), &mut modes), Some(vec![mode(1)]));
        assert_eq!(list.refresh(Some(1), &mut modes), None);
        assert_eq!(list.refresh(Some(2), &mut modes), Some(vec![mode(2)]));
        assert_eq!(list.refresh(None, &mut modes), Some(vec![]));
        assert_eq!(list.refresh(Some(2), &mut modes), Some(vec![mode(2)]));
        assert_eq!(listings, 3);
    }

    #[test]
    fn with_icon_enforces_vanilla_minimum_inner_size() {
        let attrs = with_icon(winit::window::Window::default_attributes());
        assert_eq!(
            attrs.min_inner_size,
            Some(winit::dpi::Size::Logical(winit::dpi::LogicalSize::new(
                320.0f64, 240.0f64
            )))
        );
    }
}

#[cfg(test)]
mod icon_tests {
    /// A 1×1 PNG of `color_type` (6 RGBA, 3 palette with an opaque `PLTE`), written by hand (no
    /// encoder in this crate's tests).
    fn one_pixel_png(color_type: u8) -> Vec<u8> {
        fn chunk(out: &mut Vec<u8>, kind: &[u8], data: &[u8]) {
            out.extend((data.len() as u32).to_be_bytes());
            let start = out.len();
            out.extend(kind);
            out.extend(data);
            out.extend(crc32(&out[start..]).to_be_bytes());
        }
        fn crc32(bytes: &[u8]) -> u32 {
            let mut c = !0u32;
            for &b in bytes {
                c ^= u32::from(b);
                for _ in 0..8 {
                    c = if c & 1 != 0 {
                        0xEDB8_8320 ^ (c >> 1)
                    } else {
                        c >> 1
                    };
                }
            }
            !c
        }
        // zlib stored block of one row: filter 0 and the pixel
        let raw: &[u8] = if color_type == 3 {
            &[0, 0]
        } else {
            &[0, 0x12, 0x34, 0x56, 0xFF]
        };
        let len = raw.len() as u8;
        let mut z = vec![0x78, 0x01, 0x01, len, 0, !len, 0xFF];
        z.extend(raw);
        let (mut a, mut b) = (1u32, 0u32);
        for &x in raw {
            a = (a + u32::from(x)) % 65521;
            b = (b + a) % 65521;
        }
        z.extend(((b << 16) | a).to_be_bytes());
        let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
        chunk(
            &mut out,
            b"IHDR",
            &[0, 0, 0, 1, 0, 0, 0, 1, 8, color_type, 0, 0, 0],
        );
        if color_type == 3 {
            chunk(&mut out, b"PLTE", &[0x12, 0x34, 0x56]);
        }
        chunk(&mut out, b"IDAT", &z);
        chunk(&mut out, b"IEND", &[]);
        out
    }

    #[test]
    fn an_icon_decodes_from_a_png_and_not_from_anything_else() {
        assert!(super::decode_icon(&one_pixel_png(6)).is_some());
        assert!(super::decode_icon(&one_pixel_png(3)).is_some());
        assert!(super::decode_icon(b"not a png").is_none());
    }

    #[test]
    fn system_and_sleeping_clocks_park_and_spin_cleanly() {
        use super::LimiterClock;
        let mut sys = super::SystemClock::default();
        let t0 = sys.nanos();
        sys.park(1_000_000);
        assert!(sys.nanos() >= t0);
        sys.spin();

        let mut sleeping = super::SleepingClock(super::SystemClock::default());
        let t1 = sleeping.nanos();
        sleeping.park(1_000_000);
        sleeping.spin();
        assert!(sleeping.nanos() >= t1);
    }
}
