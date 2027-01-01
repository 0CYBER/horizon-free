use super::*;
use horizon_launcher::held_update;
use horizon_launcher::native_mods::prepare_first::{self, Next, Snapshot, Waiting};
use horizon_launcher::native_mods::BackUp;

pub(super) struct Pending {
    waiting: Waiting,
    // Resolved once when we start waiting, never from disk on the redraw path.
    version: Option<String>,
    shown: Option<(home::Preparation, u64)>,
}

impl Pending {
    pub fn step(&self) -> Option<backend::PrepareStep> {
        self.shown.map(|(sample, _)| sample.step)
    }
}

/// An update to `base` whose mods change with it. `after` holds the native mods as they are then:
/// what is built and allowed; the instance's own change once the build is there.
pub(super) struct Along {
    /// As it was when Update was pressed.
    instance: instances::Instance,
    base: String,
    check: held_update::Check,
    after: std::sync::Arc<held_update::NativeAfter>,
}

impl Launcher {
    /// Both recovery choices rebuild the installed set, including the usual consent,
    /// world checks and backups. Never switch directly to a stale executable.
    pub(crate) fn retry_start(&mut self, retry: native_mods::Recovery, previous: bool) -> bool {
        let Some(instance) = self
            .selected_instance()
            .filter(|i| retry.applies(i))
            .cloned()
        else {
            return false;
        };
        if self.native_step.is_some()
            || self.running_instances().contains(&instance.id.as_str())
            || self.starting_client.is_some()
            || held_update::unchanged(&instance).is_err()
        {
            return false;
        }
        let (base, agreed) = if previous {
            let Some(old) = retry
                .previous(&instance)
                .filter(|tag| self.installed.contains(tag))
            else {
                return false;
            };
            retry.go_back(old)
        } else {
            retry.retry()
        };
        self.crash = None;
        self.native_along = None;
        self.play_after_build = Some(instance.id.clone());
        self.go(Page::Play);
        self.home_tab = home_tabs::HomeTab::Mods;
        self.build_native_for(instance, Some(base), agreed);
        true
    }

