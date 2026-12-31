//! What the browser installed into the game folder, and installing, updating and removing it.
//!
//! `mod-browser.json` beside `options.txt` lists each file the browser put in `resourcepacks/`,
//! and each Java mod it ported into `horizon-mods/`: where it came from, its version and its
//! checksum. Files the player put there themselves are never touched: the browser only replaces
//! or removes what it lists.
use super::{pick, plain_name, Kind, Project, Source, SourceId, Support, Version};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Component, Path, PathBuf};

mod transaction;
pub(super) use transaction::{checked, move_new, staging, write_atomic, FileChange};

pub(crate) const MANIFEST: &str = "mod-browser.json";
/// The folders the browser installs into: an entry's `file` is always inside one of them.
const FOLDERS: [&str; 5] = [
    "mods",
    "resourcepacks",
    "shaderpacks",
    super::java::MODS_DIR,
    crate::native_mods::INSTALLED,
];
/// How deep required dependencies are followed.
const MAX_DEPTH: usize = 4;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub source: SourceId,
    pub project: String,
    pub slug: String,
    pub title: String,
    pub kind: Kind,
    pub version: String,
    pub number: String,
    /// Relative to the game folder: `resourcepacks/<name>`.
    pub file: String,
    /// The checksum the download was checked against: `SHA-512:<hex>`.
    pub checksum: String,
    pub page: String,
    /// Installed because another pack needs it.
    #[serde(default)]
    pub dependency: bool,
    /// A Java mod's verdict when it was installed: `Works` or `Partly`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verdict: Option<String>,
    /// What of a Java mod didn't port.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skipped: Vec<String>,
    /// A Java mod's namespaces: two installed mods never share one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub namespaces: Vec<String>,
    /// Required dependency project/mod IDs recorded at install time.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub required_deps: Vec<String>,
    /// Required dependencies pinned to one version, project id to version id, recorded at
    /// install time (a Java instance's Modrinth mods): the installer keeps them at that version.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub pinned_deps: std::collections::BTreeMap<String, String>,
}

impl Entry {
    /// Its page on its source's own site: `/mod/<slug>` on Modrinth, `/<id>` under Horizon's mods
    /// and `/minecraft/mc-mods/<slug>` on CurseForge, or another kind's folder there. None where
    /// the saved address is anything else: the system opens it, and this file can be edited.
    pub fn listing(&self) -> Option<&str> {
        let (site, folders): (_, &[&str]) = match self.source {
            SourceId::Modrinth => (
                super::modrinth::SITE,
                &["mod", "modpack", "resourcepack", "shader", "datapack"],
            ),
            SourceId::Horizon => (super::horizon::SITE, &[]),
            SourceId::CurseForge => (
                horizon_addresses::CURSEFORGE,
                &[
                    "minecraft/mc-mods",
                    "minecraft/modpacks",
                    "minecraft/texture-packs",
                    "minecraft/shaders",
                    "minecraft/data-packs",
                ],
            ),
        };
        let path = self.page.strip_prefix(site)?.strip_prefix('/')?;
        let name = if folders.is_empty() {
            path
        } else {
            let (folder, name) = path.rsplit_once('/')?;
            folders.contains(&folder).then_some(name)?
        };
        // The characters a slug can have on these sites; no `/`, `?`, `#` or `%`.
        let plain = |c: char| c.is_ascii_alphanumeric() || "-_.!@$()+,".contains(c);
        (name.contains(|c: char| c.is_ascii_alphanumeric()) && name.chars().all(plain))
            .then_some(self.page.as_str())
    }
}

/// Whether `file` names something inside one of the folders the browser installs into, made of
/// plain names only (no root, drive or `..`), so `home.join(file)` stays in the game folder. The
/// list is a file in that folder, which a modpack could have put there: an entry naming any other
/// place must never make the browser remove or rename it.
pub fn in_folders(file: &str) -> bool {
    let mut parts = Path::new(file).components();
    let top = parts.next();
    matches!(top, Some(Component::Normal(t)) if FOLDERS.iter().any(|f| t == *f))
        && parts.clone().next().is_some()
        && parts.all(|c| matches!(c, Component::Normal(_)))
}

