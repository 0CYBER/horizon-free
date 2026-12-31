use super::*;

impl Launcher {
    /// A row of the settings form: a name, one line on it, and its control.
    pub(super) fn setting_row(&self, name: &str, about: String, control: AnyElement) -> Div {
        self.setting_row_checked(name, about, None, control)
    }

    /// A setting row whose text gives way to any saved-setting error for `key`.
    pub(super) fn setting_row_key(
        &self,
        name: &str,
        about: String,
        key: &str,
        control: AnyElement,
    ) -> Div {
        self.setting_row_checked(
            name,
            about,
            self.servers.setting_error(key).map(str::to_string),
            control,
        )
    }

    /// A setting row whose text gives way to `error` when the value was refused.
    pub(super) fn setting_row_checked(
        &self,
        name: &str,
        about: String,
        error: Option<String>,
        control: AnyElement,
    ) -> Div {
        let t = self.theme;
        if t.glass {
            return glass_setting_row(name, about, error, control);
        }
        div()
            .flex()
            .items_center()
            .gap(px(16.))
            .min_h(px(theme::ROW))
            .py(px(12.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.))
                    .child(
                        text(theme::UI)
                            .text_color(t.ink)
                            .child(tr(name).to_string()),
                    )
                    .child(match error {
                        Some(e) => text(theme::CAPTION).text_color(t.danger).child(e),
                        None => text(theme::CAPTION).text_color(t.muted).child(about),
                    }),
            )
            .child(control)
    }

    /// − value + for a number setting within `range`.
    pub(super) fn stepper(
        &self,
        key: &'static str,
        range: std::ops::RangeInclusive<i64>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let (section, field) = key.split_once('.').unwrap_or_default();
        let value: i64 = self.servers.shown(section, field).parse().unwrap_or(0);
        if t.glass {
            return self.glass_stepper(key, value, range, cx);
        }
        let make = |id: &'static str, label: &'static str, to: i64, cx: &mut Context<Self>| {
            let b = button(
                SharedString::from(format!("{key}-{id}")),
                label,
                Kind::Secondary,
                &t,
            )
            .w(px(36.))
            .px(px(0.));
            if range.contains(&to) && to != value {
                b.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.set_setting(key, to.to_string());
                    cx.notify();
                }))
            } else {
                disabled(b)
            }
        };
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(make("less", "−", value - 1, cx))
            .child(
                text(theme::UI)
                    .w(px(44.))
                    .flex()
                    .justify_center()
                    .text_color(t.ink)
                    .child(value.to_string()),
            )
            .child(make("more", "+", value + 1, cx))
            .into_any_element()
    }

    pub(super) fn choice(
        &self,
        id: &'static str,
        key: &'static str,
        options: &[(&'static str, &'static str)],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (section, field) = key.split_once('.').unwrap_or_default();
        let current = self.servers.shown(section, field);
        let current: &'static str = options
            .iter()
            .find(|(v, _)| *v == current)
            .map_or("", |(v, _)| v);
        let this = cx.entity().downgrade();
        segments(id, options, current, &self.theme, move |value, _, cx| {
            let _ = this.update(cx, |this, cx| {
                this.set_setting(key, value.to_string());
                cx.notify();
            });
        })
        .into_any_element()
    }

    pub(super) fn settings_tab(&mut self, status: &Status, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        // The glass look draws no rules between rows, as the mockup.
        let running = status.running();
        if self.servers.config.is_none() {
            return div().child(centered(
                if self.older_horizon() {
                    tr(
                        "This server's Horizon is too old to show its settings here. Update it on \
                     the Backups tab, then they appear.",
                    )
                } else {
                    tr("Reading the settings…")
                },
                &t,
            ));
        }
        if self.servers.focused != Some(Field::Motd)
            && !self.servers.texts.contains_key(&Field::Motd)
        {
            let motd = self.servers.shown("server", "motd");
            self.servers.text(Field::Motd).set(motd);
        }
        if self.servers.focused != Some(Field::Port)
            && !self.servers.texts.contains_key(&Field::Port)
        {
            let port = self.servers.shown("server", "port");
            self.servers.text(Field::Port).set(port);
        }
        let save = |id: &'static str, f: Field, cx: &mut Context<Self>| {
            button(id, "Save", Kind::Secondary, &t).on_click(cx.listener(
                move |this, _: &ClickEvent, _, cx| {
                    this.field_enter(f);
                    cx.notify();
                },
            ))
        };
        let motd = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(self.field(Field::Motd, tr("A Minecraft Server"), 260., cx))
            .child(save("motd-save", Field::Motd, cx))
            .into_any_element();
        let port = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(self.field(Field::Port, "25565", 100., cx))
            .child(save("port-save", Field::Port, cx))
            .into_any_element();
        let pvp = match (running, self.servers.pvp) {
            (true, Some(on)) => switch("pvp", on, &t)
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.servers.set_pvp(Some(!on));
                    this.api_command(format!("gamerule pvp {}", !on));
                    cx.notify();
                }))
                .into_any_element(),
            _ => disabled(switch("pvp", true, &t)).into_any_element(),
        };
        let accounts = self
            .servers
            .shown_bool("server", "online_mode")
            .unwrap_or(false);
        let accounts_switch = switch("online-mode", accounts, &t)
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.set_setting("server.online_mode", (!accounts).to_string());
                cx.notify();
            }))
            .into_any_element();
        let live = if running {
            tr("Applies at once.")
        } else {
            tr("Used from the next start.")
        };
        let later = if running {
            tr("Saved now, used after a restart.")
        } else {
            tr("Used from the next start.")
        };
        let form = div()
            .flex()
            .flex_col()
            .child(self.setting_row_key(
                "Message in the server list",
                format!(
                    "{} {live}",
                    tr("What players see under the server's name (the MOTD).")
                ),
                "server.motd",
                motd,
            ))
            .child(self.setting_row_key(
                "Game mode",
                format!("{} {live}", tr("For players who join for the first time.")),
                "world.game_mode",
                self.choice("set-mode", "world.game_mode", &MODES, cx),
            ))
            .child(self.setting_row_key(
                "Difficulty",
                live.into(),
                "world.difficulty",
                self.choice("set-difficulty", "world.difficulty", &DIFFICULTIES, cx),
            ))
            .child(self.setting_row(
                "Players can hurt each other (PvP)",
                if running {
                    tr("A rule of the world. Applies at once.").into()
                } else {
                    tr("A rule of the world: start the server to change it.").into()
                },
                pvp,
            ))
            .child(self.setting_row_key(
                "Most players at once",
                format!("{} {live}", tr("Operators can always join.")),
                "server.max_players",
                self.stepper("server.max_players", 1..=100, cx),
            ))
            .child(self.setting_row_key(
                "View distance",
                format!(
                    "{} {live}",
                    tr("How far players see, in chunks (2 to 32). Lower is lighter.")
                ),
                "server.view_distance",
                self.stepper("server.view_distance", 2..=32, cx),
            ))
            .child(self.setting_row_key(
                "Simulation distance",
                format!(
                    "{} {live}",
                    tr("How far from players crops grow and mobs move, in chunks.")
                ),
                "server.simulation_distance",
                self.stepper("server.simulation_distance", 2..=32, cx),
            ))
            .child(
                self.setting_row_checked(
                    "Port",
                    format!(
                        "{} {later}",
                        tr("1024 to 65535. Friends type it after the address unless it's 25565.")
                    ),
                    self.servers
                        .invalid
                        .and_then(|(f, e)| (f == Field::Port).then(|| tr(e).to_string()))
                        .or_else(|| {
                            self.servers
                                .setting_error("server.port")
                                .map(str::to_string)
                        }),
                    port,
                ),
            )
            .child(self.setting_row_key(
                "Check Minecraft accounts",
                if accounts {
                    format!(
                        "{} {later}",
                        tr("On: players must own Minecraft and sign in with Microsoft.")
                    )
                } else {
                    format!(
                        "{} {later}",
                        tr("Off: anyone can play under any name, so keep Friends only on.")
                    )
                },
                "server.online_mode",
                accounts_switch,
            ))
            .child(self.background_row(cx))
            .children(self.server_launch_rows(later, cx))
            .child(self.delete_server_section(status, cx));
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(text(theme::CAPTION).text_color(t.muted).child(tr(
                "Changes save as you make them. Those the game can't take while it runs wait for \
                 a restart, and the page says so.",
            )))
            .child(form)
    }

    /// The owner's commands around the game. None for a server whose Horizon is from before them: its
    /// `config` doesn't list the section.
    pub(super) fn server_launch_rows(&mut self, later: &str, cx: &mut Context<Self>) -> Vec<Div> {
        if self.servers.setting("launch", "before").is_none() {
            return Vec::new();
        }
        let t = self.theme;
        SERVER_LAUNCH
            .into_iter()
            .map(|(field, key)| {
                if self.servers.focused != Some(field) && !self.servers.texts.contains_key(&field) {
                    let value = self.servers.shown("launch", key);
                    self.servers.text(field).set(value);
                }
                let (name, placeholder, about) = match field {
                    Field::ServerBefore => (
                        "Before the game",
                        tr("For example ./backup.sh"),
                        tr("A shell command, run in the server's folder before every start. The game starts only if it succeeds."),
                    ),
                    Field::ServerWrapper => (
                        "Run the game through",
                        tr("For example nice -n 5"),
                        tr("A program and its arguments; the game's command line goes after them."),
                    ),
                    Field::ServerAfter => (
                        "After the game",
                        tr("For example ./backup.sh"),
                        tr("A shell command, run in the server's folder each time the game stops, restarts or crashes."),
                    ),
                    _ => (
                        "Environment variables",
                        tr("For example NAME=value OTHER=\"two words\""),
                        tr("For the game and the commands."),
                    ),
                };
                let save = button(format!("launch-{key}-save"), "Save", Kind::Secondary, &t)
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.field_enter(field);
                        cx.notify();
                    }));
                let control = div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        self.field(field, placeholder, 260., cx)
                            .font_family(theme::MONO),
                    )
                    .child(save)
                    .into_any_element();
                let key = format!("launch.{key}");
                self.setting_row_key(name, format!("{about} {later}"), &key, control)
            })
            .collect()
    }

    pub(super) fn delete_server_section(&mut self, status: &Status, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let name = self
            .servers
            .list
            .iter()
            .find(|entry| Some(&entry.dir) == self.servers.open.as_ref())
            .map(|entry| entry.name.clone())
            .unwrap_or_default();
        let ready = !status.running()
            && self.servers.busy.is_none()
            && !self.servers.applying()
            && self.servers.queued.is_empty()
            && self.servers.service == Some(false);
        let hint = if status.running() {
            Some(tr("Stop the server before deleting it."))
        } else if self.servers.service == Some(true) {
            Some(tr("Turn off running in the background before deleting it."))
        } else if !ready {
            Some(tr("Wait for the current operation to finish."))
        } else {
            None
        };
        let mut controls = div()
            .flex()
            .flex_col()
            .items_end()
            .flex_none()
            .w(px(260.))
            .gap(px(12.));
        if self.servers.confirm_delete {
            let matches = self.servers.value(Field::DeleteServer) == name && !name.is_empty();
            let field = self.field(Field::DeleteServer, tr("Server name"), 225., cx);
            let confirm = button(
                "server-delete-confirm",
                "Move to trash",
                Kind::Secondary,
                &t,
            )
            .text_color(t.danger);
            let confirm = if ready && matches {
                confirm.on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    if let Some(dir) = this.servers.open.clone() {
                        this.servers.busy = Some("Moving server to trash".into());
                        let tx = this.servers.tx.clone();
                        std::thread::spawn(move || {
                            let result = servers::delete(&dir);
                            let _ = tx.send(Event::Deleted { dir, result });
                        });
                    }
                    cx.notify();
                }))
            } else {
                disabled(confirm)
            };
            let line = tr("Type {name} to confirm.");
            let (before, after) = line.split_once("{name}").unwrap_or((line, ""));
            let confirm_text = format!("{before}{name}{after}");
            let lit = before.len()..before.len() + name.len();
            controls = controls
                .child(field)
                .child(text(theme::CAPTION).text_color(t.muted).child(
                    gpui::StyledText::new(confirm_text).with_highlights([(
                        lit,
                        gpui::HighlightStyle {
                            font_weight: Some(FontWeight::BOLD),
                            ..Default::default()
                        },
                    )]),
                ))
                .child(
                    div()
                        .flex()
                        .gap(px(8.))
                        .child(
                            button("server-delete-cancel", "Cancel", Kind::Ghost, &t).on_click(
                                cx.listener(|this, _: &ClickEvent, _, cx| {
                                    this.servers.confirm_delete = false;
                                    cx.notify();
                                }),
                            ),
                        )
                        .child(confirm),
                );
        } else {
            let delete =
                button("server-delete", "Delete server…", Kind::Secondary, &t).text_color(t.danger);
            let delete = if ready {
                delete.on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.servers.confirm_delete = true;
                    this.servers.text(Field::DeleteServer).set(String::new());
                    this.focus_handle(Field::DeleteServer, cx);
                    this.servers.focus_soon = Some(Field::DeleteServer);
                    cx.notify();
                }))
            } else {
                disabled(delete)
            };
            controls = controls.child(delete);
        }
        if let Some(hint) = hint {
            controls = controls.child(
                text(theme::CAPTION)
                    .text_color(t.muted)
                    .w(px(260.))
                    .text_align(gpui::TextAlign::Right)
                    .child(hint),
            );
        }
        self.setting_row(
            "Delete server",
            tr("Remove this server from Horizon and move its worlds, settings and backups to the trash.").into(),
            controls.into_any_element(),
        )
        .items_start()
    }

    pub(super) fn background_row(&mut self, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let on = self.servers.service.unwrap_or(false);
        let idle = self.servers.busy.is_none() && self.servers.service.is_some();
        let toggle = switch("background", on, &t);
        let toggle = if idle {
            toggle.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.server_command(
                    if on {
                        "Turning off running in the background"
                    } else {
                        "Setting it to run in the background"
                    },
                    vec![
                        "service".into(),
                        if on { "uninstall" } else { "install" }.into(),
                    ],
                );
                cx.notify();
            }))
        } else {
            disabled(toggle)
        };
        self.setting_row(
            "Run in the background and at login",
            if on {
                tr(
                    "On: starts when you log in to this computer, keeps running when the launcher \
                 closes, and comes back by itself if the computer restarts.",
                )
                .into()
            } else {
                tr("Off: the server stops when you close the launcher.").into()
            },
            toggle.into_any_element(),
        )
    }

    pub(super) fn updates_section(&mut self, status: &Status, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        // The glass look draws no rules between rows, as the mockup.
        let idle = self.servers.busy.is_none();
        let check = self.servers.update.clone();
        let release = status
            .release
            .clone()
            .or_else(|| {
                check
                    .as_ref()
                    .and_then(|u| u["installed"].as_str().map(str::to_string))
            })
            .or_else(servers::runtime_release)
            .unwrap_or_else(|| "?".into());
        let available = status.update_available.clone().or_else(|| {
            check
                .as_ref()
                .filter(|u| u["available"] == true)
                .and_then(|u| u["newest"].as_str().map(str::to_string))
        });
        let about = match (&available, &check, &status.update_last) {
            (Some(tag), _, _) => trf(
                "Update available: Horizon {tag} (this server runs {release}). Updating backs up \
                 the world first, and goes back by itself if the new version doesn't start.",
                &[("tag", tag), ("release", &release)],
            ),
            (None, Some(_), _) => trf("Up to date: Horizon {release}.", &[("release", &release)]),
            (None, None, Some((last, _))) => format!("Horizon {release}. {last}"),
            (None, None, None) => format!("Horizon {release}."),
        };
        let control = match available {
            Some(tag) => {
                let b = button("update-now", "Update now", Kind::Primary, &t);
                if idle {
                    b.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.servers.update = None;
                        if let Some(dir) = this.servers.open.clone() {
                            let done = format!(
                                "Updated to Horizon {tag}. The world was backed up first (Backups)."
                            );
                            this.server_job(format!("Updating to {tag}"), move |log| {
                                servers::run_streamed(&dir, &["update"], log).map(|_| done)
                            });
                        }
                        cx.notify();
                    }))
                } else {
                    disabled(b)
                }
            }
            None if self.servers.checking => {
                disabled(button("update-check", "Checking…", Kind::Secondary, &t))
            }
            None if !idle => disabled(button(
                "update-check",
                "Check for updates",
                Kind::Secondary,
                &t,
            )),
            None => button("update-check", "Check for updates", Kind::Secondary, &t).on_click(
                cx.listener(|this, _: &ClickEvent, _, cx| {
                    if let Some(dir) = this.servers.open.clone() {
                        this.servers.checking = true;
                        let tx = this.servers.tx.clone();
                        std::thread::spawn(move || {
                            let result = servers::run(&dir, &["update", "--check", "--json"])
                                .and_then(|out| {
                                    serde_json::from_str(out.trim())
                                        .map_err(|e| Problem::plain(e.to_string()))
                                });
                            let _ = tx.send(Event::UpdateCheck(result));
                        });
                    }
                    cx.notify();
                }),
            ),
        };
        let mut rows = div().flex().flex_col().child(self.setting_row(
            "This server's Horizon",
            about,
            control.into_any_element(),
        ));
        if self.servers.setting("updates", "keep").is_some() {
            rows = rows.child(self.setting_row_checked(
                "Older versions kept",
                tr("Downloaded versions kept besides the one in use and the one an update can go back \
                 to.")
                    .into(),
                self.servers
                    .setting_error("updates.keep")
                    .map(str::to_string),
                self.stepper("updates.keep", 0..=5, cx),
            ));
        }
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(self.tab_heading(tr("Updates")))
            .child(rows)
    }

    /// The server's details came back without its settings: its horizon-server predates
    /// `config` (and `backups --json`).
    pub(super) fn older_horizon(&self) -> bool {
        self.servers.service.is_some() && self.servers.config.is_none()
    }

    pub(super) fn backups_tab(&mut self, status: &Status, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        // The glass look draws no rules between rows, as the mockup.
        let idle = self.servers.busy.is_none();
        let every = self.servers.shown("backups", "every");
        let auto = !every.is_empty() && every != "0";
        let keep = self.servers.shown("backups", "keep");
        let now = {
            let b = button("backup-now", "Back up now", Kind::Primary, &t);
            if idle {
                b.on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.server_command("Backing up", vec!["backup".into()]);
                    cx.notify();
                }))
            } else {
                disabled(b)
            }
        };
        let toggle = switch("auto-backup", auto, &t).on_click(cx.listener(
            move |this, _: &ClickEvent, _, cx| {
                this.set_setting("backups.every", if auto { "0".into() } else { "6h".into() });
                cx.notify();
            },
        ));
        let mut list = div().flex().flex_col();
        for (i, b) in self.servers.backups.clone().into_iter().enumerate() {
            let (when, kind) = backup_label(&b);
            let confirming = self.servers.confirm_restore.as_deref() == Some(b.name.as_str());
            let name = b.name.clone();
            let restored = format!(
                "The world is back as it was on {when}. The one it replaced is in the backups \
                 folder."
            );
            let restore = button(
                SharedString::from(format!("restore-{i}")),
                if confirming {
                    "Replace the world"
                } else {
                    "Restore"
                },
                if confirming {
                    Kind::Primary
                } else {
                    Kind::Ghost
                },
                &t,
            );
            let restore = if idle {
                restore.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    if this.servers.confirm_restore.as_ref() == Some(&name) {
                        this.servers.confirm_restore = None;
                        if let Some(dir) = this.servers.open.clone() {
                            let (name, restored) = (name.clone(), restored.clone());
                            this.server_job("Restoring", move |log| {
                                servers::run_streamed(&dir, &["restore", &name, "--yes"], log)
                                    .map(|_| restored)
                            });
                        }
                    } else {
                        this.servers.confirm_restore = Some(name.clone());
                    }
                    cx.notify();
                }))
            } else {
                disabled(restore)
            };
            let mut right = div().flex().items_center().gap(px(8.));
            if confirming {
                right = right.child(
                    button("restore-cancel", "Cancel", Kind::Ghost, &t).on_click(cx.listener(
                        |this, _: &ClickEvent, _, cx| {
                            this.servers.confirm_restore = None;
                            cx.notify();
                        },
                    )),
                );
            }
            right = right.child(restore);
            let detail = if kind.is_empty() {
                bytes(b.bytes)
            } else {
                format!("{kind} · {}", bytes(b.bytes))
            };
            list = list.child(self.list_row(
                None,
                when,
                Some(detail.into_any_element()),
                Some(right.into_any_element()),
            ));
        }
        let mut tab = div().flex().flex_col().gap(px(20.)).child(
            div().flex().items_center().gap(px(16.)).child(now).child(
                text(theme::CAPTION)
                    .text_color(t.muted)
                    .child(if status.running() {
                        tr("Players stay online: the world is saved, then zipped.")
                    } else {
                        tr("Zips the world and the server's settings into its backups folder.")
                    }),
            ),
        );
        if self.older_horizon() {
            return tab
                .child(text(theme::UI).text_color(t.muted).child(tr(
                    "This server's Horizon is too old to list its backups here: they're in its \
                     backups folder. Update it below.",
                )))
                .child(self.updates_section(status, cx));
        }
        let config_ready = self.servers.config.is_some();
        if config_ready
            && self.servers.focused != Some(Field::BackupPath)
            && !self.servers.texts.contains_key(&Field::BackupPath)
        {
            let path = self.servers.shown("backups", "path");
            let path = if path.is_empty() {
                "backups".to_string()
            } else {
                path
            };
            self.servers.text(Field::BackupPath).set(path);
        }
        let save_backup_path = button("backup-path-save", "Save", Kind::Secondary, &t);
        let save_backup_path = if config_ready {
            save_backup_path.on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.field_enter(Field::BackupPath);
                cx.notify();
            }))
        } else {
            disabled(save_backup_path)
        };
        let path_control = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(self.field(Field::BackupPath, "backups", 260., cx))
            .child(save_backup_path)
            .into_any_element();
        if !config_ready {
            // Drawing the field made an empty text: the configured path goes in once it is known.
            self.servers.texts.remove(&Field::BackupPath);
        }
        tab = tab.child(self.toggle_row(
            "Back up automatically",
            if auto {
                trf(
                    "On: every {every} while the server runs, keeping the last \
                         {keep}. Backups you make yourself are never deleted.",
                    &[("every", &every), ("keep", &keep)],
                )
            } else {
                tr("Off: only the backups you make.").to_string()
            },
            toggle,
        ));
        tab = tab.child(
            self.setting_row_checked(
                tr("Backup folder"),
                tr("Relative to the server folder, or an absolute path on another drive.")
                    .to_string(),
                self.servers
                    .invalid
                    .and_then(|(f, e)| (f == Field::BackupPath).then(|| tr(e).to_string()))
                    .or_else(|| {
                        self.servers
                            .setting_error("backups.path")
                            .map(str::to_string)
                    }),
                path_control,
            ),
        );
        if self.servers.confirm_restore.is_some() {
            tab = tab.child(notice(
                tr(
                    "Restoring replaces the world with this backup. The world as it is now isn't \
                 deleted: it's moved into the backups folder. A running server stops and starts \
                 again with the restored world.",
                )
                .into(),
                &t,
            ));
        }
        tab = if self.servers.backups.is_empty() {
            tab.child(
                text(theme::UI)
                    .text_color(t.muted)
                    .child(tr("No backup yet.")),
            )
        } else {
            tab.child(list)
        };
        tab.child(self.updates_section(status, cx))
    }
}
