//! The interactive title before world resources exist. Uses only the menu
//! atlas/panorama; transfers the actual screen and queued entry to Game.
use super::event_loop::EventLoopCtl;
use super::key_focus::{self, Act};
use super::*;
use horizon_client::{
    clipboard::{self, AppendSelection, SystemClipboard},
    options_ui::{Event, OptionsUi, Page},
    widgets::{Kind, Target},
};
use winit::{event::KeyEvent, keyboard::ModifiersState};

#[derive(Default)]
pub(super) struct StartupMenu {
    title: Option<Title>,
    options: OptionsUi,
    options_open: bool,
    /// The credits from Credits & Attribution, and their last frame.
    win: Option<(horizon_client::win_screen::WinScreen, Instant)>,
    root: PathBuf,
    /// The merged pack source once the loader publishes it: the language list
    /// and load read it (as the in-game screen reads its pack), falling back
    /// to the prepared root alone before it arrives.
    source: Option<horizon_assets::resource_source::ResourceSource>,
    cursor: GuiPointer,
    pointer: (f64, f64),
    modifiers: ModifiersState,
    physical_keys: HashSet<KeyCode>,
    dragging: bool,
    clipboard: SystemClipboard,
    selection: AppendSelection,
    /// Narrator candidate, admitted only once Game can supply a ClientHost.
    pending_narrator_toast: Option<horizon_client::toasts::SystemToast>,
    pub(super) left_exclusive: bool,
    /// The screens' narration, handed to the game with the title (which
    /// stays the screen already opened).
    narration: horizon_client::screen_narrator::ScreenNarrator,
    /// Frames drawn, for `widgets::end_frame`.
    frames: u64,
    /// The keyboard's focus (`key_focus`: Tab, the arrows, Enter); the
    /// pointer sits on it, as in the game.
    key_focus: Option<Target>,
    /// The focused slider's arrows change its value (`canChangeValue`).
    key_slider_edit: bool,
    /// What the last click landed on, for the next Tab or arrow.
    key_origin: Option<[f32; 4]>,
    /// The focused slider being nudged and where the keyboard put its handle.
    key_nudge: Option<([f32; 4], f32)>,
    /// A click the keyboard sends is being handled.
    key_synthetic: bool,
    /// The screen the keyboard's focus is on (`key_screen`).
    key_screen: u64,
    /// The screen (`Self::key_screen`) the title's click focus belongs to:
    /// another one in front drops it, as `Gui.setScreen` drops the focus of
    /// the screen it leaves (`Screen.clearFocus`).
    focus_screen: u64,
    pub pending: Option<PendingWorldEntry>,
    /// Quick play's world does not exist: the title opens on its error.
    quick_play_failed: bool,
    pub reload_packs: bool,
    /// Browse mods' worker (`mod_browser`).
    mod_jobs: super::mod_browser::Jobs,
    perf: horizon_client::telemetry::Session,
}

/// `QuickPlay.joinMultiplayerWorld`: an address the server list lacks is saved
/// first, as a hidden entry, so the server's resource pack answer is kept.
fn quick_play_server(saves: &std::path::Path, address: &str, name: String) -> PendingWorldEntry {
    horizon_client::multiplayer::remember_direct_join(saves, address);
    PendingWorldEntry::Server {
        address: address.to_owned(),
        server_name: None,
        name,
        cookies: None,
        lan: false,
        realm: false,
        quick_play: true,
    }
}

impl StartupMenu {
    /// Forgets the keys held down, for a window that takes over from another.
    pub fn release_keys(&mut self) {
        self.physical_keys.clear();
        self.modifiers = ModifiersState::empty();
    }
    pub fn new(options: &Options, pack_error: Option<&str>) -> Result<Self> {
        let pending = if let Some(address) = &options.server {
            Some(quick_play_server(
                &super::server_packs::saves(),
                address,
                options.player_name(),
            ))
        } else {
            options
                .world
                .as_ref()
                .map(|folder| PendingWorldEntry::Local {
                    folder: folder.clone(),
                    name: None,
                    seed: options.seed,
                    creative: options.creative,
                    create: None,
                    existing_only: false,
                })
        };
        let mut menu = Self {
            pending,
            quick_play_failed: options.quick_play_failed,
            ..Default::default()
        };
        menu.root = options.resources.clone();
        if let Some(error) = pack_error {
            menu.options.open_at(false, Page::Packs);
            menu.options.resource_error = Some(error.to_owned());
            menu.options_open = true;
        }
        Ok(menu)
    }

    /// The languages the menu offers: from the merged pack source once it
    /// arrived, else from the prepared root alone.
    fn languages(&self) -> Vec<horizon_client::lang::LanguageInfo> {
        match &self.source {
            Some(source) => horizon_client::lang::available(&[source]),
            None => horizon_client::lang::available(&[
                &horizon_assets::resource_source::ResourceSource::directory(self.root.clone()),
            ]),
        }
    }

    /// `settings.language` loaded the same way: a pack language selected in
    /// this menu keeps its pack's files.
    fn load_language(&self, code: &str) -> horizon_client::lang::Language {
        match &self.source {
            Some(source) => horizon_client::lang::Language::load(&[source], code),
            None => horizon_client::lang::Language::load(
                &[&horizon_assets::resource_source::ResourceSource::directory(
                    self.root.clone(),
                )],
                code,
            ),
        }
    }

    pub(super) fn set_root(
        &mut self,
        root: PathBuf,
        source: horizon_assets::resource_source::ResourceSource,
        settings: &Settings,
        additional_data: Arc<[Arc<horizon_client::datapack::DataPack>]>,
        splashes: &str,
    ) {
        horizon_client::ui::load_metadata(&source);
        self.source = Some(source);
        horizon_client::lang::set(self.load_language(&settings.language));
        self.root = root;
        if self.title.is_none() {
            let mut title = Title::new(
                std::env::current_dir().unwrap_or_default().join("saves"),
                &self.root,
                splashes,
            );
            title.last_server = settings.file.string("lastServer");
            title.skip_multiplayer_warning = settings.file.bool("skipMultiplayerWarning");
            // Gui.addInitialScreens: the accessibility onboarding comes first.
            if settings.file.bool("onboardAccessibility") {
                title.start_onboarding();
            } else if self.quick_play_failed {
                title.mode = horizon_client::title::Mode::Multiplayer(
                    horizon_client::multiplayer::Screen::quick_play_failed(),
                );
            }
            self.title = Some(title);
        }
        if let Some(title) = &mut self.title {
            title.set_additional_data_packs(additional_data);
        }
    }

    pub(super) fn handoff(&mut self, game: &mut Game<'_>) {
        let registry = Arc::new(crate::game::api_values::game_rule_registry());
        if let Some(PendingWorldEntry::Local {
            create: Some(options),
            ..
        }) = &mut self.pending
        {
            options.rules.rebind_registry(registry.clone());
        }
        if let Some(title) = &mut self.title {
            title.set_rule_registry(registry);
        }
        // The startup menu's title is the game's from here: its hooks fire now.
        match self.title.take() {
            Some(title) => {
                let title = title.with_user(|| game.options.player_name());
                game.show_title_with_registry(title);
            }
            None => game.title = None,
        }
        if self.left_exclusive {
            use horizon_client::{text::Text, toasts::SystemToast};
            let notice = SystemToast::new(
                Text::tr("horizon.window.recovered_title", &[]),
                Some(Text::tr("horizon.window.recovered_message", &[])),
            );
            if let Some(toast) = game.add_system_toast(notice)
                && let Some(title) = &mut game.title
            {
                title.apply_toast(toast);
            }
        }
        game.pending_entry = self.pending.take();
        // The player went elsewhere while the game loaded.
        if !matches!(
            game.pending_entry,
            Some(PendingWorldEntry::Server {
                quick_play: true,
                ..
            })
        ) {
            horizon_client::net::early_login::cancel();
        }
        game.perf = std::mem::take(&mut self.perf);
        game.mod_jobs = std::mem::take(&mut self.mod_jobs);
        game.cursor = self.cursor;
        game.modifiers = self.modifiers;
        game.physical_keys = std::mem::take(&mut self.physical_keys);
        game.clipboard = std::mem::take(&mut self.clipboard);
        game.text_selection = std::mem::take(&mut self.selection);
        game.narrator_toast = self
            .pending_narrator_toast
            .take()
            .and_then(|toast| game.add_system_toast(toast));
        game.narration = std::mem::take(&mut self.narration);
        // Preserve an existing resource-error screen opened by start_game.
        if self.options_open {
            let resource_error = game.ui.options.resource_error.take();
            game.ui.options = std::mem::take(&mut self.options);
            game.ui.options.resource_error =
                game.ui.options.resource_error.take().or(resource_error);
            game.set_screen(Screen::Options);
            game.options_from_title = true;
            game.dragging = self.dragging;
        }
        // After the Options the menu had open are back, so it isn't asked behind them.
        game.show_graphics_api_notice();
        if let Some(focus) = self.key_focus.take() {
            game.key_focus_adopt(focus, self.key_slider_edit);
        }
    }

    /// After a frame is drawn: its widgets become the last frame's, and the
    /// open screen's narration reads them (`Gui.update`'s
    /// `handleDelayedNarration`). `gui` is the GUI size.
    pub(super) fn frame_drawn(&mut self, gui: (f32, f32)) {
        self.frames += 1;
        horizon_client::widgets::end_frame(self.frames);
        // The keyboard's focus follows its widget, or starts again on a new
        // screen.
        if let Some(focus) = self.key_focus {
            let targets = key_focus::keyboard_targets(
                key_focus::on_screen(key_focus::drawn_targets(), gui),
                false,
                true,
            );
            let screen = self.key_screen();
            self.key_focus = if screen == self.key_screen {
                key_focus::follow(focus, &targets)
            } else {
                // Screen.setInitialFocus: a forward Tab from nothing.
                self.key_screen = screen;
                key_focus::tab_step(&targets, None, true).map(|i| targets[i])
            };
            if let Some(now) = self.key_focus
                && now.rect != focus.rect
            {
                self.cursor = now.center().into();
                self.key_nudge = None;
            }
        }
        self.narration
            .frame(gui, self.cursor.pixel(), self.key_focus.map(|t| t.rect));
    }

    /// Which screen is open, as far as the keyboard's focus cares.
    fn key_screen(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        (self.options_open, self.win.is_some()).hash(&mut hasher);
        std::mem::discriminant(&self.options.page()).hash(&mut hasher);
        self.title.as_ref().map(Title::screen_key).hash(&mut hasher);
        hasher.finish()
    }

    /// The keyboard lets go of the focus (the real mouse is used): it stays
    /// where the next Tab or arrow goes on from. Whether it had it.
    fn key_focus_release(&mut self) -> bool {
        let Some(focus) = self.key_focus.take() else {
            return false;
        };
        self.key_origin = Some(focus.rect);
        self.key_nudge = None;
        true
    }

    /// Drop only the host's navigation state, not Title's UUID/column focus.
    fn clear_key_focus(&mut self) {
        self.key_focus = None;
        self.key_origin = None;
        self.key_nudge = None;
        self.key_slider_edit = false;
    }

    /// The tab bar gets its shortcuts before generic focus navigation.
    fn title_tab_key(&mut self, key: KeyCode) -> bool {
        let ctrl = if cfg!(target_os = "macos") {
            self.modifiers.super_key()
        } else {
            self.modifiers.control_key()
        };
        let handled = self
            .title
            .as_mut()
            .and_then(|title| title.tab_bar_key(key, ctrl, self.modifiers.shift_key()));
        if handled == Some(true) {
            self.clear_key_focus();
        }
        handled.is_some()
    }

