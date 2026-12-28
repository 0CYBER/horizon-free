//! Horizon's own graphics settings, beyond vanilla's options: kept in
//! `horizon-graphics.txt` next to `options.txt` so that file stays exactly
//! vanilla's. Every default reproduces vanilla's rendering; only choices the
//! player makes here depart from it.
use std::{fs, path::Path};

pub const FILE: &str = "horizon-graphics.txt";
/// Written beside it before a window's HDR output is switched on, naming the graphics driver it
/// starts on ([`hdr_marker_text`]), and removed once the first HDR frame is presented. Found at
/// the next start, it means HDR output took the game down there: HDR output is held back on
/// that driver ([`Graphics::hdr_failed_start`]), and the mode stays as the player chose it.
pub const HDR_MARKER: &str = "horizon-hdr-pending";
/// The marker's text for a window whose HDR output starts on `driver`
/// (`gfx::output::window_driver`).
pub fn hdr_marker_text(driver: &str) -> String {
    format!("driver:{driver}\n")
}
/// The driver a marker names; empty for one written before markers named it.
fn marker_driver(text: &str) -> &str {
    text.lines()
        .find_map(|line| line.strip_prefix("driver:"))
        .unwrap_or_default()
        .trim()
}

/// What the system reports for the display HDR output goes to, in nits in HDR output's
/// scale: where its SDR white sits (the desktop's white) and the peak. Each renderer keeps its
/// own display's (`gfx::DisplayReading`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reported {
    pub paper_white: u32,
    pub peak: u32,
    /// The peak is the system's own figure (DXGI's `MaxLuminance`): the display's, or a
    /// calibration profile's (Windows HDR Calibration), which Horizon can't tell apart. Auto
    /// uses it, and the HDR page offers calibration.
    pub peak_guessed: bool,
}

/// Whether HDR is set up for the display, and whether the player kept the system's setup.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HdrSetup {
    /// The system says nothing: the player calibrates.
    Unknown,
    /// The system says, but not where its peak comes from: the page offers calibration.
    Guessed,
    /// Peak Brightness and Paper White follow the system.
    Automatic,
    /// The system said, and the player changed them anyway.
    Changed,
}

/// The top of Peak Brightness's scale: `peak_nits_at(PEAK_STEPS)` is PQ's 10 000 nits.
pub const PEAK_STEPS: u32 = 52;
/// Peak Brightness's value at `step` of its scale, the slider's and calibration's: 200 to
/// 2000 nits by 50, where most displays' peaks are, then up to PQ's 10 000 by 500.
pub fn peak_nits_at(step: u32) -> u32 {
    match step.min(PEAK_STEPS) {
        s @ 0..=36 => 200 + s * 50,
        s => 2000 + (s - 36) * 500,
    }
}
/// Where `nits` sits on Peak Brightness's scale ([`peak_nits_at`]), between steps for a value
/// off it.
pub fn peak_step_of(nits: f32) -> f32 {
    let step = if nits <= 2000.0 {
        (nits - 200.0) / 50.0
    } else {
        36.0 + (nits - 2000.0) / 500.0
    };
    step.clamp(0.0, PEAK_STEPS as f32)
}
/// The steps of Paper White's and UI Brightness's scale: Auto (0), then 10 to 480 nits by 10.
pub const NITS_STEPS: u32 = 48;
/// Paper White's or UI Brightness's setting at slider position `v`, 0 to 1 ([`NITS_STEPS`]).
pub fn nits_at(v: f32) -> u32 {
    (v * NITS_STEPS as f32).round() as u32 * 10
}
/// Where a Paper White or UI Brightness setting sits on its slider, 0 to 1.
pub fn nits_position(nits: u32) -> f32 {
    nits as f32 / (NITS_STEPS * 10) as f32
}
/// A saved Paper White or UI Brightness: Auto (0), or 10 to 480 nits.
fn nits_setting(nits: u32) -> u32 {
    match nits {
        0 => 0,
        n => n.clamp(10, 480),
    }
}

/// Simple-level presets. `Custom` leaves every option as the player set it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Preset {
    /// Every saving on, over the lowest settings (`preset::table`).
    FullPerformance,
    Performance,
    Balanced,
    Quality,
    Ultra,
    #[default]
    Custom,
}
impl Preset {
    pub const ALL: [Preset; 6] = [
        Preset::FullPerformance,
        Preset::Performance,
        Preset::Balanced,
        Preset::Quality,
        Preset::Ultra,
        Preset::Custom,
    ];
    pub fn name(self) -> &'static str {
        match self {
            Preset::FullPerformance => "full_performance",
            Preset::Performance => "performance",
            Preset::Balanced => "balanced",
            Preset::Quality => "quality",
            Preset::Ultra => "ultra",
            Preset::Custom => "custom",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Preset::FullPerformance => "Fastest",
            Preset::Performance => "Fast",
            Preset::Balanced => "Balanced",
            Preset::Quality => "Quality",
            Preset::Ultra => "Ultra",
            Preset::Custom => "Custom",
        }
    }
    fn parse(s: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|p| p.name() == s)
            .unwrap_or_default()
    }
}

/// Entity occlusion strategy. The synchronous mode preserves the original
/// same-frame CPU test; asynchronous results only hide a mesh when their
/// camera, bounds and occluder evidence still match.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum EntityCullingMode {
    #[default]
    Off,
    Synchronous,
    Asynchronous,
}
impl EntityCullingMode {
    pub const ALL: [EntityCullingMode; 3] = [
        EntityCullingMode::Off,
        EntityCullingMode::Synchronous,
        EntityCullingMode::Asynchronous,
    ];
    pub fn name(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Synchronous => "sync",
            Self::Asynchronous => "async",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Synchronous => "Synchronous",
            Self::Asynchronous => "Asynchronous",
        }
    }
    fn parse(s: &str) -> Self {
        match s {
            // Keep graphics files written before the mode selector readable.
            "true" | "synchronous" | "sync" => Self::Synchronous,
            "false" | "off" => Self::Off,
            "asynchronous" | "async" => Self::Asynchronous,
            _ => Self::default(),
        }
    }
}

/// Particle visibility strategy, independent of Entity Culling.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ParticleCullingMode {
    #[default]
    Off,
    Synchronous,
    Asynchronous,
}
impl ParticleCullingMode {
    pub const ALL: [ParticleCullingMode; 3] = [
        ParticleCullingMode::Off,
        ParticleCullingMode::Synchronous,
        ParticleCullingMode::Asynchronous,
    ];
    pub fn name(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Synchronous => "sync",
            Self::Asynchronous => "async",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Synchronous => "Synchronous",
            Self::Asynchronous => "Asynchronous",
        }
    }
    fn parse(s: &str) -> Self {
        match s {
            "synchronous" | "sync" => Self::Synchronous,
            "asynchronous" | "async" => Self::Asynchronous,
            "off" => Self::Off,
            _ => Self::default(),
        }
    }
}

/// How the swapchain presents frames.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum PresentMode {
    /// Vanilla's choice: Fifo with VSync on, else the first of Immediate,
    /// Mailbox and Fifo the surface supports. The other modes apply only
    /// with VSync off: VSync on presents with Fifo first.
    #[default]
    Auto,
    Fifo,
    Mailbox,
    Immediate,
}
impl PresentMode {
    pub const ALL: [PresentMode; 4] = [
        PresentMode::Auto,
        PresentMode::Fifo,
        PresentMode::Mailbox,
        PresentMode::Immediate,
    ];
    pub fn name(self) -> &'static str {
        match self {
            PresentMode::Auto => "auto",
            PresentMode::Fifo => "fifo",
            PresentMode::Mailbox => "mailbox",
            PresentMode::Immediate => "immediate",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            PresentMode::Auto => "Auto (VSync)",
            PresentMode::Fifo => "FIFO",
            PresentMode::Mailbox => "Mailbox",
            PresentMode::Immediate => "Immediate",
        }
    }
    fn parse(s: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|p| p.name() == s)
            .unwrap_or_default()
    }
}

/// The graphics API the renderer runs on. Windows picks Vulkan, DirectX 12 or
/// OpenGL; Linux picks Vulkan or OpenGL; macOS always uses its one backend
/// (Metal). Applies at the next start.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum GraphicsApi {
    /// Vulkan, then DirectX 12 (Windows), then OpenGL when neither has a surface, adapter or device.
    #[default]
    Auto,
    Vulkan,
    Dx12,
    /// OpenGL, for GPUs with no Vulkan or DirectX 12 driver (Windows and Linux).
    OpenGl,
}
impl GraphicsApi {
    pub const ALL: [GraphicsApi; 4] = [
        GraphicsApi::Auto,
        GraphicsApi::Vulkan,
        GraphicsApi::Dx12,
        GraphicsApi::OpenGl,
    ];
    /// The APIs this system offers, in the order the setting cycles through
    /// them: DirectX 12 is Windows' third backend, and macOS has no choice.
    pub fn choices() -> &'static [GraphicsApi] {
        const LINUX: [GraphicsApi; 3] =
            [GraphicsApi::Auto, GraphicsApi::Vulkan, GraphicsApi::OpenGl];
        const MACOS: [GraphicsApi; 1] = [GraphicsApi::Auto];
        if cfg!(windows) {
            &Self::ALL
        } else if cfg!(target_vendor = "apple") {
            &MACOS
        } else {
            &LINUX
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            GraphicsApi::Auto => "auto",
            GraphicsApi::Vulkan => "vulkan",
            GraphicsApi::Dx12 => "dx12",
            GraphicsApi::OpenGl => "opengl",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            GraphicsApi::Auto => "Auto",
            GraphicsApi::Vulkan => "Vulkan",
            GraphicsApi::Dx12 => "DirectX 12",
            GraphicsApi::OpenGl => "OpenGL",
        }
    }
    /// The API a name stands for, ignoring case; `None` for anything else.
    pub fn from_name(s: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|api| api.name().eq_ignore_ascii_case(s.trim()))
    }
    /// `HORIZON_GRAPHICS_API` (auto, vulkan, dx12 or opengl) if set, else `None`.
    pub fn from_env() -> Option<Self> {
        std::env::var("HORIZON_GRAPHICS_API")
            .ok()
            .and_then(|v| Self::from_name(&v))
    }
    /// `HORIZON_GRAPHICS_API` (auto, vulkan, dx12 or opengl) if set, else the setting.
    pub fn with_env(self) -> Self {
        Self::from_env().unwrap_or(self)
    }
}

/// What the frame limiter does in the last half millisecond before a frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Pacing {
    /// Sleep the whole wait: no CPU spent spinning, a little less precise; frames
    /// keep to a fixed grid of slots, so late wake-ups don't lower the frame rate.
    #[default]
    Efficient,
    /// Vanilla's `FramerateLimiter`: sleep, then spin until the deadline.
    Precise,
}

/// The performance overlay drawn over the HUD.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Overlay {
    #[default]
    Off,
    /// Frames per second and frame time.
    Fps,
    /// The numbers and a graph of recent frame times.
    Graph,
}

/// The choices of `simpleDistantMobs`, in blocks.
pub const SIMPLE_DISTANT_MOBS_STEPS: [u32; 6] = [0, 16, 24, 32, 48, 64];

