//! Installing and removing builds, preparing and starting the game, and the accounts' sign-in.
use super::*;

impl Launcher {
    /// After a native crash with no report (`backend::native_crash_exit`): when the game's output
    /// ends while its Vulkan or OpenGL renderer started, a crash in the graphics driver
    /// (arismoko/horizon#746, #18291), switches the game to `backend::start_crash_fallback`
    /// when on Auto, or reports [`backend::StartCrashAction::Manual`] when the player chose the
    /// crashed API explicitly.
    pub(crate) fn start_crash_action(&self) -> Option<backend::StartCrashAction> {
        let game_home = backend::game_home();
        let run_home = self
            .client_home
            .clone()
            .unwrap_or_else(|| game_home.clone());
        let build = self.client_build.as_deref().unwrap_or_default();
        backend::start_crash_action(
            &self.prepare_log,
            std::env::consts::OS,
            &run_home,
            &game_home,
            build,
        )
    }

    /// The version Play starts. A Horizon instance with a missing pin has no playable build.
    pub(crate) fn selected(&self) -> Option<&String> {
        match self.selected_instance().filter(|i| i.java.is_none()) {
            Some(instance) => self.version_of(instance),
            None => self.launcher_version(),
        }
    }

    /// The launcher's default resolution for screens that need a Horizon build without an instance.
    pub(crate) fn launcher_version(&self) -> Option<&String> {
        let version = horizon_launcher::nightly::latest_for(
            instances::Channel::Nightly,
            &self.installed,
            self.settings.selected.as_deref(),
        )?;
        self.installed.iter().find(|tag| **tag == version)
    }

    /// Installs `release` for an instance made or edited to play it, after the install running
    /// now if there is one.
    pub(crate) fn install_for_instance(&mut self, release: Release) {
        self.queue_install(release, InstallSource::Instance);
    }

    pub(crate) fn install(&mut self, release: &Release) {
        if release.asset.is_none()
            || (self.installing.is_some()
                && !self.prepare_job.as_ref().is_some_and(|job| {
                    prepare_overlaps_install(
                        &job.tag,
                        &backend::prepared_in(&job.tag),
                        &release.tag,
                    )
                }))
            || self.removing.contains(&release.tag)
        {
            return;
        }
        let id = self
            .selected_instance()
            .map_or_else(|| instances::DEFAULT.into(), |i| i.id.clone());
        match instances::manual_install_target(id) {
            Ok(target) => self.queue_install(release.clone(), InstallSource::Manual(target)),
            Err(e) => self.record_install_error(release.tag.clone(), e),
        }
    }

    pub(super) fn queue_install(&mut self, release: Release, source: InstallSource) {
        let running = self.installing.as_ref().map(|(tag, _)| tag.as_str());
        enqueue_install(
            &mut self.install_queue,
            running,
            QueuedInstall { release, source },
        );
        self.start_next_install();
    }

    pub(super) fn start_next_install(&mut self) {
        if self.installing.is_some() || self.install_queue.is_empty() {
            return;
        }
        let preparing = self
            .prepare_job
            .as_ref()
            .map(|job| (job.tag.clone(), backend::prepared_in(&job.tag)));
        while let Some(QueuedInstall { release, source }) = take_next_install(
            &mut self.install_queue,
            &self.removing,
            preparing
                .as_ref()
                .map(|(tag, base)| (tag.as_str(), base.as_str())),
        ) {
            match source {
                InstallSource::Instance => {
                    // A different window may already have supplied an instance's queued build.
                    if backend::is_installed(&release.tag) {
                        if !self.installed.contains(&release.tag) {
                            self.refresh_installed();
                        }
                        self.stable_install
                            .take_if(|stable| stable.tag == release.tag);
                        continue;
                    }
                    self.instance_install = Some(release.tag.clone());
                }
                InstallSource::Update => self.update_install = Some(release.tag.clone()),
                InstallSource::Manual(target) => self.manual_install_for = Some(target),
            }
            self.start_install(release);
            break;
        }
    }

    fn start_install(&mut self, release: Release) {
        let tx = self.tx.clone();
        let tag = release.tag.clone();
        self.installing = Some((tag.clone(), 0.0));
        self.install_started = Some(Instant::now());
        self.bar = (0., 0.);
        clear_install_error_for(&mut self.install_error, &tag);
        let stable = self
            .stable_install
            .as_ref()
            .is_some_and(|r| r.tag == release.tag);
        std::thread::spawn(move || {
            let install = |r: &Release| {
                backend::install(r, |p| {
                    let _ = tx.send(Msg::Progress(r.tag.clone(), p));
                })
            };
            if !stable {
                let result = install(&release);
                let _ = tx.send(Msg::Installed(tag, result));
                return;
            }
            // Home's Stable update: one press, even when `nightly` moved on since the offer.
            let (done, result) = horizon_launcher::nightly::install_stable(
                release,
                backend::releases_from_network,
                |list, next| {
                    let _ = tx.send(Msg::ReleasesFromNetwork(list));
                    if let Some(next) = next {
                        let _ = tx.send(Msg::StableRetry(next.clone()));
                    }
                },
                |tag| backend::installed().iter().any(|t| t == tag),
                install,
            );
            let _ = tx.send(Msg::Installed(done.tag, result));
        });
    }

    /// Deletes an installed version on a background thread: a version is thousands of files and
    /// the window must keep drawing meanwhile. `Msg::Removed` ends it.
    pub(crate) fn remove(&mut self, tag: &str) {
        self.confirm_remove = None;
        let installing = self.installing.as_ref().map(|(t, _)| t.as_str());
        if !removable(
            &self.installed,
            installing,
            &self.removing,
            &self.instances_using(tag),
            tag,
        ) {
            return;
        }
        self.install_error = None;
        self.removing.push(tag.to_string());
        self.installed.retain(|t| t != tag);
        self.settings.keep_installed_selection(&self.installed);
        let (tag, tx) = (tag.to_string(), self.tx.clone());
        std::thread::spawn(move || {
            let result = backend::remove_version(&tag);
            let _ = tx.send(Msg::Removed(tag, result));
        });
    }