impl Entry {
    /// Where the entry's file is in the game folder `home`, when it is inside one the browser
    /// installs into ([`in_folders`]).
    pub fn path(&self, home: &Path) -> Option<PathBuf> {
        in_folders(&self.file).then(|| home.join(&self.file))
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Installed {
    /// An entry this launcher can't read (a shader pack, which older launchers installed) is
    /// left out, and its file left where it is; so is one whose file is outside the folders the
    /// browser installs into ([`in_folders`]).
    #[serde(deserialize_with = "readable_entries")]
    pub entries: Vec<Entry>,
}

fn readable_entries<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<Entry>, D::Error> {
    let entries = Vec::<serde_json::Value>::deserialize(d)?;
    Ok(entries
        .into_iter()
        .filter(|e| e.get("kind").and_then(|k| k.as_str()) != Some("shader-pack"))
        .map(serde_json::from_value::<Entry>)
        .collect::<Result<Vec<_>, _>>()
        .map_err(serde::de::Error::custom)?
        .into_iter()
        .filter(|e| {
            let kept = in_folders(&e.file);
            if !kept {
                eprintln!(
                    "{MANIFEST}: left out {:?}, whose file {:?} isn't in a pack or mod folder",
                    e.title, e.file
                );
            }
            kept
        })
        .collect())
}

/// A private run may read the selected build but must not repair the player's install.
pub(crate) fn require_settled(home: &Path) -> Result<(), String> {
    match home.join(transaction::PENDING).symlink_metadata() {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.to_string()),
        Ok(_) => Err(serde_json::json!({"kind":"state","error":"mod_install_pending"}).to_string()),
    }
}

/// Launch and instance copy must never consume a half-published install.
pub(crate) fn recover_pending(home: &Path) -> Result<(), String> {
    if home
        .join(transaction::PENDING)
        .try_exists()
        .map_err(|e| e.to_string())?
    {
        Installed::load(home)?;
    }
    Ok(())
}

impl Installed {
    pub fn load(home: &Path) -> Result<Self, String> {
        let _lock = super::lock_home(home).map_err(|e| e.to_string())?;
        let path = home.join(MANIFEST);
        let list = match path.symlink_metadata() {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Self::default(),
            Ok(meta) if meta.is_file() => {
                let bytes = fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
                serde_json::from_slice(&bytes).map_err(|e| format!("{}: {e}", path.display()))?
            }
            Ok(_) => {
                return Err(format!(
                    "{}: {}",
                    path.display(),
                    std::io::ErrorKind::InvalidData
                ));
            }
            Err(e) => return Err(format!("{}: {e}", path.display())),
        };
        let mut files = std::collections::HashSet::new();
        let mut projects = std::collections::HashSet::new();
        for entry in &list.entries {
            if !files.insert(&entry.file) || !projects.insert((entry.source, &entry.project)) {
                return Err(crate::i18n::trf(
                    "Conflicting entries in {path} for {file}.",
                    &[("path", &path.display().to_string()), ("file", &entry.file)],
                ));
            }
        }
        transaction::finish(home)?;
        Ok(list)
    }

    /// Read-only views with no error channel. Never use this to decide ownership.
    pub fn for_display(home: &Path) -> Self {
        Self::load(home).unwrap_or_else(|e| {
            eprintln!("{e}");
            Self::default()
        })
    }

    /// Atomically publishes the list. Mutating callers must hold `lock_home`
    /// from before `load` through this save, not just while writing the file.
    pub fn save(&self, home: &Path) -> Result<(), String> {
        let _lock = super::lock_home(home).map_err(|e| e.to_string())?;
        Self::load(home)?;
        let path = home.join(MANIFEST);
        let bytes = serde_json::to_vec_pretty(self).map_err(|e| e.to_string())?;
        write_atomic(home, &format!(".{MANIFEST}."), ".part", &path, &bytes)
            .map_err(|e| format!("{}: {e}", path.display()))
    }

    pub fn find(&self, source: SourceId, project: &str) -> Option<&Entry> {
        self.entries
            .iter()
            .find(|e| e.source == source && e.project == project)
    }

