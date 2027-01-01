//! LevelLoadingScreen: "Loading terrain..." over the chunk status map and
//! the server's load progress while a world opens or a portal is crossed.
use mod_api::{LevelLoadingStyle, LoadingOverlayLogo, LoadingOverlayStyle};

use crate::{
    hud::{Blend, HudAtlas, HudBatch},
    text::Text,
};
use mod_api::DimensionTransitionCause;
use std::time::{Duration, Instant};

/// `Minecraft.doWorldLoad`: `max(5, 3) + ChunkLevel.RADIUS_AROUND_FULL_CHUNK + 1`.
pub const STATUS_RADIUS: i32 = 8;
/// `LevelLoadProgressTracker.EXPECTED_PLAYER_CHUNKS`: the 7x7 chunks
/// `PrepareSpawnTask` waits for around the player.
const PLAYER_CHUNKS: usize = 49;
/// `LevelLoadProgressTracker.PREPARE_SERVER_WEIGHT`.
const PREPARE_WEIGHT: usize = 10;

/// `ChunkStatus`, as far as the chunk status map tells them apart.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Empty,
    StructureStarts,
    StructureReferences,
    Biomes,
    Terrain,
    Features,
    InitializeLight,
    Light,
    Spawn,
    Full,
}
impl Status {
    /// `LevelLoadingScreen.COLORS` (RGB).
    pub fn color(self) -> u32 {
        match self {
            Self::Empty => 0x545454,
            Self::StructureStarts => 0x999999,
            Self::StructureReferences => 0x5F6191,
            Self::Biomes => 0x80B252,
            Self::Terrain => 0x303572,
            Self::Features => 0x21C600,
            Self::InitializeLight => 0xCCCCCC,
            Self::Light => 0xFFE0A0,
            Self::Spawn => 0xF26060,
            Self::Full => 0xFFFFFF,
        }
    }
}

/// `LevelLoadingScreen.Reason`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    NetherPortal,
    EndPortal,
    Other,
}

/// `LevelLoadTracker.CLIENT_WAIT_TIMEOUT_MS`.
pub const CLIENT_WAIT_TIMEOUT_MS: u64 = 30_000;
/// `LevelLoadTracker.LEVEL_LOAD_CLOSE_DELAY_MS`: how long a new world's loading
/// screen stays once the level is ready.
pub const LEVEL_LOAD_CLOSE_DELAY_MS: u64 = 500;
/// The longest a ready level's loading screen stays for `LevelLoadTracker::hold_screen`.
pub const SCREEN_HOLD_TIMEOUT_MS: u64 = 10_000;

/// `ClientPacketListener.determineLevelLoadingReason`.
pub fn reason_for_respawn(player_died: bool, dimension: &str, old_dimension: &str) -> Reason {
    const NETHER: &str = "minecraft:the_nether";
    const END: &str = "minecraft:the_end";
    if player_died {
        Reason::Other
    } else if dimension == NETHER || old_dimension == NETHER {
        Reason::NetherPortal
    } else if dimension == END || old_dimension == END {
        Reason::EndPortal
    } else {
        Reason::Other
    }
}

/// `LevelLoadTracker.ClientState`, with the times in milliseconds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ClientState {
    /// `WaitingForServer`: until the loading start game event.
    WaitingForServer { timeout_after: u64 },
    /// `WaitingForPlayerChunk`: until the section around the player is shown.
    WaitingForPlayerChunk {
        player_section_ready: bool,
        timeout_after: u64,
    },
    /// `ClientLevelReady`.
    Ready { ready_at: u64 },
}

/// What `WaitingForPlayerChunk.isReady` asks of the player.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlayerCheck {
    /// `ClientLevel.isOutsideBuildHeight(camera y)`.
    pub outside_build_height: bool,
    pub spectator: bool,
    pub alive: bool,
}

/// The client half of `LevelLoadTracker`: what the loading screen waits for
/// after a login or a respawn, and the screen it is shown on.
#[derive(Clone, Copy, Debug)]
pub struct LevelLoadTracker {
    state: Option<ClientState>,
    transition_screen: Option<usize>,
    transition_cause: Option<DimensionTransitionCause>,
    close_delay_ms: u64,
    screen_held: bool,
    /// A client mod keeps this load's screen from being drawn.
    hidden: bool,
    /// `LevelLoadingScreen.reason`.
    pub reason: Reason,
}
impl LevelLoadTracker {
    pub fn new(close_delay_ms: u64) -> Self {
        Self {
            state: None,
            transition_screen: None,
            transition_cause: None,
            close_delay_ms,
            screen_held: false,
            hidden: false,
            reason: Reason::Other,
        }
    }
    /// `startClientLoad`, for the screen `reason` (`startWaitingForNewLevel`).
    pub fn start_client_load(&mut self, now: u64, reason: Reason) {
        self.state = Some(ClientState::WaitingForServer {
            timeout_after: now + CLIENT_WAIT_TIMEOUT_MS,
        });
        self.reason = reason;
        self.transition_screen = None;
        self.transition_cause = None;
        self.hidden = false;
    }
    /// The tracker's work is over and the screen has closed
    /// (`ClientPacketListener.tick` drops it once the level is ready).
    pub fn finish(&mut self) {
        self.state = None;
        self.transition_screen = None;
        self.transition_cause = None;
        self.hidden = false;
    }
    /// Retain the presentation selected once at dimension entry, until this load finishes.
    pub fn set_transition_screen(&mut self, screen: Option<usize>) {
        if self.is_active() {
            self.transition_screen = screen;
        }
    }
    /// The selected presentation, absent for vanilla or after completion.
    pub fn transition_screen(&self) -> Option<usize> {
        self.transition_screen
    }
    /// Retain the packet's cause for the life of this load.
    pub fn set_transition_cause(&mut self, cause: DimensionTransitionCause) {
        if self.is_active() {
            self.transition_cause = Some(cause);
        }
    }
    /// The cause of the active client load, once its packet has been handled.
    pub fn transition_cause(&self) -> Option<DimensionTransitionCause> {
        self.transition_cause
    }
    /// Leave this load's screen undrawn until it finishes. The load itself runs as ever.
    pub fn hide_screen(&mut self) {
        self.hidden = self.is_active();
    }
    /// Whether the load under way has its screen left undrawn.
    pub fn screen_hidden(&self) -> bool {
        self.hidden
    }
    /// A load is under way, so its screen is up.
    pub fn is_active(&self) -> bool {
        self.state.is_some()
    }
    /// Whether a recorded load needs more packets before it can settle locally.
    pub fn needs_load_packets(&self, has_player_column: bool) -> bool {
        match self.state {
            Some(ClientState::WaitingForServer { .. }) => true,
            Some(ClientState::WaitingForPlayerChunk {
                player_section_ready,
                ..
            }) => !player_section_ready && !has_player_column,
            _ => false,
        }
    }
    /// `loadingPacketsReceived`: `LEVEL_CHUNKS_LOAD_START` came.
    pub fn loading_packets_received(&mut self) {
        if let Some(ClientState::WaitingForServer { timeout_after }) = self.state {
            self.state = Some(ClientState::WaitingForPlayerChunk {
                player_section_ready: false,
                timeout_after,
            });
        }
    }
    /// `getPlayerCompiledSectionCallback` is not null: the renderer is to say
    /// when the player's section is shown.
    pub fn wants_player_section(&self) -> bool {
        matches!(self.state, Some(ClientState::WaitingForPlayerChunk { .. }))
    }
    /// The callback: the player's section is compiled and visible.
    pub fn player_section_ready(&mut self) {
        if let Some(ClientState::WaitingForPlayerChunk {
            player_section_ready,
            ..
        }) = &mut self.state
        {
            *player_section_ready = true;
        }
    }
    /// `tickClientLoad`.
    pub fn tick_client_load(&mut self, now: u64, player: PlayerCheck) {
        if let Some(ClientState::WaitingForPlayerChunk {
            player_section_ready,
            timeout_after,
        }) = self.state
        {
            let ready = if now > timeout_after {
                log::warn!(
                    "Timed out while waiting for the client to load chunks, letting the player into the world anyway"
                );
                true
            } else if !player.outside_build_height && !player.spectator && player.alive {
                player_section_ready
            } else {
                true
            };
            if ready {
                self.state = Some(ClientState::Ready { ready_at: now });
            }
        }
    }
    /// Whether the world would be drawn unfinished if the screen closed now. A ready level's
    /// screen then stays, for [`SCREEN_HOLD_TIMEOUT_MS`] at most.
    pub fn hold_screen(&mut self, held: bool) {
        self.screen_held = held;
    }
    /// Poll completion independently of the simulation clock. The player's
    /// compiled section can arrive while the simulation waits for loading.
    pub fn poll_client_load(&mut self, now: u64, section_ready: bool, player: PlayerCheck) -> bool {
        if section_ready && self.wants_player_section() {
            self.player_section_ready();
        }
        self.tick_client_load(now, player);
        let held =
            self.screen_held && !self.is_level_ready(now.saturating_sub(SCREEN_HOLD_TIMEOUT_MS));
        if held || !self.is_level_ready(now) {
            return false;
        }
        self.finish();
        true
    }

    /// `isLevelReady`.
    pub fn is_level_ready(&self, now: u64) -> bool {
        matches!(self.state, Some(ClientState::Ready { ready_at }) if now >= ready_at + self.close_delay_ms)
    }
}

/// `LevelLoadListener.Stage`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    StartServer,
    PrepareGlobalSpawn,
    LoadInitialChunks,
    LoadPlayerChunks,
}

/// `LevelLoadProgressTracker` (with `includePlayerChunks`).
#[derive(Debug, Default)]
struct ProgressTracker {
    total_weight: usize,
    finalized_weight: usize,
    segment_weight: usize,
    segment_fraction: f32,
    progress: f32,
}
impl ProgressTracker {
    fn tracks(stage: Stage) -> bool {
        matches!(stage, Stage::LoadInitialChunks | Stage::LoadPlayerChunks)
    }
    fn begin_segment(&mut self, weight: usize) {
        self.segment_weight = weight;
        self.segment_fraction = 0.0;
        self.update_progress();
    }
    fn finish_segment(&mut self) {
        self.finalized_weight += self.segment_weight;
        self.segment_weight = 0;
        self.update_progress();
    }
    fn update_progress(&mut self) {
        self.progress = if self.total_weight == 0 {
            0.0
        } else {
            (self.finalized_weight as f32 + self.segment_fraction * self.segment_weight as f32)
                / self.total_weight as f32
        };
    }
    fn start(&mut self, stage: Stage, total_chunks: usize) {
        match stage {
            Stage::LoadInitialChunks => {
                self.total_weight = PREPARE_WEIGHT + total_chunks + PLAYER_CHUNKS;
                self.begin_segment(PREPARE_WEIGHT);
                self.finish_segment();
                self.begin_segment(total_chunks);
            }
            Stage::LoadPlayerChunks => self.begin_segment(PLAYER_CHUNKS),
            _ => {}
        }
    }
    fn update(&mut self, stage: Stage, current: usize, total: usize) {
        if Self::tracks(stage) {
            self.segment_fraction = if total == 0 {
                0.0
            } else {
                current as f32 / total as f32
            };
            self.update_progress();
        }
    }
    fn finish(&mut self, stage: Stage) {
        if Self::tracks(stage) {
            self.finish_segment();
        }
    }
}

