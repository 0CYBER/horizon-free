//! Server runtime setup and prepared game-file validation.

use super::{complete, copy_dir, copy_release, point, runtime_root, staging, Problem, PROGRAM};
use crate::backend;
use crate::i18n::trf;
use serde_json::Value;
use std::fs;
use std::path::{Component, Path, PathBuf};

/// Where `horizon-server` finds the game files: the folder install.sh keeps across updates.
pub fn game_files(root: &Path, game_version: &str) -> PathBuf {
    root.join("game-files/horizon-client").join(game_version)
}

/// Whether `value` is a single safe path component (no separators, `.`, or `..`).
fn is_safe_segment(value: &str) -> bool {
    if value.is_empty() || value.contains(['/', '\\']) {
        return false;
    }
    let mut components = Path::new(value).components();
    matches!(components.next(), Some(Component::Normal(_))) && components.next().is_none()
}

/// Reads and validates `minecraft.version` from `dir/research-lock.json`.
/// Returns `Ok(None)` when `research-lock.json` is absent.
fn read_validated_game_version(dir: &Path) -> Result<Option<String>, String> {
    let lock_path = dir.join("research-lock.json");
    let raw = match fs::read_to_string(&lock_path) {
        Ok(raw) => raw,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            return Err(trf(
                "Invalid research-lock.json in {path}: {error}",
                &[
                    ("path", &lock_path.display().to_string()),
                    ("error", &e.to_string()),
                ],
            ));
        }
    };
    let parsed: Value = serde_json::from_str(&raw).map_err(|_| {
        trf(
            "Invalid research-lock.json in {path}: expected a valid Minecraft version.",
            &[("path", &lock_path.display().to_string())],
        )
    })?;
    let Some(version) = parsed["minecraft"]["version"].as_str() else {
        return Err(trf(
            "Invalid research-lock.json in {path}: expected a valid Minecraft version.",
            &[("path", &lock_path.display().to_string())],
        ));
    };
    if !is_safe_segment(version) {
        return Err(trf(
            "Invalid research-lock.json in {path}: expected a valid Minecraft version.",
            &[("path", &lock_path.display().to_string())],
        ));
    }
    Ok(Some(version.to_owned()))
}

/// The validated Minecraft version for `dir`, defaulting to `VANILLA_VERSION` when no
/// `research-lock.json` exists.
pub(super) fn validated_game_version(dir: &Path) -> Result<String, String> {
    Ok(read_validated_game_version(dir)?
        .unwrap_or_else(|| horizon_platform::version::VANILLA_VERSION.to_owned()))
}

/// The validated Minecraft version for hosting `version` with prepared resources from `source`.
fn hosting_game_version(version: &Path, source: &Path) -> Result<String, String> {
    let version_mc = read_validated_game_version(version)?;
    let source_mc = if source == version {
        None
    } else {
        read_validated_game_version(source)?
    };
    match (version_mc, source_mc) {
        (Some(v), Some(s)) if v != s => Err(trf(
            "Invalid research-lock.json: version targets Minecraft {version}, but its base targets {base}.",
            &[("version", &v), ("base", &s)],
        )),
        (Some(v), _) => Ok(v),
        (None, Some(s)) => Ok(s),
        (None, None) => Ok(horizon_platform::version::VANILLA_VERSION.to_owned()),
    }
}

/// Resolves and validates the folder holding prepared game files for `tag`.
/// For native builds, validates `base` in `native-mods.json` and verifies that it resolves
/// to an installed directory inside `versions`.
fn resolve_resource_source(versions: &Path, tag: &str) -> Result<PathBuf, String> {
    if !is_safe_segment(tag) {
        return Err(trf("Invalid Horizon version {tag}.", &[("tag", tag)]));
    }
    let version = versions.join(tag);
    if !crate::native_mods::is_native(tag) && !version.join("native-mods.json").is_file() {
        return Ok(version);
    }
    let about = crate::native_mods::about_in(&version).ok_or_else(|| {
        trf(
            "Native build {version} has a missing or invalid native-mods.json record. Rebuild it from an installed Horizon version.",
            &[("version", tag)],
        )
    })?;
    if !is_safe_segment(&about.base) || crate::native_mods::is_native(&about.base) {
        return Err(trf(
            "Native build {version} has an invalid base version {base} in native-mods.json.",
            &[("version", tag), ("base", &about.base)],
        ));
    }
    let base_dir = versions.join(&about.base);
    if base_dir.symlink_metadata().is_err() {
        return Err(trf(
            "This native build needs its base version {base}; reinstall it.",
            &[("base", &about.base)],
        ));
    }
    let canonical_versions =
        fs::canonicalize(versions).map_err(|e| format!("{}: {e}", versions.display()))?;
    let canonical_base = match fs::canonicalize(&base_dir) {
        Ok(path) => path,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(trf(
                "This native build needs its base version {base}; reinstall it.",
                &[("base", &about.base)],
            ));
        }
        Err(e) => return Err(format!("{}: {e}", base_dir.display())),
    };
    if !canonical_base.starts_with(&canonical_versions) || canonical_base == canonical_versions {
        return Err(trf(
            "Native build {version} points to a base folder outside versions/ ({base}).",
            &[("version", tag), ("base", &about.base)],
        ));
    }
    if !canonical_base.is_dir() || !canonical_base.join(backend::COMPLETE).is_file() {
        return Err(trf(
            "This native build needs its base version {base}; reinstall it.",
            &[("base", &about.base)],
        ));
    }
    Ok(canonical_base)
}