    fn queue_entry(&mut self, action: Action, player_name: String) {
        let entry = match action {
            Action::Play { folder } => PendingWorldEntry::Local {
                folder,
                name: None,
                seed: None,
                creative: false,
                create: None,
                existing_only: true,
            },
            Action::Create {
                folder,
                name,
                seed,
                creative,
                options,
            } => PendingWorldEntry::Local {
                folder,
                name: Some(name),
                seed,
                creative,
                create: Some(Box::new(options)),
                existing_only: false,
            },
            Action::Connect {
                address,
                lan,
                realm,
                server_name,
            } => PendingWorldEntry::Server {
                address,
                server_name,
                name: player_name,
                cookies: None,
                lan,
                realm,
                quick_play: false,
            },
            _ => return,
        };
        self.pending = Some(entry);
        self.perf.world_opening();
    }

    fn shortcut(&mut self, event: &KeyEvent) -> Option<clipboard::EditShortcut> {
        let edit = if cfg!(target_os = "macos") {
            self.modifiers.super_key()
        } else {
            self.modifiers.control_key()
        };
        clipboard::edit_shortcut(
            clipboard::shortcut_letter(&event.logical_key, event.physical_key),
            edit,
            self.modifiers.shift_key(),
            self.modifiers.alt_key(),
        )
    }

    /// `InputWithModifiers.hasControlDownWithQuirk`, as in `Game`'s: the
    /// edit shortcuts' modifier held on the keyboard, read from the
    /// physical keys as well as the live modifiers word.
    fn has_control_down_with_quirk(&self) -> bool {
        let held = |keys: [KeyCode; 2]| keys.iter().any(|k| self.physical_keys.contains(k));
        if cfg!(target_os = "macos") {
            self.modifiers.super_key() || held([KeyCode::SuperLeft, KeyCode::SuperRight])
        } else {
            self.modifiers.control_key() || held([KeyCode::ControlLeft, KeyCode::ControlRight])
        }
    }

    /// `Screen.keyPressed` on the title screens: the action a key starts (Enter confirms, see `confirm_key` in title.rs).
    fn title_key(&mut self, event: &KeyEvent, viewport: (f32, f32)) -> Action {
        let shortcut = self.shortcut(event);
        self.title_key_code(
            event.physical_key,
            event.text.as_deref(),
            shortcut,
            viewport,
        )
    }

    /// `title_key`'s press on `physical_key` (`text`: what it types;
    /// `shortcut`: the press as an edit shortcut).
    fn title_key_code(
        &mut self,
        physical_key: PhysicalKey,
        text: Option<&str>,
        shortcut: Option<clipboard::EditShortcut>,
        viewport: (f32, f32),
    ) -> Action {
        // `TabNavigationBar.keyPressed` comes before the open tab's own widgets.
        if let PhysicalKey::Code(key) = physical_key
            && self.title_tab_key(key)
        {
            return Action::None;
        }
        let edit_ctrl = self.has_control_down_with_quirk();
        let Some(title) = &mut self.title else {
            return Action::None;
        };
        if let Some(shortcut) = shortcut {
            if title.has_caret_field() {
                title.field_shortcut(shortcut, &mut self.clipboard);
            } else if let Some((id, value, max)) = title.focused_field()
                && self
                    .selection
                    .apply(id, value, shortcut, &mut self.clipboard, |v, t| {
                        clipboard::append_limited(v, t, max)
                    })
            {
                title.search_changed();
            }
            return Action::None;
        }
        match physical_key {
            PhysicalKey::Code(KeyCode::Escape) => title.escape(),
            PhysicalKey::Code(KeyCode::F5) => title.refresh_servers(),
            PhysicalKey::Code(key) if title.page_missing_mods(key, viewport) => {}
            PhysicalKey::Code(KeyCode::Tab) => {
                title.tab_dir(self.modifiers.shift_key(), viewport);
            }
            PhysicalKey::Code(KeyCode::Enter | KeyCode::NumpadEnter) => {
                return title.confirm_key_size(viewport).0;
            }
            PhysicalKey::Code(KeyCode::Space)
                if !title.has_caret_field()
                    && (title.list_focused()
                        || title.focused_button.is_some()
                        || title.player_action_focused()) =>
            {
                return title.confirm_key_size(viewport).0;
            }
            PhysicalKey::Code(
                key @ (KeyCode::Backspace
                | KeyCode::Delete
                | KeyCode::ArrowLeft
                | KeyCode::ArrowRight
                | KeyCode::Home
                | KeyCode::End),
            ) if title.has_caret_field() => {
                // `EditBox.keyPressed` on the title screens' fields: the
                // word modifier is `hasControlDownWithQuirk`.
                title.field_key(key, edit_ctrl, self.modifiers.shift_key());
            }
            PhysicalKey::Code(
                key @ (KeyCode::ArrowLeft
                | KeyCode::ArrowRight
                | KeyCode::ArrowUp
                | KeyCode::ArrowDown),
            ) => {
                title.arrow_key(key, viewport, self.modifiers.shift_key());
            }
            _ => {
                let cleared = !title.has_caret_field()
                    && title
                        .focused_field()
                        .is_some_and(|(id, value, _)| self.selection.take(id, value));
                if cleared {
                    title.search_changed();
                }
                if physical_key == PhysicalKey::Code(KeyCode::Backspace) {
                    if !cleared {
                        title.backspace();
                    }
                } else if let Some(text) = text {
                    title.type_text(text);
                }
            }
        }
        Action::None
    }
}

/// A panic's message: its `&str` or `String` payload.
fn panic_text(payload: &(dyn std::any::Any + Send)) -> &str {
    payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("Box<dyn Any>")
}

/// Each generation has its own channel and progress. Pack changes wait for the
/// old tail before starting another generation, including cache/global writes.
pub(super) fn spawn_loader(
    options: &Options,
    settings: &Settings,
    load_role: mods::LoadRole,
    vanilla_root: &std::path::Path,
    started: Instant,
    progress: &Progress,
) -> Result<(Receiver<LoaderMsg>, JoinHandle<()>)> {
    let (sender, receiver) = std::sync::mpsc::channel();
    let settings = settings.clone();
    let vanilla_root = vanilla_root.to_path_buf();
    let mut mod_sources = options.mods.clone();
    mod_sources.capture_code_switches(&settings.mods.effective_disabled(&mod_sources.native));
    let world = launch_world(options).map(std::borrow::Cow::into_owned);
    let progress = progress.clone();
    let handle = horizon_guest_stack::builder()
        .name("resource-loader".into())
        .spawn(move || {
            let mut pack_error = None;
            let root =
                packs::startup_root(&vanilla_root, &settings.resource_packs, &[], &mod_sources)
                    .or_else(|error| {
                        pack_error = Some(error.to_string());
                        mods::content_root(&vanilla_root, &mod_sources)
                    });
            let result = root
                .and_then(|root| {
                    let prepared = root.prepared().to_path_buf();
                    super::resource_load::load_resources_with_source(
                        root,
                        Some(&mod_sources),
                        super::pack_finders::data_packs(&mod_sources),
                        world.as_deref(),
                        &vanilla_root,
                        &settings,
                        started,
                        true,
                        load_role,
                        &progress,
                        &mut |gui, root, source| {
                            let _ =
                                sender.send(LoaderMsg::Ui(gui, root.to_path_buf(), source.clone()));
                        },
                    )
                    .map_err(|error| {
                        horizon_client::mod_content::discard_if_named(&prepared, &error.to_string())
                            .map_or(error, Into::into)
                    })
                })
                .map(|mut loaded| {
                    loaded.pack_error = loaded.pack_error.or(pack_error);
                    loaded
                })
                .map_err(|error| error.to_string());
            let _ = sender.send(LoaderMsg::Done(result));
        })?;
    Ok((receiver, handle))
}

impl Loading {
    pub(super) fn poll_menu_resources(&mut self) -> Result<()> {
        // Once `Done` arrived the generation is over: the caller may have taken
        // its result, and the finished loader's channel is closed.
        if self.loaded.is_none() && !self.delivered {
            while !self.waiting_for_surface() {
                match self.receiver.try_recv() {
                    Ok(LoaderMsg::Ui(gui, root, source)) => self.set_ui(gui, root, source),
                    Ok(LoaderMsg::Done(mut result)) => {
                        // Not for a generation that `restart_menu_resources` replaces.
                        if !self.menu.reload_packs
                            && let (Ok(loaded), Some(renderer)) = (&mut result, &self.renderer)
                        {
                            loaded.upload_textures(renderer);
                        }
                        self.loaded = Some(result);
                        self.delivered = true;
                        break;
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        // The loader sends `Done` before it returns: it panicked.
                        let reason = match self.handle.take().map(JoinHandle::join) {
                            Some(Err(payload)) => panic_text(payload.as_ref()).to_owned(),
                            Some(Ok(())) => "it returned without a result".into(),
                            None => "no loader thread was running".into(),
                        };
                        return Err(
                            format!("resource loader stopped before finishing: {reason}").into(),
                        );
                    }
                }
            }
        }
        self.drive_menu_mod_browser();
        self.restart_menu_resources()
    }
    /// The startup menu's Browse mods, as `Game::drive_mod_browser`.
    fn drive_menu_mod_browser(&mut self) {
        let menu = &mut self.menu;
        let (installed, changed) = menu.mod_jobs.poll(
            &mut menu.options.mod_browser,
            &mut self.settings.mods,
            false,
        );
        if changed {
            menu.options.layout_changed();
        }
        if installed {
            self.settings.save(&Game::options_path());
        }
    }
    pub(super) fn apply_menu_settings(&mut self) {
        if let Some(renderer) = &mut self.renderer {
            renderer.gamma = self.settings.gamma;
            renderer.set_present_mode(self.settings.vsync, self.settings.horizon.present_mode);
        }

        super::narrator::sync(&self.settings);
        if let Some(gui) = &mut self.gui {
            gui.atlas.font.uniform = self.settings.force_unicode;
            gui.atlas.font.japanese = self.settings.japanese_glyphs;
        }
        if let Some(window) = self.window.clone() {
            let monitor = window
                .current_monitor()
                .or_else(|| window.primary_monitor());
            if let Some(modes) = self
                .video_modes
                .refresh(monitor, horizon_client::window::monitor_video_modes)
            {
                self.settings.video_modes = modes;
            }
            let preferred = self
                .settings
                .file
                .fullscreen_resolution
                .as_deref()
                .and_then(horizon_client::window::VideoMode::read);
            self.fullscreen.apply(
                &window,
                self.settings.fullscreen,
                self.settings.file.bool("exclusiveFullscreen"),
                preferred,
                false,
            );
        }
        self.update_menu_cursor();
    }

    fn update_menu_cursor(&mut self) {
        let metrics = Game::gui_metrics(self.menu_size(), self.settings.gui_scale_inputs());
        self.menu.cursor = metrics.project(self.menu.pointer.into());
    }

    fn menu_size(&self) -> [u32; 2] {
        self.renderer
            .as_ref()
            .map_or([1280, 720], |r| [r.config.width, r.config.height])
    }

    fn save_menu_address(&mut self) {
        if self.menu.title.as_ref().is_some_and(|title| {
            title.last_server != self.settings.file.string("lastServer")
                || title.skip_multiplayer_warning
                    != self.settings.file.bool("skipMultiplayerWarning")
        }) {
            self.save_menu_settings();
        }
    }