/// `LoggingLevelLoadListener.forSingleplayer`'s clock: the time the load
/// began, and when its progress is next logged; `None` once it closed.
#[derive(Debug, Default)]
enum LoadLog {
    #[default]
    Waiting,
    Open {
        start: Instant,
        next: Instant,
    },
    Closed,
}
impl LoadLog {
    /// The first stage starts the clock.
    fn start(&mut self, now: Instant) {
        if matches!(self, Self::Waiting) {
            *self = Self::Open {
                start: now,
                next: now,
            };
        }
    }
    /// Whether `update` logs the progress: every 500 ms.
    fn due(&mut self, now: Instant) -> bool {
        match self {
            Self::Open { next, .. } if now > *next => {
                *next += Duration::from_millis(500);
                true
            }
            _ => false,
        }
    }
    /// The last stage closes the log: how long the load took.
    fn close(&mut self, now: Instant) -> Option<u128> {
        match std::mem::replace(self, Self::Closed) {
            Self::Open { start, .. } => Some(now.duration_since(start).as_millis()),
            _ => None,
        }
    }
}

/// The integrated server's side of `LevelLoadTracker`: what its
/// `LevelLoadListener` reported (`serverProgress`, `hasProgress`) and the
/// chunk status map around the load focus (`ChunkLoadStatusView`), which the
/// server thread writes and the window's loading screen reads.
#[derive(Debug, Default)]
pub struct ServerLoadView {
    tracker: std::sync::Mutex<ProgressTracker>,
    log: std::sync::Mutex<LoadLog>,
    /// `serverStage != null`.
    has_progress: std::sync::atomic::AtomicBool,
    /// `statusView.get(x, z)` for x and z in `0..=2 * STATUS_RADIUS`.
    cells: std::sync::Mutex<Vec<Option<Status>>>,
}
impl ServerLoadView {
    /// `LevelLoadListener.start`.
    pub fn start(&self, stage: Stage, total_chunks: usize) {
        // `LoggingLevelLoadListener.start` announces the stages in the log; the
        // tracker ignores the global spawn's, so progress is unmoved. The
        // persistent chunks aren't announced: no caller knows their count.
        Self::lock(&self.log).start(Instant::now());
        match stage {
            Stage::PrepareGlobalSpawn => log::info!("Selecting global world spawn..."),
            Stage::LoadPlayerChunks => {
                log::info!("Loading {total_chunks} chunks for player spawn...");
            }
            _ => {}
        }
        Self::lock(&self.tracker).start(stage, total_chunks);
        // `serverStage = stage`, whatever the stage.
        self.has_progress
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }
    /// `LevelLoadListener.update`.
    pub fn update(&self, stage: Stage, current: usize, total: usize) {
        let progress = {
            let mut tracker = Self::lock(&self.tracker);
            tracker.update(stage, current, total);
            tracker.progress
        };
        if Self::lock(&self.log).due(Instant::now()) {
            let percent = (progress * 100.0).floor() as i32;
            let line =
                Text::translate("menu.preparingSpawn", &[Text::literal(percent.to_string())]);
            log::info!("{}", line.plain());
        }
    }
    /// `LevelLoadListener.finish`.
    pub fn finish(&self, stage: Stage) {
        Self::lock(&self.tracker).finish(stage);
        if stage == Stage::LoadPlayerChunks
            && let Some(ms) = Self::lock(&self.log).close(Instant::now())
        {
            log::info!("Time elapsed: {ms} ms");
        }
    }
    /// `LevelLoadTracker.hasProgress`.
    pub fn has_progress(&self) -> bool {
        self.has_progress.load(std::sync::atomic::Ordering::Relaxed)
    }
    /// `LevelLoadTracker.serverProgress`.
    pub fn server_progress(&self) -> f32 {
        Self::lock(&self.tracker).progress
    }
    /// The map `ChunkLoadStatusView.get` reads, replaced as a whole.
    pub fn set_status(&self, cells: Vec<Option<Status>>) {
        *Self::lock(&self.cells) = cells;
    }
    /// `ChunkLoadStatusView.get`.
    pub fn status(&self, x: i32, z: i32) -> Option<Status> {
        let diameter = (STATUS_RADIUS * 2 + 1) as usize;
        let (x, z) = (usize::try_from(x).ok()?, usize::try_from(z).ok()?);
        if x >= diameter || z >= diameter {
            return None;
        }
        Self::lock(&self.cells)
            .get(x * diameter + z)
            .copied()
            .flatten()
    }
    fn lock<T>(m: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
        m.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// `LevelLoadProgressTracker.get` once the server is prepared, with `ready`
/// of the player's 49 chunks loaded (no forced chunks to load first).
pub fn progress(ready: usize) -> f32 {
    let total = PREPARE_WEIGHT + PLAYER_CHUNKS;
    (PREPARE_WEIGHT + ready.min(PLAYER_CHUNKS)) as f32 / total as f32
}

/// `LevelLoadingScreen.tick`: the bar eases a fifth of the way each tick.
pub fn smooth(smoothed: f32, progress: f32) -> f32 {
    smoothed + (progress - smoothed) * 0.2
}

/// `ARGB.opaque` as the batch's RGBA.
pub const fn opaque(rgb: u32) -> u32 {
    0xFF00_0000 | (rgb & 0xFF) << 16 | (rgb & 0xFF00) | (rgb >> 16 & 0xFF)
}

/// `LevelLoadingScreen.extractRenderState` over its background: the text,
/// the progress bar and the chunk map, `status(x, z)` for x and z in
/// `0..=2 * STATUS_RADIUS` from the map's north-west corner.
pub fn draw(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    status: Option<&dyn Fn(i32, i32) -> Option<Status>>,
    progress: Option<f32>,
    style: &LevelLoadingStyle,
) {
    if let Some(background) = style.background {
        batch.fill(
            atlas,
            0.0,
            0.0,
            batch.width,
            batch.height,
            swap_red_blue(background),
        );
    }
    let (x_center, y_center) = ((batch.width as i32) / 2, (batch.height as i32) / 2);
    let text_top = match status {
        Some(status) => {
            // extractChunksForRendering(size 2, margin 0).
            let diameter = STATUS_RADIUS * 2 + 1;
            let start = (x_center - diameter, y_center - diameter);
            for x in 0..diameter {
                for z in 0..diameter {
                    let color = opaque(status(x, z).map_or(0, Status::color));
                    let (cx, cy) = (start.0 + x * 2, start.1 + z * 2);
                    batch.fill(atlas, cx as f32, cy as f32, 2.0, 2.0, color);
                }
            }
            y_center - STATUS_RADIUS * 2 - 9 * 3
        }
        None => y_center - 50,
    };
    let text = Text::translate("multiplayer.downloadingTerrain", &[]);
    let tw = atlas.font.width_text(&text) as i32;
    batch.text_styled(
        atlas,
        &text,
        (x_center - tw / 2) as f32,
        text_top as f32,
        u32::MAX,
        true,
    );
    if let Some(progress) = progress {
        // drawProgressBar(xCenter - 100, textTop + 12, 200, 2).
        let (left, top) = ((x_center - 100) as f32, (text_top + 9 + 3) as f32);
        batch.fill(
            atlas,
            left,
            top,
            200.0,
            2.0,
            swap_red_blue(style.bar_background),
        );
        let done = (progress * 200.0).round();
        batch.fill(atlas, left, top, done, 2.0, swap_red_blue(style.bar_fill));
    }
}

/// One solid piece of the overlay's logo: `[x, y, width, height]` on the GUI and its
/// ARGB color. The engine draws no logo of its own; the game supplies one.
pub type LogoFill = ([i32; 4], u32);

/// Multiply two ARGB colors channel by channel.
fn modulate(a: u32, b: u32) -> u32 {
    (0..4).fold(0, |out, i| {
        let (x, y) = ((a >> (i * 8)) & 0xFF, (b >> (i * 8)) & 0xFF);
        out | ((x * y + 127) / 255) << (i * 8)
    })
}

/// `LoadingOverlay.extractRenderState`'s logo on a GUI `w` x `h`: the left
/// half's corner, then each half's width and height.
pub fn logo_layout(w: f32, h: f32) -> (i32, i32, i32, i32) {
    let (w, h) = (f64::from(w), f64::from(h));
    let (content_x, logo_y) = ((w * 0.5) as i32, (h * 0.5) as i32);
    let logo_height = (w * 0.75).min(h) * 0.25;
    let half_height = (logo_height * 0.5) as i32;
    let half_width = (logo_height * 4.0 * 0.5) as i32;
    (
        content_x - half_width,
        logo_y - half_height,
        half_width,
        logo_height as i32,
    )
}

/// `GuiGraphicsExtractor.fill(x0, y0, x1, y1, color)`: the corners in either order.
fn fill_corners(batch: &mut HudBatch, atlas: &HudAtlas, [x0, y0, x1, y1]: [i32; 4], color: u32) {
    let (left, right) = (x0.min(x1), x0.max(x1));
    let (top, bottom) = (y0.min(y1), y0.max(y1));
    let (w, h) = ((right - left) as f32, (bottom - top) as f32);
    batch.fill(atlas, left as f32, top as f32, w, h, color);
}

/// The overlay's plain style: black, with no logo, in place of `LoadingOverlay`'s
/// Mojang logo on red. Colors are public ARGB.
pub fn stock_style() -> LoadingOverlayStyle {
    LoadingOverlayStyle::new(0xFF00_0000)
}

/// Convert between public ARGB and the HUD vertex's little-endian RGBA.
const fn swap_red_blue(color: u32) -> u32 {
    (color & 0xFF00_FF00) | (color & 0xFF) << 16 | (color >> 16 & 0xFF)
}

/// Startup and style previews draw immediately, without a reload's transitions:
/// background, the `logo` fills, the progress bar at 83.25% of the height, then
/// the stage text above it (`LoadingOverlay.extractRenderState`).
pub fn draw_loading_overlay_with_style(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    line: &str,
    progress: f32,
    style: &LoadingOverlayStyle,
    logo: &[LogoFill],
) {
    let half_width = draw_brand(batch, atlas, style, logo, 255, 255);
    draw_bar(batch, atlas, half_width, progress, style, 255, line);
}

const PORTAL_LINE_FALLBACK: u32 = 0xFF9A_86FF;

fn span(t: f32, start: f32, end: f32) -> f32 {
    if end <= start {
        return if t >= end { 1.0 } else { 0.0 };
    }
    ((t - start) / (end - start)).clamp(0.0, 1.0)
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

fn portal_z_clear(w: f32, h: f32, unit: f32) -> f32 {
    let cy = ((h as i32) / 2) as f32;
    let line_top = ((h as i32) / 2 - (unit as i32) / 2) as f32;
    let line_bottom = line_top + unit;
    let top_dist = (cy - line_top).max(1.0);
    let bot_dist = (line_bottom - cy).max(1.0);
    (cy / top_dist)
        .max((h - cy) / bot_dist)
        .max((w * 0.5) / (2.0 * unit))
        * 1.02
}

fn aperture_zoom(w: f32, h: f32, unit: f32, t: f32, start: f32, ease: Easing) -> f32 {
    let u = span(t, start, 1.0);
    if u <= 0.0 {
        1.0
    } else {
        portal_z_clear(w, h, unit).powf(ease.apply(u))
    }
}

/// Safe, bounded easing curves shared by built-in and future pack/mod transition specs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Easing {
    Linear,
    OutCubic,
    InOutQuad,
    InOutCubic,
}

impl Easing {
    pub fn apply(self, x: f32) -> f32 {
        let x = x.clamp(0.0, 1.0);
        match self {
            Self::Linear => x,
            Self::OutCubic => 1.0 - (1.0 - x).powi(3),
            Self::InOutQuad => {
                if x < 0.5 {
                    2.0 * x * x
                } else {
                    1.0 - (-2.0 * x + 2.0).powi(2) / 2.0
                }
            }
            Self::InOutCubic => {
                if x < 0.5 {
                    4.0 * x * x * x
                } else {
                    1.0 - (-2.0 * x + 2.0).powi(3) / 2.0
                }
            }
        }
    }
}

/// Phase timing bounds for a [`TransitionSpec`], in milliseconds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimingSpec {
    pub enter_ms: u32,
    pub min_total_ms: u32,
    pub wait_for_full_bar: bool,
    pub full_hold_ms: u32,
    pub bar_clear_ms: u32,
    pub exit_ms: u32,
}

impl TimingSpec {
    /// Clamp durations so no pack or mod spec can stall the loading overlay indefinitely.
    pub const fn validated(self) -> Self {
        const fn clamp_u32(v: u32, hi: u32) -> u32 {
            if v > hi { hi } else { v }
        }
        Self {
            enter_ms: clamp_u32(self.enter_ms, 1500),
            min_total_ms: clamp_u32(self.min_total_ms, 2000),
            wait_for_full_bar: self.wait_for_full_bar,
            full_hold_ms: clamp_u32(self.full_hold_ms, 500),
            bar_clear_ms: clamp_u32(self.bar_clear_ms, 1500),
            exit_ms: clamp_u32(self.exit_ms, 2000),
        }
    }
}

/// How the overlay backdrop enters and exits.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum BackdropSpec {
    /// Flat opacity fade with an optional starting floor (vanilla uses `0.15`).
    Fade {
        enter_start_ms: f32,
        enter_end_ms: f32,
        enter_floor: f32,
        enter_ease: Easing,
        exit_ease: Easing,
    },
    /// Full-screen fade-in with a horizon line; exits by fading the horizon line
    /// directly to see-through over the live world and parting the dark curtains
    /// above and below it at the same zoom factor as [`MarkSpec::VanishingZoom`].
    ApertureZoom {
        fade_in_ms: f32,
        enter_ease: Easing,
        horizon_fade_in_ms: f32,
        horizon_dissolve_end: f32,
        zoom_start: f32,
        exit_ease: Easing,
    },
}