/// The choices of `simpleDistantChunks`.
pub const SIMPLE_DISTANT_STEPS: [u32; 11] = [0, 8, 12, 16, 20, 24, 28, 32, 40, 48, 64];
/// The choices of `simpleDistantDecorations`, in blocks.
pub const SIMPLE_DECORATION_STEPS: [u32; 6] = [0, 8, 16, 24, 32, 48];
/// Default distant terrain disk cache limit, in MiB (`lod::bake::DEFAULT_LIMIT`).
pub const LOD_DISK_CACHE_DEFAULT_MIB: u32 = 512;
/// Sentinel value for `lod_disk_cache_mib` meaning no eviction limit.
pub const LOD_DISK_CACHE_UNLIMITED_MIB: u32 = u32::MAX;
/// The choices of `lodDiskCacheMiB`: Off, 512 MiB (default), 2 GiB, 8 GiB, Unlimited.
pub const LOD_DISK_CACHE_STEPS: [u32; 5] = [
    0,
    LOD_DISK_CACHE_DEFAULT_MIB,
    2048,
    8192,
    LOD_DISK_CACHE_UNLIMITED_MIB,
];
/// Parses a `lodDiskCacheMiB` value, snapping numeric values to the nearest valid step.
pub fn parse_lod_disk_cache_mib(value: &str) -> u32 {
    if value.eq_ignore_ascii_case("unlimited") {
        return LOD_DISK_CACHE_UNLIMITED_MIB;
    }
    let Ok(mib) = value.parse::<u32>() else {
        return LOD_DISK_CACHE_DEFAULT_MIB;
    };
    if mib == LOD_DISK_CACHE_UNLIMITED_MIB {
        return LOD_DISK_CACHE_UNLIMITED_MIB;
    }
    LOD_DISK_CACHE_STEPS
        .iter()
        .copied()
        .filter(|&step| step != LOD_DISK_CACHE_UNLIMITED_MIB)
        .min_by_key(|&step| step.abs_diff(mib))
        .unwrap_or(LOD_DISK_CACHE_DEFAULT_MIB)
}
/// Converts a `lod_disk_cache_mib` choice to a byte limit (`0` disables baking, `u64::MAX` is unlimited).
pub fn lod_disk_cache_limit_bytes(mib: u32) -> u64 {
    match mib {
        0 => 0,
        LOD_DISK_CACHE_UNLIMITED_MIB => u64::MAX,
        n => u64::from(n) << 20,
    }
}
/// Display label for a `lod_disk_cache_mib` choice.
pub fn lod_disk_cache_label(mib: u32) -> &'static str {
    match mib {
        0 => "Off",
        512 => "512 MiB",
        2048 => "2 GiB",
        8192 => "8 GiB",
        LOD_DISK_CACHE_UNLIMITED_MIB => "Unlimited",
        _ => "512 MiB",
    }
}
/// How finely far terrain is drawn (`FarDetail` in the LOD options).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum FarDetail {
    /// Each tile level starts at eight times its size from the camera.
    #[default]
    Full,
    /// Coarser levels start at half that distance: about a quarter of the
    /// far quads, for GPUs that far terrain slows down. Changes the picture.
    Reduced,
}
impl FarDetail {
    pub fn name(self) -> &'static str {
        match self {
            FarDetail::Full => "full",
            FarDetail::Reduced => "reduced",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            FarDetail::Full => "Full",
            FarDetail::Reduced => "Reduced",
        }
    }
    fn parse(s: &str) -> Self {
        if s == "reduced" {
            FarDetail::Reduced
        } else {
            FarDetail::Full
        }
    }
}

/// Frame generation: a frame made between each two real ones.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum FrameGeneration {
    #[default]
    Off,
    /// AMD FidelityFX Super Resolution 3.1's frame interpolation, ported to WGSL.
    Fsr31,
}
impl FrameGeneration {
    pub const ALL: [FrameGeneration; 2] = [FrameGeneration::Off, FrameGeneration::Fsr31];
    pub fn name(self) -> &'static str {
        match self {
            FrameGeneration::Off => "off",
            FrameGeneration::Fsr31 => "fsr3.1",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            FrameGeneration::Off => "Off",
            FrameGeneration::Fsr31 => "FSR 3.1",
        }
    }
    fn parse(s: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|f| f.name() == s)
            .unwrap_or_default()
    }
}

/// What the section mesher does with leaf faces inside a canopy. Terrain
/// geometry only: entities, particles and block entities are untouched.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LeafCullingMode {
    /// Every leaf face, as vanilla's fancy leaves draw them.
    #[default]
    Off,
    /// Drops a face between two leaves when the leaf it faces has a leaf or
    /// a full opaque cube behind it too: that face only shows through two
    /// cutout layers. The faces behind the outer layer stay, so a crown
    /// looks the same from outside. The faced leaf must be in the section
    /// (as `Hollow`), so the block behind it is at most a border cell of the
    /// next section, whose edits remesh this one.
    Hidden,
    /// Leaves surrounded on all six sides by leaves or full opaque cubes draw
    /// in the opaque layer, so their cutouts no longer show the layers behind.
    Solid,
    /// Like `Solid`, but a leaf with one open side draws opaque too: the
    /// exposed shell thins by a layer and the canopy looks chunkier.
    SolidAggressive,
    /// Drops the faces two leaves share, and, as `Hidden` does by its own rule, those of two
    /// mangrove roots. Faces toward air, cavities, partial
    /// models, unknown neighbours and section boundaries stay.
    Hollow,
}
impl LeafCullingMode {
    pub const ALL: [LeafCullingMode; 5] = [
        LeafCullingMode::Off,
        LeafCullingMode::Hidden,
        LeafCullingMode::Solid,
        LeafCullingMode::SolidAggressive,
        LeafCullingMode::Hollow,
    ];
    pub fn name(self) -> &'static str {
        match self {
            LeafCullingMode::Off => "off",
            LeafCullingMode::Hidden => "hidden",
            LeafCullingMode::Solid => "solid",
            LeafCullingMode::SolidAggressive => "solid_aggressive",
            LeafCullingMode::Hollow => "hollow",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            LeafCullingMode::Off => "Off",
            LeafCullingMode::Hidden => "Hidden Faces",
            LeafCullingMode::Solid => "Solid",
            LeafCullingMode::SolidAggressive => "Solid Aggressive",
            LeafCullingMode::Hollow => "Hollow",
        }
    }
    /// Whether this mode draws interior leaf faces in the solid layer.
    pub fn is_interior(self) -> bool {
        matches!(
            self,
            LeafCullingMode::Solid | LeafCullingMode::SolidAggressive
        )
    }
    fn parse(s: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|mode| mode.name() == s)
            .unwrap_or_default()
    }
}

/// TAA upscaling: the world renders this much smaller than the resolution scale's size,
/// and TAA builds the full-size picture from the jittered frames (FSR's and DLSS's ratios).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Upscaling {
    #[default]
    Native,
    Quality,
    Balanced,
    Performance,
    UltraPerformance,
}
impl Upscaling {
    pub const ALL: [Upscaling; 5] = [
        Upscaling::Native,
        Upscaling::Quality,
        Upscaling::Balanced,
        Upscaling::Performance,
        Upscaling::UltraPerformance,
    ];
    pub fn name(self) -> &'static str {
        match self {
            Upscaling::Native => "native",
            Upscaling::Quality => "quality",
            Upscaling::Balanced => "balanced",
            Upscaling::Performance => "performance",
            Upscaling::UltraPerformance => "ultraPerformance",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Upscaling::Native => "Native",
            Upscaling::Quality => "Quality",
            Upscaling::Balanced => "Balanced",
            Upscaling::Performance => "Performance",
            Upscaling::UltraPerformance => "Ultra Performance",
        }
    }
    /// Output pixels per rendered pixel, along each axis.
    pub fn ratio(self) -> f32 {
        match self {
            Upscaling::Native => 1.0,
            Upscaling::Quality => 1.5,
            Upscaling::Balanced => 1.7,
            Upscaling::Performance => 2.0,
            Upscaling::UltraPerformance => 3.0,
        }
    }
    fn parse(s: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|u| u.name() == s)
            .unwrap_or_default()
    }
}

/// The Screenshot Quality choices, times the game's resolution.
pub const SCREENSHOT_QUALITIES: [u32; 4] = [1, 2, 4, 8];
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum HdrMode {
    #[default]
    Off,
    On,
    Auto,
}
impl HdrMode {
    pub const ALL: [Self; 3] = [Self::Off, Self::On, Self::Auto];
    pub fn key(self) -> &'static str {
        match self {
            Self::Off => "false",
            Self::On => "true",
            Self::Auto => "auto",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::On => "On",
            Self::Auto => "Auto",
        }
    }
    fn parse(value: &str, default: Self) -> Self {
        match value {
            "false" | "off" => Self::Off,
            "true" | "on" => Self::On,
            "auto" => Self::Auto,
            _ => default,
        }
    }
}

/// What Horizon does with HDR's range above paper white, where no shader pack lights the world.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum HdrLook {
    /// Horizon's lift: light sources and the sun shine above paper white; lit surfaces stay at
    /// it.
    #[default]
    Horizon,
    /// Nothing lifted: HDR output shows the same picture as SDR.
    Vanilla,
}
impl HdrLook {
    pub const ALL: [Self; 2] = [Self::Horizon, Self::Vanilla];
    pub fn name(self) -> &'static str {
        match self {
            Self::Horizon => "horizon",
            Self::Vanilla => "vanilla",
        }
    }
    fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|look| look.name() == value)
    }
}

/// When hardware ray queries (`EXPERIMENTAL_RAY_QUERY`) and the ray-tracing acceleration scene
/// are requested and built (`horizon-graphics.txt` `rayTracing`; `auto` by default).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum RayTracingMode {
    /// Follows the picked shader pack: enabled when its manifest declares `[ray_tracing]`.
    #[default]
    Auto,
    /// Always requests ray queries at startup and keeps the ray scene ready.
    On,
    /// Disables hardware ray queries and the ray scene even if a pack declares `[ray_tracing]`.
    Off,
}
impl RayTracingMode {
    pub const ALL: [Self; 3] = [Self::Auto, Self::On, Self::Off];
    pub fn name(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::On => "on",
            Self::Off => "off",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::On => "On",
            Self::Off => "Off",
        }
    }
    fn parse(value: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|mode| mode.name() == value)
            .unwrap_or_default()
    }
}

static TRANSLUCENT_BATCHING_OFFERED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
/// Whether the device can batch translucent quads (`Graphics::translucent_batching`): set when
/// the renderer starts. OpenGL needs native indirect lists to avoid replaying each
/// entry on the CPU. Where batching is unavailable the settings grey its switch out.
pub fn offer_translucent_batching(on: bool) {
    TRANSLUCENT_BATCHING_OFFERED.store(on, std::sync::atomic::Ordering::Relaxed);
}
pub fn translucent_batching_offered() -> bool {
    TRANSLUCENT_BATCHING_OFFERED.load(std::sync::atomic::Ordering::Relaxed)
}

/// Parallel Tick's setting, for the worlds this game runs itself (single player, open to LAN):
/// whether the server tick's phases that give the same result in any order share their work
/// among helper threads (`parallel`). Auto shares it only while the tick is heavy and sharing
/// makes it faster; a quiet world stays on one thread and starts no helper.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ParallelTickMode {
    #[default]
    Off = 0,
    Auto = 1,
    On = 2,
}
impl ParallelTickMode {
    pub const ALL: [ParallelTickMode; 3] = [
        ParallelTickMode::Off,
        ParallelTickMode::Auto,
        ParallelTickMode::On,
    ];
    pub fn name(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Auto => "auto",
            Self::On => "on",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Auto => "Auto",
            Self::On => "On",
        }
    }
    fn parse(s: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|m| m.name() == s)
            .unwrap_or_default()
    }
}

/// GPU Culling's setting: off, on where it is offered, or Auto, which has it on only where the
/// CPU limits the frame and it makes the frame faster (`autotune::GpuCullingAuto`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum GpuCullingMode {
    #[default]
    Off,
    On,
    Auto,
}
impl GpuCullingMode {
    pub const ALL: [GpuCullingMode; 3] = [
        GpuCullingMode::Off,
        GpuCullingMode::On,
        GpuCullingMode::Auto,
    ];
    /// The value in `horizon-graphics.txt`: `true` and `false` as the switch wrote them.
    pub fn key(self) -> &'static str {
        match self {
            Self::Off => "false",
            Self::On => "true",
            Self::Auto => "auto",
        }
    }
    /// The word `horizon-ctl gpu-culling` takes.
    pub fn name(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::On => "on",
            Self::Auto => "auto",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::On => "On",
            Self::Auto => "Auto",
        }
    }
    fn parse(s: &str, default: Self) -> Self {
        match s {
            "true" | "on" => Self::On,
            "false" | "off" => Self::Off,
            "auto" => Self::Auto,
            _ => default,
        }
    }
}

/// Whether GPU Culling (`Graphics::gpu_culling`) can be switched on here, and why not: set when a
/// renderer starts, and again when its pass can't be set up or its buffers stop fitting in video
/// memory. Where it isn't offered the settings grey its switch out with the reason, and the saved
/// value waits for a renderer that offers it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GpuCullingOffer {
    /// No count draws the GPU wrote, compute shaders or working first instances (OpenGL, Metal,
    /// Vulkan without `VK_KHR_draw_indirect_count`, Intel Gen11/Gen12's Vulkan driver), vanilla
    /// frames drawn flat, or a pass the driver couldn't build.
    Unsupported = 0,
    /// A software adapter (WARP, lavapipe): the pass would run on the CPU, beside the frame.
    Software = 1,
    /// Its buffers stopped fitting in video memory: off until the next renderer.
    OutOfMemory = 2,
    /// DX12 with flat page groups, whose count draws leave each draw's base vertex out of
    /// what the near sections' packed faces are read by (`gpu_culling::loses_base_vertex`).
    Dx12 = 3,
    /// The graphics device was lost while its frames were drawn (`lose_gpu_culling`): off
    /// for the renderers after it, until Horizon restarts.
    DeviceLost = 5,
    Offered = 4,
}
impl GpuCullingOffer {
    /// The greyed switch's tooltip; `None` where it is offered.
    pub fn reason(self) -> Option<&'static str> {
        match self {
            Self::Unsupported => Some("Your GPU or graphics API doesn't support it."),
            Self::Software => Some("Not with software rendering, which runs it on the CPU."),
            Self::OutOfMemory => Some("Out of video memory: off until the next start."),
            Self::Dx12 => Some("Not on DirectX 12 yet: try the Vulkan graphics API."),
            Self::DeviceLost => Some("The graphics device was lost: off until the next start."),
            Self::Offered => None,
        }
    }
}
static GPU_CULLING_OFFER: std::sync::atomic::AtomicU8 =
    std::sync::atomic::AtomicU8::new(GpuCullingOffer::Unsupported as u8);
