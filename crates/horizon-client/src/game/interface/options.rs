//! The options screens bound to the game: drawing, input, applying settings
//! (video, sound, chat, font, language) and the F11 fullscreen toggle.
use super::{Game, ResizeState, Screen};
use horizon_client::{
    Result,
    hdr_calibration::WindowState,
    hud::HudBatch,
    lang,
    options_ui::{Event, Page},
    screen_narrator::InputType,
    window::{FrameContext, InactivityFpsLimit, framerate_limit},
};
use serde_json::{Value, json};
use winit::{event::MouseButton, keyboard::KeyCode, window::Fullscreen};

/// `CommonLinks.ACCESSIBILITY_HELP`, the Accessibility page's footer link.
pub(super) const ACCESSIBILITY_HELP_LINK: &str = "https://aka.ms/MinecraftJavaAccessibility";

pub(super) const CONTROL_HELP: &[&str] = &[
    "options-get [KEY...]           options.txt values by key, with their type, range or choices",
    "options-set KEY VALUE          set an option (enums by name, keys as key.keyboard.w, lists as JSON; pickedShaderPack: a pack file or id; horizon-graphics.txt keys as that file writes them), apply and save it",
];

#[derive(Clone, Copy)]
pub(in crate::game) struct FrameLimit {
    pub(super) value: i32,
    #[cfg(feature = "horizon-extras")]
    cap: Option<frame_cap::Source>,
}

impl FrameLimit {
    pub(super) const UNLIMITED: Self = Self::plain(260);

    pub(in crate::game) const fn plain(value: i32) -> Self {
        Self {
            value,
            #[cfg(feature = "horizon-extras")]
            cap: None,
        }
    }
}

/// `DebugEntryFps.display`: 260 means unlimited.
impl std::fmt::Display for FrameLimit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.value == 260 {
            return f.write_str("inf");
        }
        write!(f, "{}", self.value)?;
        #[cfg(feature = "horizon-extras")]
        if let Some(cap) = self.cap {
            write!(f, " ({cap})")?;
        }
        Ok(())
    }
}

#[cfg(feature = "horizon-extras")]
#[path = "options/recommendation.rs"]
mod recommendation;

#[cfg(feature = "horizon-extras")]
fn preset_suggestion(info: &wgpu::AdapterInfo) -> horizon_client::graphics_ui::PresetSuggestion {
    use horizon_client::{graphics::Preset, graphics_ui::PresetSuggestion};
    use horizon_threads::memory_budget::{self, Pressure};
    use recommendation::Choice;

    let memory = memory_budget::status();
    let Some((choice, reason)) = recommendation::suggest(
        info,
        (memory.total_mb > 0).then_some(memory.total_mb),
        memory.pressure != Pressure::Normal,
    ) else {
        return PresetSuggestion::Checking;
    };
    let preset = match choice {
        Choice::Fastest => Preset::FullPerformance,
        Choice::Fast => Preset::Performance,
        Choice::Balanced => Preset::Balanced,
        Choice::Quality => Preset::Quality,
    };
    PresetSuggestion::Ready(preset, reason)
}

#[cfg(feature = "horizon-extras")]
mod frame_cap {
    #[derive(Clone, Copy)]
    pub(super) enum Source {
        Battery,
        Mod,
    }

    /// The last override wins: a mod changing the limit shows `Mod`; otherwise a strict
    /// battery-mode reduction shows `Battery`. Temporary graphics tuning stays plain.
    pub(super) fn source(vanilla: i32, battery: i32, tuned: i32, effective: i32) -> Option<Source> {
        if effective != tuned {
            Some(Source::Mod)
        } else if tuned == battery && battery < vanilla {
            Some(Source::Battery)
        } else {
            None
        }
    }

    impl std::fmt::Display for Source {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            let key = match self {
                Self::Battery => "Battery Mode",
                Self::Mod => "horizon.mods.browse.project",
            };
            f.write_str(&horizon_client::lang::get(key))
        }
    }
}

/// Apply battery mode, title-screen graphics tuning and the native hook in order.
fn resolve_framerate_limit(
    vanilla: i32,
    battery_limit: impl FnOnce(i32) -> i32,
    tuning_active: bool,
    apply_mod: impl FnOnce(&mut i32),
) -> FrameLimit {
    let battery = battery_limit(vanilla);
    let tuned = if tuning_active {
        battery.min(8)
    } else {
        battery
    };
    // A native mod may replace it: lower, raise up to 260 (unlimited), or 0 to skip rendering.
    let mut hooked = tuned;
    apply_mod(&mut hooked);
    let value = if hooked >= 0 { hooked.min(260) } else { tuned };
    FrameLimit {
        value,
        #[cfg(feature = "horizon-extras")]
        cap: frame_cap::source(vanilla, battery, tuned, value),
    }
}