/// How the overlay mark (logo / horizon pillars) enters and exits.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MarkSpec {
    /// Standard opacity fade in and out.
    Fade {
        enter_start_ms: f32,
        enter_end_ms: f32,
        enter_ease: Easing,
        exit_ease: Easing,
    },
    /// Approaches from the center vanishing point on enter, then zooms past the viewport
    /// edges glued to the horizon aperture on exit.
    VanishingZoom {
        approach_from: f32,
        approach_start_ms: f32,
        approach_end_ms: f32,
        alpha_start_ms: f32,
        alpha_end_ms: f32,
        approach_ease: Easing,
        exit_start: f32,
        exit_ease: Easing,
    },
}

/// How the progress bar fades in during enter and clears before exit.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BarSpec {
    pub enter_start_ms: f32,
    pub enter_end_ms: f32,
    pub enter_ease: Easing,
    pub clear_ease: Easing,
}

/// Declarative, bounded specification driving [`ReloadOverlay`] and [`ReloadFrame`].
/// Both vanilla's static fade and Horizon's kinetic transitions are expressed as data.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TransitionSpec {
    pub timing: TimingSpec,
    pub backdrop: BackdropSpec,
    pub mark: MarkSpec,
    pub bar: BarSpec,
}

impl TransitionSpec {
    /// Vanilla 26.4.1 `LoadingOverlay`: 500 ms linear enter with 15% backdrop floor,
    /// 1000 ms min hold, 1000 ms linear bar clear, 1000 ms linear exit.
    pub const fn static_vanilla() -> Self {
        Self {
            timing: TimingSpec {
                enter_ms: 500,
                min_total_ms: 1000,
                wait_for_full_bar: false,
                full_hold_ms: 0,
                bar_clear_ms: 1000,
                exit_ms: 1000,
            },
            backdrop: BackdropSpec::Fade {
                enter_start_ms: 0.0,
                enter_end_ms: 500.0,
                enter_floor: 0.15,
                enter_ease: Easing::Linear,
                exit_ease: Easing::Linear,
            },
            mark: MarkSpec::Fade {
                enter_start_ms: 0.0,
                enter_end_ms: 500.0,
                enter_ease: Easing::Linear,
                exit_ease: Easing::Linear,
            },
            bar: BarSpec {
                enter_start_ms: 0.0,
                enter_end_ms: 0.0,
                enter_ease: Easing::Linear,
                clear_ease: Easing::Linear,
            },
        }
    }

    /// Portal passthrough: unified full-screen fade-in, bar settle, and exit where
    /// the horizon line fades directly to see-through over the live world while
    /// curtains and pillars zoom outward locked together.
    pub const fn portal_passthrough() -> Self {
        Self {
            timing: TimingSpec {
                enter_ms: 350,
                min_total_ms: 680,
                wait_for_full_bar: true,
                full_hold_ms: 120,
                bar_clear_ms: 500,
                exit_ms: 1000,
            },
            backdrop: BackdropSpec::ApertureZoom {
                fade_in_ms: 350.0,
                enter_ease: Easing::OutCubic,
                horizon_fade_in_ms: 350.0,
                horizon_dissolve_end: 0.35,
                zoom_start: 0.15,
                exit_ease: Easing::InOutQuad,
            },
            mark: MarkSpec::VanishingZoom {
                approach_from: 1.0,
                approach_start_ms: 0.0,
                approach_end_ms: 350.0,
                alpha_start_ms: 0.0,
                alpha_end_ms: 350.0,
                approach_ease: Easing::OutCubic,
                exit_start: 0.15,
                exit_ease: Easing::InOutQuad,
            },
            bar: BarSpec {
                enter_start_ms: 0.0,
                enter_end_ms: 350.0,
                enter_ease: Easing::OutCubic,
                clear_ease: Easing::OutCubic,
            },
        }
    }

    /// Horizon's built-in default animated transition when `reloadAnimation` is enabled.
    pub const fn default_animated() -> Self {
        Self::portal_passthrough()
    }

    /// Variant tuned for standalone shader-pack compiles so fast toggles never stall
    /// on the resource-pack minimum hold floor.
    pub fn for_shader_compile(mut self) -> Self {
        self.timing.min_total_ms = self.timing.min_total_ms.min(self.timing.enter_ms);
        self.timing.full_hold_ms = 0;
        self.timing.wait_for_full_bar = false;
        self.timing.bar_clear_ms = self.timing.bar_clear_ms.min(350);
        self
    }

    /// Clamp timing and normalized float fields into safe bounds.
    pub fn validated(mut self) -> Self {
        self.timing = self.timing.validated();
        match &mut self.backdrop {
            BackdropSpec::Fade { enter_floor, .. } => {
                *enter_floor = enter_floor.clamp(0.0, 1.0);
            }
            BackdropSpec::ApertureZoom {
                fade_in_ms,
                horizon_fade_in_ms,
                horizon_dissolve_end,
                zoom_start,
                ..
            } => {
                *fade_in_ms = fade_in_ms.clamp(0.0, 1500.0);
                *horizon_fade_in_ms = horizon_fade_in_ms.clamp(0.0, 1500.0);
                *horizon_dissolve_end = horizon_dissolve_end.clamp(0.01, 1.0);
                *zoom_start = zoom_start.clamp(0.0, 0.90);
            }
        }
        if let MarkSpec::VanishingZoom {
            approach_from,
            exit_start,
            ..
        } = &mut self.mark
        {
            *approach_from = approach_from.clamp(0.05, 1.0);
            *exit_start = exit_start.clamp(0.0, 0.90);
        }
        self
    }
}

/// Lifecycle phase evaluated uniformly for every [`TransitionSpec`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum OverlayPhase {
    Enter { elapsed_ms: f32 },
    Hold,
    BarClear { t: f32 },
    Exit { t: f32 },
}

/// `LoadingOverlay` with fade-in enabled, driven by a data-defined [`TransitionSpec`].
pub struct ReloadOverlay {
    spec: TransitionSpec,
    started: Option<Instant>,
    full_at: Option<Instant>,
    finished: Option<Instant>,
    progress: f32,
    progress_floor: f32,
}

impl Default for ReloadOverlay {
    fn default() -> Self {
        Self::with_spec(TransitionSpec::static_vanilla())
    }
}

#[derive(Clone, Copy)]
pub struct ReloadFrame {
    pub progress: f32,
    pub background_alpha: u8,
    pub logo_alpha: u8,
    pub bar_alpha: Option<u8>,
    pub phase: OverlayPhase,
    spec: TransitionSpec,
}

impl ReloadOverlay {
    pub fn with_spec(spec: TransitionSpec) -> Self {
        Self {
            spec: spec.validated(),
            started: None,
            full_at: None,
            finished: None,
            progress: 0.0,
            progress_floor: 0.0,
        }
    }

    /// Continues an already-active overlay under a new [`TransitionSpec`] without
    /// replaying its enter phase or letting the progress bar move backwards.
    pub fn continue_with_spec(&mut self, spec: TransitionSpec) {
        self.spec = spec.validated();
        self.finished = None;
        self.full_at = None;
        self.progress_floor = self.progress.clamp(0.0, 0.95);
    }

    pub fn is_finished(&self) -> bool {
        self.finished.is_some()
    }

    /// Milliseconds elapsed since this overlay's first frame (0 before the first frame).
    pub fn elapsed_ms(&self, now: Instant) -> f32 {
        self.started.map_or(0.0, |start| {
            now.duration_since(start).as_secs_f32() * 1000.0
        })
    }

    /// Milliseconds elapsed since the underlying work completed, or `None` while still running.
    pub fn finishing_ms(&self, now: Instant) -> Option<f32> {
        self.finished
            .map(|end| now.duration_since(end).as_secs_f32() * 1000.0)
    }

    /// Last vanilla-smoothed progress value in `0..=1`.
    pub fn smoothed_progress(&self) -> f32 {
        self.progress
    }

    /// `LoadingOverlay.isReadyToFadeOut`: measured from the first draw, not worker launch.
    pub fn ready_to_finish(&self, now: Instant) -> bool {
        if !self.ready_to_finish_partial(now) {
            return false;
        }
        let timing = self.spec.timing;
        if timing.wait_for_full_bar {
            return self.full_at.is_some_and(|full| {
                now.duration_since(full) >= Duration::from_millis(u64::from(timing.full_hold_ms))
            });
        }
        true
    }

    /// Readiness check that ignores `wait_for_full_bar`, used when a worker fails early
    /// so recovery never stalls waiting for 100% progress.
    pub fn ready_to_finish_partial(&self, now: Instant) -> bool {
        if self.finished.is_some() {
            return false;
        }
        let Some(start) = self.started else {
            return false;
        };
        now.duration_since(start) >= Duration::from_millis(u64::from(self.spec.timing.min_total_ms))
    }

    /// `LoadingOverlay.tick`: the completion callback runs before the exit sequence starts.
    pub fn finish(&mut self, now: Instant) {
        self.finished = Some(now);
    }

    pub fn complete(&self, now: Instant) -> bool {
        let total = u64::from(self.spec.timing.bar_clear_ms) + u64::from(self.spec.timing.exit_ms);
        self.finished
            .is_some_and(|end| now.duration_since(end) >= Duration::from_millis(total))
    }

