//! Before an instance that follows the newest Nightly moves to a new one, its mods are
//! checked against it. A new build is installed by the window on its own and by `update`, and a
//! follower plays the newest installed one: so each follower with mods is held on the build it
//! plays ([`instances::Held`]) before the new one is there, and let go once its mods are known to
//! load, or the player says to update anyway. Every way to start the game goes by the hold, so a
//! start never waits for the check. A check that can't be made (offline) keeps the hold.
use crate::browser::horizon::next_build::{self, NotInstalled, Started};
pub use crate::browser::horizon::next_build::{Checked, Fitting, Mods, Unfit};
use crate::i18n::{tr, trf};
use crate::instances::{self, Instance};
use crate::native_mods::BackUp;
use crate::native_status;
use crate::worlds::{self, World};
use crate::{backend, nightly};
use std::path::Path;

/// What an instance's move to a newer build does to its mods.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Check {
    /// The build it plays, and the newer installed one.
    pub on: String,
    pub to: String,
    pub mods: Mods,
    /// The worlds saved with a mod that is left out, or whose other version drops content.
    pub worlds: Vec<World>,
}

impl Check {
    /// Recheck exclusions too. A newly available file can turn one into a
    /// trial the player has not agreed to, even without any replacements.
    pub(crate) fn for_native(self) -> Option<Self> {
        (!self.mods.unfit.is_empty()
            || !self.mods.trials.is_empty()
            || !self.mods.fitting.is_empty()
            || self.mods.earlier_releases().next().is_some())
        .then_some(self)
    }

    /// What moving `home` from `on` to `to` does. Workers only.
    pub(crate) fn from_mods(home: &Path, on: &str, to: &str, mods: Mods) -> Result<Self, String> {
        Ok(Check {
            on: on.to_owned(),
            to: to.to_owned(),
            worlds: at_stake(home, &mods)?,
            mods,
        })
    }

    /// The same move doing `mods` to them.
    fn with(&self, home: &Path, mods: Mods) -> Result<Self, String> {
        Self::from_mods(home, &self.on, &self.to, mods)
    }
}

/// Where an instance held back from a newer build stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    /// Some of its mods don't load on the newer build: the player is asked.
    Ask(Check),
    /// The player chose to stay.
    Stayed(Check),
    /// Its mods couldn't be checked, and why.
    Unknown(String),
    /// The update went ahead. Show the warning without blocking Play.
    Advanced(String),
}

/// The result of checking an instance held back from a newer build.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Waiting {
    pub id: String,
    pub name: String,
    pub on: String,
    pub to: String,
    pub state: State,
}

/// Holds the followers with mods on the builds they play, before build `tag` is downloaded and
/// again right before it is there. When that can't be saved, the build must not be installed: they
/// would move to it unasked.
pub(crate) fn before_install(tag: &str) -> Result<(), String> {
    instances::hold_followers(tag, has_mods).map_err(|e| {
        trf(
            "The new build wasn't installed: which build your instances stay on couldn't be saved. {error}",
            &[("error", &e)],
        )
    })
}

pub(crate) fn has_mods(i: &Instance) -> bool {
    // Hold on uncertainty too. The post-install check can then report Unknown
    // or release the hold if the inventory is readable again.
    next_build::inventory(&i.home).map_or(true, |(on, paths)| {
        !paths.is_empty() && on.lines().any(|line| line.trim_end().ends_with("true"))
    })
}

/// The build `instance` stays on and the newer installed one it is held back from.
pub fn held_back(instance: &Instance) -> Option<(String, String)> {
    let settings = backend::Settings::load();
    instance.held_back(&backend::installed(), settings.selected.as_deref())
}

/// Rechecks every hold, returning outstanding decisions and non-blocking warnings for
/// instances that moved. Workers only.
pub fn settle() -> Vec<Waiting> {
    settle_with(next_build::check_follower)
}

