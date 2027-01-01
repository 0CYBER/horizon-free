//! Explicit Home version changes. An install, preparation and even a successful
//! native build are inputs, not permission to move the instance independently.
use super::{backend, Instance, Store};
use crate::backend::{
    installation::{step, Pending},
    prepare_job::Preparation,
    Msg,
};
use crate::browser::horizon::wanted::{Stamp, Wanted};
use crate::i18n::{tr, trf};
use crate::native_mods::sdk_cache::History;
use crate::{browser, native_mods, native_status, version_groups};
use std::path::Path;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::time::Duration;

mod selection;
pub use selection::{Choice, Stop};

/// The exact set this offer was made for. A changed set needs a fresh choice,
/// even if it is smaller, or has the same ids and version numbers.
#[derive(Clone)]
pub struct Offer {
    pub choice: Choice,
    files: Arc<Stamp>,
}

fn changed() -> String {
    tr("The instance, version or enabled mods changed. Choose a version again.").into()
}

fn mismatch(tag: &str) -> String {
    trf(
        "Not all enabled mods work with {version}. Your version and mods haven't changed.",
        &[("version", tag)],
    )
}

fn cancelled() -> String {
    tr("Version change cancelled.").into()
}

impl Choice {
    fn files(&self, unpublished: bool) -> Result<(), String> {
        let dir = backend::version_dir(&self.tag);
        if !dir.join(backend::CLIENT).is_file()
            || (!unpublished && !backend::is_installed(&self.tag))
        {
            return Err(backend::version_gone(&self.tag));
        }
        if let Some(error) = backend::game_architecture_launch_error(&self.tag) {
            return Err(error);
        }
        if let (Some(expected), Some(actual)) =
            (&self.minecraft, version_groups::installed_minecraft(&dir))
        {
            if expected != &actual {
                return Err(changed());
            }
        }
        Ok(())
    }

    fn fits(&self, wanted: &Wanted, history: &History, stop: &Stop) -> Result<bool, String> {
        if self.installed {
            self.files(false)?;
        }
        wanted.fits(&self.tag, self.minecraft.as_deref(), history, &|| {
            stop.check()
        })
    }
}

/// Worker only. This is a read, not an update plan; no builds are installed
/// and no mod releases are downloaded or replaced to manufacture a match.
pub fn suggest(
    home: &Path,
    choices: &[Choice],
    current: Option<&str>,
    stop: &Stop,
) -> Option<Offer> {
    let wanted = Wanted::load(home).ok()?;
    if wanted.empty() || stop.check().is_err() {
        return None;
    }
    let history = History::default();
    let choice = selection::matching(choices, current, |candidate| {
        stop.check()?;
        candidate.fits(&wanted, &history, stop)
    })?;
    if stop.check().is_err() || !wanted.unchanged(home).ok()? {
        return None;
    }
    Some(Offer {
        choice: choice.clone(),
        files: Arc::new(wanted.files),
    })
}

impl Stop {
    fn check(&self) -> Result<(), String> {
        if self.cancelled() {
            Err(cancelled())
        } else {
            Ok(())
        }
    }

    fn answer<T>(&self, rx: &Receiver<T>) -> Result<T, String> {
        loop {
            self.check()?;
            match rx.recv_timeout(Duration::from_millis(100)) {
                Ok(value) => return Ok(value),
                Err(mpsc::RecvTimeoutError::Disconnected) => return Err(cancelled()),
                Err(mpsc::RecvTimeoutError::Timeout) => (),
            }
        }
    }
}

pub enum Event {
    Progress(String),
    /// A queued completion cannot win over an intervening cancel or selection.
    Ready(Sender<()>),
    Finished(Result<String, String>),
}

pub struct Request {
    pub instance: Instance,
    pub current: Option<String>,
    pub choice: Choice,
    pub offer: Option<Offer>,
}

impl Request {
    fn check_selection(
        &self,
        actual: &Instance,
        installed: &[String],
        selected: Option<&str>,
    ) -> Result<(), String> {
        if actual != &self.instance || actual.installed_version(installed, selected) != self.current
        {
            return Err(changed());
        }
        actual.horizon()
    }

    fn prepare(&self, stop: &Stop, pending: bool, messages: &Sender<Msg>) -> Result<(), String> {
        let tag = &self.choice.tag;
        let minecraft = backend::Settings::load_checked()?
            .minecraft_dir
            .unwrap_or_else(|| horizon_platform::prepare::artifacts::minecraft_dir(None));
        let (tx, rx) = mpsc::channel();
        let job = if pending {
            Preparation::pending(tag.clone(), minecraft, tx)
        } else {
            Preparation::start(tag.clone(), minecraft, backend::MinecraftFrom::Install, tx)
        };
        loop {
            match stop.answer(&rx)? {
                Msg::Exit(backend::Job::Prepare, result) => {
                    if job.cancelled() {
                        return Err(cancelled());
                    }
                    return result.map_err(String::from);
                }
                line @ Msg::Line(backend::Job::Prepare, _) => {
                    let _ = messages.send(line);
                }
                _ => unreachable!("private preparation channel"),
            }
        }
    }