    /// `LoadingOverlay.update` and `extractRenderState`, once per draw. The bar eases by
    /// `1 - 0.85^delta_ticks` of the way to the actual progress, `delta_ticks` being the
    /// real time since the previous frame in 50 ms ticks (`DeltaTracker.getRealtimeDeltaTicks`).
    pub fn frame(&mut self, now: Instant, actual: f32, delta_ticks: f32) -> ReloadFrame {
        let start = *self.started.get_or_insert(now);
        let elapsed = |at| now.duration_since(at).as_millis() as f32;
        // `DeltaTracker.Timer.getRealtimeDeltaTicks` reads a gap over 7 ticks (a hitch) as half a tick.
        let delta_ticks = if delta_ticks > 7.0 { 0.5 } else { delta_ticks };
        // The float 0.85F, widened as the double `Math.pow` takes.
        let ease =
            1.0 - horizon_core::jmath::pow(f64::from(0.85_f32), f64::from(delta_ticks)) as f32;
        let mapped_actual = lerp(self.progress_floor, 1.0, actual.clamp(0.0, 1.0));
        self.progress = (self.progress + ease * (mapped_actual - self.progress)).clamp(0.0, 1.0);
        if self.spec.timing.wait_for_full_bar && actual >= 1.0 && self.progress >= 0.988 {
            self.progress = 1.0;
            self.full_at.get_or_insert(now);
        }

        let spec = self.spec;
        let phase = match self.finished {
            None => {
                let enter_ms = elapsed(start);
                if enter_ms < spec.timing.enter_ms as f32 {
                    OverlayPhase::Enter {
                        elapsed_ms: enter_ms,
                    }
                } else {
                    OverlayPhase::Hold
                }
            }
            Some(end) => {
                let ms = elapsed(end);
                let clear_ms = spec.timing.bar_clear_ms as f32;
                let exit_ms = spec.timing.exit_ms as f32;
                if ms < clear_ms {
                    OverlayPhase::BarClear {
                        t: span(ms, 0.0, clear_ms),
                    }
                } else {
                    OverlayPhase::Exit {
                        t: span(ms - clear_ms, 0.0, exit_ms),
                    }
                }
            }
        };

        let background_alpha = eval_backdrop_alpha(&spec.backdrop, phase);
        let logo_alpha = eval_mark_alpha(&spec.mark, phase);
        let bar_alpha = eval_bar_alpha(&spec.bar, phase);

        ReloadFrame {
            progress: self.progress,
            background_alpha,
            logo_alpha,
            bar_alpha,
            phase,
            spec,
        }
    }
}

fn eval_backdrop_alpha(backdrop: &BackdropSpec, phase: OverlayPhase) -> u8 {
    match (*backdrop, phase) {
        (
            BackdropSpec::Fade {
                enter_start_ms,
                enter_end_ms,
                enter_floor,
                enter_ease,
                ..
            },
            OverlayPhase::Enter { elapsed_ms },
        ) => {
            let t = enter_ease.apply(span(elapsed_ms, enter_start_ms, enter_end_ms));
            (f64::from(t).max(f64::from(enter_floor)) * 255.0).ceil() as u8
        }
        (BackdropSpec::Fade { exit_ease, .. }, OverlayPhase::Exit { t }) => {
            let a = 1.0 - exit_ease.apply(t);
            (a * 255.0).ceil() as u8
        }
        (
            BackdropSpec::ApertureZoom {
                fade_in_ms,
                enter_ease,
                ..
            },
            OverlayPhase::Enter { elapsed_ms },
        ) => {
            let t = enter_ease.apply(span(elapsed_ms, 0.0, fade_in_ms));
            if t >= 1.0 {
                255
            } else {
                (t * 255.0).round() as u8
            }
        }
        (BackdropSpec::ApertureZoom { .. }, OverlayPhase::Exit { .. }) => 0,
        (_, OverlayPhase::Hold | OverlayPhase::BarClear { .. }) => 255,
    }
}

fn eval_mark_alpha(mark: &MarkSpec, phase: OverlayPhase) -> u8 {
    match (*mark, phase) {
        (
            MarkSpec::Fade {
                enter_start_ms,
                enter_end_ms,
                enter_ease,
                ..
            },
            OverlayPhase::Enter { elapsed_ms },
        ) => (enter_ease.apply(span(elapsed_ms, enter_start_ms, enter_end_ms)) * 255.0) as u8,
        (MarkSpec::Fade { exit_ease, .. }, OverlayPhase::Exit { t }) => {
            ((1.0 - exit_ease.apply(t)) * 255.0) as u8
        }
        (
            MarkSpec::VanishingZoom {
                alpha_start_ms,
                alpha_end_ms,
                approach_ease,
                ..
            },
            OverlayPhase::Enter { elapsed_ms },
        ) => (approach_ease.apply(span(elapsed_ms, alpha_start_ms, alpha_end_ms)) * 255.0).round()
            as u8,
        (_, OverlayPhase::Hold | OverlayPhase::BarClear { .. } | OverlayPhase::Exit { .. }) => 255,
    }
}

fn eval_bar_alpha(bar: &BarSpec, phase: OverlayPhase) -> Option<u8> {
    match phase {
        OverlayPhase::Enter { elapsed_ms } => {
            let t = bar
                .enter_ease
                .apply(span(elapsed_ms, bar.enter_start_ms, bar.enter_end_ms));
            Some((t * 255.0).round() as u8)
        }
        OverlayPhase::Hold => Some(255),
        OverlayPhase::BarClear { t } => {
            Some(((1.0 - bar.clear_ease.apply(t)) * 255.0).round() as u8)
        }
        OverlayPhase::Exit { .. } => None,
    }
}

impl ReloadFrame {
    /// Whether this frame completely covers the screen behind it, allowing the engine
    /// to skip preparing the world and HUD underneath. Flips false during the tail of
    /// `BarClear` so the first shaded world frame warms up invisibly before `Exit`.
    pub fn is_opaque(&self, style: &LoadingOverlayStyle) -> bool {
        if matches!(self.phase, OverlayPhase::BarClear { t } if t >= 0.80) {
            return false;
        }
        self.background_alpha == 255 && style.background >> 24 == 255
    }

    pub fn draw(
        &self,
        batch: &mut HudBatch,
        atlas: &HudAtlas,
        style: &LoadingOverlayStyle,
        logo: &[LogoFill],
    ) {
        self.draw_with_line(batch, atlas, style, logo, "");
    }

    pub fn draw_with_line(
        &self,
        batch: &mut HudBatch,
        atlas: &HudAtlas,
        style: &LoadingOverlayStyle,
        logo: &[LogoFill],
        line: &str,
    ) {
        let (w, h) = (batch.width, batch.height);
        let (_, _, half_width, logo_height) = logo_layout(w, h);
        let cx = ((w as i32) / 2) as f32;
        let cy = ((h as i32) / 2) as f32;
        let unit = (logo_height / 6).max(1) as f32;
        let line_top = ((h as i32) / 2 - (unit as i32) / 2) as f32;
        let line_bottom = line_top + unit;
        let is_line = |fill: &LogoFill| fill.0[2] >= w as i32 - 2;
        let line_color = logo
            .iter()
            .find(|f| is_line(f))
            .map_or(PORTAL_LINE_FALLBACK, |(_, c)| *c);

        // Backdrop (no dark fill behind the horizon slit during Exit if ApertureZoom).
        match (self.spec.backdrop, self.phase) {
            (
                BackdropSpec::ApertureZoom {
                    horizon_dissolve_end,
                    zoom_start,
                    exit_ease,
                    ..
                },
                OverlayPhase::Exit { t },
            ) => {
                let zoom = aperture_zoom(w, h, unit, t, zoom_start, exit_ease);
                let top_edge = cy - (cy - line_top) * zoom;
                let bot_edge = cy + (line_bottom - cy) * zoom;
                let bg = faded(style.background, 255);
                if top_edge > 0.0 {
                    batch.fill(atlas, 0.0, 0.0, w, top_edge, bg);
                }
                if bot_edge < h {
                    batch.fill(atlas, 0.0, bot_edge, w, h - bot_edge, bg);
                }
                let bar_fade = 1.0 - Easing::InOutQuad.apply(span(t, 0.0, horizon_dissolve_end));
                if bar_fade > 0.001 {
                    draw_styled_rect(
                        batch,
                        atlas,
                        style,
                        [0.0, top_edge, w, bot_edge - top_edge],
                        line_color,
                        (bar_fade * 255.0).round() as u8,
                    );
                }
            }
            _ => {
                batch.fill(
                    atlas,
                    0.0,
                    0.0,
                    w,
                    h,
                    faded(style.background, self.background_alpha),
                );
            }
        }

        // Mark (pillars/reflections + horizon line).
        let horizon_alpha = match (self.spec.backdrop, self.phase) {
            (
                BackdropSpec::ApertureZoom {
                    horizon_fade_in_ms,
                    enter_ease,
                    ..
                },
                OverlayPhase::Enter { elapsed_ms },
            ) => {
                (enter_ease.apply(span(elapsed_ms, 0.0, horizon_fade_in_ms)) * 255.0).round() as u8
            }
            (BackdropSpec::ApertureZoom { .. }, OverlayPhase::Exit { .. }) => 0,
            _ => self.logo_alpha,
        };
        let mark_zoom = match (self.spec.mark, self.phase) {
            (
                MarkSpec::VanishingZoom {
                    approach_from,
                    approach_start_ms,
                    approach_end_ms,
                    approach_ease,
                    ..
                },
                OverlayPhase::Enter { elapsed_ms },
            ) => lerp(
                approach_from,
                1.0,
                approach_ease.apply(span(elapsed_ms, approach_start_ms, approach_end_ms)),
            ),
            (
                MarkSpec::VanishingZoom {
                    exit_start,
                    exit_ease,
                    ..
                },
                OverlayPhase::Exit { t },
            ) => aperture_zoom(w, h, unit, t, exit_start, exit_ease),
            _ => 1.0,
        };

        if self.logo_alpha != 0 {
            for fill in logo.iter().filter(|f| !is_line(f)) {
                let ([x, y, rw, rh], color) = *fill;
                let rect = [
                    cx + (x as f32 - cx) * mark_zoom,
                    cy + (y as f32 - cy) * mark_zoom,
                    rw as f32 * mark_zoom,
                    rh as f32 * mark_zoom,
                ];
                draw_styled_rect(batch, atlas, style, rect, color, self.logo_alpha);
            }
        }
        if horizon_alpha != 0 {
            for fill in logo.iter().filter(|f| is_line(f)) {
                let ([x, y, rw, rh], color) = *fill;
                draw_styled_rect(
                    batch,
                    atlas,
                    style,
                    [x as f32, y as f32, rw as f32, rh as f32],
                    color,
                    horizon_alpha,
                );
            }
        }

        if let Some(alpha) = self.bar_alpha {
            draw_bar(batch, atlas, half_width, self.progress, style, alpha, line);
        }
    }
}

fn draw_styled_rect(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    style: &LoadingOverlayStyle,
    rect: [f32; 4],
    color: u32,
    alpha: u8,
) {
    if alpha == 0 || rect[2] <= 0.0 || rect[3] <= 0.0 {
        return;
    }
    let mut emit = |tint: u32, blend| {
        batch.fill_native(atlas, rect, faded(modulate(color, tint), alpha), blend);
    };
    match &style.logo {
        LoadingOverlayLogo::Original => emit(u32::MAX, Blend::Alpha),
        LoadingOverlayLogo::Hidden => {}
        LoadingOverlayLogo::Tint(tint) => emit(*tint, Blend::Alpha),
        LoadingOverlayLogo::ChannelDeltas { darken, lighten } => {
            if darken >> 24 != 0 {
                emit(*darken, Blend::AlphaSubtract);
            }
            if lighten >> 24 != 0 {
                emit(*lighten, Blend::AlphaAdd);
            }
        }
    }
}

