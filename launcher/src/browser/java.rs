//! Java mods (Fabric, NeoForge, Forge) from the browser (docs/mod-browser.md). Horizon doesn't
//! run their code; it ports what they carry (blocks, items, recipes, loot, tags, worldgen) with
//! `horizon-port-pack`. Before a mod is offered for install its jar is downloaded (checked as
//! every download is), carried over and its classes read (`horizon_port_pack::check`): the
//! verdict (Works, Partly, Doesn't run) and the lists of what ports and what doesn't come from
//! that, and are kept per file so a jar is checked once.
//!
//! Installing copies the carried-over folder mod into `horizon-mods/<mod id>/` beside
//! `options.txt` and turns it on in `horizon-mods.txt`, where the game's Options > Mods reads it.
use super::{installed::Entry, pick, FileRef, Kind, Project, Source, Support, Version};
use horizon_port_pack::check::{self, Check, Verdict};
use std::fs;
use std::path::{Path, PathBuf};

/// Where the checks are kept, under the game folder. Its name changes when the check finds
/// more, so older answers are checked again.
const CHECKS: &str = "mod-browser/checks-1";
/// The game's mod folder and on-list, beside `options.txt` (`horizon_client::mod_list`).
pub const MODS_DIR: &str = "horizon-mods";
const MODS_LIST: &str = "horizon-mods.txt";
/// How deep required mods are followed.
const MAX_DEPTH: usize = 3;

/// The loaders whose jars port-pack reads.
pub const LOADERS: [&str; 4] = ["neoforge", "fabric", "forge", "quilt"];

/// How well a checked mod runs.
pub fn support_of(check: &Check) -> Support {
    match check.verdict {
        Verdict::Works => Support::Works,
        Verdict::Partly => Support::Partial(check.summary.clone()),
        Verdict::No => Support::No(check.summary.clone()),
    }
}

fn checks(home: &Path) -> PathBuf {
    home.join(CHECKS)
}

/// The folder a file's check is kept in, by its checksum.
fn checked_dir(home: &Path, file: &FileRef) -> Option<PathBuf> {
    let (_, hash) = file.checksum()?;
    let hash: String = hash
        .chars()
        .filter(char::is_ascii_hexdigit)
        .take(40)
        .collect();
    (hash.len() >= 32).then(|| checks(home).join(hash))
}

fn read_check(dir: &Path) -> Option<Check> {
    let check: Check =
        serde_json::from_str(&fs::read_to_string(dir.join("check.json")).ok()?).ok()?;
    (!refused_id(&check)).then_some(check)
}

/// A `No` from before ids with `-` (Fabric's) carried over (#18616): checked again.
fn refused_id(check: &Check) -> bool {
    check.verdict == Verdict::No
        && check.summary.starts_with("Can't be carried over: mod id ")
        && check
            .summary
            .ends_with(" is not [a-z0-9_]{1,64}: rename it before carrying over")
}

/// Where an install of mod `id` is copied before it is moved into place.
fn staging(home: &Path, id: &str) -> PathBuf {
    home.join(MODS_DIR).join(format!(".{id}.part"))
}

/// A package the game finds (`mod_package::find`, in both mod folders: they share
/// `horizon-mods.txt`) whose manifest has mod id `id`, other than the install's own `target`
/// and its staging folder (an interrupted install leaves one, which the retry replaces).
fn id_in_use(home: &Path, id: &str, target: &Path) -> Option<PathBuf> {
    use horizon_platform::mod_package::{find, mod_list, Package};
    let part = staging(home, id);
    [mod_list::DIR, mod_list::NATIVE_DIR]
        .iter()
        .flat_map(|dir| find(&home.join(dir)))
        .filter(|path| path != target && *path != part)
        .find(|path| Package::read(path).is_ok_and(|package| package.manifest.id == id))
}

/// The check of `file` if it was made before.
pub fn cached(home: &Path, file: &FileRef) -> Option<Check> {
    read_check(&checked_dir(home, file)?)
}