/// Compare local inputs on either side of the potentially slow registry and SDK
/// checks. A file can be replaced without changing its name or version.
fn mod_inputs(home: &Path) -> Result<impl PartialEq, String> {
    use horizon_platform::mod_package::{index, Package};
    let list = crate::browser::installed::Installed::load(home)?;
    let (switches, files) = next_build::inventory(home)?;
    let hashes = files
        .iter()
        .map(|path| {
            if path.is_dir() {
                let contents = Package::read(path)?.directory_files(path)?;
                Ok(crate::native_mods::digest(
                    contents
                        .iter()
                        .map(|(name, data)| (name.as_str(), data.as_slice())),
                ))
            } else {
                index::sha256_file(path)
            }
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok((list.entries, switches, files, hashes))
}

fn settle_with(check: impl Fn(&Path, &str) -> Result<Mods, String>) -> Vec<Waiting> {
    finish_started();
    instances::list()
        .iter()
        .filter_map(|i| {
            let (on, to) = held_back(i)?;
            let state =
                settle_one(i, &on, &to, &check).unwrap_or_else(|why| Some(State::Unknown(why)))?;
            Some(waiting(i, on, to, state))
        })
        .collect()
}

/// A missing build and an uncertain order need the player's backup-and-switch
/// choice, even if all the mods would pass the normal check.
pub(crate) fn check_order(on: &str, to: &str) -> Result<(), String> {
    if !instances::held_order(on, to).is_gt() && !backend::is_installed(on) {
        return Err(tr("This build may be older than the one you were playing.").into());
    }
    Ok(())
}

fn settle_one(
    i: &Instance,
    on: &str,
    to: &str,
    check: impl Fn(&Path, &str) -> Result<Mods, String>,
) -> Result<Option<State>, String> {
    check_order(on, to)?;
    let lock = || crate::browser::lock_home(&i.home).map_err(|e| e.to_string());
    let before = {
        let _guard = lock()?;
        mod_inputs(&i.home)?
    };
    let check = judge(i, on, to, check)?;
    let _guard = lock()?;
    if before != mod_inputs(&i.home)? {
        return Err(changed().into());
    }
    if !check.mods.retry() {
        forget_fitting(i, &check.mods)?;
    }
    if nothing_new(i, &check.mods) {
        return Ok(if let_go(&i.id, on, to, None)? {
            advisory(&check.mods).map(State::Advanced)
        } else {
            None
        });
    }
    Ok(Some(if i.held.stayed.as_deref() == Some(to) {
        State::Stayed(check)
    } else {
        State::Ask(check)
    }))
}

fn waiting(i: &Instance, on: String, to: String, state: State) -> Waiting {
    Waiting {
        id: i.id.clone(),
        name: i.name.clone(),
        on,
        to,
        state,
    }
}

fn judge(
    i: &Instance,
    on: &str,
    to: &str,
    check: impl Fn(&Path, &str) -> Result<Mods, String>,
) -> Result<Check, String> {
    Check::from_mods(&i.home, on, to, check(&i.home, to)?)
}

/// The worlds saved with a mod `mods` leaves out, or whose other version drops content.
/// A mod that is only tried isn't left out: a build that drops it asks then.
/// Err when the saves can't be listed.
fn at_stake(home: &Path, mods: &Mods) -> Result<Vec<World>, String> {
    let mut ids: Vec<String> = mods.unfit.iter().map(|m| m.id.clone()).collect();
    ids.extend(
        mods.fitting
            .iter()
            .filter(|m| m.drops)
            .map(|m| m.id.clone()),
    );
    Ok(worlds::for_update(home, &ids)?
        .into_iter()
        .filter(|world| ids.iter().any(|id| world.mods.contains(id)))
        .collect())
}

/// What the update does to the worlds at stake, naming the mods it leaves out of them.
pub fn worlds_text(check: &Check) -> String {
    let names = |w: &World| -> Vec<String> {
        let off = check.mods.unfit.iter().filter(|m| w.mods.contains(&m.id));
        off.map(|m| m.name.clone()).collect()
    };
    let saved: Vec<_> = check.worlds.iter().map(|w| (w, names(w))).collect();
    // One is only there for a mod whose other version drops content.
    if saved.iter().any(|(_, off)| off.is_empty()) {
        return crate::native_mods::fit::update_worlds(&world_names(&check.worlds));
    }
    crate::native_mods::fit::worlds_without(&saved).join("\n")
}

/// Their names, as the player knows them.
pub fn world_names(worlds: &[World]) -> Vec<String> {
    worlds.iter().map(|w| w.name.clone()).collect()
}

fn left(m: &Unfit) -> String {
    format!("{} {}", m.id, m.version)
}

/// The player's yes to going on without a mod ends once the mod loads again: when a later build
/// breaks it, that is asked.
fn forget_fitting(i: &Instance, mods: &Mods) -> Result<(), String> {
    let mut off: Vec<String> = mods.unfit.iter().map(left).collect();
    off.extend(mods.fitting.iter().map(|m| format!("{} {}", m.id, m.from)));
    if i.held.without.iter().all(|m| off.contains(m)) {
        return Ok(());
    }
    instances::edit_id(&i.id, |meta| meta.held.without.retain(|m| off.contains(m))).map(|_| ())
}

/// Only move the base here. Native compilation, consent and world protection
/// still run before playing. A non-patch mod that needs a refused patch counts.
fn nothing_new(i: &Instance, mods: &Mods) -> bool {
    mods.fitting.is_empty()
        && mods.earlier_releases().next().is_none()
        && mods.trials.iter().all(|(id, _)| mods.patch(id))
        && mods
            .unfit
            .iter()
            .all(|m| mods.patch(&m.id) || (!m.retry && i.held.without.contains(&left(m))))
}

/// Notices for mods that don't block an update. Name them even when the
/// instance has no other mods and never needs an update dialog.
pub fn patch_warning(mods: &Mods) -> Option<String> {
    let mut notes = Vec::new();
    for m in mods.checked.iter().filter(|m| m.patch) {
        let reason = tr("it changes the game's own code");
        let outcome = if mods.unfit.iter().any(|u| u.id == m.id) {
            tr("Left out for now")
        } else {
            tr("The next build tries it, and switches it off if that fails.")
        };
        notes.push(format!("{}: {reason}. {outcome}", m.name));
    }
    (!notes.is_empty()).then(|| notes.join("\n"))
}

fn advisory(mods: &Mods) -> Option<String> {
    let mut notes: Vec<_> = patch_warning(mods).into_iter().collect();
    let unknown: Vec<_> = mods
        .unchanged()
        .filter(|m| m.untested && !m.patch)
        .map(|m| m.name.as_str())
        .collect();
    if !unknown.is_empty() {
        notes.push(format!(
            "{}: {}",
            crate::native_mods::fit::untested(),
            unknown.join(", ")
        ));
    }
    (!notes.is_empty()).then(|| notes.join("\n"))
}

/// Moves the hold from `on` to `to`, `without` these mods. The instance stays held on `to`: a newer
/// build, even one being installed right now, wasn't checked. False, and nothing changes, when the
/// player chose another version meanwhile.
fn let_go(id: &str, on: &str, to: &str, without: Option<Vec<String>>) -> Result<bool, String> {
    if !backend::installed_checked()?.iter().any(|t| t == to) {
        return Err(backend::version_gone(to));
    }
    let mut moved = false;
    instances::edit_id(id, |meta| {
        // Any such choice ends the hold.
        if meta.held.on.as_deref() != Some(on) {
            return;
        }
        moved = true;
        meta.held.on = Some(to.to_owned());
        meta.held.stayed = None;
        if let Some(without) = without {
            meta.held.without = without;
        }
    })
    .map(|_| moved)
}

fn back_up(home: &Path, worlds: &[World]) -> Result<(), String> {
    for world in worlds {
        worlds::backup(home, world).map_err(|why| {
            trf(
                "{world} couldn't be backed up, so nothing was updated: {error}",
                &[("world", &world.name), ("error", &why)],
            )
        })?;
    }
    Ok(())
}

/// Without a usable mod check we cannot narrow down the affected worlds.
pub fn recovery_warning(home: &Path, to: &str) -> String {
    let risk = trial_warning(to);
    let backups = trf(
        "Backups go to {path}, one zip per world.",
        &[("path", &home.join("backups").display().to_string())],
    );
    format!("{risk}\n{backups}")
}

/// A direct CLI recovery has no preceding dialog to explain the uncertain order.
pub fn recovery_cli(home: &Path, on: &str, to: &str) -> String {
    let warning = recovery_warning(home, to);
    match check_order(on, to) {
        Err(why) => format!("{why}\n{warning}"),
        Ok(()) => warning,
    }
}

/// Explicit recovery only. Never transfer consent to a different target or
/// change any mod files. Preparation and native consent still run on Play.
pub fn recover_missing(id: &str, on: &str, to: &str) -> Result<(), String> {
    let instance = instances::find_id(id)?;
    let _guard = crate::browser::lock_home(&instance.home).map_err(|e| e.to_string())?;
    let installed = backend::installed_checked()?;
    let selected = backend::Settings::load_checked()?.selected;
    if instance.missing_pin(&installed) != Some(on)
        || instance.held_back(&installed, selected.as_deref()) != Some((on.into(), to.into()))
    {
        return Err(other_version(&instance));
    }
    back_up(&instance.home, &worlds::list_checked(&instance.home)?)?;
    if !let_go(id, on, to, Some(Vec::new()))? {
        return Err(other_version(&instance));
    }
    Ok(())
}

/// Refuses an update of `was` once another version was chosen for it, or it is gone.
pub fn unchanged(was: &Instance) -> Result<(), String> {
    let now = instances::find_id(&was.id)?;
    let same = now.home == was.home
        && now.version == was.version
        && now.held.on == was.held.on
        && now.held.native_follows == was.held.native_follows;
    same.then_some(()).ok_or_else(|| other_version(was))
}

fn other_version(instance: &Instance) -> String {
    trf(
        "The version of {instance} was changed meanwhile, so nothing was updated.",
        &[("instance", &instance.name)],
    )
}

/// `instance` plays native build `built` from now on. False, and nothing changes, when the player
/// chose another version since.
pub(crate) fn play_native(instance: &Instance, built: &str) -> Result<bool, String> {
    // A native build may be shared. Remember the previous version on this instance.
    let old = crate::native_mods::playing(instance);
    let previous = crate::native_mods::about(built).and_then(|next| {
        if old != next.base {
            return (!old.is_empty()).then_some(old);
        }
        let (tag, base) = instance.held.previous_native.as_ref()?;
        (Some(tag) == instance.version.as_ref()).then(|| base.clone())
    });
    let follows = follows_channel(&instance.version, &instance.held);
    let mut moved = false;
    instances::edit_id(&instance.id, |meta| {
        moved = meta.version == instance.version
            && meta.held.native_follows == instance.held.native_follows;
        if moved {
            meta.held.native_follows = follows.then(|| built.to_owned());
            meta.held.previous_native = previous.map(|base| (built.to_owned(), base));
            meta.version = Some(built.to_owned());
        }
    })
    .map(|_| moved)
}

/// Whether an instance on `version` follows its channel, for the native build it moves to.
fn follows_channel(version: &Option<String>, held: &instances::Held) -> bool {
    version.is_none() || held.native_follows == *version
}

/// Whether every native mod turned on in `home` is one `plan` replaces.
fn only_replaced_native(home: &Path, plan: &Mods) -> bool {
    (native_status::enabled_now(home).iter())
        .all(|(id, ..)| plan.fitting.iter().any(|m| m.id == *id))
}

/// Whether the instance followed its channel when its native build was pinned.
fn follows_native(instance: &Instance) -> bool {
    instance.version.is_some() && instance.held.native_follows == instance.version
}

/// `instance` leaves its native build for `to`: following its channel again if it did before the
/// build, pinned to `to` otherwise. False, and nothing changes, when the player chose another
/// version since.
fn unpin(instance: &Instance, to: &str, started: &Started) -> Result<bool, String> {
    let (Some((_, version)), Some(then)) = (&started.unpinned, &started.then) else {
        return Ok(false);
    };
    if !backend::installed_checked()?.iter().any(|tag| tag == to) {
        return Err(backend::version_gone(to));
    }
    let mut moved = false;
    instances::edit_id(&instance.id, |meta| {
        moved = meta.version == instance.version
            && meta.held.native_follows == instance.held.native_follows;
        if moved {
            meta.version = version.clone();
            meta.held = then.clone();
        }
    })
    .map(|_| moved)
}

/// Whether the update of `check` leaves a native build's instance with no native mod to build.
pub fn needs_no_build(instance: &Instance, check: &Check, after: &NativeAfter) -> bool {
    (instance.version.as_deref()).is_some_and(crate::native_mods::is_native)
        && after.mods.is_empty()
        && check.mods.trials.is_empty()
        && only_replaced_native(&instance.home, &check.mods)
}

/// Updates `instance` to `check.to` without a build ([`needs_no_build`]), or changes nothing.
/// The worlds at stake are backed up first. Workers only.
pub fn switch_unbuilt(instance: &Instance, check: &Check) -> Result<(), String> {
    switch_unbuilt_with(instance, check, |home, mods, before| {
        next_build::install_fitting(
            home,
            &check.to,
            mods,
            before,
            &|_, _| {},
            &crate::native_mods::check_cancelled,
        )
    })
}

fn switch_unbuilt_with(
    instance: &Instance,
    check: &Check,
    install: impl Fn(&Path, &Mods, Before<'_>) -> Result<(), NotInstalled>,
) -> Result<(), String> {
    match carry_out(instance, check, Goal::Unbuilt, install)? {
        Outcome::Done => Ok(()),
        Outcome::Changed(_) => Err(changed().into()),
        Outcome::Failed(failed) => Err(failed.said.join("\n")),
    }
}

/// Takes back [`let_go`], [`unpin`] or [`play_native`]: the instance plays what it did, unless the player
/// chose a version since.
fn go_back(id: &str, started: &Started) -> Result<(), String> {
    // In one write: a crash can't leave the old version without its hold.
    instances::edit(id, |meta| take_back(meta, started)).map(|_| ())
}

fn take_back(meta: &mut instances::Meta, started: &Started) {
    if let Some((pin, version)) = &started.unpinned {
        if meta.version == *version && started.then.as_ref() == Some(&meta.held) {
            meta.version = Some(pin.clone());
            meta.held = started.held.clone();
        }
        return;
    }
    if let Some((from, built)) = &started.build {
        if meta.version.as_ref() != Some(built) {
            return;
        }
        meta.version = from.clone();
        meta.held.previous_native = started.held.previous_native.clone();
        meta.held.native_follows = started.held.native_follows.clone();
    }
    if meta.version.is_none() && meta.held.on != started.held.on {
        meta.held = started.held.clone();
    }
}

/// Moves the instance to the build whose mods are in place, should that not have been kept, unless
/// the player chose a version since or the build is gone.
fn go_on(id: &str, started: &Started) -> Result<(), String> {
    let installed = backend::installed_checked()?;
    let there = |tag: &String| installed.contains(tag);
    instances::edit(id, |meta| match (&started.build, &started.then) {
        (None, Some(then)) if started.unpinned.is_some() => {
            if let Some((pin, version)) = &started.unpinned {
                let to = version.as_ref().or(then.on.as_ref());
                // The same build picked again since is the player's choice, not the journal's.
                let unpicked = meta.held.native_follows == started.held.native_follows;
                if meta.version.as_ref() == Some(pin) && unpicked && to.is_some_and(there) {
                    meta.version = version.clone();
                    meta.held = then.clone();
                }
            }
        }
        (Some((from, built)), _) => {
            let unpicked = meta.held.native_follows == started.held.native_follows;
            if meta.version == *from && unpicked && there(built) {
                let follows = follows_channel(from, &started.held);
                meta.held.native_follows = follows.then(|| built.clone());
                meta.version = Some(built.clone());
            }
        }
        (None, Some(then)) => {
            let as_before = meta.version.is_none() && meta.held.on == started.held.on;
            if as_before && then.on.as_ref().is_some_and(there) {
                meta.held = then.clone();
            }
        }
        (None, None) => {}
    })
    .map(|_| ())
}

/// The player stays on the build the instance plays: `to` isn't asked about again.
pub fn stay(id: &str, to: &str) -> Result<(), String> {
    instances::edit(id, |meta| meta.held.stayed = Some(to.to_owned())).map(|_| ())
}

/// Takes back [`stay`].
pub fn ask_again(id: &str) -> Result<(), String> {
    instances::edit(id, |meta| meta.held.stayed = None).map(|_| ())
}

/// An update that changed nothing, because a version a mod was promised couldn't be installed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failed {
    /// Which mods, and why, for the player.
    pub said: Vec<String>,
    /// How many of them.
    pub count: usize,
    /// What going on without them does.
    pub plan: Check,
}

impl Failed {
    fn of(home: &Path, check: &Check, failed: &[(String, String)]) -> Result<Self, String> {
        let said = failed.iter().map(|(id, why)| {
            let m = check.mods.fitting.iter().find(|m| m.id == *id);
            trf(
                "{title} wasn't updated: {error}",
                &[("title", m.map_or(id, |m| &m.name)), ("error", why)],
            )
        });
        let said = said.collect();
        Ok(Failed {
            said,
            count: failed.len(),
            plan: check.with(home, next_build::without(home, &check.mods, failed)?)?,
        })
    }
}

/// The button that goes on after `failed`: worlds at stake are backed up first.
pub fn go_on_without(failed: &Failed) -> &'static str {
    match (failed.plan.worlds.is_empty(), failed.count) {
        (true, 1) => tr("Go on without it"),
        (true, _) => tr("Go on without them"),
        (false, 1) => tr("Back up worlds and go on without it"),
        (false, _) => tr("Back up worlds and go on without them"),
    }
}

type Before<'a> = &'a dyn Fn(&Mods) -> Result<(), NotInstalled>;

/// How an update that could be tried ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    Done,
    /// A promised version couldn't be installed: nothing changed.
    Failed(Failed),
    /// The mods, their versions or the worlds aren't what the player was shown any more: nothing
    /// changed, and this is to be asked now.
    Changed(Check),
}

