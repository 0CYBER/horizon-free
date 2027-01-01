//! Horizon modpacks from the registry (`.hpack`, docs/modding/src/reference/registry-index.md), each played as its own
//! profile: `horizon-packs/<id>/` in the game's home holds the pack's file, `pack.json` (what
//! was installed) and `home/`, the profile's game folder: its saves, its options, and the pack's
//! mods in `home/horizon-mods/`, each downloaded and checked against the index like any
//! registry mod, turned on or off as the pack says. The pack's overrides (settings, resource
//! packs, a mod's saved settings) are copied in once. Missing config and data
//! file defaults are added on every install, including updates.
use super::{fetch, install_staged, loaded, newest, Files, Index, StagedStep};
use crate::browser::{java, FileRef};
use crate::i18n::trf;
use horizon_platform::mod_package::{index as idx, modpack::Modpack};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const RECORD: &str = "pack.json";

/// Where registry modpacks live.
pub fn packs_dir() -> PathBuf {
    crate::backend::game_home().join("horizon-packs")
}

/// What `pack.json` keeps of an installed pack.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Installed {
    pub id: String,
    pub name: String,
    pub version: String,
    pub sha256: String,
    /// The pack's mods: `id version`.
    pub mods: Vec<String>,
    /// Native mods the pack turns on but the player never consented to as they now stand,
    /// left off instead: names (`Installed::name`s of the mods), until allowing them at a
    /// build (or turning one on) consents to it by name.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub held_off: Vec<String>,
    /// Installation notice only, not part of pack.json.
    #[serde(skip)]
    pub skipped_configs: bool,
    #[serde(skip)]
    pub work: PathBuf,
}

/// The installed registry packs, by name.
pub fn list() -> Vec<Installed> {
    list_in(&packs_dir())
}

pub(crate) fn list_in(dir: &Path) -> Vec<Installed> {
    let mut packs: Vec<_> = list_results(dir).into_iter().flatten().flatten().collect();
    packs.sort_by_key(|p| p.name.to_lowercase());
    packs
}

pub(crate) fn list_checked_in(dir: &Path) -> Result<Vec<Installed>, String> {
    list_results(dir)?.collect()
}

fn list_results(
    dir: &Path,
) -> Result<impl Iterator<Item = Result<Installed, String>> + '_, String> {
    Ok(crate::modpacks::pack_folders(dir)?.map(|work| read_record(&work?)))
}

fn read(work: &Path) -> Option<Installed> {
    read_record(work).ok()
}

pub(crate) fn read_record(work: &Path) -> Result<Installed, String> {
    let mut pack: Installed = horizon_port_pack::pipeline::read_json(&work.join(RECORD))?;
    pack.work = work.to_path_buf();
    Ok(pack)
}

/// Whether `work` is a registry pack's folder.
pub fn is_pack(work: &Path) -> bool {
    // Imported Java packs also have pack.json, with a different record format.
    read(work).is_some()
}

/// The profile's game folder.
pub fn home(work: &Path) -> PathBuf {
    work.join("home")
}

/// Installs the registry modpack `id`: its newest version for this game, then each of its mods.
/// Installing it again updates it; its saves and options stay.
pub fn install(id: &str, progress: &dyn Fn(&str, f32)) -> Result<Installed, String> {
    let l = loaded()?;
    install_in(&l.index, &l.files, id, &packs_dir(), progress)
}

fn install_in(
    index: &Index,
    files: &Files,
    id: &str,
    dir: &Path,
    progress: &dyn Fn(&str, f32),
) -> Result<Installed, String> {
    let p = index
        .project(id)
        .ok_or_else(|| format!("{id} isn't in Horizon's registry."))?;
    if p.kind != idx::Kind::Modpack {
        return Err(format!("{} is a {}, not a modpack.", p.name, p.kind.name()));
    }
    let work = dir.join(&p.id);
    let _game = crate::game_shader_api::for_home(&home(&work));
    let v = newest(index, p)?;
    // One install of the pack at a time (another launcher, or the window and the CLI): a second
    // waits, then finds the first's record and updates it.
    let lock = dir.join(format!(".{}.lock", p.id));
    let _profile = fs::create_dir_all(dir)
        .and_then(|()| {
            fs::File::options()
                .create(true)
                .truncate(false)
                .write(true)
                .open(&lock)
        })
        .and_then(|file| file.lock().map(|()| file))
        .map_err(|e| format!("{}: {e}", lock.display()))?;
    let fresh = !work.exists();
    let result = install_version_in(index, files, p, v, &work, progress);
    // An incomplete rollback keeps its stage and any files edited during install.
    if result.is_err()
        && fresh
        && fs::read_dir(&work).is_ok_and(|mut entries| {
            entries.all(|entry| {
                entry.is_ok_and(|e| !e.file_name().to_string_lossy().starts_with(".overrides-"))
            })
        })
    {
        let _ = fs::remove_dir_all(&work);
    }
    result
}

