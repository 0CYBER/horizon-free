//! The blocky look's Settings page, the native build consent and the settings rows.
use super::*;

impl Launcher {
    pub(crate) fn settings_page(&mut self, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let toggle = switch("auto-install", self.settings.auto_install(), &t).on_click(
            cx.listener(|this, _: &ClickEvent, _, cx| {
                this.settings.install_new_versions = Some(!this.settings.auto_install());
                this.save_settings();
                if this.settings.auto_install() {
                    this.install_update();
                }
                cx.notify();
            }),
        );
        let prune = switch("auto-prune", self.settings.auto_prune(), &t).on_click(cx.listener(
            |this, _: &ClickEvent, _, cx| {
                this.settings.prune_old_versions = Some(!this.settings.auto_prune());
                this.save_settings();
                cx.notify();
            },
        ));
        let show_outdated = switch(
            "show-outdated-versions",
            self.settings.show_outdated_versions,
            &t,
        )
        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
            this.settings.show_outdated_versions = !this.settings.show_outdated_versions;
            this.save_settings();
            cx.notify();
        }));
        // Linux: the launcher's entry in the applications menu (`horizon_launcher::desktop`).
        let menu_entry = switch("desktop-entry", self.settings.desktop_entry(), &t).on_click(
            cx.listener(|this, _: &ClickEvent, _, cx| {
                let on = !this.settings.desktop_entry();
                this.settings.desktop_entry = Some(on);
                this.save_settings();
                let _ = if on {
                    horizon_launcher::desktop::install(backend::exe_path()).map(|_| ())
                } else {
                    horizon_launcher::desktop::remove()
                };
                cx.notify();
            }),
        );
        // macOS: the launcher's command line tool on the PATH (`horizon_launcher::cli_path`).
        let cli_path = switch("cli-path", self.settings.cli_path(), &t).on_click(cx.listener(
            |this, _: &ClickEvent, _, cx| {
                let on = !this.settings.cli_path();
                this.settings.cli_path = Some(on);
                this.save_settings();
                let done = if on {
                    horizon_launcher::cli_path::install(backend::exe_path()).map(|_| ())
                } else {
                    horizon_launcher::cli_path::remove().map(|_| ())
                };
                if let Err(error) = done {
                    // The switch shows what happened, not what was asked: the old
                    // preference comes back and the error says why, so a click retries.
                    this.settings.cli_path = Some(!on);
                    this.save_settings();
                    crate::glass_toast::say(trf(
                        "Could not change the command line tool: {error}",
                        &[("error", &error)],
                    ));
                }
                cx.notify();
            },
        ));
        let horizon = horizon_row_status(
            self.updates.horizon.as_ref().map(update_name),
            self.update_error.as_deref(),
            self.checked.is_some(),
            self.checking_updates,
        );
        let horizon_action = self
            .updates
            .horizon
            .as_ref()
            .filter(|_| self.installing.is_none())
            .map(|_| {
                button("settings-install", "Install", Kind::Secondary, &t)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.install_update();
                        cx.notify();
                    }))
                    .into_any_element()
            });
        let launcher = match &self.self_update {
            SelfUpdate::Downloading(v, p) => {
                let done = format!("{:.0}", p * 100.);
                let said = trf(
                    "downloading {version}, {percent}%",
                    &[("version", v), ("percent", &done)],
                );
                format!("{}  ·  {said}", backend::VERSION)
            }
            SelfUpdate::Ready(v) => format!(
                "{}  ·  {}",
                backend::VERSION,
                if horizon_launcher::update_handoff::installs_on_close() {
                    trf(
                        "{version} installs when you close Horizon",
                        &[("version", v)],
                    )
                } else {
                    trf("{version} available", &[("version", v)])
                }
            ),
            SelfUpdate::Stuck(Some(e)) => format!(
                "{}  ·  {}",
                backend::VERSION,
                trf("the update failed: {error}", &[("error", e)])
            ),
            SelfUpdate::Stuck(None) => format!(
                "{}  ·  {}",
                backend::VERSION,
                self.launcher_update_help(None)
            ),
            SelfUpdate::Failed(e) => format!(
                "{}  ·  {}",
                backend::VERSION,
                trf("the update failed: {error}", &[("error", e)])
            ),
            SelfUpdate::Idle => launcher_idle_status(
                self.updates
                    .launcher
                    .as_ref()
                    .map(|r| backend::launcher_version(&r.tag).unwrap_or_default()),
                self.checked.is_some(),
                self.checking_updates,
                self.update_error.is_some(),
            ),
        };
        let launcher_action = match &self.self_update {
            SelfUpdate::Ready(_) => Some(
                button("update-settings", "Update now", Kind::Secondary, &t)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.apply_launcher_update(cx);
                        cx.notify();
                    }))
                    .into_any_element(),
            ),
            SelfUpdate::Stuck(_) if self.launcher_download_available() => {
                let url = backend::download_page(&self.links.website);
                Some(
                    button("download-settings", "Download again", Kind::Secondary, &t)
                        .on_click(move |_, _, cx| cx.open_url(&url))
                        .into_any_element(),
                )
            }
            SelfUpdate::Downloading(..) | SelfUpdate::Stuck(_) => None,
            // A newer launcher is known: the button gets it, rather than checking again.
            SelfUpdate::Idle if self.updates.launcher.is_some() => {
                let release = self.updates.launcher.clone();
                let version = release
                    .as_ref()
                    .and_then(|r| backend::launcher_version(&r.tag))
                    .unwrap_or_default();
                let label = trf("Update to {version}", &[("version", version)]);
                let get = button("update-launcher", label, Kind::Secondary, &t);
                Some(if backend::self_update_allowed() {
                    get.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        if let Some(release) = release.clone() {
                            this.update_launcher(release);
                        }
                        cx.notify();
                    }))
                    .into_any_element()
                } else {
                    // This copy doesn't replace itself (a development build, or updates
                    // switched off): the download page has the new one.
                    let url = backend::download_page(&self.links.website);
                    get.on_click(move |_, _, cx| cx.open_url(&url))
                        .into_any_element()
                })
            }
            _ => Some(
                // The glass look's Updates tile has the mockup's filled button.
                button(
                    "check",
                    if self.checking_updates {
                        "Checking…"
                    } else {
                        "Check now"
                    },
                    if t.glass {
                        Kind::Secondary
                    } else {
                        Kind::Ghost
                    },
                    &t,
                )
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.check_updates(true);
                    cx.notify();
                }))
                .into_any_element(),
            ),
        };
        let mono = |s: String| div().font_family(theme::MONO).child(s).into_any_element();
        let plain = |s: &str| div().child(tr(s).to_string()).into_any_element();
        if t.glass {
            return self.glass_settings(
                glass_settings::Built {
                    install: toggle,
                    prune,
                    show_outdated,
                    menu_entry,
                    cli_path,
                    horizon,
                    horizon_action,
                    launcher,
                    launcher_action,
                },
                cx,
            );
        }
        let (accounts, n) = self.account_rows(cx);
        let (offline, n) = self.offline_rows(n, cx);
        let group = |label: &'static str, icon: &'static str| {
            section_title(label, icon, &t).mt(px(20.)).mb(px(12.))
        };
        div()
            .flex()
            .flex_col()
            .gap(px(32.))
            .child(page_header(
                "Settings",
                "Accounts, updates, and the launcher itself.",
                &t,
            ))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .child(group("Account", "user").mt_0())
                    .child(accounts)
                    .child(offline)
                    .child(
                        group("Updates", "reload").relative().child(
                            gpui::canvas(
                                {
                                    let slot = self.blocks_updates_top.clone();
                                    move |bounds, _, _| slot.set(Some(bounds.top()))
                                },
                                |_, _, _, _| {},
                            )
                            .absolute()
                            .size_0(),
                        ),
                    )
                    .child(index_row(n + 1, "Horizon", Some(plain(&horizon)), horizon_action, &t))
                    .child(index_row(
                        n + 1,
                        tr("Launcher"),
                        Some(
                            crate::glass_ui::tabular(div())
                                .child(launcher)
                                .into_any_element(),
                        ),
                        launcher_action,
                        &t,
                    ))
                    .child(index_row(
                        n + 1,
                        tr("Install new versions automatically"),
                        Some(plain(
                            "Your selected version only changes if you were playing the newest one.",
                        )),
                        Some(toggle.into_any_element()),
                        &t,
                    ))
                    .child(index_row(
                        n + 2,
                        tr("Delete old versions automatically"),
                        Some(
                            div()
                                .child(trf(
                                    "Keeps the {count} newest, the one in use and the ones your instances use. Deleted versions install again from the Versions page.",
                                    &[("count", &self.settings.keep_newest().to_string())],
                                ))
                                .into_any_element(),
                        ),
                        Some(prune.into_any_element()),
                        &t,
                    ))
                    .child(index_row(
                        n + 3,
                        tr("Show outdated Minecraft versions"),
                        Some(
                            div()
                                .child(tr(
                                    "Show older Minecraft versions in Versions and Instance Settings. Older versions are unsupported and do not receive security or bug fixes.",
                                ))
                                .into_any_element(),
                        ),
                        Some(show_outdated.into_any_element()),
                        &t,
                    ))
                    .child(group("Launcher", "monitor"))
                    .child(self.launcher_theme_row(cx))
                    .child(self.accent_row(cx))
                    .child(self.home_background_row(cx))
                    .child(self.language_row(cx))
                    .child(self.while_playing_row(n + 3, cx))
                    .child(group("Network", "globe"))
                    .child(self.proxy_row(n + 4, cx))
                    .child(self.cert_row(n + 5, cx))
                    .child(group("Game", "gamepad"))
                    .child(self.game_architecture_row(n + 5, cx))
                    .child(self.game_args_row(n + 6, cx))
                    .child(group("AI", "terminal"))
                    .child(self.no_ai_row(n + 6, cx))
                    .child(group("About", "info-box"))
                    .child(self.location_row(n + 9, cx))
                    .child(index_row(
                        n + 10,
                        tr("Logs"),
                        Some(mono(format!(
                            "{}  ·  {}",
                            short(&backend::logs_dir()),
                            tr("crash reports beside it")
                        ))),
                        Some(
                            button("open-logs", "Open", Kind::Secondary, &t)
                                .on_click(|_, _, cx| {
                                    let dir = backend::logs_dir();
                                    let _ = std::fs::create_dir_all(&dir);
                                    crate::glass_toast::open(cx, &dir);
                                })
                                .into_any_element(),
                        ),
                        &t,
                    ))
                    .when(cfg!(target_os = "linux"), |d| {
                        d.child(index_row(
                            n + 11,
                            tr("Applications menu"),
                            Some(plain(if self.settings.desktop_entry() {
                                "Horizon and its icon are in your desktop's menu."
                            } else {
                                "Not in your desktop's menu."
                            })),
                            Some(menu_entry.into_any_element()),
                            &t,
                        ))
                    })
                    .when(cfg!(target_os = "macos"), |d| {
                        d.child(index_row(
                            n + 11,
                            tr("Command line"),
                            Some(plain(if self.settings.cli_path() {
                                "Horizon sets up the command line tool automatically."
                            } else {
                                "Horizon does not set up the command line tool."
                            })),
                            Some(cli_path.into_any_element()),
                            &t,
                        ))
                    }),
            )
            .child(self.collection_section(cx))
            .children(self.agents_section(cx))
    }

    pub(crate) fn native_mod_named(
        &self,
        mod_id: &str,
        manifest_name: Option<&str>,
    ) -> native_consent::NamedMod {
        if let Some(row) = self
            .instance_mods
            .list
            .iter()
            .find(|r| r.native_id() == Some(mod_id))
        {
            // Only a row the browser tracks (`entry`) may show the registry title as-is: a
            // hand-dropped `.hmod` reusing a registry id has no entry, so its manifest name
            // stays untracked (`Name (id)`) and cannot pass as the registry mod.
            if let Some(entry) = &row.entry {
                if !entry.title.trim().is_empty() {
                    return native_consent::NamedMod::new(mod_id, &entry.title);
                }
            }
            let name = row
                .native
                .as_ref()
                .map(|n| n.display_name())
                .unwrap_or(row.name.as_str());
            return native_consent::NamedMod::untracked(mod_id, name);
        }
        if let Some(name) = manifest_name.map(str::trim).filter(|n| !n.is_empty()) {
            return native_consent::NamedMod::untracked(mod_id, name);
        }
        native_consent::NamedMod::untracked(mod_id, mod_id)
    }

    pub(crate) fn request_native_build_consent(&mut self) {
        let Some(instance) = self.selected_instance() else {
            return;
        };
        let (id, home) = (instance.id.clone(), instance.home.clone());
        if self.refuse_unreadable(&id, &home) {
            return;
        }
        // Name the mods never consented to as they now stand; a build refused for having
        // no permission at all has every enabled mod in that set. None left (a stale call)
        // names them all, as before.
        let unconsented = native_status::unconsented_enabled(&self.settings, &home);
        let mods = native_status::enabled_names(&home)
            .into_iter()
            .filter(|(id, _)| unconsented.is_empty() || unconsented.contains(id))
            .map(|(id, manifest_name)| self.native_mod_named(&id, Some(&manifest_name)))
            .collect();
        self.pending_consent = Some(PendingConsent::build_for(
            mods,
            home.clone(),
            home,
            (id, None, native_mods::BackUp::Ask),
        ));
    }

    /// Cancel and Escape share the transition; neither can execute a pending action.
    pub(crate) fn cancel_native_consent(&mut self) {
        self.play_after_build = None;
        // Release any staged update, leaving the installed selection unchanged.
        let _along = self.native_along.take();
        if let Err(error) = native_consent::resolve(
            &mut self.pending_consent,
            false,
            true,
            &mut self.settings,
            &self.mods.home(),
        ) {
            self.mods.message = Some(Err(error));
        }
        self.consent_error = None;
        self.instance_mods_changed();
    }

    pub(crate) fn native_consent(&self, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        // The mods asked about, when known (a build with none enabled names none).
        let name = self
            .pending_consent
            .as_ref()
            .map(|pending| match pending {
                // The Installed variant carries only (source, id), so its title cannot come
                // from `InstallRequest::display_name` (every other variant carries its
                // Project); it is looked up in the registry entries this sheet can see.
                PendingConsent::Install(crate::mods_page::InstallRequest::Installed(
                    source,
                    id,
                )) => self
                    .mods
                    .installed
                    .iter()
                    .find(|e| e.source == *source && e.project == *id && !e.title.trim().is_empty())
                    .map(|e| e.title.trim().to_owned())
                    .unwrap_or_else(|| pending.name()),
                _ => pending.name(),
            })
            .filter(|name| !name.is_empty());
        let build = matches!(self.pending_consent, Some(PendingConsent::Build(..)));
        // The ordinary buttons participate in Tab and controller navigation.
        // A mouse-only scroll region would hide part of the approved group.
        let pages = match &self.pending_consent {
            Some(PendingConsent::Build(group)) if group.pages() > 1 => {
                let page = group.page;
                let total = group.pages();
                let step = |id: &'static str, label: &'static str, next: Option<usize>| {
                    let button = button(id, label, Kind::Secondary, &t);
                    let Some(index) = next else {
                        return disabled(button);
                    };
                    button.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        if let Some(PendingConsent::Build(group)) = &mut this.pending_consent {
                            if index < group.pages() {
                                group.page = index;
                                cx.notify();
                            }
                        }
                    }))
                };
                Some(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(step("native-previous", "Previous", page.checked_sub(1)))
                        .child(format!("{} / {total}", page + 1))
                        .child(step(
                            "native-next",
                            "Next",
                            (page + 1 < total).then_some(page + 1),
                        )),
                )
            }
            _ => None,
        };
        let bytes = horizon_launcher::rust_toolchain::host().map(|host| host.download_bytes());
        let size = bytes
            .map(storage::format_bytes)
            .unwrap_or_else(|| tr("Unavailable on this platform").into());
        div().absolute().inset_0().occlude().flex().items_center().justify_center().bg(crate::glass_ui::scrim())
            .child(plate(&t).w(px(520.)).p(px(28.)).bg(t.surface).rounded(px(16.)).shadow_lg().flex().flex_col().gap(px(18.))
                .child(div().size(px(48.)).rounded(px(12.)).bg(t.warn.opacity(0.12)).flex().items_center().justify_center().child(crate::glass_ui::icon("information-circle", 26., t.warn)))
                .child(div().text_size(px(24.)).font_weight(FontWeight::BOLD).child(tr("Allow native mods?")))
                .children(name.map(|name| div().w_full().font_weight(FontWeight::BOLD).child(name)))
                .children(pages)
                .child(tr("These mods are programs that run inside your game. Like any program you install, they can read and change your files. Allow them only if you trust who made them."))
                .children(build.then(|| tr("Registry dependencies are native code. Their build scripts and proc macros run during compilation, before the game starts.")))
                .children(horizon_launcher::rust_toolchain::installed().is_none().then(|| trf("Horizon will first download a compiler ({size}) to build them.", &[("size", &size)])))
                .children(bytes.is_some().then(|| {
                    div().flex().flex_col().gap(px(4.))
                        .child(crate::location_page::data_path(tr("Build data"), &backend::build_dir()))
                        .children(crate::location_page::move_hint())
                }))
                .child(tr("You can take this permission back in Settings > Storage."))
                .children(self.consent_error.clone().map(|error| div().text_color(t.danger).child(error)))
                .children(bytes.is_none().then(|| div().text_color(t.danger).child(tr("Native mods can't be built on this computer, so they can't be allowed here."))))
                .child(div().flex().justify_end().gap(px(12.))
                    .child(button("native-cancel", "Cancel", Kind::Secondary, &t).w(px(120.)).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.cancel_native_consent();
                        cx.notify();
                    })))
                    .child({
                        let allow = button("native-allow", if build { tr("Allow and build") } else { tr("Allow") }, Kind::Primary, &t).w(px(160.));
                        if bytes.is_none() {
                            disabled(allow)
                        } else {
                            allow.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        let target = match &this.pending_consent {
                            Some(PendingConsent::Build(build)) => Some(build.request.0.clone()),
                            _ => None,
                        };
                        match native_consent::resolve(&mut this.pending_consent, true, true, &mut this.settings, &this.mods.home()) {
                            Err(error) if this.pending_consent.is_none() => {
                                this.cancel_native_consent();
                                if let Some(id) = target {
                                    this.refuse_native_build(id, error);
                                }
                            }
                            Err(error) => this.consent_error = Some(error),
                            Ok(Some(action)) => { this.consent_error = None; this.storage_revoke_error = None; match action {
                                PendingConsent::Build(build) => this.build_native_allowed(*build),
                                PendingConsent::Toggle(entry) => this.mods_switch(&entry),
                                PendingConsent::Install(request) => this.mods_install(request),
                                PendingConsent::Github(found, only) => this.github_install(found, only),
                                PendingConsent::Local(m) => {
                                    this.mods.message = horizon_launcher::browser::java::set_enabled(&this.mods.home(), &m.id, true).err().map(Err);
                                    this.instance_mods_changed();
                                }
                            } }
                            Ok(None) => {},
                        }
                        cx.notify();
                    }))
                        }
                    })
                ))
    }

    /// Settings > Game: the folder the game keeps its saves and options.txt in (`game_home`).
    /// Horizon-free: upstream left the choice out of Settings; the default folder stands if none
    /// is chosen, and the setting changes which folder the Horizon instance plays in.
    pub(crate) fn game_folder_row(&self, n: usize, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let dir = backend::game_home();
        let chosen = self.settings.game_dir.is_some();
        let mut buttons = div()
            .flex()
            .gap(px(8.))
            .child(
                button("game-folder-open", "Open", Kind::Secondary, &t).on_click(|_, _, cx| {
                    let dir = backend::game_home();
                    let _ = std::fs::create_dir_all(&dir);
                    crate::glass_toast::open(cx, &dir);
                }),
            )
            .child(
                button("game-folder-change", "Change", Kind::Secondary, &t).on_click(
                    cx.listener(|this, _: &ClickEvent, _, cx| this.choose_game_folder(cx)),
                ),
            );
        if chosen {
            buttons = buttons.child(
                button("game-folder-reset", "Use the default", Kind::Secondary, &t).on_click(
                    cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.settings.game_dir = None;
                        this.save_settings();
                        this.reload_instances();
                        cx.notify();
                    }),
                ),
            );
        }
        let detail = div()
            .child(tr(
                "Saves, options.txt and packs. Point it at the folder you already play in, or at an \
                 empty one: nothing is moved for you.",
            ))
            .child(
                div()
                    .font_family(theme::MONO)
                    .text_size(px(12.))
                    .child(short(&dir)),
            )
            .into_any_element();
        if glass_ui::flat() {
            return glass_ui::setting_row_stacked(
                tr("Game folder"),
                Some(detail),
                buttons.into_any_element(),
            );
        }
        index_row(
            n,
            tr("Game folder"),
            Some(detail),
            Some(buttons.into_any_element()),
            &t,
        )
    }

    /// Settings > Game: the Minecraft: Java Edition install the launcher prepares a version's game
    /// files from (`Settings::minecraft_dir`). Play's folder menu picks the same one.
    pub(crate) fn minecraft_folder_row(&self, n: usize, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let chosen = self.settings.minecraft_dir.clone();
        let mut buttons = div().flex().gap(px(8.));
        if chosen.is_some() {
            buttons = buttons.child(
                button("minecraft-folder-open", "Open", Kind::Secondary, &t).on_click(
                    |_, _, cx| {
                        let dir = backend::minecraft_dir(None).unwrap_or_default();
                        let _ = std::fs::create_dir_all(&dir);
                        crate::glass_toast::open(cx, &dir);
                    },
                ),
            );
        }
        buttons = buttons.child(
            button("minecraft-folder-change", "Change", Kind::Secondary, &t)
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.choose_folder(cx))),
        );
        let detail = div()
            .child(tr(
                "Where Minecraft: Java Edition is installed. The launcher reads the game's sounds, \
                 assets and libraries from it, and finds the official launcher's folder by itself.",
            ))
            .child(
                div()
                    .font_family(theme::MONO)
                    .text_size(px(12.))
                    .child(
                        chosen.map_or_else(|| tr("Found automatically").to_string(), |dir| short(&dir)),
                    ),
            )
            .into_any_element();
        if glass_ui::flat() {
            return glass_ui::setting_row_stacked(
                tr("Minecraft folder"),
                Some(detail),
                buttons.into_any_element(),
            );
        }
        index_row(
            n,
            tr("Minecraft folder"),
            Some(detail),
            Some(buttons.into_any_element()),
            &t,
        )
    }

    /// Horizon-free: Settings > Game's own game folder (`Settings::game_dir`): the Horizon
    /// instance plays in it, so its saves, `options.txt` and packs come from there.
    pub(crate) fn choose_game_folder(&mut self, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(tr("Choose").into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(mut paths))) = paths.await {
                if let Some(path) = paths.pop() {
                    let _ = this.update(cx, |this, cx| {
                        this.settings.game_dir = Some(path);
                        this.save_settings();
                        // The Horizon instance's folder is the game folder, which just changed.
                        this.reload_instances();
                        cx.notify();
                    });
                }
            }
        })
        .detach();
    }

    /// Settings' Game arguments row: the extra arguments the game starts with, kept in
    /// `settings.json` and appended to the launcher's own (quotes group a word with spaces).
    pub(crate) fn game_architecture_row(&self, n: usize, cx: &mut Context<Self>) -> Div {
        if !backend::can_choose_game_architecture() {
            return div();
        }
        let t = self.theme;
        let picker = segments(
            "game-architecture",
            &[
                (backend::GameArchitecture::Auto, "Automatic"),
                (backend::GameArchitecture::X64, "x64"),
                (backend::GameArchitecture::Arm64, "ARM64"),
            ],
            self.settings.game_architecture,
            &t,
            {
                let this = cx.entity().downgrade();
                move |choice, _, cx| {
                    let _ = this.update(cx, |this, cx| {
                        if this.settings.game_architecture == choice {
                            return;
                        }
                        this.settings.game_architecture = choice;
                        this.save_settings();
                        // The release and update lists contain the selected game's assets.
                        this.releases = Load::Loading;
                        this.updates = backend::Updates::default();
                        this.fetch_startup_releases();
                        cx.notify();
                    });
                }
            },
        );
        index_row(
            n,
            tr("Game architecture"),
            Some(
                div()
                    .child(tr(
                        "Automatic follows this launcher's architecture. On Windows ARM, choose x64 or ARM64. Releases without ARM64 use the signed x64 build.",
                    ))
                    .into_any_element(),
            ),
            Some(picker.into_any_element()),
            &t,
        )
    }

    pub(crate) fn game_args_row(&self, n: usize, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let focused = self.args_focused;
        let field = div()
            .id("game-args")
            .track_focus(&self.args_focus)
            .child(crate::pad_nav::field(&self.args_focus))
            .flex()
            .items_center()
            .w(px(300.))
            .h(px(30.))
            .px(px(12.))
            .cut_straight()
            .bg(if focused {
                t.accent.opacity(0.12)
            } else {
                t.well
            })
            .font_family(theme::MONO)
            .text_size(px(12.))
            .cursor_text()
            .child(line_edit::content(
                &self.args_input,
                &t,
                focused,
                false,
                false,
                tr("For example --server-thread"),
            ))
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                window.focus(&this.args_focus, cx);
                cx.notify();
            }))
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                match line_edit::handle(&mut this.args_input, ev, cx) {
                    line_edit::Key::Pass => return,
                    line_edit::Key::Escape => window.blur(cx),
                    line_edit::Key::Edited => {
                        this.settings.game_args = this.args_input.text().to_string();
                        this.save_settings();
                    }
                    _ => {}
                }
                cx.stop_propagation();
                cx.notify();
            }));
        let field = line_edit::mouse(field, cx, |this| &mut this.args_input);
        if glass_ui::flat() {
            return glass_ui::setting_row_stacked(
                tr("Game arguments"),
                Some(
                    div()
                        .child(tr("Extra arguments for the game, passed through as-is (quotes group a word with spaces). Applies the next time the game starts."))
                        .into_any_element(),
                ),
                glass_ui::wide_field(field, focused).into_any_element(),
            );
        }
        index_row(
            n,
            tr("Game arguments"),
            Some(
                div()
                    .child(tr("Extra arguments for the game, passed through as-is (quotes group a word with spaces). Applies the next time the game starts."))
                    .into_any_element(),
            ),
            Some(field.into_any_element()),
            &t,
        )
    }

    /// Settings' Proxy row: the proxy every download and sign-in goes through, kept in
    /// `settings.json` and read back by `proxy.rs` on each request.
    pub(crate) fn proxy_row(&self, n: usize, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let focused = self.proxy_focused;
        let glass = glass_ui::flat();
        let placeholder = tr("For example http://127.0.0.1:7890");
        let field = div()
            .id("proxy")
            .track_focus(&self.proxy_focus)
            .child(crate::pad_nav::field(&self.proxy_focus))
            .flex()
            .items_center()
            .w(px(300.))
            .h(px(30.))
            .px(px(12.))
            .cut_straight()
            .bg(if focused {
                t.accent.opacity(0.12)
            } else {
                t.well
            })
            .font_family(theme::MONO)
            .text_size(px(12.))
            .cursor_text()
            .child(if glass {
                line_edit::content_in_width(&self.proxy_input, &t, focused, placeholder)
            } else {
                line_edit::content_with(
                    &self.proxy_input,
                    &t,
                    focused,
                    false,
                    false,
                    placeholder.into(),
                )
            })
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                window.focus(&this.proxy_focus, cx);
                cx.notify();
            }))
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                match line_edit::handle(&mut this.proxy_input, ev, cx) {
                    line_edit::Key::Pass => return,
                    line_edit::Key::Escape => window.blur(cx),
                    line_edit::Key::Edited => this.save_proxy(),
                    _ => {}
                }
                cx.stop_propagation();
                cx.notify();
            }));
        let field = line_edit::mouse(field, cx, |this| &mut this.proxy_input);
        // A half-typed address is no reason to complain; one left behind is.
        let detail = match (
            focused,
            horizon_launcher::proxy::refuse(self.proxy_input.text()),
        ) {
            (false, Some(why)) => div().text_color(t.danger).child(why).into_any_element(),
            _ => div()
                .child(tr(
                    "Downloads, sign-ins and updates go through this proxy (http://host:port, \
                     socks5://host:port). Empty means none: HTTPS_PROXY is used instead when the \
                     launcher was started with one.",
                ))
                .into_any_element(),
        };
        if glass {
            return glass_ui::setting_row_stacked(
                tr("Proxy"),
                Some(detail),
                glass_ui::wide_field(field, focused).into_any_element(),
            );
        }
        index_row(
            n,
            tr("Proxy"),
            Some(detail),
            Some(field.into_any_element()),
            &t,
        )
    }

    /// Settings' Custom Certificate row: the path to a self-signed cert.
    pub(crate) fn cert_row(&self, n: usize, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let focused = self.cert_focused;
        let glass = glass_ui::flat();
        let placeholder = tr("Path to certificate (PEM/DER)");
        let field = div()
            .id("cert-path")
            .track_focus(&self.cert_focus)
            .flex()
            .items_center()
            .w(px(300.))
            .h(px(30.))
            .px(px(12.))
            .cut_straight()
            .bg(if focused {
                t.accent.opacity(0.12)
            } else {
                t.well
            })
            .font_family(theme::MONO)
            .text_size(px(12.))
            .cursor_text()
            .child(if glass {
                line_edit::content_in_width(&self.cert_input, &t, focused, placeholder)
            } else {
                line_edit::content_with(
                    &self.cert_input,
                    &t,
                    focused,
                    false,
                    false,
                    placeholder.into(),
                )
            })
            .child(crate::pad_nav::field(&self.cert_focus))
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                window.focus(&this.cert_focus, cx);
                cx.notify();
            }))
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                match line_edit::handle(&mut this.cert_input, ev, cx) {
                    line_edit::Key::Pass => return,
                    line_edit::Key::Escape => window.blur(cx),
                    line_edit::Key::Edited => this.save_cert(),
                    _ => {}
                }
                cx.stop_propagation();
                cx.notify();
            }));
        let field = line_edit::mouse(field, cx, |this| &mut this.cert_input);
        let detail = match (&self.cert_error, focused) {
            (Some(err), false) => div()
                .text_color(t.danger)
                .child(err.clone())
                .into_any_element(),
            _ => div()
                .child(tr(
                    "Path to a custom certificate file to trust (e.g. for a local proxy). \
     WARNING: This certificate will be trusted for ALL launcher HTTPS requests, including Microsoft sign-in. \
     Empty means none: SSL_CERT_FILE is used instead when the launcher was started with one.",
                ))
                .into_any_element(),
        };

        if glass {
            return glass_ui::setting_row_stacked(
                tr("Custom Certificate"),
                Some(detail),
                glass_ui::wide_field(field, focused).into_any_element(),
            );
        }
        index_row(
            n,
            tr("Custom Certificate"),
            Some(detail),
            Some(field.into_any_element()),
            &t,
        )
    }

    /// Keeps the Proxy field in `settings.json`, and tells the parts that build their own agents
    /// (`horizon-port-pack`) which proxy to use.
    pub(crate) fn save_proxy(&mut self) {
        let value = self.proxy_input.text().trim().to_owned();
        self.settings.proxy = (!value.is_empty()).then_some(value);
        self.save_settings();
        horizon_launcher::proxy::announce(
            self.settings.proxy.clone(),
            self.settings.custom_cert_path.clone(),
        );
    }

    /// Keeps the Certificate field in `settings.json` and validates the path.
    pub(crate) fn save_cert(&mut self) {
        let value = self.cert_input.text().trim().to_owned();
        self.cert_error = None;

        if !value.is_empty() {
            if let Err(err) = horizon_launcher::proxy::validate_cert_file(&value) {
                self.cert_error = Some(tr(&err).to_string());
                return;
            }
        }

        self.settings.custom_cert_path = (!value.is_empty()).then_some(value);
        self.save_settings();
        horizon_launcher::proxy::announce(
            self.settings.proxy.clone(),
            self.settings.custom_cert_path.clone(),
        );
    }

    /// Settings' Microsoft accounts: who is signed in and plays, the sign-in with its code. The
    /// rows are numbered from 01; returns them and how many there are.
    pub(crate) fn account_rows(&mut self, cx: &mut Context<Self>) -> (Div, usize) {
        let t = self.theme;
        let (mut rows, mut n) = self.microsoft_rows(cx);
        n += 1;
        let (title, detail, action) = self.sign_in_parts(cx);
        rows = rows.child(index_row(
            n,
            title,
            Some(detail.into_any_element()),
            action,
            &t,
        ));
        (rows, n)
    }

    /// The Microsoft accounts signed in here: each one's head, name and state, Play as,
    /// Refresh and Sign out.
    pub(crate) fn microsoft_rows(&mut self, cx: &mut Context<Self>) -> (Div, usize) {
        let t = self.theme;
        let mut rows = div().flex().flex_col();
        let mut n = 0;
        let selected = self.accounts.selected.clone();
        for (i, a) in self.accounts.accounts.clone().into_iter().enumerate() {
            let plays = selected.as_ref() == Some(&a.uuid);
            let uuid = a.uuid.clone();
            let mut actions = div().flex().gap(px(4.));
            // No "Play offline" button: clearing the selection means the first
            // account (see `launch_for_game`), so it played online as that
            // account — and the launcher does not offer offline play on its own
            // (docs/microsoft-account.md). The playing row needs no action here.
            if !plays {
                let uuid = uuid.clone();
                actions = actions.child(
                    button(format!("select-{i}"), "Play as", Kind::Secondary, &t).on_click(
                        cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.play_as(account::Player::Microsoft(uuid.clone()));
                            cx.notify();
                        }),
                    ),
                );
            }
            let sign_in_progress = self
                .sign_in_target
                .as_ref()
                .filter(|a| a.uuid == uuid)
                .and_then(|_| match self.sign_in_state.as_ref() {
                    Some(SignInState::Starting) => Some("Asking Microsoft…"),
                    Some(SignInState::Code(_)) => Some("Waiting for browser sign-in…"),
                    Some(SignInState::Working(phase)) => Some(phase.label()),
                    _ => None,
                });
            let progress = sign_in_progress
                .or_else(|| self.auth_progress.get(&uuid).map(|phase| phase.label()));
            let busy = self.auth_busy.contains_key(&uuid) || sign_in_progress.is_some();
            let status = self.auth_status.get(&uuid);
            let needs_sign_in =
                status.is_some_and(|s| s.state == account::session::State::SignInRequired);
            let refresh_id = uuid.clone();
            let refresh = button(
                format!("refresh-{i}"),
                if busy {
                    "Checking…"
                } else if needs_sign_in {
                    "Sign in again"
                } else {
                    "Refresh"
                },
                Kind::Ghost,
                &t,
            );
            actions = actions.child(if busy {
                disabled(refresh)
            } else {
                refresh.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    if needs_sign_in {
                        this.re_sign_in(&refresh_id);
                    } else {
                        this.refresh_account(refresh_id.clone());
                    }
                    cx.notify();
                }))
            });
            let sign_out = button(format!("sign-out-{i}"), "Sign out", Kind::Ghost, &t);
            actions = actions.child(if busy {
                disabled(sign_out)
            } else {
                sign_out.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    let Some(generation) = this.begin_auth_job(&uuid) else {
                        return;
                    };
                    let (tx, uuid) = (this.tx.clone(), uuid.clone());
                    std::thread::spawn(move || {
                        let _ = tx.send(Msg::AccountProgress(
                            uuid.clone(),
                            generation,
                            account::session::Phase::SigningOut,
                        ));
                        let result = Accounts::sign_out(account::store(), &uuid)
                            .map(|accounts| accounts.has_owner(account::store()));
                        let _ = tx.send(Msg::AccountRemoved(uuid, generation, result));
                    });
                    cx.notify();
                }))
            });
            n += 1;
            rows = rows.child(account_row(
                Some(
                    self.profile_heads
                        .draw(Some(&a.uuid), 32., slot_radius(), self.scale, &t),
                ),
                a.name.clone(),
                Some(
                    div()
                        .child(tr(if plays {
                            "Microsoft account · plays"
                        } else {
                            "Microsoft account"
                        }))
                        .child(account_status_line(status, progress, &t))
                        .when(!busy, |row| {
                            row.when_some(status.filter(|s| s.message != s.label()), |row, s| {
                                row.child(div().child(tr(&s.message).to_string()))
                            })
                        })
                        .into_any_element(),
                ),
                actions,
                &t,
            ));
        }
        #[cfg(target_os = "linux")]
        if let Some(player) = self.accounts.selected() {
            rows = rows.child(self.sign_in_storage(player, cx));
        }
        (rows, n)
    }

    /// Keep a storage change separate from signing in and from adding a shortcut.
    #[cfg(target_os = "linux")]
    fn sign_in_storage(&self, player: &account::Account, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let pending = matches!(self.storage_note, Some((_, None)));
        let action = |id: &'static str, label: &'static str, keep: bool, cx: &mut Context<Self>| {
            let item = button(id, label, Kind::Secondary, &t);
            let uuid = player.uuid.clone();
            if pending || self.auth_busy.contains_key(&uuid) {
                return disabled(item);
            }
            item.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                if matches!(this.storage_note, Some((_, None))) {
                    return;
                }
                let Some(generation) = this.begin_auth_job(&uuid) else {
                    return;
                };
                this.storage_note = Some((uuid.clone(), None));
                let (tx, uuid) = (this.tx.clone(), uuid.clone());
                std::thread::spawn(move || {
                    let store = account::store();
                    let message = match store.keep_for_game_mode(&uuid, keep) {
                        Err(error) => error,
                        Ok(()) if keep => tr("Saved for Game Mode.").into(),
                        Ok(()) => tr("Using the default keyring policy.").into(),
                    };
                    // A wallet deletion warning can also mean the file was saved.
                    let status = account::session::status(store, &uuid);
                    let _ = tx.send(Msg::AccountStorage(uuid, generation, message, status));
                });
                cx.notify();
            }))
        };
        let mut row = div().flex().flex_col().gap(px(8.)).py(px(8.))
            .child(text(theme::CAPTION).text_color(t.muted).child(trf(
                "Game Mode may not unlock your keyring. Save {name}’s sign-in in an encrypted file on this device instead? Other apps running as you could read it.",
                &[("name", &player.name)])))
            .child(div().flex().flex_wrap().gap(px(4.))
                .child(action("keep-sign-in", "Save for Game Mode", true, cx))
                .child(action("restore-sign-in", "Use keyring", false, cx)));
        if let Some((_, note)) = self
            .storage_note
            .as_ref()
            .filter(|(id, note)| id == &player.uuid || note.is_none())
        {
            row = row.child(
                text(theme::CAPTION)
                    .child(note.clone().unwrap_or_else(|| tr("Saving sign-in…").into())),
            );
        }
        row
    }

    /// Adding a Microsoft account, or signing one in again: what the row is called, what is
    /// happening (the code to enter, a problem), and its buttons.
    pub(crate) fn sign_in_parts(
        &self,
        cx: &mut Context<Self>,
    ) -> (String, Div, Option<AnyElement>) {
        use microsoft::CodeAction;
        let t = self.theme;
        let configured = account::client_id().is_some();
        let busy = matches!(
            self.sign_in_state,
            Some(SignInState::Starting | SignInState::Code(_) | SignInState::Working(_))
        );
        let detail = match &self.sign_in_state {
            _ if !configured => div().child(tr(account::NOT_CONFIGURED)),
            Some(SignInState::Starting) => div().child(tr("Asking Microsoft…")),
            Some(SignInState::Working(phase)) => div().child(tr(phase.label())),
            Some(SignInState::Code(code)) => div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(trf(
                    "Open {link} in your browser and enter this code:",
                    &[("link", &code.verification_uri)],
                ))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            text(theme::HEADING)
                                .font_family(theme::MONO)
                                .text_color(t.ink)
                                .child(code.user_code.clone()),
                        )
                        .child(
                            button("sign-in-copy", "Copy code", Kind::Secondary, &t)
                                .on_click(CodeAction::CopyCode.click(cx)),
                        ),
                )
                .child(microsoft::account_hint())
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap(px(4.))
                        .when(microsoft::has_private_window(), |row| {
                            row.child(
                                button("sign-in-private", "Open in private window", Kind::Secondary, &t)
                                    .on_click(CodeAction::Private.click(cx)),
                            )
                        })
                        .child(
                            button("sign-in-copy-link", "Copy link", Kind::Secondary, &t)
                                .on_click(CodeAction::CopyLink.click(cx)),
                        ),
                ),
            Some(SignInState::Done(Ok(a))) => {
                div().child(trf("Signed in as {name}.", &[("name", &a.name)]))
            }
            Some(SignInState::Done(Err(e))) => div()
                .text_color(t.danger)
                .child(self.sign_in_error(e)),
            None if self.accounts.accounts.is_empty() => div().child(tr(
                "Horizon needs a Microsoft account that owns Minecraft: Java Edition, like other launchers. It also plays online servers with your name and skin.",
            )),
            None => div().child(tr("Add another account.")),
        };
        let detail = if let Some(target) = &self.sign_in_target {
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(trf(
                    "Use the Microsoft account for {name}.",
                    &[("name", &target.name)],
                ))
                .child(detail)
        } else {
            detail
        };
        let detail = match self.keychain.clone() {
            Some(said) if !self.accounts.accounts.is_empty() => div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(detail)
                .child(div().child(said)),
            _ => detail,
        };
        let action = if !configured {
            None
        } else if matches!(self.sign_in_state, Some(SignInState::Code(_))) {
            Some(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(4.))
                    .child(
                        button("sign-in-open", "Open link", Kind::Secondary, &t)
                            .on_click(CodeAction::Open.click(cx)),
                    )
                    .child(
                        button("sign-in-cancel", "Cancel", Kind::Ghost, &t).on_click(cx.listener(
                            |this, _: &ClickEvent, _, cx| {
                                this.cancel_sign_in();
                                cx.notify();
                            },
                        )),
                    )
                    .into_any_element(),
            )
        } else if busy {
            Some(
                button("sign-in-cancel-working", "Cancel", Kind::Ghost, &t)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.cancel_sign_in();
                        cx.notify();
                    }))
                    .into_any_element(),
            )
        } else if self.sign_in_needs_restart() {
            Some(
                button("sign-in-restart", "Restart now", Kind::Secondary, &t)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.restart_for_sign_in(cx);
                        cx.notify();
                    }))
                    .into_any_element(),
            )
        } else {
            let target = self.sign_in_target.as_ref().map(|a| a.uuid.clone());
            let targeted = target.is_some();
            // Re-signing one account names it; adding one is Microsoft's own button.
            let sign_in = if targeted {
                button("sign-in", "Sign in again", Kind::Secondary, &t)
            } else {
                microsoft::sign_in_button("sign-in", &t)
            };
            let mut actions = div().flex().gap(px(4.)).child(sign_in.on_click(cx.listener(
                move |this, _: &ClickEvent, _, cx| {
                    if let Some(uuid) = &target {
                        this.re_sign_in(uuid);
                    } else {
                        this.start_sign_in();
                    }
                    cx.notify();
                },
            )));
            if targeted {
                actions = actions.child(
                    button("sign-in-cancel-target", "Cancel", Kind::Ghost, &t).on_click(
                        cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.cancel_sign_in();
                            cx.notify();
                        }),
                    ),
                );
            }
            Some(actions.into_any_element())
        };
        let title = match &self.sign_in_target {
            Some(target) => trf("Sign in again as {name}", &[("name", &target.name)]),
            None if self.accounts.accounts.is_empty() => tr("Microsoft account").to_owned(),
            None => tr("Another account").to_owned(),
        };
        (title, detail, action)
    }
}

