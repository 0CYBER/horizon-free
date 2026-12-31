//! Horizon graphics option labels, descriptions, sliders, and side-effecting setters.

use super::items::max_workers;
use super::*;

const UPLOAD_STEPS: [u32; 8] = [0, 256, 512, 1024, 2048, 4096, 8192, 16384];
/// What the LOD Distance slider stops at, in chunks: off, fine steps up to 256
/// for a short ring of far terrain past a small render distance (a phone or an
/// integrated GPU at 8 chunks wants LOD to 12 or 16, not 64), then each doubling
/// up to the whole world.
pub(super) const LOD_STEPS: [u32; 24] = [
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
pub(super) fn setup(s: &Settings, out: &EffectiveOutput) -> Setup {
    s.horizon.hdr_setup(out.reported)
}
/// What the HDR page says while HDR output is held back on this window's graphics driver
/// (`EffectiveOutput::held`): picking a mode tries again (`H::cycle`).
pub(super) const HDR_HELD: &str = "HDR output stopped the game the last time it started with this graphics driver. Choose a mode to try again.";
/// The same, held by a graphics device loss (`gfx::safe_start`).
pub(super) fn hdr_held(s: &Settings) -> &'static str {
    match s.horizon.safe_start {
        Some(_) => {
            "An earlier start lost the graphics device, so HDR stays off. Choose a mode to try again."
        }
        None => HDR_HELD,
    }
}

pub(super) const MESH_MEMORY: &str = "horizon.graphics.mesh_memory";

/// A full view is roughly a disc with one chunk of slack (`streaming::in_view_distance`).
/// Budget about 300 KiB per column (3,200 quads at four 24-byte vertices each). Terrain,
/// packs, packed meshes and server view limits all affect the actual cost.
pub(super) fn estimated_mesh_memory_gb(distance: i32) -> u32 {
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
pub(super) fn description(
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
pub(super) fn labelled(caption: &str, value: impl std::fmt::Display) -> Text {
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
    pub(super) fn slider(self, s: &Settings) -> Option<f32> {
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
            H::SimpleDistantLighting => {
                let steps = SIMPLE_DISTANT_STEPS.iter();
                let i = steps
                    .take_while(|&&d| d < g.simple_distant_lighting)
                    .count();
                Some(i as f32 / (SIMPLE_DISTANT_STEPS.len() - 1) as f32)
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
            H::SimpleDistantChunks | H::SimpleDistantLighting => {
                Some((SIMPLE_DISTANT_STEPS.len() - 1) as u32)
            }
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
    pub(super) fn label(self, s: &Settings, out: &EffectiveOutput) -> Text {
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
            H::SimpleDistantLighting => match g.simple_distant_lighting {
                0 => labelled("Simplify Lighting Past", "Never"),
                n => labelled("Simplify Lighting Past", lang::tr("%s chunks", &[&n])),
            },
            H::SimpleDistantChunks => match g.simple_distant_chunks {
                0 => labelled("Simplify Chunks Past", "Never"),
                n => labelled("Simplify Chunks Past", lang::tr("%s chunks", &[&n])),
            },
            H::SimpleDistantDecorations => match g.simple_distant_decorations {
                0 => labelled("Simplify Decorations Past", "Never"),
                n => labelled("Simplify Decorations Past", lang::tr("%s blocks", &[&n])),
            },
            H::SimpleDistantMobs => match g.simple_distant_mobs {
                0 => labelled("Simplify Mobs Past", "Never"),
                n => labelled("Simplify Mobs Past", lang::tr("%s blocks", &[&n])),
            },
            H::PresentMode => labelled("Present Mode", g.present_mode.label()),
            H::Pacing => labelled(
                "Frame Pacing",
                match g.pacing {
                    Pacing::Efficient => "Efficient",
                    Pacing::Precise => "Precise",
                },
            ),
            H::LowLatency => labelled("Low Latency", on_off(g.low_latency)),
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
    pub(super) fn set_slider(self, s: &mut Settings, v: f32) {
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
            H::SimpleDistantLighting => {
                let i = (v * (SIMPLE_DISTANT_STEPS.len() - 1) as f32).round() as usize;
                g.simple_distant_lighting = SIMPLE_DISTANT_STEPS[i]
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
    pub(super) fn cycle(self, s: &mut Settings, back: bool, out: &EffectiveOutput) {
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
            H::LowLatency => g.low_latency = !g.low_latency,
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
pub(super) fn select_preset(s: &mut Settings, preset: Preset) {
    crate::graphics::apply_preset(preset, s);
    s.horizon.preset = preset;
}

pub(super) fn set_antialiasing(
    g: &mut crate::graphics::Graphics,
    fxaa: bool,
    taa: bool,
    msaa4x: bool,
) {
    (g.fxaa, g.taa, g.msaa4x) = (fxaa, taa, msaa4x);
    if !g.taa {
        g.upscaling = Upscaling::Native;
    }
}

pub(super) fn set_upscaling(g: &mut crate::graphics::Graphics, upscaling: Upscaling) {
    g.upscaling = upscaling;
    if g.upscaling != Upscaling::Native {
        (g.fxaa, g.taa, g.msaa4x) = (false, true, false);
    }
}

pub(super) fn set_hdr(g: &mut crate::graphics::Graphics, hdr: HdrMode) {
    g.hdr_failed_start = None;
    g.safe_start = None;
    g.hdr = hdr;
}

pub(super) fn set_graphics_api(s: &mut Settings, api: GraphicsApi) {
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
