//! The backend's messages, drained every frame (`Launcher::drain`).
use super::*;

impl Launcher {
    pub(crate) fn drain(&mut self, window: gpui::AnyWindowHandle, cx: &mut Context<Self>) {
        let mut changed = false;
        // A game said which shader API it serves: the packs judged by the launcher's own line
        // while it was asked are judged again.
        let answers = horizon_launcher::game_shader_api::answers();
        if answers != self.shader_answers {
            self.shader_answers = answers;
            self.game_packs.stale();
            changed = true;
        }
        // A worker found the native mods' files changed: what is drawn from them is read again.
        horizon_launcher::native_status::refresh();
        let answers = horizon_launcher::native_status::answers();
        if answers != self.native_answers {
            self.native_answers = answers;
            changed = true;
        }
        self.perf.tick();
        match self.bench.as_mut().map(|b| b.tick(&self.perf)) {
            Some(perf::Step::Go(page)) => {
                let pages: Vec<Page> = (Page::ALL.iter().map(|p| p.0))
                    .filter(|p| !matches!(p, Page::Wardrobe | Page::Shop) || self.wardrobe_shown())
                    .collect();
                self.go(pages[page % pages.len()]);
                changed = true;
            }
            Some(perf::Step::Scroll) => {
                self.go(Page::Versions);
                changed = true;
            }
            Some(perf::Step::Quit) => cx.quit(),
            Some(perf::Step::Wait) | None => {}
        }
        while let Ok(msg) = self.rx.try_recv() {
            changed = true;
            match msg {
                Msg::Releases(r) => {
                    horizon_launcher::launcher_log::outcome("Load releases", r.is_ok());
                    if let (Ok(_), Some(checked)) = (&r, self.checked) {
                        self.perf.record_since("launcher.release_list_ms", checked);
                    }
                    let ok = r.is_ok();
                    if let Ok(list) = &r {
                        horizon_launcher::nightly::note_published(list);
                    }
                    self.releases = r.map_or_else(Load::Failed, Load::Ready);
                    if ok {
                        // Nightlies of one day are ordered by when they came out, known now, and
                        // installed builds name their Minecraft version where the list doesn't.
                        self.refresh_installed();
                    }
                    self.notes.clear();
                    self.stale_list = stale_list();
                }
                Msg::ReleasesFromNetwork(list) => {
                    horizon_launcher::nightly::note_published(&list);
                    self.stable_failed = None;
                    self.releases = Load::Ready(list);
                    self.refresh_installed();
                    self.notes.clear();
                    self.stale_list = stale_list();
                }
                Msg::StableRetry(next) => {
                    // The same download under its new tag still belongs to the instance's update.
                    if self.stable_install.take().is_some() {
                        self.instance_install = Some(next.tag.clone());
                        self.stable_install = Some(next);
                    }
                }
                Msg::Links(links) => {
                    // The official server may have moved: its list entry and its count follow.
                    self.multiplayer.stale();
                    telemetry::set_official_server(&links.official_server);
                    self.links = links;
                    self.follow_min_launcher(cx);
                }
                // The page reads is_prepared when drawn; `changed` redraws it.
                Msg::Reused(_) => self.refresh_installed(),
                Msg::Keychain(said) => self.keychain = said,
                Msg::Owner(owns) => self.owner = Some(owns),
                Msg::AccountHead(uuid, url, face, failed) => {
                    self.profile_heads.loaded(&uuid, &url, face, failed)
                }
                Msg::AccountProgress(uuid, generation, phase) => {
                    if self.auth_busy.get(&uuid) == Some(&generation) {
                        self.auth_progress.insert(uuid, phase);
                    }
                }
                Msg::AccountStatus(uuid, generation, status) => {
                    if self.auth_busy.get(&uuid) != Some(&generation) {
                        continue;
                    }
                    self.auth_busy.remove(&uuid);
                    self.auth_progress.remove(&uuid);
                    // A recheck Play asked for behind this job runs now that it has ended.
                    self.retry_pending_recheck();
                    if self.accounts.find(&uuid).is_some() {
                        if status.state == account::session::State::Ready {
                            self.owner = Some(true);
                        }
                        self.auth_status.insert(uuid, status);
                        // A refresh may have saved a new name or skin: show it now.
                        let saved = Accounts::load();
                        if saved != self.accounts {
                            self.accounts = saved;
                            self.load_profile_heads();
                        }
                    }
                }
                Msg::AccountRemoved(uuid, generation, result) => {
                    if self.auth_busy.get(&uuid) != Some(&generation) {
                        continue;
                    }
                    self.auth_busy.remove(&uuid);
                    self.auth_progress.remove(&uuid);
                    self.retry_pending_recheck();
                    match result {
                        Ok(owns) => {
                            self.accounts = Accounts::load();
                            self.auth_status.remove(&uuid);
                            self.owner = Some(owns);
                        }
                        Err(e) => self.sign_in_state = Some(SignInState::Done(Err(e))),
                    }
                }
                Msg::Playing(playing) => self.playing = playing,
                Msg::OfficialPlayers(players) => self.official_players = players,
                // The start's thread set up the run folder and started the game (#17333): the
                // window only takes it.
                Msg::JavaGame(id, home, game) => {
                    self.starting_client = None;
                    self.starting_instance = None;
                    let stopped = self.take_pre_launch_stop();
                    match game {
                        Ok((launched, vars)) => {
                            self.client_vars = vars;
                            self.client = Some(launched.running);
                            self.client_home = Some(home);
                            self.client_run = Some((id, Instant::now()));
                            self.client_error = account::take_unsaved();
                            if stopped {
                                // Stop was pressed as the game was being created.
                                self.stop_client();
                            } else {
                                self.step_aside(cx);
                            }
                        }
                        Err(e) => {
                            if e == account::NoOwner::default().to_string() {
                                self.owner = Some(false);
                                self.owner_screen_open = true;
                                self.client_error = Some(account::NoOwner::default().in_window());
                            } else {
                                self.client_error = Some(e);
                            }
                        }
                    }
                }
                Msg::PlayStep(step) => {
                    if let Some(line) = self.play_step.said(self.starting_client.is_some(), step) {
                        console_page::keep_line(
                            &mut self.prepare_log,
                            &mut self.log_revision,
                            line,
                        );
                    }
                }
                Msg::JarConsent { jars, reply } => jar_launch::consent(window, jars, reply, cx),
                Msg::PlayTime(name, took) => self.perf.record(
                    &format!("launcher.play.{name}_ms"),
                    took.as_secs_f64() * 1000.0,
                ),
                Msg::JarClient {
                    run,
                    started,
                    found,
                } => {
                    self.perf
                        .record_since("launcher.play.handoff_ms", found.sent);
                    self.starting_client = None;
                    self.starting_instance = None;
                    self.starting_pack = None;
                    self.joining = None;
                    self.quick_play = None;
                    let PlayFound {
                        owner,
                        notice,
                        vars,
                        recheck,
                        registry_after_exit,
                        ..
                    } = *found;
                    self.registry_after_exit |= registry_after_exit;
                    if let Some(owner) = owner {
                        self.owner = Some(owner);
                        self.owner_screen_open |= !owner;
                        self.accounts = Accounts::load();
                    }
                    self.client_error = notice;
                    self.client_vars = vars;
                    let stopped = self.take_pre_launch_stop();
                    // The start's thread set up the run folder and started the game (#17333).
                    match *started {
                        Ok(launched) => {
                            self.client_home = launched.home;
                            self.client = Some(launched.running);
                            self.play_spawned = Some(launched.spawned);
                            self.client_run = run.map(|id| (id, Instant::now()));
                            if stopped {
                                // Stop was pressed as the game was being created.
                                self.stop_client();
                            } else {
                                self.step_aside(cx);
                            }
                        }
                        // A start that does not happen leaves no session file behind.
                        Err(e) => {
                            self.client_error = Some(e);
                            account::discard_unread_sessions();
                        }
                    }
                    // No game started: the registry update it stopped runs now.
                    if self.client.is_none() && std::mem::take(&mut self.registry_after_exit) {
                        self.mods_auto_update();
                    }
                    // The account that played on its saved ownership answer is asked again now,
                    // the game running: a no blocks the next Play, never this one. No game
                    // started, nothing to ask yet (the next Play still has the saved answer).
                    if let Some(uuid) = recheck.filter(|_| self.client.is_some()) {
                        self.recheck_ownership(uuid);
                    }
                    self.load_auth_statuses(false);
                }
                Msg::Progress(tag, p) => {
                    self.bar = (self.bar.1, p);
                    self.installing = Some((tag, p));
                }
                Msg::Installed(tag, result) => {
                    self.installing = None;
                    self.bar = (0., 0.);
                    self.refresh_installed();
                    let as_update = self.update_install.take_if(|t| *t == tag);
                    let for_instance = self.instance_install.take_if(|t| *t == tag).is_some();
                    let manual_target = self.manual_install_for.take();
                    let stable = self.stable_install.take_if(|r| r.tag == tag);
                    if let (Ok(()), Some(started)) = (&result, self.install_started.take()) {
                        let name = if as_update.is_some() {
                            "launcher.update_ms"
                        } else {
                            "launcher.install_ms"
                        };
                        self.perf.record_since(name, started);
                    }
                    match result {
                        Ok(()) => {
                            if as_update.is_some()
                                && horizon_launcher::nightly::date_of(&tag).is_some()
                            {
                                if let Err(e) = backend::mark_auto_installed(&tag) {
                                    eprintln!("Could not mark updated Nightly {tag}: {e}");
                                }
                            }
                            if self.updates.horizon.as_ref().is_some_and(|r| r.tag == tag) {
                                self.updates.horizon = None;
                            }
                            let before: Vec<String> = self
                                .installed
                                .iter()
                                .filter(|t| **t != tag)
                                .cloned()
                                .collect();
                            // Keep compatibility fields current for older launchers, including
                            // changes saved by the command line during the download.
                            let saved = Settings::load_for_install(&before);
                            if self.settings_save_error.is_none()
                                && saved
                                    .selected
                                    .as_ref()
                                    .is_some_and(|s| self.installed.contains(s))
                            {
                                self.settings.selection_from(&saved);
                            }
                            // An instance's own version leaves the selection where it is, unless
                            // an instance on the Nightly channel is pinned to it and the
                            // selection follows the newest. Home's Stable update never moves it.
                            let instance = (for_instance || stable.is_some()).then(|| {
                                stable.is_none()
                                    && horizon_launcher::instances::list().iter().any(|i| {
                                        i.java.is_none()
                                            && i.channel
                                                == horizon_launcher::instances::Channel::Nightly
                                            && i.version.as_deref() == Some(tag.as_str())
                                    })
                            });
                            let saved = if let Some(target) = manual_target {
                                match horizon_launcher::instances::finish_manual_install(
                                    &target, &tag,
                                ) {
                                    Ok(()) => {
                                        self.reload_instances();
                                        true
                                    }
                                    Err(e) => {
                                        self.record_install_error(tag.clone(), e);
                                        false
                                    }
                                }
                            } else {
                                self.settings.apply_install(
                                    &tag,
                                    &before,
                                    &self.installed,
                                    backend::InstallCause {
                                        update: as_update.is_some(),
                                        instance,
                                    },
                                );
                                self.save_settings()
                            };
                            if saved {
                                let tx = self.tx.clone();
                                std::thread::spawn(move || {
                                    let _ = tx.send(Msg::Pruned(backend::prune_old_versions(&tag)));
                                });
                            }
                        }
                        Err(e) => {
                            // Home's Stable update already read the list again and retried
                            // once: this build isn't offered again until the list is read
                            // from the network, not from a kept copy.
                            self.stable_failed = stable.or(self.stable_failed.take());
                            self.record_install_error(tag, e);
                        }
                    }
                    self.start_next_install();
                    // After the selection and the queued install: a build waiting for this
                    // install sees both.
                    self.native_look_again(None, None);
                }
                Msg::Removed(tag, result) => {
                    self.removing.retain(|t| *t != tag);
                    self.refresh_installed();
                    if self.settings_save_error.is_none() {
                        self.settings.selection_from(&Settings::load());
                    }
                    self.settings.keep_installed_selection(&self.installed);
                    if let Err(e) = result {
                        self.record_install_error(tag, e);
                    }
                    self.start_next_install();
                }
                Msg::DiskUse(disk) => self.disk = disk,
                Msg::Storage(result) => self.storage_arrived(result),
                Msg::Imported(result) => {
                    let dropped_route = self.active_build_import_route.take();
                    let dropped = dropped_route.is_some_and(|route| route.dropped);
                    self.importing_build = false;
                    self.refresh_installed();
                    match result {
                        // Import already used the build for the selected instance on disk.
                        Ok(tag) => {
                            self.reload_instances();
                            if dropped {
                                self.importing.note = Some(Ok(trf(
                                    "Imported build {version}.",
                                    &[("version", &tag)],
                                )));
                            }
                        }
                        Err(e) if dropped => self.importing.note = Some(Err(e)),
                        Err(e) => self.import_error = Some(e),
                    }
                    if let Some(route) = dropped_route.filter(|route| route.dropped) {
                        self.build_import_origin = Some(route.origin);
                        self.build_import_dropped = true;
                    } else {
                        self.clear_build_import_notice();
                    }
                }
                Msg::Pruned(gone) => {
                    if !gone.is_empty() {
                        self.refresh_installed();
                    }
                }
                Msg::Updates(Ok(updates)) => {
                    self.checking_updates = false;
                    self.update_error = None;
                    self.updates = *updates;
                    if self.settings.auto_install() {
                        self.install_update();
                    }
                    if let Some(release) = self.updates.launcher.clone() {
                        self.update_launcher(release);
                    }
                }
                Msg::Updates(Err(e)) => {
                    self.checking_updates = false;
                    self.update_error = Some(e);
                }
                Msg::NativeRegistryConsent(inventory, reply) => {
                    native_registry_consent::show(window, inventory, reply, cx)
                }
                Msg::NativeProgress(step, progress) => {
                    if !self.native_stopping {
                        self.native_step = Some(step);
                        self.native_progress = Some(progress);
                    }
                }
                Msg::Native(result) => {
                    // The last step of a build that worked says how it went.
                    let stopping = std::mem::take(&mut self.native_stopping);
                    let last = self.native_step.take().filter(|_| !stopping);
                    self.native_progress = None;
                    self.first_build = None;
                    // Build and play: the game starts once the build worked, and only for the
                    // instance it was pressed for, still on the build just made (another may
                    // have been picked, or its version changed, meanwhile).
                    let wanted = self.play_after_build.take();
                    let built = result.as_ref().ok().cloned();
                    let cancelled = matches!(&result, Err(native_mods::Failed::Other(error)) if error == native_mods::CANCELLED);
                    self.native_done = match (&result, cancelled) {
                        (Ok(_), _) => last,
                        (Err(_), true) => Some(tr(native_mods::CANCELLED).into()),
                        (Err(_), false) => None,
                    };
                    self.refresh_installed();
                    self.reload_instances();
                    // A build attempt ended: an open panel reads the log it left.
                    self.native_log_mark_stale();
                    // No permission: the question is the answer, not the refusal's words —
                    // but only for the build's own instance, still selected, and only for
                    // mods that can be read. Another instance selected meanwhile keeps the
                    // refusal's words (its own build asks when it is asked), and a mod that
                    // cannot be read is reported for repair instead of asked about: no
                    // consent can be recorded for it, so asking would loop.
                    let failed_home = self.native_for.as_ref().and_then(|id| {
                        instances::list()
                            .into_iter()
                            .find(|i| &i.id == id)
                            .map(|i| i.home)
                    });
                    let still_selected = self.native_for.is_some()
                        && self
                            .selected_instance()
                            .is_some_and(|i| Some(&i.id) == self.native_for.as_ref());
                    let mut no_consent = false;
                    if still_selected {
                        if let Some(home) = &failed_home {
                            let unreadable = native_status::unreadable_enabled(home);
                            let refused: Option<Vec<String>> = match &result {
                                Err(native_mods::Failed::NoConsent) => Some(
                                    native_status::enabled(home)
                                        .into_iter()
                                        .map(|(id, _, _)| id)
                                        .collect(),
                                ),
                                Err(native_mods::Failed::Unconsented(ids)) => Some(ids.clone()),
                                _ => None,
                            };
                            if let Some(refused) = refused {
                                let manifest_names = native_status::enabled_names(home);
                                let named: Vec<native_consent::NamedMod> = refused
                                    .iter()
                                    .filter(|id| !unreadable.contains(id))
                                    .map(|id| {
                                        let manifest_name = manifest_names
                                            .iter()
                                            .find(|(mid, _)| mid == id)
                                            .map(|(_, name)| name.as_str());
                                        self.native_mod_named(id, manifest_name)
                                    })
                                    .collect();
                                if !named.is_empty() {
                                    self.native_consent_build = None;
                                    self.pending_consent =
                                        Some(PendingConsent::Build(named, home.clone()));
                                    no_consent = true;
                                } else if !unreadable.is_empty() {
                                    let error = trf(
                                        "These native mods can't be read, so they can't be \
                                         allowed: {mods}. Remove or reinstall them, then \
                                         build again.",
                                        &[("mods", &unreadable.join(", "))],
                                    )
                                    .to_string();
                                    self.native_log_preflight(&error);
                                    self.native_error = Some(error);
                                    no_consent = true;
                                }
                            }
                        }
                    }
                    if let (Err(e), false) = (result, cancelled || no_consent) {
                        if let native_mods::Failed::Worlds(stake) = &e {
                            self.keep_stop(stake);
                            // Build and play stopped on the worlds choice: keep the
                            // launch intent for the backup-and-rebuild continuation,
                            // which runs the same build again (#24311).
                            if wanted.is_some() {
                                self.play_after_build = wanted.clone();
                            }
                        }
                        if let native_mods::Failed::Mods { left, .. } = &e {
                            self.native_failed_mods = left.iter().map(|l| l.id.clone()).collect();
                        }
                        // Read against the mods this build was given, not the instance now
                        // selected.
                        let built = std::mem::take(&mut self.native_built_mods);
                        self.native_failed(e.said(native_mods::Caller::Window), &built);
                    }
                    let play_now = wanted.is_some()
                        && built.is_some()
                        && self
                            .selected_instance()
                            .is_some_and(|i| Some(&i.id) == wanted.as_ref() && i.version == built);
                    if play_now {
                        if self.pending_build_import.is_some() {
                            self.deferred_play_after_build = wanted.zip(built);
                        } else {
                            self.play();
                        }
                    }
                }
                Msg::LauncherProgress(p) => {
                    if let SelfUpdate::Downloading(_, f) = &mut self.self_update {
                        *f = p;
                    }
                }
                Msg::LauncherUpdated(result) => {
                    horizon_launcher::launcher_log::outcome(
                        "Stage launcher update",
                        result.is_ok(),
                    );
                    let version = match &self.self_update {
                        SelfUpdate::Downloading(v, _) => v.clone(),
                        _ => String::new(),
                    };
                    self.self_update = match result {
                        Ok(staged) => {
                            horizon_launcher::update_handoff::set_pending(staged);
                            SelfUpdate::Ready(version)
                        }
                        Err(e) => SelfUpdate::Failed(e),
                    };
                    self.follow_min_launcher(cx);
                }
                Msg::PackLine(line) => {
                    self.pack_log.push_back(line);
                    if self.pack_log.len() > LOG_LINES {
                        self.pack_log.pop_front();
                    }
                }
                Msg::PackDone(result) => self.pack_done(result),
                Msg::ImportedPacks(asked, packs) => self.packs_read(asked, packs),
                Msg::FoundPacks(found) => {
                    self.found_scanning = false;
                    self.found_packs = found;
                }
                // Old versions log their session; it never reaches the window.
                Msg::Line(_, line) if line.contains("Session ID is") => {}
                Msg::Line(job, line) => {
                    if job == Job::Client && line.starts_with(perf::GAME_FIRST_FRAME) {
                        if let Some(pressed) = self.play_pressed.take() {
                            self.perf
                                .record_since("launcher.play_to_game_frame_ms", pressed);
                        }
                        if let Some(spawned) = self.play_spawned.take() {
                            self.perf
                                .record_since("launcher.play.spawn_to_frame_ms", spawned);
                        }
                    }
                    // The MCP server keeps its own server's log; the launcher's are the preparer's
                    // and the game's.
                    if job != Job::Server {
                        console_page::keep_line(
                            &mut self.prepare_log,
                            &mut self.log_revision,
                            line,
                        );
                    }
                }
                Msg::Exit(job, result) => {
                    // A preparation (or a build) ended: the disk may have changed under the pages.
                    backend::forget_prepared();
                    let error = result.err();
                    match job {
                        Job::Prepare => {
                            self.preparing = false;
                            let job = self.prepare_job.take();
                            let cancelled = job.as_ref().is_some_and(|job| job.cancelled());
                            let tag = job.as_ref().map(|job| job.tag.as_str());
                            let error = if cancelled {
                                Some(backend::prepare_job::cancelled())
                            } else {
                                prepare_outcome(error, tag, backend::check_prepared)
                            };
                            if cancelled {
                                horizon_launcher::launcher_log::info(
                                    "Prepare game cancelled by player",
                                );
                            } else {
                                horizon_launcher::launcher_log::outcome(
                                    "Prepare game",
                                    error.is_none(),
                                );
                            }
                            // A Play waiting for this preparation starts below once nothing
                            // else is starting; one it failed for cannot.
                            if error.is_some() {
                                self.play_when_prepared = None;
                            }
                            if let (None, Some(started)) = (&error, self.prepare_started.take()) {
                                self.perf.record_since("launcher.prepare_ms", started);
                            }
                            // A preparer process's exit status says little, so its last line
                            // follows; the launcher's own errors are full sentences already.
                            self.prepare_error = error.map(|e| {
                                let tail = self
                                    .prepare_log
                                    .iter()
                                    .rev()
                                    .find(|l| !l.trim().is_empty())
                                    .filter(|_| e.starts_with("Exited with"));
                                tail.map_or(e.clone(), |t| format!("{e}: {t}"))
                            });
                            self.prepare_fix = prepare_fix_after(
                                !cancelled && self.prepare_error.is_some(),
                                backend::prepare_offers_mojang(),
                                tag,
                            );
                            // Deleted while it was being prepared: said as Prepare says it.
                            if let Some(tag) =
                                tag.filter(|_| !cancelled && self.prepare_error.is_some())
                            {
                                self.version_still_installed(tag);
                            }
                            let (ended, error) =
                                (tag.map(backend::prepared_in), self.prepare_error.clone());
                            if cancelled {
                                if let Some(base) = ended.as_deref() {
                                    self.cancel_dependent_build(base);
                                }
                            }
                            self.start_next_install();
                            self.native_look_again(ended.as_deref(), error.as_deref());
                        }
                        Job::Client => {
                            // The exit thread reaped the game; its child keeps the status.
                            let client = self.client.take();
                            let stop_pressed = std::mem::take(&mut self.client_stop_pressed);
                            if stop_pressed {
                                horizon_launcher::launcher_log::info("Game stopped by player");
                            } else {
                                horizon_launcher::launcher_log::outcome(
                                    "Game exit",
                                    error.is_none(),
                                );
                            }
                            let leases_refused = client
                                .as_ref()
                                .is_some_and(|client| client.leases_refused.load(Ordering::SeqCst));
                            let native_crash = client
                                .and_then(|client| {
                                    client
                                        .child
                                        .lock()
                                        .unwrap_or_else(|e| e.into_inner())
                                        .try_wait()
                                        .ok()?
                                })
                                .is_some_and(backend::native_crash_exit);
                            // Any session file the game didn't read (it crashed first).
                            account::discard_unread_sessions();
                            self.play_spawned = None;
                            // The registry update this start stopped, now that no game reads
                            // the mods folders.
                            if std::mem::take(&mut self.registry_after_exit) {
                                self.mods_auto_update();
                            }
                            self.come_back(cx);
                            // The game saved: last played, sizes and pictures changed.
                            self.worlds.stale();
                            self.multiplayer.stale();
                            self.screenshots.stale();
                            self.game_packs.stale();
                            let vars = std::mem::take(&mut self.client_vars);
                            let run_instance = self.client_run.as_ref().map(|(id, _)| id.clone());
                            if let Some((id, started)) = self.client_run.take() {
                                if let Err(e) = instances::record_play(&id, started.elapsed()) {
                                    eprintln!("Play time not saved: {e}");
                                }
                                if let Some(i) = instances::list().into_iter().find(|i| i.id == id)
                                {
                                    horizon_launcher::launch::run_after_exit(
                                        &i.launch, &i.home, &vars,
                                    );
                                }
                                self.reload_instances();
                            }
                            // The run's own game folder: an instance's or a pack's keeps its reports.
                            let home = self.client_home.clone().unwrap_or_else(backend::game_home);
                            let since = self.client_started.take();
                            let report =
                                horizon_launcher::refusals::crash_report(leases_refused, || {
                                    since
                                        .and_then(|since| backend::crash_report_since(&home, since))
                                });
                            let start_crash = if native_crash && report.is_none() {
                                self.start_crash_action()
                            } else {
                                None
                            };
                            // The game may have changed its graphics settings, or the launcher
                            // just did: the instance's notice is read again.
                            self.api_notice.replace(None);
                            if let Some(action) = start_crash {
                                if let backend::StartCrashAction::Switched { crashed, api_label } =
                                    action
                                {
                                    let line = format!(
                                        "Horizon launcher: the {crashed} renderer crashed while starting in {}, so graphicsApi was switched from auto to {api_label}",
                                        home.display()
                                    );
                                    // Windows only, as the record and the notice are.
                                    if std::env::consts::OS == "windows" {
                                        eprintln!("{line}");
                                        console_page::keep_line(
                                            &mut self.prepare_log,
                                            &mut self.log_revision,
                                            line,
                                        );
                                    }
                                }
                                self.client_error = Some(format_start_crash_action(action, &home));
                            } else if error.is_some() || report.is_some() {
                                let summary = report
                                    .as_ref()
                                    .and_then(|p| std::fs::read_to_string(p).ok())
                                    .and_then(|text| backend::crash_summary(&text))
                                    .or_else(|| {
                                        let tail = self
                                            .prepare_log
                                            .iter()
                                            .rev()
                                            .find(|l| !l.trim().is_empty());
                                        // A full sentence (a lease refusal) reads on into the line.
                                        error.as_ref().map(|e| {
                                            let gap = if e.ends_with('.') { " " } else { ": " };
                                            tail.map_or(e.clone(), |t| format!("{e}{gap}{t}"))
                                        })
                                    })
                                    .unwrap_or_default();
                                let has_report = report.is_some();
                                // The game refused its prepared resources: the launcher prepares
                                // them again and starts the game, once; a second refusal asks.
                                let prepare = self
                                    .client_build
                                    .clone()
                                    .filter(|_| backend::crash_needs_prepare(&summary))
                                    .map(|tag| (tag, run_instance));
                                if let Some((tag, instance)) = prepare
                                    .clone()
                                    .filter(|(tag, _)| self.auto_prepared.as_ref() != Some(tag))
                                {
                                    if self.prepare_again(tag.clone(), instance) {
                                        self.auto_prepared = Some(tag);
                                        continue;
                                    }
                                }
                                self.crash = Some(Crash {
                                    home,
                                    report,
                                    summary,
                                    copied: false,
                                    leases_refused,
                                    prepare,
                                });
                                if console_page::should_open_logs_on_exit(
                                    false,
                                    error.is_some(),
                                    has_report,
                                    stop_pressed,
                                ) {
                                    self.open_logs_after_crash();
                                }
                            } else {
                                // A run that ended well: a later refusal is fixed on its own again.
                                self.auto_prepared = None;
                            }
                        }
                        Job::Server => {}
                    }
                }
            }
        }
        // A start that ended (the game started, or it failed) is on no step.
        self.play_step.settle(self.starting_client.is_some());
        changed |= self.servers_tick();
        changed |= self.mods_tick(window, cx);
        changed |= self.github_tick();
        changed |= self.native_log_read(cx);
        changed |= self.toast_tick();
        changed |= self.mods_message_tick();
        changed |= self.console.tick_copy(Instant::now());
        if self.page == Page::Play && self.home_tab == home_tabs::HomeTab::Console {
            self.refresh_console(cx);
        }
        changed |= home::getting_ready_live() && !motion::still();
        changed |= specimen::wanted() && !motion::still();
        if let Some(sign_in) = &self.sign_in {
            if let Some(state) = sign_in_change(&mut self.sign_in_state, sign_in.state()) {
                if let SignInState::Done(Ok(ref account)) = state {
                    self.auth_busy.remove(&account.uuid);
                    self.sign_in_target = None;
                    self.accounts = Accounts::load();
                    self.load_profile_heads();
                    self.load_auth_statuses(false);
                    // Sign-in refuses accounts that don't own the game.
                    self.owner = Some(true);
                    self.owner_screen_open = false;
                    self.client_error = None;
                    if !self.settings.owner_notice_seen {
                        self.settings.owner_notice_seen = true;
                        self.save_settings();
                    }
                }
                changed = true;
            }
        }
        if !self.checking_updates
            && self
                .checked
                .is_some_and(|at| at.elapsed() > backend::CHECK_EVERY)
        {
            self.check_updates(false);
            // The tiles switch to "Checking…": redraw without waiting for
            // the answer.
            changed = true;
        }
        self.renew_ahead_of_play();
        // A Play that waited for its version, or for another start (a pre-launch command's
        // Stop among it) to finish, starts as soon as nothing else is starting.
        changed |= self.start_queued_play();
        changed |= self.refresh_native_prepare();
        if changed {
            cx.notify();
        }
    }
}

