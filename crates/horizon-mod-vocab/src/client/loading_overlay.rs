//! Client presentation values for the branded loading overlay.

/// Why the branded loading overlay is on the screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq, horizon_mod_api_macros::Wire)]
#[non_exhaustive]
pub enum LoadingOverlayPhase {
    /// Startup after the branded graphics and native listeners are available.
    Startup,
    /// Applying a resource-pack reload in the game.
    Reload,
    /// A client mod's temporary style preview; no resources are reloaded.
    Preview,
}

/// How to draw the overlay's logo: Horizon's mark in Horizon builds, nothing in plain ones.
// exhaustive: the renderer handles the complete set of logo draw modes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, horizon_mod_api_macros::Wire)]
pub enum LoadingOverlayLogo {
    /// Draw the logo in its own colors and opacity.
    Original,
    /// Skip the logo, leaving the background visible.
    Hidden,
    /// Multiply the logo by an ARGB tint and draw it with normal alpha blending.
    Tint(u32),
    /// Draw the original logo twice: subtract the first color, then add the second.
    /// Each ARGB value is scaled by the logo's color and alpha; zero alpha skips that pass.
    ChannelDeltas {
        /// ARGB channel differences to subtract from the background.
        darken: u32,
        /// ARGB channel differences to add to the background.
        lighten: u32,
    },
}

/// The colors and logo returned by the loading overlay presentation hook. Colors are ARGB.
#[derive(Clone, Copy, Debug, PartialEq, Eq, horizon_mod_api_macros::Wire)]
#[non_exhaustive]
pub struct LoadingOverlayStyle {
    /// Full-screen background color.
    pub background: u32,
    /// Interior track color, or `None` to leave it transparent.
    pub bar_background: Option<u32>,
    /// Color of the completed part of the progress bar.
    pub bar_fill: u32,
    /// Progress bar border color.
    pub bar_border: u32,
    /// Control over the logo's original blits.
    pub logo: LoadingOverlayLogo,
}

impl LoadingOverlayStyle {
    /// The original logo and progress bar over `background`.
    pub const fn new(background: u32) -> Self {
        Self {
            background,
            bar_background: None,
            bar_fill: u32::MAX,
            bar_border: u32::MAX,
            logo: LoadingOverlayLogo::Original,
        }
    }
}

/// The step of an in-flight resource-pack reload a `reload_overlay` hook is asked about,
/// in the order the staging worker runs them. Mirrors the stock overlay's status lines
/// ("Preparing resources", "Loading assets", "Loading pack tables", "Applying resources").
#[derive(Clone, Copy, Debug, PartialEq, Eq, horizon_mod_api_macros::Wire)]
#[non_exhaustive]
pub enum ReloadOverlayStage {
    /// The reload is being prepared (`Preparing resources`).
    Preparing,
    /// Pack assets are loading (`Loading assets`).
    LoadingAssets,
    /// Pack tables are loading (`Loading pack tables`).
    LoadingTables,
    /// The staged resources are being applied (`Applying resources`).
    Applying,
}

/// Maximum time, in milliseconds, that `reload_overlay_v2` may hold an overlay open via
/// `keep_alive` after the underlying work finishes.
pub const MAX_RELOAD_OVERLAY_KEEP_ALIVE_MS: u32 = 2_500;

/// Why a `reload_overlay_v2` frame is active.
#[derive(Clone, Copy, Debug, PartialEq, Eq, horizon_mod_api_macros::Wire)]
#[non_exhaustive]
pub enum ReloadOverlayCause {
    /// A resource-pack reload is staging, applying, or finishing.
    ResourceReload,
    /// A shader-pack compile or toggle is running or finishing.
    ShaderCompile,
    /// A mod-requested loading-overlay preview is showing.
    Preview,
}

/// Timing and presentation state handed to `reload_overlay_v2` on each frame.
#[derive(Clone, Copy, Debug, PartialEq, horizon_mod_api_macros::Wire)]
#[non_exhaustive]
pub struct ReloadOverlayState {
    /// Which overlay trigger is active.
    pub cause: ReloadOverlayCause,
    /// Staging worker step for [`ReloadOverlayCause::ResourceReload`], if any.
    pub stage: Option<ReloadOverlayStage>,
    /// Raw work progress in `0..=1`.
    pub progress: f32,
    /// Vanilla-smoothed progress in `0..=1`.
    pub smoothed_progress: f32,
    /// Milliseconds since this overlay's first frame.
    pub elapsed_ms: f32,
    /// Frame delta in milliseconds.
    pub delta_ms: f32,
    /// `None` while work is still in flight; `Some(ms)` since work completed.
    pub finishing_ms: Option<f32>,
    /// Resolved overlay style (after Monochrome Logo and `loading_overlay_style` listeners).
    pub style: LoadingOverlayStyle,
}

impl ReloadOverlayState {
    /// Creates an overlay state snapshot for `reload_overlay_v2`.
    pub const fn new(cause: ReloadOverlayCause, progress: f32, style: LoadingOverlayStyle) -> Self {
        Self {
            cause,
            stage: None,
            progress,
            smoothed_progress: progress,
            elapsed_ms: 0.0,
            delta_ms: 0.0,
            finishing_ms: None,
            style,
        }
    }

    /// Sets the staging stage for a resource-pack reload.
    pub const fn with_stage(mut self, stage: Option<ReloadOverlayStage>) -> Self {
        self.stage = stage;
        self
    }

    /// Sets timing and smoothed progress fields for the current frame.
    pub const fn with_timing(
        mut self,
        smoothed_progress: f32,
        elapsed_ms: f32,
        delta_ms: f32,
        finishing_ms: Option<f32>,
    ) -> Self {
        self.smoothed_progress = smoothed_progress;
        self.elapsed_ms = elapsed_ms;
        self.delta_ms = delta_ms;
        self.finishing_ms = finishing_ms;
        self
    }
}

/// Presentation and lifecycle policy returned by a `reload_overlay_v2` listener that replaces
/// the stock overlay for the current frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, horizon_mod_api_macros::Wire)]
#[non_exhaustive]
pub struct ReloadOverlayReplacement {
    /// `true` skips rendering the world underneath and satisfies deferred shader-swap gating.
    pub opaque: bool,
    /// `true` consumes keyboard and mouse input as the stock overlay does.
    pub block_input: bool,
    /// `true` asks the client to keep calling this hook after `finishing_ms` becomes `Some`,
    /// bounded by [`MAX_RELOAD_OVERLAY_KEEP_ALIVE_MS`].
    pub keep_alive: bool,
}

impl ReloadOverlayReplacement {
    /// Opaque curtain that covers the world and blocks input.
    pub const fn opaque_curtain() -> Self {
        Self {
            opaque: true,
            block_input: true,
            keep_alive: false,
        }
    }

    /// Transparent overlay that leaves the world visible and input live.
    pub const fn passthrough() -> Self {
        Self {
            opaque: false,
            block_input: false,
            keep_alive: false,
        }
    }

    /// Sets whether the overlay stays active past work completion (up to the engine cap).
    pub const fn with_keep_alive(mut self, keep_alive: bool) -> Self {
        self.keep_alive = keep_alive;
        self
    }
}
