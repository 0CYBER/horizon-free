//! Mods and resource packs for a Java Edition instance: the source's own files, for the
//! instance's Minecraft version and loader, put in its `mods/` and `resourcepacks/` as they are
//! (nothing is ported). The instance's `mod-browser.json` lists them, as for Horizon's folder.
use super::installed::{self, Entry, Installed, Step};
use super::{details, Kind, Project, Query, Source, Version};
use crate::i18n::trf;
use std::collections::HashMap;
use std::path::Path;

mod fabric;
pub(super) use fabric::check_dependencies;

/// How deep required dependencies are followed.
const MAX_DEPTH: usize = 4;

/// What an instance runs: its Minecraft version and its loader (`fabric`, `quilt`, `neoforge`,
/// `forge`), none for vanilla.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub minecraft: String,
    pub loader: Option<String>,
}

impl Target {
    /// Whether a file made for `loader` runs here. Quilt loads Fabric mods
    /// (<https://quiltmc.org/en/about/faq/>), so a Quilt instance takes them too.
    pub fn accepts(&self, loader: &str) -> bool {
        match self.loader.as_deref() {
            Some(l) => l == loader || (l == "quilt" && loader == "fabric"),
            None => false,
        }
    }

    /// The folder files of `kind` go in, or why they don't go in this instance.
    pub fn folder(&self, kind: Kind) -> Result<&'static str, String> {
        match kind {
            Kind::Mod if self.loader.is_none() => Err(format!(
                "This instance plays vanilla Minecraft {}: give it a loader (Fabric, Quilt...) \
                 for mods.",
                self.minecraft
            )),
            Kind::Mod => Ok("mods"),
            Kind::ResourcePack => Ok("resourcepacks"),
            Kind::Modpack => Err("A modpack is imported as its own instance.".into()),
            Kind::DataPack => Err("A data pack goes in a world.".into()),
            Kind::Shader => Err("Shader packs for Java instances aren't supported yet.".into()),
        }
    }

    /// A search of `kind` for what runs here: made for its version and, for mods, its loader.
    pub fn query(&self, text: &str, kind: Kind) -> Query {
        let mut query = Query::new(text, kind);
        // Java's resource packs can use mod features. The explicit version still applies.
        query.everything = kind == Kind::ResourcePack;
        query.filters = details::Filters {
            game_version: Some(self.minecraft.clone()),
            works_on: false,
            loader: match kind {
                Kind::Mod => self.loader.clone(),
                _ => None,
            },
            ..details::Filters::default()
        };
        query
    }

    /// The page's search: the player's categories, side and sort, for this instance's version
    /// and loader (in place of any the player picked).
    pub fn search(&self, text: &str, kind: Kind, picked: &details::Filters) -> Query {
        let mut query = self.query(text, kind);
        query.filters = details::Filters {
            categories: picked.categories.clone(),
            environment: picked.environment,
            sort: picked.sort,
            ..query.filters
        };
        query
    }

    /// Whether this instance takes files of `kind` from the browser as they are: mods and
    /// resource packs.
    pub fn takes(&self, kind: Kind) -> bool {
        matches!(kind, Kind::Mod | Kind::ResourcePack)
    }

    /// What it plays, as a search with no results names it: `Minecraft 1.21.1 with fabric`.
    pub fn describe(&self, kind: Kind) -> String {
        match (&self.loader, kind) {
            (Some(loader), Kind::Mod) => trf(
                "Minecraft {version} with {loader}",
                &[("version", &self.minecraft), ("loader", loader)],
            ),
            _ => trf("Minecraft {version}", &[("version", &self.minecraft)]),
        }
    }

    fn no_version(&self, project: &Project) -> String {
        trf(
            "{project} has no version for {game}.",
            &[
                ("project", &project.title),
                ("game", &self.describe(project.kind)),
            ],
        )
    }

    /// Says on each project a player asked for by name ([`super::SourceId::named`]) when no
    /// version of it can be installed here: unlike a search's results, nothing filtered it. The
    /// versions decide, as [`Self::pick`] does on install: a project's loaders and Minecraft
    /// versions can each fit and be of different versions. Unread, installing says it.
    pub fn mark(
        &self,
        named: &mut [Project],
        versions: impl Fn(&Project) -> Result<Vec<Version>, String>,
    ) {
        for p in named.iter_mut().filter(|p| p.blocked.is_none()) {
            if versions(p).is_ok_and(|all| self.pick(p.kind, &all).is_none()) {
                p.blocked = Some(self.no_version(p));
            }
        }
    }

    /// The newest version made for this instance, a file for its own loader before one it
    /// only accepts (a Fabric file in a Quilt instance).
    pub fn pick<'a>(&self, kind: Kind, versions: &'a [Version]) -> Option<&'a Version> {
        let mut usable = versions.iter().filter(|v| {
            v.blocked.is_none() && v.file().is_some() && v.game_versions.contains(&self.minecraft)
        });
        if kind != Kind::Mod {
            return usable.find(|v| v.loaders.iter().any(|l| l == "minecraft"));
        }
        let own = self.loader.as_deref()?;
        usable
            .clone()
            .find(|v| v.loaders.iter().any(|l| l == own))
            .or_else(|| usable.find(|v| v.loaders.iter().any(|l| self.accepts(l))))
    }
}