impl Game<'_> {
    pub(super) fn save_title_options(&mut self) {
        if let Some(title) = &self.title
            && (title.last_server != self.settings.file.string("lastServer")
                || title.skip_multiplayer_warning
                    != self.settings.file.bool("skipMultiplayerWarning"))
        {
            self.settings.file.set(
                "lastServer",
                horizon_client::options_file::V::Str(title.last_server.clone()),
            );
            self.settings.file.set(
                "skipMultiplayerWarning",
                horizon_client::options_file::V::Bool(title.skip_multiplayer_warning),
            );
            self.settings.save(&Self::options_path());
        }
    }
    /// `options-get` and `options-set`; None for other commands.
    pub(super) fn options_control(&mut self, words: &[&str], line: &str) -> Result<Option<Value>> {
        match words[0] {
            "options-get" => {
                let file = self.settings.to_file();
                let wanted: Vec<&str> = if words.len() > 1 {
                    words[1..].to_vec()
                } else {
                    horizon_client::options_file::keys()
                };
                let mut options = serde_json::Map::new();
                for key in wanted {
                    let described = file.describe(key).ok_or_else(|| {
                        format!("unknown option {key}; options-get lists them all")
                    })?;
                    options.insert(key.to_owned(), described);
                }
                Ok(Some(json!({ "options": options })))
            }
            // The picked shader pack is horizon-graphics.txt's, not options.txt's: set it through
            // the Shader Packs screen's path (a file in shaderpacks/, a pack id, or empty for none).
            "options-set" if words.get(1) == Some(&"pickedShaderPack") => {
                // From the line, as the value below: a file's name keeps its spaces.
                let picked = line
                    .trim_start()
                    .strip_prefix("options-set")
                    .and_then(|rest| rest.trim_start().strip_prefix("pickedShaderPack"))
                    .map_or("", str::trim)
                    .to_owned();
                let (key, _) =
                    horizon_client::shader_pack_list::resolve(&Self::shader_packs_dir(), &picked);
                let events = self
                    .ui
                    .options
                    .pick_shader_pack(&mut self.settings, key.clone());
                self.handle_option_events(events)?;
                self.ui_wait.clicked();
                Ok(Some(json!({
                    "ok": true,
                    "key": "pickedShaderPack",
                    "option": key,
                    "file": horizon_client::graphics::FILE,
                })))
            }
            "options-set" => {
                let key = words.get(1).ok_or("options-set KEY VALUE")?;
                // The value runs to the end of the line (lists, server names).
                let value = line
                    .trim_start()
                    .strip_prefix("options-set")
                    .and_then(|rest| rest.trim_start().strip_prefix(key))
                    .map(str::trim)
                    .filter(|v| !v.is_empty())
                    .ok_or("options-set KEY VALUE: missing the value")?;
                if !horizon_client::options_file::keys().contains(key) {
                    return self.set_graphics_option(key, value).map(Some);
                }
                self.apply_client_option(key, value)?;
                let now = self.settings.to_file().describe(key);
                Ok(Some(json!({ "ok": true, "key": key, "option": now })))
            }
            _ => Ok(None),
        }
    }
    /// Applies one `options.txt` value as `options-set` does: validate it, save
    /// it, and run the Options screen's live side effects for a changed value.
    pub(in crate::game) fn apply_client_option(&mut self, key: &str, value: &str) -> Result<()> {
        let next = self.settings.with_option(key, value)?;
        self.apply_client_settings(key, next)
    }
    /// Applies settings already validated for one option and runs the same side
    /// effects as changing that option in the Options screen.
    pub(in crate::game) fn apply_client_settings(
        &mut self,
        key: &str,
        next: horizon_client::settings::Settings,
    ) -> Result<()> {
        let narrator = self.settings.narrator();
        let reduced = self.settings.reduced_debug_info;
        self.settings = next;
        if self.settings.reduced_debug_info != reduced {
            self.debug_entries.invalidate();
        }
        // As the options screen applies a change (OptionInstance.set runs the
        // narrator's onValueUpdate for a new value only).
        let mut events = Vec::new();
        if key == "highContrast" && self.settings.sync_high_contrast_pack() {
            self.ui.options.pack_selection = self.settings.resource_packs.clone();
            self.ui.options.pack_screen = None;
            events.push(Event::Packs(self.settings.resource_packs.clone()));
        }
        events.push(Event::Changed);
        if self.settings.narrator() != narrator {
            events.push(Event::Narrator);
        }
        self.handle_option_events(events)?;
        match key {
            "lang" => self.load_language(&self.settings.language.clone()),
            "resourcePacks" | "incompatibleResourcePacks" => self.reload_packs(),
            _ => {}
        }
        // Labels change (a language, a value): `ui` reads the redrawn screen.
        self.ui_wait.clicked();
        Ok(())
    }
    /// `options-set` for a key options.txt doesn't have: Horizon's own graphics settings
    /// (`horizon-graphics.txt`), routed through the Graphics settings screen's side effects
    /// (`graphics_ui::set_key`) and `Event::Changed`.
    fn set_graphics_option(&mut self, key: &str, value: &str) -> Result<Value> {
        horizon_client::graphics_ui::set_key(&mut self.settings, key, value)?;
        self.handle_option_events(vec![Event::Changed])?;
        self.ui_wait.clicked();
        Ok(json!({
            "ok": true,
            "key": key,
            "option": value,
            "file": horizon_client::graphics::FILE,
        }))
    }
    /// This player's `options.txt`: in the game folder, or in `--player-dir` when several
    /// players share one (`logging::set_player_dir`).
    pub(super) fn options_path() -> std::path::PathBuf {
        // Splitscreen's second player has its own options (`split::options_path`).
        if let Some(path) = super::split::options_path() {
            return path;
        }
        horizon_client::logging::player_dir().join("options.txt")
    }
    /// This player's `horizon-touch.json`: beside `options.txt`.
    pub(super) fn touch_settings_path() -> std::path::PathBuf {
        Self::options_path().with_file_name("horizon-touch.json")
    }
    /// The game folder (the working directory): what its players share, saves, packs, mods.
    pub(super) fn game_dir() -> std::path::PathBuf {
        std::env::current_dir().unwrap_or_default()
    }
    /// `shaderpacks/` in the game folder.
    pub(super) fn shader_packs_dir() -> std::path::PathBuf {
        Self::game_dir().join(horizon_client::shader_pack_list::DIR)
    }
    pub(super) fn gui_size(&self) -> (f32, f32) {
        let size = self
            .renderer
            .as_ref()
            .map_or([1280, 720], |r| [r.config.width, r.config.height]);
        let b = HudBatch::new(size, self.settings.gui_scale_inputs());
        (b.width, b.height)
    }
    /// Open the options screens (OptionsScreen) from the title or pause menu.
    pub(super) fn open_options(&mut self, from_title: bool) {
        self.open_options_at(from_title, Page::Main);
    }
    pub(super) fn open_options_at(&mut self, from_title: bool, page: Page) {
        self.open_options_at_inner(from_title, page, false);
    }
    pub(super) fn open_options_at_direct(&mut self, from_title: bool, page: Page) {
        self.open_options_at_inner(from_title, page, true);
    }
    fn open_options_at_inner(&mut self, from_title: bool, page: Page, direct: bool) {
        // Gameplay keys must not stay held behind the options screen, where
        // bindings can also change before the physical key is released.
        self.keys.clear();
        if direct {
            self.apply_screen_with_mod_book(Screen::Options, None);
        } else {
            self.set_screen(Screen::Options);
        }
        self.options_from_title = from_title;
        let minecart_improvements = self.minecart_improvements();
        // Restore fullbright when leaving another server.
        self.hold_fullbright();
        let ui = &mut self.ui.options;
        ui.open_at(!from_title && self.title.is_none(), page);
        ui.minecart_improvements = minecart_improvements;
        ui.languages = lang::available(&[&self.pack.source]);
        self.refresh_pack_lists();
        if direct {
            self.capture(false);
        }
    }
    /// While the resource pack screen is open, `resourcepacks/` is looked at once a second
    /// and the list found again when its packs changed (`PackSelectionScreen.tick`'s
    /// watcher).
    fn watch_pack_folder(&mut self) {
        if !self.ui.options.resource_packs_open() {
            self.pack_folder = None;
            return;
        }
        let now = std::time::Instant::now();
        if self
            .pack_folder
            .as_ref()
            .is_some_and(|(at, _)| now.duration_since(*at).as_secs_f32() < 1.0)
        {
            return;
        }
        let signature: Vec<(String, u64, Option<std::time::SystemTime>)> =
            std::fs::read_dir(super::packs::packs_dir())
                .into_iter()
                .flatten()
                .flatten()
                .map(|e| {
                    let meta = e.metadata().ok();
                    (
                        e.file_name().to_string_lossy().into_owned(),
                        meta.as_ref().map_or(0, |m| m.len()),
                        meta.and_then(|m| m.modified().ok()),
                    )
                })
                .collect();
        let changed = self
            .pack_folder
            .as_ref()
            .is_some_and(|(_, seen)| *seen != signature);
        self.pack_folder = Some((now, signature));
        if changed {
            let infos = self.resource_pack_infos();
            self.ui.options.update_pack_infos(infos);
            self.ui.options.pack_configs = super::packs::pack_configs(&self.vanilla_root());
        }
    }
    pub(super) fn draw_options(&mut self, batch: &mut HudBatch) {
        let cursor = self.cursor.pixel();
        self.watch_pack_folder();
        let tuning =
            (self.title.is_some() && self.options.benchmark.is_none() && !self.options.offscreen)
                .then(|| super::graphics_tuning::view(&self.settings))
                .flatten();
        self.ui.options.set_graphics_benchmark(tuning);
        let context = self.controller_settings_context();
        if self.ui.options.controller_open() {
            self.ui.options.set_controller_context(context);
        }
        let pack = (self.renderer.as_ref()).and_then(|r| r.native_pack_name());
        if self.settings.running_pack.as_deref() != pack {
            self.settings.running_pack = pack.map(str::to_owned);
        }
        self.ui
            .options
            .set_refused_shader_pack(self.native_shaders.refused_selection());
        self.ui.options.set_shader_pack_loading(
            self.renderer
                .as_ref()
                .is_some_and(|r| r.shader_pack_loading()),
        );
        #[cfg(feature = "horizon-extras")]
        if matches!(
            self.ui.options.page(),
            Page::Graphics | Page::GraphicsAdvanced | Page::GraphicsHdr
        ) && let Some(renderer) = &self.renderer
        {
            self.ui
                .options
                .set_graphics_suggestion(preset_suggestion(&renderer.info));
        }
        let output = self
            .renderer
            .as_ref()
            .map_or(Default::default(), |r| r.output());
        self.ui.options.nav_focus = self.pad_focus_rect();
        self.ui.options.mouse_input = self.narration.input_type() == InputType::Mouse;
        self.ui
            .options
            .draw_background(&self.settings, output, batch, &self.gui.atlas);
        self.draw_screen_phase(batch, horizon_client::screen_draw::RenderPhase::Background);
        self.ui
            .options
            .draw_contents(&self.settings, batch, &self.gui.atlas, cursor);
        self.draw_screen_phase(batch, horizon_client::screen_draw::RenderPhase::Foreground);
        self.ui
            .options
            .draw_overlays(batch, &self.gui.atlas, cursor);
        self.show_calibration((batch.width, batch.height));
    }
    /// Whose controller settings these are and what this game sees (`controller_ui`): the
    /// player's badge in splitscreen with its name, and its own controller.
    fn controller_settings_context(&self) -> horizon_client::controller_ui::Context {
        let name = self.options.player_name();
        let player = match &self.split_hud.badge {
            Some(badge) if *badge != name => format!("{badge} · {name}"),
            _ => name,
        };
        horizon_client::controller_ui::Context {
            player,
            device: self.pad.device_or_virtual(),
            detected: detected_controller_style(self.pad.device.as_ref(), self.pad.style),
            glyphs: self.ui.options.pad_glyphs,
        }
    }
    /// HDR calibration's test picture to the renderer, full screen while it runs: the
    /// window goes fullscreen for it and back after, as it was (maximized, say).
    pub(super) fn show_calibration(&mut self, size: (f32, f32)) {
        let picture = (self.screen == Screen::Options)
            .then(|| self.ui.options.calibration_picture(&self.gui.atlas, size))
            .flatten();
        if let Some(r) = self.renderer.as_mut() {
            r.set_hdr_calibration(picture.map(|(step, nits, band)| {
                horizon_client::gfx::HdrCalibration {
                    step: step.number(),
                    nits,
                    band,
                }
            }));
        }
        let Some(window) = &self.window else {
            return;
        };
        match (picture.is_some(), self.ui.options.calibration_window) {
            (true, None) => {
                // Before entering fullscreen, which un-maximizes a window on Windows.
                let was = WindowState::of(window.fullscreen().is_some(), window.is_maximized());
                if was != WindowState::Fullscreen {
                    let borderless = horizon_client::window::borderless_fullscreen(window);
                    horizon_client::window::enter_fullscreen(window, borderless);
                }
                self.ui.options.calibration_window = Some(was);
            }
            (false, Some(was)) => {
                let (leave_fullscreen, maximize) = was.leaving();
                if leave_fullscreen {
                    window.set_fullscreen(None);
                }
                if maximize {
                    window.set_maximized(true);
                }
                self.ui.options.calibration_window = None;
            }
            _ => {}
        }
    }
    pub(super) fn options_mouse(&mut self, pressed: bool, right: bool) -> Result<()> {
        let cursor = self.cursor.input();
        if !pressed {
            if right {
                return Ok(());
            }
            let events = self.ui.options.release();
            self.dragging = false;
            return self.handle_option_events(events);
        }
        if !right {
            self.dragging = true;
        }
        let size = self.gui_size();
        let framebuffer = self.renderer.as_ref().map_or([1280, 720], |r| {
            [r.config.width as i32, r.config.height as i32]
        });
        let mut ui = std::mem::take(&mut self.ui.options);
        ui.shift = self.modifiers.shift_key();
        ui.touch_relative_drag = self.touch_menu.press_active;
        let events = ui.click(
            &mut self.settings,
            &self.gui.atlas,
            cursor.0,
            cursor.1,
            size,
            framebuffer,
            false,
            right,
        );
        self.ui.options = ui;
        self.handle_option_events(events)
    }
    pub(super) fn options_drag(&mut self) -> Result<()> {
        let cursor = self.cursor.input();
        let size = self.gui_size();
        let framebuffer = self.renderer.as_ref().map_or([1280, 720], |r| {
            [r.config.width as i32, r.config.height as i32]
        });
        let mut ui = std::mem::take(&mut self.ui.options);
        ui.touch_relative_drag = self.touch_menu.press_active;
        let events = ui.click(
            &mut self.settings,
            &self.gui.atlas,
            cursor.0,
            cursor.1,
            size,
            framebuffer,
            true,
            false,
        );
        self.ui.options = ui;
        self.handle_option_events(events)
    }
    pub(super) fn options_key(&mut self, key: KeyCode, text: Option<&str>) -> Result<()> {
        let size = self.gui_size();
        let shift = self.has_shift_down();
        let framebuffer = self.renderer.as_ref().map_or([1280, 720], |r| {
            [r.config.width as i32, r.config.height as i32]
        });
        self.ui.options.size = size;
        self.ui.options.framebuffer = framebuffer;
        let mut ui = std::mem::take(&mut self.ui.options);
        ui.modifiers = self.modifiers().bits;
        let events = ui.key_modifiers(&mut self.settings, &self.gui.atlas, key, text, shift);
        self.ui.options = ui;
        self.handle_option_events(events)
    }
    /// Text the window's input method, a pad's keyboard or `horizon-ctl` types into the
    /// options; a mod's text field keeps it at once.
    pub(super) fn options_type_text(&mut self, text: &str) {
        self.ui.options.type_text(&self.gui.atlas, text);
        self.keep_typed_setting();
    }
    fn keep_typed_setting(&mut self) {
        let events = self.ui.options.take_typed(&mut self.settings);
        if let Err(error) = self.handle_option_events(events) {
            log::warn!("keeping a typed setting failed: {error:#}");
        }
    }
    /// Ctrl+A/C/V/X in the options' text boxes; false when none has focus.
    pub(super) fn options_shortcut(
        &mut self,
        shortcut: horizon_client::clipboard::EditShortcut,
    ) -> bool {
        let handled = self
            .ui
            .options
            .shortcut(&self.gui.atlas, shortcut, &mut self.clipboard);
        self.keep_typed_setting();
        handled
    }
    pub(super) fn options_scroll(&mut self, amount: f32) -> Result<()> {
        let cursor = self.cursor.input();
        if self.pad_stick_scroll() {
            let size = self.gui_size();
            // The Mods screen scrolls what the pointer is over, and a controller's sits on the
            // focused widget: the stick scrolls the list or the panel that widget goes with.
            let options = &self.ui.options;
            let at = match &options.mods_screen {
                Some(mods) if options.page() == Page::Mods => mods.stick_scroll_point(cursor),
                _ => cursor,
            };
            self.ui.options.scroll_at(&self.settings, size, at, amount);
            return Ok(());
        }
        let framebuffer = self.renderer.as_ref().map_or([1280, 720], |r| {
            [r.config.width as i32, r.config.height as i32]
        });
        if self.ui.options.video_open() && self.has_control_down() {
            // VideoSettingsScreen.mouseScrolled: Ctrl with the wheel steps the GUI scale.
            let mut ui = std::mem::take(&mut self.ui.options);
            let events = ui.video_wheel_gui_scale(&mut self.settings, framebuffer, amount);
            self.ui.options = ui;
            return self.handle_option_events(events);
        }
        let size = self.gui_size();
        let events = self
            .ui
            .options
            .wheel(&mut self.settings, size, cursor, framebuffer, amount);
        self.handle_option_events(events)
    }
    /// Mouse buttons pressed while a key is being bound.
    pub(super) fn options_waiting_for_key(&self) -> bool {
        self.ui.options.selected_key.is_some()
    }
    pub(super) fn options_bind_mouse(&mut self, button: MouseButton) -> Result<()> {
        self.ui.options.modifiers = self.modifiers().bits;
        let events = self.ui.options.bind_mouse(&mut self.settings, button);
        self.handle_option_events(events)
    }
    pub(super) fn handle_option_events(&mut self, events: Vec<Event>) -> Result<()> {
        for e in events {
            match e {
                // A test uses the exact installed package set in its private home.
                // Never hand off to an installer or a separate tuning process.
                Event::InstallMod(_) | Event::DownloadPack(_) | Event::GraphicsBenchmark(_)
                    if self.options.agent_session.is_some() =>
                {
                    log::warn!(
                        "Horizon: installs, downloads and tuning are unavailable in an agent session"
                    );
                }
                Event::ButtonClick => self.audio.play_button_click(),
                Event::GraphicsBenchmark(action) => {
                    // The title remains interactive after resource loading hands it off to Game.
                    if self.title.is_some()
                        && super::graphics_tuning::action(action, &mut self.settings)
                    {
                        self.settings.save(&Self::options_path());
                        self.apply_settings();
                    }
                }
                Event::DebugEntriesChanged => self.debug_entries.invalidate(),
                Event::Changed => {
                    self.settings.save(&Self::options_path());
                    self.settings.keys.sync_action_bindings();
                    self.apply_settings();
                    self.switch_mods();
                    self.sync_native_switches();
                    self.sync_pregen_option();
                    self.sync_agent_control();
                    self.ui.options.agent_status = self.agent_status_lines();
                }
                Event::SliderDrag => {
                    self.apply_settings();
                }
                // Options.createSoundSliderOptionInstance: the preview plays
                // only without a level (on the title screen's options).
                Event::Volume(source, volume) if self.title.is_some() => {
                    self.audio.preview(source, volume);
                }
                Event::Volume(..) => {}
                Event::CopyAgentDetails => {
                    use horizon_client::clipboard::Clipboard;
                    let text = self.agent_details();
                    self.clipboard.set(&text);
                }
                // The AI Agent page's repro buttons (game/runtime/repro.rs).
                Event::ToggleRecording => self.toggle_recording_key(),
                Event::ExportRepro => self.export_repro_key(),
                // The Music page: the situations' tracks, and playing one now.
                Event::ListMusicTracks => self.ui.options.music_groups = self.music_groups(),
                Event::PlayMusicTrack(event, track) => self.play_music_track(&event, &track),
                Event::Close if self.ui.options.resource_error.is_some() => {}
                Event::Close => {
                    self.settings.save(&Self::options_path());
                    let to_game = self.options_from_title;
                    let back = if let Some(screen) = self.panel.recipes_settings_return.take() {
                        screen
                    } else if std::mem::take(&mut self.options_to_world_options) {
                        Screen::WorldOptions
                    } else if self.options_from_title {
                        Screen::Playing
                    } else {
                        Screen::Paused
                    };
                    self.set_screen(back);
                    if (to_game || back == Screen::Playing) && self.screen == Screen::Playing {
                        self.capture(true);
                    }
                    self.dragging = false;
                    // Closed from calibration (horizon-ctl, a lost window): out of it.
                    self.show_calibration((0.0, 0.0));
                }
                Event::Language(code) => {
                    self.load_language(&code);
                }
                Event::Packs(_) => {
                    self.settings.save(&Self::options_path());
                    self.reload_packs();
                }
                Event::PackOptions { entries, chosen } => {
                    super::packs::save_pack_options(&entries, chosen);
                    self.ui.options.pack_configs = super::packs::pack_configs(&self.vanilla_root());
                    self.reload_packs();
                }
                Event::OpenPackFolder => {
                    let dir = super::packs::packs_dir();
                    let _ = std::fs::create_dir_all(&dir);
                    super::packs::open_folder(&dir);
                }
                Event::ImportPacks(paths) => {
                    let additional = self.discover_mod_packs(mod_api::PackType::ClientResources);
                    let vanilla = self.vanilla_root();
                    super::packs::import_resource_packs(
                        &mut self.ui.options,
                        &vanilla,
                        &self.server_packs.active,
                        &paths,
                        &additional,
                    );
                }
                // Horizon's own Add button: the screen picked a hit, the game
                // owns the folder it lands in.
                Event::DownloadPack(i) => {
                    let dir = super::packs::packs_dir();
                    if let Some(screen) = &mut self.ui.options.pack_screen
                        && let Some(browser) = &mut screen.browser
                    {
                        browser.download(i, &dir, horizon_core::VANILLA_VERSION);
                    }
                }
                Event::DataPacks(ids) => {
                    let resources = self.vanilla_root();
                    if let Some(title) = &mut self.title {
                        title.offer_data_packs(&resources, ids);
                    }
                }
                Event::OpenDataPackFolder(dir) => {
                    let _ = std::fs::create_dir_all(&dir);
                    super::packs::open_folder(&dir);
                }
                Event::OpenModFolder => {
                    let dir = Self::game_dir().join(horizon_client::mod_list::DIR);
                    let _ = std::fs::create_dir_all(&dir);
                    super::packs::open_folder(&dir);
                }
                // The Mods screen's links go through ConfirmLinkScreen, back to the options.
                Event::OpenLink(url) => self.confirm_untrusted_link(&url, Screen::Options),
                Event::CopyText(text) => {
                    use horizon_client::clipboard::Clipboard;
                    self.clipboard.set(&text);
                }
                Event::BrowseMods => {
                    let ui = &mut self.ui.options.mod_browser;
                    self.mod_jobs.browse(ui, Self::game_dir());
                }
                Event::InstallMod(id) => {
                    if self.player.is_none() {
                        let ui = &mut self.ui.options.mod_browser;
                        self.mod_jobs.install(ui, Self::game_dir(), id);
                    }
                }
                // The website, through ConfirmLinkScreen as other links.
                Event::OpenModPage(url) => self.confirm_trusted_link(&url, Screen::Options),
                Event::ListShaderPacks => {
                    let (key, _) = horizon_client::shader_pack_list::resolve(
                        &Self::shader_packs_dir(),
                        &self.settings.horizon.shader_pack,
                    );
                    if key != self.settings.horizon.shader_pack {
                        self.settings.set_shader_pick(key);
                        self.settings.save(&Self::options_path());
                    }
                    self.settings.shader_packs =
                        horizon_client::shader_pack_list::list(&Self::shader_packs_dir());
                }
                // Saved; the next frame's `shader_pack_inputs` loads the pick.
                Event::ShaderPack => self.settings.save(&Self::options_path()),
                Event::OpenShaderOptions => self.open_shader_options(),
                Event::ShaderOptions => self.save_shader_options(),
                Event::NativePackOptions(i) => {
                    if let Some(pack) = self.settings.shader_packs.get(i) {
                        pack.save_values(&Self::shader_packs_dir());
                        self.native_shaders.check_now();
                    }
                }
                Event::OpenShaderPackFolder => {
                    let dir = Self::shader_packs_dir();
                    let _ = std::fs::create_dir_all(&dir);
                    super::packs::open_folder(&dir);
                }
                Event::NativeSettings(i) => self.native_settings_refresh(i),
                Event::NativeSetting(i, j) => self.native_setting_event(i, j),
                Event::Credits => self.open_win_screen(false, super::win::Finish::Options),
                Event::HudEditor => self.open_hud_editor(true),
                // AccessibilityOptionsScreen's link button: ConfirmLinkScreen
                // back to the options screen.
                Event::AccessibilityHelp => {
                    self.confirm_trusted_link(ACCESSIBILITY_HELP_LINK, Screen::Options)
                }
                Event::Narrator => self.narrator_status_changed(),
            }
        }
        Ok(())
    }
    /// LanguageManager.setSelected + reload: translations, then re-wrap chat.
    pub(super) fn load_language(&mut self, code: &str) {
        lang::set(lang::Language::load(&[&self.pack.source], code));
        self.refresh_remote_language();
        self.ui.chat.rescale(&self.gui.atlas);
        self.creative_screen.forget_items();
    }
    /// Window.updateFullscreenIfChanged: only a changed option asks the
    /// window to change, so applying settings never undoes a fullscreen
    /// the compositor set up.
    fn apply_fullscreen(&mut self) {
        // A splitscreen guest draws in a window it shares: its option never changes the window.
        if self.options.split_guest {
            return;
        }
        if let Some(w) = self.window.clone() {
            let monitor = w.current_monitor().or_else(|| w.primary_monitor());
            if let Some(modes) = self
                .video_modes
                .refresh(monitor, horizon_client::window::monitor_video_modes)
            {
                self.settings.video_modes = modes;
            }
            let in_video_screen = self.screen == Screen::Options && self.ui.options.video_open();
            let wanted = self.settings.fullscreen;
            let exclusive = self.settings.file.bool("exclusiveFullscreen");
            let preferred = self
                .settings
                .file
                .fullscreen_resolution
                .as_deref()
                .and_then(horizon_client::window::VideoMode::read);
            let leaving = !wanted && w.fullscreen().is_some();
            self.fullscreen
                .apply(&w, wanted, exclusive, preferred, in_video_screen);
            if leaving {
                windowed_again(&w);
            }
        }
    }
    /// Settings that Horizon applies beyond render distance, volume and GUI scale.
    pub(super) fn apply_ui_settings(&mut self) {
        // A dedicated server has no window settings: its Parallel Tick is `server.toml`'s
        // (`HORIZON_PARALLEL_TICK`), and the default Off here would undo its `auto` each time a
        // level opens.
        if self.options.dedicated.is_none() {
            horizon_client::parallel::set_setting(self.settings.horizon.parallel_tick);
        }
        if horizon_client_render::mipmap::set_dither_cutouts(
            self.settings.horizon.dither_cutout_mips,
        ) {
            self.reload_packs();
        }
        self.apply_fullscreen();
        // A failed HDR start that named no driver becomes the window's driver's, and another
        // driver's is dropped, so HDR output is tried again.
        if let Some(driver) = self.renderer.as_ref().and_then(|r| r.hdr_driver())
            && self.settings.horizon.settle_failed_start(driver)
            && let Some(dir) = Self::options_path().parent()
        {
            self.settings.horizon.save(dir);
        }
        self.hold_fullbright();
        let s = &self.settings;
        if let Some(r) = self.renderer.as_mut() {
            r.set_msaa4x(s.horizon.msaa4x);
            r.gamma = s.gamma;
            r.improved_transparency = s.improved_transparency;
            r.set_present_mode(s.vsync, s.horizon.present_mode);
            r.animated_textures = s.horizon.animated_textures;
            r.screenshot_quality = s.horizon.screenshot_quality;
            r.set_mipmap_levels(s.mipmap_levels.max(0) as u32);
            r.set_texture_filtering(
                s.file.int("textureFiltering"),
                s.file.int("maxAnisotropyBit"),
            );
            // Dynamic Resolution's scale where it is on; turned off, it starts over at the floor.
            if !s.horizon.dynamic_resolution {
                self.dynamic_resolution.reset();
            }
            let scale = super::frame_autotune::world_scale(&s.horizon, &self.dynamic_resolution);
            super::frame_autotune::apply_world_post(r, &s.horizon, scale);
            r.set_frame_generation(
                s.horizon.frame_generation != horizon_client::graphics::FrameGeneration::Off,
            );
            r.set_hdr_lighting(s.horizon.hdr_look == horizon_client::graphics::HdrLook::Horizon);
            // Where it is offered (`Renderer::gpu_culling_offer`); unchanged, it does nothing.
            // Auto has it on while its measurements say so (`GpuCullingAuto`), and starts over
            // when the choice is another one.
            let gpu_culling = match s.horizon.gpu_culling {
                horizon_client::graphics::GpuCullingMode::Off => false,
                horizon_client::graphics::GpuCullingMode::On => true,
                horizon_client::graphics::GpuCullingMode::Auto => self.gpu_culling_auto.on(),
            };
            if s.horizon.gpu_culling != horizon_client::graphics::GpuCullingMode::Auto {
                self.gpu_culling_auto.reset();
            }
            let _ = r.set_gpu_culling(gpu_culling);
            r.update_output(
                &s.horizon,
                &Self::options_path().with_file_name(horizon_client::graphics::HDR_MARKER),
            );
        }
        let mut volumes = s.volumes;
        volumes[0] = 1.0;
        // Splitscreen: the speakers are P1's, and so are their volumes.
        if !self.options.split_guest {
            horizon_client::settings::set_source_volumes(volumes);
        }
        super::narrator::sync(s);
        let chat = s.chat_options();
        let rescale = {
            let o = &self.ui.chat.options;
            o.width != chat.width || o.scale != chat.scale || o.line_spacing != chat.line_spacing
        };
        self.ui.chat.options = chat;
        if rescale {
            self.ui.chat.rescale(&self.gui.atlas);
        }
        let font = &mut self.gui.atlas.font;
        if font.uniform != s.force_unicode || font.japanese != s.japanese_glyphs {
            font.uniform = s.force_unicode;
            font.japanese = s.japanese_glyphs;
            font.reset_cache();
            self.ui.chat.rescale(&self.gui.atlas);
        }
        self.notify_window_resize();
        // The GUI scale is part of the screen's size (`Screen.resize`): a
        // change remakes its build before this frame draws it.
        self.build_screen();
        // 3D skin layers: a skin's slabs are built when it is resolved, so a
        // change here rebuilds the players already on screen (the Options
        // screen keeps resolving them every frame; this covers the console
        // and a setting restored from options.txt at start).
        if self.title.is_none() {
            self.update_remote_skins();
        }
    }
    pub(super) fn resize_state_of(&self, size: winit::dpi::PhysicalSize<u32>) -> ResizeState {
        let viewport = self
            .renderer
            .as_ref()
            .map_or([size.width, size.height], |r| {
                [r.config.width, r.config.height]
            });
        ResizeState {
            size,
            gui_size: horizon_client::window::GuiSize::new(
                viewport,
                self.settings.gui_scale,
                self.settings.force_unicode,
            )
            .size,
        }
    }
    /// Fires `window_resize` once when the physical or GUI-scaled dimensions change.
    pub(super) fn notify_window_resize(&mut self) {
        let size = if self.options.agent_rendered() {
            let Some(renderer) = &self.renderer else {
                return;
            };
            winit::dpi::PhysicalSize::new(renderer.config.width, renderer.config.height)
        } else if let Some(window) = &self.window {
            window.inner_size()
        } else {
            return;
        };
        let now = self.resize_state_of(size);
        if now.differs_from(&mut self.resize_state) {
            if self.options.agent_rendered() {
                self.ui_wait.clicked();
            }
            if let Some(position) = self.cursor.physical {
                // pad_follow_resize needs the old GUI point until the new layout is drawn.
                // Its synthesized window position is no longer a valid drag origin.
                if (self.pad.in_use || self.pad.menu.keyboard)
                    && self.pad.menu.pos == Some(self.cursor.input())
                {
                    self.cursor.physical = None;
                } else if let Some(metrics) = self.pointer_metrics() {
                    self.cursor = metrics.project(position);
                }
            }
            self.native_window_resize(
                now.size.width,
                now.size.height,
                now.gui_size[0],
                now.gui_size[1],
            );
            self.build_screen();
        }
    }
    /// `Window.updateFullscreenState`: a fullscreen change made by the window
    /// system is adopted by the option (`Minecraft.fullscreenStateChanged`).
    pub(super) fn observe_fullscreen(&mut self) {
        // HDR calibration's own fullscreen is not the player's option: it
        // goes back to what it was when the calibration ends.
        if self.ui.options.calibration_window.is_some() {
            return;
        }
        let Some(w) = &self.window else { return };
        if self.options.split_guest {
            return;
        }
        if let Some(now) = self.fullscreen.observe(w.fullscreen().is_some())
            && self.settings.fullscreen != now
        {
            self.settings.fullscreen = now;
            self.settings.save(&Self::options_path());
            self.notify_window_resize();
        }
    }
    /// F11 (key.fullscreen): Window.toggleFullScreen, remembered in options.txt.
    pub(super) fn toggle_fullscreen(&mut self) {
        // Splitscreen: another player's F11 toggles the window it plays in, kept out of its
        // options (a profile that saved it would turn the next window fullscreen on joining).
        if self.options.split_guest {
            // Window 1 is P1's: its fullscreen follows P1's option, not a guest's key.
            if self.options.split_in_main_window {
                return;
            }
            if let Some(w) = &self.window {
                let on = w.fullscreen().is_none();
                if on {
                    let borderless = horizon_client::window::borderless_fullscreen(w);
                    horizon_client::window::enter_fullscreen(w, borderless);
                } else {
                    w.set_fullscreen(None);
                    windowed_again(w);
                }
            }
            return;
        }
        self.settings.fullscreen = !self.settings.fullscreen;
        self.settings.save(&Self::options_path());
        self.apply_ui_settings();
    }
    /// `FramerateLimitTracker.getFramerateLimit`: the Max Framerate option,
    /// throttled when minimised, idle, or in a menu without a world.
    pub(super) fn frame_context(&self) -> FrameContext {
        FrameContext {
            inactivity: if self.settings.inactivity_fps_limit == "minimized" {
                InactivityFpsLimit::Minimized
            } else {
                InactivityFpsLimit::Afk
            },
            iconified: self
                .window
                .as_ref()
                .is_some_and(|w| w.is_minimized().unwrap_or(false)),
            focused: self.focused,
            // Window.isExclusiveFullscreen.
            exclusive_fullscreen: self
                .window
                .as_ref()
                .is_some_and(|w| matches!(w.fullscreen(), Some(Fullscreen::Exclusive(_)))),
            now_ms: self.started.elapsed().as_millis() as i64,
            latest_input_ms: self.last_input.duration_since(self.started).as_millis() as i64,
            has_level: self.title.is_none(),
            has_screen: self.title.is_some() || self.screen != super::Screen::Playing,
            has_overlay: false,
        }
    }

    pub(super) fn framerate_limit_and_cap(&self, context: FrameContext) -> FrameLimit {
        resolve_framerate_limit(
            framerate_limit(self.settings.max_fps as i32, context),
            |limit| {
                self.settings
                    .horizon
                    .battery_limit(limit, context.has_level, self.focused)
            },
            self.title.is_some() && super::graphics_tuning::running(),
            |hooked| {
                self.native_framerate_limit(
                    self.focused,
                    context.iconified,
                    self.title.is_none(),
                    hooked,
                );
            },
        )
    }
    /// `FramerateLimitTracker.getFramerateLimit`: the Max Framerate option,
    /// throttled when minimised, idle, or in a menu without a world.
    #[allow(dead_code)]
    pub(super) fn framerate_limit(&self) -> i32 {
        self.framerate_limit_and_cap(self.frame_context()).value
    }
    /// The limit and cap source this frame's draw was answered with, asking only when no draw has
    /// answered yet: splitscreen pacing and the debug overlay reuse the draw's answer, so a
    /// stateful listener is asked once per frame and its chosen answer (even `0`) is the one paced.
    pub(super) fn frame_limit_and_cap_answer(&self) -> FrameLimit {
        self.framerate_limit_answer
            .unwrap_or_else(|| self.framerate_limit_and_cap(self.frame_context()))
    }
    /// The limit this frame's draw was answered with (see `frame_limit_and_cap_answer`).
    pub(super) fn frame_limit_answer(&self) -> i32 {
        self.frame_limit_and_cap_answer().value
    }
    /// Whether a frame answered with `limit` is skipped: a mod's `0` skips rendering and
    /// presenting, except in a scripted frame-count run, whose exit counts rendered frames
    /// and would never end (and would spin, as `limit_frame` does not pace those runs).
    pub(super) fn skips_render(&self, limit: i32) -> bool {
        limit == 0 && self.options.frames.is_none() && self.options.world_frames.is_none()
    }
    /// `Minecraft.runTick`'s frame limiter: `FramerateLimiter.limitDisplayFPS`
    /// below 260 frames per second, sleeping then spin-waiting until the
    /// frame's slot ends (not in scripted frame-count runs). A skipped frame
    /// (`limit <= 0`) waits at 10 frames a second (vanilla's minimised pace)
    /// so ticks, input and the window loop keep running without spinning.
    pub(super) fn limit_frame(&mut self, limit: i32) {
        if self.options.frames.is_some() || self.options.paced_by_split {
            return;
        }
        let limit = if limit <= 0 { 10 } else { limit };
        match self.settings.horizon.pacing {
            horizon_client::graphics::Pacing::Precise => {
                horizon_client::window::end_frame(&mut self.limiter, limit, &mut self.frame_clock)
            }
            horizon_client::graphics::Pacing::Efficient => {
                let mut clock = horizon_client::window::SleepingClock(self.frame_clock);
                horizon_client::window::end_frame_on_grid(&mut self.limiter, limit, &mut clock);
            }
        }
    }
}