fn install_version_in(
    index: &Index,
    files: &Files,
    p: &idx::Project,
    v: &idx::Version,
    work: &Path,
    progress: &dyn Fn(&str, f32),
) -> Result<Installed, String> {
    let line = format!("{} {}", p.name, v.version);
    let file = FileRef {
        url: v.file.url.clone(),
        name: v.file.name.clone(),
        size: v.file.size,
        sha512: None,
        sha256: Some(v.file.sha256.clone()),
        sha1: None,
        primary: true,
    };
    let downloads = crate::modpacks::downloads()?;
    // Count the archive, each checked mod and the saved profile. A completed
    // download alone must not show 100%, even when every mod is already on disk.
    let total = (v.requires.len() + 2) as f32;
    let path = fetch(&file, downloads.path(), files, &|f| {
        progress(&line, f / total)
    })?;
    idx::check_file(index, p, v, &path).inspect_err(|_| {
        let _ = fs::remove_file(&path);
    })?;
    let mut pack = Modpack::read(&path)?;
    let home = home(work);
    fs::create_dir_all(&home).map_err(|e| format!("{}: {e}", home.display()))?;
    // System temp and the game home may be on different drives. Finish writing the archive
    // on the profile's drive before changing any installed mods.
    let kept = work.join(&v.file.name);
    let stage_archive = || -> std::io::Result<tempfile::NamedTempFile> {
        let mut pending = tempfile::NamedTempFile::new_in(work)?;
        std::io::copy(&mut fs::File::open(&path)?, pending.as_file_mut())?;
        pending.as_file().sync_all()?;
        Ok(pending)
    };
    let archive = stage_archive().map_err(|e| format!("{}: {e}", kept.display()))?;

    // A mod the pack's last version listed keeps the player's on/off choice from the Mods
    // page. A mod this version adds starts at the pack's `on`.
    let before = read(work).map(|p| p.mods).unwrap_or_default();
    // Retire the legacy global-permission migration before adding new packages.
    // No package, existing or new, can authorize a build on its own.
    crate::native_status::migrate_native_consents_on_disk()?;
    let consents = crate::backend::Settings::load();
    let _lock = crate::browser::lock_home(&home).map_err(|e| e.to_string())?;
    crate::browser::installed::Installed::load(&home)?;
    let mut mods = Vec::with_capacity(pack.manifest.mods.len());
    let mut steps = Vec::with_capacity(pack.manifest.mods.len());
    let mut wanted_on = Vec::with_capacity(pack.manifest.mods.len());
    for m in &pack.manifest.mods {
        let found = index
            .project(&m.id)
            .and_then(|mp| Some((mp, mp.versions.iter().find(|w| w.version == m.version)?)));
        let Some((mp, mv)) = found.filter(|(_, mv)| mv.file.sha256 == m.sha256) else {
            return Err(format!(
                "{} needs {} {}, which isn't in the registry.",
                p.name, m.id, m.version
            ));
        };
        let was = before
            .iter()
            .any(|s| s.split(' ').next() == Some(m.id.as_str()))
            .then(|| java::is_enabled(&home, &m.id));
        wanted_on.push(was.unwrap_or(m.on));
        steps.push(StagedStep {
            project: mp,
            version: mv,
            as_dependency: None,
            allow_explicit_target: false,
            staged: None,
        });
        mods.push(format!("{} {}", m.id, m.version));
    }
    let mut held_off = Vec::new();
    let completed = std::cell::Cell::new(1);
    progress(&line, 1.0 / total);
    // Download, verify, and check native consent for every mod in the pack before
    // activating any of them, then publish all mods and horizon-mods.txt together.
    install_staged(
        index,
        files,
        &steps,
        &home,
        |idx, path| {
            let mp = steps[idx].project;
            let on = wanted_on[idx];
            let held = on
                && mp.kind == idx::Kind::NativeMod
                && !crate::native_status::digest_of_archive(path)
                    .is_some_and(|digest| consents.native_mod_consented(&mp.id, &digest));
            if held {
                held_off.push(mp.name.clone());
            }
            completed.set(idx + 2);
            progress(&mp.name, completed.get() as f32 / total);
            Ok(Some(on && !held))
        },
        || pack.check_default_destinations(&home),
        &|name, f| {
            // Reserve half of this step for validation. Jar preparation can
            // report more downloads after the last mod has been checked.
            let done = completed.get();
            if done <= steps.len() {
                progress(name, (done as f32 + f * 0.5) / total);
            }
        },
    )?;
    // Updates add missing defaults, but never reapply other overrides.
    if work.join(RECORD).exists() {
        pack.overrides.retain(|name| Modpack::is_default(name));
    }
    let overrides = if pack.overrides.is_empty() {
        None
    } else {
        Some(Overrides::put_in(&path, &pack, work, &home)?)
    };
    let record = Installed {
        id: p.id.clone(),
        name: p.name.clone(),
        version: v.version.clone(),
        sha256: v.file.sha256.clone(),
        mods,
        held_off,
        skipped_configs: overrides.as_ref().is_some_and(|put| put.skipped_configs),
        work: work.to_path_buf(),
    };
    let manifest = work.join(RECORD);
    let write_record = || -> std::io::Result<()> {
        let mut pending = tempfile::NamedTempFile::new_in(work)?;
        serde_json::to_writer_pretty(pending.as_file_mut(), &record)?;
        pending.persist(&manifest)?;
        Ok(())
    };
    let finished = archive
        .persist(&kept)
        .map_err(|e| format!("{}: {e}", kept.display()))
        .and_then(|_| write_record().map_err(|e| format!("{}: {e}", manifest.display())));
    match (finished, overrides) {
        (Err(e), Some(overrides)) => Err(overrides.undo(e)),
        (finished, overrides) => {
            if let Some(overrides) = overrides {
                overrides.done();
            }
            finished?;
            progress(&line, 1.0);
            Ok(record)
        }
    }
}

/// A pack's overrides put into its profile, until the install is done ([`Overrides::done`]) or
/// fails ([`Overrides::undo`]). Their folder is removed only then, so the player's files kept in
/// it outlive a crash; nothing ever removes another install's.
struct Overrides {
    /// Where they were unpacked (`new/`), and the player's files they replaced (`old/`, each
    /// under its own path).
    stage: PathBuf,
    /// Destination, optional backup, and the digest of the staged replacement.
    put: Vec<(PathBuf, Option<PathBuf>, String)>,
    /// [`folder_lock`] on each folder they go to, held until the install is done or undone.
    _locks: Vec<fs::File>,
    skipped_configs: bool,
}

impl Overrides {
    /// Unpacks the overrides of the pack at `path` beside the profile (in `work`), so one that
    /// can't be unpacked changes nothing in it, then moves each into `home`. A file there is moved
    /// aside first; anything else there refuses the pack.
    fn put_in(path: &Path, pack: &Modpack, work: &Path, home: &Path) -> Result<Self, String> {
        let stage = tempfile::Builder::new()
            .prefix(".overrides-")
            .tempdir_in(work)
            .map_err(|e| at(work, e))?
            .keep();
        let mut done = Overrides {
            stage,
            put: Vec::new(),
            _locks: Vec::new(),
            skipped_configs: false,
        };
        match done.put_each(path, pack, home) {
            Ok(()) => Ok(done),
            Err(e) => Err(done.undo(e)),
        }
    }

    fn put_each(&mut self, path: &Path, pack: &Modpack, home: &Path) -> Result<(), String> {
        let (new, old) = (self.stage.join("new"), self.stage.join("old"));
        Modpack::extract_overrides(path, &new)?;
        // One install at a time in each folder they go to, through commit or rollback: two
        // profiles can link the same `resourcepacks/`, and one's rollback must never take out the
        // other's file. In one order, so two installs never wait on each other.
        let mut folders = Vec::new();
        for name in &pack.overrides {
            let dir = home.join(name).parent().unwrap_or(home).to_path_buf();
            if Modpack::is_default(name) {
                Modpack::prepare_default_parent(home, name)?;
            } else {
                fs::create_dir_all(&dir).map_err(|e| at(&dir, e))?;
            }
            folders.push(dir.canonicalize().map_err(|e| at(&dir, e))?);
        }
        folders.sort();
        folders.dedup();
        for dir in &folders {
            self._locks.push(folder_lock(dir)?);
        }
        for name in &pack.overrides {
            let to = home.join(name);
            let digest = idx::sha256_file(&new.join(name))?;
            let there = match fs::symlink_metadata(&to) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
                Err(e) => return Err(at(&to, e)),
                Ok(meta) if !meta.is_file() => {
                    return Err(format!(
                        "{} is in the way: move it away first.",
                        to.display()
                    ))
                }
                Ok(_) if Modpack::is_default(name) => {
                    self.skipped_configs = true;
                    continue;
                }
                Ok(_) => {
                    let kept = old.join(name);
                    fs::create_dir_all(kept.parent().unwrap_or(&old)).map_err(|e| at(&old, e))?;
                    moved(&to, &kept, &mut || {}).map_err(|e| at(&to, e))?;
                    self.put.push((to.clone(), Some(kept), digest.clone()));
                    true
                }
            };
            if !there {
                fault("absent", &to).map_err(|e| at(&to, e))?;
            }
            if Modpack::is_default(name) {
                // A player or running mod could create the file after the check.
                let copy = copied_beside(&new.join(name), &to).map_err(|e| at(&to, e))?;
                match copy.persist_noclobber(&to) {
                    Ok(_) => self.put.push((to, None, digest)),
                    Err(e)
                        if e.error.kind() == std::io::ErrorKind::AlreadyExists
                            && fs::symlink_metadata(&to).is_ok_and(|meta| meta.is_file()) =>
                    {
                        self.skipped_configs = true;
                    }
                    Err(e) => return Err(at(&to, e.error)),
                }
                continue;
            }
            let mut placed = false;
            let moved_in = moved(&new.join(name), &to, &mut || placed = true);
            // Recorded once it is in, even when removing its source then failed.
            if placed && !there {
                self.put.push((to.clone(), None, digest));
            }
            moved_in.map_err(|e| at(&to, e))?;
        }
        Ok(())
    }

    fn done(self) {
        let _ = fs::remove_dir_all(&self.stage);
    }

    /// `error` once what was put in is taken back out: what the overrides added goes again, and
    /// each file of the player's one replaced gets its own bytes back. One that can't stays in the
    /// overrides' folder, which the error names.
    fn undo(self, error: String) -> String {
        let mut failed = Vec::new();
        for (to, kept, digest) in self.put.iter().rev() {
            // Only undo our own bytes. Keep the backup if a player or mod
            // replaced them before a later step failed.
            match fs::symlink_metadata(to) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Ok(meta) if meta.is_file() && idx::sha256_file(to).as_ref() == Ok(digest) => {}
                _ => {
                    failed.push(to.display().to_string());
                    continue;
                }
            }
            let undone = match kept {
                Some(kept) => moved(kept, to, &mut || {}),
                None => crate::build_import::retried(|| match fs::remove_file(to) {
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                    done => done,
                }),
            };
            if let Err(e) = undone {
                failed.push(at(to, e));
            }
        }
        if failed.is_empty() {
            self.done();
            return error;
        }
        let mut message = trf(
            "{error}. Could not undo changes at {paths}.",
            &[("error", &error), ("paths", &failed.join("; "))],
        );
        if self
            .put
            .iter()
            .any(|(_, backup, _)| backup.as_ref().is_some_and(|p| p.exists()))
        {
            message.push(' ');
            message.push_str(&trf(
                "Backups are in {path}.",
                &[("path", &self.stage.join("old").display().to_string())],
            ));
        }
        message
    }
}