pub fn offer_gpu_culling(offer: GpuCullingOffer) {
    GPU_CULLING_OFFER.store(offer as u8, std::sync::atomic::Ordering::Relaxed);
}
pub fn gpu_culling_offer() -> GpuCullingOffer {
    match GPU_CULLING_OFFER.load(std::sync::atomic::Ordering::Relaxed) {
        1 => GpuCullingOffer::Software,
        2 => GpuCullingOffer::OutOfMemory,
        3 => GpuCullingOffer::Dx12,
        4 => GpuCullingOffer::Offered,
        5 => GpuCullingOffer::DeviceLost,
        _ => GpuCullingOffer::Unsupported,
    }
}
/// Set once the graphics device was lost while GPU culling drew the frames (the game's
/// `recover_device`): the renderers made after it don't offer it (`GpuCullingOffer::DeviceLost`),
/// so a fault in its frames can't lose the device again after every recovery.
static GPU_CULLING_LOST: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub fn lose_gpu_culling() {
    GPU_CULLING_LOST.store(true, std::sync::atomic::Ordering::Relaxed);
}
pub fn gpu_culling_lost() -> bool {
    GPU_CULLING_LOST.load(std::sync::atomic::Ordering::Relaxed)
}

/// Preferred solid-terrain rendering pipeline (`terrainPipeline` in `horizon-graphics.txt`).
/// Applies at the next start (`HORIZON_MESH_SHADER` overrides when set).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum TerrainPipelineMode {
    /// MDI, or Mesh Shaders where the adapter has them and a startup benchmark (cached on disk)
    /// finds them faster. Never `Flat` for every frame.
    #[default]
    Auto,
    /// Standard per-section multi-draw indirect (MDI) terrain pipeline.
    Mdi,
    /// Single-list flat pulled terrain pipeline (`gfx/flat.rs`).
    Flat,
    /// Hardware mesh-shader terrain pipeline (when offered by the adapter).
    Mesh,
}
impl TerrainPipelineMode {
    pub const ALL: [Self; 4] = [Self::Auto, Self::Mdi, Self::Flat, Self::Mesh];
    /// Choices offered on adapters without hardware mesh shaders (Auto is then MDI).
    pub const WITHOUT_MESH: [Self; 3] = [Self::Auto, Self::Mdi, Self::Flat];
    /// Choices offered on adapters with mesh shaders but without Flat storage-buffer support.
    pub const WITHOUT_FLAT: [Self; 3] = [Self::Auto, Self::Mdi, Self::Mesh];
    /// Choices offered when neither Flat nor hardware mesh shaders are supported.
    pub const ONLY_AUTO_MDI: [Self; 2] = [Self::Auto, Self::Mdi];
    pub fn choices(mesh_offered: bool, flat_offered: bool) -> &'static [Self] {
        match (mesh_offered, flat_offered) {
            (true, true) => &Self::ALL,
            (false, true) => &Self::WITHOUT_MESH,
            (true, false) => &Self::WITHOUT_FLAT,
            (false, false) => &Self::ONLY_AUTO_MDI,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Mdi => "mdi",
            Self::Flat => "flat",
            Self::Mesh => "mesh",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::Mdi => "MDI",
            Self::Flat => "Flat",
            Self::Mesh => "Mesh Shaders",
        }
    }
    pub fn parse(value: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|mode| mode.name().eq_ignore_ascii_case(value.trim()))
            .unwrap_or_default()
    }
}

/// Whether hardware mesh shaders (`Graphics::terrain_pipeline`) are offered on the active
/// adapter, and why not. Greyed out in Graphics Settings when unavailable while the saved
/// choice waits for a mesh-capable GPU/API.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MeshPipelineOffer {
    Unsupported = 0,
    Software = 1,
    Offered = 2,
}
impl MeshPipelineOffer {
    pub fn reason(self) -> Option<&'static str> {
        match self {
            Self::Unsupported => Some("Your GPU or graphics API doesn't support mesh shaders."),
            Self::Software => Some("Not with software rendering, which runs it on the CPU."),
            Self::Offered => None,
        }
    }
}
static MESH_PIPELINE_OFFER: std::sync::atomic::AtomicU8 =
    std::sync::atomic::AtomicU8::new(MeshPipelineOffer::Unsupported as u8);
pub fn offer_mesh_pipeline(offer: MeshPipelineOffer) {
    MESH_PIPELINE_OFFER.store(offer as u8, std::sync::atomic::Ordering::Relaxed);
}
pub fn mesh_pipeline_offer() -> MeshPipelineOffer {
    match MESH_PIPELINE_OFFER.load(std::sync::atomic::Ordering::Relaxed) {
        1 => MeshPipelineOffer::Software,
        2 => MeshPipelineOffer::Offered,
        _ => MeshPipelineOffer::Unsupported,
    }
}

static FLAT_PIPELINE_OFFERED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(true);
pub fn offer_flat_pipeline(offered: bool) {
    FLAT_PIPELINE_OFFERED.store(offered, std::sync::atomic::Ordering::Relaxed);
}
pub fn flat_pipeline_offered() -> bool {
    FLAT_PIPELINE_OFFERED.load(std::sync::atomic::Ordering::Relaxed)
}

/// Backend selected by the on-device terrain autotuner for `TerrainPipelineMode::Auto`,
/// displayed as `Auto (MDI)`, `Auto (Flat)`, or `Auto (Mesh)` in Graphics Settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MeshPipelineAutoPick {
    Unknown = 0,
    Mdi = 1,
    Flat = 2,
    Mesh = 3,
}
impl MeshPipelineAutoPick {
    pub fn auto_label(self) -> &'static str {
        match self {
            Self::Unknown => "Auto",
            Self::Mdi => "Auto (MDI)",
            Self::Flat => "Auto (Flat)",
            Self::Mesh => "Auto (Mesh)",
        }
    }
}
static MESH_PIPELINE_AUTO_PICK: std::sync::atomic::AtomicU8 =
    std::sync::atomic::AtomicU8::new(MeshPipelineAutoPick::Unknown as u8);
pub fn set_mesh_pipeline_auto_pick(pick: MeshPipelineAutoPick) {
    MESH_PIPELINE_AUTO_PICK.store(pick as u8, std::sync::atomic::Ordering::Relaxed);
}
pub fn mesh_pipeline_auto_pick() -> MeshPipelineAutoPick {
    match MESH_PIPELINE_AUTO_PICK.load(std::sync::atomic::Ordering::Relaxed) {
        1 => MeshPipelineAutoPick::Mdi,
        2 => MeshPipelineAutoPick::Flat,
        3 => MeshPipelineAutoPick::Mesh,
        _ => MeshPipelineAutoPick::Unknown,
    }
}

