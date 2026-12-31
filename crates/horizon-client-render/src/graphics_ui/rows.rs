//! Page-by-page catalog of graphics settings rows.

use super::{Cost, H, Item, Opt, Page, Setting, e, h, v};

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
                        h(
                            H::LowLatency,
                            None,
                            "Reads the mouse later in each frame, for less input lag.",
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
                            "Farther chunks lose small plants and see-through leaves.",
                        ),
                        h(
                            H::SimpleDistantLighting,
                            Medium,
                            "Farther chunks are lit flat, without soft shading, for more FPS.",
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
                    vec![h(
                        H::EntityCullingPrecheck,
                        Saves,
                        "Runs the mob AABB precheck after this many loaded mobs. Zero disables it.",
                    )],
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
                rows.retain(|r| !matches!(r.item, Item::Horizon(H::GraphicsApi)));
            }
        }
    }
    pages
}