// Preserve the straight alpha of a mod's colors under the overlay's animation.
fn faded(color: u32, alpha: u8) -> u32 {
    let opacity = (color >> 24) * u32::from(alpha) / 255;
    swap_red_blue(color & 0x00ff_ffff | opacity << 24)
}

/// `LoadingOverlay.extractRenderState`: draw the backdrop and the `logo` fills,
/// returning the logo area's half-width for the progress bar.
fn draw_brand(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    style: &LoadingOverlayStyle,
    logo: &[LogoFill],
    background_alpha: u8,
    logo_alpha: u8,
) -> i32 {
    let (w, h) = (batch.width, batch.height);
    batch.fill(
        atlas,
        0.0,
        0.0,
        w,
        h,
        faded(style.background, background_alpha),
    );
    let (_, _, half_width, _) = logo_layout(w, h);
    if logo_alpha != 0 {
        // Native fills record one run under `blend`; a pack's `core/gui` would add a second.
        for &([x, y, rw, rh], color) in logo {
            let rect = [x as f32, y as f32, rw as f32, rh as f32];
            draw_styled_rect(batch, atlas, style, rect, color, logo_alpha);
        }
    }
    half_width
}

/// `LoadingOverlay.extractProgressBar`: the bar at 83.25% of the height.
fn draw_bar(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    half_width: i32,
    progress: f32,
    style: &LoadingOverlayStyle,
    alpha: u8,
    line: &str,
) {
    let (w, h) = (batch.width, batch.height);
    let bar_y = (f64::from(h) * 0.8325) as i32;
    let x_center = (w as i32) / 2;
    let [x0, y0, x1, y1] = [
        x_center - half_width,
        bar_y - 5,
        x_center + half_width,
        bar_y + 5,
    ];
    let filled = (((x1 - x0) - 2) as f32 * progress.clamp(0.0, 1.0)).ceil() as i32;
    if let Some(background) = style.bar_background
        && x1 - x0 > 2
    {
        fill_corners(
            batch,
            atlas,
            [x0 + 1, y0 + 1, x1 - 1, y1 - 1],
            faded(background, alpha),
        );
    }
    fill_corners(
        batch,
        atlas,
        [x0 + 2, y0 + 2, x0 + filled, y1 - 2],
        faded(style.bar_fill, alpha),
    );
    let border = faded(style.bar_border, alpha);
    fill_corners(batch, atlas, [x0 + 1, y0, x1 - 1, y0 + 1], border);
    fill_corners(batch, atlas, [x0 + 1, y1, x1 - 1, y1 - 1], border);
    fill_corners(batch, atlas, [x0, y0, x0 + 1, y1], border);
    fill_corners(batch, atlas, [x1, y0, x1 - 1, y1], border);
    if line.is_empty() {
        return;
    }
    let text = Text::literal(line);
    let tw = atlas.font.width_text(&text) as i32;
    let text_top = (y0 - 9 - 3) as f32;
    batch.text_styled(
        atlas,
        &text,
        (x_center - tw / 2) as f32,
        text_top,
        faded(u32::MAX, alpha),
        true,
    );
}

#[cfg(test)]
#[test]
#[ignore = "requires a software Vulkan adapter"]
fn styled_loading_overlay_blends_the_logo_fills_on_gpu() {
    use crate::{gfx::entity_pixel_test::render_hud, resource_source::ResourceSource};
    use std::fs;

    // A pack that still ships Mojang's logo: the overlay must not draw it.
    let dir = tempfile::tempdir().unwrap();
    let title = dir.path().join("assets/minecraft/textures/gui/title");
    fs::create_dir_all(&title).unwrap();
    let file = fs::File::create(title.join("mojangstudios.png")).unwrap();
    let mut encoder = png::Encoder::new(file, 120, 120);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().unwrap();
    let mut texels = [200, 100, 50, 128].repeat(120 * 60);
    texels.extend([100, 200, 250, 255].repeat(120 * 60));
    writer.write_image_data(&texels).unwrap();
    writer.finish().unwrap();
    let atlas = HudAtlas::build(&ResourceSource::directory(dir.path().to_owned())).unwrap();
    assert!(atlas.sprites.contains_key("gui/title/mojangstudios"));

    let size = [320, 240];
    let assert_pixel = |pixels: &[u8], x: usize, y: usize, expected: [u8; 4]| {
        let offset = (y * size[0] as usize + x) * 4;
        let rgba = &pixels[offset..offset + 4];
        assert!(
            rgba.iter().zip(expected).all(|(&a, b)| a.abs_diff(b) <= 1),
            "pixel ({x}, {y}): got {rgba:?}, expected {expected:?}"
        );
    };
    let mut styled = HudBatch::scratch(size);
    let mut style = LoadingOverlayStyle::new(0xFF18_648C);
    style.bar_background = Some(0xFF30_4050);
    style.bar_fill = 0xFFA0_B0C0;
    style.bar_border = 0xFF01_0203;
    style.logo = LoadingOverlayLogo::ChannelDeltas {
        darken: 0xC0FF_80C8,
        lighten: 0x80A0_C85A,
    };
    // A stem-like fill and a translucent one, in the mark's colors.
    let logo = [
        ([120, 75, 20, 40], 0xFFEC_EDF3),
        ([120, 125, 20, 40], 0x5CEC_EDF3),
    ];
    draw_loading_overlay_with_style(&mut styled, &atlas, "", 0.5, &style, &logo);
    let pixels = render_hud(&styled, &atlas, size).expect("styled overlay software Vulkan draw");
    // Each pass scales the color delta by the fill's color, its alpha, and delta alpha.
    // On the opaque fill, red and blue darken to zero before the lighten pass adds to them.
    assert_pixel(&pixels, 130, 95, [74, 104, 43, 255]);
    assert_pixel(&pixels, 5, 5, [24, 100, 140, 255]);
    assert_pixel(&pixels, 60, 100, [24, 100, 140, 255]);
    assert_pixel(&pixels, 200, 199, [48, 64, 80, 255]);
    assert_pixel(&pixels, 100, 199, [160, 176, 192, 255]);
    assert_pixel(&pixels, 200, 194, [1, 2, 3, 255]);

    let mut plain = HudBatch::scratch(size);
    draw_loading_overlay_with_style(&mut plain, &atlas, "", 0.5, &stock_style(), &logo);
    let pixels = render_hud(&plain, &atlas, size).expect("stock overlay software Vulkan draw");
    assert_pixel(&pixels, 130, 95, [236, 237, 243, 255]);
    assert_pixel(&pixels, 130, 145, [85, 86, 88, 255]);
    // Where Mojang's logo was, only the background shows.
    assert_pixel(&pixels, 60, 100, [0, 0, 0, 255]);
    assert_pixel(&pixels, 5, 5, [0, 0, 0, 255]);
    assert_pixel(&pixels, 200, 199, [0, 0, 0, 255]);
    assert_pixel(&pixels, 100, 199, [255; 4]);
    assert_pixel(&pixels, 200, 194, [255; 4]);

    let mut overlay = ReloadOverlay::default();
    let start = Instant::now();
    let mut reload = HudBatch::scratch(size);
    reload.fill(&atlas, 0.0, 0.0, 320.0, 240.0, 0xff00_0000);
    overlay
        // A frame of 0.3156 ticks (about 63 fps) eases 1 - 0.85^t = 5%.
        .frame(start, 1.0, 0.31561)
        .draw(&mut reload, &atlas, &style, &logo);
    let pixels = render_hud(&reload, &atlas, size).expect("reload over the previous screen");
    // First frame: 39/255 background, no logo, opaque bar eased to 5%.
    assert_pixel(&pixels, 130, 95, [4, 15, 21, 255]);
    assert_pixel(&pixels, 50, 199, [160, 176, 192, 255]);
    assert_pixel(&pixels, 52, 199, [48, 64, 80, 255]);
    let pixels = pixels.as_chunks::<4>().0;
    for pixel in &pixels[180 * 320..194 * 320] {
        assert_eq!(pixel, &pixels[0], "no stage text above the bar");
    }
}

/// Mods' startup bars under the stage bar, newest first, each with its label above it, as many
/// as fit and at most four; and their lines in the top left corner (NeoForge's
/// `StartupNotificationManager`). Labels and lines are cut to one line.
pub fn draw_mod_progress(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    bars: &[(String, f32)],
    lines: &[String],
) {
    let (w, h) = (batch.width, batch.height);
    let (_, _, half_width, _) = logo_layout(w, h);
    let x_center = (w as i32) / 2;
    let white = u32::MAX;
    let track = crate::hud::rgba(255, 255, 255, 64);
    // Under the stage bar's bottom edge: a 9 px label and a 3 px bar for each mod bar.
    let mut top = (f64::from(h) * 0.8325) as i32 + 8;
    for (label, done) in bars.iter().take(4) {
        if top + 13 > h as i32 {
            break;
        }
        let label = crate::hud_kit::fit::ellipsize(atlas, label, (2 * half_width) as f32);
        let text = Text::literal(label.into_owned());
        let tw = atlas.font.width_text(&text) as i32;
        let left = (x_center - tw / 2) as f32;
        batch.text_styled(atlas, &text, left, top as f32, white, true);
        let [x0, y0, x1, y1] = [
            x_center - half_width,
            top + 10,
            x_center + half_width,
            top + 13,
        ];
        let filled = ((x1 - x0) as f32 * done.clamp(0.0, 1.0)).ceil() as i32;
        fill_corners(batch, atlas, [x0, y0, x1, y1], track);
        fill_corners(batch, atlas, [x0, y0, x0 + filled, y1], white);
        top += 16;
    }
    for (row, line) in lines.iter().enumerate() {
        let line = crate::hud_kit::fit::ellipsize(atlas, line, w - 8.0);
        let top = 4.0 + row as f32 * 10.0;
        batch.text_styled(
            atlas,
            &Text::literal(line.into_owned()),
            4.0,
            top,
            white,
            true,
        );
    }
}

/// The startup loading screen: the stage's line and a progress bar, centred
/// like `LevelLoadingScreen`'s text and bar.
pub fn draw_progress(batch: &mut HudBatch, atlas: &HudAtlas, line: &str, progress: f32) {
    let (x_center, y_center) = ((batch.width as i32) / 2, (batch.height as i32) / 2);
    let text_top = y_center - 50;
    let text = Text::literal(line);
    let tw = atlas.font.width_text(&text) as i32;
    batch.text_styled(
        atlas,
        &text,
        (x_center - tw / 2) as f32,
        text_top as f32,
        u32::MAX,
        true,
    );
    let (left, top) = ((x_center - 100) as f32, (text_top + 9 + 3) as f32);
    batch.fill(atlas, left, top, 200.0, 2.0, opaque(0));
    let done = (progress.clamp(0.0, 1.0) * 200.0).round();
    batch.fill(atlas, left, top, done, 2.0, opaque(0x00FF00));
}

/// `ConnectScreen`'s Cancel button corner on a GUI `w` x `h`:
/// (width / 2 - 100, height / 4 + 120 + 12), 200 x 20.
pub fn connect_cancel(w: f32, h: f32) -> (f32, f32) {
    ((w / 2.0).trunc() - 100.0, (h / 4.0).trunc() + 132.0)
}