impl Graphics {
    /// Whether the selected packs leave vanilla's block models in place.
    /// Horizon's occlusion assumptions (entity and leaf culling) hold only
    /// for those: a pack can replace an opaque cube's model or a leaf's.
    pub fn vanilla_models(&self, resource_packs: &[String]) -> bool {
        resource_packs.iter().all(|id| id == "vanilla")
    }
    /// The same check including packs overlaid by the connected server.
    /// Their ids are namespaced as `server/...`, so an active server pack
    /// disables model-dependent occlusion assumptions.
    pub fn vanilla_models_with_server_packs<'a>(
        &self,
        resource_packs: impl IntoIterator<Item = &'a str>,
        server_packs: impl IntoIterator<Item = &'a str>,
    ) -> bool {
        resource_packs
            .into_iter()
            .chain(server_packs)
            .all(|id| id == "vanilla")
    }
    /// The leaf culling the mesher may apply. Any active resource pack that
    /// overrides or filters leaf assets (or could not be inspected) falls back
    /// to `Off`, which draws exactly vanilla's leaves.
    pub fn leaf_culling_effective(&self, packs_override_leaves: bool) -> LeafCullingMode {
        if packs_override_leaves {
            LeafCullingMode::Off
        } else {
            self.leaf_culling
        }
    }
}
#[derive(Clone, Debug, PartialEq)]
pub struct Graphics {
    pub preset: Preset,
    /// Distant surface terrain range, in chunks; 0 disables LODs.
    pub lod_distance: u32,
    /// How finely far terrain is drawn; Full unless the player picks Reduced.
    pub far_detail: FarDetail,
    /// Per-dimension baked distant terrain disk cache limit in MiB; 0 disables baking,
    /// `LOD_DISK_CACHE_UNLIMITED_MIB` disables eviction. Defaults to 512 MiB.
    pub lod_disk_cache_mib: u32,
    /// Skip sections hidden behind closed ones (vanilla's occlusion graph).
    pub cave_culling: bool,
    /// Near solid terrain culled, and its draws listed, on the GPU (`gfx::gpu_culling`), where it
    /// is offered (`gpu_culling_offer`). Off by default (GPU Culling, Performance graphics); it
    /// applies at once, and every preset sets it to Auto. Every save writes it, so a default
    /// turned on later needs a new key, as `batchTranslucent` did. Auto turns it on only where
    /// the CPU limits the frame and it makes the frame faster (`autotune`).
    pub gpu_culling: GpuCullingMode,
    /// Skip drawing entities hidden behind opaque terrain, synchronously or asynchronously.
    pub entity_culling: EntityCullingMode,
    /// Minimum entity population for coarse AABB culling; zero disables it.
    pub entity_culling_precheck: u32,
    /// Skip particles outside the view or hidden behind opaque terrain.
    pub particle_culling: ParticleCullingMode,
    /// Terrain leaf faces inside a canopy (see [`LeafCullingMode`]); `Off` draws
    /// vanilla's fancy leaves. Ignored with a resource pack that may replace
    /// the vanilla leaf models ([`Graphics::leaf_culling_effective`]).
    pub leaf_culling: LeafCullingMode,
    /// Draw regular ice opaque in the solid pass, without its see-through texture.
    pub opaque_ice: bool,
    /// Opt-in coplanar greedy meshing for near terrain (effective only when Smooth Lighting
    /// is Off and Biome Blend is 0).
    pub greedy_meshing: bool,
    /// Cache settled shulker-box models.
    pub cache_shulker_boxes: bool,
    /// Cache sign-text geometry.
    pub cache_signs: bool,
    /// Cache decorated pots outside their wobble animation.
    pub cache_decorated_pots: bool,
    /// Cache bells while they are not ringing.
    pub cache_bells: bool,
    /// Cache closed chests, including copper variants.
    pub cache_chests: bool,
    /// Cache banner poles while leaving their flags animated.
    pub cache_banners: bool,
    /// Cache copper-golem statue models.
    pub cache_copper_golem_statues: bool,
    /// Meshed sections uploaded per frame; 0 uploads all that are ready.
    pub chunk_updates: u32,
    /// Section mesh bytes uploaded per frame, in KiB; 0 is unlimited.
    pub upload_budget_kib: u32,
    /// The block textures' video memory (their top mip level), in MiB; 0 leaves it to
    /// Horizon (`sprites::DEFAULT_TEXTURE_BUDGET`). Applies when resources next load.
    pub texture_budget_mib: u32,
    /// The LabPBR maps' video memory (their top mip level), in MiB; 0 leaves it to Horizon:
    /// a quarter of the block textures' budget. Applies when resources next load.
    pub pbr_budget_mib: u32,
    pub sky: bool,
    pub fog: bool,
    pub weather: bool,
    pub animated_textures: bool,
    /// Dithers the small mip levels of cutouts from 64 texels up, so a high-resolution pack's
    /// fine plants keep their coverage in the distance; off is vanilla's look.
    pub dither_cutout_mips: bool,
    /// Sections past this many chunks mesh with less detail ([`SIMPLE_DISTANT_STEPS`]); 0 is off.
    pub simple_distant_chunks: u32,
    /// Signs, banners and item frames past this many blocks draw with less detail
    /// ([`SIMPLE_DECORATION_STEPS`]); 0 is off.
    pub simple_distant_decorations: u32,
    /// Mobs past this many blocks are posed less often and drawn without armour and held items
    /// ([`SIMPLE_DISTANT_MOBS_STEPS`]); 0 is off.
    pub simple_distant_mobs: u32,
    pub present_mode: PresentMode,
    pub pacing: Pacing,
    /// Chunk worker threads; 0 uses every core but one. Applies at the next start.
    pub workers: u32,
    /// Parallel Tick (Performance graphics, beside Worker Threads): applies from the next tick,
    /// and no preset sets it.
    pub parallel_tick: ParallelTickMode,
    pub overlay: Overlay,
    /// World resolution as a percentage of the window's (50..=200).
    pub resolution_scale: u32,
    /// Dynamic Resolution: below 100%, `resolution_scale` is the floor, and the scale rises
    /// toward 100% while the GPU keeps `target_fps` (`crate::dynamic_resolution`). Off by default.
    pub dynamic_resolution: bool,
    /// The frame rate Dynamic Resolution keeps (30..=240).
    pub target_fps: u32,
    /// FXAA over the world.
    pub fxaa: bool,
    /// TAA over the world (FXAA is off while it is on).
    pub taa: bool,
    /// 4x MSAA on opaque and cutout terrain (FXAA and TAA are off while it is on).
    pub msaa4x: bool,
    /// TAA upscaling; anything but `Native` comes with `taa` on.
    pub upscaling: Upscaling,
    /// How much the upscaled picture is sharpened, 0..=100 (percent of the most).
    pub upscaling_sharpness: u32,
    /// F2 screenshots at this many times the game's resolution: 1, 2, 4 or 8.
    pub screenshot_quality: u32,
    /// Frame generation (Horizon setting), off by default.
    pub frame_generation: FrameGeneration,
    /// HDR output (HDR10, or scRGB), where the display path offers it.
    pub hdr: HdrMode,
    /// HDR paper white (where SDR white sits), in nits; 0 is Auto: the desktop's SDR
    /// white, as the system reports it ([`Graphics::paper_white_nits`]).
    pub hdr_paper_white: u32,
    /// HDR peak brightness the world's highlights reach, in nits (200..=10 000); 0 is Auto:
    /// what the system reports for the display ([`Graphics::peak_nits`]).
    pub hdr_peak: u32,
    /// HDR black level: the display's darkest black, in hundredths of a nit; 0, the default,
    /// lifts nothing. Shadows are lifted onto it, and the HDR metadata says it.
    pub hdr_black_level: u32,
    /// HDR brightness of the HUD and menus, in nits; 0 is Auto: at paper white
    /// ([`Graphics::ui_nits`]). The first-person hand stays at the world's.
    pub hdr_ui_nits: u32,
    /// HDR Color Boost, 0..=100 percent: how far HDR output stretches the picture's BT.709
    /// colours toward the display's own primaries (`gfx::hdr::gamut`), as wide-gamut displays
    /// often show SDR. 0, the default, shows the colours exactly. scRGB output on Wayland is left
    /// unboosted (`EffectiveOutput::compositor_stretches`).
    pub hdr_color_boost: u32,
    /// HDR's look with no shader pack running.
    pub hdr_look: HdrLook,
    /// The graphics driver whose last start ended before HDR output showed a frame (the
    /// marker found, [`HDR_MARKER`]): a window on it stays SDR whatever the mode, until the
    /// mode is changed or the window starts on another driver ([`Graphics::hdr_held`]).
    /// Empty for a marker that named no driver: the first one seen holds it.
    pub hdr_failed_start: Option<String>,
    /// The graphics driver whose last start lost the graphics device with HDR output on
    /// (`gfx::safe_start`): HDR output is held back on it like [`Graphics::hdr_failed_start`].
    pub safe_start: Option<String>,
    /// Battery mode: at most 60 frames per second in a world and 30 in menus
    /// or behind other windows, and half the automatic size of the pools the
    /// client starts — chunk building, the tick's helpers, chunk decoding, saves,
    /// network and chunk encoding — which they take at the next start; the frame
    /// cap applies at once. Off by default; it changes when frames are drawn and
    /// how many threads run, never what they show or the ticks.
    pub battery: bool,
    /// Reuse the shader pack's last shadow map when sun, view, scene revision and
    /// pack uniforms still match. Off by default: vanilla loaders redraw every frame
    /// (or every `shadowInterval`), and a hit with a stale key shows old shadows.
    pub shadow_cache: bool,
    /// Whether hardware ray tracing (`EXPERIMENTAL_RAY_QUERY` and `RayScene`) follows the pack
    /// (`auto`), is always requested (`on`), or stays disabled (`off`).
    pub ray_tracing: RayTracingMode,
    /// The graphics API (Windows only; see `GraphicsApi`).
    pub api: GraphicsApi,
    /// Preferred solid-terrain rendering pipeline (`TerrainPipelineMode`, next start).
    pub terrain_pipeline: TerrainPipelineMode,
    /// Backend hold after a GPU search watchdog timeout (`gfx::safe_start`): applied in memory
    /// without overwriting [`Graphics::api`] (`graphicsApi`) in `horizon-graphics.txt`, and
    /// dropped when the graphics driver changes (`watchdog_driver`) or `api` is changed.
    pub watchdog_api: Option<GraphicsApi>,
    /// Graphics driver on which [`Graphics::watchdog_api`] settled (`watchdogDriver`).
    pub watchdog_driver: Option<String>,
    /// Exact backend and driver fingerprints deferred by Auto after consecutive losses.
    pub lost_drivers: Vec<String>,
    /// Translucent quads in vertex buffers of their own (`gfx`'s translucent arena), so their
    /// back-to-front draws go out in a few calls, for a little more video memory. On by
    /// default (Translucent Batching, Advanced graphics); read when a renderer is made (start,
    /// resource-pack reload), where it is offered (`translucent_batching_offered`). Its key is
    /// `batchTranslucent`: `translucentBatching`, which every save wrote as false while it was
    /// off by default and had no switch, stays ignored.
    pub translucent_batching: bool,
    /// The native `horizon:<manifest-id>` or classic filename picked in `shaderpacks/`; empty: none. Its key is
    /// not `shaderPack`, which versions before the clean-room rewrite saved and which stays
    /// ignored.
    pub shader_pack: String,
}
impl Default for Graphics {
    fn default() -> Self {
        Self {
            preset: Preset::Custom,
            lod_distance: 0,
            far_detail: FarDetail::Full,
            lod_disk_cache_mib: LOD_DISK_CACHE_DEFAULT_MIB,
            cave_culling: true,
            gpu_culling: GpuCullingMode::Off,
            entity_culling: EntityCullingMode::Off,
            entity_culling_precheck: 64,
            particle_culling: ParticleCullingMode::Off,
            leaf_culling: LeafCullingMode::Off,
            opaque_ice: false,
            greedy_meshing: false,
            // The caches leave the picture as it is, so they are on unless the player turns one off.
            cache_shulker_boxes: true,
            cache_signs: true,
            cache_decorated_pots: true,
            cache_bells: true,
            cache_chests: true,
            cache_banners: true,
            cache_copper_golem_statues: true,
            chunk_updates: 0,
            upload_budget_kib: 0,
            texture_budget_mib: 0,
            pbr_budget_mib: 0,
            sky: true,
            fog: true,
            weather: true,
            animated_textures: true,
            dither_cutout_mips: false,
            simple_distant_chunks: 0,
            simple_distant_decorations: 0,
            simple_distant_mobs: 0,
            present_mode: PresentMode::Auto,
            pacing: Pacing::Efficient,
            workers: 0,
            parallel_tick: ParallelTickMode::Off,
            overlay: Overlay::Off,
            resolution_scale: 100,
            dynamic_resolution: false,
            target_fps: 60,
            fxaa: false,
            taa: false,
            msaa4x: false,
            upscaling: Upscaling::Native,
            upscaling_sharpness: 85,
            screenshot_quality: 1,
            frame_generation: FrameGeneration::Off,
            hdr: HdrMode::Off,
            hdr_paper_white: 0,
            hdr_peak: 0,
            hdr_black_level: 0,
            hdr_ui_nits: 0,
            hdr_color_boost: 0,
            hdr_look: HdrLook::Horizon,
            hdr_failed_start: None,
            safe_start: None,
            battery: false,
            shadow_cache: false,
            ray_tracing: RayTracingMode::Auto,
            api: GraphicsApi::Auto,
            terrain_pipeline: TerrainPipelineMode::Auto,
            watchdog_api: None,
            watchdog_driver: None,
            lost_drivers: Vec::new(),
            translucent_batching: true,
            shader_pack: String::new(),
        }
    }
}
fn bool_text(v: bool) -> &'static str {
    if v { "true" } else { "false" }
}
impl Graphics {
    pub fn load(dir: &Path) -> Self {
        let mut g: Self = fs::read_to_string(dir.join(FILE))
            .map(|t| Self::parse(&t))
            .unwrap_or_default();
        let marker = dir.join(HDR_MARKER);
        if let Ok(text) = fs::read_to_string(&marker)
            && fs::remove_file(&marker).is_ok()
            && g.hdr != HdrMode::Off
        {
            g.hdr_failed_start = Some(marker_driver(&text).to_owned());
            g.save(dir);
            log::warn!(
                "the last start ended before HDR output showed a frame; HDR output stays off with that graphics driver until the HDR mode is changed (graphics option hdrFailedStart, in {FILE})"
            );
        }
        crate::lod::bake::set_client_limit(lod_disk_cache_limit_bytes(g.lod_disk_cache_mib));
        g
    }
    /// Whether HDR output is held back on a window whose graphics driver is `driver`
    /// (`gfx::output::window_driver`): the last start on it ended before HDR output
    /// showed a frame ([`Graphics::hdr_failed_start`]), or lost the graphics device
    /// ([`Graphics::safe_start`]).
    pub fn hdr_held(&self, driver: &str) -> bool {
        self.hdr_failed_start
            .as_deref()
            .is_some_and(|failed| failed.is_empty() || failed == driver)
            || self.safe_start_holds_hdr(driver)
    }
    /// The window's renderer runs on `driver`: a failed start that named no driver is this
    /// one's now, and another driver's (a driver update, another GPU) is dropped, so HDR output
    /// is tried again; the device-loss hold settles too (`settle_safe_start`). True when it
    /// changed.
    pub fn settle_failed_start(&mut self, driver: &str) -> bool {
        let lost = self.settle_safe_start(driver);
        match self.hdr_failed_start.as_deref() {
            Some("") => self.hdr_failed_start = Some(driver.to_owned()),
            Some(failed) if failed != driver => self.hdr_failed_start = None,
            _ => return lost,
        }
        true
    }
    /// The graphics API to start the renderer with. A watchdog step-down hold applies while the
    /// player leaves the API on Auto. An explicit [`Graphics::api`] choice always wins.
    pub fn effective_api(&self) -> GraphicsApi {
        if self.api == GraphicsApi::Auto {
            self.watchdog_api.unwrap_or(self.api)
        } else {
            self.api
        }
    }
    pub fn parse(text: &str) -> Self {
        let mut g = Self::default();
        let mut settings_version = 0u32;
        // UI Brightness: `hdrUiNits`, else an older file's share of Paper White.
        let (mut ui_nits, mut ui_share) = (None, None);
        // The look: `hdrLook`, else an older file's `hdrLighting`, whose off was Vanilla.
        let (mut look, mut lighting) = (None, None);
        for line in text.lines() {
            let Some((key, value)) = line.split_once(':') else {
                continue;
            };
            let value = value.trim();
            let flag = |d: bool| match value {
                "true" => true,
                "false" => false,
                _ => d,
            };
            let number = |d: u32| value.parse().unwrap_or(d);
            match key.trim() {
                "settingsVersion" => settings_version = number(0),
                "preset" => g.preset = Preset::parse(value),
                "lodDistance" => {
                    g.lod_distance = number(g.lod_distance).min(crate::lod::MAX_CHUNKS)
                }
                "farDetail" => g.far_detail = FarDetail::parse(value),
                "lodDiskCacheMiB" => g.lod_disk_cache_mib = parse_lod_disk_cache_mib(value),
                "caveCulling" => g.cave_culling = flag(g.cave_culling),
                "gpuCulling" => g.gpu_culling = GpuCullingMode::parse(value, g.gpu_culling),
                "entityCulling" => g.entity_culling = EntityCullingMode::parse(value),
                "entityCullingPrecheck" => {
                    g.entity_culling_precheck = number(g.entity_culling_precheck).min(512)
                }
                "particleCulling" => g.particle_culling = ParticleCullingMode::parse(value),
                "leafCulling" => g.leaf_culling = LeafCullingMode::parse(value),
                "opaqueIce" => g.opaque_ice = flag(g.opaque_ice),
                "greedyMeshing" => g.greedy_meshing = flag(g.greedy_meshing),
                "parallelTick" => g.parallel_tick = ParallelTickMode::parse(value),
                "blockEntityCache" => {
                    let enabled = flag(false);
                    g.cache_shulker_boxes = enabled;
                    g.cache_signs = enabled;
                    g.cache_decorated_pots = enabled;
                    g.cache_bells = enabled;
                    g.cache_chests = enabled;
                    g.cache_banners = enabled;
                    g.cache_copper_golem_statues = enabled;
                }
                "blockEntityCacheShulkerBoxes" => {
                    g.cache_shulker_boxes = flag(g.cache_shulker_boxes)
                }
                "blockEntityCacheSigns" => g.cache_signs = flag(g.cache_signs),
                "blockEntityCacheDecoratedPots" => {
                    g.cache_decorated_pots = flag(g.cache_decorated_pots)
                }
                "blockEntityCacheBells" => g.cache_bells = flag(g.cache_bells),
                "blockEntityCacheChests" => g.cache_chests = flag(g.cache_chests),
                "blockEntityCacheBanners" => g.cache_banners = flag(g.cache_banners),
                "blockEntityCacheCopperGolemStatues" => {
                    g.cache_copper_golem_statues = flag(g.cache_copper_golem_statues)
                }
                "chunkUpdates" => g.chunk_updates = number(g.chunk_updates).min(512),
                "uploadBudgetKiB" => g.upload_budget_kib = number(g.upload_budget_kib).min(65536),
                "textureBudgetMiB" => {
                    g.texture_budget_mib = number(g.texture_budget_mib).min(16384);
                }
                "pbrBudgetMiB" => {
                    g.pbr_budget_mib = number(g.pbr_budget_mib).min(16384);
                }
                "sky" => g.sky = flag(g.sky),
                "fog" => g.fog = flag(g.fog),
                "weather" => g.weather = flag(g.weather),
                "animatedTextures" => g.animated_textures = flag(g.animated_textures),
                "ditherCutoutMips" => g.dither_cutout_mips = flag(g.dither_cutout_mips),
                "simpleDistantChunks" => {
                    let chunks = number(g.simple_distant_chunks);
                    if SIMPLE_DISTANT_STEPS.contains(&chunks) {
                        g.simple_distant_chunks = chunks;
                    }
                }
                "simpleDistantDecorations" => {
                    let blocks = number(g.simple_distant_decorations);
                    if SIMPLE_DECORATION_STEPS.contains(&blocks) {
                        g.simple_distant_decorations = blocks;
                    }
                }
                "simpleDistantMobs" => {
                    let blocks = number(g.simple_distant_mobs);
                    if SIMPLE_DISTANT_MOBS_STEPS.contains(&blocks) {
                        g.simple_distant_mobs = blocks;
                    }
                }
                "presentMode" => g.present_mode = PresentMode::parse(value),
                "framePacing" => {
                    g.pacing = if value == "precise" {
                        Pacing::Precise
                    } else {
                        Pacing::Efficient
                    }
                }
                "workers" => g.workers = number(g.workers).min(64),
                "resolutionScale" => g.resolution_scale = number(g.resolution_scale).clamp(50, 200),
                "dynamicResolution" => g.dynamic_resolution = flag(g.dynamic_resolution),
                "targetFps" => g.target_fps = number(g.target_fps).clamp(30, 240),
                "fxaa" => g.fxaa = flag(g.fxaa),
                "taa" => g.taa = flag(g.taa),
                "msaa4x" => g.msaa4x = flag(g.msaa4x),
                "upscaling" => g.upscaling = Upscaling::parse(value),
                "upscalingSharpness" => {
                    g.upscaling_sharpness = number(g.upscaling_sharpness).min(100)
                }
                "screenshotQuality" => {
                    g.screenshot_quality = Some(number(0))
                        .filter(|q| SCREENSHOT_QUALITIES.contains(q))
                        .unwrap_or(1)
                }
                "frameGeneration" => g.frame_generation = FrameGeneration::parse(value),
                "hdr" => g.hdr = HdrMode::parse(value, g.hdr),
                "hdrLook" => look = HdrLook::parse(value),
                "hdrLighting" => lighting = Some(flag(lighting.unwrap_or(true))),
                "hdrPaperWhite" => g.hdr_paper_white = nits_setting(number(g.hdr_paper_white)),
                "hdrUiNits" => ui_nits = value.parse().ok().map(nits_setting),
                "hdrUiBrightness" => ui_share = value.parse::<u32>().ok(),
                "hdrPeak" => {
                    g.hdr_peak = match number(g.hdr_peak) {
                        0 => 0,
                        n => n.clamp(200, 10_000),
                    }
                }
                "hdrBlackLevel" => g.hdr_black_level = number(g.hdr_black_level).min(100),
                "hdrColorBoost" => g.hdr_color_boost = number(g.hdr_color_boost).min(100),
                "hdrFailedStart" => g.hdr_failed_start = Some(value.to_owned()),
                "safeStart" => g.safe_start = Some(value.to_owned()),
                "batteryMode" => g.battery = flag(g.battery),
                "shadowCache" => g.shadow_cache = flag(g.shadow_cache),
                "rayTracing" => g.ray_tracing = RayTracingMode::parse(value),
                "batchTranslucent" => g.translucent_batching = flag(g.translucent_batching),
                "graphicsApi" => g.api = GraphicsApi::from_name(value).unwrap_or_default(),
                "terrainPipeline" => g.terrain_pipeline = TerrainPipelineMode::parse(value),
                "watchdogApi" => g.watchdog_api = GraphicsApi::from_name(value),
                "lostDriver" => g.lost_drivers.push(value.to_owned()),
                "watchdogDriver" => g.watchdog_driver = Some(value.to_owned()),
                "pickedShaderPack" => g.shader_pack = value.to_owned(),
                "overlay" => {
                    g.overlay = match value {
                        "fps" => Overlay::Fps,
                        "graph" => Overlay::Graph,
                        _ => Overlay::Off,
                    }
                }
                _ => {}
            }
        }
        // Before #27261 the six model caches defaulted off and sign text stayed on. Only that
        // complete legacy default pattern is migrated; mixed or explicitly all-off profiles keep
        // their choices, even when an older build removed the version marker on a downgrade.
        if settings_version < 1
            && !g.cache_shulker_boxes
            && g.cache_signs
            && !g.cache_decorated_pots
            && !g.cache_bells
            && !g.cache_chests
            && !g.cache_banners
            && !g.cache_copper_golem_statues
        {
            g.cache_shulker_boxes = true;
            g.cache_decorated_pots = true;
            g.cache_bells = true;
            g.cache_chests = true;
            g.cache_banners = true;
            g.cache_copper_golem_statues = true;
        }
        // The share was 25 to 100% of Paper White. 100% is Auto, and so is any share of an
        // Auto Paper White, whose nits the file doesn't hold; another share of a Paper White set
        // by hand is its nits, to the nearest step.
        g.hdr_ui_nits = ui_nits.unwrap_or(match (ui_share, g.hdr_paper_white) {
            (Some(share), paper) if share < 100 && paper != 0 => {
                ((paper * share.max(25) + 500) / 1000).max(1) * 10
            }
            _ => 0,
        });
        g.hdr_look = look.unwrap_or(match lighting {
            Some(false) => HdrLook::Vanilla,
            _ => HdrLook::Horizon,
        });
        // 4x MSAA replaces FXAA and TAA, and TAA's upscaling with it: a file naming them too
        // (edited by hand) keeps it, as the Anti-aliasing button would.
        if g.msaa4x {
            (g.fxaa, g.taa, g.upscaling) = (false, false, Upscaling::Native);
        }
        g
    }
    /// Whether near-terrain greedy meshing is active: requires opt-in (`greedy_meshing`),
    /// Smooth Lighting off, and Biome Blend 0.
    pub fn greedy_meshing_effective(&self, smooth_lighting: bool, biome_blend: i32) -> bool {
        self.greedy_meshing && !smooth_lighting && biome_blend == 0
    }
    pub fn serialize(&self) -> String {
        let mut text = format!(
            "settingsVersion:1\npreset:{}\nlodDistance:{}\nfarDetail:{}\ncaveCulling:{}\nentityCulling:{}\nentityCullingPrecheck:{}\nparticleCulling:{}\nleafCulling:{}\nopaqueIce:{}\ngreedyMeshing:{}\nblockEntityCacheShulkerBoxes:{}\nblockEntityCacheSigns:{}\nblockEntityCacheDecoratedPots:{}\nblockEntityCacheBells:{}\nblockEntityCacheChests:{}\nblockEntityCacheBanners:{}\nblockEntityCacheCopperGolemStatues:{}\nchunkUpdates:{}\nuploadBudgetKiB:{}\ntextureBudgetMiB:{}\npbrBudgetMiB:{}\nsky:{}\nfog:{}\nweather:{}\nanimatedTextures:{}\nditherCutoutMips:{}\nsimpleDistantChunks:{}\nsimpleDistantDecorations:{}\nsimpleDistantMobs:{}\npresentMode:{}\nframePacing:{}\nworkers:{}\noverlay:{}\nresolutionScale:{}\ndynamicResolution:{}\ntargetFps:{}\nfxaa:{}\ntaa:{}\nupscaling:{}\nupscalingSharpness:{}\nscreenshotQuality:{}\nframeGeneration:{}\nhdr:{}\nhdrPaperWhite:{}\nhdrPeak:{}\nhdrBlackLevel:{}\nhdrUiNits:{}\nhdrColorBoost:{}\nhdrLook:{}\nbatteryMode:{}\nshadowCache:{}\nrayTracing:{}\ngraphicsApi:{}\npickedShaderPack:{}\nbatchTranslucent:{}\ngpuCulling:{}\nparallelTick:{}\n",
            self.preset.name(),
            self.lod_distance,
            self.far_detail.name(),
            bool_text(self.cave_culling),
            self.entity_culling.name(),
            self.entity_culling_precheck,
            self.particle_culling.name(),
            self.leaf_culling.name(),
            bool_text(self.opaque_ice),
            bool_text(self.greedy_meshing),
            bool_text(self.cache_shulker_boxes),
            bool_text(self.cache_signs),
            bool_text(self.cache_decorated_pots),
            bool_text(self.cache_bells),
            bool_text(self.cache_chests),
            bool_text(self.cache_banners),
            bool_text(self.cache_copper_golem_statues),
            self.chunk_updates,
            self.upload_budget_kib,
            self.texture_budget_mib,
            self.pbr_budget_mib,
            bool_text(self.sky),
            bool_text(self.fog),
            bool_text(self.weather),
            bool_text(self.animated_textures),
            bool_text(self.dither_cutout_mips),
            self.simple_distant_chunks,
            self.simple_distant_decorations,
            self.simple_distant_mobs,
            self.present_mode.name(),
            match self.pacing {
                Pacing::Efficient => "efficient",
                Pacing::Precise => "precise",
            },
            self.workers,
            match self.overlay {
                Overlay::Off => "off",
                Overlay::Fps => "fps",
                Overlay::Graph => "graph",
            },
            self.resolution_scale,
            bool_text(self.dynamic_resolution),
            self.target_fps,
            bool_text(self.fxaa),
            bool_text(self.taa),
            self.upscaling.name(),
            self.upscaling_sharpness,
            self.screenshot_quality,
            self.frame_generation.name(),
            self.hdr.key(),
            self.hdr_paper_white,
            self.hdr_peak,
            self.hdr_black_level,
            self.hdr_ui_nits,
            self.hdr_color_boost,
            self.hdr_look.name(),
            bool_text(self.battery),
            bool_text(self.shadow_cache),
            self.ray_tracing.name(),
            self.api.name(),
            self.shader_pack,
            bool_text(self.translucent_batching),
            self.gpu_culling.key(),
            self.parallel_tick.name(),
        );
        if let Some(driver) = &self.hdr_failed_start {
            text += &format!("hdrFailedStart:{driver}\n");
        }
        if let Some(driver) = &self.safe_start {
            text += &format!("safeStart:{driver}\n");
        }
        for driver in &self.lost_drivers {
            text += &format!("lostDriver:{driver}\n");
        }
        if let Some(api) = self.watchdog_api {
            text += &format!("watchdogApi:{}\n", api.name());
        }
        if let Some(driver) = &self.watchdog_driver {
            text += &format!("watchdogDriver:{driver}\n");
        }
        if self.lod_disk_cache_mib == LOD_DISK_CACHE_UNLIMITED_MIB {
            text += "lodDiskCacheMiB:unlimited\n";
        } else {
            text += &format!("lodDiskCacheMiB:{}\n", self.lod_disk_cache_mib);
        }
        text += &format!("msaa4x:{}\n", bool_text(self.msaa4x));
        text += &format!("terrainPipeline:{}\n", self.terrain_pipeline.name());
        text
    }
    pub fn save(&self, dir: &Path) {
        let _ = self.try_save(dir);
    }
    pub fn try_save(&self, dir: &Path) -> std::io::Result<()> {
        crate::lod::bake::set_client_limit(lod_disk_cache_limit_bytes(self.lod_disk_cache_mib));
        horizon_core::settings_file::write(&dir.join(FILE), &self.serialize())
    }
    /// Paper white, in nits: the player's, or on Auto the desktop's SDR white as the
    /// system `reported` it for the renderer's display, else 203 (BT.2408's reference white).
    pub fn paper_white_nits(&self, reported: Option<Reported>) -> u32 {
        match self.hdr_paper_white {
            0 => reported.map_or(203, |r| r.paper_white),
            n => n,
        }
    }
    /// The HUD and menus' brightness, in nits: the player's, or on Auto paper white's.
    pub fn ui_nits(&self, reported: Option<Reported>) -> u32 {
        match self.hdr_ui_nits {
            0 => self.paper_white_nits(reported),
            n => n,
        }
    }
    /// The peak the world's highlights reach, in nits: the player's, or on Auto
    /// what the system `reported`, else 1000.
    pub fn peak_nits(&self, reported: Option<Reported>) -> u32 {
        match self.hdr_peak {
            0 => reported.map_or(1000, |r| r.peak),
            n => n,
        }
    }
    /// How HDR is set up for the display the system `reported`.
    pub fn hdr_setup(&self, reported: Option<Reported>) -> HdrSetup {
        match reported {
            None => HdrSetup::Unknown,
            Some(_) if self.hdr_peak != 0 || self.hdr_paper_white != 0 => HdrSetup::Changed,
            Some(r) if r.peak_guessed => HdrSetup::Guessed,
            Some(_) => HdrSetup::Automatic,
        }
    }
    /// The black level, in nits. Not the system's: files from before saved 0 for that
    /// (Auto), and a reported black would lift every display's shadows by default.
    pub fn black_level_nits(&self) -> f32 {
        self.hdr_black_level as f32 / 100.0
    }
    /// Worker threads for chunk generation and meshing: the player's own count, or
    /// the automatic one, which Battery Mode halves (`horizon_threads::sizing`). The
    /// pools take their size when they start.
    pub fn worker_threads(&self) -> usize {
        if self.workers > 0 {
            return self.workers as usize;
        }
        // Vanilla's count (Util.maxAllowedExecutorThreads: every core but
        // one). The pool never takes every core: a pool that fills them all
        // starves the render and server threads, and the frame rate collapses
        // while the workers saturate the CPU and its memory bandwidth. One
        // core left is enough with the workers behind those two threads
        // (horizon_threads: niced on Linux; on macOS and Windows the server
        // and render threads are raised above four cores, where vanilla
        // raises its server thread). Leaving two idled a core of a 4-thread
        // laptop while a world loaded: a teleport there took ~15% longer. On Apple
        // silicon only the performance cores count (horizon_threads::default_workers).
        horizon_threads::sizing::for_pool_with(self.battery, horizon_threads::sizing::Pool::Jobs)
    }
    /// The frame cap battery mode adds: 60 in a world, 30 in menus without a
    /// world or while another window has focus.
    pub fn battery_limit(&self, limit: i32, in_world: bool, focused: bool) -> i32 {
        if !self.battery {
            limit
        } else if in_world && focused {
            limit.min(60)
        } else {
            limit.min(30)
        }
    }
}