impl Game<'_> {
    /// Fullbright as this window may draw it (`fullbright_held`): the renderer's flag and the
    /// graphics screen's row. Each tick (`tick_frame_visuals`) and when settings apply, so
    /// joining or leaving a server needs no call of its own.
    pub(super) fn hold_fullbright(&mut self) {
        let held = fullbright_held(
            self.remote.as_ref().map(|_| self.integrated.is_some()),
            self.replay.playing(),
        );
        self.settings.fullbright_held = held;
        if let Some(r) = self.renderer.as_mut() {
            r.fullbright = self.settings.extras.fullbright && !held;
        }
    }
    /// The fullbright key (`key.fullbright`), from the game: it toggles the extra the Video
    /// settings' switch does, and the next tick's `hold_fullbright` draws it. Reported handled
    /// where the server holds fullbright off too, so the key does nothing else there (the
    /// settings row is hidden in that state, and the key says nothing either).
    pub(super) fn fullbright_key_press(&mut self, name: &str) -> bool {
        if self.screen != Screen::Playing
            || self.settings.keys.get("key.fullbright") != name
            || name == "key.keyboard.unknown"
        {
            return false;
        }
        self.set_fullbright(!self.fullbright());
        true
    }
}

/// Fullbright is held off on another's server, where it would light what the server shows
/// dark: a connection without this window's integrated server, as a multiplayer server
/// or a LAN guest has. Single player, a LAN host and Replay Studio keep it.
/// `connection`: none, or whether it plays on this window's integrated server.
fn fullbright_held(connection: Option<bool>, studio: bool) -> bool {
    connection == Some(false) && !studio
}

