//! What moving a game folder to another installed build does to the mods turned on in it, by the
//! checks an install and the game's loader go by. Nothing here changes the folder.
use super::{auto, installed, loaded, package_refusal_for, trf, wasm};
use super::{Downloads, InstallPlanner, Loaded};
use crate::browser::SourceId;
use crate::native_mods::sdk_cache::History;
use crate::native_mods::{fit, needing};
use horizon_platform::mod_package::{dependencies, index, manifest::Side, Manifest, Package};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// A mod file that is replaced or added along with the build: a mod it doesn't load as it is
/// installed, with a version it does load, or a library such a version needs.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Fitting {
    pub id: String,
    pub name: String,
    /// The installed version; empty when it isn't installed.
    pub from: String,
    pub to: String,
    pub sha256: String,
    /// Its blocks, items and the like the other version no longer has.
    pub drops: bool,
    /// The build doesn't load the installed one; otherwise only another mod needs this one.
    pub wanted: bool,
    /// The mods version `to` needs.
    pub needs: Vec<String>,
}

/// A mod the build doesn't load and that has no version known to fit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unfit {
    pub id: String,
    pub name: String,
    pub version: String,
    pub why: String,
    /// A patch could not be checked because the old source was unreachable.
    pub retry: bool,
}

/// The installed files, including those that need no action. A successful
/// comparison establishes compatibility with the build's API, not a test run.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Checked {
    pub id: String,
    pub name: String,
    pub version: String,
    pub patch: bool,
    pub untested: bool,
    /// The source release when retaining this mod depends on expanded compatibility.
    pub earlier_game: Option<String>,
}

/// The mods turned on in a game folder, against a build.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Mods {
    /// How many are turned on.
    pub total: usize,
    pub checked: Box<[Checked]>,
    /// A follower can move without replacing a game patch. An explicit native
    /// update still looks for replacements and requires a complete build plan.
    pub following: bool,
    pub fitting: Vec<Fitting>,
    pub unfit: Vec<Unfit>,
    /// Native patches the build can only try, by id and version.
    pub trials: Vec<(String, String)>,
    /// Required edges the build uses to isolate failures, including unchanged files.
    pub requirements: Box<[(String, String)]>,
    /// The mods the player goes on without though they may have a version that fits, and why.
    pub skipped: Vec<(String, String)>,
}

impl Mods {
    pub fn unchanged(&self) -> impl Iterator<Item = &Checked> {
        self.checked.iter().filter(|m| {
            !self.fitting.iter().any(|f| f.id == m.id) && !self.unfit.iter().any(|u| u.id == m.id)
        })
    }

    pub fn earlier_releases(&self) -> impl Iterator<Item = (&Checked, &str)> {
        self.unchanged()
            .filter_map(|m| m.earlier_game.as_deref().map(|game| (m, game)))
    }

    pub fn untested(&self, m: &Unfit) -> bool {
        m.retry || self.checked.iter().any(|c| c.id == m.id && c.untested)
    }

    pub fn patch(&self, id: &str) -> bool {
        self.checked.iter().any(|m| m.id == id && m.patch)
    }

    pub fn retry(&self) -> bool {
        self.unfit.iter().any(|m| m.retry)
    }

    /// Whether both do the same to the same mods, in whatever order and words.
    fn same_plan(&self, other: &Self) -> bool {
        let files = |mods: &Self| {
            let mut files = mods.fitting.clone();
            files.sort_by(|a, b| a.id.cmp(&b.id));
            files
        };
        let left = |mods: &Self| {
            let left = mods.unfit.iter();
            let mut left: Vec<_> = left
                .map(|m| (m.id.clone(), m.version.clone(), m.retry))
                .collect();
            left.sort();
            left
        };
        files(self) == files(other)
            && left(self) == left(other)
            && self.checked == other.checked
            && self.trials == other.trials
            && self.requirements == other.requirements
    }
}

fn packages(folder: &Path, paths: &mut Vec<PathBuf>, directories: bool) -> Result<(), String> {
    let dir = match std::fs::read_dir(folder) {
        Ok(dir) => dir,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && !folder.is_symlink() => return Ok(()),
        Err(e) => return Err(format!("{}: {e}", folder.display())),
    };
    let start = paths.len();
    for entry in dir {
        let path = entry
            .map_err(|e| format!("{}: {e}", folder.display()))?
            .path();
        if path.extension().is_some_and(|e| e == "hmod")
            || (directories && path.is_dir() && Package::has_manifest(&path))
        {
            paths.push(path);
        }
    }
    paths[start..].sort();
    Ok(())
}

/// The switches and the complete list of packages: content mods, then native ones.
pub(crate) fn inventory(home: &Path) -> Result<(String, Vec<PathBuf>), String> {
    inventory_in(home, false)
}

/// Both follower holds and compatibility checks need unpacked content mods.
/// The picker also checks for native projects that cannot be staged as archives.
pub(super) fn inventory_in(
    home: &Path,
    native_directories: bool,
) -> Result<(String, Vec<PathBuf>), String> {
    let on = crate::browser::java::mods_list_checked(home)?;
    let mut paths = Vec::new();
    packages(&home.join(crate::browser::java::MODS_DIR), &mut paths, true)?;
    packages(
        &home.join(crate::native_mods::INSTALLED),
        &mut paths,
        native_directories,
    )?;
    Ok((on, paths))
}