    /// The update card's Update: gets the mods that change with it first, if any, then builds on
    /// `to`. Until the build is there nothing of the instance changes.
    pub(super) fn update_native(
        &mut self,
        to: String,
        back_up: BackUp,
        along: Option<held_update::Check>,
        cx: &mut Context<Self>,
    ) {
        if self.native_step.is_some() {
            return;
        }
        self.ask_if_unfetched();
        self.native_along = None;
        let Some(instance) = self.selected_instance().cloned() else {
            return;
        };
        let Some(check) = along else {
            return self.build_native_for(instance, Some(to), back_up);
        };
        self.native_for = Some(instance.id.clone());
        self.native_failed_request = Some((instance.id.clone(), Some(to.clone()), back_up.clone()));
        self.native_error = None;
        self.native_done = None;
        self.native_progress = None;
        self.native_stopping = false;
        native_mods::arm_cancel();
        self.native_step = Some(tr("Downloading the new mod versions…").into());
        let work = cx.background_executor().spawn(async move {
            let after = held_update::native_after(&instance, &check);
            (instance, check, after)
        });
        cx.spawn(async move |this, cx| {
            let (instance, check, after) = work.await;
            let _ = this.update(cx, |this, cx| {
                this.native_step = None;
                let stopped = std::mem::take(&mut this.native_stopping);
                match after {
                    _ if stopped => this.native_done = Some(tr(native_mods::CANCELLED).into()),
                    Ok(held_update::NativePlan::Failed(failed)) => {
                        *this.mods.native_update.borrow_mut() = None;
                        let error = failed.said.join("\n");
                        this.native_log_preflight(&error);
                        if this
                            .selected_instance()
                            .is_some_and(|i| i.id == instance.id)
                            && this
                                .held_builds()
                                .is_some_and(|(on, to)| on == check.on && to == check.to)
                        {
                            this.held_updated(Ok(held_update::Again::of(
                                &instance.id,
                                &check,
                                held_update::Outcome::Failed(*failed),
                            )));
                        } else {
                            this.native_error = Some(error);
                        }
                    }
                    Ok(held_update::NativePlan::Ready(after))
                        if held_update::needs_no_build(&instance, &check, &after) =>
                    {
                        this.update_unbuilt(instance, check, cx);
                    }
                    Ok(held_update::NativePlan::Ready(after)) => {
                        this.native_along = Some(Along {
                            instance: instance.clone(),
                            base: to.clone(),
                            check,
                            after: after.into(),
                        });
                        this.build_native_for(instance, Some(to), back_up);
                    }
                    Err(error) => {
                        // Checked again: the card may have another plan now.
                        *this.mods.native_update.borrow_mut() = None;
                        this.native_log_preflight(&error);
                        this.native_error = Some(error);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The rest of [`Self::update_native`] when no native mod remains: the new mods are put in
    /// place and the instance leaves its native build, with nothing to compile.
    fn update_unbuilt(
        &mut self,
        instance: instances::Instance,
        check: held_update::Check,
        cx: &mut Context<Self>,
    ) {
        // This update owns the card: a tools install for an earlier build must not end on it.
        self.native_tools_install = None;
        self.native_step = Some(tr("Downloading the new mod versions…").into());
        let work = cx
            .background_executor()
            .spawn(async move { held_update::switch_unbuilt(&instance, &check) });
        cx.spawn(async move |this, cx| {
            let done = work.await;
            let _ = this.update(cx, |this, cx| {
                this.unbuilt_done(done);
                cx.notify();
            });
        })
        .detach();
    }

    /// Ends [`Self::update_unbuilt`] on the card.
    fn unbuilt_done(&mut self, done: Result<(), String>) {
        self.native_step = None;
        self.native_stopping = false;
        *self.mods.native_update.borrow_mut() = None;
        match done {
            Ok(()) => {
                self.instance_mods_changed();
                self.mods.reload_pending = true;
            }
            Err(error) if error == native_mods::CANCELLED => {
                self.native_done = Some(tr(native_mods::CANCELLED).into());
            }
            Err(error) => {
                self.native_log_preflight(&error);
                self.native_error = Some(error);
            }
        }
        self.reload_instances();
    }

    /// The update a build of instance `id` on `base` is, when its mods change with it.
    fn along(&self, id: &str, base: Option<&str>) -> Option<&Along> {
        let along = self.native_along.as_ref()?;
        (along.instance.id == id && base == Some(along.base.as_str())).then_some(along)
    }

    /// The game folder whose native mods a build of `instance` on `base` takes.
    pub(super) fn native_home(
        &self,
        instance: &instances::Instance,
        base: Option<&str>,
    ) -> std::path::PathBuf {
        self.along(&instance.id, base)
            .map_or_else(|| instance.home.clone(), |a| a.after.home.path().to_owned())
    }

    /// Goes on with the build the permission question was about.
    pub(super) fn build_native_allowed(&mut self, build: native_consent::Build) {
        let (id, base, back_up) = build.request;
        let instance = match instances::find_id(&id) {
            Ok(instance) => instance,
            Err(error) => return self.refuse_native_build(id, error),
        };
        if instance.home != build.home
            || self.native_home(&instance, base.as_deref()) != build.source
        {
            return self.refuse_native_build(
                id,
                tr("The instance changed. Review its mods again before building.").into(),
            );
        }
        self.build_native_for(instance, base, back_up);
    }

    /// Records why a build failed. A mod's own compile failure reads as plain words with a way
    /// on; the compiler's text stays in the build log. `enabled` are the mods that were built.
    pub(super) fn native_failed(&mut self, error: String, enabled: &[String]) {
        let (text, failed) = failure_message(error, enabled);
        self.native_error = Some(text);
        if !failed.is_empty() {
            self.native_failed_mods = failed;
        }
    }

    /// Builds the selected instance's native mods, once the player accepted the warning. The
    /// build stays on the Horizon the instance plays (`native_mods::base_for`), unless the
    /// warning was Update's: then it moves to that newer Horizon.
    pub(super) fn build_native(&mut self) {
        self.ask_if_unfetched();
        self.build_native_on(None, BackUp::Ask)
    }

    /// A build is pressed again: after one that ended on the lists or the mod tools, the lists are
    /// asked for now. Any other failure, a compile error say, needs no network.
    fn ask_if_unfetched(&mut self) {
        if std::mem::take(&mut self.native_unfetched) {
            backend::ask_lists_again();
        }
    }

    /// [`Self::build_native`] on `base` when given (an update's newer release or Nightly) instead
    /// of the Horizon the instance plays; `back_up` is what the player agreed to about
    /// the worlds saved with mods the build switches off.
    pub(super) fn build_native_on(&mut self, base: Option<String>, back_up: BackUp) {
        if let Some(instance) = self.selected_instance().cloned() {
            self.build_native_for(instance, base, back_up);
        }
    }

    /// [`Self::build_native_on`] for `instance` itself, whichever is selected now: the build
    /// tools' Install resumes the build that failed for it, even if the player selected
    /// another instance meanwhile. The request is kept (`native_failed_request`), with the
    /// base it resolves to, so that resume builds what failed.
    pub(super) fn build_native_for(
        &mut self,
        instance: instances::Instance,
        base: Option<String>,
        back_up: BackUp,
    ) {
        if self.picker.builds.busy() || self.native_step.is_some() {
            return;
        }
        // A build starting now owns the card: an Install still running for an earlier
        // failure must not clear or replace this build's end when it finishes.
        self.native_tools_install = None;
        // Not an update: it takes the instance's own mods, not those an earlier update got.
        if base.is_none() {
            self.native_along = None;
        }
        self.native_failed_request = Some((instance.id.clone(), base.clone(), back_up.clone()));
        let along = self.along(&instance.id, base.as_deref());
        if let Some(Err(error)) = along.map(|along| held_update::unchanged(&along.instance)) {
            self.native_along = None;
            *self.mods.native_update.borrow_mut() = None;
            self.refuse_native_build(instance.id.clone(), error);
            return;
        }
        let home = self.native_home(&instance, base.as_deref());
        if self.refuse_unreadable(&instance.id, &home) {
            return;
        }
        // The whole group runs together. A new member, dependency or edit
        // needs a fresh decision, without changing the selection on Cancel.
        let unconsented = native_status::unconsented_build(&self.settings, &home, &instance.home);
        if !unconsented.is_empty() {
            let mods = native_status::enabled_names(&home)
                .into_iter()
                .filter(|(id, _)| unconsented.contains(id))
                .map(|(id, manifest_name)| self.native_mod_named(&id, Some(&manifest_name)))
                .collect();
            self.pending_consent = Some(PendingConsent::build_for(
                mods,
                home,
                instance.home,
                (instance.id, base, back_up),
            ));
            return;
        }
        self.pending_consent = None;
        self.native_error = None;
        self.native_failed_mods.clear();
        self.native_unreadable.clear();
        self.native_worlds = None;
        self.mods.unbuilt = None;
        // This attempt's own log, starting empty: an open panel shows it rather than the last
        // attempt's (`native_log_page`).
        self.native_log_reset();
        self.native_for = Some(instance.id.clone());
        if base.is_none() && instance.held.on.is_some() {
            if let Some(tag) = instance.missing_pin(&self.installed) {
                self.refuse_native_build(instance.id.clone(), backend::version_gone(tag));
                return;
            }
        }
        let plays = self.version_of(&instance).cloned();
        let base = base.or_else(|| native_mods::base_for(plays.as_deref(), &self.installed, false));
        let Some(base) = base else {
            let error = tr("Install Horizon first.").to_string();
            self.native_log_preflight(&error);
            self.native_error = Some(error);
            return;
        };
        // The base this build resolved to, kept with its instance: a plain build resumed
        // after installing the tools builds that base, not the one played when it resumes.
        self.native_failed_request =
            Some((instance.id.clone(), Some(base.clone()), back_up.clone()));
        if let Err(e) = native_mods::installed_mods(&home).and_then(native_mods_to_build) {
            self.native_log_preflight(&e);
            self.native_error = Some(e);
            return;
        }
        // Not prepared: the window prepares the base as Prepare & play does, never the command
        // line's hint (#18659). The build keeps this instance and base while it waits.
        let waiting = Waiting {
            needs: backend::prepared_in(&base),
            snapshot: self.native_snapshot(&instance, base, back_up),
            started: false,
        };
        self.native_go(waiting, None, None);
    }

    /// Refuses a build of instance `id` before it starts, saying why: on that instance's card,
    /// which shows no other instance's errors, and in the build and launcher logs. A build under
    /// way keeps the card, which then says it is building.
    pub(super) fn refuse_native_build(&mut self, id: String, error: String) {
        horizon_launcher::launcher_log::outcome("Start native mod build", false);
        self.native_log_preflight(&error);
        if self.native_step.is_some() {
            return;
        }
        self.play_after_build = None;
        self.native_done = None;
        self.native_failed_mods.clear();
        self.native_unreadable.clear();
        self.native_worlds = None;
        self.native_for = Some(id);
        self.native_error = Some(error);
    }

    /// Refuses the build when mods in `home` can't be read, naming them. A mod that cannot be read
    /// has no digest to consent to: asking would loop (allow records nothing for it, the next ask
    /// names it again), so it is reported for repair, with the card's Remove buttons.
    pub(super) fn refuse_unreadable(&mut self, id: &str, home: &std::path::Path) -> bool {
        let unreadable = native_status::unreadable_enabled(home);
        if unreadable.is_empty() {
            return false;
        }
        let error = trf(
            "These native mods can't be read, so they can't be allowed: {mods}. \
             Remove or reinstall them, then build again.",
            &[("mods", &unreadable.join(", "))],
        )
        .to_string();
        self.refuse_native_build(id.to_owned(), error);
        self.native_unreadable = native_status::unreadable_files(home);
        true
    }

    /// A build waiting for a preparation looks again: one just ended (the version it prepared
    /// and its error as the window shows it), or an install did.
    pub(super) fn native_look_again(&mut self, ended: Option<&str>, error: Option<&str>) {
        if let Some(pending) = self.native_prepare_first.take() {
            self.native_progress = None;
            self.native_go(pending.waiting, ended, error);
        }
    }

    /// Builds `waiting`, prepares its base first, waits, or drops it ([`prepare_first::next`]).
    fn native_go(&mut self, mut waiting: Waiting, ended: Option<&str>, error: Option<&str>) {
        // One preparation runs at a time: once one ended, none of this build's runs.
        if ended.is_some() {
            waiting.started = false;
        }
        let instance = instances::list()
            .into_iter()
            .find(|i| i.id == waiting.snapshot.instance);
        let (base, back_up) = (&waiting.snapshot.base, &waiting.snapshot.back_up);
        let now = prepare_first::Now {
            snapshot: instance
                .as_ref()
                .map(|i| self.native_snapshot(i, base.clone(), back_up.clone())),
            preparing: self.preparing,
            installing: self.installing.as_ref().map(|(tag, _)| tag.as_str()),
            ended: ended.map(|tag| (tag, error)),
        };
        match prepare_first::next(&waiting, &now, backend::ready) {
            Next::Build => match instance {
                Some(instance) => {
                    self.native_step = None;
                    let Snapshot { base, back_up, .. } = waiting.snapshot;
                    self.start_native_build(instance, base, back_up);
                }
                // `next` builds only an instance it found.
                None => self.native_step = None,
            },
            Next::Prepare => {
                let needs = waiting.needs.clone();
                let started = self.prepare_version(needs.clone(), backend::MinecraftFrom::Install);
                waiting.started = true;
                self.wait_for_prepare(waiting);
                // Refused before a preparation ran (its base was deleted): no preparation will
                // end to wake the build, so it reads the refusal as a preparation that failed.
                if !started {
                    let error = self.prepare_error.clone();
                    self.native_look_again(Some(&needs), error.as_deref());
                }
            }
            Next::Wait => self.wait_for_prepare(waiting),
            Next::Stop(error) => {
                self.native_step = None;
                self.play_after_build = None;
                self.native_log_preflight(&error);
                self.native_error = Some(error);
            }
        }
    }

    /// What a build of `instance` on `base` depends on now ([`Snapshot`]).
    fn native_snapshot(
        &self,
        instance: &instances::Instance,
        base: String,
        back_up: BackUp,
    ) -> Snapshot {
        let plays = self.version_of(instance).cloned();
        let home = self.native_home(instance, Some(&base));
        let consent =
            native_status::unconsented_build(&self.settings, &home, &instance.home).is_empty();
        Snapshot::of(instance, plays, base, back_up, consent)
    }

    /// An install or a different preparation can also hold up this build. Only follow the
    /// preparation of its own base. Every install/prepare exit re-evaluates this wait.
    pub(super) fn wait_for_prepare(&mut self, waiting: Waiting) {
        let version = self
            .prepare_job
            .as_ref()
            .filter(|job| self.preparing && backend::prepared_in(&job.tag) == waiting.needs)
            .map(|_| backend::game_version(&waiting.needs));
        self.native_prepare_first = Some(Pending {
            waiting,
            version,
            shown: None,
        });
        if !self.refresh_native_prepare() {
            self.native_step = Some(tr("Getting ready…").into());
            self.native_progress = None;
        }
    }

    /// Download counts change independently of log messages. Sample them on the window's
    /// normal message tick and only rebuild the text when something moved.
    pub(super) fn refresh_native_prepare(&mut self) -> bool {
        let Some(pending) = &mut self.native_prepare_first else {
            return false;
        };
        let Some(version) = &pending.version else {
            return false;
        };
        let sample = home::Preparation::current();
        let key = (sample, self.log_revision);
        if pending.shown == Some(key) {
            return false;
        }
        pending.shown = Some(key);
        let (label, progress) = waiting_status(sample, version, self.prepare_log.back());
        self.native_step = Some(label);
        self.native_progress = Some(progress);
        true
    }

    /// Starts building `instance`'s native mods on `base`, on a thread; `Msg::Native` ends it.
    fn start_native_build(&mut self, instance: instances::Instance, base: String, back_up: BackUp) {
        // The mods this build is given: its failure is read against them, even if another
        // instance is selected by the time it ends.
        let home = self.native_home(&instance, Some(&base));
        let along = self.along(&instance.id, Some(&base));
        let along = along.map(|a| (a.instance.clone(), a.check.clone(), a.after.clone()));
        self.native_built_mods = native_status::enabled(&home)
            .into_iter()
            .map(|(id, ..)| id)
            .collect();
        // Cleared here, on the window's thread before Stop shows, and not by the worker: a Stop
        // pressed before the worker runs must still end this build.
        native_mods::arm_cancel();
        self.native_step = Some(tr("Starting the build").into());
        self.native_stopping = false;
        self.native_progress = None;
        // The first build downloads the compiler: the card says so, with its size.
        self.first_build = horizon_launcher::rust_toolchain::installed()
            .is_none()
            .then(|| horizon_launcher::rust_toolchain::host().map(|h| h.download_bytes()))
            .flatten();
        self.native_done = None;
        let tx = self.tx.clone();
        let done = self.tx.clone();
        // The worker builds the instance and base the request captured, staging its mods into
        // the shared folder only once it has its turn and lease. The result goes to the window
        // as soon as the build ends, before the old-build cleanup that follows on this thread;
        // a panic still sends one (#18669).
        std::thread::spawn(move || {
            native_mods::deliver_once(
                |deliver| {
                    let agreed = back_up.clone();
                    let switch = along.as_ref().map(|(was, check, after)| {
                        |built: &str| held_update::switch_native(was, check, after, &agreed, built)
                    });
                    native_mods::build_then(
                        &base,
                        || native_mods::stage_for_build(&home).and_then(native_mods_to_build),
                        true,
                        &instance,
                        None,
                        native_mods::Asked {
                            caller: native_mods::Caller::Window,
                            back_up,
                            diagnostics: native_mods::Diagnostics::default(),
                        },
                        |step| {
                            let _ = tx.send(Msg::NativeProgress(step.shown(), step.progress()));
                        },
                        |inventory| {
                            let (reply, answer) = std::sync::mpsc::channel();
                            tx.send(Msg::NativeRegistryConsent(inventory.clone(), reply))
                                .is_ok()
                                && answer.recv().unwrap_or(false)
                        },
                        switch
                            .as_ref()
                            .map(|switch| (home.as_path(), switch as &native_mods::Switch<'_>)),
                        deliver,
                    )
                },
                |result| {
                    let _ = done.send(Msg::Native(result));
                },
            );
            horizon_launcher::storage::eviction::request_cleanup();
        });
    }

    /// Drop the pending request before an install or the preparation's Exit
    /// can notice that the files are ready and start the cancelled build.
    pub(super) fn cancel_dependent_build(&mut self, base: &str) {
        if self
            .native_prepare_first
            .take_if(|pending| pending.waiting.depends_on(base))
            .is_some()
        {
            self.play_after_build = None;
            self.native_step = None;
            self.native_progress = None;
            self.native_done = Some(tr(native_mods::CANCELLED).into());
        }
    }

    /// The build card's Stop: the build under way, or one waiting for a preparation. A
    /// preparation this build started stops too, as Home's Cancel stops it; one the player
    /// started goes on.
    pub(super) fn stop_native_build(&mut self) {
        self.play_after_build = None;
        match self.native_prepare_first.take() {
            Some(pending) => {
                self.native_progress = None;
                if pending.waiting.started {
                    self.cancel_preparation();
                }
                self.native_step = None;
                self.native_done = Some(tr(native_mods::CANCELLED).into());
            }
            // A download or unpack under way can take a moment to see the stop: the card says
            // so at once, and the build's later steps don't replace it.
            None if self.native_step.is_some() => {
                native_mods::cancel();
                self.native_stopping = true;
                self.native_step = Some(tr("Stopping the build…").into());
            }
            None => native_mods::cancel(),
        }
    }
}

fn waiting_status(
    preparation: home::Preparation,
    version: &str,
    last: Option<&String>,
) -> (String, native_mods::Progress) {
    let label = preparation.label(version, last.filter(|line| !line.trim().is_empty()));
    let progress = native_mods::Progress {
        stage: native_mods::Stage::Prepare,
        fraction: preparation.fraction(),
    };
    if label.is_empty() {
        (tr("Getting ready…").into(), progress)
    } else {
        (label, progress)
    }
}

/// Refuse the staged folder when its mods can't be read.
fn native_mods_to_build(folder: std::path::PathBuf) -> Result<std::path::PathBuf, String> {
    native_mods::bundles(&folder)?;
    Ok(folder)
}

/// What a failed build says, and the mods that stopped it: a mod's own compile failure, or its
/// build script, features or Cargo.toml sections the build refuses, in plain words naming it, read
/// against `built`, the mods the build was given (never the instance selected when it ends); any other
/// failure as it is.
fn failure_message(error: String, built: &[String]) -> (String, Vec<String>) {
    if let Some(id) = native_mods::compile_failed_mod(&error, built) {
        return (native_mods::fit::compile_failed(id), vec![id.clone()]);
    }
    match native_mods::refused_mod(&error, built) {
        Some((id, refusal)) => (refusal.plain(), vec![id.clone()]),
        None => (error, Vec::new()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_launcher::browser::installed::{Entry, Installed};

    /// RD-0137: a build refused for a mod that can't be read said so on no card, so Build did
    /// nothing. Every way into a build names the mod on the selected instance, and it can be
    /// removed from there.
    #[gpui::test]
    fn a_build_refused_for_an_unreadable_mod_says_so(cx: &mut gpui::TestAppContext) {
        // Settings and instances are process-global: an isolated process of its own.
        const CHILD: &str = "HORIZON_UNREADABLE_BUILD_TEST";
        if std::env::var_os(CHILD).is_none() {
            let root = tempfile::tempdir().unwrap();
            let mut child = std::process::Command::new(std::env::current_exe().unwrap());
            child.args([
                "--include-ignored",
                "--exact",
                "native_build::tests::a_build_refused_for_an_unreadable_mod_says_so",
            ]);
            for name in [
                "HORIZON_HOME",
                "HORIZON_LAUNCHER_HOME",
                "XDG_DATA_HOME",
                "XDG_CONFIG_HOME",
                "HORIZON_LAUNCHER_TRASH",
                "HORIZON_LAUNCHER_CLIPBOARD",
                "HORIZON_LAUNCHER_DESKTOP",
            ] {
                child.env(name, root.path().join(name));
            }
            child
                .env(CHILD, "1")
                .env("HORIZON_LAUNCHER_NO_SELF_UPDATE", "1");
            assert!(child.status().unwrap().success());
            return;
        }
        let folder = instances::selected().home.join(native_mods::INSTALLED);
        std::fs::create_dir_all(&folder).unwrap();
        let broken = folder.join("broken.hmod");
        std::fs::write(&broken, "not a zip").unwrap();
        let (launcher, cx) = cx.add_window_view(Launcher::new);
        launcher.update(cx, |this, _| {
            let id = this.selected_instance().unwrap().id.clone();
            for press in [
                Launcher::build_native,
                Launcher::request_native_build_consent,
            ] {
                this.native_for = None;
                this.native_error = None;
                this.play_after_build = Some(id.clone());
                press(this);
                assert_eq!(this.native_for.as_ref(), Some(&id));
                assert!(this.native_error.as_ref().unwrap().contains("broken"));
                assert!(this.pending_consent.is_none() && this.play_after_build.is_none());
            }
            // Replaced since the card was drawn: nothing is deleted.
            Launcher::build_native(this);
            write_mod(&broken, "fixed");
            this.remove_unreadable(&broken);
            assert!(broken.exists() && this.native_error.is_none());

            // A file nothing installed goes to the trash.
            std::fs::write(&broken, "not a zip").unwrap();
            this.remove_unreadable(&broken);
            let trash = std::env::var_os("HORIZON_LAUNCHER_TRASH").unwrap();
            assert!(!broken.exists() && std::path::Path::new(&trash).join("broken.hmod").is_file());

            // Only the broken file's entry goes, not another whose slug is its project id.
            let home = this.mods.home();
            let (good, twin) = (folder.join("good.hmod"), folder.join("twin.hmod"));
            write_mod(&good, "good");
            std::fs::write(&twin, "not a zip").unwrap();
            let installed = Installed {
                entries: vec![entry("a", "twin", "good"), entry("twin", "b", "twin")],
            };
            std::fs::write(
                home.join("mod-browser.json"),
                serde_json::to_vec(&installed).unwrap(),
            )
            .unwrap();
            this.remove_unreadable(&twin);
            assert!(good.exists() && !twin.exists());
            assert_eq!(Installed::load(&home).unwrap().entries[0].project, "a");

            // Another window selects a different instance during review.
            // Preflight on resume must still report the original one's file.
            this.request_native_build_consent();
            let Some(PendingConsent::Build(build)) = this.pending_consent.take() else {
                panic!("expected a build question");
            };
            let other = instances::create("Other", None).unwrap();
            instances::select(&other.id).unwrap();
            assert_eq!(instances::selected().id, other.id);
            std::fs::write(&broken, "not a zip").unwrap();
            this.native_for = None;
            this.native_error = None;
            this.build_native_allowed(*build);
            assert_eq!(this.native_for.as_ref(), Some(&id));
            assert!(this.native_error.as_ref().unwrap().contains("broken"));
        });
    }

    #[gpui::test]
    fn renewed_consent_keeps_play_until_declined(cx: &mut gpui::TestAppContext) {
        const CHILD: &str = "HORIZON_RENEWED_CONSENT_TEST";
        if std::env::var_os(CHILD).is_none() {
            crate::launcher_messages::tests::run_status_test(
                "native_build::tests::renewed_consent_keeps_play_until_declined",
                CHILD,
                "Player",
            );
            return;
        }
        let instance = instances::selected();
        let folder = instance.home.join(native_mods::INSTALLED);
        std::fs::create_dir_all(&folder).unwrap();
        write_mod(&folder.join("tick.hmod"), "tick");
        std::fs::write(instance.home.join("horizon-mods.txt"), "mod.tick:true\n").unwrap();
        let (launcher, cx) = cx.add_window_view(Launcher::new);
        let window = cx.window_handle();
        launcher.update(cx, |this, cx| {
            let id = instance.id;
            this.native_for = Some(id.clone());
            this.native_failed_request = Some((id.clone(), None, BackUp::Ask));
            this.play_after_build = Some(id.clone());
            this.tx
                .send(Msg::Native(Err(native_mods::Failed::NoConsent)))
                .unwrap();
            this.drain(window, cx);
            assert!(matches!(
                this.pending_consent,
                Some(PendingConsent::Build(_))
            ));
            assert_eq!(this.play_after_build.as_ref(), Some(&id));
            this.cancel_native_consent();
            assert!(this.play_after_build.is_none());
        });
    }

    /// Only a build that ended on the lists or the mod tools makes the next press ask for the
    /// lists: after a compile error an offline author waits for nothing.
    #[gpui::test]
    fn only_an_unfetched_build_asks_for_the_lists_again(cx: &mut gpui::TestAppContext) {
        const CHILD: &str = "HORIZON_UNFETCHED_BUILD_TEST";
        if std::env::var_os(CHILD).is_none() {
            crate::launcher_messages::tests::run_status_test(
                "native_build::tests::only_an_unfetched_build_asks_for_the_lists_again",
                CHILD,
                "Player",
            );
            return;
        }
        use native_mods::Failed;
        let (launcher, cx) = cx.add_window_view(Launcher::new);
        let window = cx.window_handle();
        launcher.update(cx, |this, cx| {
            let mut ended = |this: &mut Launcher, failed| {
                this.tx.send(Msg::Native(Err(failed))).unwrap();
                this.drain(window, cx);
                assert!(this.native_error.is_some());
                this.native_unfetched
            };
            assert!(ended(this, Failed::Unfetched("No connection".into())));
            // Nothing is installed, so the press ends before a build starts.
            this.build_native();
            assert!(!this.native_unfetched, "asked once");
            assert!(ended(this, Failed::Unfetched("No connection".into())));
            assert!(!ended(this, Failed::Other("error[E0308]".into())));
        });
    }

    #[gpui::test]
    fn an_update_without_a_build_ends_the_card_like_a_build(cx: &mut gpui::TestAppContext) {
        const CHILD: &str = "HORIZON_UNBUILT_CARD_TEST";
        if std::env::var_os(CHILD).is_none() {
            crate::launcher_messages::tests::run_status_test(
                "native_build::tests::an_update_without_a_build_ends_the_card_like_a_build",
                CHILD,
                "Player",
            );
            return;
        }
        let instance = instances::selected();
        let (launcher, cx) = cx.add_window_view(Launcher::new);
        launcher.update(cx, |this, cx| {
            this.unbuilt_done(Err(native_mods::CANCELLED.into()));
            assert!(this.native_error.is_none());
            assert!(this.native_done.is_some());

            this.mods.reload_pending = false;
            this.unbuilt_done(Ok(()));
            assert!(this.mods.reload_pending);

            this.native_tools_install = Some(("other".into(), None, BackUp::Ask));
            let check = held_update::Check {
                on: "nightly-a".into(),
                to: "nightly-b".into(),
                mods: Default::default(),
                worlds: Vec::new(),
            };
            this.update_unbuilt(instance, check, cx);
            assert!(this.native_tools_install.is_none());
        });
    }

    /// A readable native mod `id` at `path`.
    fn write_mod(path: &std::path::Path, id: &str) {
        use std::io::Write;
        let pin = "a".repeat(40);
        let manifest = format!(
            "id = '{id}'\nname = 'Tick'\nversion = '1.0'\napi = '0.2'\ncapabilities = ['registries']\n[native]\ngame = '26.3'\nhorizon = '{pin}'\nmixins = '{pin}'\n"
        );
        let mut zip = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
        for (name, text) in [
            ("horizon-mod.toml", manifest.as_str()),
            (
                "Cargo.toml",
                "[package]\nname = 'tick'\nversion = '1.0.0'\n",
            ),
            ("src/lib.rs", "pub fn hooks() {}\n"),
        ] {
            zip.start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(text.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
    }

    /// The browser's entry for `horizon-native-mods/<file>.hmod`.
    fn entry(project: &str, slug: &str, file: &str) -> Entry {
        Entry {
            source: horizon_launcher::browser::SourceId::Horizon,
            project: project.into(),
            slug: slug.into(),
            title: project.into(),
            kind: horizon_launcher::browser::Kind::Mod,
            version: "1".into(),
            number: "1".into(),
            file: format!("{}/{file}.hmod", native_mods::INSTALLED),
            checksum: String::new(),
            page: String::new(),
            dependency: false,
            verdict: None,
            skipped: Vec::new(),
            namespaces: Vec::new(),
            required_deps: Vec::new(),
            pinned_deps: Default::default(),
        }
    }

    #[test]
    fn waiting_build_follows_files_then_returns_to_the_preparation_log() {
        use backend::PrepareStep;
        let mut sample = home::Preparation {
            step: PrepareStep::Files,
            download: None,
        };
        assert_eq!(waiting_status(sample, "26.3", None).0, tr("Getting ready…"));
        let checking = "Checking Minecraft".to_string();
        assert_eq!(waiting_status(sample, "26.3", Some(&checking)).0, checking);

        sample.download = Some((250, 1000));
        let (label, progress) = waiting_status(sample, "26.3", Some(&checking));
        assert_eq!(
            label,
            "Downloading Minecraft 26.3 from Mojang · 250 of 1,000 files"
        );
        assert_eq!(progress.stage, native_mods::Stage::Prepare);
        assert_eq!(progress.fraction, Some(0.25));

        sample.step = PrepareStep::Java;
        sample.download = Some((4, 5));
        let (label, progress) = waiting_status(sample, "26.3", Some(&checking));
        assert_eq!(label, "Downloading from Mojang · 4 of 5 files");
        assert_eq!(build_mode::percent(Some(progress)), Some(12));

        sample.step = PrepareStep::Sounds;
        sample.download = None;
        let sounds = "Copying sounds".to_string();
        let (label, progress) = waiting_status(sample, "26.3", Some(&sounds));
        assert_eq!(label, sounds);
        assert_eq!(progress.fraction, None);
    }

    #[test]
    fn a_failure_after_switching_instances_is_read_against_the_mods_built() {
        let error = native_mods::failure(
            &native_mods::compiling_mod("fast-ore"),
            "exit status: 101",
            &["error[E0425]: cannot find value `speed` in this scope\n --> src/lib.rs:4:9".into()],
            &["error: could not compile `fast-ore` (lib) due to 1 previous error".into()],
        );
        // The build was given fast-ore: its failure names it, whatever is selected now.
        let built = vec!["fast-ore".to_string(), "greeter".to_string()];
        let (text, failed) = failure_message(error.clone(), &built);
        assert_eq!(text, native_mods::fit::compile_failed(&built[0]));
        assert_eq!(failed, ["fast-ore"]);
        // Read against another instance's mods it could not be attributed.
        let (text, failed) = failure_message(error.clone(), &["maps".to_string()]);
        assert_eq!(text, error);
        assert!(failed.is_empty());
    }

    #[test]
    fn a_full_disk_or_a_linker_is_not_the_mods_fault() {
        let built = vec!["fast-ore".to_string()];
        for output in [
            "error: linking with `cc` failed: exit status: 1",
            "error: failed to write `/tmp/x.o`: No space left on device (os error 28)",
        ] {
            let what = native_mods::compiling_mod("fast-ore");
            let error = native_mods::failure(&what, "exit status: 1", &[], &[output.into()]);
            // The card shows the failure itself, and no row is marked as failed.
            assert_eq!(failure_message(error.clone(), &built), (error, Vec::new()));
        }
    }

    #[test]
    fn a_refused_build_script_or_features_reads_like_a_mod_that_failed() {
        let built = vec!["maps".to_string(), "fast-ore".to_string()];
        for refusal in [
            native_mods::Refusal::BuildScript {
                mod_id: "fast-ore".into(),
            },
            native_mods::Refusal::Features {
                mod_id: "fast-ore".into(),
            },
            native_mods::Refusal::Section {
                mod_id: "fast-ore".into(),
                section: "workspace",
            },
        ] {
            // As the build ends: the log's line, after any mods left out before it.
            let error = format!("maps was left out\n\n{refusal}");
            let (text, failed) = failure_message(error, &built);
            assert_eq!(text, refusal.plain());
            assert_eq!(failed, ["fast-ore"]);
        }
    }

    #[test]
    fn a_refusal_names_the_mod_whose_id_ends_with_anothers() {
        let refusal = native_mods::Refusal::Section {
            mod_id: "fast-ore".into(),
            section: "workspace",
        };
        let built = vec!["ore".to_string(), "fast-ore".to_string()];
        let error = format!("{refusal}\n/mods/fast-ore/Cargo.toml");
        let (text, failed) = failure_message(error, &built);
        assert_eq!(text, refusal.plain());
        assert_eq!(failed, ["fast-ore"]);
    }
}