/// The named device can be a connected pad that has not driven the game yet.
fn detected_controller_style(
    device: Option<&horizon_client::controller_ui::Device>,
    fallback: horizon_client::gamepad::GlyphStyle,
) -> horizon_client::gamepad::GlyphStyle {
    device.map_or(fallback, |d| {
        horizon_client::gamepad::GlyphStyle::of_device(d.vendor, d.product)
    })
}

/// Out of fullscreen, a window that splitscreen opened to fill a monitor (no border, the
/// monitor's size) is a window again: its border back and, still covering the monitor, the game's
/// first size (854 x 480) in the middle of it, to be moved and sized.
fn windowed_again(w: &winit::window::Window) {
    // Only those: an ordinary window has its border, and its own size comes back by itself.
    if w.is_decorated() {
        return;
    }
    w.set_decorations(true);
    let Some(m) = w.current_monitor() else {
        return;
    };
    let (size, screen) = (w.inner_size(), m.size());
    if size.width >= screen.width && size.height >= screen.height {
        let scale = m.scale_factor();
        let small = winit::dpi::LogicalSize::new(854.0, 480.0).to_physical::<u32>(scale);
        let _ = w.request_inner_size(small);
        let at = m.position();
        w.set_outer_position(winit::dpi::PhysicalPosition::new(
            at.x + (screen.width.saturating_sub(small.width) / 2) as i32,
            at.y + (screen.height.saturating_sub(small.height) / 2) as i32,
        ));
    }
}

