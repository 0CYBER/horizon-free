//! The launcher's state set up (`Launcher::new`), its settings saved, page changes, the
//! launcher's own updates and the release list.
use super::*;

/// Whether a launcher download page may be offered: a package-managed copy updates through
/// its package manager, and a blank website is "hide the link" (see `Links`): no page.
pub(super) fn download_page_offered(website: &str, package_managed: bool) -> bool {
    !package_managed && !website.trim().is_empty()
}

impl ReleaseCheck {
    // A retry can have set Loading while a background check is in flight.
    // Only the operation responsible for loading the page may replace it with an error.
    fn message(&self, releases: Result<(Vec<Release>, backend::Links), String>) -> Option<Msg> {
        (matches!(self, Self::Load) || releases.is_ok()).then_some(Msg::Releases(releases))
    }
}

impl Launcher {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let migration_error = instances::absorb_held_selection().err();
        horizon_launcher::game_shader_api::draws_here();
        horizon_launcher::native_status::draws_here();
        horizon_launcher::storage::eviction::cleanup_after_start();
        let (tx, rx) = channel();
        let appearance = cx.observe_window_appearance(window, |this, window, cx| {
            this.theme = this.settings_theme(window);
            cx.notify();
        });
        let window_handle = window.window_handle();
        cx.spawn(async move |this, cx| loop {
            // Every 80 ms, or at once when a start hands the game over (`play_step::send_now`).
            let tick = cx.background_executor().timer(Duration::from_millis(80));
            let woken = play_step::waker().notified();
            futures_util::future::select(std::pin::pin!(tick), std::pin::pin!(woken)).await;
            if this
                .update(cx, |this, cx| this.drain(window_handle, cx))
                .is_err()
            {
                break;
            }
        })
        .detach();
        // Counts the time a partner banner is on screen, until it may be hidden.
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_secs(10))
                    .await;
                let counting = this.update(cx, |this, cx| {
                    let s = &mut this.settings;
                    // Horizon-free has no sponsor: nothing to count.
                    if !backend::PARTNER_BANNERS
                        || s.partner_hidden
                        || s.partner_seen_secs >= partner::SEEN_BEFORE_HIDE
                    {
                        return false;
                    }
                    // Count while the launcher is open so the Servers page banner can be hidden.
                    s.partner_seen_secs += 10;
                    if s.partner_seen_secs % 60 == 0
                        || s.partner_seen_secs >= partner::SEEN_BEFORE_HIDE
                    {
                        this.save_settings();
                        cx.notify();
                    }
                    true
                });
                if !matches!(counting, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
        let consent_error =
            horizon_launcher::native_status::migrate_native_consents_on_disk().err();
        let mut settings = Settings::load();
        startup::after_first_frame(window, startup::cleanup_updates);
        if migration_error.is_some() {
            settings.instance_versions_migrated = false;
        }
        i18n::set(settings.language());
        if settings.minecraft_dir.is_none() {
            settings.minecraft_dir = backend::default_minecraft_dir();
        }
        let settings_baseline = settings.clone();
        if consent_error.is_some() {
            // Settled now and saved with the next change, so mods turned on later still ask.
            horizon_launcher::native_status::migrate_native_consents(&mut settings);
        }
        // Release builds on Linux put their entry back in the applications menu when there is
        // none or it starts a program that is gone (a moved or deleted binary), never over one
        // that works; `HORIZON_LAUNCHER_DESKTOP_ENTRY=1` does it in a development build.
        if cfg!(target_os = "linux")
            && settings.desktop_entry()
            && (!cfg!(debug_assertions)
                || std::env::var_os("HORIZON_LAUNCHER_DESKTOP_ENTRY").is_some())
        {
            std::thread::spawn(|| {
                let _ = horizon_launcher::desktop::repair(backend::exe_path());
            });
        }
        // macOS: the .dmg only puts Horizon.app in Applications, so Terminal can't find
        // `horizon-launcher`. Link it into ~/.local/bin and the shell's PATH (`cli_path`),
        // unless the player turned that off. Only from the app bundle: a test or development
        // binary leaves the real home alone.
        #[cfg(target_os = "macos")]
        if settings.cli_path() && backend::app_bundle(backend::exe_path()).is_some() {
            std::thread::spawn(|| {
                if !Settings::load().cli_path() {
                    // Turned off since this start read it: install nothing.
                    return;
                }
                if let Ok(installed) = horizon_launcher::cli_path::install(backend::exe_path()) {
                    if !Settings::load().cli_path() {
                        // Turned off while this worker ran: the player's last choice wins.
                        let _ = horizon_launcher::cli_path::remove();
                        return;
                    }
                    if installed.startup.is_some() {
                        crate::glass_toast::say(tr(
                            "horizon-launcher is now in Terminal: turn it off in Settings › About.",
                        ));
                    }
                }
            });
        }
        let installed = backend::installed();
        let installed_minecraft = Self::installed_minecraft(&installed);
        settings.keep_installed_selection(&installed);
        // Pin the window's chrome (macOS title bar) to the choice before the theme reads
        // `window.appearance()`, so both draw the same look.
        titlebar::apply_appearance(window, settings.appearance);
        let scene = cx.new(|_| scene::Scene::new());
        let sky = cx.new(|cx| sky::SkyView::new(window, cx));
        let rain = cx.new(|_| rain::Rain::new());
        let backdrop =
            cx.new(|_| window_root::Backdrop::new(scene.clone(), sky.clone(), rain.clone()));
        let mut this = Self {
            theme: crate::theme::from_settings(&settings, window.appearance()),
            page: Page::from_env(),
            behind: Page::Play,
            switches: 0,
            content_scroll: Scrollbar::default(),
            rubber: glide::Rubber::default(),
            sheet_scroll: Scrollbar::default(),
            nav_strip: nav_strip::NavStrip::default(),
            settings_pane: gpui::ScrollHandle::new(),
            settings_query: line_edit::LineEdit::new(String::new(), 80, 40),
            settings_query_focus: cx.focus_handle(),
            settings_query_focused: false,
            whats_new_open: None,
            versions_open: HashMap::new(),
            settings_marked: 0,
            blocks_updates_top: std::rc::Rc::new(std::cell::Cell::new(None)),
            version_menu: false,
            minecraft_menu: false,
            sheet_size: None,
            mods_sticky: sticky::Sticky::default(),
            long_list: cull::Cull::default(),
            updates: Updates::default(),
            checked: None,
            checking_updates: false,
            update_error: None,
            // The installer the last Update or close started could not put the new launcher in place.
            self_update: horizon_launcher::update_handoff::take_failure()
                .map_or(SelfUpdate::Idle, |e| SelfUpdate::Stuck(Some(e))),
            self_update_hidden: false,
            min_restart_tried: horizon_launcher::update_handoff::min_restarted(),
            update_install: None,
            instance_install: None,
            manual_install_for: None,
            install_queue: VecDeque::new(),
            bar: (0., 0.),
            releases: Load::Loading,
            stale_list: None,
            installed,
            installed_minecraft,
            installing: None,
            removing: Vec::new(),
            disk: Default::default(),
            storage_report: None,
            storage_pending: false,
            storage_tried: 0,
            storage_trims: Default::default(),
            storage_trimming: None,
            storage_confirm: None,
            storage_error: None,
            storage_revoke: None,
            storage_counting: None,
            storage_visit: 0,
            storage_revoke_error: None,
            native_along: None,
            install_error: None,
            importing_build: false,
            import_error: None,
            pending_build_import: None,
            deferred_play_after_build: None,
            active_build_import_route: None,
            build_import_origin: None,
            build_import_dropped: false,
            held: held_update_dialog::Held::new(cx),
            build_import_focus: cx.focus_handle(),
            build_import_cancel_focus: cx.focus_handle().tab_stop(true),
            build_import_trust_focus: cx.focus_handle().tab_stop(true),
            native_step: None,
            native_stopping: false,
            native_prepare_first: None,
            native_progress: None,
            first_build: None,
            play_after_build: None,
            native_done: None,
            native_error: None,
            native_unfetched: false,
            native_failed_mods: Vec::new(),
            native_unreadable: Vec::new(),
            native_worlds: None,
            pending_consent: None,
            consent_error: None,
            native_for: None,
            native_failed_request: None,
            native_tools_install: None,
            native_built_mods: Vec::new(),
            rooms: Default::default(),
            native_builds: Default::default(),
            native_log: Default::default(),
            confirm_remove: None,
            notes_open: Default::default(),
            notes: Default::default(),
            technical_open: Default::default(),
            picker: glass_home::PickerState::default(),
            accent_strip: false,
            look_sliders: Default::default(),
            hue_area: std::rc::Rc::new(std::cell::Cell::new(None)),
            hue_dragging: false,
            language_menu: false,
            account_menu: false,
            row_menu: Default::default(),
            rail: Default::default(),
            sheet_tab: Default::default(),
            look: horizon_theme::glass::Glass::default_look(),
            menu_closed_at: None,
            wardrobe: None,
            wardrobes_aside: Vec::new(),
            wardrobe_marks: Default::default(),
            wardrobe_reload: false,
            mine_owner: None,
            mine_unparked: None,
            shop: Default::default(),
            shop_status: None,
            shop_kept: None,
            skin: None,
            dev_clicks: 0,
            dev_options: false,
            offline_name: offline_name(),
            // The first draw takes the launcher theme from Settings.
            restyle: true,
            background_error: None,
            location_target: None,
            location_real_target: horizon_launcher::data_location::linked_data_folder_target(),
            location_error: location_page::startup_error(),
            location_note: location_page::startup_note(),
            args_input: line_edit::LineEdit::new(settings.game_args.clone(), 1024, 38),
            args_focused: false,
            args_focus: cx.focus_handle(),
            proxy_input: line_edit::LineEdit::new(
                settings.proxy.clone().unwrap_or_default(),
                256,
                44,
            ),
            proxy_focused: false,
            proxy_focus: cx.focus_handle(),
            cert_input: line_edit::LineEdit::new(
                settings.custom_cert_path.clone().unwrap_or_default(),
                256,
                44,
            ),
            cert_focused: false,
            cert_error: settings.custom_cert_path.as_ref().and_then(|path| {
                horizon_launcher::proxy::validate_cert_file(path)
                    .err()
                    .map(|err| tr(&err).to_string())
            }),
            cert_focus: cx.focus_handle(),
            settings_baseline,
            settings,
            settings_save_error: migration_error.or(consent_error),
            links: backend::Links::default(),
            preparing: false,
            prepare_log: VecDeque::new(),
            log_revision: 0,
            prepare_error: None,
            prepare_fix: None,
            client: None,
            clients_behind: Vec::new(),
            behind_lines: 0,
            client_error: None,
            client_started: None,
            client_log_incomplete: false,
            client_home: None,
            client_build: None,
            api_notice: Default::default(),
            crash: None,
            client_stop_pressed: false,
            servers: servers_page::Servers::new(),
            internet: internet::Internet::new(),
            root_focus: cx.focus_handle(),
            palette: None,
            palette_leaving: None,
            toast_seen: None,
            accounts: Accounts::load(),
            #[cfg(target_os = "linux")]
            storage_note: None,
            auth_status: HashMap::new(),
            auth_progress: HashMap::new(),
            profile_heads: profile_heads::Heads::default(),
            auth_checked: None,
            sign_in_target: None,
            sign_in_restart_failed: None,
            auth_busy: HashMap::new(),
            auth_next: 0,
            pending_recheck: None,
            sign_in: None,
            sign_in_state: None,
            keychain: None,
            owner: None,
            owner_screen_open: false,
            starting_client: None,
            starting_instance: None,
            pre_launch_stop: None,
            play_when_prepared: None,
            auto_prepared: None,
            friend_code: line_edit::LineEdit::new(String::new(), 256, 32),
            friend_focused: false,
            window_width: 0.,
            window_long_side: 0.,
            scale_factor: 1.,
            friend_focus: cx.focus_handle(),
            joining: None,
            quick_play: None,
            client_run: None,
            client_vars: Vec::new(),
            collection: collection::Collection::load(),
            agents: agents_page::AgentsUi::default(),
            playing: None,
            official_players: None,
            tx,
            rx,
            _appearance: appearance,
            _activation: observe_window_focus(window, cx, Launcher::reload_instances),
            perf: perf::Perf::new("session"),
            install_started: None,
            prepare_started: None,
            prepare_job: None,
            download_seen: None,
            home_tab: home_tabs::HomeTab::from_env(),
            mods_back_home: false,
            home_menu: Default::default(),
            folder_hovered: false,
            list_hover: None,
            list_menu: None,
            home_strip: Default::default(),
            instance_mods: Default::default(),
            mod_preview: Default::default(),
            project_icons: Default::default(),
            play_pressed: None,
            play_spawned: None,
            registry_after_exit: false,
            drained_at: std::time::SystemTime::now(),
            renew_checked: None,
            play_step: Default::default(),
            bench: perf::Bench::from_env(),
            packs: Vec::new(),
            registry_packs: Vec::new(),
            packs_loaded: None,
            packs_reading: Default::default(),
            pack_open: None,
            pack_filter: None,
            pack_busy: false,
            pack_log: VecDeque::new(),
            pack_error: None,
            found_packs: Vec::new(),
            found_scanning: false,
            starting_pack: None,
            starting_work: None,
            porting: None,
            mods: mods_page::Mods::new(cx),
            github: github_mods_page::Github::new(cx),
            instances: instances_page::Instances::default(),
            worlds: worlds_page::Worlds::default(),
            multiplayer: multiplayer_page::Multiplayer::default(),
            screenshots: screenshots_page::Screenshots::default(),
            shot_blur: Default::default(),
            pictures: Default::default(),
            game_packs: packs_page::Packs::default(),
            shader_answers: 0,
            native_answers: 0,
            late_keychain_read: false,
            world_packs: datapacks_page::WorldPacks::default(),
            export: None,
            launch: None,
            memory_slider: Default::default(),
            importing: Default::default(),
            console: Default::default(),
            aside: while_playing::Aside::new(window.window_handle()),
            shortcuts: Default::default(),
            side_servers: horizon_launcher::servers::list(),
            sky,
            scene,
            rain,
            backdrop,
            pushed: None,
            scale: window.scale_factor(),
        };
        if this.location_error.is_some() || this.location_note.is_some() {
            this.page = Page::Settings;
        }
        this.reload_instances();
        if this.bench.is_some() {
            this.perf.keep_local_log(false);
        }
        // The motion specimen is a local UI check; skip startup network, keychain and
        // background install work while it is open.
        if !specimen::wanted() {
            let tx = this.tx.clone();
            this.read_owner();
            std::thread::spawn(move || {
                let reused = backend::reuse_prepared_everywhere();
                if !reused.is_empty() {
                    let _ = tx.send(Msg::Reused(reused));
                }
            });
            this.load_profile_heads();
            this.load_auth_statuses(true);
            this.held_preview_from_env();
            this.check_held();
            this.check_updates(ReleaseCheck::Load);
            this.mods_auto_update();
            let (visibility, visible) = tokio::sync::watch::channel(window.is_visible());
            cx.observe_window_visibility(window, move |_, state, _, _| {
                visibility.send_replace(state.is_visible());
            })
            .detach();
            this.watch_shop(visible.clone(), cx);
            if home::getting_ready_preview() {
                this.preparing = true;
                this.play_when_prepared = this
                    .selected()
                    .cloned()
                    .zip(this.selected_instance().map(|i| i.id.clone()));
            }
            // `HORIZON_LAUNCHER_PAGE=new-instance`: the dialog open on Modded, for screenshots
            // (`new-instance-horizon`, `new-instance-vanilla`: on those).
            let kind = match std::env::var("HORIZON_LAUNCHER_PAGE").as_deref() {
                Ok("new-instance") => Some(new_instance::NewKind::Modded),
                Ok("new-instance-horizon") => Some(new_instance::NewKind::Horizon),
                Ok("new-instance-vanilla") => Some(new_instance::NewKind::Vanilla),
                _ => None,
            };
            if let Some(kind) = kind {
                this.open_instance_dialog(None);
                this.pick_kind(kind, cx);
            }
            if std::env::var("HORIZON_LAUNCHER_PAGE").as_deref() == Ok("edit-instance") {
                this.sheet_tab = glass_sheet::SheetTab::from_env().unwrap_or_default();
                this.open_instance_dialog(this.selected_instance().cloned());
            }
            if cfg!(debug_assertions)
                && matches!(
                    std::env::var("HORIZON_LAUNCHER_PAGE").as_deref(),
                    Ok("wardrobe" | "shop")
                )
            {
                this.wardrobe_preview();
            }
            // What the game and the launcher kept, if the player allows it and there is a server.
            this.mod_preview_from_env();
            telemetry::send_in_background();
            if horizon_telemetry::endpoint().is_some() {
                cx.on_next_frame(window, move |this, _, cx| {
                    this.watch_count(
                        visible.clone(),
                        |_| Msg::Playing(telemetry::playing_now()),
                        cx,
                    );
                    this.watch_count(
                        visible,
                        |address| Msg::OfficialPlayers(telemetry::official_players(&address)),
                        cx,
                    );
                });
            }
        }
        Self::read_controllers(window, cx);
        this
    }

    /// Wait after each answer, then for visibility. Missed intervals never queue up.
    fn watch_count(
        &self,
        mut visible: tokio::sync::watch::Receiver<bool>,
        read: fn(String) -> Msg,
        cx: &mut Context<Self>,
    ) {
        let tx = self.tx.clone();
        cx.spawn(async move |this, cx| {
            while visible.wait_for(|v| *v).await.is_ok() {
                let Ok(address) = this.read_with(cx, |this, _| this.links.official_server.clone())
                else {
                    break;
                };
                let answer = cx
                    .background_executor()
                    .spawn(async move { read(address) })
                    .await;
                if tx.send(answer).is_err() {
                    break;
                }
                cx.background_executor()
                    .timer(horizon_telemetry::live::INTERVAL)
                    .await;
            }
        })
        .detach();
    }

    /// Keeps the current choices in memory if writing fails; every page offers the same retry.
    pub(crate) fn save_settings(&mut self) -> bool {
        if !self.settings.instance_versions_migrated {
            if let Err(error) = instances::absorb_held_selection() {
                self.settings_save_error = Some(error);
                return false;
            }
            self.use_saved_selection(&Settings::load());
            self.settings.instance_versions_migrated = true;
            self.settings_baseline.instance_versions_migrated = true;
            self.reload_instances();
        }
        self.settings_save_error = self
            .settings
            .save_changes(&mut self.settings_baseline)
            .err();
        self.settings_save_error.is_none()
    }

    pub(crate) fn use_saved_selection(&mut self, saved: &Settings) {
        self.settings.selection_from(saved);
        self.settings_baseline.selection_from(saved);
    }

    pub(crate) fn settings_save_notice(&self, cx: &mut Context<Self>) -> Option<Div> {
        let error = self.settings_save_error.as_ref()?;
        let t = self.theme;
        Some(
            div()
                .flex_none()
                .px(px(theme::PAGE_GUTTER))
                .py(px(12.))
                .child(
                    crate::plate::plate(&t.night)
                        .flex()
                        .items_center()
                        .gap(px(16.))
                        .p(px(16.))
                        .child(
                            div()
                                .relative()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    shell::text(theme::night::UI, t.danger).child(tr(
                                        if self.settings.instance_versions_migrated {
                                            "Settings were not saved."
                                        } else {
                                            "Horizon cannot start until instance settings are saved."
                                        },
                                    )),
                                )
                                .child(
                                    shell::text(theme::night::CAPTION, t.ink_soft).child(trf(
                                        "Your changes are still in this window. Retry to save them. {error}",
                                        &[("error", error)],
                                    )),
                                ),
                        )
                        .child(
                            button("settings-save-retry", "Retry", Kind::Secondary, &t)
                                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                    this.save_settings();
                                    cx.notify();
                                })),
                        ),
                ),
        )
    }

    pub(crate) fn go(&mut self, page: Page) {
        // The CLI or another window may have changed the accounts: read them again (a small
        // file, once a switch).
        self.replace_accounts(Accounts::load());
        // Each check reads the keychain (a prompt on macOS): page switches check every account
        // at most once a minute, and an account added meanwhile at once.
        if self
            .auth_checked
            .is_none_or(|t| t.elapsed() >= Duration::from_secs(60))
            || (self.accounts.accounts.iter()).any(|a| !self.auth_status.contains_key(&a.uuid))
        {
            self.load_auth_statuses(true);
        }
        self.load_profile_heads();
        // A Turn off question left open isn't still asked the next time Settings opens.
        self.storage_revoke = None;
        // A Turn off error is read on the visit it shows in: leaving Settings settles it.
        if self.page == Page::Settings && page != Page::Settings {
            self.storage_revoke_error = None;
        }
        self.storage_counting = None;
        self.storage_visit += 1;
        self.wardrobe_reload |= matches!(page, Page::Wardrobe | Page::Shop);
        // The glass look's Settings is a dialog over the page: opening or closing it keeps the
        // page under it as it was (its scroll, no fade).
        let dialog = self.theme.glass
            && (page == Page::Settings || (self.page == Page::Settings && page == self.behind));
        if page != Page::Settings {
            self.behind = page;
        }
        if page != self.page && dialog {
            self.page = page;
        } else if page != self.page {
            self.page = page;
            self.switches += 1;
            self.content_scroll = Scrollbar::default();
            // A bounce on the page left behind isn't carried to the new one.
            self.rubber = glide::Rubber::default();
            self.long_list = cull::Cull::default();
            self.mods_sticky.reset();
            if page == Page::Mods {
                self.mods.reset_lists();
            }
        }
        self.picker.open = false;
        self.language_menu = false;
        self.mods.browse.sort_menu = false;
        self.account_menu = false;
    }

    /// Whether an in-window modal or overlay is up that Settings must not cover.
    fn overlay_open(&self) -> bool {
        self.welcoming()
            || self.asking_consent()
            || self.asking_owner()
            || self.pending_consent.is_some()
            || self.pending_build_import.is_some()
            || self.instances.dialog.is_some()
            || (self.page == Page::Servers
                && (self.servers.create.is_some() || self.servers.confirm_delete))
            || self.native_log.open
            || (self.page == Page::Play
                && self
                    .screenshots
                    .viewing
                    .is_some_and(|i| i < self.screenshots.list.len()))
            || self.held_dialog_open()
    }

    /// Opens Settings from the keyboard shortcut or app menu unless a blocking screen or dialog is
    /// up, closing the command palette and any sidebar row menu first if open. Moves focus to
    /// `root_focus` when opening so covered controls stop receiving input; leaves focus alone if
    /// already on Settings (unless closing the palette moved it).
    pub(super) fn open_settings_shortcut(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.overlay_open() {
            return;
        }
        let closed_palette = if self.palette.is_some() {
            self.palette_toggle(window, cx);
            true
        } else {
            false
        };
        let closed_row_menu = self.row_menu.open.take().is_some();
        if self.page != Page::Settings {
            self.go(Page::Settings);
            window.focus(&self.root_focus, cx);
            cx.notify();
        } else if closed_palette || closed_row_menu {
            cx.notify();
        }
    }

    /// Opens Settings straight on the Updates section (in both Glass and Blocky), clearing any
    /// active Settings search so Updates is always visible and scrolling after layout completes.
    pub(crate) fn open_settings_updates(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings_query.set(String::new());
        self.go(Page::Settings);
        if self.theme.glass {
            self.settings_pane
                .scroll_to_top_of_item(glass_settings::UPDATES_SECTION);
            cx.notify();
            // Next-frame callbacks run before that frame paints: two frames ensures Settings has
            // laid out its sections before scrolling, then a third refreshes the active nav tab.
            cx.on_next_frame(window, |_, window, cx| {
                cx.on_next_frame(window, |this, window, cx| {
                    if this.theme.glass && this.page == Page::Settings {
                        this.settings_pane
                            .scroll_to_top_of_item(glass_settings::UPDATES_SECTION);
                        cx.notify();
                        cx.on_next_frame(window, |this, _, cx| {
                            if this.theme.glass
                                && this.page == Page::Settings
                                && this.settings_section(glass_settings::SECTION_COUNT)
                                    != this.settings_marked
                            {
                                cx.notify();
                            }
                        });
                    }
                });
            });
        } else {
            self.blocks_updates_top.set(None);
            cx.notify();
            cx.on_next_frame(window, |_, window, cx| {
                cx.on_next_frame(window, |this, _, cx| {
                    if !this.theme.glass && this.page == Page::Settings {
                        if let Some(top) = this.blocks_updates_top.get() {
                            let pane = this.content_scroll.handle.bounds();
                            let scrolled = -this.content_scroll.handle.offset().y;
                            let target = (top - pane.top() + scrolled - px(20.)).max(px(0.));
                            let clamped = target.min(this.content_scroll.handle.max_offset().y);
                            this.content_scroll
                                .handle
                                .set_offset(gpui::point(px(0.), -clamped));
                            cx.notify();
                        }
                    }
                });
            });
        }
    }

    pub(crate) fn check_updates(&mut self, check: ReleaseCheck) {
        // One check at a time: a second start would let the first answer
        // clear `checking_updates` while this one is still running.
        if self.checking_updates {
            return;
        }
        self.checked = Some(Instant::now());
        self.checking_updates = true;
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let updates =
                backend::releases_and_updates(matches!(check, ReleaseCheck::Refresh), |releases| {
                    if let Some(message) = check.message(releases) {
                        let _ = tx.send(message);
                    }
                });
            let _ = tx.send(Msg::Updates(updates.map(Box::new)));
        });
    }

    /// A downloaded launcher update's line in both sidebar styles: when it goes in.
    pub(crate) fn launcher_ready_note(&self, version: &str) -> String {
        if horizon_launcher::update_handoff::installs_on_close() {
            trf(
                "Launcher {version} installs when you close Horizon",
                &[("version", version)],
            )
        } else {
            trf("Launcher {version}", &[("version", version)])
        }
    }

    /// Recovery text shared by both sidebar styles and Settings.
    pub(crate) fn launcher_update_help(&self, error: Option<&str>) -> String {
        if let Some(error) = error {
            return trf("the update failed: {error}", &[("error", error)]);
        }
        if backend::package_managed_launcher() {
            return tr("Update this launcher with your package manager.").to_string();
        }
        let folder = dirs::download_dir()
            .or_else(dirs::home_dir)
            .unwrap_or_else(|| std::path::PathBuf::from(tr("Downloads")));
        trf(
            "Close this launcher, move it to {folder}, and open it there to enable updates.",
            &[("folder", &folder.display().to_string())],
        )
    }

    pub(crate) fn update_launcher(&mut self, release: Release) {
        if !backend::self_update_allowed()
            || matches!(
                self.self_update,
                SelfUpdate::Downloading(..) | SelfUpdate::Ready(_) | SelfUpdate::Stuck(_)
            )
        {
            return;
        }
        if backend::cannot_replace_itself() {
            self.self_update = SelfUpdate::Stuck(None);
            return;
        }
        let version = backend::launcher_version(&release.tag)
            .unwrap_or_default()
            .to_string();
        self.self_update = SelfUpdate::Downloading(version, 0.);
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let progress = |p| {
                let _ = tx.send(Msg::LauncherProgress(p));
            };
            let _ = tx.send(Msg::LauncherUpdated(backend::stage_update(
                &release, progress,
            )));
        });
    }

    /// Update: the window closes, the installer puts the new launcher in place and starts it.
    /// When another launcher already put it there, this one only restarts.
    pub(crate) fn apply_launcher_update(&mut self, cx: &mut App) {
        // A button drawn before preparation started may still deliver its click.
        if self.picker.builds.busy() {
            return;
        }
        self.hand_over_launcher_update(false, cx)
    }

    /// `for_minimum`: the restart for links.json's `min_launcher`, which the launcher it starts
    /// doesn't repeat (`update_handoff::MIN_RESTARTED_ENV`).
    fn hand_over_launcher_update(&mut self, for_minimum: bool, cx: &mut App) {
        match horizon_launcher::update_handoff::start_now(for_minimum) {
            Ok(true) => {
                servers_page::keep_running_through_update();
                shut_down(cx)
            }
            Ok(false) => {
                let tx = self.tx.clone();
                let failed = move |why| {
                    let _ = tx.send(Msg::LauncherRestartFailed(why));
                };
                internet::restart(for_minimum, failed, cx)
            }
            Err(e) => self.launcher_restart_failed(e),
        }
    }

    /// Why the launcher couldn't restart: under Update, and under a sign-in that waits for it.
    pub(crate) fn launcher_restart_failed(&mut self, why: String) {
        if self.sign_in_needs_restart() {
            self.sign_in_restart_failed = Some(why.clone());
        }
        self.self_update = SelfUpdate::Failed(why);
    }

    pub(super) fn min_launcher_activity(&self) -> horizon_launcher::min_launcher::Activity {
        horizon_launcher::min_launcher::Activity {
            game: self.game_running() || self.starting_client.is_some(),
            preparing: self.preparing,
            installing: self.installing.is_some()
                || !self.removing.is_empty()
                || self.picker.builds.busy(),
        }
    }

    /// A launcher older than links.json's `min_launcher` installs its downloaded update and restarts
    /// as soon as it is ready, once per start, unless a game it started runs or a version installs
    /// (`min_launcher`).
    pub(crate) fn follow_min_launcher(&mut self, cx: &mut App) {
        use horizon_launcher::min_launcher::{self, Now};
        let now = Now {
            self_update_allowed: backend::self_update_allowed(),
            package_managed: backend::package_managed_launcher(),
            ready: matches!(self.self_update, SelfUpdate::Ready(_)),
            activity: self.min_launcher_activity(),
            tried: self.min_restart_tried,
        };
        if !min_launcher::installs_now(backend::VERSION, self.links.min_launcher.as_deref(), now) {
            return;
        }
        self.min_restart_tried = true;
        self.hand_over_launcher_update(true, cx);
    }

    /// An update must not interrupt a download or jump ahead of queued installs.
    pub(super) fn update_waits(&self) -> bool {
        self.picker.builds.busy() || self.installing.is_some() || !self.install_queue.is_empty()
    }

    /// Installs the Horizon version the last check found, keeping the player's choice of
    /// version unless they were on the newest one.
    pub(crate) fn install_update(&mut self) {
        let Some(release) = self.updates.horizon.clone() else {
            return;
        };
        if self.update_waits() || self.removing.contains(&release.tag) {
            return;
        }
        self.queue_install(release, InstallSource::Update);
    }

    /// What installed native build `version` was made from (`native_status::Build`), read once.
    pub(crate) fn native_build_of(&self, version: &str) -> Option<native_status::Build> {
        if !native_mods::is_native(version) {
            return None;
        }
        self.native_builds
            .borrow_mut()
            .entry(version.to_owned())
            .or_insert_with(|| native_status::Build::read(version))
            .clone()
    }

    pub(crate) fn fetch_releases(&mut self) {
        self.picker.builds.invalidate();
        self.releases = Load::Loading;
        self.notes.clear();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(Msg::Releases(backend::releases_with_links()));
        });
    }
}