/// One mod turned on in the folder.
struct Found {
    id: String,
    name: String,
    version: String,
    manifest: Manifest,
    native: bool,
    patch: bool,
    untested: bool,
    trial: bool,
    retry: bool,
    earlier_game: Option<String>,
    /// Why the build doesn't load it, when it is known not to.
    why: Option<String>,
}

/// The mod at `path`, when it is turned on and can be read: a file no build can read is the Mods
/// page's to report.
#[allow(clippy::type_complexity)]
fn read<'a>(
    home: &Path,
    list: &'a installed::Installed,
    on: &str,
    path: &Path,
) -> Option<(
    Option<&'a installed::Entry>,
    Option<index::native::Bundle>,
    Found,
)> {
    let entry = list
        .entries
        .iter()
        .find(|e| e.source == SourceId::Horizon && home.join(&e.file) == path);
    let native = index::native::Bundle::read(path).ok();
    let manifest = match &native {
        Some(bundle) => bundle.manifest.clone(),
        None => Package::read(path).ok()?.manifest,
    };
    if !crate::browser::java::is_enabled_in(on, &manifest.id) {
        return None;
    }
    let name = match (entry, manifest.name.trim()) {
        (Some(entry), _) => entry.title.clone(),
        (None, "") => manifest.id.clone(),
        (None, name) => name.to_owned(),
    };
    let found = Found {
        id: manifest.id.clone(),
        name,
        version: manifest.version.clone(),
        native: native.is_some(),
        patch: native.as_ref().is_some_and(|bundle| {
            let cargo = bundle
                .files
                .get("Cargo.toml")
                .and_then(|bytes| std::str::from_utf8(bytes).ok())
                .and_then(|text| text.parse::<toml::Table>().ok());
            index::native::changes_game(&manifest, cargo.as_ref()).is_some()
        }),
        untested: false,
        trial: false,
        retry: false,
        earlier_game: None,
        manifest,
        why: None,
    };
    Some((entry, native, found))
}

/// The mods `manifest` can't do without.
fn required(manifest: &Manifest) -> impl Iterator<Item = &String> {
    let needs = manifest.dependencies.iter();
    needs
        .filter(|(_, d)| !d.details().optional)
        .map(|(id, _)| id)
}

/// Checks the mods of `home` against installed build `tag`: all an update would do to them. Workers
/// only: it reads the build's SDK files and the registry. Err when they can't be compared now, or
/// the registry doesn't answer for one that doesn't load, which says nothing about the mods: a
/// later check decides.
pub(crate) fn check(home: &Path, tag: &str, history: History) -> Result<Mods, String> {
    let _game = crate::game_shader_api::for_build(home, tag, history);
    check_from(home, crate::nightly::date_of(tag).is_some(), false, loaded)
}

pub(crate) fn check_follower(home: &Path, tag: &str) -> Result<Mods, String> {
    let _game = crate::game_shader_api::for_build(home, tag, History::default());
    check_from(home, crate::nightly::date_of(tag).is_some(), true, loaded)
}

fn check_from(
    home: &Path,
    published: bool,
    following: bool,
    registry: impl Fn() -> Result<Loaded, String>,
) -> Result<Mods, String> {
    let staging = tempfile::tempdir().map_err(|e| e.to_string())?;
    let place = Place {
        home,
        published,
        folder: staging.path(),
        stop: &|| Ok(()),
        progress: &|_, _| {},
    };
    let initial = Mods {
        following,
        ..Mods::default()
    };
    plan(&place, &registry, &initial, |mods, _| Ok(mods)).map_err(|e| match e {
        NotInstalled::Stopped(why) => why,
        // Nothing was promised yet.
        NotInstalled::Changed(_) | NotInstalled::Failed(_) => unreachable!(),
    })
}

/// Where a plan is made and what for.
struct Place<'a> {
    home: &'a Path,
    /// The build is a published one.
    published: bool,
    /// For the files of versions that are compared.
    folder: &'a Path,
    progress: &'a dyn Fn(&str, f32),
    stop: &'a dyn Fn() -> Result<(), String>,
}