    /// By project id or slug, as the CLI takes them.
    pub fn lookup(&self, name: &str) -> Option<&Entry> {
        self.entries
            .iter()
            .find(|e| e.project == name || e.slug == name)
    }
}

/// One file to install: the project, the version chosen and why it was pulled in.
#[derive(Clone, Debug)]
pub struct Step {
    pub project: Project,
    pub version: Version,
    pub dependency: bool,
}

/// What installing `project` takes, dependencies first, checked before any byte is downloaded:
/// every file runs in Horizon and has a version to install.
pub fn plan(source: &dyn Source, project: &Project, everything: bool) -> Result<Vec<Step>, String> {
    if project.kind == Kind::Modpack {
        return Err(format!(
            "{} is a modpack: it is imported, not installed.",
            project.title
        ));
    }
    if project.kind.folder().is_none() {
        return Err(format!(
            "{} is ported, not installed as a file.",
            project.title
        ));
    }
    let mut steps = Vec::new();
    add(
        source,
        project.clone(),
        None,
        everything,
        false,
        0,
        &mut steps,
    )?;
    Ok(steps)
}

fn add(
    source: &dyn Source,
    project: Project,
    reviewed: Option<&Version>,
    everything: bool,
    dependency: bool,
    depth: usize,
    steps: &mut Vec<Step>,
) -> Result<(), String> {
    if steps.iter().any(|s| s.project.id == project.id) {
        return Ok(());
    }
    if depth > MAX_DEPTH {
        return Err(crate::i18n::trf(
            "{pack}'s dependencies go too deep.",
            &[("pack", &project.title)],
        ));
    }
    if let Support::No(why) = project.support() {
        return Err(format!("{} doesn't run in Horizon: {why}", project.title));
    }
    let version = match reviewed {
        Some(version) => version.clone(),
        None => {
            let versions = source.versions(&project)?;
            select_version(&project, &versions, everything)?.clone()
        }
    };
    for id in &version.required {
        let needed = source.project(id).map_err(|_| {
            format!(
                "{} needs {id} on {}, which isn't a pack Horizon loads (a Java mod?).",
                project.title,
                source.id().label()
            )
        })?;
        if project.source == SourceId::Modrinth
            && project.kind == Kind::ResourcePack
            && needed.kind == Kind::Mod
        {
            return Err(crate::i18n::tr(
                "This version requires Java mods that the resource-pack installer cannot install.",
            )
            .into());
        }
        if needed.kind.folder().is_none() {
            return Err(format!("{} needs {}.", project.title, needed.title));
        }
        add(source, needed, None, everything, true, depth + 1, steps)?;
    }
    steps.push(Step {
        project,
        version,
        dependency,
    });
    Ok(())
}

fn select_version<'a>(
    project: &Project,
    versions: &'a [Version],
    everything: bool,
) -> Result<&'a Version, String> {
    use crate::i18n::trf;
    pick(project.kind, versions, everything).ok_or_else(|| {
        match versions.iter().find_map(Version::why_blocked).as_deref() {
            Some(why) => trf(
                "{pack} can't be installed from here: {why}",
                &[("pack", &project.title), ("why", why)],
            ),
            None => trf(
                "{pack} has no version Horizon runs.",
                &[("pack", &project.title)],
            ),
        }
    })
}

/// The dependency files selected and checked together before any download.
#[derive(Clone)]
pub struct PackReview {
    pub support: Support,
    optional_java_mods: bool,
    steps: Vec<Step>,
}

impl PackReview {
    pub fn confirm_optional_mods(&self, confirm: impl FnOnce(&Version, &str) -> bool) -> bool {
        !self.optional_java_mods
            || confirm(
                &self
                    .steps
                    .last()
                    .expect("review includes the requested pack")
                    .version,
                optional_mod_warning(),
            )
    }
}

pub fn review_resource_pack(
    source: &dyn Source,
    project: &Project,
    versions: &[Version],
    everything: bool,
) -> Result<PackReview, String> {
    debug_assert_eq!(
        (project.source, project.kind),
        (SourceId::Modrinth, Kind::ResourcePack)
    );
    let version = select_version(project, versions, everything)?;
    let mut support = project.support_for(&version.game_versions);
    let mut steps = Vec::new();
    add(
        source,
        project.clone(),
        Some(version),
        everything,
        false,
        0,
        &mut steps,
    )?;
    let mut optional_java_mods = false;
    'scan: for step in steps
        .iter()
        .filter(|step| step.project.kind == Kind::ResourcePack)
    {
        for dependency in &step.version.optional {
            if dependency.is_java_mod(source)? {
                optional_java_mods = true;
                break 'scan;
            }
        }
    }
    if optional_java_mods {
        let why = optional_mod_warning();
        support = Support::Partial(match support.reason() {
            Some(other) => [other, why].join(" "),
            None => why.into(),
        });
    }
    Ok(PackReview {
        support,
        optional_java_mods,
        steps,
    })
}

fn optional_mod_warning() -> &'static str {
    crate::i18n::tr("Features that use optional Java mods may be missing in Horizon.")
}

/// Installs the same files presented by the review, including its dependencies.
pub fn install_reviewed_resource_pack(
    source: &dyn Source,
    review: PackReview,
    home: &Path,
    progress: &dyn Fn(&str, f32),
) -> Result<Vec<Entry>, String> {
    put(
        source,
        review.steps,
        home,
        &|kind| kind.folder().expect("plan keeps folder kinds"),
        progress,
        false,
    )
}