/// Validates that `tag` in `versions` can host and returns its verified resource-source folder
/// and validated Minecraft version.
fn validate_host_source(versions: &Path, tag: &str) -> Result<(PathBuf, String), Problem> {
    if !is_safe_segment(tag) {
        return Err(Problem::plain(trf(
            "Invalid Horizon version {tag}.",
            &[("tag", tag)],
        )));
    }
    let version = versions.join(tag);
    if !version.join(PROGRAM).is_file() {
        return Err(Problem::plain(trf(
            "Horizon {tag} has no server program. Install a newer version on the Versions page.",
            &[("tag", tag)],
        )));
    }
    let source = resolve_resource_source(versions, tag).map_err(Problem::plain)?;
    let game_version = hosting_game_version(&version, &source).map_err(Problem::plain)?;
    let source_tag = source
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| {
            Problem::plain(trf(
                "{tag}: the prepared resource source has no version name",
                &[("tag", tag)],
            ))
        })?;
    backend::complete_reports_in(versions, source_tag);
    if !backend::prepared_at(&source.join(".local/horizon-client").join(&game_version)) {
        return Err(Problem::prepare(tag, trf(
            "Horizon {tag} isn't prepared yet: press Prepare on the Play page (it uses your own Minecraft {version})",
            &[("tag", tag), ("version", &game_version)],
        )));
    }
    Ok((source, game_version))
}

/// Whether the servers' game files are there.
pub fn game_files_ready() -> bool {
    game_files_ready_in(&runtime_root())
}

pub(crate) fn game_files_ready_in(root: &Path) -> bool {
    let current = root.join("current");
    let Ok(game_version) = validated_game_version(&current) else {
        return false;
    };
    game_files(root, &game_version)
        .join("horizon-resources.json")
        .is_file()
}

/// Whether an installed version can host: it ships `horizon-server` and is prepared.
pub fn can_host(tag: &str) -> Result<(), String> {
    validate_host_source(&backend::versions_dir(), tag)
        .map(|_| ())
        .map_err(|error| error.message)
}

/// Sets up the servers' programs from the installed version `tag` (if none are yet) and copies its
/// prepared game files for them. Safe to run again: it only refreshes the game files.
pub fn set_up(tag: &str) -> Result<(), Problem> {
    let versions = backend::versions_dir();
    let (source, game_version) = validate_host_source(&versions, tag)?;
    // The data generator's reports the game reads at run time, as Play checks them.
    backend::ready(tag).map_err(|error| match error {
        backend::NotReady::Unprepared(_) => Problem::prepare(tag, error.into()),
        backend::NotReady::Reinstall(message) => Problem::plain(message),
    })?;
    set_up_with_resources_in(
        &runtime_root(),
        &versions.join(tag),
        &source,
        tag,
        &game_version,
    )
    .map_err(Problem::plain)
}

/// [`set_up`] with its runtime and versions folders given (for tests).
#[cfg(test)]
pub(crate) fn set_up_from_versions(root: &Path, versions: &Path, tag: &str) -> Result<(), String> {
    let (source, game_version) =
        validate_host_source(versions, tag).map_err(|error| error.message)?;
    set_up_with_resources_in(root, &versions.join(tag), &source, tag, &game_version)
}

/// [`set_up`] with its folders given (for tests).
pub fn set_up_in(root: &Path, version: &Path, tag: &str, game_version: &str) -> Result<(), String> {
    set_up_with_resources_in(root, version, version, tag, game_version)
}

/// How long [`rename_folder`] waits before each new try, in milliseconds: about 16 s in all.
#[cfg(windows)]
const BUSY_WAITS_MS: [u64; 9] = [100, 200, 400, 800, 1600, 3200, 3200, 3200, 3200];

/// Renames a folder, waiting out another process that holds a file in it. Windows refuses to rename
/// a folder while anything inside is open, and a scanner or indexer can hold files just copied for
/// a while: a release's 3,435 files kept one from being renamed for up to 1.6 s.
pub(super) fn rename_folder(from: &Path, to: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    return retry_busy(&BUSY_WAITS_MS, || fs::rename(from, to));
    #[cfg(not(windows))]
    fs::rename(from, to)
}