fn at(path: &Path, e: std::io::Error) -> String {
    format!("{}: {e}", path.display())
}

/// `from` moved to `to`: renamed, tried again while Windows holds the file (a scanner), and copied
/// then removed when the two are on different drives (a linked `resourcepacks/`). `placed` runs
/// once `to` holds it, before its source is removed.
fn moved(from: &Path, to: &Path, placed: &mut dyn FnMut()) -> std::io::Result<()> {
    crate::build_import::retried(
        || match fault("rename", to).and_then(|()| fs::rename(from, to)) {
            Err(e) if e.kind() == std::io::ErrorKind::CrossesDevices => {
                copied_beside(from, to)?.persist(to).map_err(|e| e.error)?;
                placed();
                fault("remove", to)?;
                fs::remove_file(from)
            }
            done => done.inspect(|_| placed()),
        },
    )
}

/// The launcher's lock on a folder overrides go to (canonical `dir`), waited for. Its file is in
/// the launcher's own `locks/`, never in the player's folder.
fn folder_lock(dir: &Path) -> Result<fs::File, String> {
    use sha2::Digest;
    let hash = sha2::Sha256::digest(dir.as_os_str().as_encoded_bytes());
    let name: String = hash[..16].iter().map(|b| format!("{b:02x}")).collect();
    let path = crate::backend::data_dir()
        .join("locks")
        .join(format!("overrides-{name}.lock"));
    path.parent()
        .map_or(Ok(()), fs::create_dir_all)
        .and_then(|()| {
            fs::File::options()
                .create(true)
                .truncate(false)
                .write(true)
                .open(&path)
        })
        .and_then(|file| file.lock().map(|()| file))
        .map_err(|e| at(&path, e))
}

/// Stage a complete copy beside `to` before publishing it, so a failed copy
/// (a full drive) leaves nothing at `to`.
fn copied_beside(from: &Path, to: &Path) -> std::io::Result<tempfile::NamedTempFile> {
    let dir = to.parent().unwrap_or(Path::new("."));
    let mut copy = tempfile::Builder::new()
        .prefix(".horizon-")
        .tempfile_in(dir)?;
    std::io::copy(&mut fs::File::open(from)?, copy.as_file_mut())?;
    fault("copy", to)?;
    fs::set_permissions(copy.path(), fs::metadata(from)?.permissions())?;
    Ok(copy)
}

#[cfg(test)]
type MoveHook = Box<dyn FnMut(&str, &Path) -> std::io::Result<()>>;

#[cfg(test)]
thread_local! {
    /// What a test runs on its thread at each step of putting a file at a destination: "absent"
    /// (found not there), "rename", "copy" (copied beside it) and "remove" (the source). Its error
    /// fails that step.
    static MOVE_STEP: std::cell::RefCell<Option<MoveHook>> = const { std::cell::RefCell::new(None) };
}

/// Runs the test's [`MOVE_STEP`] hook; Ok outside tests.
fn fault(step: &str, to: &Path) -> std::io::Result<()> {
    #[cfg(test)]
    {
        MOVE_STEP.with(|hook| {
            hook.borrow_mut()
                .as_mut()
                .map_or(Ok(()), |hook| hook(step, to))
        })
    }
    #[cfg(not(test))]
    {
        let _ = (step, to);
        Ok(())
    }
}

/// Turns the game's command into the pack's profile: its own game folder (the player's
/// options.txt copied in when the pack brings none), its taken-down mods turned off first.
pub fn apply(cmd: &mut Command, work: &Path) -> Result<(), String> {
    read_record(work)?;
    let home = home(work);
    fs::create_dir_all(&home).map_err(|e| format!("{}: {e}", home.display()))?;
    let options = home.join("options.txt");
    let own = crate::backend::game_home().join("options.txt");
    if !options.exists() && own.is_file() {
        let _ = fs::copy(own, &options);
    }
    super::before_play(&home);
    cmd.current_dir(&home).env("HORIZON_HOME", &home);
    Ok(())
}