/// What the window asks after an update that changed nothing, instead of what the last check found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Again {
    /// The instance.
    pub id: String,
    /// What was tried, or what it is now ([`Outcome::Changed`]): trying again does this.
    pub check: Check,
    pub failed: Option<Failed>,
}

impl Again {
    /// None when the update is done.
    pub fn of(id: &str, tried: &Check, outcome: Outcome) -> Option<Self> {
        let (check, failed) = match outcome {
            Outcome::Done => return None,
            Outcome::Failed(failed) => (tried.clone(), Some(failed)),
            Outcome::Changed(now) => (now, None),
        };
        Some(Again {
            id: id.to_owned(),
            check,
            failed,
        })
    }

    /// The plan the window shows: going on without what failed, or the one that is tried again.
    pub fn shown(&self) -> &Check {
        self.failed.as_ref().map_or(&self.check, |f| &f.plan)
    }
}

/// What is said of [`Outcome::Changed`].
pub fn changed() -> &'static str {
    tr("Your mods or their versions changed since they were checked, so nothing was updated. Look at the list again.")
}

/// Updates anyway, once the player agreed to `check`: plans it once more, and when nothing differs
/// does exactly that. The worlds at stake are backed up and the instance is let go right before the
/// versions that fit are put in place; when they can't be, it is held again. A mod with none stays
/// installed, and the game or the build leaves it out. Err when a world can't be backed up, the
/// mods can't be checked, the instance's version was changed meanwhile or a change can't be saved.
/// Workers only.
pub fn update(id: &str, check: &Check, progress: &dyn Fn(&str, f32)) -> Result<Outcome, String> {
    update_with(id, check, |home, mods, before| {
        next_build::install_fitting(home, &check.to, mods, before, progress, &|| Ok(()))
    })
}