/// Plans what the move to this operation's build does to the mods, with every file it needs
/// downloaded, and gives it to `then`. `shown` is the plan the player agreed to, if any: its
/// skipped mods are left out, and a mod it promised that can't be had is a failure.
fn plan<R>(
    place: &Place<'_>,
    registry: &dyn Fn() -> Result<Loaded, String>,
    shown: &Mods,
    then: impl FnOnce(Mods, Option<(&Loaded, &InstallPlanner<'_>)>) -> Result<R, NotInstalled>,
) -> Result<R, NotInstalled> {
    use NotInstalled::Stopped;
    let home = place.home;
    let list = installed::Installed::load(home).map_err(Stopped)?;
    // Only a mod that has to be replaced needs the registry.
    let answer = std::cell::OnceCell::new();
    let ask = || answer.get_or_init(registry).as_ref();
    let found = look(place, &list, &ask, shown).map_err(Stopped)?;
    let mut mods = Mods {
        total: found.len(),
        following: shown.following,
        checked: found
            .iter()
            .map(|m| Checked {
                id: m.id.clone(),
                name: m.name.clone(),
                version: m.version.clone(),
                patch: m.patch,
                untested: m.untested || m.retry,
                earlier_game: m.earlier_game.clone(),
            })
            .collect(),
        trials: found
            .iter()
            .filter(|m| m.trial)
            .map(|m| (m.id.clone(), m.version.clone()))
            .collect(),
        skipped: shown.skipped.clone(),
        ..Mods::default()
    };
    mods.trials.sort();
    mods.requirements = found
        .iter()
        .flat_map(|m| {
            dependencies::from_manifest(&m.manifest.dependencies, Side::Client)
                .into_iter()
                .filter(|d| !d.optional)
                .map(|d| (m.id.clone(), d.id))
        })
        .collect();
    mods.requirements.sort();
    // A modpack's own mods move with it, and one from elsewhere has no other version here.
    let replaceable = |m: &&Found| {
        m.why.is_some()
            && !m.retry
            && !(shown.following && m.patch)
            && !shown.skipped.iter().any(|(id, _)| *id == m.id)
            && entry_of(&list, &m.id).is_some()
    };
    let in_pack = auto::in_pack(home);
    let wanted: Vec<&Found> = found
        .iter()
        .filter(replaceable)
        .filter(|_| !in_pack)
        .collect();
    if wanted.is_empty() {
        leave_out(&mut mods, &found, |_| true);
        return then(mods, None);
    }
    let l = ask().map_err(|why| Stopped(no_answer(why)))?;
    let mut planner = InstallPlanner::new(&l.index, home, &list);
    planner.only_compared = true;
    planner.downloads = Some(Downloads {
        files: &l.files,
        folder: place.folder,
        progress: place.progress,
        paths: HashMap::new(),
        unanswered: Default::default(),
    });
    let overrides = dependencies::Overrides::read(&home.join(crate::browser::java::MODS_DIR));
    let overrides = overrides.map_err(Stopped)?;
    // The mods without a version that fits. Each one found starts the plan over: what was
    // planned for it, or for a mod that needs it, isn't installed.
    let mut without: Vec<&str> = Vec::new();
    'plan: loop {
        planner.selected.clear();
        planner.steps.clear();
        let mut failed = Vec::new();
        // Each mod something was planned for, and where its steps end.
        let mut planned: Vec<(&str, usize)> = Vec::new();
        for m in &wanted {
            if without.contains(&m.id.as_str()) {
                continue;
            }
            match add_fitting(&mut planner, &l.index, &list, m) {
                Ok(true) => planned.push((&m.id, planner.steps.len())),
                Ok(false) => without.push(&m.id),
                Err(why) => {
                    let unanswered = planner.downloads.as_ref().and_then(|d| d.unanswered.take());
                    if shown.fitting.iter().any(|f| f.id == m.id) {
                        failed.push((m.id.clone(), unanswered.unwrap_or(why)));
                    } else if let Some(why) = unanswered {
                        return Err(Stopped(no_answer(&why)));
                    } else {
                        without.push(&m.id);
                        continue 'plan;
                    }
                }
            }
        }
        if !failed.is_empty() {
            return Err(NotInstalled::Failed(failed));
        }
        let manifests = new_manifests(&mut planner).map_err(Stopped)?;
        let steps = planner.steps.iter().zip(&manifests);
        mods.fitting = steps
            .map(|(step, new)| planned_file(&planner, &found, step, new.as_ref()))
            .collect();
        mods.unfit.clear();
        let has_none =
            |m: &Found| without.contains(&m.id.as_str()) || !wanted.iter().any(|w| w.id == m.id);
        leave_out(&mut mods, &found, has_none);
        let left = |new: &Option<Manifest>| {
            let id = new.as_ref().map(|new| &new.id);
            id.is_some_and(|id| mods.unfit.iter().any(|u| u.id == *id))
        };
        let refused = manifests.iter().position(left);
        let Some(step) = refused.or_else(|| clash(&found, &manifests, &overrides)) else {
            return then(mods, Some((l, &planner)));
        };
        // The mod the file was planned for goes without: what is installed stays as it is.
        let planned_for = planned.iter().find(|(_, end)| step < *end);
        without.push(planned_for.expect("every step was planned for a mod").0);
    }
}

/// The manifest of each planned file; None for one that isn't a mod.
fn new_manifests(planner: &mut InstallPlanner<'_>) -> Result<Vec<Option<Manifest>>, String> {
    let steps = planner.steps.iter().map(|s| (s.project, s.version));
    let steps: Vec<_> = steps.collect();
    let read = |(p, v): (&index::Project, &index::Version)| {
        let path = match p.kind {
            index::Kind::Mod | index::Kind::NativeMod => planner.checked_file(p, v)?,
            _ => return Ok(None),
        };
        let manifest = match p.kind {
            index::Kind::NativeMod => index::native::Bundle::read(&path)?.manifest,
            _ => Package::read(&path)?.manifest,
        };
        Ok(Some(manifest))
    };
    steps.into_iter().map(read).collect()
}

/// The first planned file that breaks a requirement among the mods turned on once `planned` are
/// installed, by the rules the game starts by: with one broken it doesn't start. What was broken
/// before isn't the plan's.
fn clash(
    found: &[Found],
    planned: &[Option<Manifest>],
    overrides: &dependencies::Overrides,
) -> Option<usize> {
    use dependencies::Error;
    let at = |id: &str| {
        let is = |new: &Option<Manifest>| new.as_ref().is_some_and(|new| new.id == id);
        planned.iter().position(is)
    };
    // The game still counts a Wasm or content mod it doesn't load; a native one isn't built.
    let stays = |m: &&Found| at(&m.id).is_none() && !(m.native && m.why.is_some());
    let mut seen = HashSet::new();
    let mut manifests: Vec<Manifest> = planned
        .iter()
        .flatten()
        .chain(found.iter().filter(stays).map(|m| &m.manifest))
        .filter(|m| seen.insert(m.id.as_str()))
        .cloned()
        .collect();
    loop {
        let all: Vec<&Manifest> = manifests.iter().collect();
        let error = dependencies::resolve_manifests(&all, Side::Client, overrides).err()?;
        let between = match error {
            Error::Cycle { mods } => mods,
            Error::Manifest { owner, target, .. }
            | Error::Missing { owner, target, .. }
            | Error::NoApi { owner, target, .. }
            | Error::CargoConflict { owner, target }
            | Error::Version { owner, target, .. }
            | Error::Incompatible { owner, target, .. } => vec![owner, target],
            Error::Duplicate(_) => return None,
        };
        if let Some(step) = between.iter().find_map(|id| at(id)) {
            return Some(step);
        }
        for m in manifests.iter_mut().filter(|m| between.contains(&m.id)) {
            m.dependencies.retain(|id, _| !between.contains(id));
            m.incompatible.retain(|id, _| !between.contains(id));
            m.load_before.retain(|id| !between.contains(id));
        }
    }
}

/// The mods turned on in the folder, each with why the build doesn't load it, if it doesn't.
fn look<'a>(
    place: &Place<'_>,
    list: &installed::Installed,
    registry: &dyn Fn() -> Result<&'a Loaded, &'a String>,
    shown: &Mods,
) -> Result<Vec<Found>, String> {
    let (on, paths) = inventory(place.home)?;
    let mut found = Vec::new();
    for path in paths {
        let Some((entry, native, mut m)) = read(place.home, list, &on, &path) else {
            continue;
        };
        let skip = shown.skipped.iter().find(|(id, _)| *id == m.id);
        m.why = match (skip, native) {
            (Some((_, why)), _) => {
                m.untested = shown.checked.iter().any(|c| c.id == m.id && c.untested);
                Some(why.clone())
            }
            (None, Some(bundle)) => match native_refusal(bundle, &mut m, place.stop) {
                // Missing historical sources say nothing about the other mods.
                // The native build still checks this patch before running it.
                Err(_) if shown.following && m.patch => {
                    (place.stop)()?;
                    m.untested = true;
                    None
                }
                result => result?,
            },
            (None, None) => {
                let index = registry();
                // Only the registry knows which game such a mod was made for.
                if let (Some(_), false, Err(why)) = (entry, m.manifest.internals.is_empty(), &index)
                {
                    return Err(no_answer(why));
                }
                let listed = index.ok().zip(entry).and_then(|(l, e)| {
                    let p = l.index.project(&e.project)?;
                    Some((p, p.versions.iter().find(|v| v.version == e.version)?))
                });
                let target_game = listed
                    .map(|_| {
                        crate::game_shader_api::wasm_target()
                            .and_then(|target| target.native()?.game_release())
                            .ok_or_else(unread_sdk)
                    })
                    .transpose()?;
                let listed = listed.zip(target_game.as_deref());
                let why = wasm_refusal(&path, listed, place.published, &mut m.untested)?;
                if why.is_none() {
                    m.earlier_game = listed.and_then(|((_, v), game)| earlier_game(&v.game, game));
                }
                why
            }
        };
        found.push(m);
    }
    Ok(found)
}