    /// Asks for a game program (or a zip holding one) and installs it as its own version on a
    /// thread: a version is thousands of files. `Msg::Imported` ends it.
    pub(crate) fn import_build(&mut self, cx: &mut Context<Self>) {
        if !self.can_import_build() {
            return;
        }
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(tr("Import").into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(mut paths))) = paths.await else {
                return;
            };
            let Some(path) = paths.pop() else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                // Another picker's import, or a removal, may have started meanwhile.
                this.start_build_import(path, false, cx);
            });
        })
        .detach();
    }
    /// Whether a build may be imported now. A removal still running could take
    /// the folder of the same program imported again; a build waiting for the
    /// player's answer is the one import at a time.
    pub(crate) fn can_import_build(&self) -> bool {
        !self.importing_build && self.pending_build_import.is_none() && self.removing.is_empty()
    }
    /// Asks the player to trust the build at `path` before it is imported
    /// ([`Self::build_import_consent`]), as the picker does. Separate from
    /// [`Self::import_build`] so a file dropped on the window asks the same
    /// question (`import_dropped`) without a picker. Does nothing when an import
    /// is already running or asked about.
    pub(crate) fn start_build_import(
        &mut self,
        path: std::path::PathBuf,
        dropped: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(instance) = self.selected_instance().cloned() else {
            return;
        };
        if !self.can_import_build() {
            return;
        }
        self.import_error = None;
        self.importing.note = None;
        self.active_build_import_route = Some(BuildImportRoute {
            origin: self.page,
            dropped,
        });
        self.build_import_origin = Some(self.page);
        self.build_import_dropped = dropped;
        self.pending_build_import = Some(PendingBuildImport { path, instance });
        cx.notify();
    }
    /// The player trusts the build asked about: imports it on a thread.
    /// `Msg::Imported` ends it. The only way the window imports a build.
    fn trust_build_import(&mut self, cx: &mut Context<Self>) {
        let Some(PendingBuildImport { path, instance }) = self.pending_build_import.take() else {
            return;
        };
        self.deferred_play_after_build = None;
        self.importing_build = true;
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(Msg::Imported(build_import::import_for(
                &path, None, &instance, true,
            )));
        });
        cx.notify();
    }
    /// Cancel and Escape: the build asked about is not imported.
    pub(crate) fn cancel_build_import(&mut self) {
        self.pending_build_import = None;
        self.active_build_import_route = None;
        self.clear_build_import_notice();
        self.resume_deferred_play_after_build();
    }

    fn resume_deferred_play_after_build(&mut self) {
        let Some((wanted, built)) = self.deferred_play_after_build.take() else {
            return;
        };
        if self
            .selected_instance()
            .is_some_and(|i| i.id == wanted && i.version.as_deref() == Some(built.as_str()))
        {
            self.play();
        }
    }

    pub(crate) fn clear_build_import_notice(&mut self) {
        self.build_import_origin = None;
        self.build_import_dropped = false;
    }
    /// The question before a picked or dropped build is imported: nothing signed
    /// it, so it runs with the player's rights only if they say they trust it,
    /// as `import-build --trust-unsigned` does.
    pub(crate) fn build_import_consent(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let path = self.pending_build_import.as_ref()?.path.clone();
        if !self.build_import_focus.contains_focused(window, cx) {
            window.focus(&self.build_import_focus, cx);
        }
        let t = self.theme;
        let file = path.display().to_string();
        Some(
            div()
                .track_focus(&self.build_import_focus)
                .tab_group()
                .tab_stop(false)
                .absolute()
                .inset_0()
                .occlude()
                .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                    let key = ev.keystroke.key.as_str();
                    if key == "escape" {
                        this.cancel_build_import();
                    } else if key == "tab" {
                        KEYBOARD.store(true, Ordering::Relaxed);
                        let shift = ev.keystroke.modifiers.shift;
                        let target = if shift {
                            if this.build_import_trust_focus.is_focused(window) {
                                &this.build_import_cancel_focus
                            } else {
                                &this.build_import_trust_focus
                            }
                        } else if this.build_import_cancel_focus.is_focused(window) {
                            &this.build_import_trust_focus
                        } else {
                            &this.build_import_cancel_focus
                        };
                        window.focus(target, cx);
                    } else {
                        return;
                    }
                    cx.stop_propagation();
                    cx.notify();
                }))
                .flex()
                .items_center()
                .justify_center()
                .bg(crate::glass_ui::scrim())
                .child(
                    if t.glass {
                        crate::glass_ui::dialog_plate(horizon_theme::glass::radius::MODAL)
                    } else {
                        plate(&t)
                            .bg(t.surface)
                            .rounded(px(16.))
                            .shadow_lg()
                    }
                    .w(px(520.))
                    .p(px(28.))
                    .flex()
                        .flex_col()
                        .gap(px(18.))
                        .child(
                            div()
                                .size(px(48.))
                                .rounded(px(12.))
                                .bg(t.warn.opacity(0.12))
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(crate::glass_ui::icon("information-circle", 26., t.warn)),
                        )
                        .child(
                            div()
                                .text_size(px(24.))
                                .font_weight(FontWeight::BOLD)
                                .child(tr("Import an unsigned build?")),
                        )
                        .child(div().font_weight(FontWeight::BOLD).child(file))
                        .child(tr("Nothing signed this program: Horizon can't check where it came from. It runs with your rights, so it can read and change your files. Import it only if you trust who built it."))
                        .child(
                            div()
                                .flex()
                                .justify_end()
                                .gap(px(12.))
                                .child(
                                    button(
                                        "build-import-cancel",
                                        tr("Cancel"),
                                        Kind::Secondary,
                                        &t,
                                    )
                                        .track_focus(&self.build_import_cancel_focus)
                                        .w(px(120.))
                                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                            this.cancel_build_import();
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    button(
                                        "build-import-trust",
                                        tr("Trust and import"),
                                        Kind::Primary,
                                        &t,
                                    )
                                    .track_focus(&self.build_import_trust_focus)
                                    .w(px(160.))
                                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                        this.trust_build_import(cx);
                                    })),
                                ),
                        ),
                ),
        )
    }

    /// Prepares the selected version, its Minecraft files from the player's install or, for an
    /// owner who asks, from Mojang.
    pub(crate) fn prepare(&mut self, from: backend::MinecraftFrom) {
        if let Some(tag) = self.selected().cloned() {
            self.prepare_version(tag, from);
        }
    }

    /// Whether `tag`, and the version whose files it prepares (a native build's base), are still
    /// installed. The window reads the list once and a player may delete `versions` while it is
    /// open: then the list is read again, the selection moves as after a removal, and Home says
    /// so with Reinstall, never the deleted folder's OS error.
    pub(crate) fn version_still_installed(&mut self, tag: &str) -> bool {
        let base = backend::prepared_in(tag);
        let Some((gone, installed)) = backend::gone(&[tag, &base]) else {
            return true;
        };
        self.installed = installed;
        if self.settings_save_error.is_none() {
            self.settings.selection_from(&Settings::load());
        }
        self.settings.keep_installed_selection(&self.installed);
        backend::forget_prepared();
        self.play_when_prepared = None;
        self.prepare_error = Some(backend::version_gone(&self.version_name(&gone)));
        self.prepare_fix = Some(PrepareFix::Reinstall(gone));
        false
    }

    /// Reinstall from the notice of a version that is gone: unless it is back (another launcher or
    /// the command line was only replacing it), then the list is read again and nothing else is
    /// done.
    pub(crate) fn reinstall(&mut self, release: &Release) {
        match backend::installed_again(&release.tag) {
            Some(installed) => {
                self.installed = installed;
                self.settings.keep_installed_selection(&self.installed);
                backend::forget_prepared();
            }
            None => self.install_for_instance(release.clone()),
        }
    }

    /// The game refused `tag`'s prepared resources: they are marked stale and prepared again,
    /// then `instance` (the run that crashed) starts once that ends well. False when the
    /// preparation didn't start (another job owns it, or the version is gone).
    pub(crate) fn prepare_again(&mut self, tag: String, instance: Option<String>) -> bool {
        // The same guard `prepare_version` starts under, before the manifest is touched:
        // an install of this version could still replace it, so a blocked recovery must
        // leave its prepared resources (and manifest) unchanged.
        if self.preparing
            || self.installing.as_ref().is_some_and(|(install, _)| {
                prepare_overlaps_install(&tag, &backend::prepared_in(&tag), install)
            })
        {
            return false;
        }
        let line = match backend::unprepare(&tag) {
            Ok(()) => format!(
                "Horizon launcher: the game refused the prepared resources of {tag}, so they are prepared again"
            ),
            Err(e) => format!("Horizon launcher: the prepared resources of {tag} weren't reset: {e}"),
        };
        eprintln!("{line}");
        // Starting a preparation clears the log: the line goes in after.
        let started = self.prepare_version(tag.clone(), backend::MinecraftFrom::Install);
        crate::console_page::keep_line(&mut self.prepare_log, &mut self.log_revision, line);
        if !started {
            return false;
        }
        self.crash = None;
        self.client_error = None;
        if let Some(instance) = instance {
            self.play_when_prepared = Some((tag, instance));
        }
        true
    }

    pub(super) fn prepare_and_play(&mut self) {
        if self.pending_build_import.is_some() || self.play_blocked_by_migration() {
            return;
        }
        let Some((tag, instance)) = self
            .selected()
            .cloned()
            .zip(self.selected_instance().map(|i| i.id.clone()))
        else {
            return;
        };
        self.client_error = None;
        if self.prepare_version(tag.clone(), backend::MinecraftFrom::Install) {
            self.play_when_prepared = Some((tag, instance));
        } else if !self.preparing && self.prepare_error.is_none() {
            self.client_error = Some(
                tr("Wait for the version's download to finish, then press Play again.").into(),
            );
        }
    }

    /// [`Self::prepare`] for `tag` rather than the selected version. False when it didn't start:
    /// another job owns the preparation or its files, or the version is gone.
    pub(crate) fn prepare_version(&mut self, tag: String, from: backend::MinecraftFrom) -> bool {
        if self.preparing
            || self.installing.as_ref().is_some_and(|(install, _)| {
                prepare_overlaps_install(&tag, &backend::prepared_in(&tag), install)
            })
            || !self.version_still_installed(&tag)
        {
            return false;
        }
        let minecraft = self
            .settings
            .minecraft_dir
            .clone()
            .unwrap_or_else(|| horizon_platform::prepare::artifacts::minecraft_dir(None));
        self.prepare_log.clear();
        self.prepare_error = None;
        self.prepare_fix = None;
        self.prepare_log
            .push_back("Checking Java and your Minecraft install".into());
        self.prepare_job = Some(backend::prepare_job::Preparation::start(
            tag,
            minecraft,
            from,
            self.tx.clone(),
        ));
        self.preparing = true;
        self.prepare_started = Some(Instant::now());
        self.download_seen = None;
        true
    }

    pub(super) fn cancel_preparation(&mut self) {
        if let Some(job) = &self.prepare_job {
            job.cancel();
            self.play_when_prepared = None;
            if self.native_prepare_first.is_some() {
                self.cancel_dependent_build(&backend::prepared_in(&job.tag));
            }
        }
    }

    pub(crate) fn play(&mut self) {
        if self.pending_build_import.is_some() {
            return;
        }
        self.deferred_play_after_build = None;
        let id = self
            .selected_instance()
            .map_or(instances::DEFAULT, |i| i.id.as_str());
        let instance = match instances::for_launch_id(id) {
            Ok(instance) => instance,
            Err(e) => {
                self.client_error = Some(e);
                return;
            }
        };
        if instance.java.is_some() {
            // Mojang's game: no Horizon version or preparation, only no game already running.
            // It joins a server; a friend's code and opening a world are Horizon's.
            self.joining = None;
            let server = self
                .quick_play
                .take()
                .filter(|(flag, _)| *flag == "--server")
                .map(|(_, ip)| ip);
            if self.client.is_some() || self.starting_client.is_some() {
                return;
            }
            self.starting_pack = None;
            self.start_java(instance, server);
            return;
        }
        if self.play_blocked_by_migration() {
            return;
        }
        let tag = match instance.resolve_version(None) {
            Ok(tag) => tag,
            Err(e) => {
                self.client_error = Some(e);
                return;
            }
        };
        if !self.version_still_installed(&tag) {
            return;
        }
        if !self.can_start(&tag) {
            if !self.preparing && self.client.is_none() && self.starting_client.is_none() {
                self.client_error =
                    Some(tr("This version needs to be prepared before it can play.").into());
            }
            return;
        }
        self.starting_pack = None;
        self.start_client(tag, Some(instance.id));
    }

    /// Starts a Java instance's Minecraft, joining `server` if given: its files and Java first
    /// (downloaded the first time, their lines in the log), then `drain` starts the game when
    /// the command arrives.
    pub(crate) fn start_java(&mut self, instance: instances::Instance, server: Option<String>) {
        if self.pending_build_import.is_some() {
            return;
        }
        self.client_error = None;
        self.crash = None;
        self.client_stop_pressed = false;
        self.prepare_log.clear();
        self.client_started =
            Some(std::time::SystemTime::now() - std::time::Duration::from_secs(2));
        self.starting_client = Some(instance.id.clone());
        self.starting_instance = Some(instance.id.clone());
        let stop = self.pre_launch_stop_for(&instance.launch);
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let log = |line: String| {
                let _ = tx.send(Msg::Line(Job::Client, line));
            };
            let cmd = backend::java_game(&instance, server.as_deref(), &log).and_then(|mut cmd| {
                let vars = instance.vars(cmd.get_program());
                cmd.envs(vars.iter().map(|(k, v)| (k, v)));
                let launch = &instance.launch;
                Ok((
                    horizon_launcher::launch::wrap_stoppable(cmd, launch, &stop)?,
                    vars,
                ))
            });
            // Started here, not in the window (#17333): see the Horizon start's thread.
            let started = cmd.and_then(|(cmd, vars)| {
                backend::start_game(cmd, &stop, &tx).map(|started| (started, vars))
            });
            let (started, vars) = match started {
                Ok((started, vars)) => (Ok(started), vars),
                Err(e) => (Err(e), Vec::new()),
            };
            backend::hand_over(started, |started| {
                let game = started.map(|launched| (launched, vars));
                play_step::send_now(&tx, Msg::JavaGame(instance.id, instance.home, game))
            });
        });
    }

    /// Whether the start under way can be stopped for its instance's pre-launch command, which
    /// Windows runs to its end before the game: until its thread goes on to create the game's
    /// process (#17333).
    pub(crate) fn pre_launch_stoppable(&self) -> bool {
        (self.pre_launch_stop.as_ref()).is_some_and(|stop| !backend::has_started(stop))
    }

    /// Stops the start under way, its pre-launch command with what it started; once that
    /// succeeded, the game still does not start. Once its thread has gone on to create the
    /// game's process, the game is stopped as soon as the window takes it
    /// ([`Self::take_pre_launch_stop`]).
    pub(crate) fn stop_pre_launch(&self) {
        if let Some(stop) = &self.pre_launch_stop {
            backend::stop_unless_started(stop);
        }
    }

    /// Lets the start's Stop go as the window takes its result: whether Stop was pressed after
    /// its thread went on to create the game's process, so the game it took is to be stopped.
    pub(crate) fn take_pre_launch_stop(&mut self) -> bool {
        (self.pre_launch_stop.take()).is_some_and(|stop| backend::take_late_stop(&stop))
    }

    /// The Stop for a start with `launch`, handed to the start's thread; the window keeps it
    /// ([`Self::pre_launch_stoppable`]) when Windows runs a pre-launch command.
    pub(crate) fn pre_launch_stop_for(
        &mut self,
        launch: &horizon_launcher::launch::Launch,
    ) -> std::sync::Arc<std::sync::atomic::AtomicBool> {
        let stop = std::sync::Arc::default();
        self.pre_launch_stop = (cfg!(windows) && !launch.pre_launch.trim().is_empty())
            .then(|| std::sync::Arc::clone(&stop));
        play_step::track(&stop);
        stop
    }

    /// How the running or starting game relates to the currently selected instance.
    pub(crate) fn selected_game_state(&self) -> SelectedGameState<'_> {
        selected_game_state(
            self.selected_instance().map(|i| i.id.as_str()),
            self.client.is_some(),
            self.client_run.as_ref(),
            self.starting_client.is_some(),
            self.starting_instance.as_deref(),
        )
    }

    /// Whether `tag` can start now ([`starts_now`]): prepared, no preparation under way, no game
    /// running or starting.
    pub(crate) fn can_start(&self, tag: &str) -> bool {
        let running = self.client.is_some() || self.starting_client.is_some();
        self.settings.instance_versions_migrated
            && self.pending_build_import.is_none()
            && starts_now(backend::is_prepared(tag), self.preparing, running)
    }

    /// Whether the selected instance's version can start now, from a shortcut (a server's Join,
    /// a world's Play, a friend's code): Horizon's only, never a Java instance.
    pub(crate) fn can_start_selected(&self) -> bool {
        self.selected_instance().is_none_or(|i| i.java.is_none())
            && self.selected().is_some_and(|tag| self.can_start(tag))
    }

    /// Starts Play's request after its version was prepared, once nothing else is starting:
    /// a start whose pre-launch command still runs owns the window's Stop (Windows), and the
    /// queued Play waits rather than taking the Stop over.
    pub(crate) fn start_queued_play(&mut self) -> bool {
        if self.pending_build_import.is_some() {
            return false;
        }
        let start_busy = self.preparing
            || self.pre_launch_stoppable()
            || self.starting_client.is_some()
            || self.client.is_some();
        let install_overlaps = |tag: &str| {
            let base = backend::prepared_in(tag);
            self.installing
                .as_ref()
                .is_some_and(|(install, _)| prepare_overlaps_install(tag, &base, install))
                || self
                    .install_queue
                    .iter()
                    .any(|request| prepare_overlaps_install(tag, &base, &request.release.tag))
        };
        match take_queued_play(
            &mut self.play_when_prepared,
            start_busy,
            install_overlaps,
            backend::check_prepared,
        ) {
            None => return false,
            Some(QueuedPlay::Start(tag, instance)) => {
                self.starting_pack = None;
                self.start_client(tag, Some(instance));
            }
            Some(QueuedPlay::MissingFiles(tag)) => {
                if self.version_still_installed(&tag) {
                    self.prepare_error = Some(trf(
                        "The prepared files for {version} are missing. Prepare this version again to play.",
                        &[("version", &self.version_name(&tag))],
                    ));
                    self.prepare_fix = None;
                }
            }
        }
        true
    }

    /// Whether a server's Join starts the selected instance now: a Java instance too, as Play
    /// would (no game running or starting).
    pub(crate) fn can_join_selected(&self) -> bool {
        if self.pending_build_import.is_some() {
            return false;
        }
        match self.selected_instance() {
            Some(i) if i.java.is_some() => self.client.is_none() && self.starting_client.is_none(),
            _ => self.can_start_selected(),
        }
    }

    /// If migration could not save a pin, starting Latest could upgrade a held world.
    pub(super) fn play_blocked_by_migration(&mut self) -> bool {
        if self.settings.instance_versions_migrated {
            return false;
        }
        self.settings_save_error.get_or_insert_with(|| {
            tr("Retry saving the instance settings before playing Horizon.").into()
        });
        true
    }

    /// Stops the running game process on user request.
    pub(crate) fn stop_client(&mut self) {
        if let Some(client) = &self.client {
            self.client_stop_pressed = true;
            client.kill();
        }
    }

    /// Starts the game: the session first (a network round trip when the token needs
    /// renewing), then `drain` starts the process when it arrives.
    pub(crate) fn start_client(&mut self, tag: String, instance_id: Option<String>) {
        if self.pending_build_import.is_some()
            || self.play_blocked_by_migration()
            || !self.version_still_installed(&tag)
        {
            self.starting_pack = None;
            self.joining = None;
            self.quick_play = None;
            return;
        }
        // The folder this start reads, a pack's carried mods among it: never one being ported.
        let work = self.starting_pack.clone().or_else(|| {
            self.instances
                .list
                .iter()
                .find(|i| Some(&i.id) == instance_id.as_ref())
                .map(|i| i.work.clone())
        });
        if let Some(why) = work.as_deref().and_then(|w| self.pack_folder_busy(w)) {
            self.client_error = Some(tr(why).into());
            self.starting_pack = None;
            self.joining = None;
            self.quick_play = None;
            return;
        }
        self.starting_work = work;
        self.client_error = None;
        self.crash = None;
        self.client_stop_pressed = false;
        self.prepare_log.clear();
        // A little earlier than the spawn: file times can be coarse.
        self.client_started =
            Some(std::time::SystemTime::now() - std::time::Duration::from_secs(2));
        // What the resources lack (built-in packs, panorama, sounds), the registry's updates,
        // the session (a network round trip when the token needs renewing), the instance's
        // profile and its Java jars, all on one thread with what Play needs from the window
        // taken now; `drain` starts the game when that thread ends.
        self.starting_client = Some(tag.clone());
        self.client_build = Some(tag.clone());
        self.starting_instance = instance_id.clone();
        self.play_pressed = Some(Instant::now());
        let tx = self.tx.clone();
        let selected = self
            .instances
            .list
            .iter()
            .find(|i| Some(&i.id) == instance_id.as_ref())
            .filter(|_| self.starting_pack.is_none());
        let auto = selected.map(|i| mods_page::AutoTarget {
            instance: i.clone(),
        });
        // The Stop is registered from the same launch the start's thread resolves
        // (`developer_play::command`): a pack's own launch, not the default, so its saved
        // pre-launch command can be stopped from the window on Windows too.
        let launch = match &self.starting_pack {
            Some(work) => horizon_launcher::instances::pack_for_launch(work)
                .map(|i| i.launch)
                .unwrap_or_default(),
            None => selected.map(|i| i.launch.clone()).unwrap_or_default(),
        };
        let stop = self.pre_launch_stop_for(&launch);
        let launched = instance_id.clone();
        let plan = developer_play::Plan {
            tag: tag.clone(),
            instance_id,
            pack: self.starting_pack.clone(),
            joining: self.joining.clone(),
            quick_play: self.quick_play.clone(),
        };
        let mods_tx = self.mods.tx.clone();
        let auto_enabled = self.settings.auto_updates_mods();
        let pack = self.starting_pack.clone();
        std::thread::spawn(move || {
            // One step at a time, on stderr and in the window, each timed. `steps` also holds
            // main's stderr timers (#23001), so a step ends here with its done line as its
            // timer did, before the untimed-by-`steps` index sync below.
            let mut steps = play_step::Steps::new(&tx);
            let mut found = horizon_launcher::backend::PlayFound::default();
            steps.say(
                "assets",
                "checking the game's assets",
                tr("Checking the game's assets…").into(),
            );
            backend::complete_assets(&tag);
            steps.end();
            // The game folder this start uses gets the index the launcher verified last, found as the start finds
            // it (`handle_game_session`), not by the window's list.
            let home_result = match (&pack, launched.as_deref()) {
                (Some(work), _) => Some(horizon_launcher::instances::pack_for_launch(work)),
                (None, Some(id)) => Some(horizon_launcher::instances::for_launch_id(id)),
                (None, None) => None,
            };
            if let Some(result) = home_result {
                let step = backend::PlayStepTimer::start("syncing the registry index");
                match result {
                    Ok(instance) => {
                        let synced = horizon_launcher::browser::horizon::sync_copy(&instance.home);
                        step.done_with(if synced.is_some() {
                            "synced"
                        } else {
                            "skipped"
                        });
                    }
                    Err(_) => step.failed(backend::PlayStepFailure::Unavailable),
                }
            }
            if let Some(auto) = auto {
                steps.say(
                    "registry",
                    "updating registry mods",
                    tr("Updating registry mods…").into(),
                );
                // The project downloading now, once per project.
                let last = std::cell::RefCell::new(String::new());
                let progress = |project: &str| {
                    if *last.borrow() != project {
                        project.clone_into(&mut last.borrow_mut());
                        let shown =
                            trf("Updating registry mods: {project}", &[("project", project)]);
                        play_step::say(&tx, &format!("updating {project}"), shown);
                    }
                };
                let (lines, after_exit) =
                    mods_page::auto_update_at_play(&auto, auto_enabled, &progress);
                found.registry_after_exit = after_exit;
                let updated = !lines.is_empty();
                if updated {
                    let _ = mods_tx.send(mods_page::Event::AutoUpdated(lines));
                }
                steps.end_with(if updated { "updated" } else { "up to date" });
            }
            steps.say(
                "sign_in",
                "reading the sign-in",
                tr("Reading the sign-in…").into(),
            );
            let session = if horizon_launcher::developer_offline::enabled(&tag) {
                steps.end_with("offline");
                Ok(None)
            } else {
                let result =
                    account::session_for_game(&backend::game_home(), backend::OFFLINE_PLAY)
                        .map(Some);
                match &result {
                    Ok(_) => steps.end(),
                    Err(refused) => steps.fail(if refused.keyring.is_some() {
                        backend::PlayStepFailure::Keyring
                    } else {
                        backend::PlayStepFailure::Account
                    }),
                }
                result
            };
            let prepared = developer_play::command(plan, session, &mut found).and_then(|ready| {
                let developer_play::Ready {
                    cmd,
                    launch,
                    profile,
                    run,
                } = ready;
                let prepared = jar_launch::prepare(cmd, profile, &launch, &stop, &tx, &mut steps);
                prepared.map(|cmd| (cmd, run))
            });
            // The run folder (on Windows a copy of the version, seconds under a virus scanner)
            // and the process, here rather than in the window, which stayed frozen (#17333).
            let (run, started) = match prepared {
                Ok((cmd, run)) => {
                    steps.say(
                        "spawn",
                        "starting the game",
                        tr("Starting the game…").into(),
                    );
                    let started = backend::start_game(cmd, &stop, &tx);
                    match &started {
                        Ok(_) => steps.end(),
                        Err(_) if stop.load(Ordering::Relaxed) => steps.end_with("stopped"),
                        Err(_) => steps.fail(backend::PlayStepFailure::Failed),
                    }
                    (run, started)
                }
                Err(e) => {
                    steps.end();
                    (None, Err(e))
                }
            };
            backend::hand_over(started, |started| {
                found.sent = Instant::now();
                play_step::send_now(
                    &tx,
                    Msg::JarClient {
                        run,
                        started: Box::new(started),
                        found: Box::new(found),
                    },
                )
            });
        });
    }

    /// The prepared game files of the selected version (else the first installed): where the
    /// default skins are.
    pub(crate) fn game_resources(&self) -> std::path::PathBuf {
        self.selected()
            .or_else(|| self.installed.first())
            .map(|tag| backend::resources(tag))
            .unwrap_or_default()
    }

    pub(crate) fn load_profile_heads(&mut self) {
        let resources = self.game_resources();
        // Offline names wear their own skin's face, or the default skin of their offline UUID.
        let offline: Vec<String> = self
            .players()
            .into_iter()
            .filter(|row| !matches!(&row.player, account::Player::Microsoft(_)))
            .map(|row| row.name)
            .collect();
        self.profile_heads
            .request(&self.accounts.accounts, &offline, resources, &self.tx);
    }

    pub(crate) fn begin_auth_job(&mut self, uuid: &str) -> Option<u64> {
        if self.auth_busy.contains_key(uuid) {
            return None;
        }
        self.auth_next += 1;
        self.auth_busy.insert(uuid.into(), self.auth_next);
        self.auth_progress
            .insert(uuid.into(), account::session::Phase::Queued);
        Some(self.auth_next)
    }

    /// Only workers read the keychain or contact authentication services. Cached public status
    /// keeps drawing independent of keychain prompts, network timeouts and refresh operations.
    /// `renew_due`: renew a token with less than [`account::RENEW_AHEAD`] left, ahead of Play.
    pub(crate) fn load_auth_statuses(&mut self, renew_due: bool) {
        self.auth_checked = Some(Instant::now());
        for account in self.accounts.accounts.clone() {
            let Some(generation) = self.begin_auth_job(&account.uuid) else {
                continue;
            };
            let tx = self.tx.clone();
            std::thread::spawn(move || {
                let progress = |phase| {
                    let _ = tx.send(Msg::AccountProgress(
                        account.uuid.clone(),
                        generation,
                        phase,
                    ));
                };
                progress(account::session::Phase::Keychain);
                let store = account::store();
                let mut status =
                    account::session::status_with_progress(store, &account.uuid, &progress);
                if renew_due && account::session::renew_ahead(&status, account::session::now_secs())
                {
                    if let Ok(renewed) =
                        account::session::refresh_with_progress(&account.uuid, &progress)
                    {
                        status = renewed;
                    }
                }
                let _ = tx.send(Msg::AccountStatus(account.uuid, generation, status));
            });
        }
    }

    /// Asks the services again whether `uuid` owns the game, after a Play that started on its kept
    /// answer: the game runs meanwhile, and a "no" blocks only the next Play.
    pub(crate) fn recheck_ownership(&mut self, uuid: String) {
        let Some(generation) = self.begin_auth_job(&uuid) else {
            // Another job for this account is running (a status read that asked nothing about
            // ownership): keep the recheck and run it when that job ends
            // ([`Self::retry_pending_recheck`]), or a fresh "no" never blocks the next Play.
            self.pending_recheck = Some(uuid);
            return;
        };
        if self.pending_recheck.as_deref() == Some(uuid.as_str()) {
            self.pending_recheck = None;
        }
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let progress = |phase| {
                let _ = tx.send(Msg::AccountProgress(uuid.clone(), generation, phase));
            };
            let status = account::session::recheck_with_progress(&uuid, &progress)
                .unwrap_or_else(|_| account::session::status(account::store(), &uuid));
            let _ = tx.send(Msg::AccountStatus(uuid, generation, status));
        });
    }

    /// Runs a recheck kept back by a busy account job ([`Self::recheck_ownership`]), called as
    /// a job ends: if its account is busy with another job still, it is kept again.
    pub(crate) fn retry_pending_recheck(&mut self) {
        if let Some(uuid) = self.pending_recheck.take() {
            self.recheck_ownership(uuid);
        }
    }

    /// Renews tokens ahead of Play: every few minutes when a token kept in the last statuses is
    /// due ([`account::session::renew_ahead`]), and at once after the computer slept (the
    /// message loop's wall clock jumped), when tokens may have run out meanwhile.
    pub(crate) fn renew_ahead_of_play(&mut self) {
        let wall = std::time::SystemTime::now();
        let slept = woke_from_sleep(self.drained_at, wall);
        self.drained_at = wall;
        let periodic = self
            .renew_checked
            .is_none_or(|at| at.elapsed() >= RENEW_CHECK_EVERY);
        if !slept && !periodic {
            return;
        }
        self.renew_checked = Some(Instant::now());
        let now = account::session::now_secs();
        let due =
            (self.auth_status.values()).any(|status| account::session::renew_ahead(status, now));
        if slept || due {
            self.load_auth_statuses(true);
        }
    }

    pub(crate) fn refresh_account(&mut self, uuid: String) {
        let Some(generation) = self.begin_auth_job(&uuid) else {
            return;
        };
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let progress = |phase| {
                let _ = tx.send(Msg::AccountProgress(uuid.clone(), generation, phase));
            };
            progress(account::session::Phase::Keychain);
            if let Ok(status) = account::session::refresh_with_progress(&uuid, &progress) {
                let _ = tx.send(Msg::AccountStatus(uuid, generation, status));
            } else {
                // It may have been removed through the CLI while this window was open.
                let _ = tx.send(Msg::AccountRemoved(
                    uuid,
                    generation,
                    Ok(Accounts::load().has_owner(account::store())),
                ));
            }
        });
    }

    /// Generic Add account and targeted re-sign-in share the launcher-owned device-code flow.
    pub(crate) fn start_sign_in(&mut self) {
        self.begin_sign_in(None);
    }

    pub(crate) fn re_sign_in(&mut self, uuid: &str) {
        if let Some(account) = self.accounts.find(uuid).cloned() {
            self.begin_sign_in(Some(account));
        }
    }

    pub(crate) fn begin_sign_in(&mut self, target: Option<account::Account>) {
        self.cancel_sign_in();
        // The code page offers a private window: find the default browser meanwhile.
        std::thread::spawn(|| {
            horizon_launcher::private_window::detected();
        });
        self.sign_in = Some(match &target {
            Some(account) => SignIn::start_for(account.clone()),
            None => SignIn::start(),
        });
        self.sign_in_target = target;
        self.sign_in_state = Some(SignInState::Starting);
    }

    pub(crate) fn cancel_sign_in(&mut self) {
        if let Some(old) = self.sign_in.take() {
            old.cancel();
        }
        self.sign_in_state = None;
        self.sign_in_target = None;
    }

    pub(crate) fn choose_folder(&mut self, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Choose".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(mut paths))) = paths.await {
                if let Some(path) = paths.pop() {
                    let _ = this.update(cx, |this, cx| {
                        this.settings.minecraft_dir = Some(path);
                        this.save_settings();
                        cx.notify();
                    });
                }
            }
        })
        .detach();
    }
}