/// `ConnectScreen.extractRenderState` over the menu background: the status
/// centred at (width / 2, height / 2 - 50) and, while the connection can
/// still be cancelled, Cancel.
pub fn draw_connecting(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    status: &Text,
    cursor: (f32, f32),
    cancel: bool,
) {
    let (w, h) = (batch.width, batch.height);
    crate::ui::menu_background(batch, atlas, 0.0, 0.0, w, h, false);
    centered_line(
        batch,
        atlas,
        status,
        (w as i32) / 2,
        (h as i32) / 2 - 50,
        u32::MAX,
    );
    if cancel {
        let (x, y) = connect_cancel(w, h);
        let hover = crate::ui::hovered(cursor, x, y, 200.0, 20.0);
        let label = Text::translate("gui.cancel", &[]);
        crate::ui::button(batch, atlas, x, y, 200.0, 20.0, &label, true, hover);
    }
}

/// `FileFixerProgressScreen`'s Cancel button corner on a GUI `w` x `h`:
/// ((width - 200) / 2, height / 2 + 100), 200 x 20.
pub fn file_fixer_cancel(w: f32, h: f32) -> (f32, f32) {
    (((w as i32 - 200) / 2) as f32, (h as i32 / 2 + 100) as f32)
}

/// `GuiGraphicsExtractor.centeredText`'s x: `x - font.width/2` in Java
/// int arithmetic, which truncates toward zero like Rust's `i32` division.
fn centered_x(x_center: i32, text_width: i32) -> i32 {
    x_center - text_width / 2
}

/// `GuiGraphicsExtractor.centeredText` with the screen's grey (`-6250336`) or white.
fn centered_line(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    text: &Text,
    x_center: i32,
    y: i32,
    color: u32,
) {
    let tw = atlas.font.width_text(text) as i32;
    batch.text_styled(
        atlas,
        text,
        centered_x(x_center, tw) as f32,
        y as f32,
        color,
        true,
    );
}

/// `FileFixerProgressScreen.extractProgressBar`.
fn file_fixer_bar(batch: &mut HudBatch, atlas: &HudAtlas, x_center: i32, y: i32, progress: f32) {
    let left = x_center - 100;
    batch.fill(atlas, left as f32, y as f32, 200.0, 2.0, opaque(0));
    batch.fill(
        atlas,
        left as f32,
        y as f32,
        (progress * 200.0).round(),
        2.0,
        opaque(0x00FF00),
    );
}

/// `FileFixerProgressScreen.extractRenderState` (with `extractProgress`,
/// `extractProgressBar`, `extractFileStats`, `extractFileFixerCount`,
/// `extractTypeText`, `extractTypeProgress` and `extractScanning`) over the menu background: the
/// title, then either the scanning line or the running fixer's bar, the
/// totals, the stage, the type's label and its bar and percentage; and
/// Cancel, inactive once pressed.
pub fn draw_file_fixer(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    progress: &horizon_world::datafix::progress::UpgradeProgress,
    cursor: (f32, f32),
) {
    const GREY: u32 = 0xFFA0_A0A0;
    let (w, h) = (batch.width, batch.height);
    crate::ui::menu_background(batch, atlas, 0.0, 0.0, w, h, false);
    let (x_center, y_center) = ((w as i32) / 2, (h as i32) / 2);
    let text_top = y_center - 50;
    centered_line(
        batch,
        atlas,
        &Text::translate("upgradeWorld.title", &[]),
        x_center,
        text_top,
        u32::MAX,
    );
    let total = progress.total_file_fix_stats();
    if total.total_operations() > 0 {
        let of_type = progress.type_file_fix_stats();
        let running = progress.running_file_fixer_stats();
        let mut y = text_top + 9 + 3;
        file_fixer_bar(batch, atlas, x_center, y, running.progress());
        y += 7;
        // extractFileStats
        let converted = Text::tr(
            "upgradeWorld.info.converted",
            &[&total.finished_operations()],
        );
        centered_line(batch, atlas, &converted, x_center, y, GREY);
        let sum = Text::tr("upgradeWorld.info.total", &[&total.total_operations()]);
        centered_line(batch, atlas, &sum, x_center, y + 9 + 3, GREY);
        y += 9 * 2 + 6;
        // extractFileFixerCount
        let stage = Text::tr(
            "upgradeWorld.info.file_fix_stage",
            &[&running.finished_operations(), &running.total_operations()],
        );
        centered_line(batch, atlas, &stage, x_center, y, GREY);
        y += 9 + 30 - 5;
        // extractTypeText
        if let Some(ty) = progress.upgrade_type() {
            let label = Text::translate(&ty.label_key(), &[]);
            centered_line(batch, atlas, &label, x_center, y, GREY);
        }
        y += 9 + 3;
        file_fixer_bar(batch, atlas, x_center, y, of_type.progress());
        y += 7;
        // extractTypeProgress: Mth.floor(progress * 100)
        let percent = (of_type.progress() * 100.0).floor() as i32;
        let text = Text::tr("upgradeWorld.progress.percentage", &[&percent]);
        centered_line(batch, atlas, &text, x_center, y, GREY);
    } else {
        // extractScanning
        let scanning = Text::translate("upgradeWorld.info.scanning", &[]);
        centered_line(batch, atlas, &scanning, x_center, text_top + 9 + 3, GREY);
    }
    let (x, y) = file_fixer_cancel(w, h);
    let active = !progress.is_canceled();
    let hover = crate::ui::hovered(cursor, x, y, 200.0, 20.0);
    let label = Text::translate("gui.cancel", &[]);
    crate::ui::button(batch, atlas, x, y, 200.0, 20.0, &label, active, hover);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hidden_screen_lasts_one_load_and_changes_nothing_else() {
        let mut load = LevelLoadTracker::new(0);
        load.hide_screen();
        assert!(!load.screen_hidden(), "nothing to hide");
        load.start_client_load(10, Reason::Other);
        let mut shown = load;
        load.hide_screen();
        assert!(load.screen_hidden() && load.is_active());
        assert!(load.needs_load_packets(false));
        load.loading_packets_received();
        shown.loading_packets_received();
        assert_eq!(load.wants_player_section(), shown.wants_player_section());
        load.finish();
        assert!(!load.screen_hidden());
        load.start_client_load(20, Reason::NetherPortal);
        assert!(!load.screen_hidden());
    }

    #[test]
    fn mod_bars_draw_under_the_stage_bar_at_most_four() {
        let atlas = crate::hud::test_atlas();
        let drawn = |bars: usize, lines: &[String]| {
            let mut batch = HudBatch::scratch([854, 4000]);
            let bars: Vec<_> = (0..bars).map(|i| (format!("bar {i}"), 0.5)).collect();
            draw_mod_progress(&mut batch, &atlas, &bars, lines);
            batch.vertices.len()
        };
        assert_eq!(drawn(0, &[]), 0);
        assert!(drawn(1, &[]) > 0);
        assert!(drawn(2, &[]) > drawn(1, &[]));
        // A fifth bar at once is not drawn.
        assert_eq!(drawn(5, &[]), drawn(4, &[]));
        // A short screen draws only the bars that fit.
        let mut batch = HudBatch::scratch([854, 480]);
        let bars = vec![("bar".to_owned(), 1.0); 4];
        draw_mod_progress(&mut batch, &atlas, &bars, &[]);
        let bottom = batch.vertices.iter().map(|v| v.pos[1]).fold(0.0, f32::max);
        assert!(bottom <= batch.height, "{bottom} > {}", batch.height);
    }

    #[test]
    fn the_logo_area_is_a_quarter_of_the_shorter_side_and_four_times_as_wide() {
        // 320x240: min(240, 240) / 4 = 60 high, two halves of 120.
        assert_eq!(logo_layout(320.0, 240.0), (40, 90, 120, 60));
        // A tall frame sizes the logo by three quarters of its width.
        assert_eq!(logo_layout(400.0, 500.0), (50, 213, 150, 75));
    }

    #[test]
    fn progress_weighs_the_prepared_server_and_the_player_chunks() {
        assert_eq!(progress(0), 10.0 / 59.0);
        assert_eq!(progress(49), 1.0);
        assert_eq!(progress(100), 1.0);
        let eased = smooth(0.0, 1.0);
        assert_eq!(eased, 0.2);
        assert!((smooth(eased, 1.0) - 0.36).abs() < 1e-6);
    }

    #[test]
    fn centred_text_x_divides_the_width_before_subtracting() {
        // Vanilla oracle, `GuiGraphicsExtractor.centeredText`:
        // `x - font.width(text) / 2` with Java int division (toward zero).
        // An odd width therefore sits one pixel right of `((x*2 - width) / 2)`:
        // a 100-wide screen centred on a 7-wide status starts at 47, not 46.
        assert_eq!(centered_x(50, 7), 47);
        assert_eq!(centered_x(50, 8), 46);
        assert_eq!(centered_x(213, 7), 210);
        assert_eq!(centered_x(0, 7), -3);
        assert_eq!(centered_x(0, -7), 3);
        assert_eq!(centered_x(-50, 7), -53);
    }

    #[test]
    fn file_fixer_cancel_sits_below_the_centre() {
        assert_eq!(file_fixer_cancel(427.0, 240.0), (113.0, 220.0));
        assert_eq!(file_fixer_cancel(426.0, 241.0), (113.0, 220.0));
    }

    #[test]
    fn level_loading_style_colours_the_background_and_bar() {
        let atlas = crate::hud::test_atlas();
        let mut batch = HudBatch::scratch([320, 240]);
        let mut style = LevelLoadingStyle::new();
        style.background = Some(0xFF11_2233);
        style.bar_background = 0xFF44_5566;
        style.bar_fill = 0xFF77_8899;
        draw(&mut batch, &atlas, None, Some(0.5), &style);
        let colors: Vec<u32> = batch.vertices.iter().map(|v| v.color).collect();
        assert!(colors.contains(&crate::hud::rgba(0x11, 0x22, 0x33, 0xFF)));
        assert!(colors.contains(&crate::hud::rgba(0x44, 0x55, 0x66, 0xFF)));
        assert!(colors.contains(&crate::hud::rgba(0x77, 0x88, 0x99, 0xFF)));
    }

    #[test]
    fn colours_are_opaque_rgba() {
        assert_eq!(opaque(Status::Full.color()), u32::MAX);
        assert_eq!(opaque(0), 0xFF00_0000);
        assert_eq!(opaque(0x00FF00), crate::hud::rgba(0, 255, 0, 255));
        assert_eq!(
            opaque(Status::Biomes.color()),
            crate::hud::rgba(0x80, 0xB2, 0x52, 255)
        );
    }
}

#[cfg(test)]
mod tracker_tests {
    use super::*;

    const ALIVE: PlayerCheck = PlayerCheck {
        outside_build_height: false,
        spectator: false,
        alive: true,
    };

    #[test]
    fn server_progress_follows_the_listener_like_the_progress_tracker() {
        let view = ServerLoadView::default();
        assert!(!view.has_progress() && view.server_progress() == 0.0);
        // A stage the tracker ignores still counts as progress being made.
        view.start(Stage::StartServer, 0);
        assert!(view.has_progress() && view.server_progress() == 0.0);
        // prepareLevels with no forced chunks: the 10 of preparing, of 59.
        view.start(Stage::LoadInitialChunks, 0);
        view.finish(Stage::LoadInitialChunks);
        assert_eq!(view.server_progress(), 10.0 / 59.0);
        // PrepareSpawnTask: the 49 player chunks.
        view.start(Stage::LoadPlayerChunks, 49);
        view.update(Stage::LoadPlayerChunks, 20, 49);
        assert_eq!(view.server_progress(), (10.0 + 20.0) / 59.0);
        assert_eq!(view.server_progress(), progress(20));
        view.update(Stage::LoadPlayerChunks, 49, 49);
        view.finish(Stage::LoadPlayerChunks);
        assert_eq!(view.server_progress(), 1.0);
    }