/// Check the exact update before replacing the installed file. Partly compatible
/// updates need the player's confirmation; ordinary updates go straight through.
pub fn update_modrinth_resource_pack(
    source: &dyn Source,
    entry: &Entry,
    home: &Path,
    confirm: &dyn Fn(&Version, &str) -> bool,
    progress: &dyn Fn(&str, f32),
) -> Result<Vec<Entry>, String> {
    use crate::i18n::tr;

    let project = source.project(&entry.project)?;
    if project.kind != Kind::ResourcePack || project.source != SourceId::Modrinth {
        return Err(tr("This project is no longer a Modrinth resource pack.").into());
    }
    let versions = source.versions(&project)?;
    let version = select_version(&project, &versions, true)?;
    if Installed::load(home)?
        .find(entry.source, &entry.project)
        .is_some_and(|current| current.version == version.id && !file_missing(home, current))
    {
        return Ok(Vec::new());
    }
    let review = review_resource_pack(source, &project, &versions, true)?;
    if !review.confirm_optional_mods(confirm) {
        return Err(tr("Update canceled.").into());
    }

    // The UI can wait for an answer while another launcher changes the pack.
    let _lock = super::lock_home(home).map_err(|e| e.to_string())?;
    let installed = Installed::load(home)?;
    let still_installed = installed
        .find(entry.source, &entry.project)
        .is_some_and(|current| current.version == entry.version && !file_missing(home, current));
    if !still_installed {
        return Err(tr("The installed pack changed while this update was being checked.").into());
    }
    install_reviewed_resource_pack(source, review, home, progress)
}

/// Installs `project` (and what it needs) into the game folder `home`. A project already
/// installed is updated to the version chosen. `progress` gets a line per file and the fraction.
pub fn install(
    source: &dyn Source,
    project: &Project,
    everything: bool,
    home: &Path,
    progress: &dyn Fn(&str, f32),
) -> Result<Vec<Entry>, String> {
    let _game = crate::game_shader_api::for_home(home);
    let _lock = super::lock_home(home).map_err(|e| e.to_string())?;
    if project.source == SourceId::Horizon {
        return super::horizon::install(project, home, progress);
    }
    if project.kind == Kind::Mod {
        return super::java::install(source, project, everything, home, progress);
    }
    let steps = plan(source, project, everything)?;
    put(
        source,
        steps,
        home,
        &|kind| kind.folder().expect("plan keeps folder kinds"),
        progress,
        false,
    )
}

/// [`install`] for an update: a registry mod is never replaced by an older version of it.
pub fn update(
    source: &dyn Source,
    project: &Project,
    home: &Path,
    progress: &dyn Fn(&str, f32),
) -> Result<Vec<Entry>, String> {
    let refusal = &|old: &Entry, number: &str| Some(super::horizon::only_older(old, number));
    install_forward(source, project, true, home, refusal, progress)
}

/// [`install`], but where it would put an older version of a registry mod in place of the
/// installed one, it stops with what `refusal` says.
pub fn install_forward(
    source: &dyn Source,
    project: &Project,
    everything: bool,
    home: &Path,
    refusal: super::horizon::Refusal<'_>,
    progress: &dyn Fn(&str, f32),
) -> Result<Vec<Entry>, String> {
    if project.source == SourceId::Horizon && project.kind == Kind::Mod {
        let _game = crate::game_shader_api::for_home(home);
        let _lock = super::lock_home(home).map_err(|e| e.to_string())?;
        return super::horizon::install_forward(project, home, refusal, progress);
    }
    install(source, project, everything, home, progress)
}