/// What installing `project` into the instance takes, its required dependencies first, each
/// checked against the instance before any byte is downloaded. A dependency pinned to one
/// version ([`Version::pinned`]) gets that version, which replaces another one installed. A pin
/// anywhere in the tree counts for all of it: a dependency another mod needs at any version
/// takes the pinned one.
pub fn plan(source: &dyn Source, target: &Target, project: &Project) -> Result<Vec<Step>, String> {
    plan_with(source, target, project, None)
}

/// Pins by project id: the version id, and the title of the mod that pins it.
type Pins = HashMap<String, (String, String)>;

/// [`plan`] taking an existing instance and its active pins into account.
fn plan_with(
    source: &dyn Source,
    target: &Target,
    project: &Project,
    instance: Option<(&Path, &Installed)>,
) -> Result<Vec<Step>, String> {
    let mut pins = instance
        .map(|(home, list)| held(home, list, &project.id))
        .unwrap_or_default();
    // A round that meets a pin of a project an earlier branch chose freely starts again with
    // that pin known. A project is pinned once at most, so the rounds end.
    loop {
        let mut planner = Planner {
            source,
            target,
            instance,
            pins: &pins,
            steps: Vec::new(),
            pinned: HashMap::new(),
            resolving: Vec::new(),
        };
        match planner.add(project.clone(), None, 0) {
            Ok(()) => return Ok(planner.steps),
            Err(Planning::Fail(why)) => return Err(why),
            Err(Planning::Pin(id, pin)) => {
                if pins.insert(id, pin).is_some() {
                    return Err("The installer couldn't settle the pinned versions.".into());
                }
            }
        }
    }
}

/// The pins of the mods enabled in `home`, but `except`'s (being installed again, its new
/// version brings its own).
fn held(home: &Path, installed: &Installed, except: &str) -> Pins {
    let mut pins = Pins::new();
    for e in &installed.entries {
        if e.project == except || e.pinned_deps.is_empty() || !active(home, e) {
            continue;
        }
        for (id, version) in &e.pinned_deps {
            pins.entry(id.clone())
                .or_insert_with(|| (version.clone(), e.title.clone()));
        }
    }
    pins
}

enum Planning {
    /// Project `.0` must be planned at the pinned version `.1`, which an earlier branch
    /// didn't know.
    Pin(String, (String, String)),
    Fail(String),
}

impl From<String> for Planning {
    fn from(why: String) -> Self {
        Self::Fail(why)
    }
}

struct Planner<'a> {
    source: &'a dyn Source,
    target: &'a Target,
    instance: Option<(&'a Path, &'a Installed)>,
    pins: &'a Pins,
    steps: Vec<Step>,
    /// The projects of `steps` a pin chose the version of, and who pins each.
    pinned: HashMap<String, String>,
    /// The projects whose dependencies are being planned: the version chosen for each, and who
    /// pins it, if a pin chose it.
    resolving: Vec<(String, String, Option<String>)>,
}