#[path = "graphics_preset.rs"]
mod preset;
pub use preset::{HardwareTier, apply_first_launch_tier, apply_preset, detect_hardware_tier};

#[cfg(test)]
mod tests {
    use super::*;

    /// UI Brightness is saved in nits, 0 for Auto. An older file's share of Paper White reads
    /// as Auto at 100% or with Paper White on Auto, else as that share of it to the nearest step.
    #[test]
    fn ui_brightness_round_trips_in_nits_and_reads_older_shares() {
        for (file, nits) in [
            ("", 0),
            ("hdrUiNits:0\n", 0),
            ("hdrUiNits:160\n", 160),
            ("hdrUiNits:5\n", 10),
            ("hdrUiNits:9000\n", 480),
            ("hdrUiNits:x\n", 0),
            // Older files: 100% is Auto,
            ("hdrPaperWhite:200\nhdrUiBrightness:100\n", 0),
            // any share of Paper White's Auto too,
            ("hdrUiBrightness:60\n", 0),
            ("hdrPaperWhite:0\nhdrUiBrightness:25\n", 0),
            // and another share of a Paper White set by hand is its nits.
            ("hdrPaperWhite:200\nhdrUiBrightness:60\n", 120),
            ("hdrUiBrightness:50\nhdrPaperWhite:203\n", 100),
            ("hdrPaperWhite:250\nhdrUiBrightness:75\n", 190),
            ("hdrPaperWhite:10\nhdrUiBrightness:25\n", 10),
            ("hdrPaperWhite:480\nhdrUiBrightness:10\n", 120),
            // The new key wins over the old one.
            (
                "hdrPaperWhite:200\nhdrUiBrightness:60\nhdrUiNits:300\n",
                300,
            ),
            ("hdrUiNits:0\nhdrPaperWhite:200\nhdrUiBrightness:60\n", 0),
        ] {
            let g = Graphics::parse(file);
            assert_eq!(g.hdr_ui_nits, nits, "{file}");
            let saved = g.serialize();
            assert!(!saved.contains("hdrUiBrightness"), "{file}");
            assert!(saved.contains(&format!("\nhdrUiNits:{nits}\n")), "{file}");
            assert_eq!(Graphics::parse(&saved), g, "{file}");
        }
        let mut g = Graphics::default();
        assert_eq!(g.ui_nits(None), 203);
        let reported = Some(Reported {
            paper_white: 300,
            peak: 1000,
            peak_guessed: false,
        });
        assert_eq!(g.ui_nits(reported), 300);
        g.hdr_paper_white = 120;
        assert_eq!(g.ui_nits(reported), 120);
        g.hdr_ui_nits = 400;
        assert_eq!((g.ui_nits(None), g.ui_nits(reported)), (400, 400));
    }