/// Downloads each step's file into `home`, in the folder `folder` names for its kind, and lists
/// it: what was already there at that version is kept, an older version replaced.
pub(super) fn put(
    source: &dyn Source,
    steps: Vec<Step>,
    home: &Path,
    folder: &dyn Fn(Kind) -> &'static str,
    progress: &dyn Fn(&str, f32),
    check_fabric: bool,
) -> Result<Vec<Entry>, String> {
    let _lock = super::lock_home(home).map_err(|e| e.to_string())?;
    let mut installed = Installed::load(home)?;
    let mut done = Vec::new();
    let mut staged = Vec::new();
    let mut released = std::collections::HashSet::new();
    for step in steps {
        let p = &step.project;
        let old = installed.find(p.source, &p.id).cloned();
        if old
            .as_ref()
            .is_some_and(|o| o.version == step.version.id && still_there(home, o))
        {
            done.push(old.expect("checked"));
            continue;
        }
        let file = step
            .version
            .file()
            .expect("pick keeps versions with a file");
        let folder_name = folder(p.kind);
        // The name the download is saved under (`download::save`).
        let name = plain_name(&file.name)
            .ok_or_else(|| format!("{:?} isn't a plain file name.", file.name))?;
        let relative = format!("{folder_name}/{name}");
        let owner = installed.entries.iter().find(|e| e.file == relative);
        let ours = owner.is_some_and(|e| e.source == p.source && e.project == p.id);
        if !ours
            && (owner.is_some() || (!released.contains(&relative) && home.join(&relative).exists()))
        {
            return Err(match owner {
                Some(e) => format!(
                    "{relative} belongs to {}, installed from the browser.",
                    e.title
                ),
                None => format!(
                    "{relative} is already there and wasn't installed by the browser: move it \
                     away first, or keep it."
                ),
            });
        }
        let line = format!("{} {}", p.title, step.version.number);
        let stage = staging(home)?;
        let path = source.fetch(file, stage.path(), &|f| progress(&line, f))?;
        let (algo, hash) = file.checksum().expect("fetch checks for one");
        let previous = old
            .as_ref()
            .map(|o| super::java_instance::actual(home, o))
            .transpose()?;
        let mut target = relative.clone();
        if p.kind == Kind::Mod {
            let disabled = format!("{relative}.disabled");
            if home
                .join(&disabled)
                .try_exists()
                .map_err(|e| e.to_string())?
                && previous.as_ref() != Some(&disabled)
                && !released.contains(&disabled)
            {
                return Err(format!("{disabled}: {}", std::io::ErrorKind::AlreadyExists));
            }
            if previous.as_ref().is_some_and(|f| f.ends_with(".disabled")) {
                target = disabled;
            }
        }
        let entry = Entry {
            source: p.source,
            project: p.id.clone(),
            slug: p.slug.clone(),
            title: p.title.clone(),
            kind: p.kind,
            version: step.version.id.clone(),
            number: step.version.number.clone(),
            file: relative,
            checksum: format!("{algo}:{hash}"),
            page: p.page.clone(),
            // Asked for by the player once: it stays theirs.
            dependency: step.dependency && old.as_ref().is_none_or(|o| o.dependency),
            verdict: None,
            skipped: Vec::new(),
            namespaces: Vec::new(),
            required_deps: (step.version.required.iter())
                .chain(step.version.pinned.iter().map(|(id, _)| id))
                .cloned()
                .collect(),
            pinned_deps: step.version.pinned.iter().cloned().collect(),
        };
        debug_assert!(path.ends_with(name));
        installed
            .entries
            .retain(|e| !(e.source == p.source && e.project == p.id));
        installed.entries.push(entry.clone());
        if check_fabric {
            // Keep every download alive until we can check the final set of
            // jars. A rejected add-on must not leave a dependency downgraded.
            released.extend(previous.clone());
            staged.push((stage, previous, target, path));
        } else {
            installed.publish(
                home,
                previous.as_deref(),
                Some((&target, &path)),
                None,
                false,
            )?;
        }
        done.push(entry);
    }
    if !staged.is_empty() {
        let changes: Vec<_> = staged
            .iter()
            .map(|(_, old, target, path)| FileChange {
                old: old.as_deref(),
                new: Some((target.as_str(), path.as_path())),
                directory: false,
            })
            .collect();
        super::java_instance::check_dependencies(home, &changes)?;
        installed.publish_batch(home, &changes, None)?;
    }
    Ok(done)
}

/// Removes what the browser installed for `name` (a project id or slug): its file and its entry.
pub fn remove(home: &Path, name: &str) -> Result<Entry, String> {
    remove_matching(home, |e| e.project == name || e.slug == name, name)
}

/// [`remove`] for the entry whose file is exactly `file`, never another that shares a name.
pub fn remove_file(home: &Path, file: &str) -> Result<Entry, String> {
    remove_matching(home, |e| e.file == file, file)
}

/// Removes the entry `source` owns for `project`: never another source's entry that happens
/// to share its name or slug (a browser resource pack and a Horizon dependency called `lib`).
pub fn remove_owned(home: &Path, source: SourceId, project: &str) -> Result<Entry, String> {
    remove_matching(
        home,
        move |e| e.source == source && e.project == project,
        project,
    )
}

