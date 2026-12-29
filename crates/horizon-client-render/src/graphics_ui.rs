//! Horizon's graphics settings screen: every video setting, vanilla's and
//! Horizon's, on one list of pages (General, Quality, Performance, Shaders,
//! Advanced, HDR), on the settings shell (`settings_shell`), which draws it, with
//! a page list, a search field and a description of the hovered setting with its
//! cost. Which settings it shows, in what pages, with what description and cost,
//! and what they do live here.
use crate::{
    gfx::EffectiveOutput,
    graphics::{
        EntityCullingMode, FarDetail, FrameGeneration, GpuCullingMode, GraphicsApi, HdrLook,
        HdrMode, HdrSetup as Setup, LOD_DISK_CACHE_STEPS, LeafCullingMode, Overlay, Pacing,
        ParallelTickMode, ParticleCullingMode, PresentMode, Preset, RayTracingMode,
        SIMPLE_DECORATION_STEPS, SIMPLE_DISTANT_MOBS_STEPS, SIMPLE_DISTANT_STEPS,
        TerrainPipelineMode, Upscaling, lod_disk_cache_label,
    },
    graphics_style::Cost,
    lang,
    options_ui::{Event, Page as OptionsPage},
    settings::{Opt, Settings},
    settings_shell::{self as shell, Group, Output, Row, Screen, Segments, Sheet, Value},
    text::Text,
};

mod benchmark;
pub use benchmark::{
    BenchmarkAction, BenchmarkChange, BenchmarkLimit, BenchmarkOutcome, BenchmarkPreset,
    BenchmarkPresetView, BenchmarkReason, BenchmarkResult, BenchmarkRow, BenchmarkView,
};

/// The language key of the screen's name.
const TITLE: &str = "Graphics";

/// The language key of the Performance page's warning while the OS's energy saver is on: the
/// system's own switch, which these settings don't set. The page says that and nothing more;
/// whether and how much it costs frames is the system's business, not this screen's.
const OS_ENERGY_SAVER: &str = "horizon.graphics.os_energy_saver";

/// The language key of the page's warning while the OS holds the CPU below full speed for heat:
/// that one does slow the game, and the page says so in the warning colour above its description.
const OS_THERMAL_LIMIT: &str = "horizon.graphics.os_thermal_limit";

/// What the OS reports about this machine right now, as the key of the warning the Performance page
/// shows, or `None` while it reports nothing (`horizon_system::power`). The thermal limit wins when
/// both are on: it is the one that costs frames.
fn os_limit() -> Option<&'static str> {
    let sample = horizon_system::power::sample();
    if !sample.limited() {
        return None;
    }
    Some(if sample.thermal.limited() {
        OS_THERMAL_LIMIT
    } else {
        OS_ENERGY_SAVER
    })
}

/// The screen's pages, in its order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    General,
    Display,
    Quality,
    Performance,
    /// Shader packs, either kind (`shader_pack_list`), and what they cost.
    Shaders,
    Advanced,
    /// HDR output's own settings.
    Hdr,
    Benchmark,
}
impl Page {
    pub const ALL: [Page; 8] = [
        Page::General,
        Page::Display,
        Page::Quality,
        Page::Performance,
        Page::Shaders,
        Page::Advanced,
        Page::Hdr,
        Page::Benchmark,
    ];
    pub fn name(self) -> &'static str {
        match self {
            Page::General => "General",
            Page::Display => "Display",
            Page::Quality => "Quality",
            Page::Performance => "Performance",
            Page::Shaders => "Shaders",
            Page::Advanced => "Advanced",
            Page::Hdr => "HDR",
            Page::Benchmark => benchmark::NAME,
        }
    }
    /// The page list, search headings and narrator all use this same title.
    fn title(self, groups: &[Group<Item>], s: &Settings) -> String {
        if self == Page::Advanced {
            let changed = DEFAULTS.with(|defaults| {
                groups
                    .iter()
                    .flat_map(|group| &group.rows)
                    .filter(|r| r.live && r.id.advanced_changed(s, defaults))
                    .count()
            });
            if changed > 0 {
                return Text::option_name_value(
                    Text::literal(lang::get(self.name())),
                    Text::tr("%s changed", &[&changed]),
                )
                .plain();
            }
        }
        lang::get(self.name())
    }
    /// What the page holds, in the strip while no setting is pointed at.
    pub fn about(self) -> &'static str {
        match self {
            Page::General => "The preset, how far you see, the window and the frame rate.",
            Page::Display => "Frame timing, the resolution and the HUD.",
            Page::Quality => "The sky, lighting, plants, water, textures and effects.",
            Page::Performance => "Power use, distant detail, culling and simpler blocks.",
            Page::Shaders => "Shader packs, Horizon's and shaders/ folder ones, and their options.",
            Page::Advanced => "Chunk loading, terrain culling, renderer and caches.",
            Page::Hdr => "Brighter-than-white output on an HDR display.",
            Page::Benchmark => benchmark::ABOUT,
        }
    }
}

/// Horizon's own settings (`graphics::Graphics`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum H {
    Preset,
    /// Vanilla's Fullscreen and Exclusive Fullscreen as one choice ([`Window`]).
    Window,
    LodDistance,
    FarDetail,
    LodDiskCache,
    CaveCulling,
    GpuCulling,
    EntityCulling,
    EntityCullingPrecheck,
    ParticleCulling,
    LeafCulling,
    OpaqueIce,
    GreedyMeshing,
    CacheShulkerBoxes,
    CacheSigns,
    CacheDecoratedPots,
    CacheBells,
    CacheChests,
    CacheBanners,
    CacheCopperGolemStatues,
    ChunkUpdates,
    UploadBudget,
    Sky,
    Fog,
    Weather,
    AnimatedTextures,
    DitherCutoutMips,
    SimpleDistantChunks,
    SimpleDistantDecorations,
    SimpleDistantMobs,
    PresentMode,
    Pacing,
    Workers,
    ParallelTick,
    Overlay,
    ResolutionScale,
    DynamicResolution,
    TargetFps,
    Antialiasing,
    Upscaling,
    UpscalingSharpness,
    ScreenshotQuality,
    FrameGeneration,
    Hdr,
    HdrBlackLevel,
    /// Starts HDR calibration (`crate::hdr_calibration`).
    HdrCalibrate,
    HdrPeak,
    HdrPaperWhite,
    HdrUiBrightness,
    HdrColorBoost,
    HdrLook,
    BatteryMode,
    ShadowCache,
    /// Hardware ray tracing for packs that declare it (`Graphics::ray_tracing`): Auto, On or Off.
    RayTracing,
    /// Opens the shader pack list (`options_ui::Page::ShaderPacks`).
    ShaderPacks,
    GraphicsApi,
    /// Preferred solid-terrain pipeline (`Graphics::terrain_pipeline`): Auto, MDI or Mesh Shaders.
    TerrainPipeline,
    TranslucentBatching,
}

/// How the game's window fills the screen: vanilla's Fullscreen and Exclusive Fullscreen, whose
/// four combinations are three windows.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Window {
    Windowed,
    Borderless,
    Exclusive,
}
impl Window {
    const ALL: [Self; 3] = [Self::Windowed, Self::Borderless, Self::Exclusive];
    fn of(s: &Settings) -> Self {
        match (s.fullscreen, s.file.bool("exclusiveFullscreen")) {
            (false, _) => Self::Windowed,
            (true, false) => Self::Borderless,
            (true, true) => Self::Exclusive,
        }
    }
    /// Windowed leaves which fullscreen F11 goes to as it was.
    fn set(self, s: &mut Settings) {
        s.fullscreen = self != Self::Windowed;
        if s.fullscreen {
            let exclusive = crate::options_file::V::Bool(self == Self::Exclusive);
            s.file.set("exclusiveFullscreen", exclusive);
        }
    }
    fn label(self) -> &'static str {
        match self {
            Self::Windowed => "Windowed",
            Self::Borderless => "Borderless",
            Self::Exclusive => "Exclusive",
        }
    }
    fn about(self) -> &'static str {
        match self {
            Self::Windowed => "The game runs in a window.",
            Self::Borderless => "Fills the screen, and switching to another app is instant.",
            Self::Exclusive => "Fullscreen takes the display over, at the mode below.",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Item {
    Vanilla(Opt),
    Horizon(H),
    /// A Horizon extra that changes the picture (`extras::Item`, kept in `horizon-extras.txt`).
    Extra(crate::extras::Item),
    Benchmark(BenchmarkRow),
}

#[derive(Clone, Copy)]
pub struct Setting {
    pub item: Item,
    pub cost: Cost,
    pub text: &'static str,
}
fn v(opt: Opt, cost: Cost, text: &'static str) -> Setting {
    Setting {
        item: Item::Vanilla(opt),
        cost,
        text,
    }
}
fn h(opt: H, cost: Cost, text: &'static str) -> Setting {
    Setting {
        item: Item::Horizon(opt),
        cost,
        text,
    }
}
/// An extra's row: its description is its own language key.
fn e(item: crate::extras::Item, cost: Cost) -> Setting {
    Setting {
        item: Item::Extra(item),
        cost,
        text: item.description_key(),
    }
}

/// Every page's settings, in named groups of related rows.
pub fn rows() -> Vec<(Page, Vec<(&'static str, Vec<Setting>)>)> {
    use Cost::*;
    let mut pages = vec![
        (
            Page::General,
            vec![
                (
                    "Preset",
                    vec![h(
                        H::Preset,
                        None,
                        "Sets options on every page together. Changing one makes it Custom.",
                    )],
                ),
                (
                    "Distance",
                    vec![
                        v(
                            Opt::RenderDistance,
                            High,
                            "Full-detail terrain range. LOD Distance can extend local worlds farther.",
                        ),
                        h(
                            H::LodDistance,
                            Medium,
                            "Coarse distant terrain in local worlds.",
                        ),
                        v(
                            Opt::SimulationDistance,
                            Medium,
                            "How far mobs, crops and machines keep working. CPU time.",
                        ),
                        v(
                            Opt::EntityDistance,
                            Medium,
                            "How far away mobs and items are drawn, as a share of normal.",
                        ),
                    ],
                ),
                (
                    "Screen",
                    vec![
                        h(
                            H::Window,
                            None,
                            "A window, or fullscreen: borderless, or taking the display over.",
                        ),
                        v(
                            Opt::ExclusiveMode,
                            None,
                            "The display mode exclusive fullscreen uses. Applies when you leave.",
                        ),
                        v(Opt::GuiScale, None, "Size of menus and the HUD."),
                        v(Opt::Gamma, None, "Brightens dark places."),
                        v(
                            Opt::MaxFps,
                            None,
                            "Caps frames per second; a cap saves power and heat.",
                        ),
                        v(
                            Opt::Vsync,
                            None,
                            "Waits for the display's refresh: no tearing, a little latency.",
                        ),
                    ],
                ),
            ],
        ),
        (
            Page::Display,
            vec![
                (
                    "Frame rate",
                    vec![
                        h(
                            H::PresentMode,
                            None,
                            "How frames reach the screen while VSync is off.",
                        ),
                        h(
                            H::Pacing,
                            None,
                            "Efficient sleeps until the next frame; Precise spins, like vanilla.",
                        ),
                        v(
                            Opt::InactivityFps,
                            None,
                            "Lowers the frame rate when minimised, or idle too.",
                        ),
                        h(
                            H::FrameGeneration,
                            Medium,
                            "Shows a made-up frame between each two real ones: smoother, a little more lag.",
                        ),
                    ],
                ),
                (
                    "Resolution",
                    vec![
                        h(
                            H::ResolutionScale,
                            High,
                            "World pixels per screen pixel. Below 100% is faster on the GPU.",
                        ),
                        h(
                            H::DynamicResolution,
                            Medium,
                            "Raises Resolution Scale toward 100% while the frame rate allows it.",
                        ),
                        h(
                            H::TargetFps,
                            Low,
                            "The frame rate Dynamic Resolution keeps.",
                        ),
                        h(
                            H::Antialiasing,
                            Medium,
                            "FXAA: softer. TAA: may trail. 4x MSAA: terrain and foliage, more GPU memory.",
                        ),
                        h(
                            H::Upscaling,
                            High,
                            "Renders the world smaller and rebuilds it with TAA. Faster, softer.",
                        ),
                        h(
                            H::UpscalingSharpness,
                            Low,
                            "Sharpens the upscaled picture. Higher: crisper edges, more shimmer.",
                        ),
                        h(
                            H::ScreenshotQuality,
                            None,
                            "F2 screenshots at this many times the game's resolution. Higher takes longer.",
                        ),
                    ],
                ),
                (
                    "Interface",
                    vec![
                        v(Opt::MenuBlur, Low, "Blurs the world behind menus."),
                        v(Opt::AttackIndicator, None, "Shows attack cooldown."),
                        v(Opt::Autosave, None, "Shows when the world saves."),
                        h(
                            H::Overlay,
                            None,
                            "Frame rate and frame times over the game, with a graph.",
                        ),
                    ],
                ),
            ],
        ),
        (
            Page::Quality,
            vec![
                (
                    "Sky and weather",
                    vec![
                        h(H::Sky, Low, "Draws the sky, sun, moon and stars."),
                        v(
                            Opt::Clouds,
                            Low,
                            "Cloud layer: off, flat (fast) or 3D (fancy).",
                        ),
                        v(Opt::CloudRange, Low, "How far clouds reach, in chunks."),
                        h(
                            H::Fog,
                            None,
                            "Distance fog. Off shows the edge of the loaded world.",
                        ),
                        h(H::Weather, High, "Draws rain and snow."),
                        v(
                            Opt::WeatherRadius,
                            Medium,
                            "How far rain and snow fall around you.",
                        ),
                    ],
                ),
                (
                    "Lighting",
                    vec![
                        v(
                            Opt::SmoothLighting,
                            Low,
                            "Soft shadows in corners. Costs chunk building time only.",
                        ),
                        e(crate::extras::Item::DynamicLights, Low),
                        e(crate::extras::Item::Fullbright, None),
                        v(
                            Opt::EntityShadows,
                            Low,
                            "Round shadows under mobs and items.",
                        ),
                    ],
                ),
                (
                    "Plants and water",
                    vec![
                        v(
                            Opt::CutoutLeaves,
                            Medium,
                            "Leaves with see-through gaps. Off draws them solid.",
                        ),
                        v(
                            Opt::BetterGrass,
                            Low,
                            "horizon.options.better_grass.tooltip",
                        ),
                        v(
                            Opt::BiomeBlend,
                            Low,
                            "Blends grass and water colours across biomes when building chunks.",
                        ),
                        v(
                            Opt::ImprovedTransparency,
                            Medium,
                            "Sorts water and glass more exactly behind each other.",
                        ),
                    ],
                ),
                (
                    "Textures",
                    vec![
                        h(
                            H::AnimatedTextures,
                            Low,
                            "Animates water, lava, fire and other moving textures.",
                        ),
                        v(
                            Opt::Mipmaps,
                            None,
                            "Smaller copies of block textures for distant terrain: less shimmer.",
                        ),
                        v(
                            Opt::TextureFiltering,
                            Low,
                            "How textures are sampled: sharper at a slant with Anisotropic.",
                        ),
                        v(
                            Opt::MaxAnisotropy,
                            Low,
                            "How far Anisotropic filtering goes. Higher is sharper at a slant.",
                        ),
                        h(
                            H::DitherCutoutMips,
                            Low,
                            "Keeps fine plants in high-res packs from fading far away.",
                        ),
                    ],
                ),
                (
                    "Effects",
                    vec![
                        v(Opt::Particles, Medium, "How many particles effects spawn."),
                        e(crate::extras::Item::HideBlockParticles, None),
                        v(Opt::ChunkFade, None, "Fades newly loaded chunks in."),
                        v(Opt::Vignette, None, "Darkens the screen's edges."),
                    ],
                ),
            ],
        ),
        (
            Page::Performance,
            vec![
                (
                    "Power",
                    vec![h(
                        H::BatteryMode,
                        None,
                        "60 FPS cap (30 in menus or unfocused), half the workers: less power.",
                    )],
                ),
                (
                    "Distant terrain",
                    vec![
                        h(
                            H::FarDetail,
                            Medium,
                            "Reduced draws far terrain coarser, for GPUs it slows down.",
                        ),
                        h(
                            H::SimpleDistantChunks,
                            Medium,
                            "Farther chunks lose small plants, see-through leaves and soft lighting.",
                        ),
                        h(
                            H::SimpleDistantDecorations,
                            Medium,
                            "Far signs lose text, frames and armor stands items (not maps), banners freeze.",
                        ),
                        h(
                            H::SimpleDistantMobs,
                            Medium,
                            "Far mobs animate less. Far mobs and players show no armor or held items.",
                        ),
                        e(crate::extras::Item::LodZoomDetail, Low),
                    ],
                ),
                (
                    "Culling",
                    vec![
                        h(
                            H::EntityCulling,
                            None,
                            "Hides entities behind opaque blocks.",
                        ),
                        h(
                            H::ParticleCulling,
                            Saves,
                            "Skips particles outside the view, below one pixel or behind terrain.",
                        ),
                        h(
                            H::LeafCulling,
                            Saves,
                            "Draws or drops leaf faces inside canopies. Off keeps vanilla's fancy leaves.",
                        ),
                    ],
                ),
                (
                    "Simpler blocks",
                    vec![
                        h(
                            H::OpaqueIce,
                            Saves,
                            "Draws ice in the solid pass, without its see-through texture.",
                        ),
                        h(
                            H::GreedyMeshing,
                            Saves,
                            "Merges matching opaque cube faces when Smooth Lighting is Off and Blend is 0.",
                        ),
                    ],
                ),
            ],
        ),
        (
            Page::Shaders,
            vec![(
                "Shader packs",
                vec![
                    h(
                        H::ShaderPacks,
                        High,
                        "Picks a shader pack, Horizon's or a shaders/ folder one, and sets its options.",
                    ),
                    h(
                        H::ShadowCache,
                        Saves,
                        "Reuses the pack shadow map when sun, view and world match. Off by default.",
                    ),
                    h(
                        H::RayTracing,
                        High,
                        "Ray tracing for packs that use it: Auto as the pack asks, On always, Off never.",
                    ),
                ],
            )],
        ),
        (
            Page::Advanced,
            vec![
                (
                    "Chunk loading",
                    vec![
                        v(
                            Opt::ChunkBuilder,
                            Low,
                            "Which chunk rebuilds wait for the frame: none, nearby or yours.",
                        ),
                        h(
                            H::ChunkUpdates,
                            Low,
                            "Meshed sections uploaded per frame. Lower is smoother while loading.",
                        ),
                        h(
                            H::UploadBudget,
                            Low,
                            "Mesh data sent to the GPU per frame. Lower is smoother while loading.",
                        ),
                        h(
                            H::Workers,
                            None,
                            "Threads that generate, light and mesh chunks. Next start.",
                        ),
                        h(
                            H::LodDiskCache,
                            None,
                            "Disk limit per dimension in your own worlds. Applies on the next world load.",
                        ),
                        h(
                            H::ParallelTick,
                            Saves,
                            "Shares your world's tick among threads. Auto: only while that is faster.",
                        ),
                    ],
                ),
                (
                    "Culling",
                    vec![
                        h(
                            H::CaveCulling,
                            Saves,
                            "Skips terrain hidden behind closed sections. Off costs a lot.",
                        ),
                        h(
                            H::GpuCulling,
                            Saves,
                            "Culls nearby terrain on the GPU: less CPU at high render distance, more GPU.",
                        ),
                        h(
                            H::EntityCullingPrecheck,
                            Saves,
                            "Runs the mob AABB precheck after this many loaded mobs. Zero disables it.",
                        ),
                    ],
                ),
                (
                    "Renderer",
                    vec![
                        h(
                            H::GraphicsApi,
                            None,
                            "Vulkan, then DirectX 12 (Windows) or OpenGL (Linux) where it fails. Next start.",
                        ),
                        h(
                            H::TerrainPipeline,
                            Saves,
                            "Solid terrain draw path: Auto picks the fastest on your GPU. Next start.",
                        ),
                        h(
                            H::TranslucentBatching,
                            Saves,
                            "Water and glass in one buffer: fewer draw calls, a bit more VRAM. Next start.",
                        ),
                    ],
                ),
                (
                    "Block Entities",
                    vec![
                        h(
                            H::CacheShulkerBoxes,
                            Saves,
                            "Reuses settled boxes; lid movement stays animated.",
                        ),
                        h(
                            H::CacheSigns,
                            Saves,
                            "Reuses sign text until text, light, or font changes.",
                        ),
                        h(
                            H::CacheDecoratedPots,
                            Saves,
                            "Reuses still pots; break wobble and sherd changes redraw.",
                        ),
                        h(
                            H::CacheBells,
                            Saves,
                            "Reuses still bells; ringing stays animated.",
                        ),
                        h(
                            H::CacheChests,
                            Saves,
                            "Reuses closed chests; moving lids stay animated.",
                        ),
                        h(
                            H::CacheBanners,
                            Saves,
                            "Reuses poles; flags and pattern layers still update.",
                        ),
                        h(
                            H::CacheCopperGolemStatues,
                            Saves,
                            "Reuses statue geometry until its block state changes.",
                        ),
                    ],
                ),
            ],
        ),
        (
            Page::Hdr,
            vec![
                (
                    "Output",
                    vec![
                        h(
                            H::Hdr,
                            None,
                            "Lava, fire and the sun shine brighter than white. Needs an HDR display.",
                        ),
                        h(
                            H::HdrCalibrate,
                            None,
                            "Sets the three below full screen, one test picture at a time.",
                        ),
                    ],
                ),
                (
                    "Brightness",
                    vec![
                        h(
                            H::HdrBlackLevel,
                            None,
                            "Lifts shadows onto your display's darkest black. 0: true black, no lift.",
                        ),
                        h(
                            H::HdrPeak,
                            None,
                            "How bright highlights get. Auto: the peak your system reports.",
                        ),
                        h(
                            H::HdrPaperWhite,
                            None,
                            "How bright white looks in the world. Auto: your desktop's white.",
                        ),
                        h(
                            H::HdrUiBrightness,
                            None,
                            "How bright the HUD and menus are. Auto: at paper white.",
                        ),
                        h(
                            H::HdrColorBoost,
                            None,
                            "0%: exact colours. More: stretched to your display's range, as SDR often is.",
                        ),
                        h(
                            H::HdrLook,
                            None,
                            "Horizon: light sources and the sun shine past white. Vanilla: just as SDR.",
                        ),
                    ],
                ),
            ],
        ),
    ];
    // The fork forces ticking serial, so Parallel Tick would be a no-op setting.
    for (_, groups) in &mut pages {
        for (_, rows) in groups {
            rows.retain(|r| !matches!(r.item, Item::Horizon(H::ParallelTick)));
        }
    }
    // Only Windows and Linux have more than one graphics API, translucent batching (Metal
    // draws flat) and GPU culling (Metal draws no count the GPU wrote).
    if cfg!(target_os = "macos") {
        for (_, groups) in &mut pages {
            for (_, rows) in groups {
                rows.retain(|r| {
                    !matches!(
                        r.item,
                        Item::Horizon(H::GraphicsApi | H::TranslucentBatching | H::GpuCulling,)
                    )
                });
            }
        }
    }
    pages
}

const UPLOAD_STEPS: [u32; 8] = [0, 256, 512, 1024, 2048, 4096, 8192, 16384];
/// What the LOD Distance slider stops at, in chunks: off, fine steps up to 256
/// for a short ring of far terrain past a small render distance (a phone or an
/// integrated GPU at 8 chunks wants LOD to 12 or 16, not 64), then each doubling
/// up to the whole world.
const LOD_STEPS: [u32; 24] = [
    0,
    16,
    24,
    32,
    48,
    64,
    96,
    128,
    192,
    256,
    512,
    1024,
    2048,
    4096,
    8192,
    16384,
    32768,
    65536,
    131072,
    262144,
    524288,
    1048576,
    2097152,
    crate::lod::MAX_CHUNKS,
];

/// `out`: the output of the renderer the settings are shown for, with what its display reports.
fn setup(s: &Settings, out: &EffectiveOutput) -> Setup {
    s.horizon.hdr_setup(out.reported)
}
/// What the HDR page says while HDR output is held back on this window's graphics driver
/// (`EffectiveOutput::held`): picking a mode tries again (`H::cycle`).
const HDR_HELD: &str = "HDR output stopped the game the last time it started with this graphics driver. Choose a mode to try again.";
/// The same, held by a graphics device loss (`gfx::safe_start`).
fn hdr_held(s: &Settings) -> &'static str {
    match s.horizon.safe_start {
        Some(_) => {
            "An earlier start lost the graphics device, so HDR stays off. Choose a mode to try again."
        }
        None => HDR_HELD,
    }
}

const MESH_MEMORY: &str = "horizon.graphics.mesh_memory";

/// A full view is roughly a disc with one chunk of slack (`streaming::in_view_distance`).
/// Budget about 300 KiB per column (3,200 quads at four 24-byte vertices each). Terrain,
/// packs, packed meshes and server view limits all affect the actual cost.
fn estimated_mesh_memory_gb(distance: i32) -> u32 {
    let columns = std::f64::consts::PI * (f64::from(distance) + 1.0).powi(2);
    (columns * 300.0 * 1024.0 / 1e9).round() as u32
}

fn displayed_pipeline(mode: TerrainPipelineMode) -> TerrainPipelineMode {
    match mode {
        TerrainPipelineMode::Flat if !crate::graphics::flat_pipeline_offered() => {
            TerrainPipelineMode::Mdi
        }
        TerrainPipelineMode::Mesh if crate::graphics::mesh_pipeline_offer().reason().is_some() => {
            TerrainPipelineMode::Mdi
        }
        other => other,
    }
}

/// The description beside `item` where it depends on [`setup`]; `text` otherwise.
fn description(
    item: Item,
    s: &Settings,
    out: &EffectiveOutput,
    text: &'static str,
) -> &'static str {
    match (item, setup(s, out)) {
        (Item::Horizon(H::Hdr), _) if out.held => hdr_held(s),
        (Item::Horizon(H::HdrCalibrate), Setup::Unknown) => {
            "Your display didn't say how bright it gets: calibrate to set it up."
        }
        (Item::Horizon(H::HdrCalibrate), Setup::Guessed) => {
            "Auto uses the peak Windows reports. Calibrate if highlights look clipped."
        }
        (Item::Horizon(H::HdrCalibrate), Setup::Automatic) => {
            "Already set up for your display. Only calibrate if HDR looks wrong."
        }
        (Item::Horizon(H::HdrCalibrate), Setup::Changed) => {
            "Puts Peak Brightness and Paper White back to your display's setup."
        }
        // A peak of unknown source isn't said to be set up; paper white is the player's own.
        (Item::Horizon(h @ (H::HdrPeak | H::HdrPaperWhite)), Setup::Automatic | Setup::Changed)
            if h == H::HdrPaperWhite || out.reported.is_some_and(|r| !r.peak_guessed) =>
        {
            "Set up for your display. Leave on Auto unless it looks wrong."
        }
        (Item::Horizon(H::GpuCulling), _) if s.horizon.gpu_culling == GpuCullingMode::Auto => {
            "Auto: tries it where your CPU limits the frame, keeps it if frames get faster."
        }
        (Item::Horizon(H::TerrainPipeline), _) => {
            match displayed_pipeline(s.horizon.terrain_pipeline) {
                TerrainPipelineMode::Auto => {
                    "Auto: MDI, or Mesh Shaders where they are faster on your GPU. Next start."
                }
                TerrainPipelineMode::Mdi => {
                    "Standard per-section multi-draw indirect terrain pipeline. Next start."
                }
                TerrainPipelineMode::Flat => {
                    "Single-list flat pulled terrain pipeline for tiled GPUs. Next start."
                }
                TerrainPipelineMode::Mesh => {
                    "Hardware mesh-shader terrain pipeline with per-GPU autotuning. Next start."
                }
            }
        }
        (Item::Horizon(H::Window), _) => Window::of(s).about(),
        (Item::Horizon(H::EntityCulling), _) => match s.horizon.entity_culling {
            EntityCullingMode::Off => "No entity occlusion culling.",
            EntityCullingMode::Synchronous => "CPU occlusion test runs this frame.",
            EntityCullingMode::Asynchronous => "Occlusion checks run on a worker thread.",
        },
        (Item::Horizon(H::LeafCulling), _) => match s.horizon.leaf_culling {
            LeafCullingMode::Off => "Every leaf face. Vanilla's fancy leaves.",
            LeafCullingMode::Hidden => {
                "Drops leaf faces behind two leaf layers: faster, same crowns."
            }
            LeafCullingMode::Solid => {
                "Leaves fully inside a canopy draw solid: fewer see-through layers."
            }
            LeafCullingMode::SolidAggressive => {
                "Leaves with one open side draw solid too: faster, chunkier edges."
            }
            LeafCullingMode::Hollow => "Drops faces between leaves: faster, but gaps look through.",
        },
        (Item::Horizon(H::ParticleCulling), _) => match s.horizon.particle_culling {
            ParticleCullingMode::Off => "Draws every particle.",
            ParticleCullingMode::Synchronous => {
                "Skips offscreen, subpixel and terrain-hidden particles."
            }
            ParticleCullingMode::Asynchronous => {
                "Skips offscreen, subpixel and terrain-hidden particles with less render-thread work."
            }
        },
        _ => text,
    }
}
fn on_off(on: bool) -> String {
    lang::get(if on { "On" } else { "Off" })
}
/// A control's caption and its value, both through the language table: Horizon's captions are
/// English sentences, and some of the values ("Off", "12 chunks") are words too.
/// "Caption: value" (`options.generic_value`), both looked up in the language table.
fn labelled(caption: &str, value: impl std::fmt::Display) -> Text {
    let value = value.to_string();
    Text::option_name_value(
        Text::literal(lang::get(caption)),
        Text::literal(lang::get(&value)),
    )
}
/// "Caption: 50%" (`options.percent_value`, Options.percentValueLabel): French and German put a
/// space before the `%`.
fn labelled_percent(caption: &str, percent: u32) -> Text {
    Text::translate_with_fallback(
        "options.percent_value",
        "%s: %s%%",
        &[
            Text::literal(lang::get(caption)),
            Text::literal(percent.to_string()),
        ],
    )
}