/// How often the window looks whether a token is due for its renewal ahead of Play.
const RENEW_CHECK_EVERY: Duration = Duration::from_secs(5 * 60);

/// Whether the message loop, which runs every 80 ms, found the wall clock this far ahead of its
/// last run: the computer slept (the monotonic clock stands still meanwhile on Linux and macOS).
fn woke_from_sleep(last: std::time::SystemTime, now: std::time::SystemTime) -> bool {
    now.duration_since(last)
        .is_ok_and(|gap| gap > Duration::from_secs(60))
}

fn clear_install_error_for(error: &mut Option<(String, String)>, tag: &str) {
    error.take_if(|(failed, _)| failed == tag);
}

fn prepare_overlaps_install(tag: &str, base: &str, install: &str) -> bool {
    install == tag || install == base
}

fn enqueue_install(
    queue: &mut VecDeque<QueuedInstall>,
    running: Option<&str>,
    request: QueuedInstall,
) {
    let tag = &request.release.tag;
    if request.release.asset.is_some()
        && running != Some(tag.as_str())
        && queue.iter().all(|queued| queued.release.tag != *tag)
    {
        queue.push_back(request);
    }
}

fn take_next_install(
    queue: &mut VecDeque<QueuedInstall>,
    removing: &[String],
    preparing: Option<(&str, &str)>,
) -> Option<QueuedInstall> {
    // A different download may run while Prepare still owns its build and its native base.
    let next = queue.iter().position(|request| {
        !preparing
            .is_some_and(|(tag, base)| prepare_overlaps_install(tag, base, &request.release.tag))
    })?;
    if removing.contains(&queue[next].release.tag) {
        return None;
    }
    queue.remove(next)
}