#[cfg(test)]
mod resize_state_tests {
    use super::ResizeState;
    use winit::dpi::PhysicalSize;

    fn state(width: u32, unicode: bool) -> ResizeState {
        ResizeState {
            size: PhysicalSize::new(width, 720),
            gui_size: horizon_client::window::GuiSize::new([width, 720], 3, unicode).size,
        }
    }

    #[test]
    #[ignore = "daily"]
    fn viewport_resize_notifications_follow_each_player() {
        // Winit permits only one event loop per process, even after it is dropped.
        if crate::game::native_entity_refs::tests::run_fresh_cases(
            "game::options::resize_state_tests::viewport_resize_notifications_follow_each_player",
            "HORIZON_RESIZE_STATE_CHILD",
            &["window"],
        ) {
            return;
        }
        use mod_api::{ClientHost, Hooks, ModEntry, WindowResizeEvent};
        use mod_platform::testing::with_mods;
        use std::sync::{Arc, Mutex};
        struct Listener(Arc<Mutex<Vec<(u32, u32, u32, u32)>>>);
        #[mod_api::__subscriptions]
        impl Hooks for Listener {
            fn window_resize(&self, _: &mut dyn ClientHost, event: &mut WindowResizeEvent) {
                self.0.lock().unwrap().push((
                    event.width,
                    event.height,
                    event.gui_width,
                    event.gui_height,
                ));
            }
        }
        let events = Arc::new(Mutex::new(Vec::new()));
        let mut builder = winit::event_loop::EventLoop::builder();
        #[cfg(target_os = "linux")]
        {
            use winit::platform::x11::EventLoopBuilderExtX11;
            builder.with_x11().with_any_thread(true);
        }
        let event_loop = builder.build().unwrap();
        #[allow(deprecated)]
        let window = Arc::new(
            event_loop
                .create_window(
                    winit::window::Window::default_attributes()
                        .with_visible(false)
                        .with_inner_size(PhysicalSize::new(1920, 1080)),
                )
                .unwrap(),
        );
        assert_eq!(window.inner_size(), PhysicalSize::new(1920, 1080));
        let mods = vec![ModEntry::new("resize", Box::new(Listener(events.clone())))].into();
        with_mods(mods, || {
            for (scale, expected) in [(0, (320, 360)), (2, (480, 540))] {
                super::super::native_entity_refs::tests::with_client_game(|game| {
                    game.options.offscreen = true;
                    game.window = Some(window.clone());
                    game.renderer = Some(game.new_renderer(window.clone()).unwrap());
                    game.renderer.as_mut().unwrap().resize(960, 1080);
                    game.settings.gui_scale = scale;
                    game.settings.force_unicode = false;
                    game.notify_window_resize();
                    game.notify_window_resize();
                    assert_eq!(
                        events.lock().unwrap().pop(),
                        Some((1920, 1080, expected.0, expected.1))
                    );
                    assert!(events.lock().unwrap().is_empty());
                    game.renderer.as_mut().unwrap().resize(1920, 1080);
                    game.notify_window_resize();
                    let gui = horizon_client::window::GuiSize::new([1920, 1080], scale, false).size;
                    assert_eq!(
                        events.lock().unwrap().pop(),
                        Some((1920, 1080, gui[0], gui[1]))
                    );
                    game.notify_window_resize();
                    assert!(events.lock().unwrap().is_empty());
                });
            }
        });
    }

