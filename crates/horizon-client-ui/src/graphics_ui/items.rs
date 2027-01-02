//! Per-item state queries, row construction, segmented selectors, and key-based updates.

use super::options::{
    MESH_MEMORY, description, estimated_mesh_memory_gb, hdr_held, select_preset, set_antialiasing,
    set_graphics_api, set_hdr, set_upscaling,
};
use super::*;

pub(super) fn graphics_key_item(key: &str) -> Option<H> {
    Some(match key {
        "preset" => H::Preset,
        "lodDistance" => H::LodDistance,
        "farDetail" => H::FarDetail,
        "lodDiskCacheMiB" => H::LodDiskCache,
        "entityCulling" => H::EntityCulling,
        "entityCullingPrecheck" => H::EntityCullingPrecheck,
        "particleCulling" => H::ParticleCulling,
        "leafCulling" => H::LeafCulling,
        "opaqueIce" => H::OpaqueIce,
        "greedyMeshing" => H::GreedyMeshing,
        "chunkUpdates" => H::ChunkUpdates,
        "uploadBudgetKiB" => H::UploadBudget,
        "sky" => H::Sky,
        "fog" => H::Fog,
        "weather" => H::Weather,
        "animatedTextures" => H::AnimatedTextures,
        "ditherCutoutMips" => H::DitherCutoutMips,
        "simpleDistantChunks" => H::SimpleDistantChunks,
        "simpleDistantLighting" => H::SimpleDistantLighting,
        "simpleDistantDecorations" => H::SimpleDistantDecorations,
        "simpleDistantMobs" => H::SimpleDistantMobs,
        "presentMode" => H::PresentMode,
        "framePacing" => H::Pacing,
        "lowLatency" => H::LowLatency,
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
    // Auto is the default, which the file leaves out.
    if line != "forceGpuCulling:auto" && !parsed.serialize().lines().any(|l| l == line) {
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

pub(super) fn max_workers() -> u32 {
    horizon_threads::available_parallelism().map_or(8, |n| n.get() as u32)
}

impl Item {
    /// False for a setting whose system is not in Horizon yet (`Opt::available`).
    pub(super) fn available(self) -> bool {
        !matches!(self, Item::Vanilla(o) if !o.available())
    }
    /// The player can still change this choice even when it has no effect.
    pub(super) fn inactive(self, s: &Settings, out: &EffectiveOutput) -> Option<&'static str> {
        match self {
            Item::Vanilla(Opt::TextureFiltering | Opt::MaxAnisotropy)
                if out.no_anisotropy && s.file.int("textureFiltering") == 2 =>
            {
                Some("This GPU and graphics API limit anisotropy to 1x. Try RGSS.")
            }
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
            Item::Horizon(H::UpscalingSharpness) if out.pack_enlarges => {
                // The pack draws the scale's share of the window, over TAA's Upscaling ratio.
                let g = &s.horizon;
                let ratio = if g.taa { g.upscaling.ratio() } else { 1.0 };
                (g.resolution_scale as f32 >= 100.0 * ratio)
                    .then_some("Set Resolution Scale below 100%.")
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
    /// display. Brightness controls need HDR output active; saved values wait for it. Look has nothing to pick where the running shader pack lights the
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
            Item::Horizon(H::EntityCullingPrecheck)
                if s.horizon.entity_culling != EntityCullingMode::Asynchronous =>
            {
                Some("Only applies to asynchronous entity culling.")
            }
            // VideoSettingsScreen.tick: Max Anisotropy only works with Anisotropic filtering.
            Item::Vanilla(Opt::MaxAnisotropy) if s.file.int("textureFiltering") != 2 => {
                Some("Only with Anisotropic texture filtering.")
            }
            Item::Horizon(H::LeafCulling) => match &s.leaf_culling_support {
                Some(LeafCullingSupport::Blocked { reason, .. }) => Some(match reason {
                    LeafOverride::Model => "horizon.graphics.leaves.model",
                    LeafOverride::Texture => "horizon.graphics.leaves.texture",
                    LeafOverride::Filter => "horizon.graphics.leaves.filter",
                    LeafOverride::ConnectedTextures => "horizon.graphics.leaves.connected",
                    LeafOverride::Unreadable => "horizon.graphics.leaves.unreadable",
                }),
                None if !s.horizon.vanilla_models(&s.resource_packs) => {
                    Some("horizon.graphics.leaves.unchecked")
                }
                _ => None,
            },
            _ => None,
        }
    }
    /// Compare editable settings to their defaults before formatting their values.
    pub(super) fn advanced_changed(self, s: &Settings, defaults: &Settings) -> bool {
        let (g, d) = (&s.horizon, &defaults.horizon);
        match self {
            Item::Vanilla(Opt::ChunkBuilder) => {
                s.prioritize_chunk_updates != defaults.prioritize_chunk_updates
            }
            Item::Horizon(H::ChunkUpdates) => g.chunk_updates != d.chunk_updates,
            Item::Horizon(H::UploadBudget) => g.upload_budget_kib != d.upload_budget_kib,
            Item::Horizon(H::Workers) => g.workers != d.workers,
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
    pub(super) fn has_default(self) -> bool {
        !matches!(
            self,
            Item::Horizon(H::Preset | H::HdrCalibrate | H::ShaderPacks)
                | Item::Vanilla(Opt::ExclusiveMode)
                | Item::Benchmark(_)
        )
    }
    /// A value stepped between `<` `>`: not a tick box, a slider or a press.
    pub(super) fn steps(self, s: &Settings) -> bool {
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
            Item::Horizon(H::OpaqueIce) => g.opaque_ice,
            Item::Horizon(H::GreedyMeshing) => g.greedy_meshing,
            Item::Horizon(H::Sky) => g.sky,
            Item::Horizon(H::Fog) => g.fog,
            Item::Horizon(H::Weather) => g.weather,
            Item::Horizon(H::AnimatedTextures) => g.animated_textures,
            Item::Horizon(H::DynamicResolution) => g.dynamic_resolution,
            Item::Horizon(H::DitherCutoutMips) => g.dither_cutout_mips,
            Item::Horizon(H::BatteryMode) => g.battery,
            Item::Horizon(H::LowLatency) => g.low_latency,
            Item::Horizon(H::ShadowCache) => g.shadow_cache,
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
                        | H::LowLatency
                        | H::PresentMode
                        | H::SimpleDistantChunks
                        | H::SimpleDistantLighting
                        | H::Workers
                        | H::ParallelTick
                        | H::FrameGeneration
                        | H::BatteryMode
                        | H::ShadowCache
                        | H::RayTracing
                        | H::GraphicsApi
                        | H::TerrainPipeline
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
pub(super) fn shown(item: Item, s: &Settings) -> bool {
    match item {
        Item::Horizon(H::Upscaling) => s.horizon.taa,
        Item::Vanilla(Opt::ExclusiveMode) => Window::of(s) == Window::Exclusive,
        Item::Extra(crate::extras::Item::Fullbright) => !s.fullbright_held,
        _ => true,
    }
}
/// Whether the setting `item` belongs to, the one over it, is on: `None` for one that belongs to
/// none. While it is off its row is folded away, and the search still finds it.
fn parent_on(item: Item, s: &Settings, out: &EffectiveOutput) -> Option<bool> {
    let g = &s.horizon;
    Some(match item {
        // Both are listed only while they apply (`shown`).
        Item::Vanilla(Opt::ExclusiveMode) | Item::Horizon(H::Upscaling) => true,
        // A `shaders/` pack's picture is sharpened at any scale below the window's too.
        Item::Horizon(H::UpscalingSharpness) => {
            g.taa && g.upscaling != Upscaling::Native
                || out.pack_enlarges && g.resolution_scale < 100
        }
        Item::Horizon(H::TargetFps) => g.dynamic_resolution,
        Item::Vanilla(Opt::CloudRange) => s.clouds != "false",
        Item::Vanilla(Opt::WeatherRadius) => g.weather,
        // VideoSettingsScreen.tick's rule, as `Item::blocked` has it.
        Item::Vanilla(Opt::MaxAnisotropy) => s.file.int("textureFiltering") == 2,
        Item::Horizon(H::HdrCalibrate) => g.hdr != HdrMode::Off,
        _ if hdr_brightness(item) => g.hdr != HdrMode::Off,
        _ => return None,
    })
}
/// HDR's settings with a group of their own, which don't sit under its row.
fn hdr_brightness(item: Item) -> bool {
    matches!(
        item,
        Item::Horizon(
            H::HdrBlackLevel
                | H::HdrPeak
                | H::HdrPaperWhite
                | H::HdrUiBrightness
                | H::HdrColorBoost
                | H::HdrLook
        )
    )
}
/// A control's label as its name and its value ("Render Distance" and "12 chunks").
pub(super) fn parts(item: Item, s: &Settings, out: &EffectiveOutput) -> (String, Option<String>) {
    shell::name_and_value(&item.label(s, out).plain())
}

/// A setting's row: its control, what it does (and what its chosen value does), what it costs,
/// and why it can't be used now.
pub(super) fn row(setting: Setting, s: &Settings, out: &EffectiveOutput) -> Row<Item> {
    let item = setting.item;
    let (name, value) = value(item, s, out);
    let blocked = item.blocked(s, out).map(|why| {
        if item == Item::Horizon(H::LeafCulling)
            && let Some(LeafCullingSupport::Blocked { pack, .. }) = &s.leaf_culling_support
        {
            if pack.starts_with("server/") {
                return lang::tr(why, &[&lang::get("resourcePack.server.name")]);
            }
            return lang::tr(why, &[&pack.strip_prefix("file/").unwrap_or(pack)]);
        }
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
    let parent = parent_on(item, s, out);
    let mut row = Row {
        sub: parent.is_some() && !hdr_brightness(item),
        folded: parent == Some(false),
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
pub(super) fn value(item: Item, s: &Settings, out: &EffectiveOutput) -> (String, Value) {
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
    pub(super) static DEFAULTS: Settings = Settings::default();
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
pub(super) fn segments(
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
pub(super) const PRESETS: [Preset; 5] = [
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
pub(super) fn read(s: &Settings) -> impl std::fmt::Debug + '_ {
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