#[derive(Debug, PartialEq)]
enum QueuedPlay {
    Start(String, String),
    MissingFiles(String),
}

/// Keep the request while another start or an install owns the files it needs.
fn take_queued_play(
    queued: &mut Option<(String, String)>,
    start_busy: bool,
    install_overlaps: impl FnOnce(&str) -> bool,
    check_prepared: impl FnOnce(&str) -> bool,
) -> Option<QueuedPlay> {
    if start_busy || install_overlaps(&queued.as_ref()?.0) {
        return None;
    }
    let (tag, instance) = queued.take()?;
    Some(if check_prepared(&tag) {
        QueuedPlay::Start(tag, instance)
    } else {
        QueuedPlay::MissingFiles(tag)
    })
}

#[cfg(test)]
mod tests {
    use super::{
        clear_install_error_for, enqueue_install, take_next_install, take_queued_play,
        InstallSource, QueuedInstall, QueuedPlay, Release, VecDeque,
    };

    fn queued() -> Option<(String, String)> {
        Some(("nightly-2026-11-19".into(), "instance-1".into()))
    }

    fn request(tag: &str, source: InstallSource) -> QueuedInstall {
        let release = Release {
            tag: tag.into(),
            name: tag.into(),
            body: String::new(),
            date: String::new(),
            time: String::new(),
            asset: Some(("fixture".into(), 1)),
            prerelease: false,
            nightly: None,
            minecraft: None,
        };
        QueuedInstall { release, source }
    }