fn update_with(
    id: &str,
    check: &Check,
    install: impl Fn(&Path, &Mods, Before<'_>) -> Result<(), NotInstalled>,
) -> Result<Outcome, String> {
    // A file-only update has no build result and cannot recover a failed
    // startup. Only switch_native may commit a plan that promises trials.
    if !check.mods.trials.is_empty() {
        return Err(trial_window().into());
    }
    let instance = instances::find(id)?;
    carry_out(&instance, check, Goal::Held, install)
}

/// The native mods of an instance as they are once an update is done, in a folder of their own: the
/// build is made and allowed from it before anything of the instance changes.
pub struct NativeAfter {
    pub home: tempfile::TempDir,
    /// Those turned on, as they were put there.
    mods: Vec<native_status::Mod>,
}

/// A staged build or the reduced update the player can choose after a failed download.
pub enum NativePlan {
    Ready(NativeAfter),
    Failed(Box<Failed>),
}

/// Stage the native update without changing the instance. Workers only.
pub fn native_after(instance: &Instance, check: &Check) -> Result<NativePlan, String> {
    native_after_with(&instance.home, check, next_build::native_after)
}

fn native_after_with(
    home: &Path,
    check: &Check,
    stage: impl FnOnce(&Path, &str, &Mods, &Path) -> Result<Vec<native_status::Mod>, NotInstalled>,
) -> Result<NativePlan, String> {
    let out = tempfile::tempdir().map_err(|e| e.to_string())?;
    match stage(home, &check.to, &check.mods, out.path()) {
        Ok(mods) => Ok(NativePlan::Ready(NativeAfter { home: out, mods })),
        Err(NotInstalled::Stopped(why)) => Err(why),
        Err(NotInstalled::Changed(_)) => Err(changed().into()),
        Err(NotInstalled::Failed(failed)) => {
            Failed::of(home, check, &failed).map(|failed| NativePlan::Failed(Box::new(failed)))
        }
    }
}

/// Moves `instance`, as it was when its build was started, to native build `built` of `after`
/// together with the mods of `check`, or changes nothing. The worlds of `agreed` are backed up with
/// those at stake. Workers only.
pub fn switch_native(
    instance: &Instance,
    check: &Check,
    after: &NativeAfter,
    agreed: &BackUp,
    built: &str,
) -> Result<(), String> {
    switch_native_with(
        instance,
        check,
        after,
        agreed,
        built,
        |home, mods, before| {
            next_build::install_fitting(
                home,
                &check.to,
                mods,
                before,
                &|_, _| {},
                &crate::native_mods::check_cancelled,
            )
        },
    )
}

fn switch_native_with(
    instance: &Instance,
    check: &Check,
    after: &NativeAfter,
    agreed: &BackUp,
    built: &str,
    install: impl Fn(&Path, &Mods, Before<'_>) -> Result<(), NotInstalled>,
) -> Result<(), String> {
    let goal = Goal::Native {
        built,
        agreed,
        mods: &after.mods,
    };
    match carry_out(instance, check, goal, install)? {
        Outcome::Done => Ok(()),
        Outcome::Changed(_) => Err(changed().into()),
        Outcome::Failed(failed) => Err(failed.said.join("\n")),
    }
}

/// What the instance plays once an update is done.
#[derive(Clone, Copy)]
enum Goal<'a> {
    /// The build it was held back from.
    Held,
    /// This native build, which has to have been made of these mods, with the worlds of `agreed`
    /// backed up too.
    Native {
        built: &'a str,
        agreed: &'a BackUp,
        mods: &'a [native_status::Mod],
    },
    /// The build it moves to with no native mod left: the version pin of its native build goes.
    Unbuilt,
}

/// Whether native build `built` was made of `mods`, and `home` has the same ones turned on but for
/// those that change with `plan`.
fn same_native(home: &Path, plan: &Mods, built: &str, mods: &[native_status::Mod]) -> bool {
    let sorted = |mods: &[native_status::Mod], all: bool| {
        let changes = |id: &str| plan.fitting.iter().any(|m| m.id == id);
        let mut kept: Vec<_> = (mods.iter())
            .filter(|(id, ..)| all || !changes(id))
            .cloned()
            .collect();
        kept.sort();
        kept
    };
    let Some(record) = native_status::record(built) else {
        return false;
    };
    // The file list includes excluded mods too. Even identical input files
    // must not introduce a trial the player was never shown.
    let approved = record["mods"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|m| m["trial"] == true)
        .all(|m| {
            plan.trials
                .iter()
                .any(|(id, version)| m["id"] == *id && m["version"] == *version)
        });
    approved
        && sorted(&native_status::parse_built(&record), true) == sorted(mods, true)
        && sorted(&native_status::enabled_now(home), false) == sorted(mods, false)
}

fn carry_out(
    instance: &Instance,
    check: &Check,
    goal: Goal<'_>,
    install: impl Fn(&Path, &Mods, Before<'_>) -> Result<(), NotInstalled>,
) -> Result<Outcome, String> {
    let (id, home) = (instance.id.as_str(), &instance.home);
    let started = Started {
        held: instance.held.clone(),
        mods: (check.mods.fitting.iter())
            .map(|m| (m.id.clone(), m.to.clone()))
            .collect(),
        build: match goal {
            Goal::Held | Goal::Unbuilt => None,
            Goal::Native { built, .. } => Some((instance.version.clone(), built.to_owned())),
        },
        unpinned: (instance.version.clone())
            .filter(|_| matches!(goal, Goal::Unbuilt))
            .map(|pin| (pin, (!follows_native(instance)).then(|| check.to.clone()))),
        then: matches!(goal, Goal::Held | Goal::Unbuilt).then(|| instances::Held {
            previous_native: None,
            native_follows: None,
            on: (matches!(goal, Goal::Held) || follows_native(instance)).then(|| check.to.clone()),
            stayed: None,
            without: check.mods.unfit.iter().map(left).collect(),
        }),
    };
    let moved = std::cell::Cell::new(false);
    // Under the folder's lock, right before the first file changes.
    let before = |mods: &Mods| {
        match goal {
            Goal::Held => {
                let now = instances::find_id(id).map_err(NotInstalled::Stopped)?;
                if now.held.on.as_deref() != Some(check.on.as_str()) {
                    return Err(NotInstalled::Stopped(other_version(instance)));
                }
            }
            Goal::Native { .. } | Goal::Unbuilt => {
                unchanged(instance).map_err(NotInstalled::Stopped)?;
            }
        }
        // One turned on since the check would be left without a build.
        if matches!(goal, Goal::Unbuilt) && !only_replaced_native(home, mods) {
            return Err(NotInstalled::Changed(Box::new(mods.clone())));
        }
        if let Goal::Native {
            built, mods: of, ..
        } = goal
        {
            if !same_native(home, mods, built, of) {
                return Err(NotInstalled::Changed(Box::new(mods.clone())));
            }
        }
        // As they are now: one can have been made, or saved with such a mod, since the check.
        let mut worlds = at_stake(home, mods).map_err(NotInstalled::Stopped)?;
        let folders = |worlds: &[World]| -> std::collections::BTreeSet<_> {
            worlds.iter().map(|w| w.path.clone()).collect()
        };
        if folders(&worlds) != folders(&check.worlds) {
            return Err(NotInstalled::Changed(Box::new(mods.clone())));
        }
        if let Goal::Native { agreed, built, .. } = goal {
            let known = folders(&worlds);
            // The build asked about what it left out itself; a world can be saved with it since,
            // and one that was to be backed up has to be there still.
            let Some(record) = native_status::record(built) else {
                return Err(NotInstalled::Changed(Box::new(mods.clone())));
            };
            let off: Vec<String> = (record["left_out"].as_array().into_iter().flatten())
                .filter_map(|m| m["id"].as_str().map(str::to_owned))
                .collect();
            let unasked = |w: &World| {
                // The plan the player took named its own mods with their worlds.
                let planned =
                    |id: &String| known.contains(&w.path) && mods.unfit.iter().any(|m| m.id == *id);
                let lost: Vec<String> = (off.iter())
                    .filter(|id| w.mods.contains(id) && !planned(id))
                    .cloned()
                    .collect();
                !lost.is_empty() && !(agreed.names(&w.path) && agreed.covers(&w.path, &lost))
            };
            let all = if agreed.worlds().next().is_some() {
                worlds::list_checked(home)
            } else {
                worlds::for_update(home, &off)
            }
            .map_err(NotInstalled::Stopped)?;
            if all.iter().any(unasked)
                || (agreed.worlds()).any(|path| !all.iter().any(|w| w.path == *path))
            {
                return Err(NotInstalled::Changed(Box::new(mods.clone())));
            }
            let more = all.into_iter();
            worlds.extend(more.filter(|w| agreed.names(&w.path) && !known.contains(&w.path)));
        }
        back_up(home, &worlds).map_err(NotInstalled::Stopped)?;
        if matches!(goal, Goal::Native { .. } | Goal::Unbuilt) {
            crate::native_mods::check_cancelled().map_err(NotInstalled::Stopped)?;
        }
        if !mods.fitting.is_empty() {
            started.save(home).map_err(NotInstalled::Stopped)?;
        }
        let went = match goal {
            Goal::Held => {
                let without = mods.unfit.iter().map(left).collect();
                let_go(id, &check.on, &check.to, Some(without))
            }
            Goal::Native { built, .. } => play_native(instance, built),
            Goal::Unbuilt => unpin(instance, &check.to, &started),
        };
        // One that failed can be saved all the same.
        moved.set(!matches!(went, Ok(false)));
        went.map_err(NotInstalled::Stopped)?;
        (moved.get().then_some(())).ok_or_else(|| NotInstalled::Stopped(other_version(instance)))
    };
    let done = install(home, &check.mods, &before);
    let back = match moved.get() && done.is_err() {
        true => go_back(id, &started),
        false => Ok(()),
    };
    // What couldn't be taken back is tried again at the next check or start.
    if let Err(e) = back.and_then(|()| started.forget(home)) {
        eprintln!("{e}");
    }
    match done {
        Ok(()) => Ok(Outcome::Done),
        Err(NotInstalled::Stopped(why)) => Err(why),
        Err(NotInstalled::Changed(mods)) => check.with(home, *mods).map(Outcome::Changed),
        Err(NotInstalled::Failed(failed)) => Failed::of(home, check, &failed).map(Outcome::Failed),
    }
}

/// Ends the updates a crash or a failed write left between their instance and their mod files:
/// with the new files in place the instance goes on with them, otherwise it is as before. At every
/// start, before anything can play an instance.
pub fn finish_started() {
    for i in instances::list() {
        if let Err(e) = finish(&i) {
            eprintln!("{}: {e}", i.name);
        }
    }
}

fn finish(i: &Instance) -> Result<(), String> {
    let Some((started, in_place)) = Started::left_in(&i.home)? else {
        return Ok(());
    };
    match in_place {
        true => go_on(&i.id, &started)?,
        false => go_back(&i.id, &started)?,
    }
    started.forget(&i.home)
}

/// A build as players read it.
pub fn build_name(tag: &str) -> String {
    nightly::update_name(tag).unwrap_or_else(|| tag.to_owned())
}

/// The builds of one move, by name. Two builds of one day share a name: then by their own.
pub fn names(on: &str, to: &str) -> (String, String) {
    let (on_name, to_name) = (build_name(on), build_name(to));
    if on_name == to_name {
        let own = |tag: &str| nightly::label(tag).unwrap_or_else(|| tag.to_owned());
        return (own(on), own(to));
    }
    (on_name, to_name)
}

fn trial_warning(to: &str) -> String {
    trf("Some mods may need an update for {build}. The build tries them and leaves out any that fail.", &[("build", to)])
}

/// What the dialog and the command line say first.
pub fn headline(check: &Check) -> String {
    let (_, to) = names(&check.on, &check.to);
    if !check.mods.trials.is_empty() {
        return trial_warning(&to);
    }
    if check.mods.unfit.iter().any(|m| check.mods.untested(m))
        || (check.mods.fitting.is_empty()
            && check.mods.unfit.is_empty()
            && check.mods.earlier_releases().next().is_some())
    {
        return trf("Move to {build}?", &[("build", &to)]);
    }
    let off = check.mods.unfit.len();
    let args = [
        ("build", to.as_str()),
        ("off", &off.to_string()),
        ("count", &check.mods.total.to_string()),
    ];
    match off {
        0 => trf(
            "Some of your mods need another version for {build}. Each has one that fits.",
            &args,
        ),
        1 => trf(
            "1 of your {count} mods doesn't work with {build} yet.",
            &args,
        ),
        _ => trf(
            "{off} of your {count} mods don't work with {build} yet.",
            &args,
        ),
    }
}

/// What a start or an update without a window says about an instance that stays where it is.
pub fn lines(w: &Waiting) -> Vec<String> {
    let (on, to) = names(&w.on, &w.to);
    let args = [
        ("instance", w.name.as_str()),
        ("on", on.as_str()),
        ("to", to.as_str()),
    ];
    let mut out = vec![trf("{instance} stays on {on}.", &args)];
    match &w.state {
        State::Advanced(note) => {
            return vec![
                format!("{} · {to} · {}", w.name, tr("Updated")),
                note.clone(),
            ]
        }
        State::Unknown(why) => out.push(unknown(&to, why)),
        State::Ask(check) | State::Stayed(check) => {
            out.push(headline(check));
            out.extend(check.mods.fitting.iter().map(replaced));
            out.extend(unchanged_lines(&check.mods));
            out.extend(patch_warning(&check.mods));
            out.extend(check.mods.unfit.iter().map(left_out));
        }
    }
    let action = match &w.state {
        State::Unknown(_) if !backend::is_installed(&w.on) => {
            if let Ok(i) = instances::find_id(&w.id) {
                out.push(recovery_warning(&i.home, &to));
            }
            recovery_hint(&w.id)
        }
        State::Unknown(_) => check_again(&w.name),
        State::Ask(c) | State::Stayed(c) if c.mods.retry() && !c.mods.trials.is_empty() => {
            trial_window().into()
        }
        State::Ask(c) | State::Stayed(c) if c.mods.retry() => {
            format!("{}\n{}", check_again(&w.name), retry_or_skip(&w.name))
        }
        _ => how(&w.name),
    };
    out.push(action);
    out
}

pub(crate) fn unchanged_lines(mods: &Mods) -> impl Iterator<Item = String> + '_ {
    mods.unchanged().map(|m| {
        let status = if let Some(game) = &m.earlier_game {
            trf("Made for Minecraft {game}", &[("game", game)])
        } else if m.untested {
            crate::native_mods::fit::untested().into()
        } else {
            tr("Fits this game").into()
        };
        format!("{}: {status} ({})", m.name, m.version)
    })
}

/// What happens to the file of `m`.
pub fn replaced(m: &Fitting) -> String {
    match added(m) {
        Some(added) => format!("{}: {added}", m.name),
        None => trf(
            "{mod}: {from} is replaced with {to}, which fits",
            &[("mod", &m.name), ("from", &m.from), ("to", &m.to)],
        ),
    }
}

/// That `m` is left out, and why.
pub fn left_out(m: &Unfit) -> String {
    trf(
        "{mod}: left out. {why}",
        &[("mod", &m.name), ("why", &sentence(&m.why))],
    )
}

/// What is said of a library that wasn't installed, or was turned off; None for a replaced mod.
pub fn added(m: &Fitting) -> Option<String> {
    (m.from.is_empty() || m.from == m.to).then(|| {
        trf(
            "{version} is added, as another mod needs it",
            &[("version", &m.to)],
        )
    })
}

/// A reason on its own: elsewhere it follows a mod's name.
pub fn sentence(why: &str) -> String {
    let mut rest = why.chars();
    let first = rest.next().map(char::to_uppercase);
    first.into_iter().flatten().chain(rest).collect()
}

/// Why nothing is known about the mods on `build`.
pub fn unknown(build: &str, why: &str) -> String {
    trf(
        "Your mods couldn't be checked against {build}. {why}",
        &[("build", build), ("why", why)],
    )
}

fn trial_window() -> &'static str {
    tr("This update needs to try native mods. Update from the launcher window so you can recover if startup fails.")
}