    /// One resize event that also flips fullscreen is observed twice (by the fullscreen
    /// observer and by the resize handler) but reported once.
    #[test]
    fn overlapping_observers_report_a_change_once() {
        let mut last = Some(state(640, false));
        let now = state(800, true);
        assert!(now.differs_from(&mut last));
        assert!(!now.differs_from(&mut last));
    }

    /// A settings-only change at an unchanged physical size still reports.
    #[test]
    fn a_settings_only_change_reports() {
        let mut last = Some(state(960, false));
        assert!(!state(960, false).differs_from(&mut last));
        assert!(state(960, true).differs_from(&mut last));
    }
    #[test]
    fn settings_that_leave_dimensions_unchanged_do_not_report() {
        let size = PhysicalSize::new(1280, 960);
        let before = ResizeState {
            size,
            gui_size: horizon_client::window::GuiSize::new([1280, 960], 2, false).size,
        };
        let mut last = Some(before);
        let unicode = ResizeState {
            size,
            gui_size: horizon_client::window::GuiSize::new([1280, 960], 2, true).size,
        };
        assert!(!unicode.differs_from(&mut last));
        let automatic = ResizeState {
            size,
            gui_size: horizon_client::window::GuiSize::new([1280, 960], 0, false).size,
        };
        assert!(automatic.differs_from(&mut last));
        let larger_limit = ResizeState {
            size,
            gui_size: horizon_client::window::GuiSize::new([1280, 960], 100, false).size,
        };
        assert!(!larger_limit.differs_from(&mut last));
    }
}