/// The list's entry of mod `id`, when it is from Horizon's registry.
fn entry_of<'a>(list: &'a installed::Installed, id: &str) -> Option<&'a installed::Entry> {
    list.entries
        .iter()
        .find(|e| e.source == SourceId::Horizon && super::mod_id(e).unwrap_or(&e.project) == id)
}

/// Leaves out the mods the build doesn't load that `has_none` says have no other version, and
/// those that need them.
fn leave_out(mods: &mut Mods, found: &[Found], has_none: impl Fn(&Found) -> bool) {
    for m in found.iter().filter(|m| has_none(m)) {
        if let Some(why) = &m.why {
            mods.unfit.push(Unfit {
                retry: m.retry,
                id: m.id.clone(),
                name: m.name.clone(),
                version: m.version.clone(),
                why: why.clone(),
            });
        }
    }
    leave_dependents(mods, found);
}

/// What the player is told of a planned file.
fn planned_file(
    planner: &InstallPlanner<'_>,
    found: &[Found],
    step: &super::InstallStep<'_>,
    manifest: Option<&Manifest>,
) -> Fitting {
    let (p, v) = (step.project, step.version);
    let old = planner.installed.find(SourceId::Horizon, &p.id);
    let id = old.and_then(super::mod_id).unwrap_or(&p.id);
    let m = found.iter().find(|m| m.id == id);
    let from = m.map(|m| &m.version).or(old.map(|old| &old.version));
    let from = from.cloned().unwrap_or_default();
    let new = planner
        .downloads
        .as_ref()
        .and_then(|d| d.paths.get(&v.file.sha256));
    let drops = match old {
        // Not comparable: said as if it dropped some, so its worlds are offered a backup.
        Some(old) if p.kind == index::Kind::Mod && from != v.version => new.is_none_or(|new| {
            auto::dropped(&planner.home.join(&old.file), new).map_or(true, |d| !d.is_empty())
        }),
        _ => false,
    };
    Fitting {
        id: id.to_owned(),
        name: m
            .map(|m| &m.name)
            .or(old.map(|old| &old.title))
            .unwrap_or(&p.name)
            .clone(),
        from,
        to: v.version.clone(),
        sha256: v.file.sha256.clone(),
        drops,
        wanted: m.is_some_and(|m| m.why.is_some()),
        needs: (v.requirements().iter().map(|r| &r.id))
            .chain(manifest.into_iter().flat_map(required))
            .cloned()
            .collect(),
    }
}