fn remove_matching(
    home: &Path,
    want: impl Fn(&Entry) -> bool,
    name: &str,
) -> Result<Entry, String> {
    let _lock = super::lock_home(home).map_err(|e| e.to_string())?;
    let mut installed = Installed::load(home)?;
    let entry = installed
        .entries
        .iter()
        .find(|e| want(e))
        .cloned()
        .ok_or_else(|| format!("{name} wasn't installed by the browser."))?;
    // A ported mod is a folder in horizon-mods/; everything else listed is a
    // file. Deriving this from the entry's location, not its source, keeps a
    // jar-file entry removable, and the type check keeps a folder swapped in
    // for a file refused by publish's prepare.
    let directory = entry.file.split('/').next() == Some(super::java::MODS_DIR)
        && fs::symlink_metadata(home.join(&entry.file)).is_ok_and(|m| m.is_dir());
    let removed_jars = if entry.kind == Kind::Mod {
        crate::jars::listed_in_package(&home.join(&entry.file))
    } else {
        Vec::new()
    };
    let settings = super::horizon::mod_id(&entry)
        .map(|id| super::java::settings(home, &[id], None))
        .transpose()?;
    installed
        .entries
        .retain(|e| !(e.source == entry.source && e.project == entry.project));
    installed.publish(home, Some(&entry.file), None, settings, directory)?;
    crate::jars::prune_unused(home, &removed_jars);
    Ok(entry)
}

/// Whether `entry`'s file is still where the list says: an entry whose file
/// was deleted (or trashed) must be installed again, not reported as done. A
/// turned-off Java mod keeps its file under `.disabled`.
fn still_there(home: &Path, entry: &Entry) -> bool {
    !super::java_instance::is_on(home, entry) || !file_missing(home, entry)
}