/// Peak Brightness's slider: Auto, then each step of the peak's scale.
const PEAK_POSITIONS: u32 = crate::graphics::PEAK_STEPS + 1;

impl H {
    fn slider(self, s: &Settings) -> Option<f32> {
        let g = &s.horizon;
        match self {
            H::ChunkUpdates => Some(g.chunk_updates as f32 / 64.0),
            H::EntityCullingPrecheck => Some(g.entity_culling_precheck as f32 / 512.0),
            H::UploadBudget => {
                let i = UPLOAD_STEPS
                    .iter()
                    .position(|&b| b >= g.upload_budget_kib)
                    .unwrap_or(UPLOAD_STEPS.len() - 1);
                Some(i as f32 / (UPLOAD_STEPS.len() - 1) as f32)
            }
            H::SimpleDistantChunks => {
                let steps = SIMPLE_DISTANT_STEPS.iter();
                let i = steps.take_while(|&&d| d < g.simple_distant_chunks).count();
                Some(i as f32 / (SIMPLE_DISTANT_STEPS.len() - 1) as f32)
            }
            H::SimpleDistantDecorations => {
                let steps = SIMPLE_DECORATION_STEPS.iter();
                let i = steps
                    .take_while(|&&d| d < g.simple_distant_decorations)
                    .count();
                Some(i as f32 / (SIMPLE_DECORATION_STEPS.len() - 1) as f32)
            }
            H::SimpleDistantMobs => {
                let steps = SIMPLE_DISTANT_MOBS_STEPS.iter();
                let i = steps.take_while(|&&d| d < g.simple_distant_mobs).count();
                Some(i as f32 / (SIMPLE_DISTANT_MOBS_STEPS.len() - 1) as f32)
            }
            H::LodDistance => {
                let i = LOD_STEPS
                    .iter()
                    .position(|&d| d >= g.lod_distance)
                    .unwrap_or(LOD_STEPS.len() - 1);
                Some(i as f32 / (LOD_STEPS.len() - 1) as f32)
            }
            H::Workers => Some(g.workers as f32 / max_workers() as f32),
            H::ResolutionScale => Some((g.resolution_scale as f32 - 50.0) / 150.0),
            H::TargetFps => Some((g.target_fps as f32 - 30.0) / 210.0),
            H::UpscalingSharpness => Some(g.upscaling_sharpness as f32 / 100.0),
            // Auto, then 10..480 by 10.
            H::HdrPaperWhite => Some(crate::graphics::nits_position(g.hdr_paper_white)),
            H::HdrUiBrightness => Some(crate::graphics::nits_position(g.hdr_ui_nits)),
            // Auto, then the peak's scale.
            H::HdrPeak => Some(match g.hdr_peak {
                0 => 0.0,
                n => (1.0 + crate::graphics::peak_step_of(n as f32)) / PEAK_POSITIONS as f32,
            }),
            H::HdrBlackLevel => Some(g.hdr_black_level as f32 / 100.0),
            H::HdrColorBoost => Some(g.hdr_color_boost as f32 / 100.0),
            _ => None,
        }
    }
    pub fn slider_steps(self) -> Option<u32> {
        match self {
            H::ChunkUpdates => Some(64),
            H::EntityCullingPrecheck => Some(32),
            H::UploadBudget => Some((UPLOAD_STEPS.len() - 1) as u32),
            H::SimpleDistantChunks => Some((SIMPLE_DISTANT_STEPS.len() - 1) as u32),
            H::SimpleDistantDecorations => Some((SIMPLE_DECORATION_STEPS.len() - 1) as u32),
            H::SimpleDistantMobs => Some((SIMPLE_DISTANT_MOBS_STEPS.len() - 1) as u32),
            H::Workers => Some(max_workers()),
            H::ResolutionScale => Some(30),
            H::TargetFps => Some(42),
            H::UpscalingSharpness => Some(20),
            H::HdrPaperWhite | H::HdrUiBrightness => Some(crate::graphics::NITS_STEPS),
            H::HdrPeak => Some(PEAK_POSITIONS),
            H::HdrBlackLevel => Some(100),
            // 0..100% by 5.
            H::HdrColorBoost => Some(20),
            _ => None,
        }
    }
    /// "Paper White: Auto (203 nits)" or "Paper White: 160 nits": a setting in nits, 0 for Auto,
    /// which shows the nits Auto gives.
    fn nits_label(self, s: &Settings, out: &EffectiveOutput) -> Text {
        let (g, r) = (&s.horizon, out.reported);
        let (caption, set, auto) = match self {
            H::HdrPaperWhite => ("Paper White", g.hdr_paper_white, g.paper_white_nits(r)),
            H::HdrPeak => ("Peak Brightness", g.hdr_peak, g.peak_nits(r)),
            _ => ("UI Brightness", g.hdr_ui_nits, g.ui_nits(r)),
        };
        match set {
            0 => labelled(caption, lang::tr("Auto (%s nits)", &[&auto])),
            n => labelled(caption, lang::tr("%s nits", &[&n])),
        }
    }
    fn label(self, s: &Settings, out: &EffectiveOutput) -> Text {
        let g = &s.horizon;
        match self {
            H::Preset => labelled("Preset", g.preset.label()),
            H::Window => labelled("Window", Window::of(s).label()),
            H::LodDistance => match g.lod_distance {
                0 => labelled("LOD Distance", "Off"),
                n => labelled("LOD Distance", lang::tr("%s chunks", &[&n])),
            },
            H::FarDetail => labelled("Far Detail", g.far_detail.label()),
            H::LodDiskCache => {
                labelled("LOD Disk Cache", lod_disk_cache_label(g.lod_disk_cache_mib))
            }
            H::CaveCulling => labelled("Cave Culling", on_off(g.cave_culling)),
            // Greyed out where it isn't offered (`Item::blocked`): Off, as it is there, while
            // the saved value waits.
            H::GpuCulling => labelled(
                "GPU Culling",
                if crate::graphics::gpu_culling_offer().reason().is_none() {
                    g.gpu_culling.label()
                } else {
                    GpuCullingMode::Off.label()
                },
            ),
            H::EntityCulling => labelled("Entity Culling", g.entity_culling.label()),
            H::EntityCullingPrecheck => labelled(
                "Entity Culling Precheck",
                if g.entity_culling_precheck == 0 {
                    "Off".to_string()
                } else {
                    lang::tr("%s mobs", &[&g.entity_culling_precheck])
                },
            ),
            H::ParticleCulling => labelled("Particle Culling", g.particle_culling.label()),
            H::LeafCulling => labelled("Leaf Culling", g.leaf_culling.label()),
            H::OpaqueIce => labelled("Opaque Ice", on_off(g.opaque_ice)),
            H::GreedyMeshing => labelled("Greedy Meshing", on_off(g.greedy_meshing)),
            H::ParallelTick => labelled("Parallel Tick", g.parallel_tick.label()),
            H::CacheShulkerBoxes => labelled("Shulker Boxes", on_off(g.cache_shulker_boxes)),
            H::CacheSigns => labelled("Signs", on_off(g.cache_signs)),
            H::CacheDecoratedPots => labelled("Decorated Pots", on_off(g.cache_decorated_pots)),
            H::CacheBells => labelled("Bells", on_off(g.cache_bells)),
            H::CacheChests => labelled("Chests", on_off(g.cache_chests)),
            H::CacheBanners => labelled("Banners", on_off(g.cache_banners)),
            H::CacheCopperGolemStatues => {
                labelled("Copper Golem Statues", on_off(g.cache_copper_golem_statues))
            }
            H::ChunkUpdates => match g.chunk_updates {
                0 => labelled("Chunk Updates", "Unlimited"),
                n => labelled("Chunk Updates", lang::tr("%s per frame", &[&n])),
            },
            H::UploadBudget => match g.upload_budget_kib {
                0 => labelled("Upload Budget", "Unlimited"),
                k if k >= 1024 => {
                    labelled("Upload Budget", lang::tr("%s MiB/frame", &[&(k / 1024)]))
                }
                k => labelled("Upload Budget", lang::tr("%s KiB/frame", &[&k])),
            },
            H::Sky => labelled("Sky", on_off(g.sky)),
            H::Fog => labelled("Fog", on_off(g.fog)),
            H::Weather => labelled("Weather", on_off(g.weather)),
            H::AnimatedTextures => labelled("Animated Textures", on_off(g.animated_textures)),
            H::DitherCutoutMips => labelled("Distant Plant Dither", on_off(g.dither_cutout_mips)),
            H::SimpleDistantChunks => match g.simple_distant_chunks {
                0 => labelled("Simple Distant Chunks", "Off"),
                n => labelled("Simple Distant Chunks", lang::tr("%s chunks", &[&n])),
            },
            H::SimpleDistantDecorations => match g.simple_distant_decorations {
                0 => labelled("Simple Distant Decorations", "Off"),
                n => labelled("Simple Distant Decorations", lang::tr("%s blocks", &[&n])),
            },
            H::SimpleDistantMobs => match g.simple_distant_mobs {
                0 => labelled("Simple Distant Mobs", "Off"),
                n => labelled("Simple Distant Mobs", lang::tr("%s blocks", &[&n])),
            },
            H::PresentMode => labelled("Present Mode", g.present_mode.label()),
            H::Pacing => labelled(
                "Frame Pacing",
                match g.pacing {
                    Pacing::Efficient => "Efficient",
                    Pacing::Precise => "Precise",
                },
            ),
            H::Workers => match g.workers {
                0 => labelled(
                    "Worker Threads",
                    lang::tr("Auto (%s)", &[&g.worker_threads()]),
                ),
                n => labelled("Worker Threads", n),
            },
            H::ResolutionScale => labelled_percent("Resolution Scale", g.resolution_scale),
            H::DynamicResolution => labelled("Dynamic Resolution", on_off(g.dynamic_resolution)),
            H::TargetFps => labelled("Target FPS", g.target_fps),
            H::Antialiasing => labelled(
                "Anti-aliasing",
                match (g.msaa4x && out.msaa, g.fxaa, g.taa) {
                    (true, _, _) => "4x MSAA",
                    (_, _, true) => "TAA",
                    (_, true, false) => "FXAA",
                    (_, false, false) => "Off",
                },
            ),
            H::Upscaling => labelled("Upscaling", g.upscaling.label()),
            H::UpscalingSharpness => {
                labelled("Upscaling Sharpness", format!("{}%", g.upscaling_sharpness))
            }
            H::ScreenshotQuality => {
                labelled("Screenshot Quality", format!("{}x", g.screenshot_quality))
            }
            H::FrameGeneration => labelled("Frame Generation", g.frame_generation.label()),
            // Off where the device can't draw HDR's frame (`Item::blocked`), as HDR is there,
            // while the saved mode waits for a device that can.
            H::Hdr if !out.hdr_frame_supported => labelled("HDR", HdrMode::Off.label()),
            H::Hdr => labelled("HDR", g.hdr.label()),
            H::HdrCalibrate => Text::literal(lang::get(match setup(s, out) {
                Setup::Unknown | Setup::Guessed => "Calibrate...",
                Setup::Automatic => "Calibrate Anyway...",
                Setup::Changed => "Use Automatic Setup",
            })),
            H::HdrPaperWhite | H::HdrPeak | H::HdrUiBrightness => self.nits_label(s, out),
            H::HdrBlackLevel => labelled(
                "Black Level",
                lang::tr("%s nits", &[&format!("{:.2}", g.black_level_nits())]),
            ),
            H::HdrColorBoost => labelled_percent("Color Boost", g.hdr_color_boost),
            // Under a shader pack the look is the pack's: its name, greyed (`Item::blocked`).
            H::HdrLook => Text::option_name_value(
                Text::literal(lang::get_or("horizon.hdr.look", "Look")),
                Text::literal(match g.hdr_look {
                    _ if out.pack_lights => (s.running_pack.as_deref())
                        .unwrap_or_else(|| crate::shader_ui::pack_name(s))
                        .to_owned(),
                    HdrLook::Horizon => lang::get_or("horizon.hdr.look.horizon", "Horizon"),
                    HdrLook::Vanilla => lang::get_or("horizon.hdr.look.vanilla", "Vanilla"),
                }),
            ),
            H::BatteryMode => labelled("Battery Mode", on_off(g.battery)),
            H::ShadowCache => labelled("Shadow Cache", on_off(g.shadow_cache)),
            H::RayTracing => labelled("Ray Tracing", g.ray_tracing.label()),
            // A press across the row, as Calibrate...: the list it opens shows the pick.
            H::ShaderPacks => Text::literal(lang::get("Shader Packs...")),
            H::GraphicsApi => labelled("Graphics API", g.api.label()),
            H::TerrainPipeline => labelled(
                "Terrain Pipeline",
                match displayed_pipeline(g.terrain_pipeline) {
                    TerrainPipelineMode::Auto => {
                        crate::graphics::mesh_pipeline_auto_pick().auto_label()
                    }
                    other => other.label(),
                },
            ),
            // Greyed out where the device can't (`Item::blocked`): Off, as it is there, while
            // the saved value waits for a device that can.
            H::TranslucentBatching => labelled(
                "Translucent Batching",
                on_off(g.translucent_batching && crate::graphics::translucent_batching_offered()),
            ),
            H::Overlay => labelled(
                "Performance Overlay",
                match g.overlay {
                    Overlay::Off => "Off",
                    Overlay::Fps => "FPS",
                    Overlay::Graph => "FPS and Graph",
                },
            ),
        }
    }
    fn set_slider(self, s: &mut Settings, v: f32) {
        let g = &mut s.horizon;
        match self {
            H::ChunkUpdates => g.chunk_updates = (v * 64.0).round() as u32,
            H::EntityCullingPrecheck => g.entity_culling_precheck = (v * 512.0).round() as u32,
            H::UploadBudget => {
                g.upload_budget_kib =
                    UPLOAD_STEPS[(v * (UPLOAD_STEPS.len() - 1) as f32).round() as usize]
            }
            H::SimpleDistantChunks => {
                let i = (v * (SIMPLE_DISTANT_STEPS.len() - 1) as f32).round() as usize;
                g.simple_distant_chunks = SIMPLE_DISTANT_STEPS[i]
            }
            H::SimpleDistantDecorations => {
                let i = (v * (SIMPLE_DECORATION_STEPS.len() - 1) as f32).round() as usize;
                g.simple_distant_decorations = SIMPLE_DECORATION_STEPS[i]
            }
            H::SimpleDistantMobs => {
                let i = (v * (SIMPLE_DISTANT_MOBS_STEPS.len() - 1) as f32).round() as usize;
                g.simple_distant_mobs = SIMPLE_DISTANT_MOBS_STEPS[i]
            }
            H::LodDistance => {
                g.lod_distance = LOD_STEPS[(v * (LOD_STEPS.len() - 1) as f32).round() as usize]
            }
            H::Workers => g.workers = (v * max_workers() as f32).round() as u32,
            H::ResolutionScale => g.resolution_scale = (50.0 + (v * 30.0).round() * 5.0) as u32,
            H::TargetFps => g.target_fps = (30.0 + (v * 42.0).round() * 5.0) as u32,
            H::UpscalingSharpness => g.upscaling_sharpness = (v * 20.0).round() as u32 * 5,
            H::HdrPaperWhite => g.hdr_paper_white = crate::graphics::nits_at(v),
            H::HdrUiBrightness => g.hdr_ui_nits = crate::graphics::nits_at(v),
            H::HdrPeak => {
                g.hdr_peak = match (v * PEAK_POSITIONS as f32).round() as u32 {
                    0 => 0,
                    step => crate::graphics::peak_nits_at(step - 1),
                }
            }
            H::HdrBlackLevel => g.hdr_black_level = (v * 100.0).round() as u32,
            H::HdrColorBoost => g.hdr_color_boost = (v * 20.0).round() as u32 * 5,
            _ => {}
        }
    }
    fn cycle(self, s: &mut Settings, back: bool, out: &EffectiveOutput) {
        fn step<T: Copy + PartialEq>(all: &[T], now: T, back: bool) -> T {
            let i = all.iter().position(|x| *x == now).unwrap_or(0);
            let n = all.len();
            all[if back { (i + n - 1) % n } else { (i + 1) % n }]
        }
        if self == H::Preset {
            let preset = step(&Preset::ALL, s.horizon.preset, back);
            select_preset(s, preset);
            return;
        }
        if self == H::Window {
            step(&Window::ALL, Window::of(s), back).set(s);
            return;
        }
        let g = &mut s.horizon;
        match self {
            H::FarDetail => {
                g.far_detail = step(&[FarDetail::Full, FarDetail::Reduced], g.far_detail, back)
            }
            H::LodDiskCache => {
                g.lod_disk_cache_mib = step(&LOD_DISK_CACHE_STEPS, g.lod_disk_cache_mib, back)
            }
            H::CaveCulling => g.cave_culling = !g.cave_culling,
            H::GpuCulling => g.gpu_culling = step(&GpuCullingMode::ALL, g.gpu_culling, back),
            H::EntityCulling => {
                g.entity_culling = step(&EntityCullingMode::ALL, g.entity_culling, back)
            }
            H::ParticleCulling => {
                g.particle_culling = step(&ParticleCullingMode::ALL, g.particle_culling, back)
            }
            H::LeafCulling => {
                g.leaf_culling = step(&LeafCullingMode::ALL, g.leaf_culling, back);
            }
            H::OpaqueIce => g.opaque_ice = !g.opaque_ice,
            H::GreedyMeshing => g.greedy_meshing = !g.greedy_meshing,
            H::ParallelTick => {
                g.parallel_tick = step(&ParallelTickMode::ALL, g.parallel_tick, back)
            }
            H::CacheShulkerBoxes => g.cache_shulker_boxes = !g.cache_shulker_boxes,
            H::CacheSigns => g.cache_signs = !g.cache_signs,
            H::CacheDecoratedPots => g.cache_decorated_pots = !g.cache_decorated_pots,
            H::CacheBells => g.cache_bells = !g.cache_bells,
            H::CacheChests => g.cache_chests = !g.cache_chests,
            H::CacheBanners => g.cache_banners = !g.cache_banners,
            H::CacheCopperGolemStatues => {
                g.cache_copper_golem_statues = !g.cache_copper_golem_statues
            }
            H::Sky => g.sky = !g.sky,
            H::Fog => g.fog = !g.fog,
            H::Weather => g.weather = !g.weather,
            H::AnimatedTextures => g.animated_textures = !g.animated_textures,
            H::DynamicResolution => g.dynamic_resolution = !g.dynamic_resolution,
            H::DitherCutoutMips => g.dither_cutout_mips = !g.dither_cutout_mips,
            H::PresentMode => g.present_mode = step(&PresentMode::ALL, g.present_mode, back),
            // Off, FXAA, TAA, and 4x MSAA where the renderer can draw it.
            H::Antialiasing => {
                let modes = if out.msaa { 4 } else { 3 };
                let i = if g.msaa4x {
                    3
                } else if g.taa {
                    2
                } else {
                    usize::from(g.fxaa)
                };
                let i = (i + if back { modes - 1 } else { 1 }) % modes;
                set_antialiasing(g, i == 1, i == 2, i == 3);
            }
            // Upscaling is TAA's: picking a ratio turns it on.
            H::Upscaling => {
                let next = step(&Upscaling::ALL, g.upscaling, back);
                set_upscaling(g, next);
            }
            H::ScreenshotQuality => {
                g.screenshot_quality = step(
                    &crate::graphics::SCREENSHOT_QUALITIES,
                    g.screenshot_quality,
                    back,
                )
            }
            H::FrameGeneration => {
                g.frame_generation = step(&FrameGeneration::ALL, g.frame_generation, back)
            }
            // Any choice tries HDR output again on a driver a start failed on.
            H::Hdr => {
                let mut next = step(&HdrMode::ALL, g.hdr, back);
                if next == HdrMode::On && !out.hdr_offered() {
                    next = step(&HdrMode::ALL, next, back);
                }
                set_hdr(g, next);
            }
            H::HdrLook => g.hdr_look = step(&HdrLook::ALL, g.hdr_look, back),
            H::BatteryMode => g.battery = !g.battery,
            H::ShadowCache => g.shadow_cache = !g.shadow_cache,
            H::RayTracing => g.ray_tracing = step(&RayTracingMode::ALL, g.ray_tracing, back),
            H::GraphicsApi => {
                let next = step(GraphicsApi::choices(), g.api, back);
                set_graphics_api(s, next);
            }
            H::TerrainPipeline => {
                let mesh_offered = crate::graphics::mesh_pipeline_offer().reason().is_none();
                let flat_offered = crate::graphics::flat_pipeline_offered();
                let displayed = match g.terrain_pipeline {
                    TerrainPipelineMode::Mesh if !mesh_offered => TerrainPipelineMode::Mdi,
                    TerrainPipelineMode::Flat if !flat_offered => TerrainPipelineMode::Mdi,
                    other => other,
                };
                g.terrain_pipeline = step(
                    TerrainPipelineMode::choices(mesh_offered, flat_offered),
                    displayed,
                    back,
                );
            }
            H::TranslucentBatching => g.translucent_batching = !g.translucent_batching,
            H::Pacing => {
                g.pacing = match g.pacing {
                    Pacing::Efficient => Pacing::Precise,
                    Pacing::Precise => Pacing::Efficient,
                }
            }
            H::Overlay => {
                g.overlay = step(
                    &[Overlay::Off, Overlay::Fps, Overlay::Graph],
                    g.overlay,
                    back,
                )
            }
            _ => {}
        }
    }
}
fn select_preset(s: &mut Settings, preset: Preset) {
    crate::graphics::apply_preset(preset, s);
    s.horizon.preset = preset;
}