/// A mod that needs one of `mods.unfit` is left out with it: what a replaced one needs is up to its
/// new version.
fn leave_dependents(mods: &mut Mods, found: &[Found]) {
    let named = |id: &str| found.iter().find(|m| m.id == id);
    let gone: Vec<String> = mods.unfit.iter().map(|m| m.id.clone()).collect();
    let needs: Vec<_> = found
        .iter()
        .map(|m| {
            let new = mods.fitting.iter().find(|f| f.id == m.id);
            let needs = match new {
                Some(new) => new.needs.iter().map(String::as_str).collect(),
                None => required(&m.manifest).map(String::as_str).collect(),
            };
            (m.id.as_str(), needs)
        })
        .collect();
    for (id, needed) in needing(&gone, &needs) {
        let Some(m) = named(&id) else { continue };
        let library = named(&needed).map_or(needed.as_str(), |m| m.name.as_str());
        mods.fitting.retain(|f| f.id != id);
        mods.unfit.push(Unfit {
            retry: false,
            id,
            name: m.name.clone(),
            version: m.version.clone(),
            why: trf(
                "it needs {library}, which doesn't fit",
                &[("library", library)],
            ),
        });
    }
}

/// `mods` when the promised versions of `failed` (ids, and why) can't be had: those are left out,
/// and with them the mods that need them and the libraries only they needed. Nothing is asked or
/// downloaded.
pub(crate) fn without(
    home: &Path,
    mods: &Mods,
    failed: &[(String, String)],
) -> Result<Mods, String> {
    let mut mods = mods.clone();
    for (id, why) in failed {
        let Some(at) = mods.fitting.iter().position(|m| m.id == *id) else {
            continue;
        };
        let m = mods.fitting.remove(at);
        mods.skipped.push((id.clone(), why.clone()));
        mods.unfit.push(Unfit {
            retry: false,
            id: m.id,
            name: m.name,
            version: m.from,
            why: why.clone(),
        });
    }
    let list = installed::Installed::load(home)?;
    let (on, paths) = inventory(home)?;
    let found: Vec<Found> = paths
        .iter()
        .filter_map(|path| read(home, &list, &on, path))
        .map(|(_, _, found)| found)
        .collect();
    leave_dependents(&mut mods, &found);
    loop {
        let needed = |m: &Fitting| m.wanted || mods.fitting.iter().any(|f| f.needs.contains(&m.id));
        let kept: Vec<Fitting> = mods.fitting.iter().filter(|m| needed(m)).cloned().collect();
        if kept.len() == mods.fitting.len() {
            return Ok(mods);
        }
        mods.fitting = kept;
    }
}

fn no_answer(why: &str) -> String {
    trf(
        "Horizon's mod registry didn't answer: {error}",
        &[("error", why)],
    )
}

fn earlier_game(source: &str, target: &str) -> Option<String> {
    (index::earlier_release(source, target) && !index::previous_game(source, target))
        .then(|| source.to_owned())
}

fn unread_sdk() -> String {
    crate::i18n::tr("The build's mod tools couldn't be read. Check your internet connection.")
        .to_owned()
}