    /// Run on a worker. `messages` is only for the existing log and consent UI;
    /// no Installed/Native/Exit message can trigger the ordinary auto-select path.
    pub fn run(
        &self,
        stop: &Stop,
        events: &Sender<Event>,
        messages: &Sender<Msg>,
    ) -> Result<String, String> {
        let tag = &self.choice.tag;
        if browser::safe_name(tag).is_none() {
            return Err(changed());
        }
        let say = |line| {
            let _ = events.send(Event::Progress(line));
        };
        stop.check()?;
        let identity = {
            let (_lock, selected) = super::lock_selected()?;
            let settings = backend::Settings::load_checked()?;
            self.check_selection(
                &selected,
                &backend::installed_checked()?,
                settings.selected.as_deref(),
            )?;
            (selected.id != super::DEFAULT)
                .then(|| super::ensure_identity(&selected.work))
                .transpose()?
        };
        let home = &self.instance.home;
        let wanted = Wanted::load(home)?;
        if self
            .offer
            .as_ref()
            .is_some_and(|offer| offer.choice != self.choice || wanted.files != *offer.files)
        {
            return Err(changed());
        }
        stop.check()?;
        if !self.choice.fits(&wanted, &History::default(), stop)? {
            return Err(mismatch(tag));
        }
        let selected_build = native_mods::checked_about(tag)?;
        let build = wanted.native() && selected_build.is_none();
        if build
            && !native_status::unconsented_enabled(&backend::Settings::load_checked()?, home)
                .is_empty()
        {
            return Err(
                tr("Review the enabled native mods in Mods before building this version.").into(),
            );
        }
        stop.check()?;
        let mut pending = if self.choice.installed {
            None
        } else {
            let last = std::cell::Cell::new(None);
            Some(Pending::download(
                tag,
                |progress| {
                    let percent = (progress * 100.) as u32;
                    if last.replace(Some(percent)) != Some(percent) {
                        say(format!("{} {percent}%", tr("Installing")));
                    }
                },
                &|| stop.check(),
            )?)
        };
        let _installed = self
            .choice
            .installed
            .then(|| backend::version_lock(tag, false))
            .transpose()?;
        self.choice.files(pending.is_some())?;
        stop.check()?;
        if !backend::check_prepared(tag) {
            say(tr("Preparing…").into());
            self.prepare(stop, pending.is_some(), messages)?;
        }
        backend::need_prepared(tag)?;
        stop.check()?;
        let finish = |actual: &str| {
            stop.check()?;
            say(tr("Checking enabled mods…").into());
            let now = Wanted::load(home)?;
            if now.files != wanted.files {
                return Err(changed());
            }
            if !now.fits(
                tag,
                self.choice.minecraft.as_deref(),
                &History::default(),
                &|| stop.check(),
            )? || (build && !now.built(actual, tag)?)
            {
                return Err(mismatch(tag));
            }
            let (ready, answer) = mpsc::channel();
            events.send(Event::Ready(ready)).map_err(|_| cancelled())?;
            stop.answer(&answer)?;
            Ok(())
        };
        let actual = if build {
            say(tr("Starting the build").into());
            native_mods::build_then(
                tag,
                || {
                    stop.check()?;
                    if !wanted.unchanged(home)? {
                        return Err(changed());
                    }
                    native_mods::stage_for_build(home)
                },
                true,
                &self.instance,
                Some(self.instance.native_profile),
                native_mods::Asked {
                    caller: native_mods::Caller::Window,
                    back_up: native_mods::BackUp::Ask,
                    diagnostics: Default::default(),
                },
                |step| say(step.shown()),
                |inventory| {
                    let (reply, answer) = mpsc::channel();
                    messages
                        .send(Msg::NativeRegistryConsent(inventory.clone(), reply))
                        .is_ok()
                        && stop.answer(&answer).unwrap_or(false)
                },
                Some((home.as_path(), &finish)),
                |result| result,
            )
            .map_err(|e| e.said(native_mods::Caller::Window))?
        } else {
            finish(tag)?;
            tag.clone()
        };
        stop.check()?;
        let _built = build
            .then(|| backend::version_lock(&actual, false))
            .transpose()?;
        self.choice.files(pending.is_some())?;
        backend::need_prepared(tag)?;
        if wanted.native() {
            let base = selected_build
                .as_ref()
                .map_or(tag.as_str(), |about| about.base.as_str());
            if !backend::is_installed(&actual)
                || !backend::version_dir(&actual)
                    .join(backend::CLIENT)
                    .is_file()
                || native_mods::checked_about(tag)? != selected_build
                || !wanted.built(&actual, base)?
            {
                return Err(mismatch(tag));
            }
        }
        let _mods = browser::lock_home(home).map_err(|e| e.to_string())?;
        if !wanted.unchanged(home)? {
            return Err(changed());
        }
        let data = backend::data_dir();
        step("picker before store lock")?;
        let _lock = super::lock_store(&data)?;
        let mut store = Store::load(&data)?;
        let settings = backend::Settings::load_checked()?;
        let installed = backend::installed_checked()?;
        // Version locks prevent replacement, not removal. Removal and pruning
        // hold this store lock through deletion. Recheck both the selected
        // executable and the base that supplies a native client's resources.
        let base = selected_build.as_ref().map(|b| &b.base);
        for required in [
            pending.is_none().then_some(tag),
            build.then_some(&actual),
            base,
        ]
        .into_iter()
        .flatten()
        {
            if !installed.contains(required) {
                return Err(backend::version_gone(required));
            }
        }
        let all = super::list_checked_with_store(&backend::game_home(), &mut store)?;
        let selected = super::selected_in(&all, &settings);
        self.check_selection(selected, &installed, settings.selected.as_deref())?;
        if let Some(id) = identity {
            if super::read_identity(&selected.work.join(super::IDENTITY))
                .map_err(|e| e.to_string())?
                != Some(id)
            {
                return Err(changed());
            }
        }
        let with_download = pending
            .as_ref()
            .map(|_| backend::installed_with(installed.clone(), tag).0);
        let change = Change::for_choice(
            selected,
            tag,
            &actual,
            with_download.as_deref().unwrap_or(&installed),
            settings.selected.as_deref(),
        )?;
        let pin = Pin {
            store,
            id: &selected.id,
            change,
            stop,
        };
        match &mut pending {
            Some(download) => download.publish(tag, |pending| {
                pin.install(tag, pending, &settings, installed)
            })?,
            None => pin.commit(None, None)?,
        }
        Ok(actual)
    }
}