fn set_antialiasing(g: &mut crate::graphics::Graphics, fxaa: bool, taa: bool, msaa4x: bool) {
    (g.fxaa, g.taa, g.msaa4x) = (fxaa, taa, msaa4x);
    if !g.taa {
        g.upscaling = Upscaling::Native;
    }
}

fn set_upscaling(g: &mut crate::graphics::Graphics, upscaling: Upscaling) {
    g.upscaling = upscaling;
    if g.upscaling != Upscaling::Native {
        (g.fxaa, g.taa, g.msaa4x) = (false, true, false);
    }
}

fn set_hdr(g: &mut crate::graphics::Graphics, hdr: HdrMode) {
    g.hdr_failed_start = None;
    g.safe_start = None;
    g.hdr = hdr;
}

fn set_graphics_api(s: &mut Settings, api: GraphicsApi) {
    s.horizon.api = api;
    s.horizon.clear_api_holds();
    s.file.set_name(
        "preferredGraphicsBackend",
        match api {
            GraphicsApi::OpenGl => "opengl",
            GraphicsApi::Vulkan => "vulkan",
            _ => "default",
        },
    );
}

fn graphics_key_item(key: &str) -> Option<H> {
    Some(match key {
        "preset" => H::Preset,
        "lodDistance" => H::LodDistance,
        "farDetail" => H::FarDetail,
        "lodDiskCacheMiB" => H::LodDiskCache,
        "caveCulling" => H::CaveCulling,
        "gpuCulling" => H::GpuCulling,
        "entityCulling" => H::EntityCulling,
        "entityCullingPrecheck" => H::EntityCullingPrecheck,
        "particleCulling" => H::ParticleCulling,
        "leafCulling" => H::LeafCulling,
        "opaqueIce" => H::OpaqueIce,
        "greedyMeshing" => H::GreedyMeshing,
        "blockEntityCacheShulkerBoxes" => H::CacheShulkerBoxes,
        "blockEntityCacheSigns" => H::CacheSigns,
        "blockEntityCacheDecoratedPots" => H::CacheDecoratedPots,
        "blockEntityCacheBells" => H::CacheBells,
        "blockEntityCacheChests" => H::CacheChests,
        "blockEntityCacheBanners" => H::CacheBanners,
        "blockEntityCacheCopperGolemStatues" => H::CacheCopperGolemStatues,
        "chunkUpdates" => H::ChunkUpdates,
        "uploadBudgetKiB" => H::UploadBudget,
        "sky" => H::Sky,
        "fog" => H::Fog,
        "weather" => H::Weather,
        "animatedTextures" => H::AnimatedTextures,
        "ditherCutoutMips" => H::DitherCutoutMips,
        "simpleDistantChunks" => H::SimpleDistantChunks,
        "simpleDistantDecorations" => H::SimpleDistantDecorations,
        "simpleDistantMobs" => H::SimpleDistantMobs,
        "presentMode" => H::PresentMode,
        "framePacing" => H::Pacing,
        "workers" => H::Workers,
        "parallelTick" => H::ParallelTick,
        "overlay" => H::Overlay,
        "resolutionScale" => H::ResolutionScale,
        "dynamicResolution" => H::DynamicResolution,
        "targetFps" => H::TargetFps,
        "fxaa" | "taa" | "msaa4x" => H::Antialiasing,
        "upscaling" => H::Upscaling,
        "upscalingSharpness" => H::UpscalingSharpness,
        "screenshotQuality" => H::ScreenshotQuality,
        "frameGeneration" => H::FrameGeneration,
        "hdr" => H::Hdr,
        "hdrPaperWhite" => H::HdrPaperWhite,
        "hdrPeak" => H::HdrPeak,
        "hdrBlackLevel" => H::HdrBlackLevel,
        "hdrUiNits" => H::HdrUiBrightness,
        "hdrColorBoost" => H::HdrColorBoost,
        "hdrLook" => H::HdrLook,
        "batteryMode" => H::BatteryMode,
        "shadowCache" => H::ShadowCache,
        "rayTracing" => H::RayTracing,
        "graphicsApi" => H::GraphicsApi,
        "batchTranslucent" => H::TranslucentBatching,
        _ => return None,
    })
}

/// Applies one `horizon-graphics.txt` key (`horizon-ctl options-set`) through the same side-effect
/// paths as the Graphics settings screen (`preset`, anti-aliasing/upscaling invariants, HDR and
/// graphics API hold clears, and marking `preset` custom when a preset-controlled setting changes).
pub fn set_key(s: &mut Settings, key: &str, value: &str) -> Result<(), String> {
    let invalid = || {
        format!(
            "unknown option {key}, or a value horizon-graphics.txt doesn't take; options-get lists options.txt's"
        )
    };
    // A `:` or a line break would make the line below another key's (`safeStart:x y` sets
    // `safeStart`), past these names.
    if key.contains([':', '\n', '\r'])
        || matches!(
            key,
            "hdrFailedStart" | "safeStart" | "watchdogApi" | "watchdogDriver" | "pickedShaderPack"
        )
    {
        return Err(invalid());
    }
    let line = format!("{key}:{value}");
    let text = s.horizon.serialize();
    // `Graphics::parse` clears `(fxaa, taa, upscaling)` when `msaa4x:true` is present; omit a
    // stale `msaa4x` when explicitly turning another AA or upscaling mode on.
    let drop_msaa = matches!((key, value), ("fxaa" | "taa", "true"))
        || (key == "upscaling" && value != "native");
    let others = text.lines().filter(|l| {
        l.split_once(':').is_none_or(|(k, _)| {
            let k = k.trim();
            k != key && !(drop_msaa && k == "msaa4x")
        })
    });
    let parsed = crate::graphics::Graphics::parse(
        &others.chain([line.as_str()]).collect::<Vec<_>>().join("\n"),
    );
    if !parsed.serialize().lines().any(|l| l == line) {
        return Err(invalid());
    }
    match key {
        "preset" => select_preset(s, parsed.preset),
        "fxaa" => {
            if parsed.fxaa {
                set_antialiasing(&mut s.horizon, true, false, false);
            } else {
                set_antialiasing(&mut s.horizon, false, parsed.taa, parsed.msaa4x);
            }
        }
        "taa" => {
            if parsed.taa {
                set_antialiasing(&mut s.horizon, false, true, false);
            } else {
                set_antialiasing(&mut s.horizon, parsed.fxaa, false, parsed.msaa4x);
            }
        }
        "msaa4x" => {
            if parsed.msaa4x {
                set_antialiasing(&mut s.horizon, false, false, true);
            } else {
                set_antialiasing(&mut s.horizon, parsed.fxaa, parsed.taa, false);
            }
        }
        "upscaling" => set_upscaling(&mut s.horizon, parsed.upscaling),
        "hdr" => set_hdr(&mut s.horizon, parsed.hdr),
        "graphicsApi" => set_graphics_api(s, parsed.api),
        _ => {
            // The screen's Workers slider goes past what the file takes (`max_workers` over
            // `Graphics::parse`'s 64): one option set leaves it as it is.
            // shortcut: workers is the one field the screen sets past parse's range; another
            // such field needs the same.
            let workers = s.horizon.workers;
            s.horizon = parsed;
            if key != "workers" {
                s.horizon.workers = workers;
            }
        }
    }
    if let Some(h) = graphics_key_item(key) {
        Item::Horizon(h).touched(s);
    }
    Ok(())
}

fn max_workers() -> u32 {
    horizon_threads::available_parallelism().map_or(8, |n| n.get() as u32)
}