/// What a preparation for `tag` that ended with `error` says: its error, or, when it ended
/// without one but `ready` finds `tag` still not prepared, that, rather than nothing.
fn prepare_outcome(
    error: Option<String>,
    tag: Option<&str>,
    ready: impl Fn(&str) -> bool,
) -> Option<String> {
    error.or_else(|| tag.filter(|tag| !ready(tag)).map(not_prepared_after))
}

/// What the error of the preparation of `tag` offers: the download from Mojang when the folders
/// lacked a library ([`backend::prepare_offers_mojang`]), for that version even if another is
/// selected by the time it is pressed.
fn prepare_fix_after(failed: bool, offers_mojang: bool, tag: Option<&str>) -> Option<PrepareFix> {
    tag.filter(|_| failed && offers_mojang)
        .map(|tag| PrepareFix::Mojang(tag.to_owned()))
}

/// What Home's Prepare notice says, and the action it offers. The selected instance's pinned
/// version that is missing (`pin`) comes first: Play refuses it, so an older error about another
/// version, with that version's action, would point the player the wrong way. Then the last
/// preparation's `error` with its `fix`; `gone` words the missing version.
pub(crate) fn prepare_notice_choice(
    pin: Option<&str>,
    error: Option<String>,
    fix: Option<PrepareFix>,
    gone: impl Fn(&str) -> String,
) -> Option<(String, Option<PrepareFix>)> {
    match (pin, error) {
        (Some(pin), _) => Some((gone(pin), Some(PrepareFix::Reinstall(pin.to_owned())))),
        (None, Some(error)) => Some((error, fix)),
        (None, None) => None,
    }
}