/// Why the build of this operation leaves native mod `bundle` out.
fn native_refusal(
    bundle: index::native::Bundle,
    found: &mut Found,
    stop: &dyn Fn() -> Result<(), String>,
) -> Result<Option<String>, String> {
    let target = crate::game_shader_api::wasm_target();
    let build = target.as_ref().and_then(|target| target.native());
    let game = build.and_then(|build| build.game_release());
    let pin = bundle
        .manifest
        .native
        .as_ref()
        .filter(|n| super::ordinary_game(&n.game, game.as_deref().unwrap_or(super::GAME)))
        .map(|n| n.horizon.as_str());
    if build.is_some_and(|build| pin == Some(build.commit.as_str())) {
        return Ok(None);
    }
    let build = build
        .filter(|build| build.prepare())
        .ok_or_else(unread_sdk)?;
    let patch = bundle
        .manifest
        .native
        .as_ref()
        .is_some_and(|n| !n.mixin.is_empty() || !n.module.is_empty() || !n.bridge.is_empty());
    Ok(match build.compare(bundle, stop)? {
        Some(fit::Verdict::Untested { .. }) => {
            found.untested = true;
            found.trial = patch;
            None
        }
        Some(verdict) => {
            if matches!(verdict, fit::Verdict::Fits { .. }) {
                let target_game = build.sdk_game().ok_or_else(unread_sdk)?;
                found.earlier_game = found
                    .manifest
                    .native
                    .as_ref()
                    .and_then(|source| earlier_game(&source.game, &target_game));
            }
            found.retry = verdict.retry();
            found.untested = matches!(
                verdict,
                fit::Verdict::Patch {
                    unchecked: true,
                    ..
                } | fit::Verdict::NoList { .. }
            );
            fit::left_out_why(&verdict)
        }
        None => {
            found.untested = true;
            None
        }
    })
}

/// Why the build of this operation refuses the Wasm or content mod at `path`; `listed` is what
/// the registry says of that file.
fn wasm_refusal(
    path: &Path,
    listed: Option<((&index::Project, &index::Version), &str)>,
    published: bool,
    untested: &mut bool,
) -> Result<Option<String>, String> {
    let package = Package::read(path)?;
    let code = index::Wasm::inspect(&package, path)?.is_some();
    if published && code && !wasm::comparable() {
        return Err(unread_sdk());
    }
    let why = match listed {
        Some(((p, v), game)) => package_refusal_for(p, v, &package, path, game)?.map(|why| {
            why.strip_prefix(&format!("{}: ", p.name))
                .map_or(why.clone(), str::to_owned)
        }),
        None => wasm::inspect(&package, path, false)?,
    };
    *untested = why.is_none() && code && (!wasm::comparable() || wasm::unverified(&package, path)?);
    Ok(why)
}

/// Why [`install_fitting`] changed nothing.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum NotInstalled {
    /// The plan isn't the one the player was shown any more: what it is now.
    Changed(Box<Mods>),
    /// The promised mods that failed, and why; when the reason isn't one mod's, all of them.
    Failed(Vec<(String, String)>),
    /// Something else, which says nothing about a mod.
    Stopped(String),
}

/// Does exactly what `shown` says to the mods of `home`, for build `tag`: plans it once more, under
/// the folder's lock, and installs those files, all of them or none, when nothing differs.
/// `before` runs once everything is downloaded and checked, right before the first file changes.
pub(crate) fn install_fitting(
    home: &Path,
    tag: &str,
    shown: &Mods,
    before: &dyn Fn(&Mods) -> Result<(), NotInstalled>,
    progress: &dyn Fn(&str, f32),
    stop: &dyn Fn() -> Result<(), String>,
) -> Result<(), NotInstalled> {
    let _game = crate::game_shader_api::for_build(home, tag, History::default());
    let published = crate::nightly::date_of(tag).is_some();
    install_all(home, published, shown, &loaded, before, progress, stop)
}

fn install_all(
    home: &Path,
    published: bool,
    shown: &Mods,
    registry: &dyn Fn() -> Result<Loaded, String>,
    before: &dyn Fn(&Mods) -> Result<(), NotInstalled>,
    progress: &dyn Fn(&str, f32),
    stop: &dyn Fn() -> Result<(), String>,
) -> Result<(), NotInstalled> {
    let _lock =
        crate::browser::lock_home(home).map_err(|e| NotInstalled::Stopped(e.to_string()))?;
    let staging = installed::staging(home).map_err(NotInstalled::Stopped)?;
    let place = Place {
        home,
        published,
        folder: staging.path(),
        stop,
        progress,
    };
    let before = |mods: &Mods| {
        stop().map_err(NotInstalled::Stopped)?;
        before(mods)
    };
    plan(&place, registry, shown, |mods, made| {
        if !mods.same_plan(shown) {
            return Err(NotInstalled::Changed(Box::new(mods)));
        }
        let Some((l, planner)) = made.filter(|(_, planner)| !planner.steps.is_empty()) else {
            return before(&mods);
        };
        let paths = &planner.downloads.as_ref().expect("set by plan").paths;
        let steps: Vec<_> = planner
            .steps
            .iter()
            .map(|step| super::StagedStep {
                project: step.project,
                version: step.version,
                as_dependency: Some(step.dependency),
                staged: paths.get(&step.version.file.sha256).map(PathBuf::as_path),
                allow_explicit_target: false,
            })
            .collect();
        let on = |_: usize, _: &Path| Ok(Some(true));
        let stopped = std::cell::RefCell::new(None);
        let before = || {
            before(&mods).map_err(|why| {
                stopped.replace(Some(why));
                String::new()
            })
        };
        super::install_staged(&l.index, &l.files, &steps, home, on, before, progress)
            .map(|_| ())
            .map_err(|why| {
                let wanted = mods.fitting.iter().filter(|m| m.wanted);
                let all = || wanted.map(|m| (m.id.clone(), why.clone())).collect();
                (stopped.take()).unwrap_or_else(|| NotInstalled::Failed(all()))
            })
    })
}

