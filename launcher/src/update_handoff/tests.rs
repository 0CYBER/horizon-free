use super::*;

/// A handoff runs on its own snapshot: a staged update the list no longer offers with those
/// bytes is not installed.
#[test]
fn an_update_already_in_place_is_left_alone_before_any_check() {
    let staged = Staged {
        tag: "launcher@0.3.0".into(),
        payload: PathBuf::from("download.tar.gz"),
        sha256: String::new(),
    };
    let never = || -> Result<Staged, String> { panic!("checked an update already in place") };
    for installed in ["0.3.0", "0.4.0"] {
        assert_eq!(still_wanted(Some(installed), &staged, never), Ok(None));
    }
    let offered = still_wanted(Some("0.2.0"), &staged, || Ok(staged.clone()));
    assert_eq!(offered, Ok(Some(staged.clone())));
}

#[test]
fn a_staged_update_the_list_no_longer_offers_is_not_installed() {
    use horizon_release_sign::{sha256_hex, sums_file, SIGNATURE, SUMS};
    let Some(asset) = backend::launcher_asset() else {
        return;
    };
    const TAG: &str = "launcher@9.0.0";
    let (keys, rotated) = (
        crate::dist::tests::Keys::new(),
        crate::dist::tests::Keys::new(),
    );
    let sums = sums_file(&[(asset.into(), sha256_hex(b"launcher"))]);
    let tags = |sha256: String| {
        serde_json::json!([{
            "tag": TAG, "title": "", "sums": sha256_hex(sums.as_bytes()),
            "files": [{"name": asset, "sha256": sha256, "size": 8}]
        }])
    };
    let work = tempfile::tempdir().unwrap();
    let stage = backend::new_stage_folder(work.path()).unwrap();
    fs::write(stage.join(SUMS), &sums).unwrap();
    fs::write(
        stage.join(SIGNATURE),
        keys.launcher.sign(TAG, sums.as_bytes()),
    )
    .unwrap();
    let staged = Staged {
        tag: TAG.into(),
        payload: stage.join("download.tar.gz"),
        // What started the handoff says nothing: the pin does.
        sha256: "a".repeat(64),
    };
    let check = |snapshot, staged: &Staged, own: &str| {
        backend::offered_stage(&snapshot, work.path(), staged, own)
    };
    let pinned = keys.snapshot(tags(sha256_hex(b"launcher")));
    let ok = check(pinned, &staged, "launcher@0.1.0").unwrap();
    assert_eq!(ok.sha256, sha256_hex(b"launcher"));
    // The launcher key was rotated after staging: the same pins, another launcher key.
    let refused = check(
        rotated.snapshot(tags(sha256_hex(b"launcher"))),
        &staged,
        "launcher@0.1.0",
    );
    assert!(refused.is_err());
    // The list now pins other bytes, or no longer names it; or it isn't newer than this one.
    assert!(check(
        keys.snapshot(tags("b".repeat(64))),
        &staged,
        "launcher@0.1.0"
    )
    .is_err());
    assert!(check(
        keys.snapshot(serde_json::json!([])),
        &staged,
        "launcher@0.1.0"
    )
    .is_err());
    let pinned = || keys.snapshot(tags(sha256_hex(b"launcher")));
    assert!(check(pinned(), &staged, TAG).is_err());
    // A payload outside a stage this launcher made.
    let elsewhere = Staged {
        payload: work.path().join("download.tar.gz"),
        ..staged.clone()
    };
    assert!(check(pinned(), &elsewhere, "launcher@0.1.0").is_err());
}

/// A failure is shown to the launcher it failed to replace, and not to one already at that
/// release or past it; a file without the tag line, from an older installer, still shows.
#[test]
fn a_failure_is_not_shown_once_its_release_is_in() {
    let file = "launcher@0.2.41\nCould not replace the launcher: denied";
    assert_eq!(
        failure_to_show(file, "0.2.40").as_deref(),
        Some("Could not replace the launcher: denied")
    );
    assert_eq!(failure_to_show(file, "0.2.41"), None);
    assert_eq!(failure_to_show(file, "0.3.0"), None);
    assert_eq!(
        failure_to_show("Could not start it\nsecond line", "9.9.9").as_deref(),
        Some("Could not start it\nsecond line")
    );
    assert_eq!(failure_to_show("launcher@0.2.41\n  ", "0.2.40"), None);
}

fn staged() -> Staged {
    Staged {
        tag: "launcher@0.2.41".into(),
        payload: PathBuf::from("/data/.launcher-update/1-ab/unpacked/Horizon.app"),
        sha256: "abc".into(),
    }
}

fn os(args: &[&str]) -> Vec<OsString> {
    args.iter().map(OsString::from).collect()
}