impl Planner<'_> {
    /// `project`, chosen already at `chosen` (pinned by `first`, or freely), is asked for again
    /// at `pin`.
    fn meet(
        project: &Project,
        chosen: &str,
        first: Option<&str>,
        pin: Option<(String, String)>,
    ) -> Result<(), Planning> {
        let Some((wanted, by)) = pin.filter(|(v, _)| v != chosen) else {
            return Ok(());
        };
        let Some(first) = first else {
            return Err(Planning::Pin(project.id.clone(), (wanted, by)));
        };
        Err(Planning::Fail(format!(
            "{} is needed at two different versions: {chosen} by {first} and {wanted} by {by}.",
            project.title
        )))
    }

    /// Adds `project`'s step and its dependencies' to `steps`. `need` is `None` for the project
    /// the player picked, else the dependency's pin (version id and who pins it), if any.
    fn add(
        &mut self,
        project: Project,
        need: Option<Option<(String, String)>>,
        depth: usize,
    ) -> Result<(), Planning> {
        let dependency = need.is_some();
        let pin = need
            .flatten()
            .or_else(|| self.pins.get(&project.id).cloned());
        if let Some(s) = self.steps.iter().find(|s| s.project.id == project.id) {
            let first = self.pinned.get(&project.id).map(String::as_str);
            return Self::meet(&project, &s.version.id, first, pin);
        }
        if let Some((_, chosen, first)) = self.resolving.iter().find(|r| r.0 == project.id) {
            // The mod the player picked isn't swapped for another version of it by what it
            // needs: that version would no longer need the dependency that pinned it.
            let root = self.resolving[0].0 == project.id;
            if let Some((wanted, by)) = pin.as_ref().filter(|(v, _)| root && v != chosen) {
                return Err(Planning::Fail(format!(
                    "{} {chosen} needs {by}, which needs version {wanted} of {} instead.",
                    project.title, project.title
                )));
            }
            return Self::meet(&project, chosen, first.as_deref(), pin);
        }
        let (source, target) = (self.source, self.target);
        if depth > MAX_DEPTH {
            return Err(format!("{}'s dependencies go too deep.", project.title).into());
        }
        target.folder(project.kind)?;
        let versions = source.versions(&project)?;
        let version = match &pin {
            Some((id, by)) => {
                let pinned = versions.iter().find(|v| &v.id == id).ok_or_else(|| {
                    format!(
                        "{by} needs version {id} of {}, which {} doesn't list.",
                        project.title,
                        source.id().label()
                    )
                })?;
                // The pinned version, if it runs here: `pick` with only it to choose from.
                target
                    .pick(project.kind, std::slice::from_ref(pinned))
                    .cloned()
            }
            None => target.pick(project.kind, &versions).cloned(),
        };
        let Some(version) = version else {
            if let Some((id, by)) = &pin {
                return Err(format!(
                    "{by} needs version {id} of {}, which doesn't run on {}.",
                    project.title,
                    target.describe(project.kind)
                )
                .into());
            }
            return Err(match versions.iter().find_map(|v| v.blocked.clone()) {
                Some(why) => format!("{} can't be installed from here: {why}", project.title),
                None => target.no_version(&project),
            }
            .into());
        };
        let by = pin.map(|(_, by)| by);
        self.resolving
            .push((project.id.clone(), version.id.clone(), by.clone()));
        // Pinned first: a dependency any version of which will do then takes the pinned one.
        let title = &project.title;
        let pinned = (version.pinned.iter()).map(|(id, v)| (id, Some((v.clone(), title.clone()))));
        let any = version.required.iter().map(|id| (id, None));
        // A disabled jar stays off. Save its requirements on the step without installing them.
        let disabled = self.instance.is_some_and(|(home, list)| {
            list.find(project.source, &project.id)
                .is_some_and(|e| !is_on(home, e))
        });
        if !disabled {
            for (id, pin) in pinned.chain(any) {
                let needed = source
                    .project(id)
                    .map_err(|e| format!("{title} needs {id}: {e}"))?;
                self.add(needed, Some(pin), depth + 1)?;
            }
        }
        self.resolving.pop();
        if let Some(by) = by {
            self.pinned.insert(project.id.clone(), by);
        }
        self.steps.push(Step {
            project,
            version,
            dependency,
        });
        Ok(())
    }
}