    #[test]
    fn instance_downloads_wait_in_order_and_keep_each_distinct_save() {
        let mut queue = VecDeque::new();
        for tag in ["first", "second", "first", "running", "third"] {
            enqueue_install(
                &mut queue,
                Some("running"),
                request(tag, InstallSource::Instance),
            );
        }

        assert!(take_next_install(&mut queue, &["first".into()], None).is_none());
        for tag in ["first", "second", "third"] {
            assert_eq!(
                take_next_install(&mut queue, &[], None)
                    .unwrap()
                    .release
                    .tag,
                tag
            );
        }
        assert!(take_next_install(&mut queue, &[], None).is_none());
    }

    #[test]
    fn native_prepare_defers_the_build_and_its_base_without_losing_the_update() {
        let mut queue = VecDeque::from([
            request("base", InstallSource::Update),
            request("native", InstallSource::Instance),
            request("other", InstallSource::Instance),
        ]);
        let preparing = Some(("native", "base"));
        assert_eq!(
            take_next_install(&mut queue, &[], preparing)
                .unwrap()
                .release
                .tag,
            "other"
        );
        assert!(take_next_install(&mut queue, &[], preparing).is_none());
        let update = take_next_install(&mut queue, &[], None).unwrap();
        assert_eq!(update.release.tag, "base");
        assert!(matches!(update.source, InstallSource::Update));
        assert_eq!(
            take_next_install(&mut queue, &[], None)
                .unwrap()
                .release
                .tag,
            "native"
        );
    }