    fn save_menu_settings(&mut self) {
        if let Some(title) = &self.menu.title {
            self.settings.file.set(
                "lastServer",
                horizon_client::options_file::V::Str(title.last_server.clone()),
            );
            self.settings.file.set(
                "skipMultiplayerWarning",
                horizon_client::options_file::V::Bool(title.skip_multiplayer_warning),
            );
        }
        let options = Game::options_path();
        self.settings.save(&options);
        if let Some(dir) = options.parent() {
            horizon_client::gfx::api_trial::picked(
                dir,
                self.settings.horizon.api,
                self.settings.startup_api,
            );
        }
    }

    fn open_menu_options(&mut self, page: Page) {
        self.menu.options.open_at(false, page);
        self.menu.options.languages = self.menu.languages();
        let additional = self.options.as_ref().map_or_else(Vec::new, |options| {
            super::pack_finders::discover(mod_api::PackType::ClientResources, &options.mods)
        });
        self.menu.options.pack_infos = packs::pack_infos(&self.vanilla_root, &[], &additional);
        self.menu.options.pack_selection = self.settings.resource_packs.clone();
        self.menu.options.pack_screen = None;
        self.menu.options_open = true;
    }

    fn menu_option_events(&mut self, events: Vec<Event>) {
        // After cancelling an entry, the player can change the graphics or packs.
        // Keep drawing, but build from the new selection at handoff.
        if self.menu.pending.is_none() && !events.is_empty() {
            self.world_renderer_time = None;
        }
        for event in events {
            match event {
                // No world debug list exists before Game construction.
                Event::DebugEntriesChanged => {}
                Event::GraphicsBenchmark(action) => {
                    if super::graphics_tuning::action(action, &mut self.settings) {
                        self.save_menu_settings();
                        self.apply_menu_settings();
                    }
                }
                Event::Changed => {
                    self.save_menu_settings();
                    self.settings.keys.sync_action_bindings();
                    self.apply_menu_settings();
                }
                Event::SliderDrag => {
                    self.apply_menu_settings();
                }
                Event::Close if self.menu.options.resource_error.is_some() => {}
                Event::Close => {
                    self.menu.options_open = false;
                    self.menu.dragging = false;
                    self.save_menu_settings();
                }
                Event::Language(code) => {
                    horizon_client::lang::set(self.menu.load_language(&code));
                    self.save_menu_settings();
                }
                Event::Packs(_) => {
                    self.save_menu_settings();
                    self.menu.reload_packs = true;
                }
                Event::PackOptions { entries, chosen } => {
                    packs::save_pack_options(&entries, chosen);
                    self.menu.options.pack_configs = packs::pack_configs(&self.vanilla_root);
                    self.menu.reload_packs = true;
                }
                Event::OpenPackFolder => {
                    let dir = packs::packs_dir();
                    let _ = std::fs::create_dir_all(&dir);
                    packs::open_folder(&dir);
                }
                Event::ImportPacks(paths) => {
                    let additional = self.options.as_ref().map_or_else(Vec::new, |options| {
                        super::pack_finders::discover(
                            mod_api::PackType::ClientResources,
                            &options.mods,
                        )
                    });
                    packs::import_resource_packs(
                        &mut self.menu.options,
                        &self.vanilla_root,
                        &[],
                        &paths,
                        &additional,
                    );
                }
                Event::DownloadPack(i) => {
                    let dir = packs::packs_dir();
                    if let Some(screen) = &mut self.menu.options.pack_screen
                        && let Some(browser) = &mut screen.browser
                    {
                        browser.download(i, &dir, horizon_core::VANILLA_VERSION);
                    }
                }
                Event::DataPacks(ids) => {
                    let resources = self.vanilla_root.clone();
                    if let Some(title) = &mut self.menu.title {
                        title.offer_data_packs(&resources, ids);
                    }
                }
                Event::OpenDataPackFolder(dir) => {
                    let _ = std::fs::create_dir_all(&dir);
                    packs::open_folder(&dir);
                }
                Event::OpenModFolder => {
                    let dir = Game::game_dir().join(horizon_client::mod_list::DIR);
                    let _ = std::fs::create_dir_all(&dir);
                    packs::open_folder(&dir);
                }
                Event::BrowseMods => {
                    let ui = &mut self.menu.options.mod_browser;
                    self.menu.mod_jobs.browse(ui, Game::game_dir());
                }
                Event::InstallMod(id) => {
                    let ui = &mut self.menu.options.mod_browser;
                    self.menu.mod_jobs.install(ui, Game::game_dir(), id);
                }
                Event::OpenModPage(url) => packs::open_uri(&url),
                // The startup menu has no screen stack for ConfirmLinkScreen; the link opens
                // directly, as the menu's other links do.
                Event::OpenLink(url) => packs::open_uri(&url),
                Event::CopyText(text) => {
                    use horizon_client::clipboard::Clipboard;
                    self.menu.clipboard.set(&text);
                }
                Event::ListShaderPacks => {
                    let (key, _) = horizon_client::shader_pack_list::resolve(
                        &Game::shader_packs_dir(),
                        &self.settings.horizon.shader_pack,
                    );
                    if key != self.settings.horizon.shader_pack {
                        self.settings.set_shader_pick(key);
                        self.save_menu_settings();
                    }
                    self.settings.shader_packs =
                        horizon_client::shader_pack_list::scan(&Game::shader_packs_dir());
                }
                Event::ShaderPack => self.save_menu_settings(),
                Event::OpenShaderOptions => {
                    self.settings.shader_options = super::shader_packs::read_shader_options(
                        &self.settings.horizon.shader_pack,
                        &self.settings.language,
                        &horizon_shaders::Macros::standard(),
                    );
                }
                Event::ShaderOptions => {
                    if let Some(options) = self.settings.shader_options.take() {
                        super::shader_packs::write_shader_options(&options);
                    }
                }
                Event::NativePackOptions(i) => {
                    if let Some(pack) = self.settings.shader_packs.get(i) {
                        pack.save_values(&Game::shader_packs_dir());
                    }
                }
                Event::OpenShaderPackFolder => {
                    let dir = Game::shader_packs_dir();
                    let _ = std::fs::create_dir_all(&dir);
                    packs::open_folder(&dir);
                }
                Event::Credits => {
                    if let Some(gui) = &self.gui {
                        let name = self.options.as_ref().map_or_else(
                            || horizon_client::offline_name::generate(0),
                            Options::player_name,
                        );
                        let screen = horizon_client::win_screen::WinScreen::new(
                            false,
                            &horizon_assets::resource_source::ResourceSource::directory(
                                self.menu.root.clone(),
                            ),
                            &name,
                            &gui.atlas.font,
                        );
                        self.menu.win = Some((screen, Instant::now()));
                    }
                }
                Event::Narrator => super::narrator::update_status(
                    self.settings.narrator(),
                    &mut self.menu.pending_narrator_toast,
                    Some,
                ),
                // The startup menu has no screen stack for ConfirmLinkScreen;
                // the link opens directly, as the menu's other links do.
                Event::AccessibilityHelp => {
                    super::packs::open_uri(super::options::ACCESSIBILITY_HELP_LINK)
                }
                // Mods' settings pages open only in a running game.
                // The HUD editor needs a world: its button is inactive here.
                Event::NativeSettings(_)
                | Event::NativeSetting(..)
                | Event::HudEditor
                | Event::TouchEditor => {}
                // The startup menu runs before the game opens a control socket,
                // and before its sound engine (no clicks, no volume previews,
                // and no music tracks to list or play).
                Event::ButtonClick
                | Event::CopyAgentDetails
                | Event::ToggleRecording
                | Event::ExportRepro
                | Event::ListMusicTracks
                | Event::PlayMusicTrack(..)
                | Event::Volume(..) => {}
            }
        }
    }

    /// `Game::narrator_hotkey` on the startup menu's screens.
    fn menu_narrator_hotkey(&mut self, event: &KeyEvent) {
        let letter = clipboard::shortcut_letter(&event.logical_key, event.physical_key);
        if letter != Some('b') {
            return;
        }
        let menu = &mut self.menu;
        let control_with_quirk = if cfg!(target_os = "macos") {
            menu.modifiers.super_key()
        } else {
            menu.modifiers.control_key()
        };
        let edit_box_focused = if menu.options_open {
            menu.options.typing()
        } else if menu.win.is_some() || menu.pending.is_some() {
            false
        } else {
            menu.title
                .as_mut()
                .is_some_and(|t| t.has_caret_field() || t.focused_field().is_some())
        };
        let hotkey = super::narrator::is_hotkey(
            event.state == ElementState::Pressed,
            control_with_quirk,
            letter,
            edit_box_focused,
            horizon_narrator::is_active(),
            self.settings.file.bool("narratorHotkey"),
        );
        if !hotkey {
            return;
        }
        let was_disabled = super::narrator::cycle_status(&mut self.settings);
        self.menu.options.layout_changed();
        super::narrator::update_status(
            self.settings.narrator(),
            &mut self.menu.pending_narrator_toast,
            Some,
        );
        self.save_menu_settings();
        self.menu
            .narration
            .status_changed(was_disabled, horizon_narrator::screen::Trigger::Keyboard);
    }

    fn menu_options_click(&mut self, drag: bool, right: bool) {
        let size = self.menu_size();
        let batch = HudBatch::new(size, self.settings.gui_scale_inputs());
        let Some(gui) = &self.gui else { return };
        self.menu.options.shift = self.menu.modifiers.shift_key();
        let events = self.menu.options.click(
            &mut self.settings,
            &gui.atlas,
            self.menu.cursor.input().0,
            self.menu.cursor.input().1,
            (batch.width, batch.height),
            [size[0] as i32, size[1] as i32],
            drag,
            right,
        );
        self.menu_option_events(events);
    }

    /// The Realms screen's join, once its address came back: queued like a click on a server.
    pub(super) fn poll_menu_realms(&mut self, event_loop: &dyn EventLoopCtl) {
        if let Some(action) = self
            .menu
            .title
            .as_mut()
            .and_then(Title::take_connect_request)
        {
            self.menu_action(event_loop, action);
        }
    }

    fn menu_action(&mut self, event_loop: &dyn EventLoopCtl, action: Action) {
        match action {
            Action::Quit => event_loop.exit(),
            Action::Options => self.open_menu_options(Page::Main),
            Action::Accessibility => self.open_menu_options(Page::Accessibility),
            Action::Language => self.open_menu_options(Page::Language),
            Action::Sounds => self.open_menu_options(Page::Sound),
            Action::Narrator => {
                let back = self.menu.modifiers.shift_key();
                super::narrator::step_status(&mut self.settings, back);
                super::narrator::update_status(
                    self.settings.narrator(),
                    &mut self.menu.pending_narrator_toast,
                    Some,
                );
                self.save_menu_settings();
            }
            Action::Credits => self.open_menu_options(Page::Credits),
            Action::Mods => {
                if let Some(options) = &self.options {
                    let native = &options.mods.native;
                    list_menu_mods(&mut self.settings.mods, &Game::game_dir(), native);
                }
                self.open_menu_options(Page::Mods);
            }
            Action::OpenUri(uri) => super::packs::open_uri(&uri),
            Action::CopyText(text) => {
                use horizon_client::clipboard::Clipboard;
                self.menu.clipboard.set(&text);
            }
            Action::DataPacks { dir, selected } => {
                let resources = self.vanilla_root.clone();
                let additional = self.options.as_ref().map_or_else(Vec::new, |options| {
                    super::pack_finders::discover(mod_api::PackType::ServerData, &options.mods)
                        .into_iter()
                        .filter_map(|pack| pack.selection)
                        .collect()
                });
                self.menu
                    .options
                    .open_data_packs(dir, selected, resources, additional);
                self.menu.options_open = true;
            }
            action => {
                let name = self
                    .options
                    .as_ref()
                    .map_or_else(|| "Player".into(), |o| o.player_name());
                self.menu.queue_entry(action, name);
            }
        }
        self.save_menu_address();
    }