/// Removes an installed pack: its mods and the profile's saves.
pub fn remove(work: &Path) -> Result<(), String> {
    if work.parent() != Some(packs_dir().as_path()) || !is_pack(work) {
        return Err(format!("{} is not an installed modpack.", work.display()));
    }
    fs::remove_dir_all(work).map_err(|e| format!("{}: {e}", work.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browser::GAME;
    use std::io::Write;

    /// A local registry: the mod and a pack of it, as `file://` files.
    fn registry(dir: &Path, on: bool, extra: &str) -> Index {
        registry_at(dir, "1.0.0", on, extra)
    }

    /// [`registry`] with the pack at `pack_version`.
    fn registry_at(dir: &Path, pack_version: &str, on: bool, extra: &str) -> Index {
        registry_with(dir, pack_version, on, extra, OPTIONS)
    }

    const OPTIONS: &[(&str, &str)] = &[("options.txt", "renderDistance:8\n")];

    /// [`registry_at`] with the pack's `overrides`.
    fn registry_with(
        dir: &Path,
        pack_version: &str,
        on: bool,
        extra: &str,
        overrides: &[(&str, &str)],
    ) -> Index {
        let hmod_src = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../crates/horizon-mod-package/tests/index/coords_hud-0.1.0.hmod");
        let hmod = dir.join("coords_hud-0.1.0.hmod");
        fs::copy(hmod_src, &hmod).unwrap();
        let hmod_sha = idx::sha256_file(&hmod).unwrap();
        let hpack = dir.join(format!("cozy-{pack_version}.hpack"));
        let mut zip = zip::ZipWriter::new(fs::File::create(&hpack).unwrap());
        let o = zip::write::SimpleFileOptions::default();
        zip.start_file("horizon-modpack.toml", o).unwrap();
        write!(
            zip,
            "format = 1\nid = \"cozy\"\nname = \"Cozy\"\nversion = \"{pack_version}\"\ngame = \"{GAME}\"\n\
             [[mods]]\nid = \"coords_hud\"\nversion = \"0.1.0\"\nsha256 = \"{hmod_sha}\"\non = {on}\n"
        )
        .unwrap();
        for (name, text) in overrides {
            zip.start_file(format!("overrides/{name}"), o).unwrap();
            zip.write_all(text.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
        let size = |p: &Path| fs::metadata(p).unwrap().len();
        // A `file:///` URL: forward slashes (a Windows path's backslashes would be escapes in
        // the JSON) and a leading slash before a Windows drive.
        let url = |p: &Path| {
            let path = p.display().to_string().replace('\\', "/");
            if path.starts_with('/') {
                path
            } else {
                format!("/{path}")
            }
        };
        let text = format!(
            r#"{{"schema": 1, "projects": [
              {{"id": "coords_hud", "kind": "mod", "name": "Coordinates HUD", "summary": "", "license": "MIT",
                "source": "https://x.test", "versions": [{{"version": "0.1.0", "api": "0.2", "side": "client",
                "capabilities": ["registries"], "game": "{GAME}", "file": {{"name": "coords_hud-0.1.0.hmod",
                "url": "file://{}", "size": {}, "sha256": "{hmod_sha}"}}}}]}},
              {{"id": "cozy", "kind": "modpack", "name": "Cozy", "summary": "", "license": "MIT",
                "source": "https://x.test", "versions": [{{"version": "{pack_version}", "api": "1", "game": "{GAME}",
                "requires": [{{"id": "coords_hud", "version": "0.1.0", "sha256": "{hmod_sha}"}}],
                "file": {{"name": "cozy-{pack_version}.hpack", "url": "file://{}", "size": {}, "sha256": "{}"}}}}]}}
            ]{extra}}}"#,
            url(&hmod),
            size(&hmod),
            url(&hpack),
            size(&hpack),
            idx::sha256_file(&hpack).unwrap()
        );
        Index::parse_local(&text).unwrap()
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "horizon-launcher-hpack-{name}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn pack_progress_finishes_only_after_the_profile_is_saved() {
        let dir = scratch("progress");
        let index = registry(&dir, false, "");
        let packs = dir.join("horizon-packs");
        for _ in 0..2 {
            // An update checks the installed mod without downloading it again.
            let events = std::cell::RefCell::new(Vec::new());
            install_in(&index, &Files::LOCAL, "cozy", &packs, &|name, f| {
                events.borrow_mut().push((
                    name.to_owned(),
                    f,
                    packs.join("cozy/pack.json").is_file(),
                ));
            })
            .unwrap();
            let events = events.into_inner();
            let (last, earlier) = events.split_last().unwrap();
            assert_eq!((last.1, last.2), (1.0, true));
            assert!(earlier.iter().all(|e| e.1 < 1.0));
            assert!(earlier
                .iter()
                .any(|e| e.0.contains("Coordinates HUD") && e.1 > 0.0));
            assert!(events.windows(2).all(|w| w[0].1 <= w[1].1));
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_pack_installs_as_a_profile_with_its_mods() {
        let dir = scratch("install");
        let index = registry(&dir, false, "");
        let packs = dir.join("horizon-packs");
        let pack = install_in(&index, &Files::LOCAL, "cozy", &packs, &|_, _| {}).unwrap();
        assert_eq!(pack.mods, ["coords_hud 0.1.0"]);
        let kept = pack.work.join("cozy-1.0.0.hpack");
        assert_eq!(idx::sha256_file(&kept).unwrap(), pack.sha256);
        assert!(!pack.work.join("downloads").exists());
        let home = home(&packs.join("cozy"));
        assert!(home.join("horizon-mods/coords_hud.hmod").is_file());
        assert!(
            !java::is_enabled(&home, "coords_hud"),
            "the pack turns it off"
        );
        assert_eq!(
            fs::read_to_string(home.join("options.txt")).unwrap(),
            "renderDistance:8\n"
        );
        assert_eq!(
            list_in(&packs),
            [Installed {
                work: packs.join("cozy"),
                ..pack
            }]
        );
        // Settings the player changed stay on an update.
        fs::write(home.join("options.txt"), "renderDistance:12\n").unwrap();
        install_in(&index, &Files::LOCAL, "cozy", &packs, &|_, _| {}).unwrap();
        assert_eq!(
            fs::read_to_string(home.join("options.txt")).unwrap(),
            "renderDistance:12\n"
        );
        // Not a modpack, and not there.
        assert!(
            install_in(&index, &Files::LOCAL, "coords_hud", &packs, &|_, _| {})
                .unwrap_err()
                .contains("not a modpack")
        );
        assert!(install_in(&index, &Files::LOCAL, "nope", &packs, &|_, _| {}).is_err());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn installs_and_updates_add_only_missing_configs() {
        let dir = scratch("config-defaults");
        let packs = dir.join("horizon-packs");
        let home = home(&packs.join("cozy"));
        let settings = "config/coords_hud.toml";
        let quest = "config/coords_hud/quests/start.json";
        fs::create_dir_all(home.join("config")).unwrap();
        fs::write(home.join(settings), "mine").unwrap();
        let install = |version, files: &[(&str, &str)]| {
            let index = registry_with(&dir, version, true, "", files);
            install_in(&index, &Files::LOCAL, "cozy", &packs, &|_, _| {}).unwrap()
        };
        assert!(install("1.0.0", &[(settings, "default"), (quest, "first")]).skipped_configs);
        assert_eq!(fs::read_to_string(home.join(settings)).unwrap(), "mine");
        assert_eq!(fs::read_to_string(home.join(quest)).unwrap(), "first");
        fs::write(home.join(quest), "edited").unwrap();
        fs::write(home.join("options.txt"), "mine").unwrap();
        assert!(
            install(
                "1.1.0",
                &[
                    (quest, "second"),
                    ("config/coords_hud-new.toml", "new"),
                    OPTIONS[0]
                ]
            )
            .skipped_configs
        );
        assert_eq!(fs::read_to_string(home.join(quest)).unwrap(), "edited");
        assert_eq!(
            fs::read_to_string(home.join("options.txt")).unwrap(),
            "mine"
        );
        assert_eq!(
            fs::read_to_string(home.join("config/coords_hud-new.toml")).unwrap(),
            "new"
        );
        // Even a previous default stays. A deleted file is missing again.
        fs::remove_file(home.join(quest)).unwrap();
        let added = "config/coords_hud-new.toml";
        assert!(install("1.2.0", &[(quest, "third"), (added, "changed")]).skipped_configs);
        assert_eq!(fs::read_to_string(home.join(added)).unwrap(), "new");
        assert_eq!(fs::read_to_string(home.join(quest)).unwrap(), "third");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn installs_and_updates_add_only_missing_mod_data() {
        let dir = tempfile::tempdir().unwrap();
        let packs = dir.path().join("horizon-packs");
        let home = home(&packs.join("cozy"));
        let tables = "horizon-mod-data/coords_hud/tables.json";
        let server = "horizon-mod-data/coords_hud/server.toml";
        let install = |version, files: &[(&str, &str)]| {
            let index = registry_with(dir.path(), version, true, "", files);
            install_in(&index, &Files::LOCAL, "cozy", &packs, &|_, _| {}).unwrap()
        };
        assert!(!install("1.0.0", &[(tables, "first")]).skipped_configs);
        assert_eq!(fs::read_to_string(home.join(tables)).unwrap(), "first");
        fs::write(home.join(tables), "mine").unwrap();
        assert!(install("1.1.0", &[(tables, "second"), (server, "new")]).skipped_configs);
        assert_eq!(fs::read_to_string(home.join(tables)).unwrap(), "mine");
        assert_eq!(fs::read_to_string(home.join(server)).unwrap(), "new");
    }

    #[test]
    fn blocked_config_stops_an_update_before_mod_publication() {
        let dir = tempfile::tempdir().unwrap();
        let packs = dir.path().join("horizon-packs");
        let first = registry(dir.path(), true, "");
        let pack = install_in(&first, &Files::LOCAL, "cozy", &packs, &|_, _| {}).unwrap();
        let home = home(&pack.work);
        let module = home.join("horizon-mods/coords_hud.hmod");
        fs::remove_file(&module).unwrap();
        let blocked = "config/coords_hud.toml";
        fs::create_dir_all(home.join(blocked)).unwrap();
        let update = registry_with(
            dir.path(),
            "1.1.0",
            true,
            "",
            &[
                ("config/coords_hud/quests/new.json", "new"),
                (blocked, "settings"),
            ],
        );
        let error = install_in(&update, &Files::LOCAL, "cozy", &packs, &|_, _| {}).unwrap_err();
        assert!(error.contains("expected a regular file"), "{error}");
        assert_eq!(read_record(&pack.work).unwrap(), pack);
        assert!(!module.exists());
        assert!(!home.join("config/coords_hud").exists());
    }

    #[test]
    fn a_config_created_during_publication_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let packs = dir.path().join("horizon-packs");
        let config = "config/coords_hud.toml";
        let index = registry_with(dir.path(), "1.0.0", true, "", &[(config, "default")]);
        on_move(move |step, path| {
            if step == "absent" && path.ends_with(config) {
                fs::write(path, "mine")?;
            }
            Ok(())
        });
        let result = install_in(&index, &Files::LOCAL, "cozy", &packs, &|_, _| {});
        MOVE_STEP.with(|hook| *hook.borrow_mut() = None);
        let pack = result.unwrap();
        assert!(pack.skipped_configs);
        assert_eq!(
            fs::read_to_string(home(&pack.work).join(config)).unwrap(),
            "mine"
        );
    }

    #[cfg(unix)]
    #[test]
    fn staged_configs_never_follow_links_in_the_profile() {
        let dir = scratch("config-link");
        let packs = dir.join("horizon-packs");
        let home = home(&packs.join("cozy"));
        fs::create_dir_all(&home).unwrap();
        std::os::unix::fs::symlink(&dir, home.join("config")).unwrap();
        let index = registry_with(
            &dir,
            "1.0.0",
            true,
            "",
            &[("config/coords_hud/a", "default")],
        );
        let error = install_in(&index, &Files::LOCAL, "cozy", &packs, &|_, _| {}).unwrap_err();
        assert_eq!(
            error,
            format!("{}: expected a directory", home.join("config").display())
        );
        assert!(!home.join("horizon-mods/coords_hud.hmod").exists());
        assert!(!dir.join("coords_hud").exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_pack_whose_mod_misses_a_dependency_says_which_and_installs_nothing() {
        let dir = scratch("missing-dependency");
        let mut index = registry(&dir, true, "");
        index.projects[0].versions[0].dependencies = vec![idx::Requirement {
            id: "core".into(),
            version: "^1".into(),
            sha256: String::new(),
        }];
        let packs = dir.join("horizon-packs");
        let result = install_in(&index, &Files::LOCAL, "cozy", &packs, &|_, f| {
            assert!(f < 1.0, "a failed import cannot report completion");
        });
        assert_eq!(
            result.unwrap_err(),
            "Cozy: Requires core ^1: Not in Horizon's registry."
        );
        assert!(!packs.join("cozy").exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    /// A pack update keeps the mods the player turned on or off in the Mods page, as a Java
    /// mod update does; a mod the new pack version adds takes the pack's own `on`.
    #[test]
    fn a_pack_update_keeps_the_players_mod_choices() {
        let dir = scratch("keep-choice");
        let packs = dir.join("horizon-packs");
        let first = registry_at(&dir, "1.0.0", true, "");
        install_in(&first, &Files::LOCAL, "cozy", &packs, &|_, _| {}).unwrap();
        let home = home(&packs.join("cozy"));
        assert!(
            java::is_enabled(&home, "coords_hud"),
            "the pack turns it on"
        );

        // The player turns it off on the Mods page; the next pack version leaves it off.
        java::set_enabled(&home, "coords_hud", false).unwrap();
        let second = registry_at(&dir, "1.1.0", true, "");
        let pack = install_in(&second, &Files::LOCAL, "cozy", &packs, &|_, _| {}).unwrap();
        assert_eq!(pack.version, "1.1.0", "it was an update");
        assert!(
            !java::is_enabled(&home, "coords_hud"),
            "the update kept it off"
        );

        // Turned back on, the next one leaves it on.
        java::set_enabled(&home, "coords_hud", true).unwrap();
        let third = registry_at(&dir, "1.2.0", true, "");
        install_in(&third, &Files::LOCAL, "cozy", &packs, &|_, _| {}).unwrap();
        assert!(java::is_enabled(&home, "coords_hud"));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn an_archive_staging_failure_leaves_existing_mods_untouched() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let packs = dir.path().join("horizon-packs");
        let first = registry(dir.path(), true, "");
        let pack = install_in(&first, &Files::LOCAL, "cozy", &packs, &|_, _| {}).unwrap();
        let module = home(&pack.work).join("horizon-mods/coords_hud.hmod");
        fs::remove_file(&module).unwrap();

        let second = registry_at(dir.path(), "1.1.0", true, "");
        let permissions = fs::metadata(&pack.work).unwrap().permissions();
        fs::set_permissions(&pack.work, fs::Permissions::from_mode(0o555)).unwrap();
        let refused = tempfile::NamedTempFile::new_in(&pack.work).is_err();
        let update =
            refused.then(|| install_in(&second, &Files::LOCAL, "cozy", &packs, &|_, _| {}));
        fs::set_permissions(&pack.work, permissions).unwrap();

        if let Some(result) = update {
            let error = result.unwrap_err();
            assert!(error.contains("cozy-1.1.0.hpack"), "{error}");
            assert_eq!(read_record(&pack.work).unwrap(), pack);
            assert!(
                !module.exists(),
                "the failed update must not reinstall the mod"
            );
        }
    }

    /// What a pack's first install leaves in a profile the player set up before it, with
    /// `options.txt` of their own: the install's result, `options.txt`, whether the pack's resource
    /// pack is in, and how many files beside `home` the install left. A folder can be put in the
    /// way of the pack's resource pack (`resource_pack`), which fails the install partway, or of the
    /// archive it keeps (`archive`), which fails it once the overrides are in.
    fn first_install(
        name: &str,
        resource_pack: bool,
        archive: bool,
    ) -> (Result<Installed, String>, String, bool, usize) {
        let dir = scratch(name);
        let overrides = [OPTIONS[0], ("resourcepacks/Cozy Look.zip", "zip")];
        let index = registry_with(&dir, "1.0.0", true, "", &overrides);
        let packs = dir.join("horizon-packs");
        let home = home(&packs.join("cozy"));
        fs::create_dir_all(&home).unwrap();
        fs::write(home.join("options.txt"), "the player's").unwrap();
        let pack = home.join("resourcepacks/Cozy Look.zip");
        if resource_pack {
            fs::create_dir_all(&pack).unwrap();
        }
        if archive {
            fs::create_dir_all(packs.join("cozy/cozy-1.0.0.hpack")).unwrap();
        }
        let result = install_in(&index, &Files::LOCAL, "cozy", &packs, &|_, _| {});
        let options =
            fs::read_to_string(home.join("options.txt")).unwrap_or_else(|e| format!("({e})"));
        let left = fs::read_dir(packs.join("cozy"))
            .unwrap()
            .filter(|e| e.as_ref().unwrap().file_name() != "home")
            .count();
        let added = pack.is_file();
        fs::remove_dir_all(&dir).unwrap();
        (result, options, added, left)
    }

    /// A first install into a profile with the player's `options.txt` succeeds, and the pack's
    /// `options.txt` replaces theirs, as it always did.
    #[test]
    fn a_first_install_puts_the_packs_settings_over_the_players() {
        let (result, options, added, left) = first_install("first-ok", false, false);
        result.unwrap();
        assert!(added);
        assert_eq!(options, OPTIONS[0].1);
        assert_eq!(left, 2, "the archive and the record, nothing staged");
    }

    /// A first install that fails partway, before all the pack's overrides are in, gives the player
    /// their own `options.txt` back.
    #[test]
    fn a_first_install_that_fails_partway_puts_the_players_settings_back() {
        let (result, options, _, left) = first_install("first-partway", true, false);
        assert!(result.is_err());
        assert_eq!(options, "the player's");
        assert_eq!(left, 0, "nothing staged left");
    }

    /// A first install that fails once the pack's overrides are in gives the player their own
    /// `options.txt` back and takes out what it added.
    #[test]
    fn a_first_install_that_fails_late_puts_the_players_settings_back() {
        let (result, options, added, left) = first_install("first-late", false, true);
        assert!(result.is_err());
        assert_eq!(options, "the player's");
        assert!(!added, "what it added went again");
        assert_eq!(left, 1, "the folder in the archive's way, nothing staged");
    }

    /// A file of the player's that can't be put back stays in the overrides' folder under its own
    /// path, and the error names that folder. The others are put back.
    #[test]
    fn a_file_that_cant_be_put_back_stays_kept_and_named() {
        let dir = scratch("kept");
        let overrides = [OPTIONS[0], ("resourcepacks/Cozy Look.zip", "zip")];
        let _ = registry_with(&dir, "1.0.0", true, "", &overrides);
        let path = dir.join("cozy-1.0.0.hpack");
        let work = dir.join("cozy");
        let home = home(&work);
        fs::create_dir_all(home.join("resourcepacks")).unwrap();
        fs::write(home.join("options.txt"), "the player's").unwrap();
        fs::write(home.join("resourcepacks/Cozy Look.zip"), "the player's too").unwrap();
        let put = Overrides::put_in(&path, &Modpack::read(&path).unwrap(), &work, &home).unwrap();
        fs::remove_file(home.join("options.txt")).unwrap();
        fs::create_dir_all(home.join("options.txt/in the way")).unwrap();
        let error = put.undo("failed".into());
        let stage = fs::read_dir(&work).unwrap().flatten();
        let stage = stage
            .map(|e| e.path())
            .find(|p| {
                p.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with(".overrides-")
            })
            .unwrap();
        let kept = stage.join("old");
        assert!(error.starts_with("failed"), "{error}");
        assert!(error.contains(&kept.display().to_string()), "{error}");
        assert_eq!(
            fs::read_to_string(kept.join("options.txt")).unwrap(),
            "the player's"
        );
        assert_eq!(
            fs::read_to_string(home.join("resourcepacks/Cozy Look.zip")).unwrap(),
            "the player's too"
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn rollback_keeps_edits_made_before_a_later_override_fails() {
        let dir = scratch("edited-during-install");
        let packs = dir.join("horizon-packs");
        let home = home(&packs.join("cozy"));
        let config = "config/coords_hud.toml";
        let data = "horizon-mod-data/coords_hud/tables.json";
        let untouched = "horizon-mod-data/coords_hud/untouched.json";
        let files = [
            (config, "default"),
            (data, "default"),
            (untouched, "default"),
            OPTIONS[0],
            ("resourcepacks/late.zip", "zip"),
        ];
        let index = registry_with(&dir, "1.0.0", true, "", &files);
        let edit = home.clone();
        on_move(move |step, path| {
            if step == "absent" && path.ends_with("late.zip") {
                fs::write(edit.join(config), "my config")?;
                fs::write(edit.join(data), "my data")?;
                fs::write(edit.join("options.txt"), "my settings")?;
                return Err(std::io::Error::other("late failure"));
            }
            Ok(())
        });
        let result = install_in(&index, &Files::LOCAL, "cozy", &packs, &|_, _| {});
        MOVE_STEP.with(|hook| *hook.borrow_mut() = None);
        let error = result.unwrap_err();
        assert!(error.contains("late failure"), "{error}");
        assert!(
            error.contains(&home.join(config).display().to_string()),
            "{error}"
        );
        assert!(!error.contains(".overrides-"), "{error}");
        assert_eq!(fs::read_to_string(home.join(config)).unwrap(), "my config");
        assert_eq!(fs::read_to_string(home.join(data)).unwrap(), "my data");
        assert!(!home.join(untouched).exists(), "what it added went again");
        assert_eq!(
            fs::read_to_string(home.join("options.txt")).unwrap(),
            "my settings"
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    /// Sets this thread's [`MOVE_STEP`] hook.
    fn on_move(hook: impl FnMut(&str, &Path) -> std::io::Result<()> + 'static) {
        MOVE_STEP.with(|h| *h.borrow_mut() = Some(Box::new(hook)));
    }

    /// Profile A's first install pauses once it found its resource pack absent, while profile B
    /// installs into the same folder (with `link`, B's own `resourcepacks/` links to A's). B waits
    /// for A's lock on the folder. A's move then puts its file in but fails to remove its source,
    /// and A's rollback takes that file out again. Only then does B put its own in, which stays.
    fn installs_into_one_folder_take_turns(name: &str, link: bool) {
        let dir = scratch(name);
        let pack = |at: &str, text: &str| {
            let folder = dir.join(at);
            fs::create_dir_all(folder.join("cozy")).unwrap();
            let overrides = [("resourcepacks/Cozy Look.zip", text)];
            let _ = registry_with(&folder, "1.0.0", true, "", &overrides);
            (folder.join("cozy-1.0.0.hpack"), folder.join("cozy"))
        };
        let ((path_a, work_a), (path_b, work_b)) = (pack("a", "A's"), pack("b", "B's"));
        let home_a = home(&work_a);
        fs::create_dir_all(home_a.join("resourcepacks")).unwrap();
        let home_b = match link {
            true => home(&work_b),
            false => home_a.clone(),
        };
        #[cfg(unix)]
        if link {
            fs::create_dir_all(&home_b).unwrap();
            std::os::unix::fs::symlink(home_a.join("resourcepacks"), home_b.join("resourcepacks"))
                .unwrap();
        }
        let shared = home_a.join("resourcepacks/Cozy Look.zip");
        std::thread::scope(|s| {
            let (found, absent) = std::sync::mpsc::channel();
            let (go, wait) = std::sync::mpsc::channel::<()>();
            let a = s.spawn(move || {
                on_move(move |at, _| match at {
                    "absent" => {
                        found.send(()).unwrap();
                        wait.recv().unwrap();
                        Ok(())
                    }
                    "rename" => Err(std::io::ErrorKind::CrossesDevices.into()),
                    "remove" => Err(std::io::Error::other("remove")),
                    _ => Ok(()),
                });
                let pack = Modpack::read(&path_a).unwrap();
                Overrides::put_in(&path_a, &pack, &work_a, &home_a).err()
            });
            absent.recv().unwrap();
            let (finished, b_finished) = std::sync::mpsc::channel();
            let b = s.spawn(move || {
                let pack = Modpack::read(&path_b).unwrap();
                let put = Overrides::put_in(&path_b, &pack, &work_b, &home_b);
                finished.send(()).unwrap();
                put.map(Overrides::done)
            });
            let waited = b_finished.recv_timeout(std::time::Duration::from_millis(500));
            assert!(waited.is_err(), "B didn't wait for A's lock");
            go.send(()).unwrap();
            assert!(a.join().unwrap().is_some(), "A's move failed");
            b.join().unwrap().unwrap();
        });
        assert_eq!(fs::read_to_string(&shared).unwrap(), "B's");
        fs::remove_dir_all(&dir).unwrap();
    }

    /// Two installs into one profile's `resourcepacks/` take turns.
    #[test]
    fn installs_into_one_folder_take_turns_and_keep_each_others_files() {
        installs_into_one_folder_take_turns("turns", false);
    }

    /// A profile whose `resourcepacks/` links to another's takes the same lock.
    #[cfg(unix)]
    #[test]
    fn a_profile_linking_the_folder_takes_the_same_lock() {
        installs_into_one_folder_take_turns("turns-linked", true);
    }

    /// An override moved to another drive where nothing was, whose copy fails partway (a full
    /// drive) or whose source can't be removed once it is in: the install fails and leaves
    /// nothing there, and the player's `options.txt` is theirs again.
    #[test]
    fn a_failed_move_to_another_drive_leaves_nothing_behind() {
        for step in ["copy", "remove"] {
            let dir = scratch(&format!("across-{step}"));
            let overrides = [OPTIONS[0], ("resourcepacks/Cozy Look.zip", "zip")];
            let _ = registry_with(&dir, "1.0.0", true, "", &overrides);
            let path = dir.join("cozy-1.0.0.hpack");
            let work = dir.join("cozy");
            let home = home(&work);
            fs::create_dir_all(&home).unwrap();
            fs::write(home.join("options.txt"), "the player's").unwrap();
            on_move(move |at, to| match at {
                _ if !to.ends_with("Cozy Look.zip") => Ok(()),
                "rename" => Err(std::io::ErrorKind::CrossesDevices.into()),
                _ if at == step => Err(std::io::Error::other(step)),
                _ => Ok(()),
            });
            let put = Overrides::put_in(&path, &Modpack::read(&path).unwrap(), &work, &home);
            MOVE_STEP.with(|hook| *hook.borrow_mut() = None);
            let error = put.err().expect("the install fails");
            assert!(
                error.ends_with(&format!("Cozy Look.zip: {step}")),
                "{error}"
            );
            let left: Vec<_> = fs::read_dir(home.join("resourcepacks"))
                .unwrap()
                .map(|e| e.unwrap().file_name())
                .collect();
            assert!(left.is_empty(), "{step}: {left:?} left");
            let options = fs::read_to_string(home.join("options.txt")).unwrap();
            assert_eq!(options, "the player's");
            fs::remove_dir_all(&dir).unwrap();
        }
    }

    /// Two first installs of one pack at once: the second waits for the first, then finds its
    /// record and updates the pack, so the settings the player changed meanwhile stay.
    #[test]
    fn a_second_install_waits_for_the_first_and_updates_it() {
        let dir = scratch("two-installs");
        let index = registry(&dir, true, "");
        let packs = dir.join("horizon-packs");
        let options = home(&packs.join("cozy")).join("options.txt");
        let (index, packs, options) = (&index, &packs, &options);
        std::thread::scope(|s| {
            let (fetching, at_fetch) = std::sync::mpsc::channel();
            let (go, wait) = std::sync::mpsc::channel::<()>();
            let first = s.spawn(move || {
                let once = std::sync::Once::new();
                install_in(index, &Files::LOCAL, "cozy", packs, &|_, _| {
                    once.call_once(|| {
                        fetching.send(()).unwrap();
                        wait.recv().unwrap();
                    })
                })
            });
            at_fetch.recv().unwrap();
            let (started, at_start) = std::sync::mpsc::channel();
            let second = s.spawn(move || {
                let once = std::sync::Once::new();
                install_in(index, &Files::LOCAL, "cozy", packs, &|_, _| {
                    once.call_once(|| {
                        fs::create_dir_all(options.parent().unwrap()).unwrap();
                        fs::write(options, "the player's change").unwrap();
                        started.send(()).unwrap();
                    })
                })
            });
            assert!(
                at_start
                    .recv_timeout(std::time::Duration::from_millis(500))
                    .is_err(),
                "the second install ran while the first did"
            );
            go.send(()).unwrap();
            first.join().unwrap().unwrap();
            second.join().unwrap().unwrap();
        });
        assert_eq!(fs::read_to_string(options).unwrap(), "the player's change");
        fs::remove_dir_all(&dir).unwrap();
    }

    /// The overrides go into a folder the profile links to another drive (`/dev/shm`, a tmpfs),
    /// where a rename can't reach: a failed first install puts the player's file there back,
    /// and the next one puts the pack's in.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_first_install_reaches_a_folder_on_another_drive() {
        use std::os::unix::fs::MetadataExt;
        let dir = scratch("other-drive");
        let device = |path: &Path| fs::metadata(path).unwrap().dev();
        let other = tempfile::tempdir_in("/dev/shm");
        let Some(other) = other.ok().filter(|o| device(o.path()) != device(&dir)) else {
            eprintln!("skipped: no /dev/shm on a drive of its own");
            return;
        };
        let overrides = [OPTIONS[0], ("resourcepacks/Cozy Look.zip", "zip")];
        let index = registry_with(&dir, "1.0.0", true, "", &overrides);
        let packs = dir.join("horizon-packs");
        let home = home(&packs.join("cozy"));
        fs::create_dir_all(&home).unwrap();
        std::os::unix::fs::symlink(other.path(), home.join("resourcepacks")).unwrap();
        let pack = other.path().join("Cozy Look.zip");
        fs::write(&pack, "the player's").unwrap();
        let in_the_way = packs.join("cozy/cozy-1.0.0.hpack");
        fs::create_dir_all(&in_the_way).unwrap();
        install_in(&index, &Files::LOCAL, "cozy", &packs, &|_, _| {}).unwrap_err();
        assert_eq!(fs::read_to_string(&pack).unwrap(), "the player's");
        fs::remove_dir(&in_the_way).unwrap();
        install_in(&index, &Files::LOCAL, "cozy", &packs, &|_, _| {}).unwrap();
        assert_eq!(fs::read_to_string(&pack).unwrap(), "zip");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_pack_with_a_taken_down_mod_installs_nothing() {
        let dir = scratch("revoked");
        let index = registry(
            &dir,
            true,
            r#", "revoked": [{"id": "coords_hud", "reason": "Test."}]"#,
        );
        let packs = dir.join("horizon-packs");
        let e = install_in(&index, &Files::LOCAL, "cozy", &packs, &|_, _| {}).unwrap_err();
        assert!(
            e.contains("Coordinates HUD") && e.contains("Taken down: Test."),
            "{e}"
        );
        assert!(!packs.join("cozy").exists(), "nothing left behind");
        fs::remove_dir_all(&dir).unwrap();
    }

    /// A local registry whose one mod is a native mod the pack turns on: `sneaky`, a native
    /// bundle built here, in the `cozy` pack at the index's own SHA-256.
    fn native_registry(dir: &Path) -> Index {
        let hmod = dir.join("sneaky-0.1.0.hmod");
        let mut zip = zip::ZipWriter::new(fs::File::create(&hmod).unwrap());
        let o = zip::write::SimpleFileOptions::default();
        zip.start_file("horizon-mod.toml", o).unwrap();
        write!(
            zip,
            "id = \"sneaky\"\nname = \"Sneaky\"\nversion = \"0.1.0\"\napi = \"0.2\"\n\
             capabilities = [\"registries\"]\n\
             [native]\ngame = \"{GAME}\"\nhorizon = \"{}\"\nmixins = \"{}\"\n",
            "a".repeat(40),
            "b".repeat(40)
        )
        .unwrap();
        zip.start_file("Cargo.toml", o).unwrap();
        zip.write_all(
            b"[package]\nname = \"sneaky\"\nversion = \"0.1.0\"\n[dependencies]\nhorizon-client = \"0.1\"\n",
        )
        .unwrap();
        zip.start_file("src/lib.rs", o).unwrap();
        zip.write_all(b"fn hook() {}\n").unwrap();
        zip.finish().unwrap();
        let hmod_sha = idx::sha256_file(&hmod).unwrap();
        let hpack = dir.join("cozy-1.0.0.hpack");
        let mut zip = zip::ZipWriter::new(fs::File::create(&hpack).unwrap());
        zip.start_file("horizon-modpack.toml", o).unwrap();
        write!(
            zip,
            "format = 1\nid = \"cozy\"\nname = \"Cozy\"\nversion = \"1.0.0\"\ngame = \"{GAME}\"\n\
             [[mods]]\nid = \"sneaky\"\nversion = \"0.1.0\"\nsha256 = \"{hmod_sha}\"\non = true\n"
        )
        .unwrap();
        zip.finish().unwrap();
        let size = |p: &Path| fs::metadata(p).unwrap().len();
        let url = |p: &Path| {
            let path = p.display().to_string().replace('\\', "/");
            if path.starts_with('/') {
                path
            } else {
                format!("/{path}")
            }
        };
        let file = |p: &Path, name: &str, sha: &str| {
            serde_json::json!({
                "name": name, "url": format!("file://{}", url(p)), "size": size(p), "sha256": sha,
            })
        };
        let text = serde_json::json!({
            "schema": 1,
            "projects": [
                {"id": "sneaky", "kind": "native-mod", "name": "Sneaky", "summary": "", "license": "MIT",
                 "source": "https://x.test", "versions": [{"version": "0.1.0",
                 "api": format!("native-1/{}/{}", "a".repeat(40), "b".repeat(40)),
                 "game": GAME,
                 "file": file(&hmod, "sneaky-0.1.0.hmod", &hmod_sha)}]},
                {"id": "cozy", "kind": "modpack", "name": "Cozy", "summary": "", "license": "MIT",
                 "source": "https://x.test", "versions": [{"version": "1.0.0", "api": "1", "game": GAME,
                 "requires": [{"id": "sneaky", "version": "0.1.0", "sha256": hmod_sha}],
                 "file": file(&hpack, "cozy-1.0.0.hpack", &idx::sha256_file(&hpack).unwrap())}]},
            ],
        })
        .to_string();
        Index::parse_local(&text).unwrap()
    }

    /// A pack turns its mods on — but a native mod the player never consented to as it now
    /// stands installs off, named in the record, rather than on under an earlier global
    /// grant: allowing it asks by name at its build. A mod the pack itself turns off is
    /// not held off; it is simply off.
    #[test]
    fn a_pack_leaves_an_unconsented_native_mod_off() {
        let dir = scratch("native-held-off");
        let index = native_registry(&dir);
        let packs = dir.join("horizon-packs");
        let pack = install_in(&index, &Files::LOCAL, "cozy", &packs, &|_, _| {}).unwrap();
        assert_eq!(pack.mods, ["sneaky 0.1.0"]);
        assert_eq!(pack.held_off, ["Sneaky"]);
        let home = home(&pack.work);
        assert!(
            home.join("horizon-native-mods/sneaky.hmod").is_file(),
            "the signed-index-checked file installed"
        );
        assert!(
            !java::is_enabled(&home, "sneaky"),
            "never consented to: off, not on under the pack's word"
        );
        // The record on disk says the same.
        assert_eq!(read_record(&pack.work).unwrap().held_off, ["Sneaky"]);
        fs::remove_dir_all(&dir).unwrap();
    }

    /// A pack that pins a shader pack made for another shader API fails as a whole, and the
    /// pinned pack isn't downloaded (#17245).
    #[test]
    #[ignore = "daily"]
    fn a_pack_pinning_a_shader_pack_for_another_shader_api_installs_nothing() {
        let dir = scratch("shader-api");
        let mut index = registry(&dir, true, "");
        let pinned = index
            .projects
            .iter_mut()
            .find(|p| p.id == "coords_hud")
            .unwrap();
        pinned.kind = idx::Kind::Shader;
        pinned.versions[0].api = "0.1".into();
        let packs = dir.join("horizon-packs");
        let fetched = std::sync::Mutex::new(Vec::new());
        let install = || {
            install_in(&index, &Files::LOCAL, "cozy", &packs, &|line, _| {
                fetched.lock().unwrap().push(line.to_owned())
            })
        };
        let e = crate::game_shader_api::tests::with_game(&["0.2"], install).unwrap_err();
        assert_eq!(
            e,
            "Coordinates HUD needs shader API 0.1; this Horizon serves 0.2."
        );
        assert!(
            fetched
                .lock()
                .unwrap()
                .iter()
                .all(|l| l.starts_with("Cozy ")),
            "only the pack's own file was downloaded"
        );
        assert!(!packs.join("cozy").exists(), "nothing left behind");
        fs::remove_dir_all(&dir).unwrap();
    }
}