/// Puts the native mods of `home` into the empty folder `out` as they are once `shown` is done, laid
/// out like a game folder, for a build of `tag` to be made and allowed before `home` changes.
/// Returns those turned on, as the build has to have them.
pub(crate) fn native_after(
    home: &Path,
    tag: &str,
    shown: &Mods,
    out: &Path,
) -> Result<Vec<crate::native_status::Mod>, NotInstalled> {
    let _game = crate::game_shader_api::for_build(home, tag, History::default());
    let published = crate::nightly::date_of(tag).is_some();
    native_after_from(
        home,
        published,
        shown,
        &loaded,
        out,
        &crate::native_mods::check_cancelled,
    )
}

fn native_after_from(
    home: &Path,
    published: bool,
    shown: &Mods,
    registry: &dyn Fn() -> Result<Loaded, String>,
    out: &Path,
    stop: &dyn Fn() -> Result<(), String>,
) -> Result<Vec<crate::native_status::Mod>, NotInstalled> {
    use NotInstalled::Stopped;
    let _lock = crate::browser::lock_home(home).map_err(|e| Stopped(e.to_string()))?;
    let staging = tempfile::tempdir().map_err(|e| Stopped(e.to_string()))?;
    let place = Place {
        home,
        published,
        folder: staging.path(),
        stop,
        progress: &|_, _| {},
    };
    plan(&place, registry, shown, |mods, made| {
        if !mods.same_plan(shown) {
            return Err(NotInstalled::Changed(Box::new(mods)));
        }
        let mut new = Vec::new();
        let mut others = Vec::new();
        // Native mods whose replacement isn't native: their old files stay out of the build.
        let mut gone = Vec::new();
        if let Some((_, planner)) = made {
            let paths = &planner.downloads.as_ref().expect("set by plan").paths;
            for step in &planner.steps {
                if matches!(step.project.kind, index::Kind::NativeMod | index::Kind::Mod) {
                    // One without a download is installed already, but turned off.
                    let ours = planner.installed.find(SourceId::Horizon, &step.project.id);
                    let path = (paths.get(&step.version.file.sha256).cloned())
                        .or_else(|| ours.map(|entry| home.join(&entry.file)))
                        .ok_or_else(|| Stopped(format!("{} has no file", step.project.id)))?;
                    if step.project.kind == index::Kind::Mod {
                        // Only the replacement files. The build reads unchanged dependencies
                        // from the instance and these ones from the transaction.
                        let id = Package::read(&path).map_err(Stopped)?.manifest.id;
                        if ours.is_some_and(in_native_folder) {
                            gone.push(id.clone());
                        }
                        let folder = out.join(horizon_platform::mod_package::mod_list::DIR);
                        std::fs::create_dir_all(&folder)
                            .and_then(|_| std::fs::copy(&path, folder.join(format!("{id}.hmod"))))
                            .map_err(|e| Stopped(e.to_string()))?;
                        others.push(id);
                        continue;
                    }
                    let bundle = index::native::Bundle::read(&path).map_err(Stopped)?;
                    new.push((bundle.manifest.id, path));
                }
            }
        }
        copy_native(home, &new, &gone, out).map_err(Stopped)?;
        let ids = others.iter().map(String::as_str).collect::<Vec<_>>();
        if !ids.is_empty() {
            crate::browser::java::set_all_enabled(out, &ids, true).map_err(Stopped)?;
        }
        Ok(crate::native_status::enabled_now(out))
    })
}

fn in_native_folder(entry: &installed::Entry) -> bool {
    Path::new(&entry.file).starts_with(crate::native_mods::INSTALLED)
}