    /// The real mouse before the screen takes it: a move, a press or a
    /// scroll hands the pointer back from the keyboard (a press or a scroll
    /// where the mouse left it), and a left press focuses what it lands on.
    fn menu_key_focus_mouse(&mut self, event: &WindowEvent) {
        match event {
            WindowEvent::CursorMoved { .. } => {
                self.menu.key_focus_release();
            }
            WindowEvent::MouseInput { state, button, .. } => {
                if self.menu.key_focus_release() {
                    self.update_menu_cursor();
                }
                if *state == ElementState::Pressed && *button == MouseButton::Left {
                    let (cx, cy) = self.menu.cursor.input();
                    self.menu.key_origin = self
                        .menu_key_targets()
                        .into_iter()
                        .find(|t| {
                            let [x, y, w, h] = t.rect;
                            cx >= x && cy >= y && cx < x + w && cy < y + h
                        })
                        .map(|t| t.rect);
                }
            }
            WindowEvent::MouseWheel { .. } if self.menu.key_focus_release() => {
                self.update_menu_cursor();
            }
            _ => {}
        }
    }

    /// What the keyboard can focus on the screen last drawn.
    fn menu_key_targets(&self) -> Vec<Target> {
        let batch = HudBatch::new(self.menu_size(), self.settings.gui_scale_inputs());
        key_focus::keyboard_targets(
            key_focus::on_screen(key_focus::drawn_targets(), (batch.width, batch.height)),
            false,
            true,
        )
    }

    /// `Screen.keyPressed`'s focus navigation on the title shown while
    /// resources load, as `Game::key_focus_key` does it in the game (the
    /// pointer sits on the focus; a step past a list's visible rows doesn't
    /// scroll it here). Whether the key was used.
    fn menu_key_focus(&mut self, event_loop: &dyn EventLoopCtl, key: KeyCode) -> bool {
        if !self.menu.options_open
            && self.gui.is_some()
            && self.menu.pending.is_none()
            && self.menu.win.is_none()
            && self.menu.title_tab_key(key)
        {
            return true;
        }
        // Players owns UUID/column navigation; no old generic ring or click
        // origin may survive that handoff. The safety prompt also owns its keys.
        if !self.menu.options_open
            && self
                .menu
                .title
                .as_ref()
                .is_some_and(Title::players_owns_keyboard)
        {
            self.menu.clear_key_focus();
            return false;
        }
        if !self.menu.options_open
            && self
                .menu
                .title
                .as_ref()
                .is_some_and(|t| matches!(t.mode, horizon_client::title::Mode::MissingMods { .. }))
        {
            return false;
        }
        let Some(nav) = key_focus::nav_of(key, self.menu.modifiers.shift_key()) else {
            return false;
        };
        let options = &self.menu.options;
        if self.gui.is_none()
            || self.menu.pending.is_some()
            || self.menu.win.is_some()
            || (self.menu.options_open
                && (options.selected_key.is_some() || options.selected_pad_action.is_some()))
        {
            return false;
        }
        let targets = self.menu_key_targets();
        if targets.is_empty() {
            return false;
        }
        let find = |rect: [f32; 4]| {
            targets
                .iter()
                .find(|t| t.rect.iter().zip(rect).all(|(a, b)| (a - b).abs() < 0.5))
                .copied()
        };
        let mut slider_edit = self.menu.key_slider_edit;
        let mut focus = self.menu.key_focus.and_then(|f| find(f.rect));
        if focus.is_none()
            && let Some(clicked) = self.menu.key_origin.and_then(find)
        {
            focus = Some(clicked);
            slider_edit = true;
        }
        let (typing, rows_take_enter) = if self.menu.options_open {
            (self.menu.options.typing(), false)
        } else if let Some(title) = &mut self.menu.title {
            (
                title.has_caret_field() || title.focused_field().is_some(),
                title.list_focused(),
            )
        } else {
            (false, false)
        };
        let batch = HudBatch::new(self.menu_size(), self.settings.gui_scale_inputs());
        let ctx = key_focus::Context {
            slider_edit,
            typing,
            rows_take_enter,
            gui: (batch.width, batch.height),
            editor: false,
            editor_editing: false,
        };
        let act = key_focus::act(nav, focus, &targets, ctx);
        if act == Act::Pass {
            return false;
        }
        if self.menu.key_focus.is_none() {
            self.menu.key_screen = self.menu.key_screen();
        }
        self.menu.key_origin = None;
        self.menu.key_focus = focus;
        self.menu.key_slider_edit = slider_edit;
        match (act, focus) {
            (Act::Focus(i), _) => {
                self.menu_key_focus_on(event_loop, targets[i]);
                self.menu.key_slider_edit = key_focus::slider_edit_on_focus(nav);
            }
            (Act::Step(button), Some(focus)) => {
                let rects: Vec<[f32; 4]> = targets.iter().map(|t| t.rect).collect();
                if let Some(i) =
                    horizon_client::gamepad::focus_step_rect(focus.rect, button, &rects)
                {
                    self.menu_key_focus_on(event_loop, targets[i]);
                }
            }
            (Act::Press, Some(focus)) => self.menu_key_click(event_loop, focus.center()),
            (Act::ToggleSlider, _) => self.menu.key_slider_edit = !slider_edit,
            (
                Act::Nudge(sign),
                Some(
                    focus @ Target {
                        kind: Kind::Slider { value, track },
                        ..
                    },
                ),
            ) => {
                let from = match self.menu.key_nudge {
                    Some((rect, x)) if rect == focus.rect => x,
                    _ => horizon_client::gamepad::slider_x(track, value),
                };
                let x = (from + sign).clamp(track[0], track[0] + track[1]);
                self.menu.key_nudge = Some((focus.rect, x));
                self.menu_key_click(event_loop, (x, focus.center().1));
            }
            _ => {}
        }
        if let Some(Target {
            kind: Kind::Slider { .. },
            ..
        }) = self.menu.key_focus
        {
            use horizon_client::screen_narrator::InputType;
            self.menu.narration.set_input(if self.menu.key_slider_edit {
                InputType::KeyboardTab
            } else {
                InputType::KeyboardArrow
            });
        }
        true
    }

    /// The keyboard's focus lands on `target`, the pointer with it (see
    /// `Game::key_focus_landed`).
    fn menu_key_focus_on(&mut self, event_loop: &dyn EventLoopCtl, target: Target) {
        let left = self.menu.key_focus.replace(target);
        self.menu.key_nudge = None;
        self.menu.key_slider_edit = false;
        self.menu.cursor = target.center().into();
        if left.is_some_and(|l| l.rect == target.rect) {
            return;
        }
        if left.is_some_and(|l| l.kind == Kind::Field)
            && target.kind != Kind::Field
            && !self.menu.options_open
            && let Some(title) = &mut self.menu.title
        {
            title.blur_field();
        }
        match target.kind {
            Kind::Field => self.menu_key_click(event_loop, key_focus::field_click(target.rect)),
            Kind::Row if !self.menu.options_open => {
                let batch = HudBatch::new(self.menu_size(), self.settings.gui_scale_inputs());
                if let Some(title) = &mut self.menu.title {
                    title.focus_world_row(target.center(), (batch.width, batch.height));
                }
            }
            _ => {}
        }
    }

    /// A left click at `at` (GUI pixels), the pointer staying there.
    fn menu_key_click(&mut self, event_loop: &dyn EventLoopCtl, at: (f32, f32)) {
        self.menu.cursor = at.into();
        let was = std::mem::replace(&mut self.menu.key_synthetic, true);
        for state in [ElementState::Pressed, ElementState::Released] {
            let click = WindowEvent::MouseInput {
                device_id: DeviceId::dummy(),
                state,
                button: MouseButton::Left,
            };
            if let Err(e) = self.menu_event(event_loop, click) {
                log::warn!("Horizon: keyboard focus click: {e}");
            }
        }
        self.menu.key_synthetic = was;
    }

    /// Losing focus or replacing the window can swallow key and mouse releases.
    pub(super) fn release_menu_input(&mut self) {
        self.menu.release_keys();
        self.menu.dragging = false;
        if let Some(title) = &mut self.menu.title {
            title.release();
            title.release_field();
        }
        let events = self.menu.options.release();
        self.menu_option_events(events);
    }