fn retry_or_skip(name: &str) -> String {
    trf(
        "Try again, or go on without what failed: horizon-launcher instance version \"{instance}\" latest --without-failed",
        &[("instance", name)],
    )
}

/// How to update without a window.
pub fn how(name: &str) -> String {
    trf(
        "To update it anyway: horizon-launcher instance version \"{instance}\" latest",
        &[("instance", name)],
    )
}

pub fn recovery_hint(id: &str) -> String {
    format!(
        "{}: horizon-launcher instance version \"{id}\" latest --skip-mod-check",
        tr("Update anyway")
    )
}

/// How to check and update without a window, after a check that couldn't be made.
fn check_again(name: &str) -> String {
    trf(
        "To check again and update: horizon-launcher instance version \"{instance}\" latest",
        &[("instance", name)],
    )
}

/// The start of an instance held back, said without a check: it must not wait for one.
pub fn start_line(instance: &Instance) -> Option<String> {
    let (on, to) = held_back(instance)?;
    if !backend::is_installed(&on) {
        return None;
    }
    let (on, to) = names(&on, &to);
    Some(format!(
        "{} {}",
        trf(
            "{instance} plays {on}: some of its mods may not work with {to}, which is installed.",
            &[("instance", &instance.name), ("on", &on), ("to", &to)],
        ),
        how(&instance.name)
    ))
}