#[cfg(test)]
mod parallel_tick_tests {
    /// A dedicated server keeps the Auto its `server.toml` asked for: applying the (window)
    /// settings, as opening a world or a level does, leaves it, where a client's settings apply.
    #[test]
    #[ignore = "daily"]
    fn a_dedicated_server_keeps_its_auto_over_the_settings() {
        crate::game::in_own_process(
            "game::options::parallel_tick_tests::a_dedicated_server_keeps_its_auto_over_the_settings",
            || {
                crate::game::native_entity_refs::tests::with_game(|game| {
                    use horizon_client::graphics::ParallelTickMode;
                    game.settings.horizon.parallel_tick = ParallelTickMode::Off;
                    horizon_client::parallel::set_setting(ParallelTickMode::Auto);
                    game.options.dedicated = Some(Vec::new());
                    game.apply_ui_settings();
                    assert_eq!(
                        horizon_client::parallel::status().0,
                        "auto",
                        "the server's Auto"
                    );
                    game.options.dedicated = None;
                    game.apply_ui_settings();
                    assert_eq!(
                        horizon_client::parallel::status().0,
                        "off",
                        "a window's setting"
                    );
                });
            },
        );
    }
}

#[cfg(test)]
mod fullbright_tests {
    use super::fullbright_held;