/// Whether `entry`'s file is not found. Any other error reading it is not this.
pub fn file_missing(home: &Path, entry: &Entry) -> bool {
    entry.path(home).is_some_and(|path| {
        matches!(fs::symlink_metadata(path), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
    })
}

/// Drops `entry` from the list only while it is listed exactly so and its file is still not
/// found, both checked under the lock. It never touches a file. False, with nothing changed,
/// when the row no longer says what it said (the file is back, or can't be read for another
/// reason).
pub fn forget_missing(home: &Path, entry: &Entry) -> Result<bool, String> {
    // The lock would create the folder: a game folder that is gone has nothing to forget.
    if !home.is_dir() {
        return Ok(false);
    }
    let _lock = super::lock_home(home).map_err(|e| e.to_string())?;
    let mut installed = Installed::load(home)?;
    if !installed.entries.contains(entry) || !file_missing(home, entry) {
        return Ok(false);
    }
    installed.entries.retain(|e| e != entry);
    installed.save(home)?;
    Ok(true)
}

/// The version `entry` of game folder `home` can be updated to, if any: a newer one, or an older
/// one in place of a registry mod the game refuses ([`super::horizon::update_for`]).
pub fn update_for(
    source: &dyn Source,
    home: &Path,
    entry: &Entry,
) -> Result<Option<Version>, String> {
    if entry.source == SourceId::Horizon && entry.kind == Kind::Mod {
        return super::horizon::update_for(home, entry);
    }
    let project = source.project(&entry.project)?;
    let versions = source.versions(&project)?;
    Ok(pick(project.kind, &versions, true)
        .filter(|v| v.id != entry.version)
        .cloned())
}

/// What [`update_for`] found for an installed mod or pack, as its row shows it.
#[derive(Clone, Debug, PartialEq)]
pub struct Offer {
    pub number: String,
    /// An older version, for a build the game refuses: the player goes back to it by that name.
    /// Update all and `mods update` leave it alone.
    pub back: bool,
    /// An installed pin blocks the update. Show a note instead of an action.
    pub held_by: Option<String>,
}

impl Offer {
    pub fn new(entry: &Entry, version: &Version) -> Self {
        // Only the registry's versions have an order: elsewhere the source says what is newer.
        let back = super::horizon::goes_back(entry, &version.id);
        Offer {
            number: version.number.clone(),
            back,
            held_by: None,
        }
    }

    pub fn held_label(&self) -> Option<String> {
        self.held_by.as_ref().map(|by| {
            crate::i18n::trf(
                "Held at {version} by {mod}",
                &[("version", &self.number), ("mod", by)],
            )
        })
    }

    /// Its button.
    pub fn label(&self) -> String {
        let version = [("version", self.number.as_str())];
        match self.back {
            true => crate::i18n::trf("Install {version} for this Horizon version", &version),
            false => crate::i18n::trf("Update to {version}", &version),
        }
    }
}

/// Downloads a modpack's file, checked, into `folder` (kept there: the import reads it).
pub fn fetch_modpack(
    source: &dyn Source,
    project: &Project,
    folder: &Path,
    progress: &dyn Fn(f32),
) -> Result<PathBuf, String> {
    if project.kind != Kind::Modpack {
        return Err(format!("{} isn't a modpack.", project.title));
    }
    let versions = source.versions(project)?;
    let version = pick(Kind::Modpack, &versions, true)
        .ok_or_else(|| format!("{} has no file to download.", project.title))?;
    let file = version.file().expect("pick keeps versions with a file");
    source.fetch(file, folder, progress)
}

/// A data pack installed into a world.
pub struct DataPackInstall {
    pub pack: crate::datapacks::DataPack,
    /// Its version's number.
    pub number: String,
    /// What of it runs in Horizon.
    pub coverage: crate::datapacks::Coverage,
}

/// Downloads a project's data pack (checksum checked) into the world folder `world`, under a
/// free name. Refused when nothing in it runs in Horizon yet. It isn't recorded with the
/// browser's installs: the world's data pack list (Home, `worlds datapack-list`) has it.
pub fn install_datapack(
    source: &dyn Source,
    project: &Project,
    everything: bool,
    world: &Path,
    progress: &dyn Fn(f32),
) -> Result<DataPackInstall, String> {
    if project.kind != Kind::DataPack && !project.loaders.iter().any(|l| l == "datapack") {
        return Err(format!("{} isn't a data pack.", project.title));
    }
    // A new private folder of its own, removed when dropped: a fixed name in the shared temp
    // folder could be made beforehand by another user of the computer, who could then swap the
    // checked file before it is copied into the world.
    let mut staging = tempfile::Builder::new();
    staging.prefix("horizon-launcher-datapack-");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        staging.permissions(std::fs::Permissions::from_mode(0o700));
    }
    let staged = staging.tempdir().map_err(|e| e.to_string())?;
    let folder = staged.path();
    // The registry's are checked against its index (signature, `pack.mcmeta` and `data/`).
    let fetched = match project.source {
        SourceId::Horizon => super::horizon::fetch_datapack(project, folder, progress),
        _ => {
            let versions = source.versions(project)?;
            let version = pick(Kind::DataPack, &versions, everything).ok_or_else(|| {
                format!(
                    "{} has no data pack for {}{}.",
                    project.title,
                    super::GAME,
                    if everything {
                        " or any other version"
                    } else {
                        ""
                    }
                )
            })?;
            // A combined version may list the mod jar first (primary) with
            // the data-pack zip beside it: only the zip installs as a data
            // pack. A version with no zip keeps the old pick (and its error).
            let file = version
                .files
                .iter()
                .find(|f| f.primary && f.name.ends_with(".zip"))
                .or_else(|| version.files.iter().find(|f| f.name.ends_with(".zip")))
                .or_else(|| version.file())
                .expect("pick keeps versions with a file");
            source
                .fetch(file, folder, progress)
                .map(|zip| (zip, version.number.clone()))
        }
    };
    fetched.and_then(|(zip, number)| {
        let coverage = crate::datapacks::coverage(&zip)?;
        if coverage.read.is_empty() {
            return Err(crate::i18n::trf(
                "{title} would change nothing in Horizon yet: Horizon doesn't read its {files}.",
                &[("title", &project.title), ("files", &coverage.not_read())],
            ));
        }
        let pack = crate::datapacks::add(world, &zip)?;
        Ok(DataPackInstall {
            pack,
            number,
            coverage,
        })
    })
}

/// Dependency relationships computed for one installed mod in an instance.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DependencyStatus {
    /// Titles of other installed mods that require this mod.
    pub required_by: Vec<String>,
    /// Required dependencies that are missing or disabled in this instance.
    pub missing_deps: Vec<String>,
}

/// Summary of one installed mod used to compute reverse and missing dependencies.
#[derive(Clone, Debug)]
pub struct InstalledModDeps {
    /// Mod source namespace so identical slugs/IDs from different sources do not collide.
    pub source: SourceId,
    /// Identifiers other mods may reference (project id, slug, manifest mod id).
    pub ids: Vec<String>,
    /// Display name shown in "Needed by {mods}" and removal warnings.
    pub title: String,
    /// Whether this mod is enabled and its file is present.
    pub active: bool,
    /// Required dependency identifiers declared by this mod.
    pub requires: Vec<String>,
}