/// Checks `file`: the cached answer, else its jar downloaded, carried over and read. The jar
/// itself isn't kept; the carry is, when something of it ports, for the install to copy.
pub fn check_file(
    home: &Path,
    source: &dyn Source,
    file: &FileRef,
    progress: &dyn Fn(f32),
) -> Result<Check, String> {
    let _lock = super::lock_home(home).map_err(|e| e.to_string())?;
    let dir = checked_dir(home, file).ok_or("Its source gives no checksum.")?;
    if let Some(c) = read_check(&dir) {
        return Ok(c);
    }
    let jar = source.fetch(file, &checks(home).join(".downloads"), progress)?;
    let part = dir.with_extension("part");
    let _ = fs::remove_dir_all(&part);
    let result = check::check(&jar, &part);
    let _ = fs::remove_file(&jar);
    let c = result.inspect_err(|_| {
        let _ = fs::remove_dir_all(&part);
    })?;
    if c.verdict == Verdict::No {
        for d in ["carry", "outside"] {
            let _ = fs::remove_dir_all(part.join(d));
        }
    }
    let _ = fs::remove_dir_all(&dir);
    fs::rename(&part, &dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    Ok(c)
}

/// The version of `project` to install and its check.
pub fn check_project(
    home: &Path,
    source: &dyn Source,
    project: &Project,
    everything: bool,
    progress: &dyn Fn(f32),
) -> Result<(Version, Check), String> {
    let versions = source.versions(project)?;
    let version = pick(Kind::Mod, &versions, everything)
        .cloned()
        .ok_or_else(|| match versions.iter().find_map(Version::why_blocked) {
            Some(why) => format!("{} can't be downloaded from here: {why}", project.title),
            None => format!(
                "{} has no Fabric, NeoForge or Forge version Horizon can port.",
                project.title
            ),
        })?;
    let file = version.file().expect("pick keeps versions with a file");
    let check = check_file(home, source, file, progress)?;
    Ok((version, check))
}

/// Whether mod `id` is on in `horizon-mods.txt`.
pub fn is_enabled(home: &Path, id: &str) -> bool {
    is_enabled_in(&mods_list(home), id)
}

/// The text of `home`'s `horizon-mods.txt`, empty when there is none.
pub fn mods_list(home: &Path) -> String {
    mods_list_checked(home).unwrap_or_default()
}

/// Only a missing list means all switches are off. Decisions about updates must not
/// treat a failed read (including a dangling link) as an empty list.
pub(crate) fn mods_list_checked(home: &Path) -> Result<String, String> {
    let path = home.join(MODS_LIST);
    match fs::read_to_string(&path) {
        Ok(text) => Ok(text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && !path.is_symlink() => {
            Ok(String::new())
        }
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// Whether mod `id` is on in `list`, the text of a `horizon-mods.txt` ([`mods_list`]).
pub fn is_enabled_in(list: &str, id: &str) -> bool {
    let key = format!("mod.{id}");
    list.lines()
        .filter_map(|l| l.split_once(':'))
        .any(|(k, v)| k.trim() == key && v.trim() == "true")
}

/// Turns mod `id` on (or off) in `horizon-mods.txt`, keeping the other lines.
pub fn set_enabled(home: &Path, id: &str, on: bool) -> Result<(), String> {
    set_all_enabled(home, &[id], on)
}

/// Turns every mod in `ids` on (or off) in one locked rewrite of `horizon-mods.txt`: either all
/// of them change or, when the write fails, none do.
pub fn set_all_enabled(home: &Path, ids: &[&str], on: bool) -> Result<(), String> {
    let _lock = super::lock_home(home).map_err(|e| e.to_string())?;
    let path = home.join(MODS_LIST);
    // Rewriting through a rename would replace a linked list with a plain
    // file and strand the linked one, as the transaction path refuses to
    // move a linked list either. Refuse here too, before writing.
    if path
        .symlink_metadata()
        .is_ok_and(|meta| meta.file_type().is_symlink())
    {
        return Err(crate::i18n::trf(
            "{path} is a link to another file: replace it with a regular file to change mod switches here.",
            &[("path", &path.display().to_string())],
        ));
    }
    super::installed::Installed::load(home)?;
    let mut out = settings(home, ids, None)?;
    if on {
        for id in ids {
            out.push_str(&format!("mod.{id}:true\n"));
        }
    }
    super::installed::write_atomic(
        home,
        &format!(".{MODS_LIST}."),
        ".part",
        &path,
        out.as_bytes(),
    )
    .map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(())
}

pub(super) fn settings(home: &Path, ids: &[&str], enable: Option<&str>) -> Result<String, String> {
    let text = mods_list_checked(home)?;
    let keys: Vec<String> = ids.iter().map(|id| format!("mod.{id}")).collect();
    let mut lines: Vec<String> = text
        .lines()
        .filter(|l| {
            l.split_once(':')
                .is_none_or(|(k, _)| !keys.iter().any(|key| k.trim() == key))
        })
        .map(str::to_owned)
        .collect();
    if let Some(id) = enable {
        lines.push(format!("mod.{id}:true"));
    }
    let mut out = lines.join("\n");
    if !out.is_empty() {
        out.push('\n');
    }
    Ok(out)
}

/// Produces the new `horizon-mods.txt` content after applying multiple `(mod_id, enabled)` changes
/// at once, preserving unrelated lines.
pub(super) fn settings_many(home: &Path, changes: &[(&str, bool)]) -> Result<String, String> {
    let text = mods_list_checked(home)?;
    let keys: Vec<String> = changes.iter().map(|(id, _)| format!("mod.{id}")).collect();
    let mut lines: Vec<String> = text
        .lines()
        .filter(|l| {
            l.split_once(':')
                .is_none_or(|(k, _)| !keys.iter().any(|key| k.trim() == key))
        })
        .map(str::to_owned)
        .collect();
    for &(id, on) in changes {
        if on {
            lines.push(format!("mod.{id}:true"));
        }
    }
    let mut out = lines.join("\n");
    if !out.is_empty() {
        out.push('\n');
    }
    Ok(out)
}

fn copy_dir(from: &Path, to: &Path) -> Result<(), String> {
    fs::create_dir_all(to).map_err(|e| format!("{}: {e}", to.display()))?;
    for entry in fs::read_dir(from).map_err(|e| format!("{}: {e}", from.display()))? {
        let entry = entry.map_err(|e| e.to_string())?;
        let (src, dst) = (entry.path(), to.join(entry.file_name()));
        if entry.file_type().map_err(|e| e.to_string())?.is_dir() {
            copy_dir(&src, &dst)?;
        } else {
            fs::copy(&src, &dst).map_err(|e| format!("{}: {e}", dst.display()))?;
        }
    }
    Ok(())
}

/// Installs the Java mod `project`: checked, carried over into `horizon-mods/<id>/` and turned
/// on, with the mods it requires that port too. A required mod with nothing to port (a library)
/// is listed in what was skipped. Returns the entries installed, the asked-for one last.
pub fn install(
    source: &dyn Source,
    project: &Project,
    everything: bool,
    home: &Path,
    progress: &dyn Fn(&str, f32),
) -> Result<Vec<Entry>, String> {
    let _lock = super::lock_home(home).map_err(|e| e.to_string())?;
    let job = Job {
        source,
        everything,
        home,
        progress,
    };
    let mut done = Vec::new();
    job.add(project, false, 0, &mut done)?;
    Ok(done)
}

/// One install: where from, where to, and how it reports.
struct Job<'a> {
    source: &'a dyn Source,
    everything: bool,
    home: &'a Path,
    progress: &'a dyn Fn(&str, f32),
}

impl Job<'_> {
    fn add(
        &self,
        project: &Project,
        dependency: bool,
        depth: usize,
        done: &mut Vec<Entry>,
    ) -> Result<(), String> {
        let Job {
            source,
            everything,
            home,
            progress,
        } = *self;
        if done.iter().any(|e| e.project == project.id) {
            return Ok(());
        }
        let (version, check) = check_project(home, source, project, everything, &|f| {
            progress(&format!("Checking {}", project.title), f)
        })?;
        if check.verdict == Verdict::No {
            return Err(format!(
                "{} doesn't run in Horizon: {}",
                project.title, check.summary
            ));
        }
        // Refused before any required mod goes in, and again before publishing: one of those
        // may have taken the id or a namespace.
        self.refusal(project, &check)?;
        let mut skipped = check.skipped.clone();
        for id in &version.required {
            let Ok(needed) = source.project(id) else {
                continue;
            };
            if needed.kind != Kind::Mod || depth >= MAX_DEPTH {
                continue;
            }
            match self.add(&needed, true, depth + 1, done) {
                Ok(()) => {}
                Err(_) if dependency => {}
                Err(why) => skipped.push(format!("needs {}: {why}", needed.title)),
            }
        }
        let file = version.file().expect("pick keeps versions with a file");
        let carry = checked_dir(home, file)
            .expect("checked above")
            .join("carry");
        let relative = format!("{MODS_DIR}/{}", check.mod_id);
        let old = self.refusal(project, &check)?;
        progress(&format!("Installing {}", project.title), 1.);
        let stage = super::installed::staging(home)?;
        let part = stage.path().join("carry");
        copy_dir(&carry, &part)?;
        let package = horizon_platform::mod_package::Package::read(&part)?;
        if package.manifest.id != check.mod_id {
            return Err(format!(
                "{}: {}",
                carry.display(),
                std::io::ErrorKind::InvalidData
            ));
        }
        // Retire a legacy interrupted staging folder before it can load alongside the port.
        let legacy = staging(home, &check.mod_id);
        if legacy.is_dir()
            && horizon_platform::mod_package::Package::read(&legacy)
                .is_ok_and(|p| p.manifest.id == check.mod_id)
        {
            fs::rename(&legacy, stage.path().join("legacy"))
                .map_err(|e| format!("{}: {e}", legacy.display()))?;
        }
        let mut ids = vec![check.mod_id.as_str()];
        if let Some(id) = old.as_ref().and_then(super::horizon::mod_id) {
            ids.push(id);
        }
        let enabled = settings(home, &ids, Some(&check.mod_id))?;
        let (algo, hash) = file.checksum().expect("checked files have one");
        let entry = Entry {
            source: project.source,
            project: project.id.clone(),
            slug: project.slug.clone(),
            title: project.title.clone(),
            kind: Kind::Mod,
            version: version.id.clone(),
            number: version.number.clone(),
            file: relative,
            checksum: format!("{algo}:{hash}"),
            page: project.page.clone(),
            dependency: dependency && old.as_ref().is_none_or(|o| o.dependency),
            verdict: Some(check.verdict.label().to_owned()),
            skipped,
            namespaces: check.namespaces.clone(),
            required_deps: version.required.clone(),
            pinned_deps: Default::default(),
        };
        let mut installed = super::installed::Installed::load(home)?;
        installed
            .entries
            .retain(|e| e.source != project.source || e.project != project.id);
        installed.entries.push(entry.clone());
        installed.publish(
            home,
            old.as_ref().map(|o| o.file.as_str()),
            Some((&entry.file, &part)),
            Some(enabled),
            true,
        )?;
        done.push(entry);
        Ok(())
    }

    /// Why `project`, checked as `check`, can't go in, else its own earlier install if any.
    fn refusal(&self, project: &Project, check: &Check) -> Result<Option<Entry>, String> {
        let home = self.home;
        let relative = format!("{MODS_DIR}/{}", check.mod_id);
        let installed = super::installed::Installed::load(home)?;
        let ours = |e: &Entry| e.source == project.source && e.project == project.id;
        if let Some(other) = installed.entries.iter().find(|e| {
            e.kind == Kind::Mod
                && !ours(e)
                && (e.file == relative || e.namespaces.iter().any(|n| check.namespaces.contains(n)))
        }) {
            return Err(format!(
                "{} shares its id or namespace with {}, installed already: remove one first.",
                project.title, other.title
            ));
        }
        let target = home.join(&relative);
        let old = installed.entries.iter().find(|e| ours(e)).cloned();
        if target.exists() && old.as_ref().is_none_or(|o| o.file != relative) {
            return Err(format!(
                "{relative} is already there and wasn't installed by the browser: move it away first."
            ));
        }
        // A Fabric id's `-` is `_` here: `a-b` would take the id of an installed `a_b.hmod`, which
        // the game refuses twice and whose `mod.a_b` setting removing this mod would clear.
        if let Some(other) = id_in_use(home, &check.mod_id, &target) {
            return Err(format!(
                "Another mod already uses the id {} ({}): remove it first to install {}.",
                check.mod_id,
                other.display(),
                project.title
            ));
        }
        Ok(old)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_on_list_keeps_other_lines() {
        let home = std::env::temp_dir().join(format!("horizon-java-mods-{}", std::process::id()));
        let _ = fs::remove_dir_all(&home);
        fs::create_dir_all(&home).unwrap();
        fs::write(
            home.join(MODS_LIST),
            "mod.coords_hud:true\nmod.ruby:false\n",
        )
        .unwrap();
        set_enabled(&home, "ruby", true).unwrap();
        set_enabled(&home, "gem", true).unwrap();
        assert_eq!(
            fs::read_to_string(home.join(MODS_LIST)).unwrap(),
            "mod.coords_hud:true\nmod.ruby:true\nmod.gem:true\n"
        );
        set_enabled(&home, "ruby", false).unwrap();
        set_enabled(&home, "gem", false).unwrap();
        assert_eq!(
            fs::read_to_string(home.join(MODS_LIST)).unwrap(),
            "mod.coords_hud:true\n"
        );
        fs::remove_dir_all(&home).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_linked_on_list_is_not_replaced_by_a_plain_file() {
        let home = std::env::temp_dir().join(format!("horizon-java-linked-{}", std::process::id()));
        let _ = fs::remove_dir_all(&home);
        fs::create_dir_all(&home).unwrap();
        let target = home.join("shared.txt");
        fs::write(&target, "mod.ruby:true\n").unwrap();
        std::os::unix::fs::symlink(&target, home.join(MODS_LIST)).unwrap();
        let e = set_enabled(&home, "ruby", false).unwrap_err();
        assert!(e.contains("is a link"), "{e}");
        assert!(home
            .join(MODS_LIST)
            .symlink_metadata()
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(fs::read_to_string(&target).unwrap(), "mod.ruby:true\n");
        fs::remove_dir_all(&home).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn failed_on_list_write_leaves_previous_list_intact() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        fs::write(home.join(MODS_LIST), "mod.coords_hud:true\n").unwrap();
        // Establish the lock file before making the folder read-only so the failure
        // happens at temporary-file staging rather than lock creation.
        set_enabled(home, "ruby", true).unwrap();
        let before = fs::read_to_string(home.join(MODS_LIST)).unwrap();
        fs::set_permissions(home, fs::Permissions::from_mode(0o555)).unwrap();
        let result = set_enabled(home, "ruby", false);
        fs::set_permissions(home, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(result.is_err());
        assert_eq!(fs::read_to_string(home.join(MODS_LIST)).unwrap(), before);
    }

    #[test]
    fn checks_are_kept_by_checksum() {
        let home = Path::new("/h");
        let file = |sha512: Option<&str>, sha1: Option<&str>| FileRef {
            url: String::new(),
            name: "a.jar".into(),
            size: 1,
            sha512: sha512.map(str::to_owned),
            sha256: None,
            sha1: sha1.map(str::to_owned),
            primary: true,
        };
        let long = "ab".repeat(64);
        assert_eq!(
            checked_dir(home, &file(Some(&long), None)).unwrap(),
            home.join(CHECKS).join("ab".repeat(20))
        );
        assert!(checked_dir(home, &file(None, Some("../../etc"))).is_none());
        assert!(checked_dir(home, &file(None, None)).is_none());
    }
}