    #[test]
    fn starting_a_different_download_keeps_the_previous_failure_visible() {
        let failed = ("first".to_owned(), "download failed".to_owned());
        let mut error = Some(failed.clone());
        clear_install_error_for(&mut error, "second");
        assert_eq!(error, Some(failed));
        clear_install_error_for(&mut error, "first");
        assert_eq!(error, None);
    }

    #[test]
    fn a_queued_play_waits_for_a_pre_launch_command_to_finish() {
        let mut waiting = queued();
        assert_eq!(
            take_queued_play(&mut waiting, true, |_| false, |_| true),
            None
        );
        assert_eq!(waiting, queued());
        let (tag, instance) = queued().unwrap();
        assert_eq!(
            take_queued_play(&mut waiting, false, |_| false, |_| true),
            Some(QueuedPlay::Start(tag, instance))
        );
        assert_eq!(waiting, None);
    }

    #[test]
    fn a_queued_play_waits_for_replacement_before_reporting_missing_files() {
        let mut waiting = queued();
        let (tag, _) = queued().unwrap();
        assert_eq!(
            take_queued_play(
                &mut waiting,
                false,
                |requested| requested == tag,
                |_| panic!("an install still owns the version's files"),
            ),
            None
        );
        assert_eq!(waiting, queued());
        assert_eq!(
            take_queued_play(&mut waiting, false, |_| false, |_| false),
            Some(QueuedPlay::MissingFiles(tag))
        );
        assert_eq!(waiting, None);
    }
}