/// What Home says when a preparation ended without an error but `tag` still isn't prepared: the
/// game can't start, and the button alone would only offer the same step again.
fn not_prepared_after(tag: &str) -> String {
    crate::i18n::trf(
        "The preparation of {version} ended, but its files are still not ready, so the game can't start.",
        &[("version", tag)],
    )
}

/// The stale notice for the releases list the window just read, if it is old.
fn stale_list() -> Option<String> {
    let snapshot = horizon_launcher::dist::snapshot().ok()?;
    let issued_at = snapshot
        .list(horizon_release_sign::dist::Kind::Releases)
        .ok()?
        .issued_at
        .clone();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_secs();
    horizon_launcher::dist::stale_notice(issued_at.as_deref(), now)
}

fn format_start_crash_action(action: backend::StartCrashAction, home: &std::path::Path) -> String {
    let home_str = home.display().to_string();
    match action {
        backend::StartCrashAction::Switched { crashed, api_label } => trf(
            "Horizon's {crashed} renderer crashed while starting on this graphics card, so the \
             game now uses {api}. Press Play to start it again. Video Settings > Graphics API \
             switches back.",
            &[("crashed", crashed), ("api", api_label)],
        ),
        backend::StartCrashAction::EnvOverride { crashed, var_name } => trf(
            "Horizon's {crashed} renderer crashed while starting on this graphics card. Settings \
             in {home} were left unchanged because environment variable {var_name} is set; unset \
             or change {var_name} before starting again.",
            &[
                ("crashed", crashed),
                ("home", &home_str),
                ("var_name", var_name),
            ],
        ),
        backend::StartCrashAction::Manual {
            crashed,
            chosen,
            source,
            fallback,
        } => match (crashed == chosen, source, fallback) {
            (
                true,
                backend::ManualApiSource::HorizonGraphics,
                Some((fallback_key, fallback_label)),
            ) => trf(
                "Horizon's {crashed} renderer crashed while starting on this graphics card. \
                 {chosen} was kept because it is set in your graphics settings; change \
                 graphicsApi:{fallback_key} in {home}/horizon-graphics.txt to use \
                 {fallback_label}.",
                &[
                    ("crashed", crashed),
                    ("chosen", chosen),
                    ("fallback_key", fallback_key),
                    ("home", &home_str),
                    ("fallback_label", fallback_label),
                ],
            ),
            (
                true,
                backend::ManualApiSource::OptionsTxt,
                Some((fallback_key @ ("opengl" | "vulkan"), fallback_label)),
            ) => trf(
                "Horizon's {crashed} renderer crashed while starting on this graphics card. \
                 {chosen} was kept because preferredGraphicsBackend is set in {home}/options.txt; \
                 change preferredGraphicsBackend to \"{fallback_key}\" in {home}/options.txt \
                 (or set graphicsApi:{fallback_key} in {home}/horizon-graphics.txt) to use \
                 {fallback_label}.",
                &[
                    ("crashed", crashed),
                    ("chosen", chosen),
                    ("home", &home_str),
                    ("fallback_key", fallback_key),
                    ("fallback_label", fallback_label),
                ],
            ),
            (true, backend::ManualApiSource::OptionsTxt, Some((fallback_key, fallback_label))) => {
                trf(
                    "Horizon's {crashed} renderer crashed while starting on this graphics card. \
                 {chosen} was kept because preferredGraphicsBackend is set in {home}/options.txt; \
                 set graphicsApi:{fallback_key} in {home}/horizon-graphics.txt to use \
                 {fallback_label}.",
                    &[
                        ("crashed", crashed),
                        ("chosen", chosen),
                        ("home", &home_str),
                        ("fallback_key", fallback_key),
                        ("fallback_label", fallback_label),
                    ],
                )
            }
            (
                false,
                backend::ManualApiSource::HorizonGraphics,
                Some((fallback_key, fallback_label)),
            ) => trf(
                "Horizon's {crashed} fallback renderer crashed while starting on this graphics \
                 card ({chosen} is set in {home}/horizon-graphics.txt and could not start). Set \
                 graphicsApi:{fallback_key} in {home}/horizon-graphics.txt to use \
                 {fallback_label}.",
                &[
                    ("crashed", crashed),
                    ("chosen", chosen),
                    ("home", &home_str),
                    ("fallback_key", fallback_key),
                    ("fallback_label", fallback_label),
                ],
            ),
            (false, backend::ManualApiSource::OptionsTxt, Some((fallback_key, fallback_label))) => {
                trf(
                    "Horizon's {crashed} fallback renderer crashed while starting on this graphics \
                 card ({chosen} is set in {home}/options.txt and could not start). Set \
                 graphicsApi:{fallback_key} in {home}/horizon-graphics.txt to use \
                 {fallback_label}.",
                    &[
                        ("crashed", crashed),
                        ("chosen", chosen),
                        ("home", &home_str),
                        ("fallback_key", fallback_key),
                        ("fallback_label", fallback_label),
                    ],
                )
            }
            (true, _, None) => trf(
                "Horizon's {crashed} renderer crashed while starting on this graphics card. \
                 {chosen} was kept in {home}; no other working graphics API is available in your \
                 settings.",
                &[
                    ("crashed", crashed),
                    ("chosen", chosen),
                    ("home", &home_str),
                ],
            ),
            (false, _, None) => trf(
                "Horizon's {crashed} fallback renderer crashed while starting on this graphics \
                 card ({chosen} is set in {home} and could not start).",
                &[
                    ("crashed", crashed),
                    ("chosen", chosen),
                    ("home", &home_str),
                ],
            ),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_mojang_download_offer_keeps_the_version_that_failed() {
        assert_eq!(
            prepare_fix_after(true, true, Some("v-a")),
            Some(PrepareFix::Mojang("v-a".into()))
        );
        assert_eq!(prepare_fix_after(true, false, Some("v-a")), None);
        assert_eq!(prepare_fix_after(false, true, Some("v-a")), None);
    }

    /// Prepare failed for A, then an instance pinned to the missing B was selected: B's notice
    /// and Reinstall, never A's Mojang retry.
    #[test]
    fn a_missing_pin_outranks_an_older_prepare_error() {
        let gone = |tag: &str| format!("{tag} is gone");
        let a_failed = || Some("A's files are incomplete".to_string());
        let a_fix = || Some(PrepareFix::Mojang("v-a".into()));
        assert_eq!(
            prepare_notice_choice(Some("v-b"), a_failed(), a_fix(), gone),
            Some((
                "v-b is gone".into(),
                Some(PrepareFix::Reinstall("v-b".into()))
            ))
        );
        assert_eq!(
            prepare_notice_choice(None, a_failed(), a_fix(), gone),
            Some(("A's files are incomplete".into(), a_fix()))
        );
        assert_eq!(prepare_notice_choice(None, None, None, gone), None);
    }

    #[test]
    fn a_preparation_that_leaves_its_version_unprepared_says_so() {
        let failed = Some("Exited with 1".to_string());
        assert_eq!(
            prepare_outcome(failed.clone(), Some("v1"), |_| false),
            failed
        );
        assert_eq!(prepare_outcome(None, Some("v1"), |_| true), None);
        assert_eq!(prepare_outcome(None, None, |_| false), None);
        assert_eq!(
            prepare_outcome(None, Some("v1"), |_| false),
            Some(not_prepared_after("v1"))
        );
    }

    #[test]
    fn start_crash_guidance_names_explicit_fallback_without_auto_or_default() {
        let home = std::path::Path::new("/tmp/horizon-inst");
        // Manual Vulkan on Windows via options.txt must recommend graphicsApi:dx12, never "default".
        let msg = format_start_crash_action(
            backend::StartCrashAction::Manual {
                crashed: "Vulkan",
                chosen: "Vulkan",
                source: backend::ManualApiSource::OptionsTxt,
                fallback: Some(("dx12", "DirectX 12")),
            },
            home,
        );
        assert!(msg.contains("graphicsApi:dx12"), "{msg}");
        assert!(msg.contains("/tmp/horizon-inst"), "{msg}");
        assert!(!msg.contains("default"), "{msg}");
        assert!(!msg.contains("auto"), "{msg}");

        // Manual Vulkan on Linux via horizon-graphics.txt must recommend graphicsApi:opengl, never "auto".
        let linux_msg = format_start_crash_action(
            backend::StartCrashAction::Manual {
                crashed: "Vulkan",
                chosen: "Vulkan",
                source: backend::ManualApiSource::HorizonGraphics,
                fallback: Some(("opengl", "OpenGL")),
            },
            home,
        );
        assert!(linux_msg.contains("graphicsApi:opengl"), "{linux_msg}");
        assert!(!linux_msg.contains("auto"), "{linux_msg}");

        // Two env vars set names both.
        let env_msg = format_start_crash_action(
            backend::StartCrashAction::EnvOverride {
                crashed: "OpenGL",
                var_name: "WGPU_BACKEND and HORIZON_GRAPHICS_API",
            },
            home,
        );
        assert!(env_msg.contains("WGPU_BACKEND"), "{env_msg}");
        assert!(env_msg.contains("HORIZON_GRAPHICS_API"), "{env_msg}");
    }
}