    pub(super) fn menu_event(
        &mut self,
        event_loop: &dyn EventLoopCtl,
        event: WindowEvent,
    ) -> Result<()> {
        if let WindowEvent::KeyboardInput { event, .. } = &event
            && let PhysicalKey::Code(key) = event.physical_key
        {
            if event.state == ElementState::Pressed {
                self.menu.physical_keys.insert(key);
            } else {
                self.menu.physical_keys.remove(&key);
            }
        }
        if let WindowEvent::KeyboardInput { event, .. } = &event {
            self.menu_narrator_hotkey(event);
        }
        // The real mouse takes the pointer back from the keyboard's focus.
        let synthetic = self.menu.key_synthetic;
        if !synthetic {
            self.menu_key_focus_mouse(&event);
        }
        // Fullscreen (F11) is the window's: not the screen's input; the
        // keyboard's own clicks aren't the mouse.
        let f11 = matches!(&event, WindowEvent::KeyboardInput { event, .. }
            if event.physical_key == PhysicalKey::Code(KeyCode::F11));
        if !f11 && !synthetic {
            super::narrator::narrate_input(
                &mut self.menu.narration,
                &event,
                self.menu.cursor.input(),
            );
        }
        // Screen.keyPressed: Tab, the arrows and Enter move and press the
        // focus, unless the focused widget or the screen keeps them.
        if let WindowEvent::KeyboardInput {
            event: key_event, ..
        } = &event
            && key_event.state == ElementState::Pressed
            && let PhysicalKey::Code(key) = key_event.physical_key
            && self.menu_key_focus(event_loop, key)
        {
            return Ok(());
        }
        match event {
            WindowEvent::CloseRequested => {
                if !self.settings.quit_shortcuts
                    && horizon_client::input::is_quit_shortcut_down(
                        self.menu.modifiers,
                        &self.menu.physical_keys,
                    )
                {
                    return Ok(());
                }
                self.save_menu_settings();
                event_loop.exit();
            }
            WindowEvent::Resized(size) => {
                if let Some(r) = &mut self.renderer {
                    r.resize(size.width, size.height);
                }
                self.apply_menu_settings();
            }
            WindowEvent::RedrawRequested => self.draw(),
            WindowEvent::ModifiersChanged(modifiers) => self.menu.modifiers = modifiers.state(),
            // `PackSelectionScreen.onFilesDrop`: a drop on the Resource Packs or
            // Data Packs screen; every other screen ignores it.
            WindowEvent::DroppedFile(path) => {
                let batch = HudBatch::new(self.menu_size(), self.settings.gui_scale_inputs());
                if self.menu.options_open
                    && let Some(gui) = &self.gui
                {
                    self.menu
                        .options
                        .drop_pack(path, &gui.atlas, (batch.width, batch.height));
                }
            }
            WindowEvent::Focused(false) => self.release_menu_input(),
            WindowEvent::KeyboardInput { event, .. }
                if event.state == ElementState::Pressed && self.menu.pending.is_some() =>
            {
                if event.physical_key == PhysicalKey::Code(KeyCode::Escape) {
                    self.menu.pending = None;
                    horizon_client::net::early_login::cancel();
                }
            }
            _ if self.gui.is_none() || self.menu.pending.is_some() => {}
            WindowEvent::KeyboardInput { event, .. } if self.menu.win.is_some() => {
                if let PhysicalKey::Code(code) = event.physical_key {
                    let pressed = event.state == ElementState::Pressed;
                    if code == KeyCode::Escape && pressed {
                        self.menu.win = None;
                    } else if let Some(key) = horizon_client::win_screen::Key::from_code(code)
                        && let Some((win, _)) = &mut self.menu.win
                    {
                        win.key(key, pressed);
                    }
                }
            }
            WindowEvent::MouseInput { .. } | WindowEvent::MouseWheel { .. }
                if self.menu.win.is_some() => {}
            WindowEvent::CursorMoved { position, .. } => {
                self.menu.pointer = (position.x, position.y);
                self.update_menu_cursor();
                if self.menu.options_open && self.menu.dragging {
                    self.menu_options_click(true, false);
                } else if let Some(title) = &mut self.menu.title {
                    let size = self
                        .renderer
                        .as_ref()
                        .map_or([1280, 720], |r| [r.config.width, r.config.height]);
                    let b = HudBatch::new(size, self.settings.gui_scale_inputs());
                    title.drag(self.menu.cursor.input(), (b.width, b.height));
                    title.drag_field(
                        &self.gui.as_ref().unwrap().atlas,
                        self.menu.cursor.input().0,
                    );
                }
            }
            WindowEvent::MouseInput { state, button, .. } if self.menu.options_open => {
                if state == ElementState::Pressed && self.menu.options.selected_key.is_some() {
                    self.menu.options.modifiers = glfw_modifiers(self.menu.modifiers);
                    let events = self.menu.options.bind_mouse(&mut self.settings, button);
                    self.menu_option_events(events);
                } else if matches!(button, MouseButton::Left | MouseButton::Right) {
                    if state == ElementState::Pressed {
                        self.menu.dragging = button == MouseButton::Left;
                        self.menu_options_click(false, button == MouseButton::Right);
                    } else if button == MouseButton::Left {
                        self.menu.dragging = false;
                        let events = self.menu.options.release();
                        self.menu_option_events(events);
                    }
                }
            }
            WindowEvent::MouseInput {
                state,
                button: MouseButton::Left,
                ..
            } => {
                let batch = HudBatch::new(self.menu_size(), self.settings.gui_scale_inputs());
                if let (Some(title), Some(gui)) = (&mut self.menu.title, &self.gui) {
                    if state == ElementState::Released {
                        title.release();
                        title.release_field();
                    } else {
                        let (action, _) = title.click(
                            self.menu.cursor.input().0,
                            self.menu.cursor.input().1,
                            (batch.width, batch.height),
                        );
                        title.press_field(
                            &gui.atlas,
                            self.menu.cursor.input(),
                            (batch.width, batch.height),
                            self.menu.modifiers.shift_key(),
                        );
                        title.press_rules(
                            &gui.atlas,
                            self.menu.cursor.input(),
                            (batch.width, batch.height),
                        );
                        self.menu_action(event_loop, action);
                    }
                }
            }
            // AbstractSelectionList.mouseClicked: a world row takes a click
            // of any button, so the middle one selects it without joining.
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Middle,
                ..
            } => {
                let batch = HudBatch::new(self.menu_size(), self.settings.gui_scale_inputs());
                if let Some(title) = &mut self.menu.title {
                    title.select_world_at(
                        self.menu.cursor.input().0,
                        self.menu.cursor.input().1,
                        (batch.width, batch.height),
                    );
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let raw = match delta {
                    MouseScrollDelta::LineDelta(_, y) => y,
                    MouseScrollDelta::PixelDelta(p) => (p.y / 30.0) as f32,
                };
                let amount = if self.settings.discrete_scroll {
                    horizon_client::mouse::java_signum(f64::from(raw)) as f32
                } else {
                    raw
                } * self.settings.mouse_wheel_sensitivity;
                let size = self.menu_size();
                let batch = HudBatch::new(size, self.settings.gui_scale_inputs());
                if self.menu.options_open {
                    let events = self.menu.options.wheel(
                        &mut self.settings,
                        (batch.width, batch.height),
                        self.menu.cursor.input(),
                        [size[0] as i32, size[1] as i32],
                        amount,
                    );
                    self.menu_option_events(events);
                } else if let Some(title) = &mut self.menu.title {
                    title.scroll_worlds(
                        amount,
                        self.menu.cursor.input(),
                        (batch.width, batch.height),
                    );
                }
            }
            WindowEvent::KeyboardInput { event, .. }
                if event.state == ElementState::Released && self.menu.options_open =>
            {
                if let PhysicalKey::Code(key) = event.physical_key {
                    self.menu.options.modifiers = glfw_modifiers(self.menu.modifiers);
                    let events = self.menu.options.key_released(&mut self.settings, key);
                    self.menu_option_events(events);
                }
            }
            WindowEvent::KeyboardInput { event, .. } if event.state == ElementState::Pressed => {
                if event.physical_key == PhysicalKey::Code(KeyCode::F11) {
                    self.settings.fullscreen = !self.settings.fullscreen;
                    self.apply_menu_settings();
                    self.save_menu_settings();
                } else if self.menu.options_open {
                    let shortcut = self.menu.shortcut(&event);
                    let atlas = &self.gui.as_ref().unwrap().atlas;
                    let handled = shortcut.is_some_and(|s| {
                        self.menu
                            .options
                            .shortcut(atlas, s, &mut self.menu.clipboard)
                    });
                    if !handled && let PhysicalKey::Code(key) = event.physical_key {
                        self.menu.options.modifiers = glfw_modifiers(self.menu.modifiers);
                        let events = self.menu.options.key(
                            &mut self.settings,
                            atlas,
                            key,
                            event.text.as_deref(),
                        );
                        self.menu_option_events(events);
                    }
                } else {
                    let batch = HudBatch::new(self.menu_size(), self.settings.gui_scale_inputs());
                    let action = self.menu.title_key(&event, (batch.width, batch.height));
                    self.menu_action(event_loop, action);
                }
            }
            _ => {}
        }
        Ok(())
    }

    pub(super) fn draw_menu(&mut self, batch: &mut HudBatch) {
        let Some(gui) = &self.gui else {
            // The pack's screens do not exist yet: the boot screen's animated
            // wordmark holds the window while they load.
            horizon_client::ui_theme::draw_boot(
                &self.boot,
                batch,
                self.boot_volume(),
                &self.vanilla_root,
                &self.settings.sound_device,
            );
            if cfg!(feature = "horizon-extras") {
                horizon_client::ui_theme::draw_boot_log(
                    &self.boot,
                    batch,
                    &horizon_client::logging::recent_lines(),
                );
            }
            return;
        };
        // Players can also take over after a mouse tab switch, before another key.
        if !self.menu.options_open
            && self.menu.win.is_none()
            && self
                .menu
                .title
                .as_ref()
                .is_some_and(Title::players_owns_keyboard)
        {
            self.menu.clear_key_focus();
        }
        // `Gui.setScreen` clears the focus of the screen it leaves
        // (`Screen.clearFocus`): the title behind the options, and the one
        // that comes back, start with no button highlighted.
        let screen = self.menu.key_screen();
        if super::pad_menu::another_screen_is_front(&mut self.menu.focus_screen, screen) {
            self.menu.options.clear_click_focus();
            if let Some(title) = self.menu.title.as_mut()
                && !matches!(title.mode, horizon_client::title::Mode::MissingMods { .. })
            {
                title.focused_button = None;
                title.focus_onboarding();
            }
        }
        if self.menu.pending.is_some() {
            Game::draw_native_loading_overlay(
                batch,
                &gui.atlas,
                self.progress.line(),
                self.progress.fraction(),
                self.settings.file.bool("darkMojangStudiosBackground"),
                mod_api::LoadingOverlayPhase::Startup,
            );
            let (bars, lines) = super::startup_progress::shown();
            horizon_client::level_loading::draw_mod_progress(batch, &gui.atlas, &bars, &lines);
        } else if let Some((win, frame)) = &mut self.menu.win {
            let now = Instant::now();
            // 20 ticks a second: the startup menu runs no tick rate.
            let delta_ticks = now.duration_since(*frame).as_secs_f32() * 20.0;
            *frame = now;
            horizon_client::widgets::begin_screen(|| win.screen_info());
            win.draw_background(batch, &gui.atlas, Default::default());
            win.draw_contents(batch, &gui.atlas, delta_ticks);
            if win.finished(batch.height) {
                self.menu.win = None;
            }
        } else if self.menu.options_open {
            self.menu
                .options
                .set_graphics_benchmark(super::graphics_tuning::view(&self.settings));
            let pack = (self.renderer.as_ref()).and_then(|r| r.native_pack_name());
            if self.settings.running_pack.as_deref() != pack {
                self.settings.running_pack = pack.map(str::to_owned);
            }
            self.menu.options.set_shader_pack_loading(
                self.renderer
                    .as_ref()
                    .is_some_and(|r| r.shader_pack_loading()),
            );
            let output = self
                .renderer
                .as_ref()
                .map_or(Default::default(), |r| r.output());
            self.menu.options.nav_focus = self.menu.key_focus.map(|t| t.rect);
            self.menu.options.mouse_input = self.menu.narration.input_type()
                == horizon_client::screen_narrator::InputType::Mouse;
            self.menu
                .options
                .draw_background(&self.settings, output, batch, &gui.atlas);
            self.menu.options.draw_contents(
                &self.settings,
                batch,
                &gui.atlas,
                self.menu.cursor.pixel(),
            );
            self.menu
                .options
                .draw_overlays(batch, &gui.atlas, self.menu.cursor.pixel());
        } else if let Some(title) = &mut self.menu.title {
            #[cfg(target_os = "ios")]
            if let Some(window) = &self.window {
                super::touch_input::inset_title(window);
            }
            title.mods = self.settings.mods.installed.len();
            title.poll_backup();
            if self.window.as_ref().is_none_or(|w| w.has_focus()) && title.take_onboarding_prompt()
            {
                super::narrator::say_onboarding_prompt();
            }
            if std::mem::take(&mut title.onboarding_finished) {
                // Options.onboardingAccessibilityFinished.
                self.settings.file.set(
                    "onboardAccessibility",
                    horizon_client::options_file::V::Bool(false),
                );
                self.settings.save(&Game::options_path());
            }
            for found in title.lan_found_narrations((batch.width, batch.height)) {
                horizon_narrator::say_system_queued(&found.plain());
            }
            let items = match &self.loaded {
                Some(Ok(loaded)) => Some(&*loaded.pack.item_renderer),
                _ => None,
            };
            title.set_title_banner_mode(self.settings.extras.title_banner_mode);
            title.draw_with_items(
                &gui.atlas,
                items,
                batch,
                self.menu.cursor.pixel(),
                self.settings.file.bool("hideSplashTexts"),
                self.settings.file.bool("hideServerAddress"),
                &mut |_, _| {},
                None, // A ClientHost is not available until the game takes over.
            );
        }
        if let Some(focus) = self.menu.key_focus
            && self.menu.pending.is_none()
            && self.menu.win.is_none()
        {
            key_focus::draw_outline(&gui.atlas, batch, focus);
        }
        // No ClientHost exists while resources load. Toast candidates are
        // admitted on handoff to Game, before their first animation or sound.
    }

