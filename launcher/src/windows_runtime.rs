//! Keep the game's Windows executable path stable across installed versions.
//! A slot belongs to one game home; its lock is held until the child exits.
use sha2::{Digest, Sha256};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::{fs, io, io::Read, path::Path, process::Command};

use crate::run_leases::SOURCE;
pub(crate) const SLOT: &str = "HORIZON_WINDOWS_RUNTIME_SLOT";

pub(crate) struct Guard {
    _slot: fs::File,
    _source: fs::File,
}

fn value<'a>(cmd: &'a Command, key: &str) -> Option<&'a std::ffi::OsStr> {
    cmd.get_envs().find(|(k, _)| *k == key).and_then(|(_, v)| v)
}

/// Called before adding a pre-launch command or wrapper, after applying the instance.
pub(crate) fn redirect(cmd: Command) -> Command {
    redirect_in(cmd, &crate::backend::data_dir().join("run"))
}

fn redirect_in(cmd: Command, root: &Path) -> Command {
    if value(&cmd, SOURCE).is_none() || value(&cmd, SLOT).is_some() {
        return cmd;
    }
    let home = value(&cmd, "HORIZON_HOME")
        .map(Path::new)
        .or(cmd.get_current_dir())
        .expect("the game command has a home");
    let home = fs::canonicalize(home).unwrap_or_else(|_| home.to_path_buf());
    let key = format!("{:x}", Sha256::digest(home.as_os_str().as_encoded_bytes()));
    let slot = root.join(key);
    let mut out = Command::new(slot.join("game").join(crate::backend::CLIENT));
    out.args(cmd.get_args());
    if let Some(dir) = cmd.get_current_dir() {
        out.current_dir(dir);
    }
    for (key, value) in cmd.get_envs() {
        match value {
            Some(value) => out.env(key, value),
            None => out.env_remove(key),
        };
    }
    out.env(SLOT, slot);
    out
}

/// Prepare under an exclusive lock. Never fall back to a version-specific executable:
/// a locked or incomplete slot is an error, rather than another firewall identity.
pub(crate) fn prepare(cmd: &Command) -> io::Result<Option<Guard>> {
    prepare_in(cmd, &crate::backend::data_dir().join("run"))
}

fn prepare_in(cmd: &Command, root: &Path) -> io::Result<Option<Guard>> {
    let (Some(source), Some(slot)) = (value(cmd, SOURCE), value(cmd, SLOT)) else {
        return Ok(None);
    };
    let slot = Path::new(slot);
    let valid_key = slot
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.len() == 64 && n.bytes().all(|b| b.is_ascii_hexdigit()));
    if slot.parent() != Some(root) || !valid_key {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    stage(Path::new(source), slot).map(Some)
}

/// Shared claims on the units the staged game leases when it starts. It runs with no holder
/// and only locks units already registered, so the slot, its parents and the game folder
/// (new with the slot) must be registered by the launcher first, and held while it runs.
pub(crate) fn leases(
    cmd: &Command,
) -> Result<Vec<crate::run_leases::Claim>, crate::native_cache::Error> {
    let Some(slot) = value(cmd, SLOT) else {
        return Ok(Vec::new());
    };
    let game = Path::new(slot).join("game").join(crate::backend::CLIENT);
    crate::run_leases::game_units(cmd, &game)
}