/// The Horizon row's status: an available update wins, then an in-flight
/// check, then the last error, then the last check's outcome.
fn horizon_row_status(
    available: Option<&str>,
    error: Option<&str>,
    checked: bool,
    checking: bool,
) -> String {
    match available {
        Some(version) => trf("{version} available", &[("version", version)]),
        None if checking => tr("Checking…").to_string(),
        None => match error {
            Some(e) => e.to_string(),
            None if checked => tr("Up to date").to_string(),
            None => tr("Checking…").to_string(),
        },
    }
}

/// The launcher row's status while no self-update is running: an available
/// update wins, then an in-flight check, then the last check's outcome.
fn launcher_idle_status(
    available_version: Option<&str>,
    checked: bool,
    checking: bool,
    has_error: bool,
) -> String {
    match available_version {
        Some(version) => format!(
            "{}  ·  {}",
            backend::VERSION,
            trf("{version} available", &[("version", version)])
        ),
        None if checking => format!("{}  ·  {}", backend::VERSION, tr("Checking…")),
        None if checked && !has_error => {
            format!("{}  ·  {}", backend::VERSION, tr("up to date"))
        }
        None => backend::VERSION.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::{horizon_row_status, launcher_idle_status};
    use crate::backend;

    #[test]
    fn an_in_flight_check_says_checking_not_the_last_outcome() {
        // #24102's shape: a check already completed once (checked), a new
        // one is running, and no update was found yet. The tiles must say
        // so instead of repeating the previous "up to date".
        assert_eq!(horizon_row_status(None, None, true, true), "Checking…");
        assert_eq!(
            launcher_idle_status(None, true, true, false),
            format!("{}  ·  Checking…", backend::VERSION)
        );
        // A stale error does not mask the in-flight check either.
        assert_eq!(
            horizon_row_status(None, Some("boom"), true, true),
            "Checking…"
        );
    }

    #[test]
    fn a_finished_check_says_its_outcome() {
        assert_eq!(horizon_row_status(None, None, true, false), "Up to date");
        assert_eq!(horizon_row_status(None, Some("boom"), false, false), "boom");
        assert_eq!(
            launcher_idle_status(Some("v0.2.110"), true, false, false),
            format!("{}  ·  v0.2.110 available", backend::VERSION)
        );
        assert_eq!(
            launcher_idle_status(None, true, false, true),
            backend::VERSION.to_string()
        );
    }
}