/// Computes `required_by` and `missing_deps` for each mod in `mods`.
/// `resolve_name` optionally turns an unknown dependency `(source, id)` into a display title.
pub fn compute_dependency_status(
    mods: &[InstalledModDeps],
    resolve_name: &dyn Fn(SourceId, &str) -> Option<String>,
) -> Vec<DependencyStatus> {
    let mut by_id: std::collections::HashMap<(SourceId, &str), usize> =
        std::collections::HashMap::new();
    for (idx, m) in mods.iter().enumerate() {
        for id in &m.ids {
            if !id.is_empty() {
                by_id.entry((m.source, id.as_str())).or_insert(idx);
            }
        }
    }
    let mut out = vec![DependencyStatus::default(); mods.len()];
    for (i, m) in mods.iter().enumerate() {
        for req in &m.requires {
            if req.is_empty() || m.ids.iter().any(|id| id == req) {
                continue;
            }
            if let Some(&target_idx) = by_id.get(&(m.source, req.as_str())) {
                if target_idx == i {
                    continue;
                }
                if !out[target_idx].required_by.contains(&m.title) {
                    out[target_idx].required_by.push(m.title.clone());
                }
                if !mods[target_idx].active {
                    let dep_name = if mods[target_idx].title.is_empty() {
                        req.clone()
                    } else {
                        mods[target_idx].title.clone()
                    };
                    if !out[i].missing_deps.contains(&dep_name) {
                        out[i].missing_deps.push(dep_name);
                    }
                }
            } else {
                let dep_name = resolve_name(m.source, req).unwrap_or_else(|| req.clone());
                if !out[i].missing_deps.contains(&dep_name) {
                    out[i].missing_deps.push(dep_name);
                }
            }
        }
    }
    for status in &mut out {
        status.required_by.sort();
        status.missing_deps.sort();
    }
    out
}

/// Collects required dependency IDs for a tracked `entry` in `home` from:
/// 1. `entry.required_deps` (recorded at install time),
/// 2. local `.hmod` `horizon-mod.toml` `[dependencies]` (non-optional),
/// 3. Horizon's in-memory registry index `v.requires`.
pub fn entry_required_deps(home: &Path, entry: &Entry) -> Vec<String> {
    let mut deps = entry.required_deps.clone();
    if let Some(path) = entry.path(home) {
        if let Ok(pkg) = horizon_platform::mod_package::manifest::Package::read(&path) {
            for (id, dep) in &pkg.manifest.dependencies {
                if !dep.details().optional && !deps.contains(id) {
                    deps.push(id.clone());
                }
            }
        }
    }
    if entry.source == SourceId::Horizon {
        if let Some(index) = super::horizon::known_index() {
            if let Some(proj) = index.project(&entry.project) {
                let ver = proj.versions.iter().find(|v| v.version == entry.version);
                if let Some(v) = ver {
                    for req in v.requirements() {
                        if !deps.contains(&req.id) {
                            deps.push(req.id.clone());
                        }
                    }
                }
            }
        }
    }
    deps
}

/// Computes dependency statuses for all tracked `entries` in `home` (for `mods_page` and
/// removal confirmation).
pub fn entries_dependency_status(
    home: &Path,
    entries: &[Entry],
    java_instance: bool,
) -> Vec<DependencyStatus> {
    let index = super::horizon::known_index();
    let mods: Vec<InstalledModDeps> = entries
        .iter()
        .map(|e| {
            let mut ids = vec![e.project.clone()];
            if !e.slug.is_empty() && e.slug != e.project {
                ids.push(e.slug.clone());
            }
            if let Some(mid) = super::horizon::mod_id(e) {
                if !ids.iter().any(|id| id == mid) {
                    ids.push(mid.to_owned());
                }
            }
            let missing = file_missing(home, e);
            let on = if e.kind != Kind::Mod {
                true
            } else if java_instance {
                super::java_instance::is_on(home, e)
            } else {
                super::horizon::mod_id(e).is_some_and(|id| super::java::is_enabled(home, id))
            };
            InstalledModDeps {
                source: e.source,
                ids,
                title: e.title.clone(),
                active: on && !missing,
                requires: entry_required_deps(home, e),
            }
        })
        .collect();
    compute_dependency_status(&mods, &|source, id| {
        (source == SourceId::Horizon).then(|| {
            index
                .as_ref()
                .and_then(|idx| idx.project(id).map(|p| p.name.clone()))
        })?
    })
}

#[cfg(test)]
mod tests;