fn plain_directory(path: &Path) -> io::Result<()> {
    fs::create_dir_all(path)?;
    // A replaced runtime slot or game folder must never redirect cleanup to player data.
    if fs::symlink_metadata(path)?.file_attributes() & 0x400 != 0 {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(())
}

const ERROR_SHARING_VIOLATION: i32 = 32;

/// The run folder is this instance's alone, and something still uses it.
fn still_running() -> io::Error {
    io::Error::new(
        io::ErrorKind::ResourceBusy,
        crate::i18n::tr("this instance is still running, or another Horizon launcher is using it. Close the game and any other launcher, then press Play again."),
    )
}

/// Rewriting the client can trigger a fresh Windows scan at process creation. Compare
/// the actual bytes: a rebuild or a damaged slot can have the same size and timestamp.
fn client_matches(mut source: &fs::File, path: &Path) -> io::Result<bool> {
    // Even on a cache hit, require write access before changing anything in the slot.
    // Windows refuses it while an orphaned game still executes this image.
    let mut staged = match fs::OpenOptions::new()
        .read(true)
        .write(true)
        .share_mode(1)
        .open(path)
    {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e),
    };
    let mut left = source.metadata()?.len();
    if staged.metadata()?.len() != left {
        return Ok(false);
    }
    // Reject early mismatches before allocating the buffers for the full scan.
    const PREFIX: usize = 16 * 1024;
    let first = left.min(PREFIX as u64) as usize;
    {
        let mut a = [0; PREFIX];
        let mut b = [0; PREFIX];
        source.read_exact(&mut a[..first])?;
        staged.read_exact(&mut b[..first])?;
        if a[..first] != b[..first] {
            return Ok(false);
        }
    }
    left -= first as u64;
    if left == 0 {
        return Ok(true);
    }

    // Finish the first chunk, then use full batches for the rest of the scan.
    const CHUNK: u64 = 256 * 1024;
    let capacity = left.min(CHUNK) as usize;
    let mut buffers = vec![0; 2 * capacity];
    let (a, b) = buffers.split_at_mut(capacity);
    let mut n = left.min(CHUNK - PREFIX as u64) as usize;
    while left != 0 {
        source.read_exact(&mut a[..n])?;
        staged.read_exact(&mut b[..n])?;
        if a[..n] != b[..n] {
            return Ok(false);
        }
        left -= n as u64;
        n = left.min(capacity as u64) as usize;
    }
    Ok(true)
}

fn stage(source: &Path, slot: &Path) -> io::Result<Guard> {
    plain_directory(slot)?;
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(slot.join("run.lock"))?;
    // Held from Play until that game ends, by the launcher that started it.
    lock.try_lock().map_err(|error| match error {
        fs::TryLockError::WouldBlock => still_running(),
        fs::TryLockError::Error(error) => error,
    })?;
    // Retain the original exe's protection against deletion/rebuild while playing.
    let source_file = fs::OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(source.join(crate::backend::CLIENT))?;
    let game = slot.join("game");
    plain_directory(&game)?;
    let client = game.join(crate::backend::CLIENT);
    let launch_error = |error: io::Error| match error.raw_os_error() {
        Some(ERROR_SHARING_VIOLATION) => still_running(),
        _ => error,
    };
    if !client_matches(&source_file, &client).map_err(launch_error)? {
        fs::copy(source.join(crate::backend::CLIENT), client).map_err(launch_error)?;
    }
    for entry in fs::read_dir(&game)? {
        let entry = entry?;
        if entry.file_name() == crate::backend::CLIENT {
            continue;
        }
        if entry.file_type()?.is_dir() {
            fs::remove_dir_all(entry.path())?;
        } else {
            fs::remove_file(entry.path())?;
        }
    }
    // Runtime files (DLLs, native-data and native-mods.json) stay beside the exe.
    // --resources still names the installed version's own resources.
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let name = entry.file_name();
        // A lease registry stays in the launcher's data folder: the game reads the nearest one
        // above it, and a copy in the slot would hide the one the launcher registered it in.
        // Windows folder names ignore case, so `Run-Leases` is that folder too.
        // The release also ships the preparer's inputs (xtask's ARCHIVED and exporters).
        // Prepare reads them in the version folder. Never stage thousands of tools on Play.
        if name.eq_ignore_ascii_case(crate::backend::CLIENT)
            || [".local", "run-leases", "run-records", "tools", "exporters"]
                .iter()
                .any(|excluded| name.eq_ignore_ascii_case(excluded))
        {
            continue;
        }
        let to = game.join(&name);
        if entry.file_type()?.is_dir() {
            // Keep any other contents of these directories, including third-party mods.
            let skip = if name.eq_ignore_ascii_case("mods") {
                Some(entry.path().join("horizon/src/test/java"))
            } else if name.eq_ignore_ascii_case("crates") {
                Some(entry.path().join("horizon-prepare"))
            } else {
                None
            };
            crate::backend::copy_dir_except(&entry.path(), &to, skip.as_deref())?;
        } else {
            fs::copy(entry.path(), to)?;
        }
    }
    fs::write(
        slot.join("source.json"),
        serde_json::to_vec(&fs::canonicalize(source)?)?,
    )?;
    Ok(Guard {
        _slot: lock,
        _source: source_file,
    })
}