/// What the window starts is what the installer reads back, the SHA-256 and the window's own
/// arguments included (even one that looks like the installer's flags).
#[test]
fn the_installer_reads_the_command_line_the_window_gives_it() {
    let window = os(&["--restart", "play"]);
    let cmd = installer_command(
        Path::new("horizon-launcher"),
        &staged(),
        true,
        false,
        window.clone(),
    );
    let sha256 = cmd
        .get_envs()
        .find(|(name, _)| name.to_str() == Some(SHA256_ENV))
        .and_then(|(_, value)| value?.to_str())
        .unwrap()
        .to_owned();
    assert_eq!(
        parse(cmd.get_args().map(OsString::from), sha256),
        Some(Request {
            staged: staged(),
            restart: Some(window),
        })
    );
    // Closing the window: no restart.
    let args = installer_args(&staged(), false, os(&["play"]));
    assert_eq!(
        parse(args, "abc".into()),
        Some(Request {
            staged: staged(),
            restart: None,
        })
    );
}

fn pending(work: &Path) -> (PendingUpdate, PathBuf) {
    let mut payload = PathBuf::new();
    let update = PendingUpdate::prepare(work, |dir| {
        payload = dir.join("download.zip");
        fs::write(&payload, NEW_LAUNCHER).unwrap();
        Ok(Staged {
            payload: payload.clone(),
            ..staged()
        })
    })
    .unwrap();
    (update, payload)
}

#[test]
fn closing_the_receiver_before_or_after_send_removes_the_stage() {
    let work = tempfile::tempdir().unwrap();
    for before_send in [true, false] {
        let (update, payload) = pending(work.path());
        let (tx, rx) = std::sync::mpsc::channel();
        let msg = backend::Msg::LauncherUpdated(Ok(Some(update)));
        if before_send {
            drop(rx);
            let _ = tx.send(msg);
        } else {
            tx.send(msg).unwrap();
            assert!(payload.exists());
            drop(rx);
        }
        assert!(!payload.parent().unwrap().exists());
    }
}

#[test]
fn only_a_successful_installer_spawn_keeps_the_stage() {
    let work = tempfile::tempdir().unwrap();
    let (failed, payload) = pending(work.path());
    let result = failed.hand_over(|_| {
        Command::new(work.path().join("missing-installer"))
            .status()
            .map(drop)
            .map_err(|e| e.to_string())
    });
    assert!(result.is_err());
    assert!(!payload.parent().unwrap().exists());

    let (update, payload) = pending(work.path());
    update.hand_over(|_| Ok(())).unwrap();
    assert_eq!(fs::read(payload).unwrap(), NEW_LAUNCHER);
}

/// Closing installs a staged update, without the restart, only where this copy replaces
/// itself; elsewhere it is dropped. A data move drops it before the window quits.
#[test]
fn closing_installs_a_staged_update_only_where_the_launcher_updates_itself() {
    let work = tempfile::tempdir().unwrap();
    let (install, payload) = pending(work.path());
    let install = close_with(Some(install), true).unwrap();
    assert!(payload.exists());
    drop(install);
    let args = installer_args(&staged(), false, os(&["play"]));
    assert!(!args.iter().any(|a| a == RESTART));
    assert_eq!(parse(args, "abc".into()).unwrap().restart, None);
    let (discard, payload) = pending(work.path());
    assert!(close_with(Some(discard), false).is_none());
    assert!(!payload.parent().unwrap().exists());
    assert!(installs_when(true, false));
    for (allowed, package_managed) in [(false, false), (true, true), (false, true)] {
        assert!(!installs_when(allowed, package_managed));
    }
    // The data move: `forget` empties what the close would hand over.
    let (old, old_payload) = pending(work.path());
    set_pending(Some(old));
    let (new, payload) = pending(work.path());
    set_pending(Some(new));
    assert!(!old_payload.exists());
    assert!(payload.exists());
    forget();
    assert!(!payload.parent().unwrap().exists());
    assert!(PENDING.lock().unwrap_or_else(|e| e.into_inner()).is_none());
}

fn env_of(cmd: &Command, name: &str) -> Option<Option<String>> {
    cmd.get_envs()
        .find(|(key, _)| key.to_str() == Some(name))
        .map(|(_, value)| value.and_then(|v| v.to_str()).map(str::to_owned))
}

/// A restart for links.json's minimum is marked from the window to its installer and from the
/// installer to the launcher it starts, the new one or the old one after a failure; any other
/// restart is not.
#[test]
fn a_restart_for_the_minimum_is_marked_through_the_installer() {
    let marked = Some(Some("1".to_owned()));
    let installer = |for_minimum| {
        installer_command(Path::new("i"), &staged(), true, for_minimum, os(&["play"]))
    };
    assert_eq!(env_of(&installer(true), MIN_RESTARTED_ENV), marked);
    assert_eq!(env_of(&installer(false), MIN_RESTARTED_ENV), None);

    let restart = restart_command(Path::new("horizon-launcher"), os(&["play"]), true);
    assert_eq!(env_of(&restart, MIN_RESTARTED_ENV), marked);
    assert_eq!(env_of(&restart, SHA256_ENV), Some(None));
    assert_eq!(
        restart.get_args().collect::<Vec<_>>(),
        [std::ffi::OsStr::new("play")]
    );
    let plain = restart_command(Path::new("horizon-launcher"), os(&["play"]), false);
    assert_eq!(env_of(&plain, MIN_RESTARTED_ENV), None);
}

