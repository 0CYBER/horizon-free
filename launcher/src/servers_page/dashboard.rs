use super::*;

impl Launcher {
    // ----- The page -------------------------------------------------------------------------

    pub(crate) fn servers_page(&mut self, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        if !self.servers.loaded {
            self.servers.list = servers::list();
            self.servers.modes.clear();
            self.servers.loaded = true;
            if self.servers.open.is_none() && self.servers.list.len() == 1 {
                let dir = self.servers.list[0].dir.clone();
                self.open_server(dir);
            }
        }
        if t.glass {
            return self.glass_servers_page(cx);
        }
        if let Some(dir) = self.servers.open.clone() {
            if self.servers.list.iter().any(|e| e.dir == dir) {
                return self.server_dashboard(&dir, cx);
            }
            self.servers.open = None;
        }
        let header = page_header(
            "Servers",
            "Host a world for your friends on this computer. Create one, press Start, and give them \
             the address.",
            &t,
        );
        let actions = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(
                button("server-create", "Create a server", Kind::Primary, &t).on_click(
                    cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.open_create(cx);
                        cx.notify();
                    }),
                ),
            )
            .child({
                let b = button("server-add", "Add a server folder…", Kind::Ghost, &t);
                if self.servers.setup_busy() {
                    disabled(b)
                } else {
                    b.on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.add_server_folder(cx);
                        cx.notify();
                    }))
                }
            });
        let mut page = div()
            .flex()
            .flex_col()
            .gap(px(32.))
            .child(header)
            .child(actions);
        if let Some(p) = self
            .servers
            .problem
            .clone()
            .filter(|_| self.servers.create.is_none())
        {
            page = page.child(self.problem_notice(p, cx));
        }
        // The banner, with a "Hide" once it has been on screen a while: hiding it hides the
        // sidebar's card too, for good. Nothing at all once hidden, or in Horizon-free, which
        // has no sponsor.
        let partner =
            (!self.settings.partner_hidden && crate::backend::PARTNER_BANNERS).then(|| {
                let mut slot = div().relative().w(px(600.)).child(super::partner::banner(
                    "partner-servers",
                    600.,
                    &t,
                ));
                if self.settings.partner_seen_secs >= super::partner::SEEN_BEFORE_HIDE {
                    slot = slot.child(
                        super::partner::hide_button("partner-servers-hide", &t).on_click(
                            cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.settings.partner_hidden = true;
                                this.save_settings();
                                cx.notify();
                            }),
                        ),
                    );
                }
                slot
            });
        if self.servers.list.is_empty() {
            return page
                .child(centered(
                    tr("No server yet. Create one: it takes a few seconds, and with the defaults (accept Minecraft's terms, press Create) you get a friends-only survival world."),
                    &t,
                ))
                .children(partner);
        }
        let mut list = div().flex().flex_col();
        for (i, e) in self.servers.list.clone().into_iter().enumerate() {
            let status = self
                .servers
                .statuses
                .get(&e.dir)
                .cloned()
                .unwrap_or_else(Status::stopped);
            let detail = if status.running() {
                format!(
                    "{} · {}",
                    phase_label(&status),
                    trf(
                        "{online} of {max} players",
                        &[
                            ("online", &status.players.len().to_string()),
                            ("max", &status.max_players.unwrap_or(0).to_string()),
                        ]
                    )
                )
            } else {
                format!("{} · {}", phase_label(&status), short(&e.dir))
            };
            let dir = e.dir.clone();
            list = list.child(index_row(
                i + 1,
                e.name.clone(),
                Some(detail.into_any_element()),
                Some(
                    button(
                        SharedString::from(format!("server-open-{i}")),
                        "Open",
                        Kind::Secondary,
                        &t,
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.open_server(dir.clone());
                        cx.notify();
                    }))
                    .into_any_element(),
                ),
                &t,
            ));
        }
        page.child(list).children(partner)
    }

    pub(super) fn add_server_folder(&mut self, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Add".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(mut paths))) = paths.await {
                if let Some(dir) = paths.pop() {
                    let _ = this.update(cx, |this, cx| {
                        this.add_existing(dir);
                        cx.notify();
                    });
                }
            }
        })
        .detach();
    }

    /// A folder with a server.toml joins the list; a vanilla server folder is set up first (its
    /// server.properties becomes server.toml; its world, lists and EULA stay).
    pub(super) fn add_existing(&mut self, dir: PathBuf) {
        // A copy may have started while the folder picker was open.
        if self.servers.setup_busy() {
            return;
        }
        let name = dir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Server".into());
        let tag = self.selected().cloned();
        let tx = self.servers.tx.clone();
        self.servers.creating = true;
        self.servers.problem = None;
        std::thread::spawn(move || {
            let result = (|| {
                if servers::program().is_none() {
                    let tag =
                        tag.ok_or_else(|| Problem::plain("Install a Horizon version first."))?;
                    servers::set_up(&tag)?;
                }
                if !dir.join("server.toml").is_file() {
                    servers::run(&dir, &["init", "--yes"])?;
                }
                let entry = Entry {
                    name,
                    dir,
                    host: None,
                };
                servers::add(entry.clone()).map_err(Problem::plain)?;
                Ok(entry)
            })();
            let _ = tx.send(Event::Created(result));
        });
    }

    pub(super) fn problem_notice(&self, p: Problem, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let mut n = notice(p.message.clone(), &t).items_center();
        if let Some(fix) = p.fix {
            let label = match &fix {
                Fix::UsePort(port) => trf("Use port {port}", &[("port", &port.to_string())]),
                Fix::Prepare(_) => tr("Prepare the game files").into(),
                Fix::AgreeEula => tr("I agree to the EULA").into(),
                Fix::ShowLog => tr("Open the logs").into(),
            };
            n = n.child(
                button("problem-fix", label, Kind::Secondary, &t)
                    .bg(t.plate)
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.fix(fix.clone(), cx);
                        cx.notify();
                    })),
            );
        }
        n.child(
            button("problem-dismiss", "Dismiss", Kind::Ghost, &t).on_click(cx.listener(
                |this, _: &ClickEvent, _, cx| {
                    this.servers.clear_problem();
                    cx.notify();
                },
            )),
        )
    }

    pub(super) fn server_dashboard(&mut self, dir: &Path, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let status = self.servers.status();
        let name = self
            .servers
            .list
            .iter()
            .find(|e| e.dir == dir)
            .map(|e| e.name.clone())
            .unwrap_or_default();
        let running = status.running();
        let busy = self.servers.busy.clone();
        let mut top = div().flex().flex_col().gap(px(10.));
        if self.servers.list.len() > 1 || self.servers.create.is_none() {
            top = top.child(
                div().flex().child(
                    caps(tr("← All servers"))
                        .id("servers-back")
                        .text_color(t.muted)
                        .cursor_pointer()
                        .hover(move |s| s.text_color(t.ink))
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.servers.open = None;
                            this.servers.polled = None;
                            this.servers.problem = None;
                            this.servers.note = None;
                            cx.notify();
                        })),
                ),
            );
        }
        let dot = match status.phase.as_str() {
            "running" if status.crashes > 0 => t.accent,
            "running" => t.success,
            "stopped" => t.muted,
            _ => t.accent,
        };
        top = top
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(div().size(px(8.)).bg(dot))
                    .child(caps(phase_label(&status)).text_color(t.muted))
                    .when_some(status.uptime.filter(|_| running), |d, up| {
                        d.child(caps(format!("· up {}", uptime(up))).text_color(t.muted))
                    }),
            )
            .child(text(theme::DISPLAY).text_color(t.ink).child(name));
        if status.crashes > 0 {
            top = top.child(text(theme::CAPTION).text_color(t.muted).child(format!(
                    "The game crashed {} time{} and was restarted by itself{}.",
                    status.crashes,
                    if status.crashes == 1 { "" } else { "s" },
                    status
                        .last_crash
                        .as_ref()
                        .map(|c| format!(" (last: {c})"))
                        .unwrap_or_default()
                )));
        }

        // The big buttons.
        let big = |b: Stateful<Div>| {
            b.min_w(px(132.))
                .h(px(theme::CONTROL_LARGE))
                .px(px(28.))
                .text_size(px(theme::UI.px))
        };
        let idle = busy.is_none();
        let start = big(button(
            "server-start",
            if running { "Stop" } else { "Start" },
            if running {
                Kind::Secondary
            } else {
                Kind::Primary
            },
            &t,
        ));
        let start = if !idle {
            disabled(start)
        } else if running {
            start.on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.stop_server();
                cx.notify();
            }))
        } else {
            start.on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.start_server();
                cx.notify();
            }))
        };
        let restart = big(button("server-restart", "Restart", Kind::Secondary, &t));
        let restart = if idle && running {
            restart.on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.servers.restart_needed.clear();
                this.restart_server();
                cx.notify();
            }))
        } else {
            disabled(restart)
        };
        let panel = button("server-panel", "Open the web panel", Kind::Ghost, &t);
        let panel = if running {
            let d = dir.to_path_buf();
            panel.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                match servers::Api::open(&d).map(|a| a.panel_link()) {
                    Some(Ok(url)) => cx.open_url(&url),
                    Some(Err(e)) => this.servers.set_problem(Problem::plain(e)),
                    None => {}
                }
                cx.notify();
            }))
        } else {
            disabled(panel)
        };
        let folder = dir.to_path_buf();
        let buttons = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.))
            .child(start)
            .child(restart)
            .child(panel)
            .child(
                button("server-folder", "Open the folder", Kind::Ghost, &t)
                    .on_click(move |_, _, cx| crate::glass_toast::open(cx, &folder)),
            );

        let mut page = div()
            .flex()
            .flex_col()
            .gap(px(24.))
            .child(top)
            .child(buttons);
        if let Some(label) = &busy {
            let last = self.servers.job_log.back().cloned().unwrap_or_default();
            page = page.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(progress_bar(None, &t))
                    .child(
                        text(theme::CAPTION)
                            .text_color(t.muted)
                            .truncate()
                            .child(format!("{label}… {last}")),
                    ),
            );
        }
        if let Some(p) = self.servers.problem.clone() {
            page = page.child(self.problem_notice(p, cx));
        }
        if let Some(n) = self.servers.note.clone() {
            page = page.child(
                plate(&t)
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .p(px(16.))
                    .child(div().flex_none().size(px(6.)).bg(t.success))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(theme::UI.px))
                            .text_color(t.ink)
                            .child(n),
                    ),
            );
        }
        if running && !self.servers.restart_needed.is_empty() {
            let names: Vec<String> = self
                .servers
                .restart_needed
                .iter()
                .map(|k| tr(setting_name(k)).to_string())
                .collect();
            page = page.child(
                plate(&t)
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .p(px(16.))
                    .child(div().flex_none().size(px(6.)).bg(t.accent))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(theme::UI.px))
                            .text_color(t.ink)
                            .child(trf(
                                "Saved. Restart to apply: {settings}.",
                                &[("settings", &names.join(", "))],
                            )),
                    )
                    .child({
                        let b =
                            button("restart-apply", "Restart now", Kind::Secondary, &t).bg(t.plate);
                        if idle {
                            b.on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.servers.restart_needed.clear();
                                this.restart_server();
                                cx.notify();
                            }))
                        } else {
                            disabled(b)
                        }
                    }),
            );
        }
        page = page.child(self.stats(&status));
        let this = cx.entity().downgrade();
        page = page.child(div().flex().child(segments(
            "server-tabs",
            &TABS,
            self.servers.tab,
            &t,
            move |tab, _, cx| {
                let _ = this.update(cx, |this, cx| {
                    this.servers.tab = tab;
                    this.servers.confirm_restore = None;
                    cx.notify();
                });
            },
        )));
        let body = match self.servers.tab {
            Tab::Overview => self.overview_tab(&status, cx),
            Tab::Players => self.players_tab(dir, &status, cx),
            Tab::Settings => self.settings_tab(&status, cx),
            Tab::Backups => self.backups_tab(&status, cx),
        };
        page.child(body)
    }

    pub(super) fn stats(&self, status: &Status) -> Div {
        let t = self.theme;
        let tile = |value: String, label: &'static str| {
            plate(&t)
                .flex()
                .flex_col()
                .flex_1()
                .gap(px(4.))
                .p(px(16.))
                .child(text(theme::TITLE).text_color(t.ink).child(value))
                .child(caps(tr(label)).text_color(t.muted))
        };
        let dash = || "–".to_string();
        let on = status.running();
        div()
            .flex()
            .gap(px(12.))
            .child(tile(
                if on {
                    format!(
                        "{} / {}",
                        status.players.len(),
                        status.max_players.unwrap_or(0)
                    )
                } else {
                    dash()
                },
                "Players online",
            ))
            .child(tile(
                status
                    .tps
                    .filter(|_| on)
                    .map_or_else(dash, |v| format!("{v:.1}")),
                "TPS · 20 is full speed",
            ))
            .child(tile(
                status
                    .mspt
                    .filter(|_| on)
                    .map_or_else(dash, |v| format!("{v:.1} ms")),
                "MSPT · tick time",
            ))
            .child(tile(
                status
                    .ram_bytes
                    .filter(|_| on)
                    .map_or_else(dash, |b| format!("{:.2} GB", b as f64 / 1e9)),
                "RAM",
            ))
    }

    pub(super) fn overview_tab(&mut self, status: &Status, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let port = self.servers.shown_u64("server", "port").unwrap_or(25565);
        let lan = servers::lan_address();
        let address = match lan {
            Some(ip) if port == 25565 => ip.to_string(),
            Some(ip) => format!("{ip}:{port}"),
            None => format!("localhost:{port}"),
        };
        let copied = self
            .servers
            .copied
            .is_some_and(|at| at.elapsed() < Duration::from_secs(2));
        let copy_text = address.clone();
        let address_plate = plate(&t)
            .flex()
            .flex_col()
            .gap(px(10.))
            .p(px(20.))
            .child(caps(tr("Address on this network")).text_color(t.muted))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .child(
                        text(theme::TITLE)
                            .font_family(theme::MONO)
                            .text_color(t.ink)
                            .child(address),
                    )
                    .child(
                        button(
                            "address-copy",
                            if copied { "Copied" } else { "Copy" },
                            Kind::Secondary,
                            &t,
                        )
                        .bg(t.plate)
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            copy_to_clipboard(cx, gpui::ClipboardItem::new_string(
                                copy_text.clone(),
                            ));
                            this.servers.copied = Some(Instant::now());
                            cx.notify();
                        })),
                    ),
            )
            .child(text(theme::CAPTION).text_color(t.ink_soft).child(tr(
                "Friends on the same Wi-Fi: Multiplayer, Add Server, then paste this address.",
            )))
            .child(text(theme::CAPTION).text_color(t.muted).child(trf(
                "Friends elsewhere can't reach it as it is: use Tailscale (free, nothing to change on your router, only people you invite), or forward TCP port {port} on your router to this computer.",
                &[("port", &port.to_string())],
            )));
        let mut tab = div().flex().flex_col().gap(px(20.)).child(address_plate);
        if !status.players.is_empty() {
            let mut row = div().flex().flex_wrap().gap(px(16.));
            for p in status.players.clone() {
                row = row.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(self.head(&p.uuid, 20., self.head_radius(20.)))
                        .child(text(theme::UI).text_color(t.ink).child(p.name.clone())),
                );
            }
            tab = tab.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(caps(tr("Online now")).text_color(t.muted))
                    .child(row),
            );
        }
        tab.child(self.router_and_internet_panel(port as u16, cx))
            .child(self.server_console(status.running(), cx))
    }

    pub(super) fn server_console(&mut self, running: bool, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let lines: Vec<Div> = self
            .servers
            .log
            .iter()
            .map(|l| {
                div()
                    .when(l.starts_with("> "), |d| d.text_color(t.accent))
                    .child(l.clone())
            })
            .collect();
        let empty = self.servers.log.is_empty();
        let log = div()
            .id("server-console")
            .h(px(240.))
            .px(px(20.))
            .py(px(12.))
            .overflow_y_scroll()
            .font_family(theme::MONO)
            .text_size(px(theme::CAPTION.px))
            .line_height(px(19.))
            .text_color(t.ink_soft)
            .when(empty, |d| {
                d.child(div().text_color(t.muted).child(if running {
                    tr("Waiting for the server's log…")
                } else {
                    tr("The server's log shows here while it runs.")
                }))
            })
            .children(lines);
        let log = self.servers.console_scroll.wrap(log, &t);
        let input = if running {
            self.field(
                Field::Command,
                "Type a command: say Hello, time set day, gamemode creative Alex…",
                520.,
                cx,
            )
            .flex_1()
            .bg(t.plate_soft)
            .font_family(theme::MONO)
            .text_size(px(theme::CAPTION.px))
            .into_any_element()
        } else {
            div()
                .px(px(12.))
                .h(px(theme::FIELD))
                .flex()
                .items_center()
                .text_size(px(theme::CAPTION.px))
                .text_color(t.muted)
                .child(tr("Start the server to type commands"))
                .into_any_element()
        };
        plate(&t)
            .flex()
            .flex_col()
            .cut_straight()
            .child(
                div()
                    .flex()
                    .items_center()
                    .h(px(40.))
                    .px(px(20.))
                    .child(caps(tr("Console")).text_color(t.muted)),
            )
            .child(log)
            .child(
                div()
                    .flex()
                    .items_center()
                    .px(px(8.))
                    .py(px(4.))
                    .child(div().text_color(t.accent).ml(px(12.)).child("›"))
                    .child(input),
            )
    }

    pub(super) fn players_tab(
        &mut self,
        dir: &Path,
        status: &Status,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        // The glass look draws no rules between rows, as the mockup.
        let running = status.running();
        let idle = self.servers.busy.is_none();
        let ops = servers::names(dir, "ops.json");
        let whitelist = servers::entries(dir, "whitelist.json");
        let banned = servers::names(dir, "banned-players.json");
        let is_op = |n: &str| ops.iter().any(|o| o.eq_ignore_ascii_case(n));
        let mut tab = div().flex().flex_col().gap(px(28.));
        // The glass look's rows are the mockup's: 28 px heads, the name in 14 px medium, its
        // note in 13 px.
        let glass = t.glass;
        let head = if glass { 28. } else { 24. };
        let person = move |name: String| {
            text(theme::UI)
                .text_color(t.ink)
                .when(glass, |d| d.font_weight(FontWeight::MEDIUM))
                .child(name)
        };
        let person_note = move |note: String| {
            text(theme::CAPTION)
                .text_color(t.muted)
                .when(glass, |d| d.text_size(px(13.)))
                .child(note)
        };

        // Online now.
        let mut online = div().flex().flex_col();
        for (i, p) in status.players.clone().into_iter().enumerate() {
            let op = is_op(&p.name);
            let (n1, n2, n3) = (p.name.clone(), p.name.clone(), p.name.clone());
            let actions = div()
                .flex()
                .gap(px(2.))
                .child(self.small(
                    SharedString::from(format!("online-op-{i}")),
                    if op {
                        "Remove operator"
                    } else {
                        "Make operator"
                    },
                    idle,
                    cx,
                    move |this| {
                        let verb = if op { "deop" } else { "op" };
                        this.server_command("Changing operators", vec![verb.into(), n1.clone()]);
                    },
                ))
                .child(self.small(
                    SharedString::from(format!("online-kick-{i}")),
                    "Kick",
                    running,
                    cx,
                    move |this| this.api_command(format!("kick {n2}")),
                ))
                .child(self.small(
                    SharedString::from(format!("online-ban-{i}")),
                    "Ban",
                    running,
                    cx,
                    move |this| this.api_command(format!("ban {n3}")),
                ));
            let ping = p
                .ping
                .map(|ms| trf("{ms} ms ping", &[("ms", &ms.to_string())]));
            let about = match (op, ping) {
                (true, Some(ping)) => Some(trf("Operator · {ping}", &[("ping", &ping)])),
                (true, None) => Some(tr("Operator").to_string()),
                (false, ping) => ping,
            };
            online = online.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(14.))
                    .min_h(px(theme::ROW))
                    .py(px(8.))
                    .when(glass, |d| d.min_h(px(0.)).py(px(5.)))
                    .child(self.head(&p.uuid, head, self.head_radius(head)))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .child(person(p.name.clone()))
                            .children(about.map(person_note)),
                    )
                    .child(actions),
            );
        }
        tab = tab.child(
            div()
                .flex()
                .flex_col()
                .gap(px(10.))
                .child(self.tab_heading(trf(
                    "Online now ({count})",
                    &[("count", &status.players.len().to_string())],
                )))
                .child(if status.players.is_empty() {
                    text(theme::UI)
                        .text_color(t.muted)
                        .child(if running {
                            tr("Nobody is playing right now.")
                        } else {
                            tr("The server is stopped.")
                        })
                        .into_any_element()
                } else {
                    online.into_any_element()
                }),
        );

        // Who may join.
        let friends_only = self
            .servers
            .shown_bool("server", "whitelist")
            .unwrap_or(true);
        let toggle = switch("friends-only", friends_only, &t).on_click(cx.listener(
            move |this, _: &ClickEvent, _, cx| {
                this.set_setting("server.whitelist", (!friends_only).to_string());
                cx.notify();
            },
        ));
        let add = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(self.field(Field::AddPlayer, tr("A player's name"), 240., cx))
            .child({
                let b = button("player-add", "Let in", Kind::Secondary, &t);
                if idle {
                    b.on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.add_player();
                        cx.notify();
                    }))
                } else {
                    disabled(b)
                }
            });
        let mut people: Vec<(String, String)> = whitelist.clone();
        for op in &ops {
            if !people.iter().any(|(n, _)| n.eq_ignore_ascii_case(op)) {
                people.push((op.clone(), String::new()));
            }
        }
        let mut allowed = div().flex().flex_col();
        for (i, (name, uuid)) in people.into_iter().enumerate() {
            let op = is_op(&name);
            let listed = whitelist.iter().any(|(n, _)| n == &name);
            let (n1, n2) = (name.clone(), name.clone());
            let mut actions = div().flex().gap(px(2.)).child(self.small(
                SharedString::from(format!("allowed-op-{i}")),
                if op {
                    "Remove operator"
                } else {
                    "Make operator"
                },
                idle,
                cx,
                move |this| {
                    let verb = if op { "deop" } else { "op" };
                    this.server_command("Changing operators", vec![verb.into(), n1.clone()]);
                },
            ));
            if listed {
                actions = actions.child(self.small(
                    SharedString::from(format!("allowed-remove-{i}")),
                    "Remove",
                    idle,
                    cx,
                    move |this| {
                        this.server_command(
                            "Updating the list",
                            vec!["whitelist".into(), "remove".into(), n2.clone()],
                        );
                    },
                ));
            }
            let face = if uuid.is_empty() {
                div().size(px(head)).flex_none()
            } else {
                self.head(&uuid, head, self.head_radius(head))
            };
            let about = match (op, listed) {
                (true, true) => Some(tr("Operator: can run every command")),
                (true, false) => Some(tr("Operator (not on the list: can join anyway)")),
                _ => None,
            };
            allowed = allowed.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(14.))
                    .min_h(px(theme::ROW))
                    .py(px(8.))
                    .when(glass, |d| d.min_h(px(0.)).py(px(5.)))
                    .child(face)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .child(person(name.clone()))
                            .children(about.map(|a| person_note(a.to_string()))),
                    )
                    .child(actions),
            );
        }
        tab = tab.child(
            div()
                .flex()
                .flex_col()
                .gap(px(14.))
                .child(self.tab_heading(tr("Who may join")))
                .child(
                    self.toggle_row(
                        "Friends only",
                        if friends_only {
                            tr("On: only the players below can join.")
                        } else {
                            tr("Off: anyone who has the address can join.")
                        }
                        .into(),
                        toggle,
                    ),
                )
                .child(add)
                .children(self.servers.invalid.and_then(|(f, e)| {
                    (f == Field::AddPlayer)
                        .then(|| text(theme::CAPTION).text_color(t.danger).child(tr(e)))
                }))
                .child(allowed),
        );

        // Banned.
        if !banned.is_empty() {
            let mut list = div().flex().flex_col();
            for (i, name) in banned.into_iter().enumerate() {
                let n = name.clone();
                list = list.child(
                    self.list_row(
                        None,
                        name,
                        None,
                        Some(
                            self.small(
                                SharedString::from(format!("unban-{i}")),
                                "Unban",
                                running,
                                cx,
                                move |this| this.api_command(format!("pardon {n}")),
                            )
                            .into_any_element(),
                        ),
                    ),
                );
            }
            tab = tab.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(self.tab_heading(tr("Banned")))
                    .when(!running, |d| {
                        d.child(
                            text(theme::CAPTION)
                                .text_color(t.muted)
                                .child(tr("Start the server to unban someone.")),
                        )
                    })
                    .child(list),
            );
        }
        tab
    }
}