pub(crate) fn in_use(source: &Path) -> bool {
    in_use_in(source, &crate::backend::data_dir().join("run"))
}

/// Whether a program in the version's own folder is running: `horizon-ctl` under the launcher's
/// MCP server, `horizon-server`, `horizon-prepare`. They start from there, not from a runtime
/// slot, and Windows refuses both to open a running image for writing and to delete it.
fn runs_program(dir: &Path) -> bool {
    fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .any(|entry| {
            let path = entry.path();
            path.extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("exe"))
                && fs::OpenOptions::new()
                    .write(true)
                    .open(&path)
                    .is_err_and(|e| e.raw_os_error() == Some(ERROR_SHARING_VIOLATION))
        })
}

fn in_use_in(source: &Path, root: &Path) -> bool {
    if runs_program(source) {
        return true;
    }
    let source = fs::canonicalize(source).unwrap_or_else(|_| source.to_path_buf());
    let slots = match fs::read_dir(root) {
        Ok(slots) => slots,
        Err(e) => return e.kind() != io::ErrorKind::NotFound,
    };
    slots.filter_map(Result::ok).any(|slot| {
        let recorded = fs::read(slot.path().join("source.json"))
            .ok()
            .and_then(|bytes| serde_json::from_slice::<std::path::PathBuf>(&bytes).ok());
        if recorded.as_ref() != Some(&source) {
            return false;
        }
        let Ok(lock) = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(slot.path().join("run.lock"))
        else {
            return true;
        };
        if lock.try_lock().is_err() {
            return true;
        }
        // If the launcher exited first, Windows still protects the running image.
        fs::OpenOptions::new()
            .write(true)
            .open(slot.path().join("game").join(crate::backend::CLIENT))
            .is_err()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Windows can hold the file of a program that has just ended a moment longer.
    fn released(source: &Path, slots: &Path) -> bool {
        (0..100).any(|_| {
            let used = in_use_in(source, slots);
            if used {
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            !used
        })
    }

    #[test]
    fn play_leaves_preparation_inputs_in_the_version() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("version");
        let slot = root.path().join("run");
        let game = slot.join("game");
        let inputs = [
            "Tools/ci/check.py",
            "exporters/client/Oracle.class",
            "mods/horizon/src/test/java/Oracle.java",
            "crates/horizon-prepare/src/lib.rs",
        ];
        let runtime = [
            crate::backend::CLIENT,
            "horizon-ctl.exe",
            "horizon-wasm-std.wasm",
            "horizon-native-mods/example.dll",
            "mods/example/file",
            "crates/other/file",
        ];
        for file in inputs.into_iter().chain(runtime) {
            let path = source.join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, file).unwrap();
        }
        fs::create_dir_all(game.join("tools")).unwrap();
        fs::write(game.join("tools/old"), "old").unwrap();
        let _guard = stage(&source, &slot).unwrap();
        assert!(!game.join("tools").exists());
        for file in inputs {
            assert!(source.join(file).is_file() && !game.join(file).exists());
        }
        for file in runtime {
            assert_eq!(fs::read_to_string(game.join(file)).unwrap(), file);
        }
    }

    #[test]
    fn play_reuses_an_identical_image_and_repairs_same_length_damage() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("version");
        let slot = root.path().join("run");
        let client = slot.join("game").join(crate::backend::CLIENT);
        fs::create_dir(&source).unwrap();
        let mut bytes = vec![1; 600_000];
        fs::write(source.join(crate::backend::CLIENT), &bytes).unwrap();
        drop(stage(&source, &slot).unwrap());
        let old = std::time::SystemTime::UNIX_EPOCH;
        fs::File::options()
            .write(true)
            .open(&client)
            .unwrap()
            .set_modified(old)
            .unwrap();
        drop(stage(&source, &slot).unwrap());
        assert_eq!(fs::metadata(&client).unwrap().modified().unwrap(), old);
        *bytes.last_mut().unwrap() = 0;
        fs::write(&client, &bytes).unwrap();
        drop(stage(&source, &slot).unwrap());
        assert_eq!(fs::read(&client).unwrap(), vec![1; bytes.len()]);
    }

    #[test]
    fn the_staged_game_finds_every_unit_it_leases_registered() {
        use horizon_platform::mod_package::{
            holder, locks::LockMode, runtime_leases::open_directory, runtime_leases::Registry,
            selection::LaunchArguments,
        };
        // A version, a runtime slot and lease files: the child gets a launcher home of its own.
        const ACTOR: &str = "HORIZON_STAGED_LEASES_TEST_ACTOR";
        if std::env::var_os(ACTOR).is_none() {
            let launcher_home = tempfile::tempdir().unwrap();
            let output = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--include-ignored",
                    "--exact",
                    "windows_runtime::tests::the_staged_game_finds_every_unit_it_leases_registered",
                    "--nocapture",
                ])
                .env(ACTOR, "1")
                .env("HORIZON_LAUNCHER_HOME", launcher_home.path())
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(output.status.success(), "{stdout}\n{stderr}");
            assert!(
                stdout.contains("test result: ok. 1 passed;"),
                "exact-name child did not run one test:\n{stdout}\n{stderr}"
            );
            return;
        }
        let data = crate::backend::data_dir();
        fs::create_dir_all(&data).unwrap();
        let home = tempfile::tempdir().unwrap();
        let version = format!("lease-slot-{}", std::process::id());
        let source = crate::backend::version_dir(&version);
        let resources = source.join(".local/horizon-client/26.3");
        fs::create_dir_all(&resources).unwrap();
        fs::copy(
            Path::new(&std::env::var_os("SystemRoot").unwrap()).join("System32/cmd.exe"),
            source.join(crate::backend::CLIENT),
        )
        .unwrap();
        fs::write(source.join(".installed"), b"").unwrap();
        let mut game = Command::new(source.join(crate::backend::CLIENT));
        game.current_dir(home.path())
            .env("HORIZON_HOME", home.path())
            .arg("--resources")
            .arg(&resources);
        crate::run_leases::mark(&mut game, &source);
        // What Play does: the launch wrap, then the preparation of the final command.
        let game = crate::launch::wrap(game, &crate::launch::Launch::default()).unwrap();
        let (game, runtime) = crate::backend::prepare_command(game).unwrap();

        // What the game does at start (`acquire_standalone`): lock each unit, creating none.
        let data = data.canonicalize().unwrap();
        let selection = LaunchArguments::for_command(&game).unwrap();
        let units = holder::lease_paths(
            Path::new(game.get_program()),
            &selection,
            &data,
            game.get_current_dir().unwrap(),
        )
        .unwrap();
        assert!(units.iter().any(|(unit, _)| unit.ends_with("game")));
        assert!(units
            .iter()
            .any(|(unit, _)| unit.ends_with(".local/horizon-client/26.3")));
        let registry = Registry::existing(&data).unwrap();
        let missing: Vec<_> = units
            .iter()
            .filter(|(unit, _)| {
                let directory = open_directory(unit).unwrap();
                registry.lock(&directory, LockMode::Shared).is_err()
            })
            .map(|(unit, _)| unit.display().to_string())
            .collect();
        drop(runtime);
        assert!(
            missing.is_empty(),
            "units the game cannot lease: {missing:?}"
        );
    }

    #[test]
    fn a_program_running_from_the_version_folder_keeps_it_in_use() {
        let root = std::env::temp_dir().join(format!("horizon-program-{}", std::process::id()));
        let version = root.join("version");
        fs::create_dir_all(&version).unwrap();
        let ctl = version.join("horizon-ctl.exe");
        fs::copy(
            Path::new(&std::env::var_os("SystemRoot").unwrap()).join("System32/cmd.exe"),
            &ctl,
        )
        .unwrap();
        // No game ever ran from it: no runtime slot names this version.
        let slots = root.join("run");
        assert!(!in_use_in(&version, &slots));
        let mut cmd = Command::new(&ctl);
        cmd.current_dir(&root).args(["/D", "/C", "set /p answer="]);
        crate::process::hide_console(&mut cmd);
        let mut child = cmd
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let running = child.try_wait().unwrap().is_none();
        let protected = in_use_in(&version, &slots);
        let _ = child.kill();
        child.wait().unwrap();
        assert!(running && protected);
        assert!(released(&version, &slots));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn an_orphaned_process_keeps_its_runtime_and_source_version_protected() {
        let root = std::env::temp_dir().join(format!("horizon-orphan-{}", std::process::id()));
        let source = root.join("version");
        fs::create_dir_all(&source).unwrap();
        fs::copy(
            Path::new(&std::env::var_os("SystemRoot").unwrap()).join("System32/cmd.exe"),
            source.join(crate::backend::CLIENT),
        )
        .unwrap();
        let mut cmd = Command::new(source.join(crate::backend::CLIENT));
        cmd.current_dir(&root).args(["/D", "/C", "set /p answer="]);
        crate::run_leases::mark(&mut cmd, &source);
        let mut cmd = redirect_in(cmd, &root.join("run"));
        let guard = prepare_in(&cmd, &root.join("run")).unwrap().unwrap();
        crate::process::hide_console(&mut cmd);
        let mut child = cmd
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        drop(guard); // Simulate a launcher exiting before its game.
        let running = child.try_wait().unwrap().is_none();
        let protected = in_use_in(&source, &root.join("run"));
        let replacement = prepare_in(&cmd, &root.join("run"));
        let _ = child.kill();
        child.wait().unwrap();
        assert!(running && protected);
        // The launcher that held the lock is gone: Windows itself refuses the running file.
        assert_eq!(
            replacement.err().unwrap().kind(),
            io::ErrorKind::ResourceBusy
        );
        assert!(released(&source, &root.join("run")));
        drop(prepare_in(&cmd, &root.join("run")).unwrap());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_version_folder_never_carries_a_lease_registry_into_the_slot() {
        // The game reads leases from the nearest folder above it with a `run-leases`, its own
        // first: a copied registry would hide the launcher's, which registered the slot (#21353).
        // Windows folder names ignore case, so `Run-Leases` is that folder too.
        for (leases, records) in [("run-leases", "run-records"), ("Run-Leases", "RUN-RECORDS")] {
            let root = std::env::temp_dir().join(format!(
                "horizon-slot-leases-{}-{leases}",
                std::process::id()
            ));
            let source = root.join("version");
            fs::create_dir_all(source.join(leases)).unwrap();
            fs::create_dir_all(source.join(records).join("record")).unwrap();
            fs::write(source.join(leases).join("gate"), "").unwrap();
            // Only the exact names are lease folders: one sharing their prefix is the version's.
            fs::create_dir_all(source.join("run-leases-extra")).unwrap();
            fs::write(source.join("run-leases-extra/keep"), "keep").unwrap();
            fs::write(source.join(crate::backend::CLIENT), "game").unwrap();
            fs::write(source.join("runtime.dll"), "runtime").unwrap();
            let home = root.join("home");
            fs::create_dir_all(&home).unwrap();
            let mut cmd = Command::new(source.join(crate::backend::CLIENT));
            cmd.current_dir(&home).env("HORIZON_HOME", &home);
            crate::run_leases::mark(&mut cmd, &source);
            let cmd = redirect_in(cmd, &root.join("run"));
            let guard = prepare_in(&cmd, &root.join("run")).unwrap().unwrap();
            let game = Path::new(cmd.get_program()).parent().unwrap();
            let names: Vec<_> = fs::read_dir(game)
                .unwrap()
                .map(|entry| entry.unwrap().file_name())
                .collect();
            let staged =
                game.join("runtime.dll").is_file() && game.join("run-leases-extra/keep").is_file();
            drop(guard);
            fs::remove_dir_all(root).unwrap();
            assert!(
                staged,
                "{leases}: the version's other files are staged: {names:?}"
            );
            assert!(
                !names.iter().any(|name| {
                    name.eq_ignore_ascii_case("run-leases")
                        || name.eq_ignore_ascii_case("run-records")
                }),
                "{leases}: a lease folder was copied into the slot: {names:?}"
            );
        }
    }

    #[test]
    fn versions_reuse_a_slot_keep_native_files_and_cannot_replace_a_running_game() {
        let root = std::env::temp_dir().join(format!("horizon-runtime-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        let home = root.join("home");
        fs::create_dir_all(&home).unwrap();
        let command = |version: &str| {
            let source = root.join(version);
            fs::create_dir_all(source.join("native-data/mod")).unwrap();
            fs::write(source.join(crate::backend::CLIENT), version).unwrap();
            fs::write(source.join("native-data/mod/table"), version).unwrap();
            let mut cmd = Command::new(source.join(crate::backend::CLIENT));
            cmd.current_dir(&home)
                .env("HORIZON_HOME", &home)
                .arg("--offscreen");
            crate::run_leases::mark(&mut cmd, &source);
            redirect_in(cmd, &root.join("run"))
        };
        let first = command("v1");
        let lock = prepare_in(&first, &root.join("run")).unwrap().unwrap();
        assert!(in_use_in(&root.join("v1"), &root.join("run")));
        assert!(fs::remove_file(root.join("v1").join(crate::backend::CLIENT)).is_err());
        let game = Path::new(first.get_program()).parent().unwrap();
        fs::write(game.join("removed.dll"), "old").unwrap();
        let second = command("v2");
        assert_eq!(first.get_program(), second.get_program());
        let refused = prepare_in(&second, &root.join("run")).err().unwrap();
        assert_eq!(refused.kind(), io::ErrorKind::ResourceBusy);
        assert!(refused.to_string().contains("still running"), "{refused}");
        assert_eq!(fs::read_to_string(first.get_program()).unwrap(), "v1");
        drop(lock);
        assert!(!in_use_in(&root.join("v1"), &root.join("run")));
        let lock = prepare_in(&second, &root.join("run")).unwrap().unwrap();
        assert!(!in_use_in(&root.join("v1"), &root.join("run")));
        assert!(in_use_in(&root.join("v2"), &root.join("run")));
        assert_eq!(fs::read_to_string(second.get_program()).unwrap(), "v2");
        assert_eq!(
            fs::read_to_string(game.join("native-data/mod/table")).unwrap(),
            "v2"
        );
        assert!(!game.join("removed.dll").exists());
        assert_eq!(second.get_current_dir(), Some(home.as_path()));
        assert_eq!(second.get_args().collect::<Vec<_>>(), ["--offscreen"]);
        drop(lock);
        let unrelated = root.join("unrelated");
        fs::create_dir_all(&unrelated).unwrap();
        fs::write(unrelated.join("keep.txt"), "player data").unwrap();
        let mut injected = command("v3");
        injected.env(SLOT, &unrelated);
        assert!(prepare_in(&injected, &root.join("run")).is_err());
        assert_eq!(
            fs::read_to_string(unrelated.join("keep.txt")).unwrap(),
            "player data"
        );
        fs::remove_dir_all(root).unwrap();
    }
}