#[test]
fn other_command_lines_are_not_the_installer() {
    let parse = |args: Vec<OsString>| parse(args, String::new());
    assert_eq!(parse(os(&["update"])), None);
    assert_eq!(parse(os(&[COMMAND, "launcher@0.2.41"])), None);
    assert_eq!(parse(os(&[COMMAND, "t", "/p", "--force"])), None);
    assert_eq!(parse(os(&[COMMAND, "t", "/p", RESTART, "x"])), None);
}

const OLD: Option<&str> = Some("0.2.40");
const TAG: &str = "launcher@0.2.41";
const NEW_LAUNCHER: &[u8] = b"the new launcher";

/// A work folder under the temporary folder holding one stage: `horizon-launcher` packed in a
/// `.tar.gz` and unpacked beside it, as a window leaves it.
fn stage(name: &str) -> (PathBuf, PathBuf, Staged) {
    let work = std::env::temp_dir().join(format!("horizon-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&work);
    let stage = backend::new_stage_folder(&work).unwrap();

    let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(
        Vec::new(),
        flate2::Compression::default(),
    ));
    let mut header = tar::Header::new_gnu();
    header.set_size(NEW_LAUNCHER.len() as u64);
    header.set_mode(0o755);
    header.set_cksum();
    // The platform's binary name: on Windows the archive holds `horizon-launcher.exe`.
    let binary = format!("top/{}", backend::LAUNCHER_BINARY);
    tar.append_data(&mut header, &binary, NEW_LAUNCHER).unwrap();
    let archive = tar.into_inner().unwrap().finish().unwrap();
    fs::write(stage.join("download.tar.gz"), &archive).unwrap();

    let payload = stage
        .join("unpacked")
        .join("top")
        .join(backend::LAUNCHER_BINARY);
    fs::create_dir_all(payload.parent().unwrap()).unwrap();
    fs::write(&payload, NEW_LAUNCHER).unwrap();
    let staged = Staged {
        tag: TAG.into(),
        payload,
        sha256: horizon_release_sign::sha256_hex(&archive),
    };
    (work, stage, staged)
}

/// Runs the installer on a stage with a stand-in for placing it: what would have gone in.
fn placed_by(
    installed: Option<&str>,
    staged: &Staged,
    work: &Path,
) -> (Result<(), String>, Option<Vec<u8>>) {
    let placed = std::cell::RefCell::new(None);
    let result = install_over(installed, staged, work, |new| {
        *placed.borrow_mut() = Some(fs::read(&new.payload).unwrap());
        Ok(())
    });
    (result, placed.into_inner())
}

/// The installer puts in only what a launcher staged in its own update folder: a command line
/// naming any other file, or leaving its stage through `..`, changes nothing.
#[test]
fn the_installer_takes_only_a_staged_update() {
    let (work, stage, staged) = stage("not-staged");
    let elsewhere = work.with_extension("elsewhere");
    fs::write(&elsewhere, b"not a launcher").unwrap();
    for payload in [elsewhere.clone(), stage.join("..").join("z")] {
        let (result, placed) = placed_by(
            OLD,
            &Staged {
                payload,
                ..staged.clone()
            },
            &work,
        );
        assert!(result.is_err_and(|e| e.contains("not a launcher update")));
        assert_eq!(placed, None);
    }
    assert!(elsewhere.exists());
    let _ = fs::remove_file(elsewhere);
    let _ = fs::remove_dir_all(work);
}

/// The window can sit on a stage for days. An archive that no longer has its signed SHA-256 (a
/// partial file, say) never goes in, and neither does one with no SHA-256 to check, as from
/// a window older than this check.
#[test]
fn bytes_that_do_not_match_are_not_placed() {
    let (work, stage, staged) = stage("tampered");
    let archive = stage.join("download.tar.gz");

    let no_hash = Staged {
        sha256: String::new(),
        ..staged.clone()
    };
    let (result, placed) = placed_by(OLD, &no_hash, &work);
    assert!(result.is_err());
    assert_eq!(placed, None);

    let whole = fs::read(&archive).unwrap();
    fs::write(&archive, &whole[..whole.len() / 2]).unwrap();
    let (result, placed) = placed_by(OLD, &staged, &work);
    assert!(result.is_err_and(|e| e.contains("signed checksum")));
    assert_eq!(placed, None);
    let _ = fs::remove_dir_all(work);
}

/// What goes in comes from the bytes just checked: a damaged unpacked copy doesn't.
#[test]
fn the_new_launcher_comes_from_the_checked_archive() {
    let (work, _, staged) = stage("damaged-copy");
    fs::write(&staged.payload, b"half a launc").unwrap();
    let (result, placed) = placed_by(OLD, &staged, &work);
    assert_eq!(result, Ok(()));
    assert_eq!(placed.as_deref(), Some(NEW_LAUNCHER));
    let _ = fs::remove_dir_all(work);
}

/// An AppImage is the archive itself, with nothing to unpack.
#[test]
fn an_appimage_is_checked_as_it_is() {
    let (work, stage, staged) = stage("appimage");
    let image = stage.join("download.AppImage");
    fs::remove_file(stage.join("download.tar.gz")).unwrap();
    fs::write(&image, NEW_LAUNCHER).unwrap();
    let mut appimage = Staged {
        payload: image,
        sha256: horizon_release_sign::sha256_hex(NEW_LAUNCHER),
        ..staged
    };
    let (result, placed) = placed_by(OLD, &appimage, &work);
    assert_eq!(result, Ok(()));
    assert_eq!(placed.as_deref(), Some(NEW_LAUNCHER));

    appimage.sha256 = horizon_release_sign::sha256_hex(b"another AppImage");
    let (result, placed) = placed_by(OLD, &appimage, &work);
    assert!(result.is_err());
    assert_eq!(placed, None);
    let _ = fs::remove_dir_all(work);
}

/// Closing a window after `horizon-launcher update`: no failure and no downgrade, even when
/// the stage is unusable by now. A launcher with no readable version gets the update.
#[test]
fn a_launcher_already_current_is_left_alone() {
    let (work, _, staged) = stage("already-current");
    let gone = Staged {
        payload: PathBuf::from("/nowhere"),
        ..staged.clone()
    };
    for current in ["0.2.41", "0.2.42", "0.3.0"] {
        assert_eq!(placed_by(Some(current), &gone, &work), (Ok(()), None));
    }
    let (result, placed) = placed_by(None, &staged, &work);
    assert_eq!(result, Ok(()));
    assert_eq!(placed.as_deref(), Some(NEW_LAUNCHER));
    let _ = fs::remove_dir_all(work);
}

/// Two windows staged the same release and closed: their installers go one after the other,
/// and the second, which reads nothing before it has the lock, sees the first one's launcher
/// and changes nothing.
#[test]
fn a_second_installer_waits_and_then_changes_nothing() {
    let (work, _, staged) = stage("two-installers");
    let lock = work.join("horizon-launcher.lock");
    let in_place = std::sync::Arc::new(Mutex::new(OLD.map(str::to_owned)));
    let held = backend::lock_update(&lock).unwrap();
    let second = std::thread::spawn({
        let (lock, work, staged, in_place) =
            (lock.clone(), work.clone(), staged.clone(), in_place.clone());
        move || {
            let placed = std::cell::Cell::new(false);
            let result = install_locked(
                &lock,
                || in_place.lock().unwrap().clone(),
                &staged,
                &work,
                |_| {
                    placed.set(true);
                    Ok(())
                },
            );
            (result, placed.get())
        }
    });
    // The first installer, holding the lock, puts the release in.
    std::thread::sleep(Duration::from_millis(200));
    assert!(
        !second.is_finished(),
        "the second installer waits for the lock"
    );
    *in_place.lock().unwrap() = Some("0.2.41".into());
    drop(held);
    assert_eq!(second.join().unwrap(), (Ok(()), false));
    let _ = fs::remove_dir_all(work);
}

/// The startup cleanup leaves an installer's files alone while it holds the lock, and removes
/// what is left once no installer does.
#[test]
fn the_cleanup_waits_for_an_installer() {
    let dir = std::env::temp_dir().join(format!("horizon-cleanup-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let name = "horizon-launcher.exe";
    let lock = backend::update_lock_file(&dir.join(name));
    let aside = [
        format!("{name}.old-7-0"),
        format!("{name}.update-7"),
        format!("{name}.update-7-123"),
    ];
    for file in &aside {
        fs::write(dir.join(file), b"x").unwrap();
    }
    // This process's own copy (pid 1 here) stays.
    let own = format!("{name}.update-1-5");
    fs::write(dir.join(&own), b"x").unwrap();
    fs::write(dir.join(name), b"the launcher").unwrap();
    let held = backend::lock_update(&lock).unwrap();
    assert!(!backend::remove_replaced_once(&dir, name, 1, &lock));
    assert!(aside.iter().all(|file| dir.join(file).exists()));
    // Unlocked, not only closed: a process another test is starting right now can still hold
    // a copy of the descriptor until its exec, and on Unix that copy keeps the lock.
    held.unlock().unwrap();
    drop(held);
    assert!(backend::remove_replaced_once(&dir, name, 1, &lock));
    assert!(aside.iter().all(|file| !dir.join(file).exists()));
    assert!(dir.join(name).exists() && lock.exists() && dir.join(own).exists());
    let _ = fs::remove_dir_all(dir);
}

/// A window from before stage folders hands the installer its old command line, with no SHA-256
/// and a path in the old layout. Its restart still works, whatever becomes of the update.
#[test]
fn an_older_windows_command_line_is_still_understood() {
    let request = parse(
        os(&[
            COMMAND,
            TAG,
            "/data/.launcher-update/unpacked/x",
            RESTART,
            "--",
            "play",
        ]),
        String::new(),
    )
    .unwrap();
    assert_eq!(request.restart, Some(os(&["play"])));
    let work = Path::new("/data/.launcher-update");
    let (result, placed) = placed_by(OLD, &request.staged, work);
    assert!(result.is_err());
    assert_eq!(placed, None);
}

/// The mirror build the bridge tests run as, and a mirror launcher it may replace.
const MIRROR: &str = "launcher@0.2.109-mirror.5";
const MIRROR4: Option<&str> = Some("0.2.109-mirror.4");
const OLD_MIRROR: &[u8] = b"the mirror launcher";

/// A stage holding [`NEW_LAUNCHER`] for this mirror build, and an old mirror launcher's file
/// beside it to replace.
fn bridge_stage(name: &str) -> (PathBuf, PathBuf, Staged) {
    let (work, _, staged) = stage(name);
    let target = work.join(backend::LAUNCHER_BINARY);
    fs::write(&target, OLD_MIRROR).unwrap();
    let staged = Staged {
        tag: MIRROR.into(),
        ..staged
    };
    (work, target, staged)
}

fn running_new() -> String {
    horizon_release_sign::sha256_hex(NEW_LAUNCHER)
}

/// The bridge's install as `run` makes it, with `installed` standing in for the version read
/// from the target and the real swap ([`backend::place_staged_at`]).
fn bridged(
    staged: &Staged,
    target: &Path,
    work: &Path,
    installed: Option<&str>,
    running: &str,
) -> Bridged {
    install_bridge(
        staged,
        target,
        &Installer {
            work,
            own: MIRROR,
            running,
        },
        |path| {
            assert_eq!(path, target, "the version is read from the file to replace");
            installed.map(str::to_owned)
        },
        backend::place_staged_at,
    )
}

/// A mirror launcher's window (0.2.109-mirror.2 to mirror.4) starts the staged build as its own
/// installer and names the file it replaces: that build takes it, and only as its own tag.
#[test]
fn a_mirror_window_hands_the_staged_build_the_file_it_replaces() {
    let (work, target, _) = bridge_stage("bridge-target");
    assert_eq!(bridge_target(None, MIRROR, MIRROR, true), Ok(None));
    assert_eq!(
        bridge_target(Some(target.clone().into()), MIRROR, MIRROR, true),
        Ok(Some(target.clone()))
    );
    // Not on a system no mirror launcher was built for (macOS).
    assert_eq!(
        bridge_target(Some(target.into()), MIRROR, MIRROR, false),
        Ok(None)
    );
    let _ = fs::remove_dir_all(work);
}

#[test]
fn the_bridge_refuses_a_relative_target() {
    // `Cargo.toml` is a file in the folder tests run in: relative, though it exists.
    assert!(Path::new("Cargo.toml").is_file());
    for relative in [backend::LAUNCHER_BINARY, "Cargo.toml"] {
        let refused = bridge_target(Some(relative.into()), MIRROR, MIRROR, true);
        assert!(refused.is_err_and(|e| e.contains(TARGET_ENV)));
    }
}

/// A target that isn't there, or is a folder, is no launcher to replace.
#[test]
fn the_bridge_refuses_a_missing_target() {
    let work = std::env::temp_dir().join(format!("horizon-bridge-none-{}", std::process::id()));
    let _ = fs::remove_dir_all(&work);
    fs::create_dir_all(&work).unwrap();
    for target in [work.join("gone"), work.clone()] {
        let refused = bridge_target(Some(target.into()), MIRROR, MIRROR, true);
        assert!(refused.is_err_and(|e| e.contains(TARGET_ENV)));
    }
    let _ = fs::remove_dir_all(work);
}

/// The installer the window started is not the update it was told to install.
#[test]
fn the_bridge_refuses_a_staged_tag_that_is_not_this_build() {
    let (work, target, _) = bridge_stage("bridge-other-tag");
    let other = "launcher@0.2.109-mirror.6";
    let refused = bridge_target(Some(target.into()), other, MIRROR, true);
    assert!(refused.is_err_and(|e| e.contains(other)));
    let _ = fs::remove_dir_all(work);
}

/// A build from main that isn't a mirror build never takes the bridge, even with both variables
/// set: its update stays the list-checked one. And no command main's update route starts
/// passes on what it was given: the installer gets the window's own SHA-256 only.
#[test]
fn only_a_mirror_build_takes_the_variable() {
    let (work, target, _) = bridge_stage("bridge-official");
    for (tag, own) in [(TAG, TAG), ("launcher@0.2.42", TAG)] {
        assert_eq!(
            bridge_target(Some(target.clone().into()), tag, own, true),
            Ok(None)
        );
    }
    let installer = installer_command(Path::new("i"), &staged(), true, false, os(&["play"]));
    assert_eq!(env_of(&installer, TARGET_ENV), Some(None));
    assert_eq!(env_of(&installer, SHA256_ENV), Some(Some("abc".into())));
    let restart = restart_command(Path::new("horizon-launcher"), os(&["play"]), false);
    assert_eq!(env_of(&restart, TARGET_ENV), Some(None));
    assert_eq!(env_of(&restart, SHA256_ENV), Some(None));
    let _ = fs::remove_dir_all(work);
}

/// A mirror launcher's version is `X.Y.Z-mirror.N` and nothing else, N a number.
#[test]
fn mirror_versions_are_read_strictly() {
    assert_eq!(mirror_version("0.2.109-mirror.4"), Some(("0.2.109", 4)));
    assert_eq!(mirror_version(MIRROR), Some(("0.2.109", 5)));
    assert_eq!(mirror_version("0.2.109-mirror.10"), Some(("0.2.109", 10)));
    for not in [
        "0.2.109",
        "launcher@0.2.109",
        "0.2.109-mirror.",
        "0.2.109-mirror.4.1",
        "0.2.109-mirror.+4",
        "0.2.109-mirror.4-x",
        "0.2.109-rc.1",
        "0.2-mirror.4",
        "x.2.109-mirror.4",
        "0.2.109.1-mirror.4",
        "",
    ] {
        assert_eq!(mirror_version(not), None, "{not}");
    }
}

/// Only a mirror launcher of this build's X.Y.Z and an older N may be replaced.
#[test]
fn only_an_older_mirror_launcher_is_replaced() {
    for older in ["0.2.109-mirror.2", "0.2.109-mirror.3", "0.2.109-mirror.4"] {
        assert_eq!(older_mirror(Some(older), MIRROR), Ok(()), "{older}");
    }
    for not in [
        None,
        Some("0.2.109-mirror.5"),
        Some("0.2.109-mirror.6"),
        Some("0.2.109"),
        Some("0.2.110"),
        Some("0.2.108-mirror.4"),
        Some("0.2.110-mirror.4"),
    ] {
        assert!(older_mirror(not, MIRROR).is_err(), "{not:?}");
    }
    // N is a number: mirror.9 is older than mirror.10.
    let ten = "launcher@0.2.109-mirror.10";
    assert_eq!(older_mirror(Some("0.2.109-mirror.9"), ten), Ok(()));
    assert!(older_mirror(Some("0.2.109-mirror.10"), "launcher@0.2.109-mirror.9").is_err());
}

/// The staged build goes over the file the window named, from the archive it checked, and it
/// is the very build running as the installer.
#[test]
fn the_bridge_puts_a_copy_of_itself_over_an_older_mirror_launcher() {
    let (work, target, staged) = bridge_stage("bridge-place");
    let done = bridged(&staged, &target, &work, MIRROR4, &running_new());
    assert_eq!(
        done,
        Bridged {
            result: Ok(()),
            startable: true
        }
    );
    assert_eq!(fs::read(&target).unwrap(), NEW_LAUNCHER);
    let _ = fs::remove_dir_all(work);
}

/// Bytes that aren't the binary running as the installer never go in, even when they are the
/// archive the window's SHA-256 names: the old launcher stays, and can be started again.
#[test]
fn the_bridge_refuses_bytes_other_than_its_own() {
    let (work, target, staged) = bridge_stage("bridge-other-bytes");
    let other = horizon_release_sign::sha256_hex(b"another build");
    let done = bridged(&staged, &target, &work, MIRROR4, &other);
    assert!(done
        .result
        .is_err_and(|e| e.contains("not the build this installer runs")));
    assert!(done.startable);
    assert_eq!(fs::read(&target).unwrap(), OLD_MIRROR);
    let _ = fs::remove_dir_all(work);
}

/// Bytes that aren't the archive the window's signed SHA-256 names never go in, nor any when
/// it gave none.
#[test]
fn the_bridge_refuses_a_digest_mismatch() {
    let (work, target, staged) = bridge_stage("bridge-digest");
    for sha256 in [horizon_release_sign::sha256_hex(b"other"), String::new()] {
        let other = Staged {
            sha256,
            ..staged.clone()
        };
        let done = bridged(&other, &target, &work, MIRROR4, &running_new());
        assert!(done.result.is_err());
    }
    assert_eq!(fs::read(&target).unwrap(), OLD_MIRROR);
    let _ = fs::remove_dir_all(work);
}

/// A launcher that is this build, a newer one, an official one, or a file whose version can't
/// be read: refused and left as it is. Only a launcher is started again afterwards.
#[test]
fn the_bridge_leaves_anything_but_an_older_mirror_launcher() {
    let (work, target, staged) = bridge_stage("bridge-not-older");
    for installed in [
        None,
        Some("0.2.109-mirror.5"),
        Some("0.2.109-mirror.6"),
        Some("0.2.109"),
    ] {
        let done = bridged(&staged, &target, &work, installed, &running_new());
        assert!(
            done.result
                .is_err_and(|e| e.contains("not a mirror launcher")),
            "{installed:?}"
        );
        assert_eq!(done.startable, installed.is_some(), "{installed:?}");
        assert_eq!(fs::read(&target).unwrap(), OLD_MIRROR, "{installed:?}");
    }
    let _ = fs::remove_dir_all(work);
}

/// A file that isn't a launcher, read as the installer reads it: no version, so nothing goes
/// over it, and it is never started.
#[test]
fn the_bridge_refuses_a_file_that_is_no_launcher() {
    let (work, target, staged) = bridge_stage("bridge-no-launcher");
    fs::write(&target, b"notes, not a launcher").unwrap();
    let done = bridged_reading(&staged, &target, &work, bridge_version);
    assert!(done.result.is_err());
    assert!(!done.startable);
    assert_eq!(fs::read(&target).unwrap(), b"notes, not a launcher");
    let _ = fs::remove_dir_all(work);
}

/// `target` made a script that says it is mirror.4, then runs `rest`.
#[cfg(unix)]
fn script_target(target: &Path, rest: &str) -> Vec<u8> {
    use std::os::unix::fs::PermissionsExt;
    let script = format!("#!/bin/sh\necho 'horizon-launcher 0.2.109-mirror.4'\n{rest}\n");
    fs::write(target, &script).unwrap();
    fs::set_permissions(target, fs::Permissions::from_mode(0o755)).unwrap();
    script.into_bytes()
}

/// The bridge's install with the version read by `version` and the real swap.
fn bridged_reading(
    staged: &Staged,
    target: &Path,
    work: &Path,
    version: impl FnOnce(&Path) -> Option<String>,
) -> Bridged {
    install_bridge(
        staged,
        target,
        &Installer {
            work,
            own: MIRROR,
            running: &running_new(),
        },
        version,
        backend::place_staged_at,
    )
}

/// A file that says it is an older mirror launcher but fails: not read as one, so nothing goes
/// over it, and it is never started. The same file ending well is replaced.
#[cfg(unix)]
#[test]
fn the_bridge_refuses_a_launcher_whose_version_run_fails() {
    let (work, target, staged) = bridge_stage("bridge-version-fails");
    let script = script_target(&target, "exit 3");
    let done = bridged_reading(&staged, &target, &work, bridge_version);
    assert!(done
        .result
        .is_err_and(|e| e.contains("not a mirror launcher")));
    assert!(!done.startable);
    assert_eq!(fs::read(&target).unwrap(), script);
    script_target(&target, "exit 0");
    let done = bridged_reading(&staged, &target, &work, bridge_version);
    assert_eq!(done.result, Ok(()));
    assert_eq!(fs::read(&target).unwrap(), NEW_LAUNCHER);
    let _ = fs::remove_dir_all(work);
}

/// A file whose `--version` never ends: given up on at the limit, and the bridge returns
/// without putting anything over it or starting it.
#[cfg(unix)]
#[test]
fn the_bridge_gives_up_on_a_version_run_that_does_not_end() {
    let (work, target, staged) = bridge_stage("bridge-version-hangs");
    let script = script_target(&target, "exec sleep 30");
    let (sent, done) = std::sync::mpsc::channel();
    std::thread::spawn({
        let (work, target) = (work.clone(), target.clone());
        move || {
            let limit = Duration::from_millis(500);
            let done = bridged_reading(&staged, &target, &work, |path| {
                backend::launcher_version_within(path, limit, PROBE_GRACE)
            });
            let _ = sent.send(done);
        }
    });
    let done = done
        .recv_timeout(Duration::from_secs(15))
        .expect("the bridge returns");
    assert!(done
        .result
        .is_err_and(|e| e.contains("not a mirror launcher")));
    assert!(!done.startable);
    assert_eq!(fs::read(&target).unwrap(), script);
    let _ = fs::remove_dir_all(work);
}

/// The usual handoff reads the launcher in place as main always has, without the bridge's
/// limits: whatever its `--version` prints, however that run ends. A newer launcher there that
/// answers so is still in place, and the older stage never goes over it.
#[cfg(unix)]
#[test]
fn the_usual_route_reads_the_launcher_in_place_without_the_bridge_limits() {
    use std::os::unix::fs::PermissionsExt;
    let (work, _, staged) = stage("usual-route-newer");
    let target = work.join(backend::LAUNCHER_BINARY);
    let script = b"#!/bin/sh\necho 'horizon-launcher 0.3.0'\nexit 3\n";
    fs::write(&target, script).unwrap();
    fs::set_permissions(&target, fs::Permissions::from_mode(0o755)).unwrap();
    let placed = std::cell::Cell::new(false);
    let done = install_locked(
        &backend::update_lock_file(&target),
        || backend::installed_launcher_version(&target),
        &staged,
        &work,
        |_| {
            placed.set(true);
            Ok(())
        },
    );
    assert_eq!(done, Ok(()));
    assert!(!placed.get(), "nothing goes over a newer launcher");
    assert_eq!(fs::read(&target).unwrap(), script);
    let _ = fs::remove_dir_all(work);
}

/// The target is replaced by another file after its version was read: refused at the swap, and
/// that file is left as it is and not started.
#[test]
fn the_bridge_refuses_a_target_swapped_before_it_goes_in() {
    let (work, target, staged) = bridge_stage("bridge-swapped");
    let other = work.join("another");
    let done = install_bridge(
        &staged,
        &target,
        &Installer {
            work: &work,
            own: MIRROR,
            running: &running_new(),
        },
        |_| MIRROR4.map(str::to_owned),
        |new, at, before_swap| {
            // A new file renamed over it, as a swap is done: not the file that was checked.
            fs::write(&other, b"another launcher").unwrap();
            fs::rename(&other, at).unwrap();
            backend::place_staged_at(new, at, before_swap)
        },
    );
    assert!(done.result.is_err_and(|e| e.contains("was replaced")));
    assert!(!done.startable);
    assert_eq!(fs::read(&target).unwrap(), b"another launcher");
    let _ = fs::remove_dir_all(work);
}

/// The bridge takes the lock of the file it replaces, the one the mirror launchers take: while
/// another installer holds it, nothing goes in, and once that one has put this release in,
/// nothing changes.
#[test]
fn the_bridge_waits_while_the_lock_is_held() {
    let (work, target, staged) = bridge_stage("bridge-lock");
    let held = backend::lock_update(&backend::update_lock_file(&target)).unwrap();
    let in_place = std::sync::Arc::new(Mutex::new(MIRROR4.map(str::to_owned)));
    let second = std::thread::spawn({
        let (work, staged, target, in_place) = (
            work.clone(),
            staged.clone(),
            target.clone(),
            in_place.clone(),
        );
        move || {
            let placed = std::cell::Cell::new(false);
            let done = install_bridge(
                &staged,
                &target,
                &Installer {
                    work: &work,
                    own: MIRROR,
                    running: &running_new(),
                },
                |_| in_place.lock().unwrap().clone(),
                |_, _, _| {
                    placed.set(true);
                    Ok(())
                },
            );
            (done.result.is_ok(), placed.get())
        }
    });
    std::thread::sleep(Duration::from_millis(300));
    assert!(!second.is_finished(), "the bridge waits for the lock");
    *in_place.lock().unwrap() = Some("0.2.109-mirror.5".into());
    held.unlock().unwrap();
    drop(held);
    assert_eq!(second.join().unwrap(), (false, false));
    let _ = fs::remove_dir_all(work);
}

/// "Update now" on the bridge starts the file the window named again, never this build from its
/// removed stage: the new launcher, or after a refusal the old one when it may be started. After
/// a refused variable nothing starts.
#[test]
fn update_now_restarts_the_named_file() {
    let target = PathBuf::from("/opt/horizon/horizon-launcher");
    let named = Ok(Some(target.clone()));
    assert_eq!(restart_target(&named, true), Some(target));
    assert_eq!(restart_target(&named, false), None);
    assert_eq!(restart_target(&Err("refused".into()), true), None);
    assert_eq!(
        restart_target(&Ok(None), false),
        Some(backend::update_target())
    );
}

/// Two mirror.4 windows that closed on the same release: the second one's bridge finds this
/// build in place and is refused, which the launcher in place, this build or a newer one,
/// doesn't show. The old one still would.
#[test]
fn a_refused_bridge_is_not_shown_once_this_build_is_in() {
    let file = format!("{MIRROR}\n{MIRROR} was not installed: the launcher it would replace is 0.2.109-mirror.5, not a mirror launcher older than this one.");
    assert_eq!(failure_to_show(&file, "0.2.109-mirror.5"), None);
    assert_eq!(failure_to_show(&file, "0.2.109"), None);
    assert!(failure_to_show(&file, "0.2.109-mirror.4").is_some());
}

/// A launcher that couldn't be started again after a failed install: both are recorded.
#[test]
fn a_failed_restart_keeps_the_install_failure() {
    let spawn = std::io::Error::other("no such file");
    assert_eq!(not_restarted(&Ok(()), &spawn), "no such file");
    let both = not_restarted(&Err("not installed: refused".into()), &spawn);
    assert!(both.starts_with("not installed: refused\n") && both.contains("no such file"));
}