    /// `LoggingLevelLoadListener.start` logs "Selecting global world spawn..."
    /// for the stage the progress tracker ignores: the line is emitted and
    /// progress does not move.
    #[test]
    fn starting_the_global_spawn_stage_logs_without_moving_progress() {
        let view = ServerLoadView::default();
        let ((), logs) = crate::test_log::capture(|| {
            view.start(Stage::PrepareGlobalSpawn, 0);
        });
        assert!(
            logs.iter()
                .any(|line| line == "Selecting global world spawn..."),
            "{logs:?}"
        );
        assert!(view.has_progress());
        assert_eq!(view.server_progress(), 0.0);
    }

    /// `LoggingLevelLoadListener`: the player's chunks are announced, the
    /// progress is logged at most every 500 ms, and the time closes the log.
    #[test]
    fn a_world_load_logs_its_progress_and_its_time() {
        let view = ServerLoadView::default();
        let ((), logs) = crate::test_log::capture(|| {
            view.start(Stage::LoadInitialChunks, 0);
            view.start(Stage::LoadPlayerChunks, PLAYER_CHUNKS);
            view.finish(Stage::LoadPlayerChunks);
            view.finish(Stage::LoadPlayerChunks);
        });
        assert_eq!(logs[0], "Loading 49 chunks for player spawn...");
        assert!(logs[1].starts_with("Time elapsed: "), "{logs:?}");
        assert_eq!(logs.len(), 2, "{logs:?}");

        let begin = Instant::now();
        let at = |ms| begin + Duration::from_millis(ms);
        let mut log = LoadLog::default();
        assert!(!log.due(at(0)));
        log.start(at(0));
        log.start(at(300));
        let due = [0, 1, 400, 501, 900, 1001].map(|ms| log.due(at(ms)));
        assert_eq!(due, [false, true, false, true, false, true]);
        assert_eq!(log.close(at(1200)), Some(1200));
        assert!(!log.due(at(9000)));
    }

    #[test]
    fn the_status_map_is_read_from_the_north_west_corner() {
        let view = ServerLoadView::default();
        assert_eq!(view.status(0, 0), None);
        let diameter = (STATUS_RADIUS * 2 + 1) as usize;
        let mut cells = vec![None; diameter * diameter];
        cells[3 * diameter + 5] = Some(Status::Full);
        view.set_status(cells);
        assert_eq!(view.status(3, 5), Some(Status::Full));
        assert_eq!(view.status(5, 3), None);
        assert_eq!(view.status(-1, 0), None);
        assert_eq!(view.status(diameter as i32, 0), None);
    }

    #[test]
    fn the_load_waits_for_the_server_then_the_players_section() {
        let mut tracker = LevelLoadTracker::new(0);
        assert!(!tracker.is_active());
        tracker.start_client_load(1_000, Reason::NetherPortal);
        assert!(tracker.is_active() && tracker.reason == Reason::NetherPortal);
        // Nothing is asked of the renderer before the start event, and a
        // section shown early counts for nothing.
        assert!(!tracker.wants_player_section());
        tracker.player_section_ready();
        tracker.tick_client_load(1_050, ALIVE);
        assert!(!tracker.is_level_ready(1_050));
        tracker.loading_packets_received();
        assert!(tracker.wants_player_section());
        tracker.tick_client_load(1_100, ALIVE);
        assert!(!tracker.is_level_ready(1_100));
        tracker.player_section_ready();
        tracker.tick_client_load(1_150, ALIVE);
        assert!(tracker.is_level_ready(1_150));
        tracker.finish();
        assert!(!tracker.is_active() && !tracker.is_level_ready(2_000));
    }

    #[test]
    fn a_player_who_cannot_see_the_section_does_not_wait_for_it() {
        for player in [
            PlayerCheck {
                outside_build_height: true,
                ..ALIVE
            },
            PlayerCheck {
                spectator: true,
                ..ALIVE
            },
            PlayerCheck {
                alive: false,
                ..ALIVE
            },
        ] {
            let mut tracker = LevelLoadTracker::new(0);
            tracker.start_client_load(0, Reason::Other);
            tracker.loading_packets_received();
            tracker.tick_client_load(10, player);
            assert!(tracker.is_level_ready(10));
        }
    }

    #[test]
    fn the_wait_times_out_after_thirty_seconds_but_only_once_the_server_has_started() {
        let mut tracker = LevelLoadTracker::new(0);
        tracker.start_client_load(0, Reason::Other);
        tracker.tick_client_load(CLIENT_WAIT_TIMEOUT_MS + 1, ALIVE);
        assert!(!tracker.is_level_ready(CLIENT_WAIT_TIMEOUT_MS + 1));
        tracker.loading_packets_received();
        tracker.tick_client_load(CLIENT_WAIT_TIMEOUT_MS, ALIVE);
        assert!(!tracker.is_level_ready(CLIENT_WAIT_TIMEOUT_MS));
        tracker.tick_client_load(CLIENT_WAIT_TIMEOUT_MS + 1, ALIVE);
        assert!(tracker.is_level_ready(CLIENT_WAIT_TIMEOUT_MS + 1));
    }

    #[test]
    fn a_new_worlds_screen_stays_for_the_close_delay() {
        let mut tracker = LevelLoadTracker::new(LEVEL_LOAD_CLOSE_DELAY_MS);
        tracker.start_client_load(0, Reason::Other);
        tracker.loading_packets_received();
        tracker.player_section_ready();
        tracker.tick_client_load(100, ALIVE);
        assert!(!tracker.is_level_ready(599));
        assert!(tracker.is_level_ready(600));
    }

    #[test]
    fn a_held_screen_stays_until_let_go_or_timed_out() {
        let ready = || {
            let mut tracker = LevelLoadTracker::new(0);
            tracker.start_client_load(0, Reason::Other);
            tracker.loading_packets_received();
            tracker.hold_screen(true);
            assert!(!tracker.poll_client_load(100, true, ALIVE));
            tracker
        };
        let mut let_go = ready();
        let_go.hold_screen(false);
        assert!(let_go.poll_client_load(101, true, ALIVE));
        let mut timed_out = ready();
        assert!(!timed_out.poll_client_load(10_099, true, ALIVE));
        assert!(timed_out.poll_client_load(10_100, true, ALIVE));
    }

    #[test]
    fn a_respawn_names_its_screen_by_the_dimensions() {
        let (overworld, nether, end) = (
            "minecraft:overworld",
            "minecraft:the_nether",
            "minecraft:the_end",
        );
        assert_eq!(
            reason_for_respawn(false, nether, overworld),
            Reason::NetherPortal
        );
        assert_eq!(
            reason_for_respawn(false, overworld, nether),
            Reason::NetherPortal
        );
        assert_eq!(reason_for_respawn(false, end, overworld), Reason::EndPortal);
        assert_eq!(reason_for_respawn(false, end, nether), Reason::NetherPortal);
        assert_eq!(
            reason_for_respawn(false, overworld, overworld),
            Reason::Other
        );
        // A death never shows a portal.
        assert_eq!(reason_for_respawn(true, nether, overworld), Reason::Other);
    }

    #[test]
    fn static_reload_overlay_keeps_vanilla_timings() {
        let mut overlay = ReloadOverlay::default();
        let start = Instant::now();
        overlay.frame(start, 1.0, 0.0);
        assert!(!overlay.ready_to_finish(start + Duration::from_millis(999)));
        assert!(overlay.ready_to_finish(start + Duration::from_secs(1)));
        let end = start + Duration::from_secs(1);
        overlay.finish(end);
        assert!(!overlay.complete(end + Duration::from_millis(1999)));
        assert!(overlay.complete(end + Duration::from_secs(2)));
    }

    #[test]
    fn wait_for_full_bar_holds_before_bar_clear_and_exit() {
        let style = stock_style();
        let mut overlay = ReloadOverlay::with_spec(TransitionSpec::portal_passthrough());
        let start = Instant::now();
        let f0 = overlay.frame(start, 0.0, 0.0);
        assert!(!f0.is_opaque(&style), "fades in after frame 1");

        // Past min_total_ms with actual < 1.0 (e.g. worker finished between frames),
        // ready_to_finish must still wait for full bar, while ready_to_finish_partial allows recovery.
        overlay.frame(start + Duration::from_millis(700), 2.0 / 3.0, 1.0);
        assert!(!overlay.ready_to_finish(start + Duration::from_millis(700)));
        assert!(overlay.ready_to_finish_partial(start + Duration::from_millis(700)));

        // Backdrop finishes fading in by 350 ms; bar must reach 100% + 120 ms hold before exit.
        let mut t = start + Duration::from_millis(700);
        let mut full_at = None;
        for _ in 0..40 {
            t += Duration::from_millis(50);
            let f = overlay.frame(t, 1.0, 1.0);
            if t >= start + Duration::from_millis(350) {
                assert!(f.is_opaque(&style), "opaque once fade-in completes");
            }
            if f.progress >= 1.0 && full_at.is_none() {
                full_at = Some(t);
                break;
            }
            assert!(
                !overlay.ready_to_finish(t),
                "must not exit before bar finishes filling"
            );
        }
        let full_at = full_at.expect("bar should snap to 1.0 within 2 s");
        assert!(!overlay.ready_to_finish(full_at + Duration::from_millis(119)));
        assert!(overlay.ready_to_finish(full_at + Duration::from_millis(120)));

        let end = full_at + Duration::from_millis(120);
        overlay.finish(end);
        let clear = overlay.frame(end + Duration::from_millis(250), 1.0, 1.0);
        assert!(clear.is_opaque(&style), "opaque during bar clear");
        assert!(clear.bar_alpha.is_some());
        let warmup = overlay.frame(end + Duration::from_millis(450), 1.0, 1.0);
        assert_eq!(warmup.background_alpha, 255);
        assert!(
            !warmup.is_opaque(&style),
            "tail of BarClear warms up world rendering before Exit"
        );
        let zoom = overlay.frame(end + Duration::from_millis(700), 1.0, 1.0);
        assert!(!zoom.is_opaque(&style), "transparent during portal zoom");
        assert!(zoom.bar_alpha.is_none());
        assert!(!overlay.complete(end + Duration::from_millis(1499)));
        assert!(overlay.complete(end + Duration::from_millis(1500)));
    }

    #[test]
    fn aperture_zoom_clears_square_wide_and_ultrawide_viewports() {
        for [w, h] in [
            [720.0_f32, 720.0],
            [1280.0, 520.0],
            [1280.0, 720.0],
            [2560.0, 720.0],
        ] {
            let (_, _, _, logo_height) = logo_layout(w, h);
            let unit = (logo_height / 6).max(1) as f32;
            let cy = ((h as i32) / 2) as f32;
            let line_top = ((h as i32) / 2 - (unit as i32) / 2) as f32;
            let line_bottom = line_top + unit;
            let zoom = portal_z_clear(w, h, unit);
            let top_edge = cy - (cy - line_top) * zoom;
            let bot_edge = cy + (line_bottom - cy) * zoom;
            let inner_x = (2.0 * unit) * zoom;
            assert!(
                top_edge < 0.0 && bot_edge > h,
                "{w}x{h} (unit={unit}): aperture [{top_edge}, {bot_edge}] must clear [0, {h}]"
            );
            assert!(
                inner_x > w * 0.5,
                "{w}x{h}: pillar inner edge {inner_x} must clear {}",
                w * 0.5
            );
        }
    }