/// `instance version NAME latest`: what the window's Update anyway does. Worlds at stake are
/// backed up. Returns what to say; None when the instance isn't held back. Err, and the instance
/// stays, when its mods can't be checked, or when a mod's fitting version can't be installed and
/// the player doesn't go on `without_failed`.
pub fn update_named(
    query: &str,
    without_failed: bool,
    progress: &dyn Fn(&str, f32),
) -> Result<Option<Vec<String>>, String> {
    update_named_with(query, without_failed, next_build::check_follower, progress)
}

fn update_named_with(
    query: &str,
    without_failed: bool,
    check: impl Fn(&Path, &str) -> Result<Mods, String>,
    progress: &dyn Fn(&str, f32),
) -> Result<Option<Vec<String>>, String> {
    let i = instances::find(query)?;
    let Some((on, to)) = held_back(&i) else {
        return Ok(None);
    };
    let mut check = check_order(&on, &to)
        .and_then(|()| judge(&i, &on, &to, check))
        .map_err(|why| {
            let state = State::Unknown(why);
            lines(&waiting(&i, on.clone(), to.clone(), state)).join("\n")
        })?;
    let mut said = Vec::new();
    let mut tries = 0;
    loop {
        if check.mods.retry() && !without_failed {
            return Err(lines(&waiting(&i, on, to, State::Ask(check))).join("\n"));
        }
        tries += 1;
        let failed = match update(&i.id, &check, progress)? {
            Outcome::Done => break,
            // Nothing was shown here yet: the command asks for the update as it is now.
            Outcome::Changed(now) if tries < 5 => {
                check = now;
                continue;
            }
            Outcome::Changed(_) => {
                return Err(format!("{}\n{}", changed(), check_again(&i.name)));
            }
            Outcome::Failed(failed) => failed,
        };
        said.extend(failed.said);
        if !without_failed {
            let (on, _) = names(&on, &to);
            said.push(trf(
                "{instance} stays on {on}.",
                &[("instance", &i.name), ("on", &on)],
            ));
            said.push(retry_or_skip(&i.name));
            return Err(said.join("\n"));
        }
        check = failed.plan;
    }
    if !check.mods.unfit.is_empty() {
        let names: Vec<&str> = check.mods.unfit.iter().map(|m| m.name.as_str()).collect();
        said.push(trf(
            "Left out until they have a version that fits: {mods}. They stay installed.",
            &[("mods", &names.join(", "))],
        ));
    }
    if !check.worlds.is_empty() {
        said.push(trf(
            "Backed up first: {worlds}.",
            &[("worlds", &world_names(&check.worlds).join(", "))],
        ));
    }
    Ok(Some(said))
}

#[cfg(test)]
mod tests;