/// Installs `project` (and what it needs) into the instance folder `home`; one already there is
/// updated to the version chosen, except one another installed mod pins, which stays at (or goes
/// back to) its pinned version.
pub fn install(
    source: &dyn Source,
    target: &Target,
    project: &Project,
    home: &Path,
    progress: &dyn Fn(&str, f32),
) -> Result<Vec<Entry>, String> {
    let _lock = super::lock_home(home).map_err(|e| e.to_string())?;
    let installed = Installed::load(home)?;
    let steps = plan_with(source, target, project, Some((home, &installed)))?;
    let folder = |kind| target.folder(kind).expect("plan checks every kind");
    let check_fabric = target.loader.as_deref() == Some("fabric") && project.kind == Kind::Mod;
    installed::put(source, steps, home, &folder, progress, check_fabric)
}

/// Both names at once are ambiguous. Neither can safely be discarded.
pub(super) fn actual(home: &Path, entry: &Entry) -> Result<String, String> {
    if entry.kind == Kind::Mod && entry.file.starts_with("mods/") && !is_on(home, entry) {
        if home
            .join(&entry.file)
            .try_exists()
            .map_err(|e| e.to_string())?
        {
            return Err(format!(
                "{}: {}",
                entry.file,
                std::io::ErrorKind::AlreadyExists
            ));
        }
        return Ok(format!("{}{OFF}", entry.file));
    }
    Ok(entry.file.clone())
}

/// A mod turned off keeps its file under this suffix, which the loaders don't read: they load
/// the `.jar` files in `mods/`.
const OFF: &str = ".disabled";

/// `None` for an entry outside the folders the browser installs into ([`installed::in_folders`]).
fn off(home: &Path, entry: &Entry) -> Option<std::path::PathBuf> {
    entry.path(home)?;
    Some(home.join(format!("{}{OFF}", entry.file)))
}

/// Whether the game loads `entry`: everything but a mod turned off.
pub fn is_on(home: &Path, entry: &Entry) -> bool {
    entry.kind != Kind::Mod || !off(home, entry).is_some_and(|o| o.is_file())
}

/// Only mods switch off. The loader sees an active jar even if both names exist.
fn active(home: &Path, entry: &Entry) -> bool {
    entry.kind != Kind::Mod || entry.path(home).is_some_and(|path| path.is_file())
}

/// Turns the mod `entry` on or off by renaming its file; it stays installed.
/// Returns warnings for inactive or untracked requirements and mismatched pins after enabling.
pub fn set_on(home: &Path, entry: &Entry, on: bool) -> Result<Option<String>, String> {
    let _lock = super::lock_home(home).map_err(|e| e.to_string())?;
    let installed = Installed::load(home)?;
    if !installed.entries.contains(entry) {
        return Err(format!("{}: {}", entry.file, std::io::ErrorKind::NotFound));
    }
    if entry.kind != Kind::Mod {
        return Err(format!(
            "{} isn't a mod: only mods turn on and off.",
            entry.title
        ));
    }
    rename_jar(home, &entry.file, on)?;
    if !on {
        return Ok(None);
    }
    let mut warnings = Vec::new();
    let mut untracked = false;
    for id in &entry.required_deps {
        match installed.find(entry.source, id) {
            None => untracked = true,
            Some(e) if !active(home, e) => warnings.push(trf(
                "{mod} needs {dep}, which is off or missing.",
                &[("mod", &entry.title), ("dep", &e.title)],
            )),
            _ => {}
        }
    }
    if untracked {
        warnings.push(trf(
            "The launcher didn't install all the mods {mod} needs. Check your mods folder.",
            &[("mod", &entry.title)],
        ));
    }
    // Either end of the pin can be the mod just enabled. The pin stores only a
    // Modrinth version id, so show the installed version's display number.
    for other in &installed.entries {
        if other.source != entry.source || other.project == entry.project {
            continue;
        }
        for (holder, dep) in [(entry, other), (other, entry)] {
            let Some(pin) = holder.pinned_deps.get(&dep.project) else {
                continue;
            };
            if pin != &dep.version && active(home, other) {
                warnings.push(trf(
                    "{mod} needs a different version of {dep}. {version} is installed.",
                    &[
                        ("mod", &holder.title),
                        ("dep", &dep.title),
                        ("version", &dep.number),
                    ],
                ));
            }
        }
    }
    Ok((!warnings.is_empty()).then(|| warnings.join("\n")))
}