/// `attempt`, made again after each of `waits_ms` while Windows refuses it with access denied (OS
/// error 5) or a sharing violation (OS error 32). Once the waits are spent, the refusal is the
/// error; any other error is returned at once.
#[cfg(windows)]
pub(super) fn retry_busy(
    waits_ms: &[u64],
    mut attempt: impl FnMut() -> std::io::Result<()>,
) -> std::io::Result<()> {
    let mut waits = waits_ms.iter();
    loop {
        match attempt() {
            Err(error) if matches!(error.raw_os_error(), Some(5 | 32)) => match waits.next() {
                Some(&ms) => std::thread::sleep(std::time::Duration::from_millis(ms)),
                None => return Err(error),
            },
            done => return done,
        }
    }
}

fn set_up_with_resources_in(
    root: &Path,
    version: &Path,
    resource_version: &Path,
    tag: &str,
    game_version: &str,
) -> Result<(), String> {
    let releases = root.join("releases");
    fs::create_dir_all(&releases).map_err(|e| format!("{}: {e}", releases.display()))?;
    let release = releases.join(tag);
    let had_current = root.join("current").exists();
    if !had_current {
        if !release.join(PROGRAM).is_file() {
            let scratch = releases.join(format!(".{tag}.copying"));
            let _ = fs::remove_dir_all(&scratch);
            copy_release(version, &scratch).map_err(|e| format!("copying {tag}: {e}"))?;
            if !scratch.join("research-lock.json").is_file()
                && resource_version.join("research-lock.json").is_file()
            {
                fs::copy(
                    resource_version.join("research-lock.json"),
                    scratch.join("research-lock.json"),
                )
                .map_err(|e| format!("copying {tag}: {e}"))?;
            }
            let _ = fs::remove_dir_all(&release);
            rename_folder(&scratch, &release).map_err(|e| e.to_string())?;
        }
        let local = release.join(".local");
        fs::create_dir_all(&local).map_err(|e| e.to_string())?;
        let link = local.join("horizon-client");
        if link.symlink_metadata().is_err() {
            fs::create_dir_all(root.join("game-files/horizon-client"))
                .map_err(|e| e.to_string())?;
            point(&link, &root.join("game-files/horizon-client")).map_err(|e| e.to_string())?;
        }
        point(&root.join("current"), &release).map_err(|e| e.to_string())?;
    }
    // A refresh keeps the programs already set up, so it can only refresh the game files for the
    // Minecraft version those programs run: copying another version's files would leave the
    // runtime not ready while reporting success.
    if had_current {
        let current_version = validated_game_version(&root.join("current"))?;
        if current_version != game_version {
            return Err(trf(
                "Server programs are already set up for Minecraft {current}; Horizon {tag} uses Minecraft {version}. Choose a Horizon version for Minecraft {current} to refresh the game files.",
                &[
                    ("current", &current_version),
                    ("tag", tag),
                    ("version", game_version),
                ],
            ));
        }
    }
    // The game leases the folder it is started from and opens its completion marker there. A copy
    // of a release is an installation, as install.sh lays one out, so it needs the marker too.
    let running = fs::canonicalize(root.join("current")).unwrap_or(release);
    complete(&running)?;
    // The game files: a copy (preparing again rewrites files in place), swapped in whole.
    let from = resource_version
        .join(".local/horizon-client")
        .join(game_version);
    let to = game_files(root, game_version);
    let fresh = staging(&to, "copying");
    let _ = fs::remove_dir_all(&fresh);
    copy_dir(&from, &fresh).map_err(|e| format!("copying the game files: {e}"))?;
    let old = staging(&to, "old");
    let _ = fs::remove_dir_all(&old);
    let had_old = to.exists();
    if had_old {
        rename_folder(&to, &old).map_err(|e| e.to_string())?;
    }
    if let Err(e) = rename_folder(&fresh, &to) {
        // Put the previous files back rather than stranding the server without any.
        if had_old && rename_folder(&old, &to).is_err() {
            return Err(trf(
                "{error} (the previous game files are in {path})",
                &[
                    ("error", &e.to_string()),
                    ("path", &old.display().to_string()),
                ],
            ));
        }
        return Err(e.to_string());
    }
    let _ = fs::remove_dir_all(&old);
    Ok(())
}

#[test]
fn setup_offers_prepare_only_for_missing_game_files() {
    let versions = tempfile::tempdir().unwrap();
    let tag = "v0.3.3-prepared";
    let version = versions.path().join(tag);
    fs::create_dir(&version).unwrap();
    let problem = || validate_host_source(versions.path(), tag).unwrap_err();

    // The tag in the missing-program message must not trigger the Prepare action.
    assert_eq!(problem().fix, None);
    fs::write(version.join(PROGRAM), "server").unwrap();
    assert_eq!(
        problem().fix,
        Some(super::Fix::Prepare(Some(tag.to_string())))
    );
}
