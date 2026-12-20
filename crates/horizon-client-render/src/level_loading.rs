//! LevelLoadingScreen: "Loading terrain..." over the chunk status map and
//! the server's load progress while a world opens or a portal is crossed.
use mod_api::{LoadingOverlayLogo, LoadingOverlayStyle};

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
    }
    /// The tracker's work is over and the screen has closed
    /// (`ClientPacketListener.tick` drops it once the level is ready).
    pub fn finish(&mut self) {
        self.state = None;
        self.transition_screen = None;
        self.transition_cause = None;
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
    /// Poll completion independently of the simulation clock. The player's
    /// compiled section can arrive while the simulation waits for loading.
    pub fn poll_client_load(&mut self, now: u64, section_ready: bool, player: PlayerCheck) -> bool {
        if section_ready && self.wants_player_section() {
            self.player_section_ready();
        }
        self.tick_client_load(now, player);
        if !self.is_level_ready(now) {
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

/// The integrated server's side of `LevelLoadTracker`: what its
/// `LevelLoadListener` reported (`serverProgress`, `hasProgress`) and the
/// chunk status map around the load focus (`ChunkLoadStatusView`), which the
/// server thread writes and the window's loading screen reads.
#[derive(Debug, Default)]
pub struct ServerLoadView {
    tracker: std::sync::Mutex<ProgressTracker>,
    /// `serverStage != null`.
    has_progress: std::sync::atomic::AtomicBool,
    /// `statusView.get(x, z)` for x and z in `0..=2 * STATUS_RADIUS`.
    cells: std::sync::Mutex<Vec<Option<Status>>>,
}
impl ServerLoadView {
    /// `LevelLoadListener.start`.
    pub fn start(&self, stage: Stage, total_chunks: usize) {
        // `LoggingLevelLoadListener.start` announces the global-spawn stage
        // in the log; the tracker ignores the stage, so progress is unmoved.
        if stage == Stage::PrepareGlobalSpawn {
            log::info!("Selecting global world spawn...");
        }
        Self::lock(&self.tracker).start(stage, total_chunks);
        // `serverStage = stage`, whatever the stage.
        self.has_progress
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }
    /// `LevelLoadListener.update`.
    pub fn update(&self, stage: Stage, current: usize, total: usize) {
        Self::lock(&self.tracker).update(stage, current, total);
    }
    /// `LevelLoadListener.finish`.
    pub fn finish(&self, stage: Stage) {
        Self::lock(&self.tracker).finish(stage);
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
) {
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
        batch.fill(atlas, left, top, 200.0, 2.0, opaque(0));
        let done = (progress * 200.0).round();
        batch.fill(atlas, left, top, done, 2.0, opaque(0x00FF00));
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

/// `LoadingOverlay` with fade-in enabled, for an in-game resource reload.
#[derive(Default)]
pub struct ReloadOverlay {
    started: Option<Instant>,
    finished: Option<Instant>,
    progress: f32,
}

#[derive(Clone, Copy)]
pub struct ReloadFrame {
    pub progress: f32,
    pub background_alpha: u8,
    pub logo_alpha: u8,
    pub bar_alpha: Option<u8>,
}

impl ReloadOverlay {
    /// `LoadingOverlay.isReadyToFadeOut`: measured from the first draw, not worker launch.
    pub fn ready_to_finish(&self, now: Instant) -> bool {
        self.finished.is_none()
            && self
                .started
                .is_some_and(|start| now.duration_since(start) >= Duration::from_secs(1))
    }

    /// `LoadingOverlay.tick`: the completion callback runs before the fade starts.
    pub fn finish(&mut self, now: Instant) {
        self.finished = Some(now);
    }

    pub fn complete(&self, now: Instant) -> bool {
        self.finished
            .is_some_and(|end| now.duration_since(end) >= Duration::from_secs(2))
    }

    /// `LoadingOverlay.update` and `extractRenderState`, once per draw. The bar eases by
    /// `1 - 0.85^delta_ticks` of the way to the actual progress, `delta_ticks` being the
    /// real time since the previous frame in 50 ms ticks (`DeltaTracker.getRealtimeDeltaTicks`).
    /// After completion the bar fades for one second, then the background and logo for another.
    pub fn frame(&mut self, now: Instant, actual: f32, delta_ticks: f32) -> ReloadFrame {
        let start = *self.started.get_or_insert(now);
        let elapsed = |at| now.duration_since(at).as_millis() as f32;
        let fade_out = self.finished.map_or(0.0, |end| elapsed(end) / 1000.0);
        let (background_alpha, logo) = if fade_out >= 1.0 {
            let alpha = 1.0 - (fade_out - 1.0).min(1.0);
            ((alpha * 255.0).ceil() as u8, alpha)
        } else {
            let alpha = (elapsed(start) / 500.0).min(1.0);
            ((f64::from(alpha).max(0.15) * 255.0).ceil() as u8, alpha)
        };
        // `DeltaTracker.Timer.getRealtimeDeltaTicks` reads a gap over 7 ticks (a hitch) as half a tick.
        let delta_ticks = if delta_ticks > 7.0 { 0.5 } else { delta_ticks };
        // The float 0.85F, widened as the double `Math.pow` takes.
        let ease =
            1.0 - horizon_core::jmath::pow(f64::from(0.85_f32), f64::from(delta_ticks)) as f32;
        self.progress = (self.progress + ease * (actual - self.progress)).clamp(0.0, 1.0);
        ReloadFrame {
            progress: self.progress,
            background_alpha,
            logo_alpha: (logo * 255.0) as u8,
            bar_alpha: (fade_out < 1.0).then(|| ((1.0 - fade_out) * 255.0).round() as u8),
        }
    }
}

impl ReloadFrame {
    pub fn draw(
        &self,
        batch: &mut HudBatch,
        atlas: &HudAtlas,
        style: &LoadingOverlayStyle,
        logo: &[LogoFill],
    ) {
        let half_width = draw_brand(
            batch,
            atlas,
            style,
            logo,
            self.background_alpha,
            self.logo_alpha,
        );
        if let Some(alpha) = self.bar_alpha {
            draw_bar(batch, atlas, half_width, self.progress, style, alpha, "");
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
        let mut draw_logo = |tint: u32, blend| {
            for &([x, y, rw, rh], color) in logo {
                let color = faded(modulate(color, tint), logo_alpha);
                let rect = [x as f32, y as f32, rw as f32, rh as f32];
                batch.fill_native(atlas, rect, color, blend);
            }
        };
        match &style.logo {
            LoadingOverlayLogo::Original => draw_logo(u32::MAX, Blend::Alpha),
            LoadingOverlayLogo::Hidden => {}
            LoadingOverlayLogo::Tint(color) => draw_logo(*color, Blend::Alpha),
            LoadingOverlayLogo::ChannelDeltas { darken, lighten } => {
                if darken >> 24 != 0 {
                    draw_logo(*darken, Blend::AlphaSubtract);
                }
                if lighten >> 24 != 0 {
                    draw_logo(*lighten, Blend::AlphaAdd);
                }
            }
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
        u32::MAX,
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
    fn mod_bars_draw_under_the_stage_bar_at_most_four() {
        let atlas = HudAtlas::build(&crate::resource_source::ResourceSource::directory(
            "/nonexistent/horizon-test-assets".into(),
        ))
        .unwrap();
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
}