    /// Color Boost is saved as its percentage, 0 when the file has none, kept within 0..=100.
    #[test]
    fn color_boost_round_trips_through_the_file() {
        for (file, boost) in [
            ("", 0),
            ("hdrColorBoost:35\n", 35),
            ("hdrColorBoost:100\n", 100),
            ("hdrColorBoost:250\n", 100),
            ("hdrColorBoost:x\n", 0),
        ] {
            let g = Graphics::parse(file);
            assert_eq!(g.hdr_color_boost, boost, "{file}");
            let saved = g.serialize();
            assert!(
                saved.contains(&format!("\nhdrColorBoost:{boost}\n")),
                "{file}"
            );
            assert_eq!(Graphics::parse(&saved), g, "{file}");
        }
    }

    /// HDR Lighting's On and Off became the looks Horizon and Vanilla: an older file keeps its
    /// choice, and only the new key is written.
    #[test]
    fn hdr_look_reads_an_older_files_hdr_lighting() {
        use HdrLook::{Horizon, Vanilla};
        for (file, look) in [
            ("", Horizon),
            ("hdrLighting:true\n", Horizon),
            ("hdrLighting:false\n", Vanilla),
            ("hdrLook:vanilla\n", Vanilla),
            ("hdrLook:horizon\n", Horizon),
            // The new key wins wherever the old one stands; a look this build doesn't know
            // doesn't.
            ("hdrLook:horizon\nhdrLighting:false\n", Horizon),
            ("hdrLighting:true\nhdrLook:vanilla\n", Vanilla),
            ("hdrLighting:false\nhdrLook:filmic\n", Vanilla),
            ("hdrLook:filmic\n", Horizon),
            // A value that is neither keeps the one before it, as every switch does.
            ("hdrLighting:false\nhdrLighting:unknown\n", Vanilla),
        ] {
            let g = Graphics::parse(file);
            assert_eq!(g.hdr_look, look, "{file}");
            let saved = g.serialize();
            assert!(
                saved.contains(&format!("hdrLook:{}\n", look.name())),
                "{file}"
            );
            assert!(!saved.contains("hdrLighting"), "{file}");
        }
    }

    #[test]
    fn hdr_setup_offers_calibration_where_the_peaks_source_is_unknown() {
        let wayland = Reported {
            paper_white: 203,
            peak: 1015,
            peak_guessed: false,
        };
        let windows = Reported {
            paper_white: 400,
            peak: 1000,
            peak_guessed: true,
        };
        let mut g = Graphics::default();
        assert_eq!(g.hdr_setup(None), HdrSetup::Unknown);
        assert_eq!(g.hdr_setup(Some(wayland)), HdrSetup::Automatic);
        assert_eq!(g.hdr_setup(Some(windows)), HdrSetup::Guessed);
        // Auto still takes the reported peak, over the 1000-nit default.
        assert_eq!(g.peak_nits(Some(windows)), 1000);
        assert_eq!(g.paper_white_nits(Some(windows)), 400);
        for (peak, paper_white) in [(800, 0), (0, 240)] {
            (g.hdr_peak, g.hdr_paper_white) = (peak, paper_white);
            assert_eq!(g.hdr_setup(Some(windows)), HdrSetup::Changed);
            assert_eq!(g.hdr_setup(Some(wayland)), HdrSetup::Changed);
            assert_eq!(g.hdr_setup(None), HdrSetup::Unknown);
        }
    }

    #[test]
    fn hdr_modes_keep_boolean_files_and_round_trip_auto() {
        assert_eq!(Graphics::parse("").hdr, HdrMode::Off);
        for (value, expected) in [
            ("true", HdrMode::On),
            ("false", HdrMode::Off),
            ("on", HdrMode::On),
            ("off", HdrMode::Off),
            ("auto", HdrMode::Auto),
            ("unknown", HdrMode::Off),
        ] {
            let g = Graphics::parse(&format!("hdr:{value}\n"));
            assert_eq!(g.hdr, expected, "{value}");
            assert_eq!(Graphics::parse(&g.serialize()).hdr, expected);
            let saved = g.serialize();
            let value = saved.lines().find_map(|l| l.strip_prefix("hdr:")).unwrap();
            // The old boolean parser keeps its Off default for an unknown value.
            assert_eq!(value == "true", expected == HdrMode::On);
        }
        assert_eq!(Graphics::parse("hdr:true\nhdr:unknown\n").hdr, HdrMode::On);
    }

    #[test]
    fn the_api_choice_matches_the_system() {
        let choices = GraphicsApi::choices();
        if cfg!(windows) {
            assert_eq!(choices, GraphicsApi::ALL);
        } else if cfg!(target_vendor = "apple") {
            assert_eq!(choices, [GraphicsApi::Auto]);
        } else {
            assert_eq!(
                choices,
                [GraphicsApi::Auto, GraphicsApi::Vulkan, GraphicsApi::OpenGl]
            );
        }
    }

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "horizon-{name}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A start that finds the marker (HDR output took the last one down) keeps the mode the
    /// player chose and saves the driver the marker names; HDR Off saves nothing.
    #[test]
    fn a_marker_keeps_the_mode_and_holds_the_driver_it_names() {
        let driver = "Vulkan 10de:2684 NVIDIA GeForce RTX 4090; NVIDIA; 581.57";
        for mode in HdrMode::ALL {
            let dir = scratch(&format!("hdr-marker-{mode:?}"));
            let saved = Graphics {
                hdr: mode,
                ..Graphics::default()
            };
            saved.save(&dir);
            fs::write(dir.join(HDR_MARKER), hdr_marker_text(driver)).unwrap();
            let g = Graphics::load(&dir);
            let failed = (mode != HdrMode::Off).then(|| driver.to_owned());
            assert_eq!((g.hdr, &g.hdr_failed_start), (mode, &failed), "{mode:?}");
            assert!(!dir.join(HDR_MARKER).exists(), "{mode:?}");
            // Saved for good: the next start, without a marker, reads the same.
            let again = Graphics::load(&dir);
            assert_eq!((again.hdr, again.hdr_failed_start), (mode, failed));
            let _ = fs::remove_dir_all(&dir);
        }
    }

