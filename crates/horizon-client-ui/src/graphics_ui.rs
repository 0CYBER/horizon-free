//! Horizon's graphics settings screen: every video setting, vanilla's and
//! Horizon's, on one list of pages (General, Quality, Performance, Shaders,
//! Advanced, HDR), on the settings shell (`settings_shell`), which draws it, with
//! a page list, a search field and a description of the hovered setting with its
//! cost. Which settings it shows, in what pages, with what description and cost,
//! and what they do live here.
use crate::{
    gfx::EffectiveOutput,
    graphics::{
        EntityCullingMode, FarDetail, FrameGeneration, GraphicsApi, HdrLook, HdrMode,
        HdrSetup as Setup, LOD_DISK_CACHE_STEPS, LeafCullingMode, Overlay, Pacing,
        ParallelTickMode, ParticleCullingMode, PresentMode, Preset, RayTracingMode,
        SIMPLE_DECORATION_STEPS, SIMPLE_DISTANT_MOBS_STEPS, SIMPLE_DISTANT_STEPS,
        TerrainPipelineMode, Upscaling, lod_disk_cache_label,
    },
    graphics_style::Cost,
    lang,
    options_ui::Opt,
    options_ui::{Event, Page as OptionsPage},
    resource_source::{LeafCullingSupport, LeafOverride},
    settings::Settings,
    settings_shell::{self as shell, Group, Output, Row, Screen, Segments, Sheet, Value},
    text::Text,
};

mod benchmark;
mod items;
mod options;
mod rows;
pub use benchmark::{
    BenchmarkAction, BenchmarkChange, BenchmarkLimit, BenchmarkOutcome, BenchmarkPreset,
    BenchmarkPresetView, BenchmarkReason, BenchmarkResult, BenchmarkRow, BenchmarkView,
};
pub use items::set_key;
use items::{DEFAULTS, PRESETS, read, row, segments, shown};
#[cfg(test)]
use items::{graphics_key_item, parts};
#[cfg(test)]
use options::{HDR_HELD, LOD_STEPS, MESH_MEMORY, description, set_graphics_api};
use options::{select_preset, setup};
pub use rows::rows;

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
            Page::Advanced => "Chunk loading, culling and the renderer.",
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
    EntityCulling,
    EntityCullingPrecheck,
    ParticleCulling,
    LeafCulling,
    OpaqueIce,
    GreedyMeshing,
    ChunkUpdates,
    UploadBudget,
    Sky,
    Fog,
    Weather,
    AnimatedTextures,
    DitherCutoutMips,
    SimpleDistantChunks,
    SimpleDistantLighting,
    SimpleDistantDecorations,
    SimpleDistantMobs,
    PresentMode,
    Pacing,
    LowLatency,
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
            &s.leaf_culling_support,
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

#[cfg(feature = "test-support")]
#[doc(hidden)]
pub fn daily_test_hdr_sliders_step_through_every_value_they_can_be_set_to() {
    use crate::gfx::{HdrOutput, output::test_support};
    let (caps, reading) = test_support::window(Some(HdrOutput::Pq), None);
    let out = test_support::snapshot(
        &crate::graphics::Graphics::default(),
        Default::default(),
        caps,
        reading,
    );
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

#[cfg(test)]
mod screen_tests;
#[cfg(test)]
mod tests;

#[cfg(test)]
#[path = "graphics_ui_hdr_tests.rs"]
mod hdr_tests;