    pub(super) fn restart_menu_resources(&mut self) -> Result<()> {
        if !self.menu.reload_packs || self.loaded.is_none() {
            return Ok(());
        }
        if let Some(Ok(loaded)) = &mut self.loaded {
            // Dropping an upload waits for it: the menu draws on until it is done.
            if (loaded.renderer_upload.as_ref()).is_some_and(|upload| !upload.is_finished()) {
                return Ok(());
            }
            if let Some(loader) = &loaded.rest_loader
                && !loader.ready()?
            {
                return Ok(());
            }
            if let Some(loader) = loaded.rest_loader.take()
                && let Err(error) = loader.finish()
            {
                log::warn!("Horizon: replaced resource generation failed: {error}");
            }
        }
        self.loaded = None;
        self.world_renderer_time = None;
        self.delivered = false;
        if let Some(handle) = self.handle.take() {
            handle.join().map_err(|payload| {
                format!("resource loader panicked: {}", panic_text(payload.as_ref()))
            })?;
        }
        self.progress = Progress::new();
        let options = self.options.as_ref().ok_or("loading already finished")?;
        let (receiver, handle) = spawn_loader(
            options,
            &self.settings,
            options.execution_role.into(),
            &self.vanilla_root,
            self.started,
            &self.progress,
        )?;
        self.receiver = receiver;
        self.handle = Some(handle);
        self.menu.reload_packs = false;
        Ok(())
    }
}