    /// Today's marker names no driver: it holds whichever driver the window starts on first,
    /// and is that driver's from then on.
    #[test]
    fn a_marker_without_a_driver_holds_the_first_one_seen() {
        let dir = scratch("hdr-marker-legacy");
        Graphics {
            hdr: HdrMode::Auto,
            ..Graphics::default()
        }
        .save(&dir);
        fs::write(dir.join(HDR_MARKER), "HDR output was being switched on\n").unwrap();
        let mut g = Graphics::load(&dir);
        assert_eq!(
            (g.hdr, g.hdr_failed_start.as_deref()),
            (HdrMode::Auto, Some(""))
        );
        let (first, second) = (
            "Vulkan 10de:2684 GPU; NVIDIA; 1",
            "Dx12 1002:744c GPU; AMD; 2",
        );
        assert!(g.hdr_held(first) && g.hdr_held(second));
        assert!(g.settle_failed_start(first));
        assert!(g.hdr_held(first) && !g.hdr_held(second));
        assert!(!g.settle_failed_start(first));
        let _ = fs::remove_dir_all(&dir);
    }

    /// The window starting on another driver (an update, another GPU) drops the hold, so HDR
    /// output is tried again; on the same driver it stays.
    #[test]
    fn another_driver_drops_the_hold() {
        let held = "Vulkan 10de:2684 GPU; NVIDIA; 581.57";
        let mut g = Graphics {
            hdr: HdrMode::On,
            hdr_failed_start: Some(held.into()),
            ..Graphics::default()
        };
        assert!(!g.settle_failed_start(held));
        assert!(g.hdr_held(held));
        assert!(g.settle_failed_start("Vulkan 10de:2684 GPU; NVIDIA; 582.02"));
        assert_eq!((g.hdr, g.hdr_failed_start), (HdrMode::On, None));
        assert!(!Graphics::default().hdr_held(held));
    }

    #[test]
    fn round_trips() {
        let g = Graphics {
            preset: Preset::Balanced,
            lod_distance: 256,
            far_detail: FarDetail::Reduced,
            lod_disk_cache_mib: 2048,
            cave_culling: false,
            gpu_culling: GpuCullingMode::On,
            entity_culling: EntityCullingMode::Synchronous,
            entity_culling_precheck: 128,
            particle_culling: ParticleCullingMode::Asynchronous,
            leaf_culling: LeafCullingMode::SolidAggressive,
            opaque_ice: true,
            greedy_meshing: true,
            cache_shulker_boxes: true,
            cache_signs: true,
            cache_decorated_pots: true,
            cache_bells: true,
            cache_chests: true,
            cache_banners: true,
            cache_copper_golem_statues: true,
            chunk_updates: 12,
            upload_budget_kib: 4096,
            texture_budget_mib: 1536,
            pbr_budget_mib: 384,
            sky: false,
            fog: false,
            weather: false,
            animated_textures: false,
            dither_cutout_mips: true,
            simple_distant_chunks: 48,
            simple_distant_decorations: 16,
            simple_distant_mobs: 32,
            present_mode: PresentMode::Mailbox,
            pacing: Pacing::Precise,
            workers: 6,
            parallel_tick: ParallelTickMode::Auto,
            overlay: Overlay::Graph,
            resolution_scale: 75,
            dynamic_resolution: false,
            target_fps: 60,
            fxaa: true,
            taa: true,
            msaa4x: false,
            upscaling: Upscaling::Balanced,
            upscaling_sharpness: 40,
            screenshot_quality: 4,
            frame_generation: FrameGeneration::Fsr31,
            hdr: HdrMode::On,
            hdr_paper_white: 240,
            hdr_peak: 1400,
            hdr_black_level: 12,
            hdr_ui_nits: 160,
            hdr_color_boost: 35,
            hdr_look: HdrLook::Vanilla,
            hdr_failed_start: Some(
                "Vulkan 10de:2684 NVIDIA GeForce RTX 4090; NVIDIA; 581.57".into(),
            ),
            safe_start: Some("Dx12 10de:25a9 NVIDIA GeForce RTX 2050; ; 32.0.16.2124".into()),
            battery: true,
            shadow_cache: true,
            ray_tracing: RayTracingMode::On,
            api: GraphicsApi::Dx12,
            terrain_pipeline: TerrainPipelineMode::Flat,
            watchdog_api: Some(GraphicsApi::OpenGl),
            lost_drivers: vec!["Vulkan 10de:25a9 NVIDIA GPU".into(), "Gl gpu".into()],
            watchdog_driver: Some("Dx12 10de:25a9 NVIDIA GeForce RTX 2050; ; 32.0.16.2124".into()),
            translucent_batching: false,
            shader_pack: "Golden Hour".into(),
        };
        assert_eq!(Graphics::parse(&g.serialize()), g);
        // 4x MSAA replaces FXAA, TAA and its upscaling, in a file that names them too.
        let msaa = Graphics::parse(&Graphics { msaa4x: true, ..g }.serialize());
        assert_eq!(
            (msaa.msaa4x, msaa.fxaa, msaa.taa, msaa.upscaling),
            (true, false, false, Upscaling::Native)
        );
        // A legacy marker's hold, which names no driver, round-trips too; none writes no line.
        for failed in [Some(String::new()), None] {
            let graphics = Graphics {
                hdr_failed_start: failed,
                ..Graphics::default()
            };
            assert_eq!(Graphics::parse(&graphics.serialize()), graphics);
        }
        assert!(!Graphics::default().serialize().contains("hdrFailedStart"));
        for mode in EntityCullingMode::ALL {
            let graphics = Graphics {
                entity_culling: mode,
                ..Graphics::default()
            };
            assert_eq!(Graphics::parse(&graphics.serialize()), graphics);
        }
        for mode in ParticleCullingMode::ALL {
            let graphics = Graphics {
                particle_culling: mode,
                ..Graphics::default()
            };
            assert_eq!(
                Graphics::parse(&graphics.serialize()).particle_culling,
                mode
            );
        }
        for mode in TerrainPipelineMode::ALL {
            let graphics = Graphics {
                terrain_pipeline: mode,
                ..Graphics::default()
            };
            assert_eq!(
                Graphics::parse(&graphics.serialize()).terrain_pipeline,
                mode
            );
        }
        assert_eq!(
            TerrainPipelineMode::parse("invalid"),
            TerrainPipelineMode::Auto
        );
        assert_eq!(MeshPipelineAutoPick::Unknown.auto_label(), "Auto");
        assert_eq!(MeshPipelineAutoPick::Mdi.auto_label(), "Auto (MDI)");
        assert_eq!(MeshPipelineAutoPick::Flat.auto_label(), "Auto (Flat)");
        assert_eq!(MeshPipelineAutoPick::Mesh.auto_label(), "Auto (Mesh)");
        assert_eq!(
            Graphics::parse("entityCulling:true\n").entity_culling,
            EntityCullingMode::Synchronous
        );
        assert_eq!(
            Graphics::parse("entityCulling:false\n").entity_culling,
            EntityCullingMode::Off
        );
        assert_eq!(Graphics::parse(""), Graphics::default());
        // Translucent Batching is on, in files from before it too; only false turns it off,
        // and only under its key: the old one held the false every save wrote while it was
        // off by default, not a choice.
        assert!(Graphics::default().translucent_batching);
        assert!(!Graphics::parse("batchTranslucent:false\n").translucent_batching);
        // Smooth Gradients went with its 16-bit frame: a file that still has its key reads as
        // one without it, and no save writes the key.
        assert_eq!(
            Graphics::parse("hdrSmoothGradients:false\n"),
            Graphics::default()
        );
        assert!(
            !Graphics::default()
                .serialize()
                .contains("hdrSmoothGradients")
        );
        assert!(Graphics::parse("translucentBatching:false\n").translucent_batching);
        // GPU Culling is opt-in: only the file or its switch turns it on.
        assert_eq!(Graphics::default().gpu_culling, GpuCullingMode::Off);
        assert_eq!(
            Graphics::parse("gpuCulling:true\n").gpu_culling,
            GpuCullingMode::On
        );
        // Auto is a third value of the same key. A file from before it reads as before, and an
        // older Horizon reading `auto` finds a value it doesn't know and keeps Off.
        assert_eq!(
            Graphics::parse("gpuCulling:auto\n").gpu_culling,
            GpuCullingMode::Auto
        );
        assert_eq!(
            Graphics::parse("gpuCulling:false\n").gpu_culling,
            GpuCullingMode::Off
        );
        assert_eq!(
            Graphics::parse("gpuCulling:maybe\n").gpu_culling,
            GpuCullingMode::Off
        );
        for mode in GpuCullingMode::ALL {
            let g = Graphics {
                gpu_culling: mode,
                ..Graphics::default()
            };
            assert_eq!(Graphics::parse(&g.serialize()).gpu_culling, mode);
        }
        // 0 is Auto; anything else is a peak, up to PQ's 10 000 nits. Older files' values
        // (up to 2000) read as they were saved.
        for (file, peak) in [
            ("hdrPeak:0\n", 0),
            ("hdrPeak:50\n", 200),
            ("hdrPeak:1234\n", 1234),
            ("hdrPeak:2000\n", 2000),
            ("hdrPeak:3000\n", 3000),
            ("hdrPeak:10000\n", 10_000),
            ("hdrPeak:25000\n", 10_000),
        ] {
            let g = Graphics::parse(file);
            assert_eq!(g.hdr_peak, peak, "{file}");
            assert_eq!(Graphics::parse(&g.serialize()).hdr_peak, peak, "{file}");
        }
        assert_eq!(Graphics::parse("hdrPeak:3000\n").peak_nits(None), 3000);
        // The black level is what's saved, in hundredths of a nit: 0 (Auto in older files)
        // lifts nothing, and the most is a nit.
        for (file, hundredths, nits) in [
            ("", 0, 0.0),
            ("hdrBlackLevel:0\n", 0, 0.0),
            ("hdrBlackLevel:5\n", 5, 0.05),
            ("hdrBlackLevel:100\n", 100, 1.0),
            ("hdrBlackLevel:250\n", 100, 1.0),
        ] {
            let g = Graphics::parse(file);
            assert_eq!(g.hdr_black_level, hundredths, "{file}");
            assert_eq!(g.black_level_nits(), nits, "{file}");
            assert_eq!(Graphics::parse(&g.serialize()), g, "{file}");
        }
        assert_eq!(Graphics::parse("hdrPaperWhite:0\n").hdr_paper_white, 0);
        assert_eq!(Graphics::parse("hdrPaperWhite:5\n").hdr_paper_white, 10);
        // Only the button's choices.
        assert_eq!(
            Graphics::parse("screenshotQuality:8\n").screenshot_quality,
            8
        );
        assert_eq!(
            Graphics::parse("screenshotQuality:3\n").screenshot_quality,
            1
        );
        assert_eq!(
            Graphics::parse("screenshotQuality:16\n").screenshot_quality,
            1
        );
        // The old menus' Simple / Advanced choice is ignored, and so is the
        // shader pack older versions saved.
        assert_eq!(Graphics::parse("level:advanced\n"), Graphics::default());
        assert_eq!(
            Graphics::parse("shaderPack:Pack.zip\n"),
            Graphics::default()
        );
        // The HDR page's old shortcut key loads as nothing, and the next save drops it.
        let old = Graphics::parse("hdr:true\nhdrKey:key.keyboard.h\nhdrPeak:1000\n");
        assert_eq!((old.hdr, old.hdr_peak), (HdrMode::On, 1000));
        assert!(!old.serialize().contains("hdrKey"));
        assert_eq!(
            Graphics::parse(
                "workers:abc\nsky:maybe\ncullLeaves:true\nentityCulling:maybe\nleafCulling:maybe\n"
            ),
            Graphics::default()
        );
    }

    fn cache_choices(g: &Graphics) -> [bool; 7] {
        [
            g.cache_shulker_boxes,
            g.cache_signs,
            g.cache_decorated_pots,
            g.cache_bells,
            g.cache_chests,
            g.cache_banners,
            g.cache_copper_golem_statues,
        ]
    }