/// The instance page also switches jars the player installed by hand.
pub fn switch_jar(home: &Path, file: &str, on: bool) -> Result<(), String> {
    let _lock = super::lock_home(home).map_err(|e| e.to_string())?;
    Installed::load(home)?;
    rename_jar(home, file, on)
}

fn rename_jar(home: &Path, file: &str, on: bool) -> Result<(), String> {
    if !installed::in_folders(file)
        || !file.starts_with("mods/")
        || Path::new(file).components().count() != 2
    {
        return Err(format!("{file}: {}", std::io::ErrorKind::InvalidInput));
    }
    // Same parent check install/remove/update run: a symlinked mods/ must
    // not let a toggle rename a file outside the instance.
    installed::checked(home, file).map_err(|e| format!("{file}: {e}"))?;
    let (jar, off) = (home.join(file), home.join(format!("{file}{OFF}")));
    let (from, to) = if on { (off, jar) } else { (jar, off) };
    if !from.exists() && to.is_file() {
        return Ok(());
    }
    if to.symlink_metadata().is_ok() {
        return Err(format!(
            "{}: {}",
            to.display(),
            std::io::ErrorKind::AlreadyExists
        ));
    }
    installed::move_new(&from, &to).map_err(|e| format!("{}: {e}", from.display()))
}

/// The newer version `entry`, installed in `home`, can be updated to, if any: for a mod another
/// installed mod pins, only that pinned version.
pub fn update_for(
    source: &dyn Source,
    target: &Target,
    home: &Path,
    entry: &Entry,
) -> Result<Option<Version>, String> {
    Ok(check_update(source, target, home, entry)?.version)
}

/// What the installed row can offer, including why it cannot offer a newer release.
pub fn offer_for(
    source: &dyn Source,
    target: &Target,
    home: &Path,
    entry: &Entry,
) -> Result<Option<installed::Offer>, String> {
    let check = check_update(source, target, home, entry)?;
    Ok(match check.version {
        Some(v) => Some(installed::Offer::new(entry, &v)),
        None => check.held_by.map(|by| installed::Offer {
            number: entry.number.clone(),
            back: false,
            held_by: Some(by),
        }),
    })
}

#[derive(Default)]
struct UpdateCheck {
    version: Option<Version>,
    held_by: Option<String>,
}

fn check_update(
    source: &dyn Source,
    target: &Target,
    home: &Path,
    entry: &Entry,
) -> Result<UpdateCheck, String> {
    let project = source.project(&entry.project)?;
    let versions = source.versions(&project)?;
    let mut candidates = versions.as_slice();
    let installed = Installed::load(home)?;
    if let Some((pinned, by)) = held(home, &installed, &entry.project).remove(&entry.project) {
        let Some(index) = versions.iter().position(|v| v.id == pinned) else {
            return Ok(UpdateCheck::default());
        };
        if pinned == entry.version {
            // Pick without the pin first: Quilt prefers its own release to newer Fabric files.
            let newer = target
                .pick(project.kind, &versions)
                .is_some_and(|best| versions[..index].iter().any(|v| v.id == best.id));
            return Ok(UpdateCheck {
                version: None,
                held_by: newer.then_some(by),
            });
        }
        candidates = std::slice::from_ref(&versions[index]);
    }
    Ok(UpdateCheck {
        version: target
            .pick(project.kind, candidates)
            .filter(|v| v.id != entry.version)
            .cloned(),
        held_by: None,
    })
}

/// Removes what the browser installed in the instance for `name` (a project id or slug).
pub fn remove(home: &Path, name: &str) -> Result<Entry, String> {
    let _lock = super::lock_home(home).map_err(|e| e.to_string())?;
    let mut installed = Installed::load(home)?;
    let entry = installed
        .lookup(name)
        .cloned()
        .ok_or_else(|| format!("{name} wasn't installed by the browser."))?;
    let file = actual(home, &entry)?;
    installed
        .entries
        .retain(|e| !(e.source == entry.source && e.project == entry.project));
    installed.publish(home, Some(&file), None, None, false)?;
    Ok(entry)
}

#[cfg(test)]
mod tests;