/// Copies the native mods of `home` to `out`, with the files `new` (by mod id) in place of theirs
/// and without those of `gone`.
fn copy_native(
    home: &Path,
    new: &[(String, PathBuf)],
    gone: &[String],
    out: &Path,
) -> Result<(), String> {
    let folder = out.join(crate::native_mods::INSTALLED);
    let copy = |from: &Path, name: &std::ffi::OsStr| {
        std::fs::copy(from, folder.join(name))
            .map(|_| ())
            .map_err(|e| format!("{}: {e}", from.display()))
    };
    std::fs::create_dir_all(&folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    let mut paths = Vec::new();
    packages(&home.join(crate::native_mods::INSTALLED), &mut paths, false)?;
    for path in paths {
        // One that can't be read is the build's to report.
        let id = index::native::Bundle::read(&path).map(|b| b.manifest.id);
        if !id.is_ok_and(|id| gone.contains(&id) || new.iter().any(|(new, _)| *new == id)) {
            copy(&path, path.file_name().unwrap_or_default())?;
        }
    }
    for (id, path) in new {
        copy(path, format!("{id}.hmod").as_ref())?;
    }
    let list = out.join(horizon_platform::mod_package::mod_list::FILE);
    std::fs::write(&list, crate::browser::java::mods_list_checked(home)?)
        .map_err(|e| format!("{}: {e}", list.display()))?;
    let ids: Vec<&str> = new.iter().map(|(id, _)| id.as_str()).collect();
    crate::browser::java::set_all_enabled(out, &ids, true)
}

/// Plans the version of `m` an install for this operation's build picks and what it needs, with
/// their files downloaded. False, and nothing is planned, when there is no newer one.
fn add_fitting<'a>(
    planner: &mut InstallPlanner<'a>,
    index: &'a index::Index,
    list: &installed::Installed,
    m: &Found,
) -> Result<bool, String> {
    let Some(entry) = entry_of(list, &m.id) else {
        return Ok(false);
    };
    let Some(p) = index.project(&entry.project) else {
        return Ok(false);
    };
    // A file changed by hand is the player's: never replaced by another version.
    // A native mod that became WebAssembly is replaced although its old version is no longer
    // listed, unless its file was edited.
    let became_wasm = p.kind == index::Kind::Mod
        && in_native_folder(entry)
        && !super::changed_by_hand(planner.home, entry);
    if !became_wasm && planner.installed_satisfying(p, None).is_none() {
        return Ok(false);
    }
    // Planned already, as another mod needs it.
    if planner.selected.contains_key(p.id.as_str()) {
        return Ok(true);
    }
    let Some(v) = planner.choose(p, None, false)? else {
        return Ok(false);
    };
    // Going back can lose what the newer version added to worlds: the Mods page asks about that.
    if v.version == entry.version || super::older(&v.version, &entry.version) {
        return Ok(false);
    }
    let planned = planner.steps.len();
    planner.add(p, v, false, 0)?;
    for at in planned..planner.steps.len() {
        let (project, version) = (planner.steps[at].project, planner.steps[at].version);
        let old = list.find(SourceId::Horizon, &project.id);
        if let Some(old) = old.filter(|old| super::goes_back(old, &version.version)) {
            return Err(super::only_older(old, &version.version));
        }
        planner.checked_file(project, version)?;
    }
    Ok(true)
}

/// An update whose instance may be on the new build while its mod files aren't in place yet. The
/// instance changes in one step and the files in another: this is written before the first and
/// removed after the second, so a crash in between is taken back at the next start.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Started {
    /// The hold the instance had.
    pub held: crate::instances::Held,
    /// The mods that are replaced, and with which version.
    pub mods: Vec<(String, String)>,
    /// The version the instance had and the native build it moves to, when it moves to one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build: Option<(Option<String>, String)>,
    /// The hold it has once it moved, when it follows its channel.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub then: Option<crate::instances::Held>,
    /// The native build the instance leaves when no native mod remains and the version it has
    /// then (none when it follows its channel); `then` is its hold.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unpinned: Option<(String, Option<String>)>,
}

/// In the game folder, under its lock, as the files it is about.
const STARTED: &str = "mod-browser/update.json";

impl Started {
    /// Called by [`install_fitting`]'s `before`, which holds the folder's lock.
    pub(crate) fn save(&self, home: &Path) -> Result<(), String> {
        let path = home.join(STARTED);
        let dir = home.join("mod-browser");
        std::fs::create_dir_all(&dir)
            .and_then(|()| {
                let bytes = serde_json::to_vec_pretty(self)?;
                installed::write_atomic(&dir, ".update.", ".part", &path, &bytes)
            })
            .map_err(|e| format!("{}: {e}", path.display()))
    }

    /// The one left in `home`, and whether its mod files are in place. None also while another
    /// operation changes the folder: an update under way ends itself.
    pub(crate) fn left_in(home: &Path) -> Result<Option<(Self, bool)>, String> {
        let path = home.join(STARTED);
        if !path.exists() {
            return Ok(None);
        }
        let Some(_lock) = crate::browser::try_lock_home(home) else {
            return Ok(None);
        };
        let bytes = match std::fs::read(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            read => read.map_err(|e| format!("{}: {e}", path.display()))?,
        };
        let started: Self =
            serde_json::from_slice(&bytes).map_err(|e| format!("{}: {e}", path.display()))?;
        // Puts back what an interrupted install moved, so the files are all old or all new.
        let list = installed::Installed::load(home)?;
        let in_place = started.mods.iter().all(|(id, to)| {
            list.entries.iter().any(|e| {
                e.source == SourceId::Horizon
                    && super::mod_id(e) == Some(id.as_str())
                    && e.version == *to
            })
        });
        Ok(Some((started, in_place)))
    }

    /// Removes it from `home`. When the folder is busy it stays, and the next start removes it.
    pub(crate) fn forget(&self, home: &Path) -> Result<(), String> {
        let path = home.join(STARTED);
        let Some(_lock) = crate::browser::try_lock_home(home) else {
            return Ok(());
        };
        let ours = std::fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Self>(&bytes).ok())
            .is_some_and(|there| there == *self);
        match ours {
            true => std::fs::remove_file(&path).map_err(|e| format!("{}: {e}", path.display())),
            false => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests;