    #[test]
    fn block_entity_cache_migration_preserves_explicit_choices() {
        let legacy = Graphics::parse(concat!(
            "blockEntityCacheShulkerBoxes:false\n",
            "blockEntityCacheSigns:true\n",
            "blockEntityCacheDecoratedPots:false\n",
            "blockEntityCacheBells:false\n",
            "blockEntityCacheChests:false\n",
            "blockEntityCacheBanners:false\n",
            "blockEntityCacheCopperGolemStatues:false\n",
        ));
        assert_eq!(cache_choices(&legacy), [true; 7]);
        let saved = legacy.serialize();
        assert!(saved.starts_with("settingsVersion:1\n"));
        assert_eq!(Graphics::parse(&saved), legacy);

        let one_off = Graphics::parse("blockEntityCacheChests:false\n");
        assert_eq!(
            cache_choices(&one_off),
            [true, true, true, true, false, true, true]
        );

        let mixed = Graphics::parse(concat!(
            "blockEntityCacheShulkerBoxes:false\n",
            "blockEntityCacheSigns:true\n",
            "blockEntityCacheDecoratedPots:true\n",
            "blockEntityCacheBells:false\n",
            "blockEntityCacheChests:true\n",
            "blockEntityCacheBanners:false\n",
            "blockEntityCacheCopperGolemStatues:true\n",
        ));
        let expected = [false, true, true, false, true, false, true];
        assert_eq!(cache_choices(&mixed), expected);
        let versioned = mixed.serialize();
        assert_eq!(cache_choices(&Graphics::parse(&versioned)), expected);
        // The previous build drops the marker when it saves a versioned profile.
        let downgraded = versioned.replace("settingsVersion:1\n", "");
        assert_eq!(cache_choices(&Graphics::parse(&downgraded)), expected);

        let all_off = Graphics::parse(concat!(
            "blockEntityCacheShulkerBoxes:false\n",
            "blockEntityCacheSigns:false\n",
            "blockEntityCacheDecoratedPots:false\n",
            "blockEntityCacheBells:false\n",
            "blockEntityCacheChests:false\n",
            "blockEntityCacheBanners:false\n",
            "blockEntityCacheCopperGolemStatues:false\n",
        ));
        assert_eq!(cache_choices(&all_off), [false; 7]);
    }

    #[test]
    fn block_entity_cache_migration_round_trips_through_the_file() {
        let dir = scratch("block-entity-cache-migration");
        fs::write(
            dir.join(FILE),
            concat!(
                "blockEntityCacheShulkerBoxes:false\n",
                "blockEntityCacheSigns:true\n",
                "blockEntityCacheDecoratedPots:false\n",
                "blockEntityCacheBells:false\n",
                "blockEntityCacheChests:false\n",
                "blockEntityCacheBanners:false\n",
                "blockEntityCacheCopperGolemStatues:false\n",
            ),
        )
        .unwrap();
        let loaded = Graphics::load(&dir);
        assert_eq!(cache_choices(&loaded), [true; 7]);
        loaded.try_save(&dir).unwrap();
        let saved = fs::read_to_string(dir.join(FILE)).unwrap();
        assert!(saved.starts_with("settingsVersion:1\n"));
        assert_eq!(cache_choices(&Graphics::load(&dir)), [true; 7]);

        let mut mixed = Graphics::load(&dir);
        mixed.cache_shulker_boxes = false;
        mixed.cache_signs = true;
        mixed.cache_decorated_pots = true;
        mixed.cache_bells = false;
        mixed.cache_chests = true;
        mixed.cache_banners = false;
        mixed.cache_copper_golem_statues = true;
        mixed.try_save(&dir).unwrap();
        let expected = [false, true, true, false, true, false, true];
        assert_eq!(cache_choices(&Graphics::load(&dir)), expected);
        let saved = fs::read_to_string(dir.join(FILE)).unwrap();
        assert!(saved.contains("settingsVersion:1\n"));
        // Simulate the previous build saving the profile without its new marker.
        fs::write(dir.join(FILE), saved.replace("settingsVersion:1\n", "")).unwrap();
        assert_eq!(cache_choices(&Graphics::load(&dir)), expected);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_pbr_budget_round_trips_and_clamps_like_the_texture_budget() {
        let g = Graphics::parse("textureBudgetMiB:256\npbrBudgetMiB:8\n");
        assert_eq!(g.texture_budget_mib, 256);
        assert_eq!(g.pbr_budget_mib, 8);
        assert_eq!(Graphics::parse(&g.serialize()), g);
        // 0 leaves the maps to Horizon, off the scale it clamps.
        assert_eq!(Graphics::parse("pbrBudgetMiB:0\n").pbr_budget_mib, 0);
        assert_eq!(
            Graphics::parse("pbrBudgetMiB:16385\n").pbr_budget_mib,
            16384
        );
    }

    #[test]
    fn peak_scale_steps_by_50_to_2000_then_by_500_to_10000() {
        let scale: Vec<u32> = (0..=PEAK_STEPS).map(peak_nits_at).collect();
        let fine: Vec<u32> = (200..=2000).step_by(50).collect();
        let coarse: Vec<u32> = (2500..=10_000).step_by(500).collect();
        assert_eq!(scale, [fine, coarse].concat());
        for (step, &nits) in scale.iter().enumerate() {
            assert_eq!(peak_step_of(nits as f32), step as f32);
        }
        // Off the scale, between its neighbours; beyond it, at its ends.
        assert_eq!(peak_step_of(1225.0), 20.5);
        assert_eq!(peak_step_of(3250.0), 38.5);
        assert_eq!(peak_step_of(100.0), 0.0);
        assert_eq!(peak_step_of(20_000.0), PEAK_STEPS as f32);
    }

    #[test]
    fn leaf_culling_round_trips_its_stable_names() {
        assert_eq!(Graphics::default().leaf_culling, LeafCullingMode::Off);
        for mode in LeafCullingMode::ALL {
            let g = Graphics {
                leaf_culling: mode,
                ..Graphics::default()
            };
            assert_eq!(Graphics::parse(&g.serialize()), g, "{mode:?}");
            assert_eq!(
                Graphics::parse(&format!("leafCulling:{}\n", mode.name())).leaf_culling,
                mode
            );
        }
        for text in [
            "leafCulling:other\n",
            "leafCulling:\n",
            "leafCulling:SOLID\n",
        ] {
            assert_eq!(
                Graphics::parse(text).leaf_culling,
                LeafCullingMode::Off,
                "{text:?}"
            );
        }
    }

    #[test]
    fn presets_keep_the_leaf_culling_choice() {
        for mode in LeafCullingMode::ALL {
            for preset in Preset::ALL {
                let mut s = crate::settings::Settings::default();
                s.horizon.leaf_culling = mode;
                apply_preset(preset, &mut s);
                assert_eq!(s.horizon.leaf_culling, mode, "{preset:?}");
                assert_eq!(Graphics::parse(&s.horizon.serialize()), s.horizon);
            }
        }
    }

    #[test]
    fn custom_packs_turn_leaf_culling_off_only_when_leaves_are_overridden() {
        let g = Graphics {
            leaf_culling: LeafCullingMode::Hollow,
            ..Graphics::default()
        };
        assert!(g.vanilla_models(&["vanilla".into()]));
        assert!(!g.vanilla_models(&["vanilla".into(), "My Pack".into()]));
        assert_eq!(g.leaf_culling_effective(false), LeafCullingMode::Hollow);
        assert_eq!(g.leaf_culling_effective(true), LeafCullingMode::Off);
    }

    #[test]
    fn server_pack_apply_disables_leaf_culling_and_removal_restores_it() {
        let g = Graphics {
            leaf_culling: LeafCullingMode::Solid,
            ..Graphics::default()
        };
        let selected = ["vanilla"];
        let applied_server_pack = ["server/0123456789abcdef/model-pack.zip"];

        assert_eq!(
            g.leaf_culling_effective(true),
            LeafCullingMode::Off,
            "an applied server pack overriding leaves disables leaf culling"
        );
        assert!(!g.vanilla_models_with_server_packs(selected, applied_server_pack));

        assert_eq!(
            g.leaf_culling_effective(false),
            LeafCullingMode::Solid,
            "removing the server pack restores the selected local mode"
        );
        assert!(g.vanilla_models_with_server_packs(selected, []));
    }

    #[test]
    fn lod_distance_is_opt_in_and_bounded() {
        assert_eq!(Graphics::default().lod_distance, 0);
        for distance in [0, 64, 128, 256, 512, 1024, 65_536, crate::lod::MAX_CHUNKS] {
            let g = Graphics::parse(&format!("lodDistance:{distance}\n"));
            assert_eq!(g.lod_distance, distance);
            assert_eq!(Graphics::parse(&g.serialize()), g);
        }
        assert_eq!(
            Graphics::parse("lodDistance:99999999\n").lod_distance,
            crate::lod::MAX_CHUNKS
        );
        assert_eq!(Graphics::parse("lodDistance:-1\n").lod_distance, 0);
        assert_eq!(Graphics::parse("lodDistance:invalid\n").lod_distance, 0);
    }

    #[test]
    fn far_detail_is_full_unless_reduced_is_picked() {
        assert_eq!(Graphics::default().far_detail, FarDetail::Full);
        assert_eq!(
            Graphics::parse("farDetail:reduced\n").far_detail,
            FarDetail::Reduced
        );
        for text in ["farDetail:full\n", "farDetail:other\n", ""] {
            assert_eq!(Graphics::parse(text).far_detail, FarDetail::Full);
        }
        // No preset changes it.
        for preset in Preset::ALL {
            let mut s = crate::settings::Settings::default();
            apply_preset(preset, &mut s);
            assert_eq!(s.horizon.far_detail, FarDetail::Full, "{preset:?}");
        }
    }

    #[test]
    fn lod_disk_cache_mib_defaults_snaps_and_round_trips() {
        let default = Graphics::default();
        assert_eq!(default.lod_disk_cache_mib, LOD_DISK_CACHE_DEFAULT_MIB);
        for (raw, expected) in [
            ("0", 0),
            ("512", 512),
            ("2048", 2048),
            ("8192", 8192),
            ("unlimited", LOD_DISK_CACHE_UNLIMITED_MIB),
            ("Unlimited", LOD_DISK_CACHE_UNLIMITED_MIB),
            ("4294967295", LOD_DISK_CACHE_UNLIMITED_MIB),
            ("100", 0),
            ("400", 512),
            ("1000", 512),
            ("1500", 2048),
            ("4096", 2048),
            ("7000", 8192),
            ("9000", 8192),
            ("-1", LOD_DISK_CACHE_DEFAULT_MIB),
            ("invalid", LOD_DISK_CACHE_DEFAULT_MIB),
        ] {
            let g = Graphics::parse(&format!("lodDiskCacheMiB:{raw}\n"));
            assert_eq!(g.lod_disk_cache_mib, expected, "raw={raw}");
            assert_eq!(Graphics::parse(&g.serialize()).lod_disk_cache_mib, expected);
        }
        assert!(
            Graphics::parse("lodDiskCacheMiB:unlimited\n")
                .serialize()
                .contains("lodDiskCacheMiB:unlimited\n")
        );
        assert_eq!(lod_disk_cache_limit_bytes(0), 0);
        assert_eq!(lod_disk_cache_limit_bytes(512), 512 << 20);
        assert_eq!(lod_disk_cache_limit_bytes(2048), 2048 << 20);
        assert_eq!(lod_disk_cache_limit_bytes(8192), 8192 << 20);
        assert_eq!(
            lod_disk_cache_limit_bytes(LOD_DISK_CACHE_UNLIMITED_MIB),
            u64::MAX
        );
    }

    #[test]
    fn every_preset_keeps_the_animated_textures_on() {
        // The Performance preset used to turn them off, which froze the fire,
        // the water, the lava and the portals (#2064).
        assert!(Graphics::default().animated_textures);
        for preset in Preset::ALL {
            let mut s = crate::settings::Settings::default();
            apply_preset(preset, &mut s);
            assert!(
                s.horizon.animated_textures,
                "{preset:?} turned the animated textures off"
            );
        }
    }

    #[test]
    fn automatic_workers_leave_a_core_as_vanilla_does() {
        let g = Graphics::default();
        assert_eq!(g.workers, 0);
        let cores = horizon_threads::worker_count();
        // Vanilla's bound: one core is always left for the render and server threads.
        assert!((1..=cores.saturating_sub(1).max(1)).contains(&g.worker_threads()));
        // The count itself is `horizon_threads::default_workers`, which is one less than
        // the *smaller* of the machine's cores and its performance cores (a Linux hybrid
        // CPU reports fewer of the latter), so it is not always `cores - 1`.
        assert_eq!(g.worker_threads(), horizon_threads::default_workers());
        // A manual count is the player's own choice, kept as asked.
        let manual = Graphics { workers: 3, ..g };
        assert_eq!(manual.worker_threads(), 3);
    }

    #[test]
    fn battery_mode_only_lowers_the_frame_cap() {
        let mut g = Graphics::default();
        assert_eq!(g.battery_limit(260, true, true), 260);
        g.battery = true;
        assert_eq!(g.battery_limit(260, true, true), 60);
        assert_eq!(g.battery_limit(30, true, true), 30);
        assert_eq!(g.battery_limit(260, false, true), 30);
        assert_eq!(g.battery_limit(260, true, false), 30);
        assert_eq!(g.battery_limit(10, true, false), 10);
    }
}
