use super::*;

impl Launcher {
    // ----- Background work ------------------------------------------------------------------

    /// Runs `job` on a thread with the page busy; its lines and result arrive as events.
    pub(super) fn server_job(
        &mut self,
        label: impl Into<String>,
        job: impl FnOnce(&dyn Fn(String)) -> Result<String, Problem> + Send + 'static,
    ) {
        if self.servers.busy.is_some() {
            return;
        }
        self.servers.busy = Some(label.into());
        self.servers.job_log.clear();
        self.servers.problem = None;
        self.servers.sync.problem_from_settings = false;
        self.servers.note = None;
        let tx = self.servers.tx.clone();
        std::thread::spawn(move || {
            let lines = tx.clone();
            let log = move |l: String| {
                let _ = lines.send(Event::Line(l));
            };
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| job(&log)))
                .unwrap_or_else(|panic| {
                    let error = (panic.downcast_ref::<&str>().map(|s| s.to_string()))
                        .or_else(|| panic.downcast_ref::<String>().cloned())
                        .unwrap_or_default();
                    Err(Problem::plain(trf(
                        "Could not run {program}: {error}",
                        &[("program", "horizon-server"), ("error", &error)],
                    )))
                });
            let _ = tx.send(Event::Done(result));
        });
    }

    /// `horizon-server <args>` on the open server, as a job.
    pub(super) fn server_command(&mut self, label: &str, args: Vec<String>) {
        let Some(dir) = self.servers.open.clone() else {
            return;
        };
        let tx = self.tx.clone();
        self.server_job(label.to_string(), move |log| {
            let args: Vec<&str> = args.iter().map(String::as_str).collect();
            let result = match args.first().copied() {
                Some("start" | "restart") => {
                    if args[0] == "start" {
                        log(tr("A new world takes a minute the first time").into());
                    }
                    run_managed_server(&tx, &dir, &args, log)
                }
                _ => servers::run_streamed(&dir, &args, log),
            };
            result.map(|_| String::new())
        });
    }

    /// Reads the open server's settings, backups and service state again.
    pub(crate) fn load_details(&mut self) {
        let Some((dir, seq)) = self.servers.begin_details_load() else {
            return;
        };
        let tx = self.servers.tx.clone();
        std::thread::spawn(move || {
            let config = servers::config(&dir);
            let backups = servers::backups(&dir).unwrap_or_default();
            let service = servers::service_installed(&dir);
            let _ = tx.send(Event::Details {
                dir,
                seq,
                config,
                backups,
                service,
            });
        });
    }

    pub(crate) fn open_server(&mut self, dir: PathBuf) {
        if self.servers.open.as_ref() == Some(&dir) {
            return;
        }
        let s = &mut self.servers;
        s.open = Some(dir);
        // Its settings may have changed while it was open.
        s.modes.clear();
        s.tab = Tab::Overview;
        s.config = None;
        s.reset_settings_state();
        s.backups.clear();
        s.service = None;
        s.update = None;
        s.set_pvp(None);
        s.problem = None;
        s.note = None;
        s.confirm_restore = None;
        s.confirm_delete = false;
        s.texts.remove(&Field::DeleteServer);
        s.texts.remove(&Field::Motd);
        s.texts.remove(&Field::Port);
        s.texts.remove(&Field::BackupPath);
        for (field, _) in SERVER_LAUNCH {
            s.texts.remove(&field);
        }
        s.invalid = None;
        s.polled = None;
        self.load_details();
    }

    /// Called with the launcher's other work: what the background sent, and the next status poll.
    pub(crate) fn servers_tick(&mut self) -> bool {
        // The glass page shows how friends reach the server beside it, whatever the tab.
        let overview = self.page == Page::Servers
            && self.servers.open.is_some()
            && (self.servers.tab == Tab::Overview || self.theme.glass);
        let mut changed = self.internet_tick(overview);
        while let Ok(event) = self.servers.rx.try_recv() {
            changed |= self.servers_event_and_ports(event);
        }
        if self.page != Page::Servers {
            // Dropping the sender lets any outstanding poll report back before the worker exits.
            self.servers.poll_worker = None;
            return changed;
        }
        if self.servers.polling || !self.servers.loaded {
            return changed;
        }
        let every = if self.servers.open.is_some() {
            POLL_OPEN
        } else {
            POLL_LIST
        };
        if self.servers.polled.is_some_and(|at| at.elapsed() < every) {
            return changed;
        }
        self.servers.polled = Some(Instant::now());
        let s = &mut self.servers;
        let poll = match s.open.clone() {
            Some(dir) => {
                let seq = s.begin_poll();
                let since = if s.log_dir.as_ref() == Some(&dir) {
                    s.log_next
                } else {
                    0
                };
                ServerPoll::Open { dir, seq, since }
            }
            None => ServerPoll::List(s.list.iter().map(|e| e.dir.clone()).collect()),
        };
        let worker = s
            .poll_worker
            .get_or_insert_with(|| ServerPoll::worker(s.tx.clone()));
        s.polling = worker.send(poll).is_ok();
        if !s.polling {
            s.poll_worker = None;
        }
        changed
    }

    pub(crate) fn servers_event(&mut self, event: Event) -> bool {
        let s = &mut self.servers;
        match event {
            Event::Polled {
                dir,
                seq,
                status,
                logs,
            } => {
                let (mut changed, read_pvp) = s.on_polled(dir, seq, *status, logs);
                if read_pvp {
                    self.read_pvp(seq);
                    changed = true;
                }
                changed
            }
            Event::Statuses(all) => {
                s.polling = false;
                let mut changed = false;
                for (dir, status) in all {
                    if s.statuses.get(&dir) != Some(&status) {
                        s.statuses.insert(dir, status);
                        changed = true;
                    }
                }
                changed
            }
            Event::Line(line) => {
                s.job_log.push_back(line);
                while s.job_log.len() > 6 {
                    s.job_log.pop_front();
                }
                true
            }
            Event::Done(result) => {
                s.busy = None;
                s.polled = None;
                match result {
                    Ok(note) if !note.is_empty() => s.note = Some(note),
                    Ok(_) => {}
                    Err(p) => s.set_problem(p),
                }
                self.load_details();
                true
            }
            Event::Created(result) => {
                s.creating = false;
                match result {
                    Ok(entry) => {
                        s.create = None;
                        s.list = servers::list();
                        s.modes.clear();
                        s.modes.clear();
                        self.open_server(entry.dir.clone());
                        self.servers.note = Some(format!(
                            "{} is ready. Press Start, then give your friends the address below.",
                            entry.name
                        ));
                    }
                    Err(p) => s.set_problem(p),
                }
                true
            }
            Event::Details {
                dir,
                seq,
                config,
                backups,
                service,
            } => s.on_details(&dir, seq, config, backups, service),
            Event::Deleted { dir, result } => {
                s.busy = None;
                s.confirm_delete = false;
                s.list = servers::list();
                s.modes.clear();
                s.statuses.remove(&dir);
                STARTED_HERE
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .retain(|started| started != &dir);
                if !s.list.iter().any(|entry| entry.dir == dir) {
                    s.open = None;
                    self.side_servers = s.list.clone();
                }
                match result {
                    Ok(()) => s.note = Some("Server moved to the trash.".into()),
                    Err(e) => s.set_problem(Problem::plain(e)),
                }
                true
            }
            Event::Applied {
                dir,
                batch_id,
                result,
            } => match s.on_applied(&dir, batch_id, result) {
                ApplyFollowup::None => false,
                ApplyFollowup::ApplyNext => {
                    self.apply_settings();
                    true
                }
                ApplyFollowup::ReloadDetails => {
                    self.load_details();
                    true
                }
            },
            Event::Pvp(dir, seq, on) => s.on_pvp(&dir, seq, on),
            Event::UpdateCheck(result) => {
                s.checking = false;
                match result {
                    Ok(v) => s.update = Some(v),
                    Err(p) => s.set_problem(p),
                }
                true
            }
            Event::Failed(e) => {
                s.set_problem(Problem::plain(e));
                true
            }
        }
    }

    /// The `pvp` game rule, asked of the running game (it's a rule of the world, not a setting).
    pub(super) fn read_pvp(&self, seq: u64) {
        let Some(dir) = self.servers.open.clone() else {
            return;
        };
        let tx = self.servers.tx.clone();
        std::thread::spawn(move || {
            let on = servers::Api::open(&dir)
                .and_then(|a| a.command("gamerule pvp").ok())
                .and_then(|out| {
                    let text = out.join(" ");
                    let text = text.trim_end();
                    if text.ends_with("true") {
                        Some(true)
                    } else {
                        text.ends_with("false").then_some(false)
                    }
                });
            let _ = tx.send(Event::Pvp(dir, seq, on));
        });
    }

    /// Queues a setting for `horizon-server config set`; they go one batch at a time.
    pub(super) fn set_setting(&mut self, key: &str, value: String) {
        self.servers.queue_setting(key, value);
        if !self.servers.applying() {
            self.apply_settings();
        }
    }

    pub(super) fn apply_settings(&mut self) {
        let Some(batch) = self.servers.take_apply_batch() else {
            return;
        };
        let tx = self.servers.tx.clone();
        std::thread::spawn(move || {
            let pairs: Vec<(&str, String)> = batch
                .changes
                .iter()
                .map(|(k, v)| (k.as_str(), v.clone()))
                .collect();
            let result = servers::set_config(&batch.dir, &pairs);
            let _ = tx.send(Event::Applied {
                dir: batch.dir,
                batch_id: batch.id,
                result,
            });
        });
    }

    /// A command for the running game, through the control API; its answer shows in the console.
    pub(super) fn api_command(&mut self, line: String) {
        let Some(dir) = self.servers.open.clone() else {
            return;
        };
        let tx = self.servers.tx.clone();
        self.servers.log.push_back(format!("> {line}"));
        self.servers.console_scroll.handle.scroll_to_bottom();
        std::thread::spawn(move || {
            let result = servers::Api::open(&dir)
                .ok_or_else(|| "The server isn't running.".to_string())
                .and_then(|a| a.command(&line));
            if let Err(e) = result {
                let _ = tx.send(Event::Failed(e));
            }
        });
    }

    pub(super) fn start_server(&mut self) {
        let Some(dir) = self.servers.open.clone() else {
            return;
        };
        STARTED_HERE
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(dir.clone());
        self.servers.restart_needed.clear();
        let tx = self.tx.clone();
        self.server_job("Starting", move |log| {
            if let Some(api) = servers::Api::open(&dir) {
                if let Ok(status) = api.call("GET", "/api/v1/status", None) {
                    if status["phase"] == "stopped"
                        && api.call("POST", "/api/v1/start", None).is_ok()
                    {
                        return Ok(String::new());
                    }
                }
            }
            log("A new world takes a minute the first time".into());
            run_managed_server(&tx, &dir, &["start"], log).map(|_| String::new())
        });
    }

    pub(super) fn stop_server(&mut self) {
        let Some(dir) = self.servers.open.clone() else {
            return;
        };
        self.server_job("Stopping", move |log| {
            // The running server's API first; when it can't be reached or refuses, the CLI,
            // whose error is the job's.
            let via_api = servers::Api::open(&dir)
                .is_some_and(|api| api.call("POST", "/api/v1/stop", None).is_ok());
            if via_api {
                return Ok(String::new());
            }
            servers::run_streamed(&dir, &["stop"], log).map(|_| String::new())
        });
    }

    pub(super) fn restart_server(&mut self) {
        let Some(dir) = self.servers.open.clone() else {
            return;
        };
        let tx = self.tx.clone();
        self.server_job("Restarting", move |log| {
            // The running server's API first; when it can't be reached or refuses, the CLI,
            // whose error is the job's.
            let via_api = servers::Api::open(&dir)
                .is_some_and(|api| api.call("POST", "/api/v1/restart", None).is_ok());
            if via_api {
                return Ok(String::new());
            }
            run_managed_server(&tx, &dir, &["restart"], log).map(|_| String::new())
        });
    }

    pub(super) fn fix(&mut self, fix: Fix, cx: &mut Context<Self>) {
        if matches!(fix, Fix::Prepare(_)) && self.servers.setup_busy() {
            return;
        }
        self.servers.problem = None;
        match fix {
            Fix::UsePort(port) => {
                self.set_setting("server.port", port.to_string());
                self.servers.texts.remove(&Field::Port);
                self.servers.note = Some(format!(
                    "The server now uses port {port}. Press Start again."
                ));
            }
            Fix::Prepare(version) => match version.or_else(|| self.selected().cloned()) {
                Some(tag) if backend::check_prepared(&tag) => {
                    self.server_job("Copying the game files", move |log| {
                        log(format!("Copying the game files prepared for Horizon {tag}"));
                        servers::set_up(&tag)
                            .map(|_| "The game files are ready. Press Start again.".to_string())
                    });
                }
                version => {
                    self.servers.create = None;
                    self.go(Page::Play);
                    if let Some(tag) = version {
                        self.prepare_version(tag, backend::MinecraftFrom::Install);
                    }
                }
            },
            Fix::AgreeEula => {
                if let Some(c) = &mut self.servers.create {
                    c.eula = true;
                    c.eula_missing = false;
                } else if let Some(dir) = &self.servers.open {
                    if let Err(e) = backend::agree_eula(dir) {
                        self.servers.set_problem(Problem::plain(e));
                    }
                }
            }
            Fix::ShowLog => {
                self.servers.tab = Tab::Overview;
                if let Some(dir) = &self.servers.open {
                    crate::glass_toast::open(cx, &dir.join("logs"));
                }
            }
        }
    }

    // ----- Creating -------------------------------------------------------------------------

    pub(crate) fn open_create(&mut self, cx: &mut Context<Self>) {
        self.focus_handle(Field::Name, cx);
        self.servers.focus_soon = Some(Field::Name);
        let worlds = servers::player_worlds();
        let name = if self.servers.list.is_empty() {
            "My server".to_string()
        } else {
            format!("Server {}", self.servers.list.len() + 1)
        };
        // The glass dialog starts with an empty name (its placeholder says the default) and the
        // player as the first friend.
        let glass = self.theme.glass;
        let own = own_name(&self.accounts).unwrap_or_default();
        self.servers
            .text(Field::Name)
            .set(if glass { String::new() } else { name });
        self.servers.selected = (!glass).then_some(Field::Name);
        self.servers.text(Field::Seed).set(String::new());
        self.servers
            .text(Field::Players)
            .set(if glass { String::new() } else { own.clone() });
        let friends = if glass && !own.is_empty() {
            vec![own]
        } else {
            Vec::new()
        };
        let details = if glass {
            horizon_launcher::worlds::list(&backend::game_home())
                .into_iter()
                .map(|w| {
                    let line = format!("Horizon · {} · {}", tr(w.mode), bytes(w.size));
                    (w.path, (w.name, line))
                })
                .collect()
        } else {
            Default::default()
        };
        // Decoding and shrinking each world's picture reads a file of up to 4096 px a side, so a
        // long saves folder is done off the UI thread; the rows show their pictures when it ends.
        if glass {
            let folders: Vec<PathBuf> = worlds.iter().map(|(_, path)| path.clone()).collect();
            let task = cx.background_executor().spawn(async move {
                let icons = worlds_page::icons(folders.iter().map(PathBuf::as_path));
                (folders, icons)
            });
            cx.spawn(async move |this, cx| {
                let (folders, icons) = task.await;
                let _ = this.update(cx, |this, cx| {
                    // A dialog opened again meanwhile takes these pictures only when it lists
                    // the same worlds, whose pictures they are.
                    let Some(create) = &mut this.servers.create else {
                        return;
                    };
                    if create
                        .worlds
                        .iter()
                        .map(|(_, path)| path)
                        .eq(folders.iter())
                    {
                        create.icons = icons;
                        cx.notify();
                    }
                });
            })
            .detach();
        }
        self.servers.problem = None;
        self.servers.create_scroll = Scrollbar::default();
        self.servers.create = Some(Create {
            new_world: true,
            copy: worlds.first().map(|w| w.1.clone()),
            worlds,
            mode: "survival",
            difficulty: "normal",
            max_players: 10,
            friends_only: true,
            check_accounts: true,
            eula: false,
            eula_missing: false,
            friends,
            details,
            icons: HashMap::new(),
        });
    }

    pub(super) fn create_server(&mut self) {
        if self.servers.setup_busy() {
            return;
        }
        let Some(c) = &mut self.servers.create else {
            return;
        };
        if !c.eula {
            c.eula_missing = true;
            return;
        }
        let Some(c) = self.servers.create.as_ref() else {
            return;
        };
        let world = match (&c.copy, c.new_world) {
            (Some(dir), false) => World::Copy(dir.clone()),
            _ => World::New {
                seed: self.servers.value(Field::Seed).to_string(),
            },
        };
        let mut players = c.friends.clone();
        for p in self.servers.value(Field::Players).split([',', ' ']) {
            if !p.is_empty() && !players.iter().any(|q| q == p) {
                players.push(p.to_string());
            }
        }
        let name = self.servers.value(Field::Name).trim().to_string();
        let spec = NewServer {
            name: if !name.is_empty() {
                name
            } else if self.servers.list.is_empty() {
                "My server".into()
            } else {
                format!("Server {}", self.servers.list.len() + 1)
            },
            world,
            game_mode: c.mode.into(),
            difficulty: c.difficulty.into(),
            max_players: c.max_players,
            friends_only: c.friends_only,
            check_accounts: c.check_accounts,
            players,
            eula: c.eula,
        };
        let tag = self.selected().cloned();
        let tx = self.servers.tx.clone();
        self.servers.creating = true;
        self.servers.problem = None;
        self.servers.job_log.clear();
        std::thread::spawn(move || {
            let lines = tx.clone();
            let log = move |l: String| {
                let _ = lines.send(Event::Line(l));
            };
            let _ = tx.send(Event::Created(servers::create(&spec, tag.as_deref(), &log)));
        });
    }

    // ----- Building blocks ------------------------------------------------------------------

    pub(super) fn focus_handle(&mut self, f: Field, cx: &mut Context<Self>) -> FocusHandle {
        self.servers
            .focus
            .entry(f)
            .or_insert_with(|| cx.focus_handle().tab_index(0).tab_stop(true))
            .clone()
    }

    /// A one-line text field: typing, paste, Backspace, Enter to confirm, Escape, Tab to the next.
    pub(crate) fn field(
        &mut self,
        f: Field,
        placeholder: &'static str,
        width: f32,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let t = self.theme;
        let handle = self.focus_handle(f, cx);
        let focused = self.servers.focused == Some(f);
        let selected = focused && self.servers.selected == Some(f);
        let invalid = self.servers.invalid.is_some_and(|(g, _)| g == f);
        self.servers.text(f).show(((width - 24.) / 7.5) as usize);
        // Home's Add server line is in the glass look already; the other fields follow with
        // their pages.
        // The dark appearance draws every field in the glass look.
        let glass = t.glass;
        let base = if glass {
            // The mods filter and the log search sit by buttons: the mockup's small `FIELD`, as
            // tall as they are.
            crate::glass_ui::field(focused, invalid)
                .when(
                    matches!(
                        f,
                        Field::InstanceModsFilter
                            | Field::ConsoleSearch
                            | Field::WardrobeSearch
                            | Field::Motd
                            | Field::Port
                            | Field::BackupPath
                            | Field::ServerBefore
                            | Field::ServerWrapper
                            | Field::ServerAfter
                            | Field::ServerEnv
                            | Field::Token
                            | Field::AddPlayer
                            | Field::DeleteServer
                    ),
                    |d| d.h(px(36.)).px(px(12.)).rounded(px(radius::CONTROL)),
                )
                // The instance dialog's are the large `FIELD_LG`: 48 px, 15 px text, white at 6 %,
                // 10 % while typed in.
                .when(
                    !invalid
                        && matches!(
                            f,
                            Field::InstanceName
                                | Field::InstanceGroup
                                | Field::InstanceVersion
                                | Field::Name
                                | Field::Seed
                        ),
                    |d| {
                        d.h(px(48.))
                            .text_size(px(15.))
                            .bg(crate::glass_ui::white(if focused { 0.1 } else { 0.06 }))
                    },
                )
                // The accent's hex: `h-9 w-[96px] rounded-[10px] px-3 text-[13px] font-medium`.
                .when(f == Field::AccentHex, |d| {
                    d.h(px(36.))
                        .px(px(12.))
                        .rounded(px(radius::CONTROL))
                        .text_size(px(13.))
                        .font_weight(FontWeight::MEDIUM)
                })
                // The friend field sits in its chip, on the chip's fill.
                .when(matches!(f, Field::Players | Field::OfflineName), |d| {
                    d.h_full().px(px(14.)).bg(gpui::transparent_black())
                })
                // The server's command line: the field is the line's middle, on its fill, in mono.
                .when(f == Field::Command, |d| {
                    d.h_full()
                        .px_0()
                        .rounded_none()
                        .bg(gpui::transparent_black())
                        .font_family(theme::MONO)
                        .text_size(px(13.))
                })
        } else {
            div()
                .flex()
                .items_center()
                .h(px(theme::FIELD))
                .px(px(12.))
                .overflow_hidden()
                .rounded(px(theme::RADIUS))
                .bg(if invalid {
                    t.danger.opacity(0.14)
                } else if focused {
                    t.accent.opacity(0.12)
                } else {
                    t.surface
                })
                .text_size(px(theme::UI.px))
        };
        let field = base
            .id(SharedString::from(format!("field-{f:?}")))
            .track_focus(&handle)
            .child(crate::pad_nav::field(&handle))
            .w(px(width))
            .cursor_text()
            .child(line_edit::content(
                self.servers.text(f),
                &t,
                focused,
                selected,
                f == Field::Token,
                placeholder,
            ))
            .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                // A click puts the caret in: the suggestion is no longer selected.
                if matches!(ev, ClickEvent::Mouse(_)) {
                    this.servers.selected = None;
                }
                if let Some(h) = this.servers.focus.get(&f) {
                    window.focus(h, cx);
                }
                cx.notify();
            }))
            .on_key_down(cx.listener(move |this, ev: &KeyDownEvent, window, cx| {
                if ev.keystroke.key != "enter" && this.servers.invalid.is_some_and(|(g, _)| g == f)
                {
                    this.servers.invalid = None;
                }
                // A suggestion is selected: what's typed or pasted replaces it.
                let selected = this.servers.selected.take() == Some(f);
                if selected {
                    this.servers.text(f).select_all();
                }
                match line_edit::handle(this.servers.text(f), ev, cx) {
                    Key::Enter if matches!(f, Field::InstanceName | Field::InstanceGroup) => {
                        this.save_instance(cx)
                    }
                    Key::Enter => this.field_enter(f),
                    Key::Escape => {
                        this.servers.confirm_delete = false;
                        if this.servers.create.is_some() && !this.servers.creating {
                            this.servers.create = None;
                        }
                        this.instance_escape();
                        window.blur(cx);
                    }
                    // Tab and the rest go on to the window: Tab moves the focus.
                    Key::Pass => return,
                    _ => {}
                }
                cx.stop_propagation();
                cx.notify();
            }));
        line_edit::mouse(field, cx, move |this| this.servers.text(f))
    }

    /// Escape closes the Create dialog. Whether it did.
    pub(crate) fn servers_escape(&mut self) -> bool {
        if self.page == Page::Servers && self.servers.confirm_delete {
            self.servers.confirm_delete = false;
            return true;
        }
        if self.page != Page::Servers || self.servers.create.is_none() || self.servers.creating {
            return false;
        }
        self.servers.create = None;
        self.servers.problem = None;
        true
    }

    pub(super) fn field_enter(&mut self, f: Field) {
        match f {
            // The glass dialog's friend field adds the name typed.
            Field::Players if self.theme.glass => self.add_create_friend(),
            Field::Name | Field::Seed | Field::Players => self.create_server(),
            Field::Command => {
                let line = self.servers.text(Field::Command).take();
                let line = line.trim().trim_start_matches('/').to_string();
                if !line.is_empty() {
                    self.api_command(line);
                }
            }
            Field::AddPlayer => self.add_player(),
            Field::Motd => {
                let motd = self.servers.value(Field::Motd).trim().to_string();
                if motd.is_empty() {
                    self.servers
                        .set_problem(Problem::plain("Type the line players see under the name."));
                } else {
                    self.set_setting("server.motd", motd);
                }
            }
            Field::Port => self.save_port(),
            Field::BackupPath => self.save_backup_path(),
            Field::ServerBefore | Field::ServerWrapper | Field::ServerAfter | Field::ServerEnv => {
                let value = self.servers.value(f).trim().to_string();
                if let Some((_, key)) = SERVER_LAUNCH.iter().find(|(field, _)| *field == f) {
                    self.set_setting(&format!("launch.{key}"), value);
                }
            }
            Field::Token => self.save_token(),
            Field::Email => self.invite_friend(),
            Field::InstanceName
            | Field::InstanceGroup
            | Field::InstanceVersion
            | Field::InstanceModsFilter
            | Field::ConsoleSearch
            | Field::WardrobeSearch
            | Field::JavaArgs
            | Field::WindowWidth
            | Field::WindowHeight
            | Field::DeleteServer
            | Field::AccentHex => {}
            Field::PreLaunch | Field::Wrapper | Field::LaunchEnv | Field::PostExit => {
                self.save_launch()
            }
            Field::MemoryLimit => self.memory_enter(),
            Field::OfflineName => self.offline_name_enter(),
            Field::ShopGift => self.shop.find_soon = true,
            Field::ServerName | Field::ServerAddress => self.add_server(),
        }
    }

    pub(super) fn save_port(&mut self) {
        match self.servers.value(Field::Port).trim().parse::<u16>() {
            Ok(port) if port >= 1024 => self.set_setting("server.port", port.to_string()),
            _ => {
                self.servers.invalid = Some((
                    Field::Port,
                    "Use a number from 1024 to 65535 (25565 is Minecraft's own).",
                ))
            }
        }
    }

    pub(super) fn save_backup_path(&mut self) {
        let path = self.servers.value(Field::BackupPath).trim().to_string();
        if path.is_empty() {
            self.servers.invalid = Some((
                Field::BackupPath,
                "Type a folder for backups, like backups or /mnt/backups.",
            ));
        } else {
            self.servers.invalid = None;
            self.set_setting("backups.path", path);
        }
    }

    pub(super) fn add_player(&mut self) {
        let name = self.servers.value(Field::AddPlayer).trim().to_string();
        let valid = (3..=16).contains(&name.len())
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        if !valid {
            self.servers.invalid = Some((
                Field::AddPlayer,
                "A Minecraft name has 3 to 16 letters, digits or underscores.",
            ));
            return;
        }
        self.servers.text(Field::AddPlayer).set(String::new());
        self.server_command(
            &format!("Letting {name} in"),
            vec!["whitelist".into(), "add".into(), name],
        );
    }

    /// The corners of a face `size` px wide where the page sets none.
    pub(super) fn head_radius(&self, size: f32) -> f32 {
        if self.theme.glass {
            size / 4.
        } else {
            3.
        }
    }

    /// A player's face, from the default skin their UUID picks (the server knows no other).
    pub(crate) fn head(&mut self, uuid: &str, size: f32, r: f32) -> Div {
        let resources = servers::game_files(
            &servers::runtime_root(),
            horizon_platform::version::VERSION_ID,
        );
        let scale = self.scale;
        let face = self
            .servers
            .faces
            .entry(uuid.to_string())
            .or_insert_with(|| Face {
                pixels: heads::default_face(&resources, uuid),
                images: HashMap::new(),
            });
        let Face { pixels, images } = face;
        let image = pixels.as_ref().map(|pixels| {
            images
                .entry((size.to_bits(), scale.to_bits()))
                .or_insert_with(|| art::bake(pixels, 8, 8, size / 8., scale))
                .clone()
        });
        div()
            .flex_none()
            .size(px(size))
            .rounded(px(r))
            .bg(self.theme.plate)
            .children(image.map(|image| gpui::img(image).size(px(size)).rounded(px(r))))
    }

    /// A row's small button.
    pub(super) fn small(
        &self,
        id: impl Into<SharedString>,
        label: &'static str,
        enabled: bool,
        cx: &mut Context<Self>,
        action: impl Fn(&mut Self) + 'static,
    ) -> Stateful<Div> {
        let b = button(id, label, Kind::Ghost, &self.theme)
            .h(px(28.))
            .px(px(10.))
            .text_size(px(theme::CAPTION.px));
        if enabled {
            b.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                action(this);
                cx.notify();
            }))
        } else {
            disabled(b)
        }
    }
}