impl Item {
    /// False for a setting whose system is not in Horizon yet (`Opt::available`).
    fn available(self) -> bool {
        !matches!(self, Item::Vanilla(o) if !o.available())
    }
    /// The player can still change this choice even when it has no effect.
    fn inactive(self, s: &Settings, out: &EffectiveOutput) -> Option<&'static str> {
        match self {
            Item::Horizon(H::DynamicResolution | H::TargetFps) if out.no_gpu_timer => {
                Some("Requires a GPU and graphics API with timing support.")
            }
            Item::Horizon(H::DynamicResolution | H::TargetFps)
                if s.horizon.resolution_scale >= 100 =>
            {
                Some("Set Resolution Scale below 100%.")
            }
            Item::Horizon(H::TargetFps) if !s.horizon.dynamic_resolution => {
                Some("Turn on Dynamic Resolution.")
            }
            Item::Horizon(H::UpscalingSharpness) if out.pack_lights && !out.pack_sharpens => {
                Some("Turn off shaders or use a pack that allows sharpening.")
            }
            Item::Horizon(H::UpscalingSharpness) if !s.horizon.taa => {
                Some("Set Anti-aliasing to TAA, then choose an Upscaling mode.")
            }
            Item::Horizon(H::UpscalingSharpness) if s.horizon.upscaling == Upscaling::Native => {
                Some("Choose an Upscaling mode other than Native.")
            }
            Item::Horizon(H::FarDetail) | Item::Extra(crate::extras::Item::LodZoomDetail)
                if s.horizon.lod_distance == 0 =>
            {
                Some("Turn up LOD Distance.")
            }
            Item::Horizon(H::ShadowCache) => {
                crate::shader_ui::shadow_cache_reason(out.cacheable_shadows)
            }
            _ => None,
        }
    }
    /// Why a control can't be used now: HDR needs a device that draws its frame
    /// (`EffectiveOutput::hdr_frame_supported`), its saved mode waiting for one that can; its
    /// On requires an offered output, while Auto can also be chosen on a reporting SDR
    /// display. Brightness controls need HDR output active; saved values wait for it. Translucent Batching switches where the device can batch
    /// (`graphics::translucent_batching_offered`), its saved value waiting for one that can,
    /// and GPU Culling only where it is offered (`graphics::gpu_culling_offer`), with the
    /// reason it isn't. Look has nothing to pick where the running shader pack lights the
    /// world, and UI Brightness nothing to change where HDR output shows a `shaders/` pack's
    /// picture, the HUD in it, at paper white.
    pub(crate) fn blocked(self, s: &Settings, out: &EffectiveOutput) -> Option<&'static str> {
        if !self.available() {
            return Some("This feature is not yet available in Horizon.");
        }
        match self {
            Item::Horizon(H::GreedyMeshing) if s.smooth_lighting || s.biome_blend != 0 => {
                Some("Requires Smooth Lighting: Off and Biome Blend: 0.")
            }
            Item::Horizon(
                H::Hdr
                | H::HdrCalibrate
                | H::HdrBlackLevel
                | H::HdrPeak
                | H::HdrPaperWhite
                | H::HdrUiBrightness
                | H::HdrColorBoost
                | H::HdrLook,
            ) if !out.hdr_frame_supported => Some("Your GPU or graphics API doesn't support it."),
            Item::Horizon(
                H::HdrCalibrate
                | H::HdrBlackLevel
                | H::HdrPeak
                | H::HdrPaperWhite
                | H::HdrUiBrightness
                | H::HdrColorBoost
                | H::HdrLook,
            ) if !out.hdr_offered() => Some("Your display or system doesn't offer HDR output."),
            Item::Horizon(
                H::HdrCalibrate
                | H::HdrBlackLevel
                | H::HdrPeak
                | H::HdrPaperWhite
                | H::HdrUiBrightness
                | H::HdrColorBoost
                | H::HdrLook,
            ) if !out.requests_hdr(s.horizon.hdr) => Some(if out.held {
                hdr_held(s)
            } else {
                "Turn HDR on to use it."
            }),
            // HDR output without the HUD's layer: a `shaders/` pack's frame (`FrameRequest`).
            Item::Horizon(H::HdrUiBrightness) if out.hdr_on() && !out.frame.hud_layer => {
                Some("The shader pack's picture is shown at Paper White.")
            }
            Item::Horizon(H::HdrColorBoost) if out.compositor_stretches() => {
                Some("In scRGB, your desktop's own color setting applies.")
            }
            Item::Horizon(H::HdrLook) if out.pack_lights => {
                Some(if out.hdr_on() && !out.frame.hud_layer {
                    "The shader pack's picture is shown at Paper White."
                } else {
                    "The shader pack lights the world. Pick it under Shaders."
                })
            }
            Item::Horizon(H::TranslucentBatching)
                if !crate::graphics::translucent_batching_offered() =>
            {
                Some("Your GPU or graphics API doesn't support it.")
            }
            Item::Horizon(H::EntityCullingPrecheck)
                if s.horizon.entity_culling != EntityCullingMode::Asynchronous =>
            {
                Some("Only applies to asynchronous entity culling.")
            }
            Item::Horizon(H::GpuCulling) => crate::graphics::gpu_culling_offer().reason(),
            // VideoSettingsScreen.tick: Max Anisotropy only works with Anisotropic filtering.
            Item::Vanilla(Opt::MaxAnisotropy) if s.file.int("textureFiltering") != 2 => {
                Some("Only with Anisotropic texture filtering.")
            }
            Item::Horizon(H::LeafCulling)
                if s.packs_override_leaves
                    .unwrap_or_else(|| !s.horizon.vanilla_models(&s.resource_packs)) =>
            {
                Some("Only with the default resource pack.")
            }
            _ => None,
        }
    }
    /// Compare editable settings to their defaults before formatting their values.
    fn advanced_changed(self, s: &Settings, defaults: &Settings) -> bool {
        let (g, d) = (&s.horizon, &defaults.horizon);
        match self {
            Item::Vanilla(Opt::ChunkBuilder) => {
                s.prioritize_chunk_updates != defaults.prioritize_chunk_updates
            }
            Item::Horizon(H::ChunkUpdates) => g.chunk_updates != d.chunk_updates,
            Item::Horizon(H::UploadBudget) => g.upload_budget_kib != d.upload_budget_kib,
            Item::Horizon(H::Workers) => g.workers != d.workers,
            Item::Horizon(H::GpuCulling) => g.gpu_culling != d.gpu_culling,
            Item::Horizon(H::EntityCullingPrecheck) => {
                g.entity_culling_precheck != d.entity_culling_precheck
            }
            Item::Horizon(H::LodDiskCache) => g.lod_disk_cache_mib != d.lod_disk_cache_mib,
            Item::Horizon(H::GraphicsApi) => g.api != d.api,
            Item::Horizon(H::TerrainPipeline) => g.terrain_pipeline != d.terrain_pipeline,
            _ => self.switch(s) != self.switch(defaults),
        }
    }
    /// Whether it has a default to say: a value of its own that doesn't name the others
    /// (the preset), nor what this display offers (the exclusive mode).
    fn has_default(self) -> bool {
        !matches!(
            self,
            Item::Horizon(H::Preset | H::HdrCalibrate | H::ShaderPacks)
                | Item::Vanilla(Opt::ExclusiveMode)
                | Item::Benchmark(_)
        )
    }
    /// A value stepped between `<` `>`: not a tick box, a slider or a press.
    fn steps(self, s: &Settings) -> bool {
        self.switch(s).is_none()
            && self.slider(s).is_none()
            && !matches!(
                self,
                Item::Horizon(H::HdrCalibrate | H::ShaderPacks) | Item::Benchmark(_)
            )
    }
    /// On/off settings and their value.
    pub fn switch(self, s: &Settings) -> Option<bool> {
        let g = &s.horizon;
        Some(match self {
            Item::Horizon(H::CaveCulling) => g.cave_culling,
            Item::Horizon(H::OpaqueIce) => g.opaque_ice,
            Item::Horizon(H::GreedyMeshing) => g.greedy_meshing,
            Item::Horizon(H::CacheShulkerBoxes) => g.cache_shulker_boxes,
            Item::Horizon(H::CacheSigns) => g.cache_signs,
            Item::Horizon(H::CacheDecoratedPots) => g.cache_decorated_pots,
            Item::Horizon(H::CacheBells) => g.cache_bells,
            Item::Horizon(H::CacheChests) => g.cache_chests,
            Item::Horizon(H::CacheBanners) => g.cache_banners,
            Item::Horizon(H::CacheCopperGolemStatues) => g.cache_copper_golem_statues,
            Item::Horizon(H::Sky) => g.sky,
            Item::Horizon(H::Fog) => g.fog,
            Item::Horizon(H::Weather) => g.weather,
            Item::Horizon(H::AnimatedTextures) => g.animated_textures,
            Item::Horizon(H::DynamicResolution) => g.dynamic_resolution,
            Item::Horizon(H::DitherCutoutMips) => g.dither_cutout_mips,
            Item::Horizon(H::BatteryMode) => g.battery,
            Item::Horizon(H::ShadowCache) => g.shadow_cache,
            Item::Horizon(H::TranslucentBatching) => {
                g.translucent_batching && crate::graphics::translucent_batching_offered()
            }
            Item::Vanilla(Opt::Vsync) => s.vsync,
            Item::Extra(e) => return e.switch(&s.extras),
            Item::Vanilla(Opt::SmoothLighting) => s.smooth_lighting,
            Item::Vanilla(Opt::EntityShadows) => s.entity_shadows,
            Item::Vanilla(Opt::Vignette) => s.vignette,
            Item::Vanilla(Opt::Autosave) => s.autosave_indicator,
            Item::Vanilla(Opt::CutoutLeaves) => s.cutout_leaves,
            Item::Vanilla(Opt::ImprovedTransparency) => s.improved_transparency,
            _ => return None,
        })
    }
    pub fn slider(self, s: &Settings) -> Option<f32> {
        match self {
            Item::Vanilla(o) => o.slider_position(s),
            Item::Horizon(h) => h.slider(s),
            Item::Extra(_) | Item::Benchmark(_) => None,
        }
    }
    pub fn label(self, s: &Settings, out: &EffectiveOutput) -> Text {
        match self {
            // Far terrain renames the row; its value stays vanilla's `options.chunks`.
            Item::Vanilla(Opt::RenderDistance) if s.horizon.lod_distance > 0 => {
                Text::option_name_value(
                    Text::literal(lang::get("Full Detail Distance")),
                    Text::tr("options.chunks", &[&s.render_distance]),
                )
            }
            Item::Vanilla(o) => o.label(s),
            Item::Horizon(h) => h.label(s, out),
            Item::Extra(e) => Text::option_name_value(
                Text::literal(e.caption_text()),
                Text::literal(e.value(&s.extras)),
            ),
            Item::Benchmark(_) => Text::literal(lang::get(benchmark::NAME)),
        }
    }
    pub fn set_slider(self, s: &mut Settings, v: f32, out: &EffectiveOutput) {
        if !self.available() || self.blocked(s, out).is_some() {
            return;
        }
        match self {
            // Options.applyGraphicsPreset, as Video Settings' slider does it.
            Item::Vanilla(o) => crate::options_ui::set_slider(o, s, v),
            Item::Horizon(h) => h.set_slider(s, v),
            Item::Extra(_) | Item::Benchmark(_) => return,
        }
        self.touched(s);
    }
    pub fn cycle(self, s: &mut Settings, back: bool, framebuffer: [i32; 2], out: &EffectiveOutput) {
        if !self.available() || self.blocked(s, out).is_some() {
            return;
        }
        match self {
            Item::Vanilla(o) => o.cycle(s, back, framebuffer),
            Item::Horizon(h) => h.cycle(s, back, out),
            Item::Extra(e) => e.cycle(&mut s.extras, back),
            Item::Benchmark(_) => return,
        }
        self.touched(s);
    }
    /// A preset no longer describes the settings once one of them changes.
    fn touched(self, s: &mut Settings) {
        let presetless = matches!(
            self,
            Item::Extra(_)
                | Item::Horizon(
                    H::Preset
                        | H::Window
                        | H::ResolutionScale
                        | H::DynamicResolution
                        | H::TargetFps
                        | H::Antialiasing
                        | H::Upscaling
                        | H::UpscalingSharpness
                        | H::Overlay
                        | H::ScreenshotQuality
                        | H::Pacing
                        | H::PresentMode
                        | H::SimpleDistantChunks
                        | H::Workers
                        | H::ParallelTick
                        | H::FrameGeneration
                        | H::BatteryMode
                        | H::ShadowCache
                        | H::RayTracing
                        | H::GraphicsApi
                        | H::TerrainPipeline
                        | H::TranslucentBatching
                        | H::SimpleDistantDecorations
                        | H::SimpleDistantMobs
                )
                | Item::Vanilla(
                    Opt::GuiScale
                        | Opt::ExclusiveMode
                        | Opt::Vsync
                        | Opt::MaxFps
                        | Opt::Gamma
                        | Opt::InactivityFps
                        | Opt::MenuBlur
                        | Opt::ChunkFade
                        | Opt::Vignette
                        | Opt::Autosave
                        | Opt::AttackIndicator
                        | Opt::BetterGrass
                )
        );
        if !presetless {
            s.horizon.preset = Preset::Custom;
        }
    }
    pub fn slider_steps(self) -> Option<u32> {
        match self {
            Item::Vanilla(o) => o.slider_steps(),
            Item::Horizon(h) => h.slider_steps(),
            Item::Extra(_) | Item::Benchmark(_) => None,
        }
    }
    pub fn step_slider(self, s: &mut Settings, forward: bool, width: f32, out: &EffectiveOutput) {
        if !self.available() || self.blocked(s, out).is_some() {
            return;
        }
        let Some(pos) = self.slider(s) else {
            return;
        };
        let next_pos = shell::slider_step(pos, self.slider_steps(), width, forward);
        self.set_slider(s, next_pos, out);
        self.touched(s);
    }
}

/// Whether a setting is on the screen now: Upscaling only while TAA is, which does it, and the
/// exclusive mode only where it applies.
fn shown(item: Item, s: &Settings) -> bool {
    match item {
        Item::Horizon(H::Upscaling) => s.horizon.taa,
        Item::Vanilla(Opt::ExclusiveMode) => Window::of(s) == Window::Exclusive,
        Item::Extra(crate::extras::Item::Fullbright) => !s.fullbright_held,
        _ => true,
    }
}
/// A control's label as its name and its value ("Render Distance" and "12 chunks").
fn parts(item: Item, s: &Settings, out: &EffectiveOutput) -> (String, Option<String>) {
    shell::name_and_value(&item.label(s, out).plain())
}

/// A setting's row: its control, what it does (and what its chosen value does), what it costs,
/// and why it can't be used now.
fn row(setting: Setting, s: &Settings, out: &EffectiveOutput) -> Row<Item> {
    let item = setting.item;
    let (name, value) = value(item, s, out);
    let blocked = item.blocked(s, out).map(|why| {
        let reason = lang::get(why);
        if item == Item::Horizon(H::EntityCullingPrecheck) {
            let page = lang::get(Page::Performance.name());
            let setting = lang::get("Entity Culling");
            format!("{reason} ({page} → {setting})")
        } else {
            reason
        }
    });
    let default = (blocked.is_none() && item.has_default())
        .then(|| DEFAULTS.with(|d| self::value(item, d, out).1));
    let about = lang::get(setting.text);
    let chosen = if item == Item::Horizon(H::GraphicsApi)
        && s.horizon.api == GraphicsApi::Auto
        && (!s.horizon.lost_drivers.is_empty() || s.horizon.watchdog_api.is_some())
        && let Some(api) = out.api
    {
        lang::tr("horizon.graphics.crash_switch", &[&api.label()])
    } else if item == Item::Vanilla(Opt::RenderDistance) && s.render_distance > 48 {
        lang::tr(MESH_MEMORY, &[&estimated_mesh_memory_gb(s.render_distance)])
    } else {
        lang::get(description(item, s, out, setting.text))
    };
    let mut row = Row {
        agent_id: match item {
            Item::Vanilla(opt) => opt.agent_id(),
            _ => None,
        },
        chosen: (chosen != about).then_some(chosen),
        ..Row::new(item, name, value)
            .about(about)
            .cost(setting.cost)
            .blocked(blocked)
            .inactive(item.inactive(s, out))
    };
    if let Some(value) = default {
        row.default = Row {
            value,
            ..Row::new(item, String::new(), Value::Note)
        }
        .value_text();
    }
    row
}
/// `item`'s name and its value, as its control shows it.
fn value(item: Item, s: &Settings, out: &EffectiveOutput) -> (String, Value) {
    let (name, value) = parts(item, s, out);
    let value = match (item.switch(s), item.slider(s)) {
        (Some(on), _) => Value::Switch(on),
        (None, Some(position)) => Value::Slider {
            position,
            steps: item.slider_steps(),
            text: value.unwrap_or_default(),
        },
        _ => value.map_or(Value::Press, Value::Choice),
    };
    (name, value)
}
thread_local! {
    /// What a fresh `options.txt` and `horizon-graphics.txt` have, for the strip to say.
    static DEFAULTS: Settings = Settings::default();
}
/// The presets side by side, each saying what it sets the costliest options to.
fn preset_segments(s: &Settings, out: &EffectiveOutput) -> Segments {
    const SHOWN: [Item; 5] = [
        Item::Vanilla(Opt::RenderDistance),
        Item::Horizon(H::LodDistance),
        Item::Vanilla(Opt::Clouds),
        Item::Vanilla(Opt::Particles),
        Item::Vanilla(Opt::EntityDistance),
    ];
    let choices = PRESETS.map(|preset| {
        let mut set = s.clone();
        select_preset(&mut set, preset);
        let about = SHOWN.map(|item| item.label(&set, out).plain()).join(", ");
        (lang::get(preset.label()), about)
    });
    Segments {
        choices: choices.into(),
        picked: PRESETS.iter().position(|&p| p == s.horizon.preset),
    }
}
/// The rows that show every choice side by side, and those choices: the preset, the GUI scales this
/// window has room for (Auto first) and the window.
fn segments(
    item: Item,
    s: &Settings,
    framebuffer: [i32; 2],
    out: &EffectiveOutput,
) -> Option<Segments> {
    match item {
        Item::Horizon(H::Preset) => Some(preset_segments(s, out)),
        Item::Horizon(H::Window) => Some(Segments {
            choices: Window::ALL
                .map(|w| (lang::get(w.label()), lang::get(w.about())))
                .into(),
            picked: Window::ALL.iter().position(|&w| w == Window::of(s)),
        }),
        Item::Vanilla(Opt::GuiScale) => {
            let max = crate::window::calculate_scale(framebuffer, 0, s.force_unicode) as u32;
            let choices = (0..=max).map(|scale| match scale {
                0 => Text::tr("options.guiScale.auto", &[]).plain(),
                n => n.to_string(),
            });
            let about = lang::get("Size of menus and the HUD.");
            Some(Segments {
                choices: choices.map(|c| (c, about.clone())).collect(),
                picked: (s.gui_scale <= max).then_some(s.gui_scale as usize),
            })
        }
        _ => None,
    }
}
/// The presets to pick; Custom is what any other mix is.
const PRESETS: [Preset; 5] = [
    Preset::FullPerformance,
    Preset::Performance,
    Preset::Balanced,
    Preset::Quality,
    Preset::Ultra,
];

/// The vanilla rows `options.txt` keeps as it read them, not in `Settings`' own fields.
const FILE_KEYS: [&str; 3] = [
    "exclusiveFullscreen",
    "textureFiltering",
    "maxAnisotropyBit",
];

/// What the screen's rows read from the settings: what its rows change,
/// and what changes beside the screen (fullscreen, the language, the display's modes). A test
/// changes every row and checks this reads the change.
fn read(s: &Settings) -> impl std::fmt::Debug + '_ {
    let distances = (
        s.render_distance,
        s.simulation_distance,
        s.cloud_range,
        s.weather_radius,
        s.entity_distance,
        s.biome_blend,
    );
    let frames = (
        s.gamma,
        s.gui_scale,
        s.vsync,
        s.max_fps,
        &s.inactivity_fps_limit,
        s.menu_blur,
        s.chunk_fade,
        s.prioritize_chunk_updates,
    );
    let picture = (
        s.attack_indicator,
        s.autosave_indicator,
        &s.clouds,
        s.particles,
        s.smooth_lighting,
        s.entity_shadows,
        s.vignette,
        s.mipmap_levels,
        s.cutout_leaves,
        s.improved_transparency,
        &s.graphics_preset,
        s.better_grass_mode(),
    );
    let window = (
        s.fullscreen,
        &s.video_modes,
        &s.file.fullscreen_resolution,
        FILE_KEYS.map(|key| s.file.get(key)),
        &s.language,
        s.force_unicode,
    );
    (&s.horizon, &s.extras, distances, frames, picture, window)
}

/// Horizon's graphics screen on the settings shell (`settings_shell`): its pages and rows from
/// [`rows`], and what pressing them does.
#[derive(Default)]
pub struct GraphicsScreen {
    /// The window's size in pixels, which a vanilla row's step can need (the fullscreen
    /// resolution) and the GUI scales to pick from do: the options screen sets it before each
    /// input and draw.
    pub(crate) framebuffer: [i32; 2],
    /// The output of the renderer the settings are drawn for (`OptionsUi::draw_background`), handed in
    /// each time the screen is reached.
    pub(crate) output: EffectiveOutput,
    pub(crate) benchmark: Option<std::sync::Arc<BenchmarkView>>,
}