    #[test]
    fn aperture_and_vanishing_zoom_lock_pillars_to_horizon_and_dissolve_bar() {
        let size = [1280u32, 720u32];
        let probe = HudBatch::scratch(size);
        let (w, h) = (probe.width, probe.height);
        let atlas = HudAtlas::boot();
        let style = LoadingOverlayStyle::new(0xFF16_181F);
        let (_, _, _, logo_height) = logo_layout(w, h);
        let (cx_i, cy_i) = ((w as i32) / 2, (h as i32) / 2);
        let unit = (logo_height / 6).max(1);
        let line_top = cy_i - unit / 2;
        let logo = [
            (
                [cx_i - 4 * unit, line_top - 4 * unit, 2 * unit, 4 * unit],
                0xFFEC_EDF3,
            ),
            (
                [cx_i + 2 * unit, line_top - 4 * unit, 2 * unit, 4 * unit],
                0xFFEC_EDF3,
            ),
            (
                [cx_i - 4 * unit, line_top + unit, 2 * unit, 4 * unit],
                0x5CEC_EDF3,
            ),
            (
                [cx_i + 2 * unit, line_top + unit, 2 * unit, 4 * unit],
                0x5CEC_EDF3,
            ),
            ([0, line_top, w as i32, unit], 0xFF9A_86FF),
        ];
        let bg_rgba = swap_red_blue(0xFF16_181F);
        let stem_rgba = swap_red_blue(0xFFEC_EDF3);
        let refl_rgba = swap_red_blue(0x5CEC_EDF3);
        let line_rgb = swap_red_blue(0xFF9A_86FF) & 0x00FF_FFFF;

        let bounds = |quad: &[crate::hud::HudVertex; 6]| {
            let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
            for v in quad {
                x0 = x0.min(v.pos[0]);
                y0 = y0.min(v.pos[1]);
                x1 = x1.max(v.pos[0]);
                y1 = y1.max(v.pos[1]);
            }
            (x0, y0, x1, y1)
        };
        let render = |overlay: &mut ReloadOverlay, now: Instant| {
            let mut batch = HudBatch::scratch(size);
            overlay
                .frame(now, 1.0, 1.0)
                .draw(&mut batch, &atlas, &style, &logo);
            batch
        };

        let start = Instant::now();
        let mut overlay = ReloadOverlay::with_spec(TransitionSpec::portal_passthrough());

        // Enter 50 ms: latch `started` at `start`, then verify horizon line spans full width.
        overlay.frame(start, 0.0, 0.0);
        let b_early = render(&mut overlay, start + Duration::from_millis(50));
        let quads_early = b_early.vertices.as_chunks::<6>().0;
        let line_quad = quads_early
            .iter()
            .find(|q| (q[0].color & 0x00FF_FFFF) == line_rgb)
            .expect("violet horizon line present early in enter");
        let (lx0, _, lx1, _) = bounds(line_quad);
        assert!((lx0 - 0.0).abs() < 0.5 && (lx1 - w).abs() < 0.5);

        // BarClear midpoint (250 ms after finish): violet horizon line stays 100% opaque.
        let end = start + Duration::from_secs(2);
        overlay.finish(end);
        let b_clear = render(&mut overlay, end + Duration::from_millis(250));
        let clear_line = b_clear
            .vertices
            .as_chunks::<6>()
            .0
            .iter()
            .find(|q| (q[0].color & 0x00FF_FFFF) == line_rgb)
            .expect("violet horizon line stays present during BarClear");
        assert_eq!(clear_line[0].color >> 24, 255);

        // Exit purple-fade before zoom starts (t = 0.10 < zoom_start 0.15):
        // no dark fill behind the slit, purple partially faded, pillars flush at rest.
        let b_fade = render(&mut overlay, end + Duration::from_millis(600));
        let fade_quads = b_fade.vertices.as_chunks::<6>().0;
        let fade_curtains: Vec<_> = fade_quads
            .iter()
            .filter(|q| q[0].color == bg_rgba)
            .map(bounds)
            .collect();
        assert_eq!(fade_curtains.len(), 2, "only top and bottom dark curtains");
        assert!(
            (fade_curtains[0].3 - line_top as f32).abs() < 0.5
                && (fade_curtains[1].1 - (line_top + unit) as f32).abs() < 0.5,
            "no dark backdrop behind the horizon slit during Exit"
        );
        let fade_line = fade_quads
            .iter()
            .find(|q| (q[0].color & 0x00FF_FFFF) == line_rgb)
            .expect("violet horizon line fading to see-through at Exit t=0.10");
        let fade_alpha = fade_line[0].color >> 24;
        assert!(
            fade_alpha > 0 && fade_alpha < 255,
            "horizon line should be partially faded at t=0.10, got alpha {fade_alpha}"
        );
        for (_, _, _, sy1) in fade_quads
            .iter()
            .filter(|q| q[0].color == stem_rgba)
            .map(bounds)
        {
            assert!(
                (sy1 - fade_curtains[0].3).abs() < 0.5,
                "upper pillar must stay flush with top curtain at rest"
            );
        }

        // Exit overlap (t = 0.22): purple still fading while curtains & pillars zoom together.
        let b_overlap = render(&mut overlay, end + Duration::from_millis(720));
        let overlap_quads = b_overlap.vertices.as_chunks::<6>().0;
        let overlap_line = overlap_quads
            .iter()
            .find(|q| (q[0].color & 0x00FF_FFFF) == line_rgb)
            .expect("violet horizon line still fading at Exit t=0.22");
        let overlap_alpha = overlap_line[0].color >> 24;
        assert!(
            overlap_alpha > 0 && overlap_alpha < fade_alpha,
            "horizon line should keep fading ({overlap_alpha} < {fade_alpha})"
        );
        let overlap_curtains: Vec<_> = overlap_quads
            .iter()
            .filter(|q| q[0].color == bg_rgba)
            .map(bounds)
            .collect();
        assert_eq!(overlap_curtains.len(), 2);
        assert!(
            overlap_curtains[0].3 < line_top as f32
                && overlap_curtains[1].1 > (line_top + unit) as f32,
            "aperture should already be expanding during overlap"
        );
        for (_, _, _, sy1) in overlap_quads
            .iter()
            .filter(|q| q[0].color == stem_rgba)
            .map(bounds)
        {
            assert!(
                (sy1 - overlap_curtains[0].3).abs() < 0.5,
                "upper pillar must stay flush with top curtain during overlap"
            );
        }

        // Exit zoom (t = 0.40 > horizon_dissolve_end 0.35): line completely gone, pillars flush.
        let b_zoom = render(&mut overlay, end + Duration::from_millis(900));
        let quads = b_zoom.vertices.as_chunks::<6>().0;
        assert!(
            quads.iter().all(|q| (q[0].color & 0x00FF_FFFF) != line_rgb),
            "violet horizon bar must dissolve completely before t=0.40"
        );
        let curtains: Vec<_> = quads
            .iter()
            .filter(|q| q[0].color == bg_rgba)
            .map(bounds)
            .collect();
        assert_eq!(curtains.len(), 2, "top and bottom dark curtains");
        let top_edge = curtains[0].3;
        let bot_edge = curtains[1].1;
        assert!(top_edge < line_top as f32 && bot_edge > (line_top + unit) as f32);

        let stems: Vec<_> = quads
            .iter()
            .filter(|q| q[0].color == stem_rgba)
            .map(bounds)
            .collect();
        assert_eq!(stems.len(), 2, "two solid upper pillars");
        for (_, _, _, sy1) in stems {
            assert!(
                (sy1 - top_edge).abs() < 0.5,
                "upper pillar bottom {sy1} must stay flush with top_edge {top_edge}"
            );
        }
        let refls: Vec<_> = quads
            .iter()
            .filter(|q| q[0].color == refl_rgba)
            .map(bounds)
            .collect();
        assert_eq!(refls.len(), 2, "two lower reflections");
        for (_, ry0, _, _) in refls {
            assert!(
                (ry0 - bot_edge).abs() < 0.5,
                "lower reflection top {ry0} must stay flush with bot_edge {bot_edge}"
            );
        }
    }

    #[test]
    fn transition_spec_validates_bounds_and_shader_variant() {
        let mut bad = TransitionSpec::portal_passthrough();
        bad.timing.enter_ms = 99_999;
        bad.timing.min_total_ms = 99_999;
        bad.timing.full_hold_ms = 99_999;
        bad.timing.bar_clear_ms = 99_999;
        bad.timing.exit_ms = 99_999;
        let clamped = bad.validated();
        assert_eq!(clamped.timing.enter_ms, 1500);
        assert_eq!(clamped.timing.min_total_ms, 2000);
        assert_eq!(clamped.timing.full_hold_ms, 500);
        assert_eq!(clamped.timing.bar_clear_ms, 1500);
        assert_eq!(clamped.timing.exit_ms, 2000);

        let shader = TransitionSpec::portal_passthrough().for_shader_compile();
        assert_eq!(shader.timing.min_total_ms, shader.timing.enter_ms);
        assert_eq!(shader.timing.full_hold_ms, 0);
        assert!(!shader.timing.wait_for_full_bar);
        assert!(shader.timing.bar_clear_ms <= 350);
    }

    #[test]
    fn continue_with_spec_keeps_overlay_opaque_and_progress_monotonic() {
        let style = stock_style();
        let mut overlay =
            ReloadOverlay::with_spec(TransitionSpec::default_animated().for_shader_compile());
        let start = Instant::now();
        overlay.frame(start, 0.0, 0.0);
        let prev = overlay.frame(start + Duration::from_millis(600), 0.75, 1.0);
        assert!(prev.is_opaque(&style), "opaque after shader enter");
        assert!(prev.progress > 0.0);

        overlay.continue_with_spec(TransitionSpec::default_animated());
        let next = overlay.frame(start + Duration::from_millis(650), 0.0, 1.0);
        assert_eq!(next.phase, OverlayPhase::Hold);
        assert!(
            next.is_opaque(&style),
            "must not flash transparent on handoff"
        );
        assert!(
            next.progress >= prev.progress,
            "progress {} dropped below {}",
            next.progress,
            prev.progress
        );

        let mut t = start + Duration::from_millis(650);
        let mut ready = false;
        for _ in 0..40 {
            t += Duration::from_millis(50);
            overlay.frame(t, 1.0, 1.0);
            if overlay.ready_to_finish(t) {
                ready = true;
                break;
            }
        }
        assert!(ready, "continued overlay should reach ready_to_finish");
        overlay.finish(t);
        assert!(!overlay.complete(t + Duration::from_millis(1499)));
        assert!(overlay.complete(t + Duration::from_millis(1500)));
    }

    #[test]
    fn reload_overlay_reports_elapsed_and_finishing_ms() {
        let mut overlay = ReloadOverlay::default();
        let t0 = Instant::now();
        assert_eq!(overlay.elapsed_ms(t0), 0.0);
        assert_eq!(overlay.finishing_ms(t0), None);
        assert_eq!(overlay.smoothed_progress(), 0.0);

        let f = overlay.frame(t0, 1.0, 1.0);
        assert_eq!(overlay.smoothed_progress(), f.progress);
        assert!(f.progress > 0.0);
        assert_eq!(overlay.elapsed_ms(t0 + Duration::from_millis(250)), 250.0);
        assert_eq!(overlay.finishing_ms(t0 + Duration::from_millis(250)), None);

        overlay.finish(t0 + Duration::from_millis(300));
        assert_eq!(
            overlay.finishing_ms(t0 + Duration::from_millis(450)),
            Some(150.0)
        );
    }
}