    #[test]
    fn fullbright_is_held_only_on_another_servers_world() {
        // The title screen, with no connection.
        assert!(!fullbright_held(None, false));
        // Single player and a LAN host play their own save; so does a splitscreen seat in P1's.
        assert!(!fullbright_held(Some(true), false));
        // A multiplayer server, or another player's world opened to LAN.
        assert!(fullbright_held(Some(false), false));
        // Replay Studio plays a recording, not a server.
        assert!(!fullbright_held(Some(false), true));
    }
}

#[cfg(test)]
mod controller_context_tests {
    use super::detected_controller_style;
    use horizon_client::{controller_ui::Device, gamepad::GlyphStyle};

    #[test]
    fn detected_style_follows_the_named_device_even_before_it_is_used() {
        let mut device = Device {
            name: "pad".into(),
            vendor: Some(0x054c),
            product: None,
        };
        assert_eq!(
            detected_controller_style(Some(&device), GlyphStyle::Xbox),
            GlyphStyle::PlayStation
        );
        device.vendor = Some(0x057e);
        assert_eq!(
            detected_controller_style(Some(&device), GlyphStyle::PlayStation),
            GlyphStyle::Nintendo
        );
        assert_eq!(
            detected_controller_style(None, GlyphStyle::PlayStation),
            GlyphStyle::PlayStation
        );
    }
}

#[cfg(test)]
mod frame_cap_tests {
    use super::{FrameLimit, resolve_framerate_limit};
    use horizon_client::graphics::Graphics;
    use horizon_client::lang::{self, Language};

    fn assert_limit(limit: FrameLimit, expected: i32, label: &str) {
        assert_eq!(limit.value, expected);
        if cfg!(feature = "horizon-extras") {
            assert_eq!(limit.to_string(), label);
        } else {
            assert_eq!(limit.to_string(), expected.to_string());
        }
    }

    #[test]
    fn frame_cap_tracks_only_strict_reductions() {
        let graphics = Graphics {
            battery: true,
            ..Default::default()
        };
        let language = Language::of(
            "ru_ru",
            [
                ("Battery Mode".into(), "Энергосбережение".into()),
                ("horizon.mods.browse.project".into(), "Мод".into()),
            ],
        );
        let (_, missed) = lang::scoped(language, || {
            for (vanilla, focused, expected, label) in [
                (260, true, 60, "60 (Энергосбережение)"),
                (260, false, 30, "30 (Энергосбережение)"),
                (60, true, 60, "60"),
                (30, false, 30, "30"),
                (10, true, 10, "10"),
            ] {
                let limit = resolve_framerate_limit(
                    vanilla,
                    |fps| graphics.battery_limit(fps, true, focused),
                    false,
                    |_| {},
                );
                assert_limit(limit, expected, label);
            }
            let unlimited = resolve_framerate_limit(260, |fps| fps, false, |_| {});
            assert_eq!(unlimited.to_string(), "inf");

            for (vanilla, battery, tuning, input, request, expected, label) in [
                (260, 260, false, 260, 45, 45, "45 (Мод)"),
                (260, 60, false, 60, 30, 30, "30 (Мод)"),
                (260, 60, false, 60, 60, 60, "60 (Энергосбережение)"),
                (260, 60, false, 60, 120, 120, "120 (Мод)"),
                (120, 120, false, 120, 0, 0, "0 (Мод)"),
                (120, 120, false, 120, -1, 120, "120"),
                (60, 30, true, 8, 8, 8, "8"),
                (60, 30, true, 8, 5, 5, "5 (Мод)"),
            ] {
                let mut calls = 0;
                let limit = resolve_framerate_limit(
                    vanilla,
                    |_| battery,
                    tuning,
                    |limit| {
                        calls += 1;
                        assert_eq!(*limit, input);
                        *limit = request;
                    },
                );
                assert_eq!(calls, 1);
                assert_limit(limit, expected, label);
            }
        });
        assert!(missed.is_empty());
    }
}