impl Screen for GraphicsScreen {
    type Page = Page;
    type Row = Item;
    fn title(&self) -> &'static str {
        TITLE
    }
    /// The rows read the settings, and what the device and display offer.
    fn stamp(&self, s: &Settings) -> u64 {
        use crate::graphics as g;
        let offers = (
            self.output,
            g::translucent_batching_offered(),
            g::gpu_culling_offer(),
            g::mesh_pipeline_offer(),
            g::mesh_pipeline_auto_pick(),
            // What the OS reports, not whether it reports something: a reason that changes without a
            // moment of nothing (the saver, then the CPU's heat) has to rebuild the sheets too.
            os_limit(),
        );
        shell::stamp_of(&(
            read(s),
            s.fullbright_held,
            &s.running_pack,
            s.packs_override_leaves,
            offers,
            self.framebuffer,
            self.benchmark.as_ref().map(std::sync::Arc::as_ptr),
        ))
    }
    fn sheets(&self, s: &Settings) -> Vec<Sheet<Page, Item>> {
        let sheet = |(page, groups): (Page, Vec<(&'static str, Vec<Setting>)>)| {
            let groups: Vec<_> = groups
                .into_iter()
                .map(|(name, settings)| Group {
                    name,
                    rows: settings
                        .into_iter()
                        .filter(|r| shown(r.item, s))
                        .map(|r| Row {
                            segments: segments(r.item, s, self.framebuffer, &self.output),
                            ..row(r, s, &self.output)
                        })
                        .collect(),
                })
                .collect();
            Sheet {
                id: page,
                name: page.title(&groups, s),
                about: lang::get(page.about()),
                // What the machine is doing is no setting of this screen: when the OS itself limits
                // the machine, the page that sells power use says what, before the player blames a
                // switch for it.
                warning: (page == Page::Performance)
                    .then(os_limit)
                    .flatten()
                    .map(lang::get),
                groups,
                listed: true,
                heading: None,
            }
        };
        rows()
            .into_iter()
            .map(sheet)
            .chain(self.benchmark.iter().map(benchmark::sheet))
            .collect()
    }
    fn press(&mut self, s: &mut Settings, item: Item, back: bool) -> Vec<Output> {
        match item {
            Item::Benchmark(BenchmarkRow::Action(action)) => {
                vec![Output::Event(Event::GraphicsBenchmark(action))]
            }
            Item::Benchmark(_) => Vec::new(),
            Item::Horizon(H::HdrCalibrate) if setup(s, &self.output) == Setup::Changed => {
                s.horizon.hdr_peak = 0;
                s.horizon.hdr_paper_white = 0;
                vec![Output::Event(Event::Changed)]
            }
            Item::Horizon(H::HdrCalibrate) => vec![Output::Push(OptionsPage::HdrCalibration)],
            // The list of either kind, as the Shaders page opens it from anywhere.
            Item::Horizon(H::ShaderPacks) => {
                s.shader_options = None;
                vec![
                    Output::Event(Event::ListShaderPacks),
                    Output::Event(Event::OpenShaderOptions),
                    Output::Push(OptionsPage::ShaderPacks),
                ]
            }
            _ => {
                item.cycle(s, back, self.framebuffer, &self.output);
                vec![Output::Event(Event::Changed)]
            }
        }
    }
    fn pick(&mut self, s: &mut Settings, item: Item, index: usize) -> Vec<Output> {
        match item {
            Item::Horizon(H::Preset) => select_preset(s, PRESETS[index]),
            Item::Horizon(H::Window) => Window::ALL[index].set(s),
            Item::Vanilla(Opt::GuiScale) => s.gui_scale = index as u32,
            _ => {}
        }
        vec![Output::Event(Event::Changed)]
    }
    fn slide(&mut self, s: &mut Settings, item: Item, position: f32) {
        item.set_slider(s, position, &self.output);
    }
    /// With the "Scroll wheel changes settings" extra, the wheel steps a value between `<` `>`
    /// (up goes back); a slider and a tick box leave it to scroll the list.
    fn wheel_step(&mut self, s: &mut Settings, item: Item, back: bool) -> Option<Vec<Output>> {
        item.steps(s).then(|| {
            item.cycle(s, back, self.framebuffer, &self.output);
            vec![
                Output::Event(Event::ButtonClick),
                Output::Event(Event::Changed),
            ]
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        bundled_text::bundled,
        graphics_style as style,
        hud::{HudAtlas, HudBatch},
        settings_shell::{Columns, Hosted, Shell, Target},
    };
    use winit::keyboard::KeyCode as K;

    pub(super) const SIZE: (f32, f32) = (640.0, 360.0);
    pub(super) const FB: [i32; 2] = [1920, 1080];
    pub(super) const CLICK: Output = Output::Event(Event::ButtonClick);
    pub(super) const CHANGED: Output = Output::Event(Event::Changed);
    pub(super) const DRAGGED: Output = Output::Event(Event::SliderDrag);
    /// A renderer whose destination offers nothing and whose display reports nothing.
    pub(super) const NONE: EffectiveOutput = EffectiveOutput::NONE;

    pub(super) type Ui = Shell<GraphicsScreen>;
    pub(super) fn ui() -> Ui {
        let mut ui = Ui::default();
        ui.screen.framebuffer = FB;
        ui
    }
    /// What a window's renderer shows the screen when its display offers HDR output (`hdr`)
    /// and reports `system` HDR, at 400/1000 nits.
    pub(super) fn offering(hdr: bool, system: Option<bool>) -> EffectiveOutput {
        use crate::gfx::{HdrOutput, output::tests};
        let (caps, reading) = tests::window(hdr.then_some(HdrOutput::Pq), system);
        tests::snapshot(
            &crate::graphics::Graphics::default(),
            Default::default(),
            caps,
            reading,
        )
    }
    fn items() -> Vec<(Page, Item)> {
        rows()
            .into_iter()
            .flat_map(|(page, groups)| {
                groups
                    .into_iter()
                    .flat_map(|(_, rows)| rows)
                    .map(move |r| (page, r.item))
            })
            .collect()
    }
    /// Where `item`'s row is on screen now (its page open and the list scrolled to it first).
    pub(super) fn row(ui: &mut Ui, s: &Settings, item: Item) -> [f32; 4] {
        ui.show(items().into_iter().find(|(_, i)| *i == item).unwrap().0);
        let (_, y) = ui.point_at(s, SIZE, item);
        let cols = Columns::of(SIZE.0, SIZE.1);
        [cols.list_x, y - style::ROW / 2.0, cols.list_w, style::ROW]
    }
    pub(super) fn press(ui: &mut Ui, s: &mut Settings, at: (f32, f32)) -> Vec<Output> {
        ui.click(s, at, SIZE, false, false, false)
    }
    fn press_shift(ui: &mut Ui, s: &mut Settings, at: (f32, f32), shift: bool) -> Vec<Output> {
        ui.click(s, at, SIZE, false, false, shift)
    }
    fn key(ui: &mut Ui, s: &mut Settings, key: K) -> Vec<Output> {
        ui.key(s, key, None, false, SIZE)
    }
    fn focus_on(ui: &mut Ui, item: Item) {
        ui.set_focus(Some(Target::Row(item)));
    }

    fn advanced_title(s: &Settings) -> String {
        GraphicsScreen::default()
            .sheets(s)
            .into_iter()
            .find(|page| page.id == Page::Advanced)
            .unwrap()
            .name
    }

    #[test]
    fn advanced_counts_only_changes_the_player_can_edit() {
        let mut s = Settings::default();
        s.horizon.entity_culling_precheck = 0;
        s.horizon.entity_culling = EntityCullingMode::Synchronous;
        assert_eq!(advanced_title(&s), "Advanced");
        s.horizon.entity_culling = EntityCullingMode::Asynchronous;
        assert_eq!(advanced_title(&s), "Advanced: 1 changed");
    }

    #[test]
    fn advanced_counts_saved_changes_and_opens_from_its_narrated_tab() {
        use crate::widgets;
        let mut s = Settings::default();
        let mut ui = ui();
        let mut batch = HudBatch::scratch([1200, 1000]);
        let size = (batch.width, batch.height);
        let upload = Item::Horizon(H::UploadBudget);
        assert!(!ui.listed(&s, size).iter().any(|(_, id)| *id == upload));
        s.horizon.entity_culling = EntityCullingMode::Asynchronous;
        let mut tab = |s: &Settings, expected: &str| {
            widgets::set_narrating(true);
            widgets::begin_screen(|| widgets::ScreenInfo::new("video", "Video"));
            ui.draw_test_frame(
                s,
                &mut batch,
                &crate::hud::test_atlas(),
                (-1.0, -1.0),
                true,
                None,
                &mut |_, _| {},
            );
            widgets::end_frame(widgets::generation() + 1);
            let narration = widgets::take_last_narration();
            widgets::set_narrating(false);
            let button = narration
                .items
                .iter()
                .find(|n| {
                    matches!(&n.what, widgets::What::Button { message, active: true }
                    if message == expected)
                })
                .unwrap_or_else(|| panic!("missing narrated tab {expected}"));
            assert!(
                widgets::last_targets()
                    .iter()
                    .any(|t| t.rect == button.rect)
            );
            button.rect
        };
        tab(&s, "Advanced");
        s.horizon.entity_culling_precheck = 0;
        tab(&s, "Advanced: 1 changed");
        s.horizon.upload_budget_kib = 4096;
        let [x, y, ..] = tab(&s, "Advanced: 2 changed");
        assert_eq!(
            ui.click(&mut s, (x + 2.0, y + 2.0), size, false, false, false),
            [CLICK]
        );
        assert!(ui.listed(&s, size).contains(&(Page::Advanced, upload)));
        assert_eq!(s.horizon.upload_budget_kib, 4096);
    }

    #[test]
    fn search_reveals_advanced_from_general() {
        let s = Settings::default();
        let mut ui = ui();
        ui.set_search("upload budget");
        assert_eq!(
            ui.listed(&s, SIZE),
            [(Page::Advanced, Item::Horizon(H::UploadBudget))]
        );
        assert_eq!(ui.current_page(&s, SIZE), Some(Page::Advanced));
    }

    #[test]
    fn one_screen_holds_every_video_setting_once_with_a_short_description() {
        let all = items();
        for (i, (_, item)) in all.iter().enumerate() {
            assert!(!all[..i].iter().any(|(_, x)| x == item), "{item:?} twice");
        }
        // Vanilla's Video Settings options are here beside Horizon's.
        for opt in [
            Opt::RenderDistance,
            Opt::Vsync,
            Opt::GuiScale,
            Opt::Clouds,
            Opt::Mipmaps,
        ] {
            assert!(all.iter().any(|(_, i)| *i == Item::Vanilla(opt)), "{opt:?}");
        }
        // The benchmark is an optional live sheet, not a collection of settings.
        for page in Page::ALL
            .into_iter()
            .filter(|page| *page != Page::Benchmark)
        {
            assert!(all.iter().any(|(p, _)| *p == page), "{page:?} is empty");
        }
        for (_, groups) in rows() {
            for r in groups.into_iter().flat_map(|(_, rows)| rows) {
                assert!(!r.text.is_empty() && r.text.len() < 80, "{:?}", r.item);
            }
        }
    }

    #[test]
    fn a_picked_page_shows_alone_in_its_groups_from_the_top() {
        let mut s = Settings::default();
        let mut ui = ui();
        let settings = |ui: &mut Ui, s: &Settings| {
            let (lines, _) = ui.lines_at(s, SIZE);
            assert!(
                lines[0].group.is_some(),
                "the list starts at a group's name"
            );
            ui.listed(s, SIZE)
        };
        // Upscaling shows only with TAA, off by default, and the exclusive mode only in exclusive
        // fullscreen.
        let on = |page| -> Vec<(Page, Item)> {
            items()
                .into_iter()
                .filter(|(p, i)| {
                    let hidden = [
                        Item::Horizon(H::Upscaling),
                        Item::Vanilla(Opt::ExclusiveMode),
                    ];
                    *p == page && !hidden.contains(i)
                })
                .collect()
        };
        assert_eq!(settings(&mut ui, &s), on(Page::General));
        ui.scroll(&s, SIZE, -3.0);
        assert!(ui.scroll_amount() > 0.0);
        let [x, y, w, h] = Columns::of(SIZE.0, SIZE.1).page(1);
        assert_eq!(press(&mut ui, &mut s, (x + w / 2.0, y + h / 2.0)), [CLICK]);
        assert_eq!(settings(&mut ui, &s), on(Page::Display));
        assert_eq!(ui.scroll_amount(), 0.0);
        assert_eq!(ui.current_page(&s, SIZE), Some(Page::Display));
        // Groups sit apart: each name follows the gap under the panel before it.
        let (lines, _) = ui.lines_at(&s, SIZE);
        let names: Vec<_> = lines.iter().filter(|l| l.group.is_some()).collect();
        assert!(names.len() > 1);
        for pair in names.windows(2) {
            let (_, panel) = pair[0].group.unwrap();
            assert_eq!(
                pair[1].y,
                pair[0].y + style::GROUP_ROW + panel + style::GROUP_GAP
            );
        }
        // Opened at a page (Advanced..., the HDR key), it shows that page.
        let mut ui = Ui::default();
        ui.show(Page::Hdr);
        assert_eq!(settings(&mut ui, &s), on(Page::Hdr));
    }

    #[test]
    fn a_720p_window_keeps_the_page_list_the_buttons_and_five_rows() {
        // 1280x720 at GUI scale 3.
        let size = (427.0, 240.0);
        let mut s = Settings::default();
        let mut ui = ui();
        ui.screen.benchmark = Some(
            BenchmarkView {
                can_start: true,
                ..BenchmarkView::default()
            }
            .into(),
        );
        let cols = Columns::of(size.0, size.1);
        assert!((cols.bottom - cols.top) / style::ROW >= 5.0);
        let [x, y, w, h] = cols.page(Page::ALL.len() - 1);
        assert!(y >= 0.0 && x + w <= size.0);
        // Done stays clear of the page list.
        assert!(cols.button(0)[1] >= y + h);
        ui.click(
            &mut s,
            (x + w / 2.0, y + h / 2.0),
            size,
            false,
            false,
            false,
        );
        assert_eq!(ui.current_page(&s, size), Some(Page::Benchmark));
        assert!(ui.listed(&s, size).contains(&(
            Page::Benchmark,
            Item::Benchmark(BenchmarkRow::Action(BenchmarkAction::Quick)),
        )));
    }

    #[test]
    fn the_search_filters_as_you_type_and_drops_pages_left_empty() {
        let mut s = Settings::default();
        let mut ui = ui();
        let cols = Columns::of(SIZE.0, SIZE.1);
        let all = ui.listed(&s, SIZE);
        assert!(all.iter().all(|(page, _)| *page == Page::General));
        let [x, y, ..] = cols.search();
        press(&mut ui, &mut s, (x + 4.0, y + 4.0));
        assert!(ui.typing());
        for c in ["c", "l", "o", "u", "d"] {
            ui.key(&mut s, K::KeyA, Some(c), false, SIZE);
        }
        let found = ui.listed(&s, SIZE);
        assert_eq!(
            found,
            [
                (Page::Quality, Item::Vanilla(Opt::Clouds)),
                (Page::Quality, Item::Vanilla(Opt::CloudRange))
            ]
        );
        // Words of a description find it too.
        ui.set_search("tearing");
        let found = ui.listed(&s, SIZE);
        assert!(found.iter().any(|(_, i)| *i == Item::Vanilla(Opt::Vsync)));
        ui.set_search("preset");
        let found = ui.listed(&s, SIZE);
        let general = |item| (Page::General, item);
        assert!(found.contains(&general(Item::Horizon(H::Preset))));
        // The window choice answers what vanilla calls it.
        ui.set_search("fullscreen");
        assert_eq!(ui.listed(&s, SIZE), [general(Item::Horizon(H::Window))]);
        ui.set_search("hdr");
        let hdr = Page::ALL
            .iter()
            .position(|page| *page == Page::Hdr)
            .unwrap();
        let [x, y, w, h] = cols.page(hdr);
        press(&mut ui, &mut s, (x + w / 2.0, y + h / 2.0));
        assert_eq!(ui.current_page(&s, SIZE), Some(Page::Hdr));
        let [x, y, ..] = cols.clear();
        assert_eq!(press(&mut ui, &mut s, (x + 2.0, y + 2.0)), [CLICK]);
        // The clear button leaves the page picked meanwhile open, alone, from the top.
        let listed = ui.listed(&s, SIZE);
        assert!(listed.len() < items().len() && listed.iter().all(|(p, _)| *p == Page::Hdr));
        assert_eq!(ui.scroll_amount(), 0.0);
        assert_eq!(ui.current_page(&s, SIZE), Some(Page::Hdr));
    }

    #[test]
    fn a_slider_takes_a_press_on_its_track_and_its_click_plays_on_release() {
        let mut s = Settings::default();
        let mut ui = ui();
        s.horizon.chunk_updates = 16;
        let r = row(&mut ui, &s, Item::Horizon(H::ChunkUpdates));
        let (tx, tw) = Columns::of(SIZE.0, SIZE.1).track();
        // On its name: focused, unchanged.
        assert!(press(&mut ui, &mut s, (r[0] + 4.0, r[1] + 4.0)).is_empty());
        assert_eq!(s.horizon.chunk_updates, 16);
        assert!(ui.changes_value());
        assert!(ui.release().is_none());
        // At the track's end: the most, then dragged to its start.
        assert_eq!(press(&mut ui, &mut s, (tx + tw, r[1] + 4.0)), [DRAGGED]);
        assert_eq!(H::ChunkUpdates.slider(&s), Some(1.0));
        assert_eq!(
            ui.click(&mut s, (-100.0, -100.0), SIZE, true, false, false),
            [DRAGGED]
        );
        assert_eq!(H::ChunkUpdates.slider(&s), Some(0.0));
        assert!(ui.release().is_some());
        assert!(ui.release().is_none());
    }

    #[test]
    fn the_scrollbar_can_be_held_and_dragged() {
        // #3552: AbstractScrollArea.updateScrolling holds the scrollbar on a press over its
        // column, mouseDragged moves the list with the pointer, onRelease lets go.
        let mut s = Settings::default();
        let mut ui = ui();
        let cols = Columns::of(SIZE.0, SIZE.1);
        let (_, content) = ui.lines_at(&s, SIZE);
        let x = cols.bar_x() + 2.0;
        let drag =
            |ui: &mut Ui, s: &mut Settings, y, drag| ui.click(s, (x, y), SIZE, drag, false, false);
        assert!(drag(&mut ui, &mut s, cols.top + 5.0, false).is_empty());
        drag(&mut ui, &mut s, cols.top + 15.0, true);
        assert!(ui.scroll_amount() > 0.0);
        drag(&mut ui, &mut s, cols.bottom + 50.0, true);
        assert_eq!(ui.scroll_amount(), content - (cols.bottom - cols.top));
        drag(&mut ui, &mut s, cols.top - 50.0, true);
        assert_eq!(ui.scroll_amount(), 0.0);
        assert!(ui.release().is_none());
        drag(&mut ui, &mut s, cols.bottom + 50.0, true);
        assert_eq!(ui.scroll_amount(), 0.0);
    }

    #[test]
    fn a_held_scroller_lets_go_when_the_window_gets_too_short_for_it() {
        let mut s = Settings::default();
        let mut ui = ui();
        let cols = Columns::of(SIZE.0, SIZE.1);
        let x = cols.bar_x() + 2.0;
        ui.click(&mut s, (x, cols.top + 5.0), SIZE, false, false, false);
        assert!(ui.scroller_held());
        // A 130-high GUI leaves the list under the 40 px the scroller's thumb needs.
        let short = (SIZE.0, 130.0);
        assert!(!Columns::of(short.0, short.1).scrolls());
        assert!(
            ui.click(&mut s, (x, 80.0), short, true, false, false)
                .is_empty()
        );
        assert!(!ui.scroller_held());
    }

    /// The rows only vanilla's Video Settings had work here as they do there: Max Anisotropy waits
    /// for Anisotropic filtering.
    #[test]
    fn vanilla_video_rows_work_on_the_graphics_screen() {
        let mut s = Settings::default();
        let anisotropy = Item::Vanilla(Opt::MaxAnisotropy);
        let filtering = Item::Vanilla(Opt::TextureFiltering);
        while s.file.int("textureFiltering") == 2 {
            filtering.cycle(&mut s, false, FB, &NONE);
        }
        assert!(anisotropy.blocked(&s, &NONE).is_some());
        while s.file.int("textureFiltering") != 2 {
            filtering.cycle(&mut s, false, FB, &NONE);
        }
        assert!(anisotropy.blocked(&s, &NONE).is_none());
        // The graphics extras switch their own setting.
        let lights = Item::Extra(crate::extras::Item::DynamicLights);
        lights.cycle(&mut s, false, FB, &NONE);
        assert!(s.extras.dynamic_lights);
        assert_eq!(lights.switch(&s), Some(true));
    }

    /// One row steps through vanilla's two fullscreen switches, and shows the exclusive mode only
    /// where it applies.
    #[test]
    fn the_window_row_sets_both_of_vanillas_fullscreen_options() {
        let mut s = Settings::default();
        let mode = Item::Vanilla(Opt::ExclusiveMode);
        let reads = |s: &Settings| (s.fullscreen, s.file.bool("exclusiveFullscreen"));
        for (fullscreen, exclusive) in [(true, false), (true, true), (false, true), (true, false)] {
            Item::Horizon(H::Window).cycle(&mut s, false, FB, &NONE);
            assert_eq!(reads(&s), (fullscreen, exclusive));
            assert_eq!(shown(mode, &s), fullscreen && exclusive);
        }
    }

    #[test]
    fn a_press_on_a_preset_a_gui_scale_or_a_window_picks_it() {
        let atlas = crate::hud::test_atlas();
        let mut s = Settings::default();
        let mut ui = ui();
        let mut batch = HudBatch::scratch([2560, 960]);
        let size = (batch.width, batch.height);
        let mut widget = |ui: &mut Ui, s: &Settings, label: &str| {
            ui.draw_test_frame(
                s,
                &mut batch,
                &atlas,
                (0.0, 0.0),
                true,
                None,
                &mut |_, _| {},
            );
            crate::widgets::end_frame(crate::widgets::generation() + 1);
            let labelled = crate::widgets::last_labelled();
            let found = labelled.iter().find(|w| w.label == label);
            found.map(|w| (w.x + w.w / 2.0, w.y + w.h / 2.0))
        };
        let ultra = widget(&mut ui, &s, "Preset: Ultra").expect("every preset shows");
        let pressed = ui.click(&mut s, ultra, size, false, false, false);
        assert_eq!(pressed, [CLICK, CHANGED]);
        assert_eq!((s.horizon.preset, s.render_distance), (Preset::Ultra, 24));
        // 2560x960 has room for GUI scales up to 4 (240 GUI pixels high each).
        let scales = segments(Item::Vanilla(Opt::GuiScale), &s, [2560, 960], &NONE).unwrap();
        assert_eq!((scales.choices.len(), scales.picked), (5, Some(0)));
        ui.screen.pick(&mut s, Item::Vanilla(Opt::GuiScale), 3);
        assert_eq!((s.gui_scale, s.horizon.preset), (3, Preset::Ultra));
        ui.screen.pick(&mut s, Item::Horizon(H::Window), 1);
        assert!(s.fullscreen && !s.file.bool("exclusiveFullscreen"));
    }

    #[test]
    fn the_wheel_scrolls_and_stops_at_both_ends_without_changing_values() {
        let mut s = Settings::default();
        let mut ui = ui();
        s.gamma = 0.25;
        let gamma = row(&mut ui, &s, Item::Vanilla(Opt::Gamma));
        // A slider being changed doesn't take the wheel either: a controller scrolls with it.
        press(&mut ui, &mut s, (gamma[0] + 4.0, gamma[1] + 4.0));
        assert!(ui.changes_value());
        let before = ui.scroll_amount();
        ui.scroll(&s, SIZE, -1.0);
        assert_eq!(ui.scroll_amount(), before + 18.0);
        assert_eq!(s.gamma, 0.25);
        let cols = Columns::of(SIZE.0, SIZE.1);
        let (_, content) = ui.lines_at(&s, SIZE);
        ui.scroll(&s, SIZE, -1000.0);
        assert_eq!(ui.scroll_amount(), content - (cols.bottom - cols.top));
        ui.scroll(&s, SIZE, 1000.0);
        assert_eq!(ui.scroll_amount(), 0.0);
    }

    #[test]
    fn a_hovered_value_takes_the_wheel_only_with_the_extra_on() {
        let mut s = Settings::default();
        let mut ui = ui();
        let item = Item::Vanilla(Opt::AttackIndicator);
        let r = row(&mut ui, &s, item);
        let before = format!("{s:?}");
        let outputs = ui.wheel(&mut s, SIZE, (r[0] + 4.0, r[1] + 4.0), -1.0);
        assert_eq!(format!("{s:?}"), before, "the hovered value stays put");
        assert!(outputs.is_empty());

        s.extras.wheel_cycles_settings = true;
        let r = row(&mut ui, &s, item);
        let before = format!("{s:?}");
        let outputs = ui.wheel(&mut s, SIZE, (r[0] + 4.0, r[1] + 4.0), -1.0);
        assert_ne!(format!("{s:?}"), before, "the hovered value steps");
        assert_eq!(outputs, [CLICK, CHANGED]);
        // A tick box leaves it to scroll the list.
        let vsync = row(&mut ui, &s, Item::Vanilla(Opt::Vsync));
        let before = s.vsync;
        assert!(
            ui.wheel(&mut s, SIZE, (vsync[0] + 4.0, vsync[1] + 4.0), -1.0)
                .is_empty()
        );
        assert_eq!(s.vsync, before);
    }

    #[test]
    fn the_arrows_move_between_rows_in_view_and_over_to_the_page_list() {
        let mut s = Settings::default();
        let mut ui = ui();
        // General's last row, against the bottom of the view, then Up: the row over it.
        let last = Item::Vanilla(Opt::Vsync);
        row(&mut ui, &s, last);
        focus_on(&mut ui, last);
        key(&mut ui, &mut s, K::ArrowUp);
        let over = Item::Vanilla(Opt::MaxFps);
        assert_eq!(ui.focused_row(), Some(over));
        assert!(ui.in_view(&s, SIZE, over));
        // Left leaves the plate.
        key(&mut ui, &mut s, K::ArrowLeft);
        assert_eq!(ui.focused_row(), None, "{:?}", ui.focused());
        // Up from Done: the page list's last page.
        ui.set_focus(Some(Target::Done));
        key(&mut ui, &mut s, K::ArrowUp);
        assert_eq!(ui.focused(), Some(Target::Page(Page::Hdr)));
        // Its row wheeled far out of view: Down takes the first row in view, as it is.
        focus_on(&mut ui, Item::Horizon(H::Preset));
        ui.scroll(&s, SIZE, -1000.0);
        let before = ui.scroll_amount();
        assert!(before > 0.0);
        key(&mut ui, &mut s, K::ArrowDown);
        let item = ui.focused_row().unwrap();
        assert!(ui.in_view(&s, SIZE, item), "{item:?}");
        assert_eq!(ui.scroll_amount(), before);
    }

    #[test]
    fn the_keyboard_tabs_through_settings_and_steps_sliders() {
        let mut s = Settings::default();
        let mut ui = ui();
        s.horizon.chunk_updates = 10;
        let tab_to = |ui: &mut Ui, s: &mut Settings, target| {
            (0..40).any(|_| {
                key(ui, s, K::Tab);
                ui.focused() == Some(target)
            })
        };
        // Tab reaches the page list; Enter opens Advanced and Tab goes on into it.
        assert!(tab_to(&mut ui, &mut s, Target::Page(Page::Advanced)));
        assert_eq!(key(&mut ui, &mut s, K::Enter), [CLICK]);
        let chunk_updates = Item::Horizon(H::ChunkUpdates);
        assert!(tab_to(&mut ui, &mut s, Target::Row(chunk_updates)) && ui.changes_value());
        // Tab scrolled its row into view.
        assert!(ui.in_view(&s, SIZE, chunk_updates));
        assert_eq!(key(&mut ui, &mut s, K::ArrowRight), [DRAGGED]);
        assert_eq!(s.horizon.chunk_updates, 11);
        key(&mut ui, &mut s, K::ArrowLeft);
        assert_eq!(s.horizon.chunk_updates, 10);
        // Space lets go of the value: the arrows move the focus again.
        key(&mut ui, &mut s, K::Space);
        assert!(!ui.changes_value());
        key(&mut ui, &mut s, K::ArrowDown);
        assert_eq!(ui.focused_row(), Some(Item::Horizon(H::UploadBudget)));
        // Enter presses a switch; Escape leaves.
        row(&mut ui, &s, Item::Horizon(H::Fog));
        focus_on(&mut ui, Item::Horizon(H::Fog));
        assert_eq!(key(&mut ui, &mut s, K::Enter), [CLICK, CHANGED]);
        assert!(!s.horizon.fog);
        assert_eq!(key(&mut ui, &mut s, K::Escape), [Output::Done]);
    }

    /// On another's server Fullbright's row is gone and the screen draws again; its choice is
    /// kept for the next world that allows it (#3823).
    #[test]
    fn fullbright_row_is_hidden_while_held_and_keeps_its_choice() {
        let mut s = Settings::default();
        s.extras.fullbright = true;
        let screen = GraphicsScreen::default();
        let listed = |s: &Settings, item| {
            let sheets = screen.sheets(s);
            let groups = sheets.into_iter().flat_map(|sheet| sheet.groups);
            groups.flat_map(|group| group.rows).any(|r| r.id == item)
        };
        let fullbright = Item::Extra(crate::extras::Item::Fullbright);
        let lights = Item::Extra(crate::extras::Item::DynamicLights);
        assert!(listed(&s, fullbright));
        let free = screen.stamp(&s);
        s.fullbright_held = true;
        assert!(!listed(&s, fullbright));
        assert!(listed(&s, lights));
        assert_ne!(screen.stamp(&s), free);
        assert!(s.extras.fullbright);
        s.fullbright_held = false;
        assert!(listed(&s, fullbright));
    }

    #[test]
    fn auto_explains_the_active_backend_after_a_graphics_crash_until_reselected() {
        let mut s = Settings::default();
        s.horizon.lost_drivers.push("Dx12 gpu".into());
        let output = EffectiveOutput {
            api: Some(GraphicsApi::OpenGl),
            ..NONE
        };
        let setting = rows()
            .into_iter()
            .flat_map(|(_, groups)| groups)
            .flat_map(|(_, rows)| rows)
            .find(|r| r.item == Item::Horizon(H::GraphicsApi))
            .unwrap();
        lang::scoped(lang::Language::load(&[], "en_us"), || {
            assert_eq!(
                super::row(setting, &s, &output).chosen.as_deref(),
                Some("Horizon switched to OpenGL after graphics crashes.")
            );
            set_graphics_api(&mut s, GraphicsApi::Auto);
            assert!(super::row(setting, &s, &output).chosen.is_none());
        });
    }

    #[test]
    fn inactive_video_switch_still_takes_focus_and_explains_itself() {
        use crate::widgets;
        let mut s = Settings::default();
        s.horizon.dynamic_resolution = true;
        let mut ui = ui();
        let item = Item::Horizon(H::DynamicResolution);
        row(&mut ui, &s, item);
        let mut batch = HudBatch::scratch([1280, 720]);
        let size = (batch.width, batch.height);
        let at = ui.point_at(&s, size, item);
        widgets::set_narrating(true);
        widgets::begin_screen(|| widgets::ScreenInfo::new("video", "Video"));
        ui.draw_test_frame(
            &s,
            &mut batch,
            &crate::hud::test_atlas(),
            at,
            true,
            None,
            &mut |_, _| {},
        );
        widgets::end_frame(widgets::generation() + 1);
        let narration = widgets::take_last_narration();
        widgets::set_narrating(false);
        let entry = narration
            .items
            .iter()
            .find(|n| n.hovered == Some(true))
            .unwrap();
        let hint = entry.hint.as_deref().unwrap();
        assert!(
            hint.contains("Inactive") && hint.contains("below 100%"),
            "{hint}"
        );
        assert!(widgets::last_targets().iter().any(|t| t.rect == entry.rect));
        ui.click(&mut s, at, size, false, false, false);
        assert!(!s.horizon.dynamic_resolution);
        assert!(ui.tab_reaches(&s, SIZE, item));
        focus_on(&mut ui, item);
        key(&mut ui, &mut s, K::Enter);
        assert!(s.horizon.dynamic_resolution);
    }

    #[test]
    fn inactive_video_rows_can_be_edited_before_they_take_effect() {
        let mut s = Settings::default();
        s.horizon.dynamic_resolution = true;
        s.horizon.shadow_cache = true;
        let screen = GraphicsScreen::default();
        let find = |s: &Settings, item| {
            screen
                .sheets(s)
                .into_iter()
                .flat_map(|sheet| sheet.groups)
                .flat_map(|group| group.rows)
                .find(|row| row.id == item)
                .unwrap()
        };
        let dynamic = Item::Horizon(H::DynamicResolution);
        let target = Item::Horizon(H::TargetFps);
        let sharp = Item::Horizon(H::UpscalingSharpness);
        let zoom = Item::Extra(crate::extras::Item::LodZoomDetail);
        let shadow = Item::Horizon(H::ShadowCache);
        for item in [
            dynamic,
            target,
            sharp,
            zoom,
            shadow,
            Item::Horizon(H::FarDetail),
        ] {
            let row = find(&s, item);
            assert!(row.live && row.why.is_some(), "{item:?}");
            if matches!(
                item,
                Item::Horizon(H::DynamicResolution | H::ShadowCache) | Item::Extra(_)
            ) {
                assert_eq!(row.value, Value::Switch(true));
                assert!(row.tag.is_some());
            }
        }
        assert!(find(&s, Item::Horizon(H::LodDiskCache)).why.is_none());
        shadow.cycle(&mut s, false, FB, &NONE);
        assert!(!s.horizon.shadow_cache);
        target.set_slider(&mut s, 1.0, &NONE);
        assert!(s.horizon.dynamic_resolution);
        assert_eq!(s.horizon.target_fps, 240);
        s.horizon.resolution_scale = 125;
        assert!(find(&s, dynamic).why.is_some());
        Item::Horizon(H::ResolutionScale).set_slider(&mut s, 0.0, &NONE);
        assert!(find(&s, dynamic).why.is_none() && find(&s, target).why.is_none());
        let mut untimed = NONE;
        untimed.no_gpu_timer = true;
        assert!(dynamic.inactive(&s, &untimed).is_some());
        assert!(target.inactive(&s, &untimed).is_some());
        dynamic.cycle(&mut s, false, FB, &NONE);
        assert!(find(&s, target).why.is_some());
        s.horizon.taa = true;
        assert!(find(&s, sharp).why.is_some());
        Item::Horizon(H::Upscaling).cycle(&mut s, false, FB, &NONE);
        assert!(find(&s, sharp).why.is_none());
        let mut pack = NONE.with_pack(true);
        assert!(sharp.inactive(&s, &pack).is_some());
        assert!(shadow.inactive(&s, &pack).is_some());
        pack.pack_sharpens = true;
        pack.cacheable_shadows = true;
        assert!(sharp.inactive(&s, &pack).is_none());
        assert!(shadow.inactive(&s, &pack).is_none());
        assert!(shadow.inactive(&s, &pack.shown(false)).is_some());
        Item::Horizon(H::LodDistance).set_slider(&mut s, 1.0, &NONE);
        for item in [zoom, Item::Horizon(H::FarDetail)] {
            assert!(find(&s, item).why.is_none());
        }
    }

    /// The strip says what a row does, what its chosen value does where that differs, and why a
    /// greyed row can't be used; the search finds a row by what it does.
    #[test]
    fn rows_describe_their_value_their_cost_and_why_they_are_greyed() {
        let mut s = Settings::default();
        let rows_of = |s: &Settings| -> Vec<Row<Item>> {
            let sheets = GraphicsScreen::default().sheets(s);
            let groups = sheets.into_iter().flat_map(|sheet| sheet.groups);
            groups.flat_map(|group| group.rows).collect()
        };
        let find = |s: &Settings, item| rows_of(s).into_iter().find(|r| r.id == item).unwrap();
        let culling = find(&s, Item::Horizon(H::EntityCulling));
        assert_eq!(
            culling.chosen.as_deref(),
            Some("No entity occlusion culling.")
        );
        assert!(culling.cost.is_some() && culling.live);
        s.horizon.entity_culling = EntityCullingMode::Off;
        let precheck = find(&s, Item::Horizon(H::EntityCullingPrecheck));
        assert!(!precheck.live);
        assert_eq!(
            precheck.why.as_deref(),
            Some("Only applies to asynchronous entity culling. (Performance → Entity Culling)")
        );
        let calibrate = find(&s, Item::Horizon(H::HdrCalibrate));
        assert_eq!(calibrate.value, Value::Press);
    }

    /// Every change a press or a slide makes, the stamp reads (`read`: the rows are built again).
    #[test]
    fn every_change_a_row_makes_is_stamped() {
        let mut screen = GraphicsScreen {
            framebuffer: FB,
            output: NONE,
            benchmark: None,
        };
        let default = Settings::default();
        for (_, item) in items() {
            let mut s = default.clone();
            if item.blocked(&s, &NONE).is_some() {
                continue;
            }
            match item.slider(&s) {
                Some(position) => {
                    item.set_slider(&mut s, if position < 0.5 { 1.0 } else { 0.0 }, &NONE)
                }
                None => {
                    screen.press(&mut s, item, false);
                }
            }
            if format!("{s:?}") == format!("{default:?}") {
                continue;
            }
            // `read` and not the stamp, which also reads what other tests offer meanwhile.
            let reads = |s: &Settings| format!("{:?}", read(s));
            assert_ne!(reads(&s), reads(&default), "{item:?}");
        }
    }

    #[test]
    fn rows_split_vanilla_labels_into_name_and_value() {
        let s = Settings::default();
        let (name, value) = parts(Item::Horizon(H::LodDistance), &s, &NONE);
        assert_eq!(
            (name.as_str(), value.as_deref()),
            ("LOD Distance", Some("Off"))
        );
        let (name, value) = parts(Item::Horizon(H::HdrCalibrate), &s, &NONE);
        assert!(!name.is_empty() && value.is_none());
    }

    #[test]
    fn lod_distance_slides_after_render_distance_without_changing_it() {
        let mut s = Settings::default();
        let item = Item::Horizon(H::LodDistance);
        let near = s.render_distance;
        assert_eq!(item.label(&s, &NONE).plain(), "LOD Distance: Off");
        assert_eq!(item.slider(&s), Some(0.0));
        let items: Vec<_> = items().into_iter().map(|(_, i)| i).collect();
        let render = items
            .iter()
            .position(|i| *i == Item::Vanilla(Opt::RenderDistance))
            .unwrap();
        assert_eq!(items[render + 1], item);
        // Every stop is reachable and reads back as the same position.
        for (i, &distance) in LOD_STEPS.iter().enumerate() {
            let at = i as f32 / (LOD_STEPS.len() - 1) as f32;
            item.set_slider(&mut s, at, &NONE);
            assert_eq!(s.horizon.lod_distance, distance);
            assert_eq!(item.slider(&s), Some(at));
            assert_eq!(s.render_distance, near);
        }
        // The ends are off and the whole world, which the far terrain plans.
        item.set_slider(&mut s, 0.0, &NONE);
        assert_eq!(s.horizon.lod_distance, 0);
        item.set_slider(&mut s, 1.0, &NONE);
        assert_eq!(s.horizon.lod_distance, crate::lod::MAX_CHUNKS);
        assert_eq!(
            item.label(&s, &NONE).plain(),
            format!("LOD Distance: {} chunks", crate::lod::MAX_CHUNKS)
        );
        item.set_slider(&mut s, 11.0 / 23.0, &NONE);
        assert_eq!(s.horizon.lod_distance, 1024);
        assert_eq!(item.label(&s, &NONE).plain(), "LOD Distance: 1024 chunks");
        // The fine stops: a ring of far terrain just past a small render
        // distance, which the doubling steps skipped (#9694).
        item.set_slider(&mut s, 1.0 / 23.0, &NONE);
        assert_eq!(s.horizon.lod_distance, 16);
        assert_eq!(item.label(&s, &NONE).plain(), "LOD Distance: 16 chunks");
        item.set_slider(&mut s, 2.0 / 23.0, &NONE);
        assert_eq!(s.horizon.lod_distance, 24);
        // A distance between stops (from the file) sits on the next one.
        s.horizon.lod_distance = 3000;
        assert_eq!(item.slider(&s), Some(13.0 / 23.0));
        s.horizon.lod_distance = 12;
        assert_eq!(item.slider(&s), Some(1.0 / 23.0));
    }

    /// With far terrain on, Render Distance reads "Full Detail Distance" but keeps vanilla's
    /// `options.chunks` value: it was Horizon's "%s chunks", so "12 Chunks" became "12 chunks"
    /// (#14880).
    #[test]
    fn full_detail_distance_keeps_the_vanilla_chunk_count() {
        struct Vanilla;
        impl lang::ResourceSource for Vanilla {
            fn read(&self, path: &str) -> Option<Vec<u8>> {
                (path == "assets/minecraft/lang/en_us.json").then(|| {
                    serde_json::to_vec(&serde_json::json!({
                        "options.renderDistance": "Render Distance",
                        "options.chunks": "%s Chunks",
                        "options.generic_value": "%s: %s"
                    }))
                    .unwrap()
                })
            }
        }
        let mut s = Settings::default();
        let near = s.render_distance;
        let render = Item::Vanilla(Opt::RenderDistance);
        let ((off, on), _) = lang::scoped(lang::Language::load(&[&Vanilla], "en_us"), || {
            let off = render.label(&s, &NONE).plain();
            s.horizon.lod_distance = 256;
            (off, render.label(&s, &NONE).plain())
        });
        assert_eq!(off, format!("Render Distance: {near} Chunks"));
        assert_eq!(on, format!("Full Detail Distance: {near} Chunks"));
    }

    #[test]
    fn presets_set_vanilla_and_horizon_options() {
        let mut s = Settings::default();
        // The anti-aliasing and the resolution are the player's: no preset sets them, and
        // changing them keeps the preset.
        (s.horizon.taa, s.horizon.upscaling) = (true, Upscaling::Quality);
        (s.horizon.resolution_scale, s.horizon.dynamic_resolution) = (85, true);
        Item::Horizon(H::Preset).cycle(&mut s, false, [854, 480], &NONE);
        assert_eq!(s.horizon.preset, Preset::FullPerformance);
        assert_eq!(s.render_distance, 6);
        assert_eq!(s.clouds, "false");
        assert_eq!(s.horizon.entity_culling, EntityCullingMode::Asynchronous);
        assert!(s.horizon.opaque_ice && s.horizon.cache_chests);
        // The next one puts back what only Full Performance lowers.
        Item::Horizon(H::Preset).cycle(&mut s, false, [854, 480], &NONE);
        assert_eq!(s.horizon.preset, Preset::Performance);
        assert_eq!(s.render_distance, 8);
        assert!(!s.horizon.opaque_ice && s.horizon.cache_chests);
        // Any quality change leaves the preset.
        Item::Vanilla(Opt::Clouds).cycle(&mut s, false, [854, 480], &NONE);
        assert_eq!(s.horizon.preset, Preset::Custom);
        // Display preferences keep it.
        Item::Horizon(H::Preset).cycle(&mut s, true, [854, 480], &NONE);
        Item::Vanilla(Opt::Vsync).cycle(&mut s, false, [854, 480], &NONE);
        assert_eq!(s.horizon.preset, Preset::Ultra);
        // Ultra keeps the optimizations that leave the picture as it is, and no others.
        assert_eq!(s.horizon.entity_culling, EntityCullingMode::Asynchronous);
        assert_eq!(s.horizon.gpu_culling, GpuCullingMode::Auto);
        assert_eq!((s.horizon.lod_distance, s.horizon.opaque_ice), (128, false));
        let g = &s.horizon;
        assert_eq!((g.resolution_scale, g.dynamic_resolution), (85, true));
        assert_eq!(
            (g.fxaa, g.taa, g.upscaling),
            (false, true, Upscaling::Quality)
        );
        Item::Horizon(H::Antialiasing).cycle(&mut s, false, [854, 480], &NONE);
        Item::Horizon(H::ResolutionScale).set_slider(&mut s, 1.0, &NONE);
        assert_eq!(s.horizon.preset, Preset::Ultra);
    }

    #[test]
    fn screenshot_quality_cycles_1_2_4_8_and_keeps_the_preset() {
        let mut s = Settings::default();
        Item::Horizon(H::Preset).cycle(&mut s, false, [854, 480], &NONE);
        let mut seen = Vec::new();
        for _ in 0..4 {
            Item::Horizon(H::ScreenshotQuality).cycle(&mut s, false, [854, 480], &NONE);
            seen.push(s.horizon.screenshot_quality);
        }
        assert_eq!(seen, [2, 4, 8, 1]);
        Item::Horizon(H::ScreenshotQuality).cycle(&mut s, true, [854, 480], &NONE);
        assert_eq!(s.horizon.screenshot_quality, 8);
        assert_eq!(s.horizon.preset, Preset::FullPerformance);
    }

    #[test]
    fn upload_budget_slider_steps() {
        let mut s = Settings::default();
        H::UploadBudget.set_slider(&mut s, 1.0);
        assert_eq!(s.horizon.upload_budget_kib, 16384);
        assert_eq!(H::UploadBudget.slider(&s), Some(1.0));
        H::UploadBudget.set_slider(&mut s, 0.0);
        assert_eq!(s.horizon.upload_budget_kib, 0);
    }

    #[test]
    fn antialiasing_cycles_spatial_temporal_and_multisampled_modes() {
        let mut s = Settings::default();
        let item = Item::Horizon(H::Antialiasing);
        let msaa = EffectiveOutput { msaa: true, ..NONE };
        for label in ["FXAA", "TAA", "4x MSAA", "Off"] {
            item.cycle(&mut s, false, [854, 480], &msaa);
            assert_eq!(
                item.label(&s, &msaa).plain(),
                format!("Anti-aliasing: {label}")
            );
        }
        item.cycle(&mut s, true, [854, 480], &msaa);
        assert_eq!(
            (s.horizon.fxaa, s.horizon.taa, s.horizon.msaa4x),
            (false, false, true)
        );

        // Upscaling needs TAA: a ratio turns it on, leaving TAA goes back to Native.
        s.horizon.taa = false;
        s.horizon.msaa4x = false;
        let upscaling = Item::Horizon(H::Upscaling);
        upscaling.cycle(&mut s, false, [854, 480], &NONE);
        assert_eq!(upscaling.label(&s, &NONE).plain(), "Upscaling: Quality");
        assert!(s.horizon.taa);
        // A renderer that can't draw 4x MSAA goes from TAA to Off.
        item.cycle(&mut s, false, [854, 480], &NONE);
        assert_eq!(s.horizon.upscaling, Upscaling::Native);
        assert_eq!(item.label(&s, &NONE).plain(), "Anti-aliasing: Off");

        // The Upscaling row is only on the screen while TAA is on.
        assert!(!shown(upscaling, &s));
        s.horizon.taa = true;
        assert!(shown(upscaling, &s));
    }

    #[test]
    fn entity_culling_modes_are_opt_in_and_cycle_from_its_row() {
        let mut s = Settings::default();
        let item = Item::Horizon(H::EntityCulling);
        assert_eq!(s.horizon.entity_culling, EntityCullingMode::Off);
        assert_eq!(item.label(&s, &NONE).plain(), "Entity Culling: Off");
        let mut ui = ui();
        let r = row(&mut ui, &s, item);
        for mode in [
            EntityCullingMode::Synchronous,
            EntityCullingMode::Asynchronous,
        ] {
            s.horizon.preset = Preset::Balanced;
            assert_eq!(
                press(&mut ui, &mut s, (r[0] + 4.0, r[1] + 4.0)),
                [CLICK, CHANGED]
            );
            assert_eq!(s.horizon.entity_culling, mode);
            assert_eq!(s.horizon.preset, Preset::Custom);
        }
        assert_eq!(
            item.label(&s, &NONE).plain(),
            "Entity Culling: Asynchronous"
        );
    }

    #[test]
    fn particle_culling_modes_are_opt_in_and_cycle_from_its_row() {
        let mut s = Settings::default();
        let item = Item::Horizon(H::ParticleCulling);
        assert_eq!(s.horizon.particle_culling, ParticleCullingMode::Off);
        assert_eq!(item.label(&s, &NONE).plain(), "Particle Culling: Off");
        for mode in ParticleCullingMode::ALL {
            s.horizon.particle_culling = mode;
            assert_eq!(
                crate::graphics::Graphics::parse(&s.horizon.serialize()).particle_culling,
                mode
            );
        }
        s.horizon.particle_culling = ParticleCullingMode::Off;
        let mut ui = ui();
        let r = row(&mut ui, &s, item);
        for (mode, label) in [
            (ParticleCullingMode::Synchronous, "Synchronous"),
            (ParticleCullingMode::Asynchronous, "Asynchronous"),
            (ParticleCullingMode::Off, "Off"),
        ] {
            s.horizon.preset = Preset::Balanced;
            assert_eq!(
                press(&mut ui, &mut s, (r[0] + 4.0, r[1] + 4.0)),
                [CLICK, CHANGED]
            );
            assert_eq!(s.horizon.particle_culling, mode);
            assert_eq!(s.horizon.preset, Preset::Custom);
            assert_eq!(
                item.label(&s, &NONE).plain(),
                format!("Particle Culling: {label}")
            );
        }
    }

    #[test]
    fn graphics_cycle_button_cycles_forward_and_shift_click_cycles_backward_with_wrapping() {
        let mut s = Settings::default();
        let item = Item::Horizon(H::EntityCulling);
        let mut ui = ui();
        let r = row(&mut ui, &s, item);
        let at = (r[0] + 4.0, r[1] + 4.0);

        // 1. Feature without shift (normal click): cycles forward (+1)
        assert_eq!(s.horizon.entity_culling, EntityCullingMode::Off);
        assert_eq!(press_shift(&mut ui, &mut s, at, false), [CLICK, CHANGED]);
        assert_eq!(s.horizon.entity_culling, EntityCullingMode::Synchronous);

        assert_eq!(press_shift(&mut ui, &mut s, at, false), [CLICK, CHANGED]);
        assert_eq!(s.horizon.entity_culling, EntityCullingMode::Asynchronous);

        // 3. Wrap-around forward (at max value, normal click wraps to min / 0)
        assert_eq!(press_shift(&mut ui, &mut s, at, false), [CLICK, CHANGED]);
        assert_eq!(s.horizon.entity_culling, EntityCullingMode::Off);

        // 4. Wrap-around backward (at min / 0, shift-click wraps to max)
        assert_eq!(press_shift(&mut ui, &mut s, at, true), [CLICK, CHANGED]);
        assert_eq!(s.horizon.entity_culling, EntityCullingMode::Asynchronous);

        // 2. Feature with shift: cycles backward (-1)
        assert_eq!(press_shift(&mut ui, &mut s, at, true), [CLICK, CHANGED]);
        assert_eq!(s.horizon.entity_culling, EntityCullingMode::Synchronous);

        assert_eq!(press_shift(&mut ui, &mut s, at, true), [CLICK, CHANGED]);
        assert_eq!(s.horizon.entity_culling, EntityCullingMode::Off);
    }

    #[test]
    fn left_and_right_step_a_focused_choice_back_and_on() {
        let mut s = Settings::default();
        let mut ui = ui();
        row(&mut ui, &s, Item::Horizon(H::EntityCulling));
        focus_on(&mut ui, Item::Horizon(H::EntityCulling));
        assert_eq!(key(&mut ui, &mut s, K::ArrowLeft), [CLICK, CHANGED]);
        assert_eq!(s.horizon.entity_culling, EntityCullingMode::Asynchronous);
        assert_eq!(key(&mut ui, &mut s, K::ArrowRight), [CLICK, CHANGED]);
        assert_eq!(s.horizon.entity_culling, EntityCullingMode::Off);
        assert_eq!(ui.focused_row(), Some(Item::Horizon(H::EntityCulling)));
    }

    #[test]
    fn entity_culling_precheck_slider_is_only_live_for_async() {
        let item = Item::Horizon(H::EntityCullingPrecheck);
        let mut s = Settings::default();
        let initial = s.horizon.entity_culling_precheck;

        for mode in [EntityCullingMode::Off, EntityCullingMode::Synchronous] {
            s.horizon.entity_culling = mode;
            assert_eq!(
                item.blocked(&s, &NONE),
                Some("Only applies to asynchronous entity culling.")
            );

            let mut ui = ui();
            let row_rect = row(&mut ui, &s, item);
            assert!(press(&mut ui, &mut s, (row_rect[0] + 4.0, row_rect[1] + 4.0)).is_empty());
            item.set_slider(&mut s, 1.0, &NONE);
            assert_eq!(s.horizon.entity_culling_precheck, initial);

            assert!(!ui.tab_reaches(&s, SIZE, item));
            focus_on(&mut ui, item);
            key(&mut ui, &mut s, K::Enter);
            assert!(!ui.changes_value());
            key(&mut ui, &mut s, K::ArrowRight);
            assert_eq!(s.horizon.entity_culling_precheck, initial);
        }

        let reason = "Only applies to asynchronous entity culling.";
        for code in [
            "en_us", "de_de", "es_es", "fr_fr", "pl_pl", "ru_ru", "tr_tr", "uk_ua", "zh_cn",
        ] {
            let (shown, missed) = lang::scoped(lang::Language::load(&[], code), || {
                lang::get(item.blocked(&s, &NONE).unwrap())
            });
            assert_eq!(shown, bundled(code, reason), "{code}");
            assert!(missed.is_empty(), "{code}: {missed:?}");
        }

        s.horizon.entity_culling = EntityCullingMode::Asynchronous;
        assert_eq!(item.blocked(&s, &NONE), None);
        let mut ui = ui();
        let row_rect = row(&mut ui, &s, item);
        let (track_x, track_w) = Columns::of(SIZE.0, SIZE.1).track();
        assert_eq!(
            press(
                &mut ui,
                &mut s,
                (track_x + track_w - 4.0, row_rect[1] + 4.0)
            ),
            [DRAGGED]
        );
        assert_eq!(s.horizon.entity_culling_precheck, 512);
    }

    /// Translucent Batching: a switch on the Advanced page, on by default, no part of a
    /// preset, and greyed out, reading Off, where the device can't batch.
    #[test]
    fn translucent_batching_is_an_advanced_switch_where_the_device_can() {
        let item = Item::Horizon(H::TranslucentBatching);
        let page = items()
            .into_iter()
            .find(|(_, i)| *i == item)
            .map(|(p, _)| p);
        if cfg!(target_os = "macos") {
            // Metal draws flat: never offered, so not shown.
            assert_eq!(page, None);
            return;
        }
        assert_eq!(page, Some(Page::Advanced));
        let mut s = Settings::default();
        s.horizon.preset = Preset::Balanced;
        let mut ui = ui();
        // Where the device can't, the saved On reads Off, and neither a click nor Enter
        // after it does anything: no sound, no change, no save.
        crate::graphics::offer_translucent_batching(false);
        assert!(item.blocked(&s, &NONE).is_some());
        assert_eq!(item.label(&s, &NONE).plain(), "Translucent Batching: Off");
        assert_eq!(item.switch(&s), Some(false));
        let r = row(&mut ui, &s, item);
        let point = (r[0] + 4.0, r[1] + 4.0);
        assert!(press(&mut ui, &mut s, point).is_empty());
        focus_on(&mut ui, item);
        assert!(key(&mut ui, &mut s, K::Enter).is_empty());
        assert!(s.horizon.translucent_batching);
        s.horizon.translucent_batching = false;
        assert_eq!(advanced_title(&s), "Advanced");
        s.horizon.translucent_batching = true;
        // Where it can, a click switches it and keeps the preset.
        crate::graphics::offer_translucent_batching(true);
        assert_eq!(item.label(&s, &NONE).plain(), "Translucent Batching: On");
        assert_eq!(item.switch(&s), Some(true));
        assert_eq!(press(&mut ui, &mut s, point), [CLICK, CHANGED]);
        assert!(!s.horizon.translucent_batching);
        assert_eq!(item.label(&s, &NONE).plain(), "Translucent Batching: Off");
        assert_eq!(s.horizon.preset, Preset::Balanced);
        // No preset sets it.
        for on in [false, true] {
            s.horizon.translucent_batching = on;
            for preset in Preset::ALL {
                crate::graphics::apply_preset(preset, &mut s);
                assert_eq!(s.horizon.translucent_batching, on, "{preset:?}");
            }
        }
    }

    /// GPU Culling: Off, On or Auto right after Cave Culling, off by default, and greyed out
    /// with its reason, reading Off, wherever it isn't offered.
    #[test]
    fn gpu_culling_steps_off_on_auto_where_it_is_offered() {
        use crate::graphics::GpuCullingOffer;
        let item = Item::Horizon(H::GpuCulling);
        let at = |item| items().into_iter().position(|(_, i)| i == item);
        if cfg!(target_os = "macos") {
            // Metal draws no count the GPU wrote: never offered, so not shown.
            assert_eq!(at(item), None);
            return;
        }
        let i = at(item).unwrap();
        assert_eq!(items()[i].0, Page::Advanced);
        assert_eq!(at(Item::Horizon(H::CaveCulling)), Some(i - 1));
        let mut s = Settings::default();
        assert_eq!(item.switch(&s), None);
        assert_eq!(s.horizon.gpu_culling, GpuCullingMode::Off);
        s.horizon.preset = Preset::Balanced;
        s.horizon.gpu_culling = GpuCullingMode::On;
        // Where it isn't offered, the saved On reads Off, and neither a click nor Enter after
        // it does anything.
        for offer in [
            GpuCullingOffer::Unsupported,
            GpuCullingOffer::Software,
            GpuCullingOffer::OutOfMemory,
            GpuCullingOffer::Dx12,
            GpuCullingOffer::DeviceLost,
        ] {
            crate::graphics::offer_gpu_culling(offer);
            assert!(offer.reason().is_some());
            assert_eq!(item.blocked(&s, &NONE), offer.reason());
            assert_eq!(advanced_title(&s), "Advanced");
            assert_eq!(item.label(&s, &NONE).plain(), "GPU Culling: Off");
            let mut ui = ui();
            let r = row(&mut ui, &s, item);
            assert!(press(&mut ui, &mut s, (r[0] + 4.0, r[1] + 4.0)).is_empty());
            focus_on(&mut ui, item);
            assert!(key(&mut ui, &mut s, K::Enter).is_empty());
            assert_eq!(s.horizon.gpu_culling, GpuCullingMode::On, "{offer:?}");
        }
        // Where it is, it steps through its three values and leaves the preset.
        crate::graphics::offer_gpu_culling(GpuCullingOffer::Offered);
        assert_eq!(item.blocked(&s, &NONE), None);
        for label in ["Auto", "Off", "On"] {
            item.cycle(&mut s, false, FB, &NONE);
            assert_eq!(
                item.label(&s, &NONE).plain(),
                format!("GPU Culling: {label}")
            );
            assert_eq!(
                crate::graphics::Graphics::parse(&s.horizon.serialize()).gpu_culling,
                s.horizon.gpu_culling
            );
        }
        item.cycle(&mut s, true, FB, &NONE);
        assert_eq!(s.horizon.gpu_culling, GpuCullingMode::Off);
        assert_eq!(s.horizon.preset, Preset::Custom);
        // Auto says what it does.
        s.horizon.gpu_culling = GpuCullingMode::Auto;
        assert!(description(item, &s, &NONE, "").starts_with("Auto: "));
    }

    #[test]
    fn opaque_ice_toggles_and_round_trips() {
        let mut s = Settings::default();
        let item = Item::Horizon(H::OpaqueIce);
        assert_eq!(item.switch(&s), Some(false));
        assert_eq!(item.label(&s, &NONE).plain(), "Opaque Ice: Off");
        item.cycle(&mut s, false, FB, &NONE);
        assert_eq!(item.label(&s, &NONE).plain(), "Opaque Ice: On");
        assert!(
            crate::graphics::Graphics::parse(&s.horizon.serialize()).opaque_ice,
            "the choice is saved"
        );
        item.cycle(&mut s, false, FB, &NONE);
        assert_eq!(item.switch(&s), Some(false));
        assert!(!crate::graphics::Graphics::parse(&s.horizon.serialize()).opaque_ice);

        // Opaque ice stays on Performance because it changes how ice looks.
        let group = rows()
            .into_iter()
            .flat_map(|(page, groups)| groups.into_iter().map(move |(_, b)| (page, b)))
            .find(|(_, b)| b.iter().any(|r| r.item == item))
            .unwrap();
        assert_eq!(group.0, Page::Performance);
        assert!(group.1.iter().any(|r| r.item == item));
    }

    #[test]
    fn leaf_culling_cycles_modes_beside_the_other_culling() {
        let mut s = Settings::default();
        let item = Item::Horizon(H::LeafCulling);
        assert_eq!(item.switch(&s), None);
        assert_eq!(item.label(&s, &NONE).plain(), "Leaf Culling: Off");
        for label in ["Hidden Faces", "Solid", "Solid Aggressive", "Hollow", "Off"] {
            item.cycle(&mut s, false, FB, &NONE);
            assert_eq!(
                item.label(&s, &NONE).plain(),
                format!("Leaf Culling: {label}")
            );
            assert_eq!(
                crate::graphics::Graphics::parse(&s.horizon.serialize()).leaf_culling,
                s.horizon.leaf_culling
            );
        }
        item.cycle(&mut s, true, FB, &NONE);
        assert_eq!(s.horizon.leaf_culling, LeafCullingMode::Hollow);

        // The three culling settings share one group of the Performance page.
        let culling = rows()
            .into_iter()
            .flat_map(|(page, groups)| groups.into_iter().map(move |(_, b)| (page, b)))
            .find(|(_, b)| b.iter().any(|r| r.item == item))
            .unwrap();
        assert_eq!(culling.0, Page::Performance);
        let block: Vec<Item> = culling.1.iter().map(|r| r.item).collect();
        for h in [H::EntityCulling, H::ParticleCulling, H::LeafCulling] {
            assert!(block.contains(&Item::Horizon(h)), "{h:?}");
        }
        // The block-entity caches are a group of the Advanced page, in this order.
        let groups: Vec<(&str, Vec<Item>)> = rows()
            .into_iter()
            .find(|(page, _)| *page == Page::Advanced)
            .unwrap()
            .1
            .into_iter()
            .map(|(name, rows)| (name, rows.iter().map(|r| r.item).collect()))
            .collect();
        let at = groups
            .iter()
            .position(|(name, _)| *name == "Block Entities")
            .unwrap();
        assert_eq!(
            groups[at],
            (
                "Block Entities",
                [
                    H::CacheShulkerBoxes,
                    H::CacheSigns,
                    H::CacheDecoratedPots,
                    H::CacheBells,
                    H::CacheChests,
                    H::CacheBanners,
                    H::CacheCopperGolemStatues,
                ]
                .map(Item::Horizon)
                .to_vec()
            )
        );

        // The description names what the picked mode does.
        for mode in LeafCullingMode::ALL {
            s.horizon.leaf_culling = mode;
            let text = description(item, &s, &NONE, "fallback");
            assert_ne!(text, "fallback", "{mode:?}");
            assert!(text.len() < 80, "{mode:?}: {text}");
        }

        // A click cycles it and leaves the preset, as the other quality settings do.
        let mut ui = ui();
        s.horizon.preset = Preset::Balanced;
        s.horizon.leaf_culling = LeafCullingMode::Off;
        let r = row(&mut ui, &s, item);
        assert_eq!(
            press(&mut ui, &mut s, (r[0] + 4.0, r[1] + 4.0)),
            [CLICK, CHANGED]
        );
        assert_eq!(s.horizon.leaf_culling, LeafCullingMode::Hidden);
        assert_eq!(s.horizon.preset, Preset::Custom);

        // A custom resource pack blocks leaf culling and explains why.
        s.resource_packs = vec!["vanilla".into(), "faithful.zip".into()];
        assert_eq!(
            item.blocked(&s, &NONE),
            Some("Only with the default resource pack.")
        );
        let before_mode = s.horizon.leaf_culling;
        item.cycle(&mut s, false, FB, &NONE);
        assert_eq!(s.horizon.leaf_culling, before_mode);
        let screen_row = GraphicsScreen::default()
            .sheets(&s)
            .into_iter()
            .flat_map(|sh| sh.groups)
            .flat_map(|g| g.rows)
            .find(|row| row.id == item)
            .unwrap();
        assert!(!screen_row.live);
        assert_eq!(
            screen_row.why.as_deref(),
            Some("Only with the default resource pack.")
        );

        // A non-leaf custom pack unblocks leaf culling once inspected.
        s.packs_override_leaves = Some(false);
        assert_eq!(item.blocked(&s, &NONE), None);

        // A leaf-overriding pack blocks leaf culling even if local ids look vanilla.
        s.resource_packs = vec!["vanilla".into()];
        s.packs_override_leaves = Some(true);
        assert_eq!(
            item.blocked(&s, &NONE),
            Some("Only with the default resource pack.")
        );

        s.packs_override_leaves = None;
        assert_eq!(item.blocked(&s, &NONE), None);
    }

    #[test]
    fn graphics_step_slider_matches_set_slider_for_all_options() {
        // HDR's sliders step only where the display offers HDR.
        let out = offering(true, None);
        let options = [
            H::ChunkUpdates,
            H::UploadBudget,
            H::Workers,
            H::ResolutionScale,
            H::TargetFps,
            H::UpscalingSharpness,
            H::HdrPaperWhite,
            H::HdrPeak,
            H::HdrBlackLevel,
            H::HdrUiBrightness,
            H::HdrColorBoost,
        ];
        for h in options {
            let item = Item::Horizon(h);
            let steps = h.slider_steps().expect("steps defined");
            for i in 0..steps {
                let pos = i as f32 / steps as f32;
                let mut s1 = Settings::default();
                let mut s2 = Settings::default();
                s1.horizon.hdr = HdrMode::On;
                s2.horizon.hdr = HdrMode::On;
                h.set_slider(&mut s1, pos);

                item.step_slider(&mut s1, true, 200.0, &out);
                let next_pos = (i + 1) as f32 / steps as f32;
                h.set_slider(&mut s2, next_pos);
                assert_eq!(
                    item.slider(&s1),
                    item.slider(&s2),
                    "{h:?} step forward from {i}"
                );
            }
            for i in 1..=steps {
                let pos = i as f32 / steps as f32;
                let mut s1 = Settings::default();
                let mut s2 = Settings::default();
                s1.horizon.hdr = HdrMode::On;
                s2.horizon.hdr = HdrMode::On;
                h.set_slider(&mut s1, pos);

                item.step_slider(&mut s1, false, 200.0, &out);
                let prev_pos = (i - 1) as f32 / steps as f32;
                h.set_slider(&mut s2, prev_pos);
                assert_eq!(
                    item.slider(&s1),
                    item.slider(&s2),
                    "{h:?} step backward from {i}"
                );
            }
        }
    }
    #[test]
    #[ignore = "daily"]
    fn hdr_sliders_step_through_every_value_they_can_be_set_to() {
        let out = offering(true, None);
        let value = |h: H, s: &Settings| match h {
            H::HdrPaperWhite => s.horizon.hdr_paper_white,
            H::HdrPeak => s.horizon.hdr_peak,
            H::HdrBlackLevel => s.horizon.hdr_black_level,
            H::HdrUiBrightness => s.horizon.hdr_ui_nits,
            _ => unreachable!(),
        };
        let fresh = || {
            let mut s = Settings::default();
            s.horizon.hdr = HdrMode::On;
            s
        };
        for h in [
            H::HdrPaperWhite,
            H::HdrPeak,
            H::HdrBlackLevel,
            H::HdrUiBrightness,
        ] {
            // Everything a drag can land on, each read back where the slider puts it.
            // `set_slider` overwrites only this slider's field, so both settings are reused.
            let mut set = std::collections::BTreeSet::new();
            let (mut s, mut again) = (fresh(), fresh());
            for i in 0..=10_000 {
                h.set_slider(&mut s, i as f32 / 10_000.0);
                let v = value(h, &s);
                set.insert(v);
                h.set_slider(&mut again, h.slider(&s).unwrap());
                assert_eq!(value(h, &again), v, "{h:?} round trip");
            }
            // Everything a key or the controller reaches, from the bottom to the top.
            let mut s = fresh();
            h.set_slider(&mut s, 0.0);
            let mut stepped = std::collections::BTreeSet::from([value(h, &s)]);
            for _ in 0..h.slider_steps().unwrap() {
                Item::Horizon(h).step_slider(&mut s, true, 200.0, &out);
                stepped.insert(value(h, &s));
            }
            assert_eq!(stepped, set, "{h:?}");
        }
        // Auto, then 10..480 by 10; Auto, then 200..2000 by 50 and 2500..10 000 by 500;
        // 0..1 nit by 0.01 with 0 no lift.
        let mut s = fresh();
        let reach = |h: H, s: &mut Settings| {
            h.set_slider(s, 0.0);
            let mut all = vec![value(h, s)];
            for _ in 0..h.slider_steps().unwrap() {
                Item::Horizon(h).step_slider(s, true, 200.0, &out);
                all.push(value(h, s));
            }
            all
        };
        let paper: Vec<u32> = std::iter::once(0).chain((10..=480).step_by(10)).collect();
        assert_eq!(reach(H::HdrPaperWhite, &mut s), paper);
        let peak: Vec<u32> = std::iter::once(0)
            .chain((200..=2000).step_by(50))
            .chain((2500..=10_000).step_by(500))
            .collect();
        assert_eq!(reach(H::HdrPeak, &mut s), peak);
        assert_eq!(
            reach(H::HdrBlackLevel, &mut s),
            (0..=100).collect::<Vec<u32>>()
        );
    }
    /// Horizon's graphics captions are English sentences that the language table keys by
    /// themselves, so a caption, description or value that is not in `en_us.json` shows in
    /// English in every language. Every text the screen shows, with each setting cycled
    /// through its values (#1927).
    #[test]
    fn every_graphics_text_is_in_the_language_table() {
        let (_, missed) = lang::scoped(lang::Language::load(&[], "de_de"), || {
            for hdr in HdrMode::ALL {
                let mut s = Settings::default();
                s.horizon.hdr = hdr;
                s.horizon.taa = true;
                for _ in 0..8 {
                    for (page, groups) in rows() {
                        lang::get(page.name());
                        lang::get(page.about());
                        for (group, rows) in groups {
                            lang::get(group);
                            for row in rows {
                                // Vanilla's captions are vanilla's keys, not loaded here.
                                if let Item::Horizon(_) = row.item {
                                    row.item.label(&s, &NONE);
                                }
                                let text = description(row.item, &s, &NONE, row.text);
                                lang::get(text);
                                lang::get(row.cost.label());
                                if let Some(why) = row
                                    .item
                                    .blocked(&s, &NONE)
                                    .or_else(|| row.item.inactive(&s, &NONE))
                                {
                                    lang::get(why);
                                }
                                if let Item::Horizon(h) = row.item {
                                    h.cycle(&mut s, false, &NONE);
                                }
                            }
                        }
                    }
                }
            }
            for text in [
                "Search options",
                "Results for \"%s\"",
                "No settings match.",
                "Undo",
                "Done",
                "Only with the default resource pack.",
                MESH_MEMORY,
                "%s changed",
            ] {
                lang::get(text);
            }
            // Every reason GPU Culling's switch can give, whatever this device offers.
            use crate::graphics::GpuCullingOffer as O;
            for offer in [
                O::Unsupported,
                O::Software,
                O::OutOfMemory,
                O::Dx12,
                O::DeviceLost,
            ] {
                lang::get(offer.reason().unwrap());
            }
        });
        // `labelled` also looks up values that are already words in the language ("An") or
        // numbers with a unit ("12 chunks", "Auto (8)"); those are not keys, and "FSR 3.1" is
        // a name.
        let missed: Vec<_> = missed
            .into_iter()
            .filter(|m| !m.starts_with(|c: char| c.is_ascii_digit()) && !m.starts_with("Auto ("))
            .filter(|m| !["An", "Aus", "FSR 3.1", "key.keyboard.unknown"].contains(&m.as_str()))
            .collect();
        assert_eq!(missed, Vec::<String>::new());
    }
    /// Horizon's captions join label and value with the language's `options.generic_value` and
    /// `options.percent_value`, as vanilla's beside them on the same page do (#6072). The
    /// templates are 26.3's.
    #[test]
    fn horizon_captions_use_the_languages_separator() {
        struct Vanilla;
        impl lang::ResourceSource for Vanilla {
            fn read(&self, path: &str) -> Option<Vec<u8>> {
                let (generic, percent) = match path {
                    "assets/minecraft/lang/en_us.json" => ("%s: %s", "%s: %s%%"),
                    "assets/minecraft/lang/fr_fr.json" => ("%s : %s", "%s : %s %%"),
                    "assets/minecraft/lang/zh_cn.json" => ("%s：%s", "%s：%s%%"),
                    "assets/minecraft/lang/en_ud.json" => ("%2$s :%1$s", "%s: %s%%"),
                    _ => return None,
                };
                serde_json::to_vec(&serde_json::json!({
                    "options.generic_value": generic,
                    "options.percent_value": percent,
                }))
                .ok()
            }
        }
        let mut s = Settings::default();
        s.horizon.leaf_culling = LeafCullingMode::Hollow;
        s.horizon.resolution_scale = 75;
        for (code, leaf, scale) in [
            ("en_us", "Leaf Culling: Hollow", "Resolution Scale: 75%"),
            // Value first.
            ("en_ud", "Hollow :Leaf Culling", "Resolution Scale: 75%"),
        ]
        .map(|(code, leaf, scale)| (code, leaf.to_owned(), scale.to_owned()))
        .into_iter()
        .chain(
            [("fr_fr", " : ", " %"), ("zh_cn", "：", "%")].map(|(code, colon, percent)| {
                let text = |key| bundled(code, key);
                (
                    code,
                    format!("{}{colon}{}", text("Leaf Culling"), text("Hollow")),
                    format!("{}{colon}75{percent}", text("Resolution Scale")),
                )
            }),
        ) {
            let (shown, _) = lang::scoped(lang::Language::load(&[&Vanilla], code), || {
                (
                    Item::Horizon(H::LeafCulling).label(&s, &NONE).plain(),
                    Item::Horizon(H::ResolutionScale).label(&s, &NONE).plain(),
                )
            });
            assert_eq!(shown, (leaf, scale), "{code}");
        }
    }
    /// Leaf Culling, Frame Generation and Shadow Cache came with English captions only (#1927).
    #[test]
    fn newer_graphics_settings_are_translated() {
        let mut s = Settings::default();
        s.horizon.leaf_culling = LeafCullingMode::Hollow;
        s.horizon.entity_culling = EntityCullingMode::Asynchronous;
        s.horizon.particle_culling = ParticleCullingMode::Asynchronous;
        for code in ["de_de", "pl_pl", "uk_ua", "zh_cn", "fr_fr"] {
            let (shown, _) = lang::scoped(lang::Language::load(&[], code), || {
                let item = |h| Item::Horizon(h);
                (
                    item(H::LeafCulling).label(&s, &NONE).plain(),
                    item(H::EntityCulling).label(&s, &NONE).plain(),
                    lang::get(description(item(H::LeafCulling), &s, &NONE, "")),
                    item(H::ParticleCulling).label(&s, &NONE).plain(),
                    lang::get(description(item(H::ParticleCulling), &s, &NONE, "")),
                )
            });
            let text = |key| bundled(code, key);
            let label = |name, value| format!("{}: {}", text(name), text(value));
            assert_eq!(
                shown,
                (
                    label("Leaf Culling", "Hollow"),
                    label("Entity Culling", "Asynchronous"),
                    text("Drops faces between leaves: faster, but gaps look through."),
                    label("Particle Culling", "Asynchronous"),
                    text(
                        "Skips offscreen, subpixel and terrain-hidden particles with less render-thread work."
                    ),
                ),
                "{code}"
            );
        }
    }

    #[test]
    fn terrain_pipeline_setting_reflects_offer_and_autotune_pick() {
        use crate::graphics::{
            MeshPipelineAutoPick, MeshPipelineOffer, offer_flat_pipeline, offer_mesh_pipeline,
            set_mesh_pipeline_auto_pick,
        };

        let mut s = Settings::default();
        s.horizon.preset = Preset::Balanced;
        let item = Item::Horizon(H::TerrainPipeline);

        // Even without mesh shaders, Auto/MDI/Flat remain available (Mesh falls back to MDI label).
        offer_mesh_pipeline(MeshPipelineOffer::Unsupported);
        offer_flat_pipeline(true);
        set_mesh_pipeline_auto_pick(MeshPipelineAutoPick::Unknown);
        assert!(item.blocked(&s, &NONE).is_none());
        s.horizon.terrain_pipeline = TerrainPipelineMode::Mesh;
        assert_eq!(item.label(&s, &NONE).plain(), "Terrain Pipeline: MDI");
        // Cycling from an unavailable saved Mesh choice starts from the displayed MDI value.
        item.cycle(&mut s, false, [854, 480], &NONE);
        assert_eq!(s.horizon.terrain_pipeline, TerrainPipelineMode::Flat);
        assert_eq!(s.horizon.preset, Preset::Balanced);
        s.horizon.terrain_pipeline = TerrainPipelineMode::Mesh;
        item.cycle(&mut s, true, [854, 480], &NONE);
        assert_eq!(s.horizon.terrain_pipeline, TerrainPipelineMode::Auto);
        assert_eq!(s.horizon.preset, Preset::Balanced);
        // When Flat is also unavailable, saved Flat displays MDI and cycles only Auto <-> MDI.
        offer_flat_pipeline(false);
        s.horizon.terrain_pipeline = TerrainPipelineMode::Flat;
        assert_eq!(item.label(&s, &NONE).plain(), "Terrain Pipeline: MDI");
        item.cycle(&mut s, false, [854, 480], &NONE);
        assert_eq!(s.horizon.terrain_pipeline, TerrainPipelineMode::Auto);
        offer_flat_pipeline(true);

        s.horizon.terrain_pipeline = TerrainPipelineMode::Auto;
        set_mesh_pipeline_auto_pick(MeshPipelineAutoPick::Flat);
        assert_eq!(
            item.label(&s, &NONE).plain(),
            "Terrain Pipeline: Auto (Flat)"
        );
        // Cycling without mesh shaders visits Auto -> MDI -> Flat -> Auto.
        item.cycle(&mut s, false, [854, 480], &NONE);
        assert_eq!(s.horizon.terrain_pipeline, TerrainPipelineMode::Mdi);
        item.cycle(&mut s, false, [854, 480], &NONE);
        assert_eq!(s.horizon.terrain_pipeline, TerrainPipelineMode::Flat);
        item.cycle(&mut s, false, [854, 480], &NONE);
        assert_eq!(s.horizon.terrain_pipeline, TerrainPipelineMode::Auto);

        // When mesh shaders are offered, Auto displays any measured pick and cycles all 4 modes.
        offer_mesh_pipeline(MeshPipelineOffer::Offered);
        set_mesh_pipeline_auto_pick(MeshPipelineAutoPick::Unknown);
        assert_eq!(item.label(&s, &NONE).plain(), "Terrain Pipeline: Auto");
        set_mesh_pipeline_auto_pick(MeshPipelineAutoPick::Mdi);
        assert_eq!(
            item.label(&s, &NONE).plain(),
            "Terrain Pipeline: Auto (MDI)"
        );
        set_mesh_pipeline_auto_pick(MeshPipelineAutoPick::Mesh);
        assert_eq!(
            item.label(&s, &NONE).plain(),
            "Terrain Pipeline: Auto (Mesh)"
        );

        item.cycle(&mut s, false, [854, 480], &NONE);
        assert_eq!(s.horizon.terrain_pipeline, TerrainPipelineMode::Mdi);
        assert_eq!(item.label(&s, &NONE).plain(), "Terrain Pipeline: MDI");

        item.cycle(&mut s, false, [854, 480], &NONE);
        assert_eq!(s.horizon.terrain_pipeline, TerrainPipelineMode::Flat);
        assert_eq!(item.label(&s, &NONE).plain(), "Terrain Pipeline: Flat");

        item.cycle(&mut s, false, [854, 480], &NONE);
        assert_eq!(s.horizon.terrain_pipeline, TerrainPipelineMode::Mesh);
        assert_eq!(
            item.label(&s, &NONE).plain(),
            "Terrain Pipeline: Mesh Shaders"
        );

        // Restore clean global state.
        offer_mesh_pipeline(MeshPipelineOffer::Unsupported);
        offer_flat_pipeline(true);
        set_mesh_pipeline_auto_pick(MeshPipelineAutoPick::Unknown);
    }

    #[test]
    fn set_key_runs_the_graphics_screen_side_effects() {
        let mut s = Settings::default();
        // Preset applies its table (vanilla and Horizon settings) just like cycling Preset.
        set_key(&mut s, "preset", "performance").unwrap();
        assert_eq!(s.horizon.preset, Preset::Performance);
        let mut expected = Settings::default();
        crate::graphics::apply_preset(Preset::Performance, &mut expected);
        assert_eq!(s.render_distance, expected.render_distance);
        assert_eq!(s.horizon.lod_distance, expected.horizon.lod_distance);

        // Changing a presetless setting keeps the preset; a preset-controlled one marks Custom.
        set_key(&mut s, "shadowCache", "false").unwrap();
        assert!(!s.horizon.shadow_cache);
        set_key(&mut s, "simpleDistantDecorations", "16").unwrap();
        assert_eq!(s.horizon.simple_distant_decorations, 16);
        assert_eq!(s.horizon.preset, Preset::Performance);
        set_key(&mut s, "fog", "false").unwrap();
        assert!(!s.horizon.fog);
        assert_eq!(s.horizon.preset, Preset::Custom);

        // Upscaling turns TAA on and clears FXAA/MSAA; turning TAA off resets upscaling.
        set_key(&mut s, "msaa4x", "true").unwrap();
        assert!(s.horizon.msaa4x && !s.horizon.fxaa && !s.horizon.taa);
        set_key(&mut s, "upscaling", "quality").unwrap();
        assert_eq!(s.horizon.upscaling, Upscaling::Quality);
        assert!(s.horizon.taa && !s.horizon.fxaa && !s.horizon.msaa4x);
        set_key(&mut s, "fxaa", "true").unwrap();
        assert!(s.horizon.fxaa && !s.horizon.taa && !s.horizon.msaa4x);
        assert_eq!(s.horizon.upscaling, Upscaling::Native);

        // HDR and GraphicsApi clear their startup/watchdog holds, and GraphicsApi syncs options.txt.
        s.horizon.hdr_failed_start = Some("driver".into());
        s.horizon.safe_start = Some("driver".into());
        set_key(&mut s, "hdr", "auto").unwrap();
        assert_eq!(s.horizon.hdr, HdrMode::Auto);
        assert!(s.horizon.hdr_failed_start.is_none());
        assert!(s.horizon.safe_start.is_none());

        s.horizon.lost_drivers.push("driver".into());
        s.horizon.watchdog_api = Some(GraphicsApi::OpenGl);
        s.horizon.watchdog_driver = Some("driver".into());
        set_key(&mut s, "graphicsApi", "vulkan").unwrap();
        assert_eq!(s.horizon.api, GraphicsApi::Vulkan);
        assert!(s.horizon.lost_drivers.is_empty());
        assert!(s.horizon.watchdog_api.is_none());
        assert!(s.horizon.watchdog_driver.is_none());
        assert_eq!(s.file.name("preferredGraphicsBackend"), "vulkan");

        // Unknown keys, invalid values, and internal hold keys are rejected.
        assert!(set_key(&mut s, "notAKey", "true").is_err());
        assert!(set_key(&mut s, "fog", "maybe").is_err());
        assert!(set_key(&mut s, "watchdogApi", "vulkan").is_err());
        assert!(set_key(&mut s, "pickedShaderPack", "pack.zip").is_err());
        // Nor through a `:` in the key, which would make the line another key's.
        assert!(set_key(&mut s, "safeStart:x", "y").is_err());
        assert!(set_key(&mut s, "pickedShaderPack:horizon", "x").is_err());
        assert!(s.horizon.safe_start.is_none());

        // One option set leaves the others as they are, a Workers value past the file's 64
        // (the screen's slider goes to the machine's threads) too.
        s.horizon.workers = 128;
        set_key(&mut s, "fog", "true").unwrap();
        assert!(s.horizon.fog);
        assert_eq!(s.horizon.workers, 128);
    }

    #[test]
    fn render_distance_warns_about_mesh_memory_past_48_chunks() {
        let atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
            "/nonexistent".into(),
        ))
        .unwrap();
        let mut ui = ui();
        let mut s = Settings::default();
        let mut strip = |distance, lod| {
            s.render_distance = distance;
            s.horizon.lod_distance = lod;
            let mut batch = HudBatch::scratch([1708, 960]);
            let size = (batch.width, batch.height);
            let at = ui.point_at(&s, size, Item::Vanilla(Opt::RenderDistance));
            ui.draw_test_frame(&s, &mut batch, &atlas, at, false, None, &mut |_, _| {});
            crate::widgets::end_frame(crate::widgets::generation() + 1);
            let dock = Columns::of(size.0, size.1).dock;
            let note = crate::widgets::last_labelled()
                .into_iter()
                .find(|w| [w.x, w.y, w.w, w.h] == dock)
                .unwrap()
                .label;
            let lines = atlas.font.split(&Text::literal(&note), dock[2] - 24.0);
            assert!(lines.len() <= 2, "truncated description: {note}");
            note
        };
        lang::scoped(lang::Language::load(&[], "en_us"), || {
            let normal = strip(48, 0);
            assert!(normal.starts_with("Full-detail terrain range."));
            let warning = strip(49, 0);
            assert!(warning.contains("~2 GB"), "{warning}");
            assert!(warning.contains("LOD Distance"), "{warning}");
            let far = strip(128, 256);
            assert!(far.contains("~16 GB"), "{far}");
            assert_eq!(strip(32, 256), normal);
        });
        lang::scoped(lang::Language::load(&[], "de_de"), || {
            let warning = strip(64, 0);
            assert!(warning.contains("~4 GB"), "{warning}");
            assert!(warning.contains("LOD-Weite"), "{warning}");
        });
    }

    #[test]
    fn lod_zoom_detail_is_in_distant_terrain_settings_not_extras_page() {
        let distant = rows()
            .into_iter()
            .find(|(page, _)| *page == Page::Performance)
            .and_then(|(_, groups)| {
                groups
                    .into_iter()
                    .find(|(name, _)| *name == "Distant terrain")
                    .map(|(_, items)| items)
            })
            .expect("Distant terrain group on Performance page");
        assert!(
            distant
                .iter()
                .any(|s| s.item == Item::Extra(crate::extras::Item::LodZoomDetail))
        );
        assert!(
            !crate::extras::rows()
                .into_iter()
                .any(|r| r == Ok(crate::extras::Item::LodZoomDetail))
        );
    }

    #[test]
    fn lod_disk_cache_is_in_advanced_chunk_loading() {
        let loading = rows()
            .into_iter()
            .find(|(page, _)| *page == Page::Advanced)
            .and_then(|(_, groups)| {
                groups
                    .into_iter()
                    .find(|(name, _)| *name == "Chunk loading")
                    .map(|(_, items)| items)
            })
            .expect("Chunk loading group on Advanced page");
        assert!(
            loading
                .iter()
                .any(|s| s.item == Item::Horizon(H::LodDiskCache))
        );
        assert_eq!(graphics_key_item("lodDiskCacheMiB"), Some(H::LodDiskCache));
        // `options-set` takes every choice, the default too.
        let mut s = Settings::default();
        for (value, mib) in [
            ("2048", 2048),
            ("512", 512),
            ("0", 0),
            ("unlimited", u32::MAX),
        ] {
            set_key(&mut s, "lodDiskCacheMiB", value).expect(value);
            assert_eq!(s.horizon.lod_disk_cache_mib, mib);
        }
    }
}

#[cfg(test)]
#[path = "graphics_ui_hdr_tests.rs"]
mod hdr_tests;