pub(super) enum Change {
    KeepHold,
    Select(Option<String>),
}

impl Change {
    fn for_choice(
        instance: &Instance,
        requested: &str,
        actual: &str,
        installed: &[String],
        selected: Option<&str>,
    ) -> Result<Self, String> {
        if instance.follows_horizon() {
            if let Some(on) = instance.held.on.as_deref() {
                // Restoring the held build keeps the hold. Moving to Latest
                // goes through the normal question and any required backups.
                if requested == on
                    || instance
                        .held_back(installed, selected)
                        .is_some_and(|(_, to)| to == requested)
                {
                    return Ok(Self::KeepHold);
                }
                // An older or ambiguous alternative cannot inherit consent
                // for the different target offered by the recovery dialog.
                crate::held_update::check_order(on, requested)?;
            }
        }
        Ok(Self::Select(super::version_pin(
            actual, installed, selected,
        )))
    }
}

/// A change made under `lock_store`, after all files and the instance have
/// been checked. The store is replaced atomically at each durability boundary.
pub(super) struct Pin<'a> {
    pub(super) store: Store,
    pub(super) id: &'a str,
    pub(super) change: Change,
    pub(super) stop: &'a Stop,
}

impl Pin<'_> {
    pub(super) fn install(
        mut self,
        tag: &str,
        pending: &mut Pending,
        settings: &backend::Settings,
        installed: Vec<String>,
    ) -> Result<(), String> {
        let original = self.store.clone();
        let changed = super::mark_followers(
            tag,
            crate::held_update::has_mods,
            &mut self.store,
            settings,
            installed,
        )?;
        self.commit(Some(pending), changed.then_some(original))
    }

    fn commit(
        mut self,
        mut pending: Option<&mut Pending>,
        before_holds: Option<Store>,
    ) -> Result<(), String> {
        if !self.stop.begin_commit() {
            return Err(cancelled());
        }
        let data = backend::data_dir();
        let mut replaced = None;
        let result = (|| {
            if before_holds.is_some() {
                self.store.save(&data)?;
            }
            if let Some(download) = pending.as_mut() {
                download.mark()?;
            }
            let Change::Select(version) = self.change else {
                return Ok(());
            };
            let existed = self.store.instances.contains_key(self.id);
            let meta = self.store.instances.entry(self.id.to_owned()).or_default();
            let old = (
                existed,
                std::mem::replace(&mut meta.version, version),
                meta.held.on.take(),
                meta.held.native_follows.take(),
            );
            step("picker pin")?;
            self.store.persist(&data)?;
            replaced = Some(old);
            step("picker sync")?;
            crate::data_location::sync_dir(&data).map_err(|e| format!("{}: {e}", super::FILE))
        })();
        if let Err(error) = result {
            // Undo writes in reverse order. A failure restoring the protected
            // store leaves the build in place: the pin may still be visible.
            if let Some((existed, version, held, follows)) = replaced {
                if existed {
                    let meta = self.store.instances.get_mut(self.id).unwrap();
                    meta.version = version;
                    meta.held.on = held;
                    meta.held.native_follows = follows;
                } else {
                    self.store.instances.remove(self.id);
                }
                step("picker restore")?;
                self.store.save(&data)?;
            }
            if let Some(download) = pending {
                download.retract()?;
            }
            if let Some(original) = before_holds {
                original.save(&data)?;
            }
            return Err(error);
        }
        Ok(())
    }
}