/// The Mods screen before a game exists lists the installed packages as `Game::start_mods`
/// does, without what loading finds out (the content mods' refusals, the native mods' settings).
pub(super) fn list_menu_mods(
    mods: &mut horizon_client::mod_list::ModList,
    dir: &std::path::Path,
    native: &horizon_mod_package::runtime::Runtime,
) {
    use horizon_client::mod_list::{DIR, Installed, NATIVE_DIR, NativePage};
    mods.installed.clear();
    mods.info.clear();
    for path in horizon_mod_package::find(&dir.join(DIR)) {
        let Ok(package) = horizon_mod_package::Package::read(&path) else {
            continue;
        };
        let m = &package.manifest;
        super::mods::list_package_info(&mut mods.info, m, package.icon.as_ref());
        mods.installed.push(Installed {
            id: m.id.clone(),
            title: format!("{} {}", m.name, m.version),
            description: m.description.clone(),
            problem: None,
            dev: false,
            native: None,
        });
    }
    for package in native.packages().iter().chain(native.refused()) {
        let m = &package.manifest;
        if !m.default_enabled {
            mods.default_off.insert(m.id.clone());
        }
        super::mods::list_package_info(&mut mods.info, m, package.icon.as_ref());
        // A mod with a native version built in is that one.
        mods.installed.retain(|row| row.id != m.id);
        mods.installed.push(Installed {
            id: m.id.clone(),
            title: format!("{} {}", m.name, m.version),
            description: m.description.clone(),
            problem: crate::entry::code_refusal(&m.id)
                .map(|why| horizon_client::lang::tr("horizon.mods.screen.not_loaded", &[&why])),
            dev: false,
            native: Some(NativePage::default()),
        });
    }
    super::mods::not_built(&dir.join(NATIVE_DIR), native.built(), mods);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::event_loop::NoEventLoop;
    use crate::game::native_entity_refs::tests::with_client_game;

    #[test]
    #[ignore = "daily"]
    fn title_splash_reads_the_selected_text_through_native_and_wasm_render_hooks() {
        use mod_api::{
            __private::{ModPhase, PhaseOwner},
            ClientHost, Flow, Hooks, ModEntry, ScreenRenderPostEvent, ScreenRenderPreEvent,
        };
        use std::sync::Mutex;

        type Observations = Arc<Mutex<Vec<(&'static str, Option<String>)>>>;
        struct Replacement {
            guest: horizon_mod_wasm::WasmMod,
            seen: Observations,
        }
        #[mod_api::__subscriptions]
        impl Hooks for Replacement {
            fn screen_render_pre(
                &self,
                host: &dyn ClientHost,
                event: &mut ScreenRenderPreEvent<'_>,
            ) -> Flow {
                self.seen.lock().unwrap().push(("pre", host.title_splash()));
                let flow = self.guest.screen_render_pre(host, event);
                if flow != Flow::Cancel {
                    self.seen.lock().unwrap().push(("wasm read failed", None));
                }
                flow
            }

            fn screen_render_post(&self, host: &dyn ClientHost, _: &mut ScreenRenderPostEvent<'_>) {
                self.seen
                    .lock()
                    .unwrap()
                    .push(("post", host.title_splash()));
            }
        }

        crate::game::native_entity_refs::tests::run_on_guest_stack(|| {
            let scratch = tempfile::tempdir().unwrap();
            let title = Title::new(
                scratch.path().join("saves"),
                scratch.path(),
                "Selected splash!",
            );
            // Keep the actual choice even on a special date; the guest compares its exact
            // bytes, not just presence. The game's current pool below differs from this one.
            let chosen = title.visible_splash(false).unwrap().to_owned();
            let guest = splash_replacement_guest(&chosen);
            let seen = Observations::default();
            let replacement = Replacement {
                guest,
                seen: seen.clone(),
            };
            mod_platform::testing::with_mods(
                vec![ModEntry::new("splash_replacement", Box::new(replacement))].into(),
                || {
                    with_client_game(|game| {
                        use horizon_client::{options_file::V, title::Mode};

                        let draw = |game: &mut Game<'_>, expected: Option<&str>| {
                            let _ = game.hud_layers([640, 480]);
                            assert_eq!(
                                std::mem::take(&mut *seen.lock().unwrap()),
                                [
                                    ("pre", expected.map(str::to_owned)),
                                    ("post", expected.map(str::to_owned)),
                                ],
                            );
                        };
                        game.gui.splashes = "Not the selected splash".into();
                        game.screen = Screen::Playing;
                        game.settings.file.set("hideSplashTexts", V::Bool(false));
                        {
                            let _setup = PhaseOwner::scope(ModPhase::Setup);
                            StartupMenu {
                                title: Some(title),
                                ..Default::default()
                            }
                            .handoff(game);
                            draw(game, Some(&chosen));
                            draw(game, Some(&chosen));
                        }

                        let _world = PhaseOwner::scope(ModPhase::World);
                        game.settings.file.set("hideSplashTexts", V::Bool(true));
                        draw(game, None);
                        game.settings.file.set("hideSplashTexts", V::Bool(false));
                        game.title.as_mut().unwrap().mode = Mode::Select {
                            worlds: Vec::new(),
                            selected: None,
                        };
                        draw(game, None);

                        let mut returned_title = game.title.take().unwrap();
                        let host: &dyn ClientHost = game;
                        assert_eq!(host.title_splash(), None);
                        returned_title.mode = Mode::Main;
                        game.show_title(returned_title);
                        draw(game, Some(&chosen));
                    });
                },
            );
        });
    }

    /// The real Wasm pre-hook adapter runs this guest. It cancels drawing only after
    /// the named import returns the exact serialized Option expected on this frame.
    fn splash_replacement_guest(chosen: &str) -> horizon_mod_wasm::WasmMod {
        use mod_api::wire::Writer;

        fn data(bytes: &[u8]) -> String {
            bytes.iter().map(|byte| format!("\\{byte:02x}")).collect()
        }

        let calls = [("ClientHost", "title_splash")];
        let read = horizon_mod_wasm::fixture::import_id(calls[0].0, calls[0].1).unwrap();
        let mut shown = Writer::new();
        shown.put(&Some(chosen.to_owned()));
        let mut hidden = Writer::new();
        hidden.put(&None::<String>);
        let mut cancel = Writer::new();
        cancel.put(&mod_api::Flow::Cancel);
        cancel.put(&false); // The event's mutable `cancelled` field; Flow requests the cancel.
        let bytes = wat::parse_str(horizon_mod_wasm::fixture::by_name(
            &format!(
                r#"(module
                    (@custom "dylink.0" "\01\04\00\00\00\00")
                    (import "env" "memory" (memory 1))
                    (import "env" "__indirect_function_table" (table 1 funcref))
                    (import "horizon" "host" (func $host (param i32 i32 i32 i32 i32) (result i32)))
                    (data (i32.const 4096) "{shown}")
                    (data (i32.const 4352) "{hidden}")
                    (data (i32.const 4608) "{cancel}")
                    (global $frame (mut i32) (i32.const 0))
                    (func (export "horizon_layout") (result i64) i64.const {layout})
                    (func (export "horizon_in") (param i32) (result i32) i32.const 512)
                    (func (export "horizon_hook") (param i32) (result i64)
                        (local $expected i32) (local $len i32) (local $i i32)
                        global.get $frame i32.const 2 i32.lt_u
                        global.get $frame i32.const 4 i32.eq i32.or
                        if
                            i32.const 4096 local.set $expected
                            i32.const {shown_len} local.set $len
                        else
                            i32.const 4352 local.set $expected
                            i32.const {hidden_len} local.set $len
                        end
                        global.get $frame i32.const 1 i32.add global.set $frame
                        i32.const {read} i32.const 0 i32.const 0 i32.const 8192 i32.const 256 call $host
                        local.get $len i32.ne if unreachable end
                        block $done loop $next
                            local.get $i local.get $len i32.eq br_if $done
                            i32.const 8192 local.get $i i32.add i32.load8_u
                            local.get $expected local.get $i i32.add i32.load8_u
                            i32.ne if unreachable end
                            local.get $i i32.const 1 i32.add local.set $i
                            br $next
                        end end
                        i64.const {reply}))"#,
                shown = data(shown.bytes()),
                hidden = data(hidden.bytes()),
                cancel = data(cancel.bytes()),
                layout = *mod_api::wire::LAYOUT,
                shown_len = shown.bytes().len(),
                hidden_len = hidden.bytes().len(),
                reply = (4608u64 << 32) | cancel.bytes().len() as u64,
            ),
            &calls,
        ))
        .unwrap();
        horizon_mod_wasm::fixture::module(&bytes).unwrap()
    }

    #[test]
    fn a_server_joined_at_start_is_kept_in_the_server_list() {
        let root = std::env::temp_dir().join(format!("horizon-quick-play-{}", std::process::id()));
        let saves = root.join("saves");
        std::fs::create_dir_all(&saves).unwrap();
        let entry = quick_play_server(&saves, "play.example.org:25570", "Player".into());
        assert!(
            matches!(&entry, PendingWorldEntry::Server { address, .. } if address == "play.example.org:25570")
        );
        quick_play_server(&saves, "play.example.org:25570", "Player".into());
        let file = horizon_client::multiplayer::servers_file(&saves);
        let (shown, hidden) = horizon_protocol::servers::load_all(&file);
        let _ = std::fs::remove_dir_all(&root);
        // One hidden entry, which the pack prompt's answer is saved to.
        assert!(shown.is_empty());
        assert_eq!(hidden.len(), 1);
        assert_eq!(hidden[0].ip, "play.example.org:25570");
        assert_eq!(hidden[0].accept_textures, None);
    }

    fn gui(root: &std::path::Path) -> UiResources {
        UiResources {
            atlas: HudAtlas::fonts(&horizon_assets::resource_source::ResourceSource::directory(
                root.to_path_buf(),
            ))
            .unwrap(),
            panorama: Arc::new(horizon_client::gfx::panorama::Faces::colour([
                96, 110, 111, 255,
            ])),
            splashes: Arc::from(""),
        }
    }

    /// The loading menu's languages come from the merged pack source once the
    /// loader published it: a pack-only language is offered (and loadable),
    /// as on the in-game screen.
    #[test]
    fn the_menu_offers_a_pack_only_language_once_the_source_arrives() {
        let root = std::env::temp_dir().join(format!(
            "horizon-startup-menu-languages-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let vanilla = root.join("vanilla");
        let pack = root.join("pack");
        std::fs::create_dir_all(vanilla.join("assets/minecraft/lang")).unwrap();
        std::fs::write(vanilla.join("assets/minecraft/lang/en_us.json"), "{}").unwrap();
        std::fs::create_dir_all(pack.join("assets/minecraft/lang")).unwrap();
        std::fs::write(pack.join("assets/minecraft/lang/xx_yy.json"), "{}").unwrap();
        std::fs::write(
            pack.join("pack.mcmeta"),
            r#"{"pack":{"pack_format":1},"language":{"xx_yy":{"name":"Xh","region":"Yland"}}}"#,
        )
        .unwrap();
        let (_sender, receiver) = std::sync::mpsc::channel();
        let mut loading = loading(receiver);
        loading.menu.root = vanilla.clone();
        loading.open_menu_options(Page::Language);
        let codes = |loading: &Loading| {
            loading
                .menu
                .options
                .languages
                .iter()
                .map(|info| info.code.clone())
                .collect::<Vec<_>>()
        };
        assert!(
            !codes(&loading).iter().any(|code| code == "xx_yy"),
            "before the source arrives only the prepared root speaks: {:?}",
            codes(&loading)
        );
        // As the loader composes it: the merged source over the vanilla root,
        // not the pack folder alone.
        let pack_obj = horizon_client::packs::Pack::mod_layer(
            "file/Pack".into(),
            horizon_client::packs::Source::Dir(pack.clone()),
        );
        loading.menu.source = Some(
            horizon_client::packs::resources(
                horizon_assets::resource_source::ResourceSource::directory(vanilla.clone()),
                &[pack_obj],
            )
            .unwrap(),
        );
        loading.open_menu_options(Page::Language);
        assert!(
            codes(&loading).iter().any(|code| code == "xx_yy"),
            "the pack language is offered: {:?}",
            codes(&loading)
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// Serializes tests that write the process-wide `SCALING` table through
    /// `set_root` (directly, or via `Loading::set_ui`): holding it across the
    /// whole test, not just the `set_root` call, keeps a parallel writer from
    /// replacing the metadata before the assertions run.
    static METADATA_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// `set_root` installs the nine-slice metadata from the resolved source,
    /// not from the prepared directory alone: a pack's override wins over
    /// vanilla's (Faithful's tooltip/frame border 12, vanilla's 10) and a
    /// base-only sprite keeps its own metadata.
    #[test]
    fn set_root_loads_nine_slice_metadata_from_the_resolved_source() {
        let _metadata = METADATA_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!(
            "horizon-startup-menu-metadata-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let vanilla = root.join("vanilla");
        let pack = root.join("pack");
        let write_mcmeta = |dir: &std::path::Path, rel: &str, body: &str| {
            let path = dir.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, body).unwrap();
        };
        write_mcmeta(
            &vanilla,
            "assets/minecraft/textures/gui/sprites/tooltip/frame.png.mcmeta",
            r#"{"gui":{"scaling":{"type":"nine_slice","width":100,"height":100,"border":10,"stretch_inner":true}}}"#,
        );
        write_mcmeta(
            &vanilla,
            "assets/minecraft/textures/gui/sprites/widget/button.png.mcmeta",
            r#"{"gui":{"scaling":{"type":"nine_slice","width":20,"height":12,"border":3}}}"#,
        );
        write_mcmeta(
            &pack,
            "assets/minecraft/textures/gui/sprites/tooltip/frame.png.mcmeta",
            r#"{"gui":{"scaling":{"type":"nine_slice","width":100,"height":100,"border":12,"stretch_inner":true}}}"#,
        );
        let pack_obj = horizon_client::packs::Pack::mod_layer(
            "file/Pack".into(),
            horizon_client::packs::Source::Dir(pack.clone()),
        );
        let source = horizon_client::packs::resources(
            horizon_assets::resource_source::ResourceSource::directory(vanilla.clone()),
            &[pack_obj],
        )
        .unwrap();
        let mut menu = StartupMenu::default();
        menu.set_root(
            vanilla.clone(),
            source,
            &Settings::default(),
            Arc::from([]),
            "",
        );
        assert_eq!(
            horizon_client::ui::installed_nine_slice("gui/sprites/tooltip/frame"),
            Some((100, 100, [12; 4], true)),
            "the pack's frame metadata wins over vanilla's"
        );
        assert_eq!(
            horizon_client::ui::installed_nine_slice("gui/sprites/widget/button"),
            Some((20, 12, [3; 4], false)),
            "a base-only sprite keeps its metadata"
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    fn loading(receiver: Receiver<LoaderMsg>) -> Loading {
        Loading {
            window: None,
            renderer: None,
            world_renderer_time: None,
            boot: horizon_client::hud::HudAtlas::boot(),
            gui: None,
            settings: Settings::default(),
            fullscreen: horizon_client::window::FullscreenState::new(false),
            video_modes: Default::default(),
            options: None,
            vanilla_root: PathBuf::new(),
            pack_error: None,
            started: Instant::now(),
            panorama_rotation: Default::default(),
            progress: Progress::new(),
            receiver,
            loaded: None,
            delivered: false,
            handle: None,
            shown: false,
            ui_at: None,
            title_drawn: false,
            menu: StartupMenu::default(),
            device_recoveries: 0,
            error: None,
        }
    }

    #[test]
    fn tab_shortcuts_precede_startup_focus_and_discard_its_old_state() {
        let scratch = tempfile::tempdir().unwrap();
        let mut title = Title::new(scratch.path().join("saves"), scratch.path(), "");
        title.mode = horizon_client::title::Mode::Create {
            name: "Test".into(),
            seed: String::new(),
            creative: false,
            focus: 0,
            options: Default::default(),
        };
        let (_, receiver) = std::sync::mpsc::channel();
        let mut loading = loading(receiver);
        loading.gui = Some(UiResources {
            atlas: HudAtlas::boot(),
            panorama: Arc::new(horizon_client::gfx::panorama::Faces::colour([0; 4])),
            splashes: Arc::from(""),
        });
        loading.menu.title = Some(title);
        let ctrl = if cfg!(target_os = "macos") {
            ModifiersState::SUPER
        } else {
            ModifiersState::CONTROL
        };
        for (shift, expected) in [(false, 1), (true, 0)] {
            let rect = [10.0, 20.0, 100.0, 20.0];
            horizon_client::widgets::cover_frame();
            horizon_client::widgets::record("Test", rect, true);
            horizon_client::widgets::end_frame(1);
            loading.menu.key_focus = Some(Target {
                rect,
                kind: Kind::Button,
            });
            loading.menu.key_origin = Some(rect);
            loading.menu.key_nudge = Some((rect, 40.0));
            loading.menu.key_slider_edit = true;
            loading.menu.modifiers = ctrl
                | if shift {
                    ModifiersState::SHIFT
                } else {
                    ModifiersState::empty()
                };
            assert!(loading.menu_key_focus(&NoEventLoop, KeyCode::Tab));
            let horizon_client::title::Mode::Create { options, .. } =
                &loading.menu.title.as_ref().unwrap().mode
            else {
                panic!("create tab");
            };
            assert_eq!(options.tab, expected);
            assert!(loading.menu.key_focus.is_none());
            assert!(loading.menu.key_origin.is_none());
            assert!(loading.menu.key_nudge.is_none());
            assert!(!loading.menu.key_slider_edit);
        }
    }

    #[test]
    #[ignore = "daily"]
    fn queued_creation_is_reconciled_at_handoff() {
        use horizon_client::gamerules::Value;
        use mod_api::{Hooks, Registrar, RegistrationContext};
        struct Mod;
        #[mod_api::__subscriptions]
        impl Hooks for Mod {
            fn register(&self, registrar: &mut dyn Registrar, _: &RegistrationContext) {
                registrar.game_rule_category("machines").unwrap();
                registrar
                    .game_rule_bool("enabled", "example:machines", true)
                    .unwrap();
            }
        }
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new("example", Box::new(Mod))].into();
        mod_platform::testing::with_mods(mods, || {
            with_client_game(|game| {
                let saves = std::env::temp_dir()
                    .join(format!("horizon-startup-rules-{}", std::process::id()));
                let _ = std::fs::remove_dir_all(&saves);
                let mut title = game.new_title(saves);
                title.enter_singleplayer();
                let Action::Create { mut options, .. } = title.create_action() else {
                    panic!("creation")
                };
                options.rules.set("keep_inventory", Value::Bool(true));
                let mut menu = StartupMenu {
                    title: Some(title),
                    pending: Some(PendingWorldEntry::Local {
                        folder: "test".into(),
                        name: None,
                        seed: Some(1),
                        creative: true,
                        create: Some(Box::new(options)),
                        existing_only: false,
                    }),
                    ..Default::default()
                };
                menu.handoff(game);
                let Some(PendingWorldEntry::Local {
                    create: Some(options),
                    ..
                }) = &game.pending_entry
                else {
                    panic!("pending")
                };
                assert_eq!(
                    options.rules.get("example:enabled"),
                    Some(Value::Bool(true))
                );
                assert_eq!(options.rules.get("keep_inventory"), Some(Value::Bool(true)));
                let request = super::super::world_loading::WorldRequest::new(
                    "test",
                    None,
                    None,
                    true,
                    Some(options),
                    options.rules.registry().clone(),
                )
                .unwrap();
                assert!(Arc::ptr_eq(
                    &request.rule_registry,
                    options.rules.registry()
                ));
            })
        });
    }

    #[test]
    #[ignore = "daily"]
    fn live_gui_scale_uses_the_current_owner() {
        let (_, receiver) = std::sync::mpsc::channel();
        let mut first = loading(receiver);
        let (_, receiver) = std::sync::mpsc::channel();
        let mut second = loading(receiver);
        first.settings.gui_scale = 3;
        second.settings.gui_scale = 3;
        second.settings.force_unicode = true;
        let view = |owner: &Loading| {
            let batch = HudBatch::new([960, 720], owner.settings.gui_scale_inputs());
            (batch.scale, batch.width, batch.height)
        };
        assert_eq!(view(&first), (3.0, 320.0, 240.0));
        assert_eq!(view(&second), (4.0, 240.0, 180.0));
        super::super::native_entity_refs::tests::with_game(|server| {
            server.settings.gui_scale = 1;
            server.apply_ui_settings();
            assert_eq!(view(&first), (3.0, 320.0, 240.0));
            assert_eq!(view(&second), (4.0, 240.0, 180.0));
        });
        first.settings.force_unicode = true;
        first.menu.pointer = (400.0, 200.0);
        first.apply_menu_settings();
        assert_eq!(view(&first), (4.0, 240.0, 180.0));
        assert_eq!(first.menu.cursor.input(), (100.0, 50.0));
    }

    #[test]
    #[ignore = "daily"]
    fn resource_pack_drops_import_from_startup_and_game_options() {
        if super::super::native_entity_refs::tests::run_fresh_cases(
            "game::startup_menu::tests::resource_pack_drops_import_from_startup_and_game_options",
            "HORIZON_RESOURCE_PACK_DROP_CHILD",
            &["import"],
        ) {
            return;
        }
        // Only this exact test runs in the child. Keep the game directory empty,
        // separate from the isolated homes created by run_fresh_cases.
        let previous_dir = std::env::current_dir().unwrap();
        let scratch = tempfile::tempdir().unwrap();
        std::env::set_current_dir(scratch.path()).unwrap();
        let root =
            PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").expect("prepared resources"));
        let game_dir = std::env::current_dir().unwrap();
        assert!(
            std::fs::read_dir(&game_dir).unwrap().next().is_none(),
            "run the built test executable directly from an empty scratch game directory"
        );
        let source = game_dir.join("drop-fixtures");
        std::fs::create_dir(&source).unwrap();
        for name in ["Startup pack", "Game pack"] {
            let path = source.join(name);
            std::fs::create_dir_all(&path).unwrap();
            std::fs::write(
                path.join("pack.mcmeta"),
                br#"{"pack":{"pack_format":1,"description":"Drop test"}}"#,
            )
            .unwrap();
        }
        let (_sender, receiver) = std::sync::mpsc::channel();
        let mut loading = loading(receiver);
        loading.gui = Some(gui(&root));
        loading.vanilla_root = root.clone();
        loading.open_menu_options(Page::Packs);
        loading
            .menu_event(
                &NoEventLoop,
                WindowEvent::DroppedFile(source.join("Startup pack")),
            )
            .unwrap();
        assert!(
            loading
                .menu
                .options
                .pack_screen
                .as_ref()
                .unwrap()
                .confirming()
        );
        assert!(!packs::packs_dir().join("Startup pack").exists());
        let batch = HudBatch::new(loading.menu_size(), loading.settings.gui_scale_inputs());
        let events = loading.menu.options.click(
            &mut loading.settings,
            &loading.gui.as_ref().unwrap().atlas,
            batch.width / 2.0 - 150.0,
            batch.height / 2.0 + 20.0,
            (batch.width, batch.height),
            [1280, 720],
            false,
            false,
        );
        assert!(events.iter().any(|e| matches!(e, Event::ImportPacks(_))));
        loading.menu_option_events(events);
        assert!(
            packs::packs_dir()
                .join("Startup pack/pack.mcmeta")
                .is_file()
        );
        assert!(
            loading
                .menu
                .options
                .pack_infos
                .iter()
                .any(|p| p.id == "file/Startup pack")
        );
        assert!(loading.settings.resource_packs.is_empty());

        with_client_game(|game| {
            game.title = Some(game.new_title(PathBuf::from("saves")));
            game.open_options_at(true, Page::Packs);
            // `MouseHandler.onDrop` logs the input with the framerate tracker,
            // so the drop stamps last_input like any other input.
            let stale = [3600, 600, 60, 1]
                .iter()
                .find_map(|secs| Instant::now().checked_sub(Duration::from_secs(*secs)))
                .expect("a checkable past instant");
            game.last_input = stale;
            game.handle_window_event_inner(
                &NoEventLoop,
                WindowEvent::DroppedFile(source.join("Game pack")),
            );
            assert!(
                game.last_input > stale,
                "a file drop stamps the input time the inactivity FPS limit reads"
            );
            assert!(game.ui.options.pack_screen.as_ref().unwrap().confirming());
            assert!(!packs::packs_dir().join("Game pack").exists());
            let size = game.gui_size();
            let events = game.ui.options.click(
                &mut game.settings,
                &game.gui.atlas,
                size.0 / 2.0 - 150.0,
                size.1 / 2.0 + 20.0,
                size,
                [1280, 720],
                false,
                false,
            );
            assert!(events.iter().any(|e| matches!(e, Event::ImportPacks(_))));
            game.handle_option_events(events).unwrap();
            assert!(packs::packs_dir().join("Game pack/pack.mcmeta").is_file());
            assert!(
                game.ui
                    .options
                    .pack_infos
                    .iter()
                    .any(|p| p.id == "file/Game pack")
            );
            assert!(game.settings.resource_packs.is_empty());
        });
        std::env::set_current_dir(previous_dir).unwrap();
    }

    #[test]
    fn the_world_renderer_waits_for_the_first_title_frame() {
        let (_send, receiver) = std::sync::mpsc::channel();
        let mut loading = loading(receiver);
        // No menu bundle yet: nothing to wait for.
        assert!(loading.ready_for_handoff());
        // The title artwork is up but no frame of it was presented.
        loading.ui_at = Some(Instant::now());
        assert!(!loading.ready_for_handoff());
        loading.title_drawn = true;
        assert!(loading.ready_for_handoff());
        // A window never asked to redraw doesn't hold the start for long.
        loading.title_drawn = false;
        loading.ui_at = Instant::now().checked_sub(Duration::from_secs(2));
        assert!(loading.ready_for_handoff());
    }

    #[test]
    fn menu_is_usable_while_the_core_worker_is_blocked() {
        // `set_ui` below installs metadata through `set_root`; keep the
        // process-wide `SCALING` table stable while this test runs.
        let _metadata = METADATA_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join("horizon-startup-menu-no-world-resources");
        let (sender, receiver) = std::sync::mpsc::channel();
        let (release, wait) = std::sync::mpsc::channel();
        let (published, published_rx) = std::sync::mpsc::channel();
        let worker_root = root.clone();
        let worker = std::thread::spawn(move || {
            sender
                .send(LoaderMsg::Ui(
                    gui(&worker_root),
                    worker_root.clone(),
                    horizon_assets::resource_source::ResourceSource::directory(worker_root),
                ))
                .unwrap();
            published.send(()).unwrap();
            wait.recv().unwrap();
            sender
                .send(LoaderMsg::Done(Err("core failure".into())))
                .unwrap();
        });
        published_rx.recv().unwrap();
        let mut loading = loading(receiver);
        loading.poll_menu_resources().unwrap();
        assert!(loading.gui.is_some());
        assert!(loading.loaded.is_none());
        assert!(!worker.is_finished());
        // Navigate and enter a world name without a registry, biomes, pack
        // tables or a Game. Replacing fallback artwork preserves this state.
        let title = loading.menu.title.as_mut().unwrap();
        title.mode = horizon_client::title::Mode::Create {
            name: String::new(),
            seed: "42".into(),
            creative: true,
            focus: 0,
            options: Default::default(),
        };
        title.type_text("My world");
        loading.set_ui(
            gui(&root),
            root.clone(),
            horizon_assets::resource_source::ResourceSource::directory(root),
        );
        let action = loading.menu.title.as_ref().unwrap().create_action();
        loading.menu.queue_entry(action, "Player".into());
        assert!(
            matches!(&loading.menu.pending, Some(PendingWorldEntry::Local {
            name: Some(name), seed: Some(42), creative: true, create: Some(_), ..
        }) if name == "My world")
        );
        let mut batch = HudBatch::scratch([1280, 720]);
        loading.draw_menu(&mut batch);
        assert!(
            !batch.vertices.is_empty(),
            "queued entry draws loading progress"
        );
        release.send(()).unwrap();
        worker.join().unwrap();
        loading.poll_menu_resources().unwrap();
        assert!(matches!(loading.loaded, Some(Err(ref error)) if error == "core failure"));
    }

    #[test]
    fn queued_server_keeps_address_player_identity_and_lan_kind() {
        let mut menu = StartupMenu::default();
        menu.queue_entry(
            Action::Connect {
                address: "localhost:25565".into(),
                lan: true,
                realm: false,
                server_name: Some("Hub".into()),
            },
            "Guest".into(),
        );
        assert!(
            matches!(menu.pending.take(), Some(PendingWorldEntry::Server { address, server_name, name, lan: true, .. })
            if address == "localhost:25565" && name == "Guest" && server_name.as_deref() == Some("Hub"))
        );
        assert!(menu.pending.take().is_none(), "an entry is consumed once");
    }

    #[test]
    fn a_failed_generation_keeps_its_error_after_the_loader_ends() {
        let (sender, receiver) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            sender
                .send(LoaderMsg::Done(Err("missing facts.json".into())))
                .unwrap();
        });
        let mut loading = loading(receiver);
        loading.handle = Some(worker);
        while loading.loaded.is_none() {
            loading.poll_menu_resources().unwrap();
        }
        // App::about_to_wait takes the result to report it; the loop may poll
        // once more before it exits, with the loader gone.
        assert!(matches!(loading.loaded.take(), Some(Err(e)) if e == "missing facts.json"));
        while !loading.handle.as_ref().is_none_or(JoinHandle::is_finished) {
            std::thread::yield_now();
        }
        loading.poll_menu_resources().unwrap();
        assert!(loading.loaded.is_none());
    }

    #[test]
    fn a_panicking_loader_reports_its_panic() {
        let (sender, receiver) = std::sync::mpsc::channel::<LoaderMsg>();
        let worker = std::thread::spawn(move || {
            let _sender = sender;
            panic!("atlas has no fonts");
        });
        while !worker.is_finished() {
            std::thread::yield_now();
        }
        let mut loading = loading(receiver);
        loading.handle = Some(worker);
        assert_eq!(
            loading.poll_menu_resources().unwrap_err().to_string(),
            "resource loader stopped before finishing: atlas has no fonts"
        );
    }

    #[test]
    fn disconnected_core_worker_is_reported_instead_of_waiting_forever() {
        let (sender, receiver) = std::sync::mpsc::channel();
        drop(sender);
        let mut loading = loading(receiver);
        assert_eq!(
            loading.poll_menu_resources().unwrap_err().to_string(),
            "resource loader stopped before finishing: no loader thread was running"
        );
    }
}

#[cfg(test)]
mod quirk_tests {
    use super::*;
    use horizon_core::nbt::Tag;

    /// `EditBox.keyPressed` on the title screens' fields word-steps on
    /// `hasControlDownWithQuirk`, so a physically held edit modifier (no
    /// modifiers word bit) deletes the word from the world search box,
    /// where plain Ctrl would delete one character.
    #[test]
    fn a_word_modifier_backspace_deletes_the_word_on_the_title_search() {
        let root =
            std::env::temp_dir().join(format!("horizon-editbox-quirk-{}", std::process::id()));
        let saves = root.join("saves");
        std::fs::create_dir_all(saves.join("World")).unwrap();
        crate::save::write_dat(
            &saves.join("World").join("level.dat"),
            Tag::compound([(
                "Data",
                Tag::compound([
                    ("LevelName", Tag::String("World".into())),
                    ("DataVersion", Tag::Int(horizon_world::DATA_VERSION)),
                    ("GameType", Tag::Int(1)),
                    ("allowCommands", Tag::Byte(1)),
                    (
                        "WorldGenSettings",
                        Tag::compound([("seed", Tag::Long(123456))]),
                    ),
                    (
                        "Version",
                        Tag::compound([("Name", Tag::String("26.3".into()))]),
                    ),
                    ("UnmodeledData", Tag::Long(987654321)),
                ]),
            )]),
        )
        .unwrap();
        let mut title = Title::new(saves, &root, "");
        title.enter_singleplayer();
        title.click(240.0, 30.0, (480.0, 262.0));
        title.type_text("hello world");
        let mut menu = StartupMenu {
            title: Some(title),
            ..Default::default()
        };
        // Only the platform edit modifier (Cmd on macOS, Control
        // elsewhere), so an inverted platform choice fails this test.
        if cfg!(target_os = "macos") {
            menu.physical_keys.insert(KeyCode::SuperLeft);
        } else {
            menu.physical_keys.insert(KeyCode::ControlLeft);
        }
        menu.title_key_code(
            winit::keyboard::PhysicalKey::Code(KeyCode::Backspace),
            None,
            None,
            (480.0, 262.0),
        );
        assert_eq!(
            menu.title.as_ref().unwrap().search_text(),
            "hello ",
            "the word modifier deleted one character, not the word"
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