/// Observes window activation changes: runs `on_active` whenever the window becomes active
/// (used to reload the profile list after external edits) and notifies the view on every
/// transition so inactive chrome repaints.
fn observe_window_focus<T: 'static>(
    window: &mut Window,
    cx: &mut Context<T>,
    mut on_active: impl FnMut(&mut T) + 'static,
) -> gpui::Subscription {
    cx.observe_window_activation(window, move |this, window, cx| {
        if window.is_window_active() {
            on_active(this);
        }
        cx.notify();
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    fn open_settings_shortcut_moves_focus_and_respects_overlays(cx: &mut gpui::TestAppContext) {
        const CHILD: &str = "HORIZON_SETTINGS_SHORTCUT_TEST";
        if std::env::var_os(CHILD).is_none() {
            launcher_messages::tests::run_status_test(
                "launcher_setup::tests::open_settings_shortcut_moves_focus_and_respects_overlays",
                CHILD,
                "Player",
            );
            return;
        }
        let (launcher, cx) = cx.add_window_view(Launcher::new);
        let window_handle = cx.window_handle();
        let _ = window_handle.update(cx, |_, window, cx| {
            launcher.update(cx, |this, cx| {
                // Ensure startup overlays are out of the way for in-app tests.
                this.settings.welcomed = true;
                this.collection.consent.version = horizon_telemetry::CONSENT_VERSION;
                this.pending_consent = None;
                this.pending_build_import = None;

                // Open instance dialog: shortcut must not cover it.
                this.page = Page::Play;
                this.open_instance_dialog(None);
                this.open_settings_shortcut(window, cx);
                assert!(this.page == Page::Play);
                this.instances.dialog = None;

                // Create-server dialog on Servers: shortcut must not cover it.
                this.page = Page::Servers;
                this.open_create(cx);
                this.open_settings_shortcut(window, cx);
                assert!(this.page == Page::Servers);
                this.servers.create = None;

                // Confirm-delete on Servers: shortcut must not cover it.
                this.servers.confirm_delete = true;
                this.open_settings_shortcut(window, cx);
                assert!(this.page == Page::Servers);
                this.servers.confirm_delete = false;

                // Native build log panel: shortcut must not cover it.
                this.page = Page::Play;
                this.native_log.open = true;
                this.open_settings_shortcut(window, cx);
                assert!(this.page == Page::Play);
                this.native_log.open = false;

                // Screenshot viewer on Play: shortcut must not cover a valid open shot.
                this.screenshots
                    .list
                    .push(horizon_launcher::screenshots::Shot {
                        path: std::path::PathBuf::from("shot.png"),
                        name: "shot.png".into(),
                        taken: std::time::UNIX_EPOCH,
                        size: 1,
                    });
                this.screenshots.viewing = Some(0);
                this.open_settings_shortcut(window, cx);
                assert!(this.page == Page::Play);
                // An out-of-bounds viewing index renders no viewer and must not block Settings.
                this.screenshots.viewing = Some(1);
                this.open_settings_shortcut(window, cx);
                assert!(this.page == Page::Settings);
                this.screenshots.viewing = None;
                this.screenshots.list.clear();

                // Opening Settings from another page with a focused control moves focus to root
                // and dismisses an open sidebar row menu.
                this.page = Page::Mods;
                this.row_menu.open = Some(("default".into(), false));
                let other_focus = cx.focus_handle();
                window.focus(&other_focus, cx);
                assert!(other_focus.is_focused(window));
                this.open_settings_shortcut(window, cx);
                assert!(this.page == Page::Settings);
                assert!(this.row_menu.open.is_none());
                assert!(this.root_focus.is_focused(window));
                assert!(!other_focus.is_focused(window));

                // Pressing the shortcut while already on Settings preserves current focus.
                window.focus(&this.settings_query_focus, cx);
                assert!(this.settings_query_focus.is_focused(window));
                this.open_settings_shortcut(window, cx);
                assert!(this.page == Page::Settings);
                assert!(this.settings_query_focus.is_focused(window));

                // Pressing the shortcut while already on Settings with the palette open closes it.
                this.palette_toggle(window, cx);
                assert!(this.palette.is_some());
                this.open_settings_shortcut(window, cx);
                assert!(this.page == Page::Settings);
                assert!(this.palette.is_none());
                assert!(this.root_focus.is_focused(window));
            });
        });
    }

    #[gpui::test]
    fn refresh_failure_never_replaces_a_retry(cx: &mut gpui::TestAppContext) {
        const CHILD: &str = "HORIZON_RETRY_RELEASES";
        if std::env::var_os(CHILD).is_none() {
            launcher_messages::tests::run_status_test(
                "launcher_setup::tests::refresh_failure_never_replaces_a_retry",
                CHILD,
                "Player",
            );
            return;
        }
        let (launcher, cx) = cx.add_window_view(Launcher::new);
        let window = cx.window_handle();
        launcher.update(cx, |this, cx| {
            let links = backend::Links::parse(
                r#"{"website":"https://example.org","min_launcher":"0.3.0"}"#,
            );
            for retry_first in [true, false] {
                for success in [true, false] {
                    this.releases = Load::Loading;
                    let retry = Msg::Releases(if success {
                        Ok((vec![], links.clone()))
                    } else {
                        Err("retry".into())
                    });
                    let refresh = ReleaseCheck::Refresh.message(Err("refresh".into()));
                    let update = Msg::Updates(Err("refresh".into()));
                    let mut answers = [Some(retry), refresh, Some(update)];
                    if !retry_first {
                        answers.reverse();
                    }
                    for answer in answers.into_iter().flatten() {
                        this.tx.send(answer).unwrap();
                        this.drain(window, cx);
                    }
                    if success {
                        assert!(matches!(this.releases, Load::Ready(_)));
                    } else {
                        assert!(matches!(&this.releases, Load::Failed(e) if e == "retry"));
                    }
                    assert_eq!(this.update_error.as_deref(), Some("refresh"));
                    assert_eq!(this.links, links);
                }
            }
        });
    }

    #[gpui::test]
    async fn window_regaining_focus_reloads_and_notifies(cx: &mut gpui::TestAppContext) {
        struct FocusProbe {
            reloads: usize,
            _activation: gpui::Subscription,
        }

        impl Render for FocusProbe {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
            }
        }

        let (view, window) = cx.add_window_view(|window, cx| FocusProbe {
            reloads: 0,
            _activation: observe_window_focus(window, cx, |probe: &mut FocusProbe| {
                probe.reloads += 1;
            }),
        });
        let notifications = std::rc::Rc::new(std::cell::Cell::new(0usize));
        let notifications_seen = notifications.clone();
        let _observe = window.update(|_, cx| {
            cx.observe(&view, move |_, _| {
                notifications_seen.set(notifications_seen.get() + 1);
            })
        });

        window.update(|window, _| window.activate_window());
        window.run_until_parked();
        let reloads_before = view.read_with(window, |probe, _| probe.reloads);
        let notifications_before = notifications.get();

        // Losing focus repaints the window without reloading profiles.
        window.deactivate_window();
        assert_eq!(
            view.read_with(window, |probe, _| probe.reloads),
            reloads_before,
            "deactivating the window should not reload profiles"
        );
        assert!(
            notifications.get() > notifications_before,
            "deactivating the window should still notify to repaint"
        );

        let notifications_after_blur = notifications.get();

        // Regaining focus reloads profiles and notifies to repaint.
        window.update(|window, _| window.activate_window());
        window.run_until_parked();
        assert_eq!(
            view.read_with(window, |probe, _| probe.reloads),
            reloads_before + 1,
            "reactivating the window should reload profiles"
        );
        assert!(
            notifications.get() > notifications_after_blur,
            "reactivating the window should notify to repaint"
        );
    }

    #[test]
    fn a_blank_website_offers_no_download_page() {
        assert!(!download_page_offered("", false), "no website, no page");
        assert!(
            !download_page_offered("   ", false),
            "whitespace hides the link too"
        );
        assert!(download_page_offered("https://example.com", false));
        assert!(download_page_offered("  https://example.com  ", false));
        assert!(
            !download_page_offered("https://example.com", true),
            "package-managed copies update through their package manager"
        );
    }
}
