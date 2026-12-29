//! `horizon-ctl launch`: find a Horizon to start and start it with a control
//! socket. Mirrors where the launcher puts things (launcher/src/backend.rs):
//! versions under `<launcher home>/versions/<tag>`, each with its prepared
//! resources in `.local/horizon-client/<minecraft version>` and run from the
//! game home, where saves and options.txt live.
use std::{
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use horizon_client::logging::{data_dir, game_home};
use serde_json::{Value, json};

#[cfg(windows)]
pub(super) const CLIENT: &str = "horizon-client.exe";
#[cfg(not(windows))]
pub(super) const CLIENT: &str = "horizon-client";

pub fn launcher_home() -> PathBuf {
    match std::env::var_os("HORIZON_LAUNCHER_HOME").filter(|h| !h.is_empty()) {
        Some(h) => PathBuf::from(h),
        None => data_dir().join("horizon-launcher"),
    }
}
/// Orders tags as the launcher does (`release_order` in launcher/src/backend.rs): a Nightly
/// (`nightly-<date>-<commit>`) by its date above every release, then the 0.2 line (`v0.2.80`), then
/// the date tags before it (`v2026.10.13.1`); a pre-release suffix is ignored.
pub fn version_order(tag: &str) -> (u8, Vec<u64>) {
    let numbers = |text: &str, by: char| -> Vec<u64> {
        text.split(by).map(|p| p.parse().unwrap_or(0)).collect()
    };
    if let Some(date) = tag.strip_prefix("nightly-") {
        return (2, numbers(date, '-').into_iter().take(3).collect());
    }
    let version = tag.trim_start_matches('v').split('-').next();
    let parts = numbers(version.unwrap_or(""), '.');
    (u8::from(parts[0] < 1000), parts)
}

/// Installed launcher versions, newest first.
pub fn installed(versions: &Path) -> Vec<String> {
    let mut tags: Vec<String> = std::fs::read_dir(versions)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().join(".installed").exists() && e.path().join(CLIENT).exists())
        .filter_map(|e| e.file_name().into_string().ok())
        .collect();
    tags.sort_by_key(|t| std::cmp::Reverse(version_order(t)));
    tags
}

/// A folder's prepared resources, as the launcher prepares them.
pub fn prepared_resources(dir: &Path) -> Option<PathBuf> {
    let version = std::fs::read_to_string(dir.join("research-lock.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| v["minecraft"]["version"].as_str().map(str::to_owned))
        .unwrap_or_else(|| horizon_core::VANILLA_VERSION.into());
    let resources = dir.join(".local/horizon-client").join(version);
    resources
        .join("horizon-resources.json")
        .exists()
        .then_some(resources)
}

#[derive(Debug, PartialEq)]
pub struct Install {
    pub game: PathBuf,
    /// Passed as --resources unless the caller gave their own.
    pub resources: Option<PathBuf>,
    /// The working directory (the game home for prepared installs).
    pub cwd: Option<PathBuf>,
    pub source: &'static str,
    pub version: Option<String>,
}

/// Which game to start: an explicit binary, the one beside horizon-ctl, or a
/// launcher install.
pub fn find(
    game: Option<&Path>,
    version: Option<&str>,
    beside: Option<&Path>,
    launcher: &Path,
) -> Result<Install, String> {
    let prepared = |dir: &Path, source, version| {
        let resources = prepared_resources(dir);
        Install {
            game: dir.join(CLIENT),
            cwd: resources.as_ref().map(|_| game_home()),
            resources,
            source,
            version,
        }
    };
    if let Some(game) = game {
        if !game.is_file() {
            return Err(format!("{} is not a file", game.display()));
        }
        let dir = game.parent().unwrap_or(Path::new("."));
        let mut install = prepared(dir, "--game", None);
        install.game = game.to_owned();
        return Ok(install);
    }
    let versions = launcher.join("versions");
    if version.is_none()
        && let Some(dir) = beside
        && dir.join(CLIENT).is_file()
    {
        return Ok(prepared(dir, "beside horizon-ctl", None));
    }
    let tags = installed(&versions);
    let tag = match version {
        Some(v) => {
            let want = if v.starts_with('v') { v.to_owned() } else { format!("v{v}") };
            tags.iter()
                .find(|t| **t == want || **t == v)
                .cloned()
                .ok_or_else(|| format!("version {v} is not installed in {} (installed: {tags:?})", versions.display()))?
        }
        None => tags.first().cloned().ok_or_else(|| {
            format!(
                "no Horizon found: no horizon-client beside horizon-ctl and no version installed by the launcher in {}. Install one with the launcher (horizon-launcher install latest) or pass --game PATH.",
                versions.display()
            )
        })?,
    };
    let dir = versions.join(&tag);
    let install = prepared(&dir, "launcher", Some(tag.clone()));
    if install.resources.is_none() {
        return Err(format!(
            "{tag} is installed but not prepared; prepare it in the launcher first (horizon-launcher prepare {tag})"
        ));
    }
    Ok(install)
}

pub struct Options {
    pub game: Option<PathBuf>,
    pub version: Option<String>,
    pub wait: bool,
    pub game_args: Vec<String>,
}

pub fn parse(args: &[String]) -> Result<Options, String> {
    let mut o = Options {
        game: None,
        version: None,
        wait: false,
        game_args: Vec::new(),
    };
    let mut i = 0;
    while i < args.len() {
        let value = |i: usize| {
            args.get(i + 1)
                .cloned()
                .ok_or_else(|| format!("{} needs a value", args[i]))
        };
        match args[i].as_str() {
            "--game" => {
                o.game = Some(value(i)?.into());
                i += 1;
            }
            "--version" => {
                o.version = Some(value(i)?);
                i += 1;
            }
            "--wait" | "--wait-ready" => o.wait = true,
            other => o.game_args.push(other.to_owned()),
        }
        i += 1;
    }
    Ok(o)
}

/// Start the game and wait for its control endpoint; Ok(reply) or Err(reply).
pub fn launch(socket: &Path, args: &[String]) -> Result<Value, Value> {
    let cwd = std::env::current_dir()
        .map_err(|e| json!({ "error": format!("the current directory: {e}"), "kind": "launch" }))?;
    launch_from(&cwd, socket, args)
}

/// [`launch`] for a caller in `cwd`. A launcher install runs the game in the game home, so a relative
/// socket, `--game` or `--resources` would name one file here and another there: all are made absolute.
fn launch_from(cwd: &Path, socket: &Path, args: &[String]) -> Result<Value, Value> {
    // A Windows drive-relative `C:ctl.sock` stays relative after the join: `absolute` resolves it against the
    // ctl's directory on that drive, as the ctl's own opens would.
    let socket = &std::path::absolute(cwd.join(socket)).map_err(
        |e| json!({ "error": format!("--socket {}: {e}", socket.display()), "kind": "usage" }),
    )?;
    let mut o = parse(args).map_err(|e| json!({ "error": e, "kind": "usage" }))?;
    let absolute = |flag: &str, path: &Path| {
        std::path::absolute(cwd.join(path)).map_err(
            |e| json!({ "error": format!("{flag} {}: {e}", path.display()), "kind": "usage" }),
        )
    };
    if let Some(game) = &mut o.game {
        *game = absolute("--game", game)?;
    }
    if let Some(at) = o.game_args.iter().position(|a| a == "--resources")
        && let Some(resources) = o.game_args.get_mut(at + 1)
    {
        let path = absolute("--resources", Path::new(resources.as_str()))?;
        *resources = path.to_string_lossy().into_owned();
    }
    horizon_client::control::check_path(socket).map_err(
        |e| json!({ "error": format!("--socket {}: {e}", socket.display()), "kind": "usage" }),
    )?;
    match horizon_client::control::connect(socket) {
        Ok(_) => {
            return Err(json!({
                "error": format!("a game is already listening on {}; quit it first or pass another --socket", socket.display()),
                "kind": "connection",
            }));
        }
        // A trust failure (a socket another user could write to, or not this
        // user's) is not "no running game": starting another game beside it
        // would fight over the endpoint. Surface it instead.
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            return Err(json!({
                "error": format!("{}: {e}", socket.display()),
                "kind": "connection",
            }));
        }
        Err(_) => {}
    }
    let exe = std::env::current_exe().ok();
    let beside = exe.as_deref().and_then(Path::parent);
    let install = find(
        o.game.as_deref(),
        o.version.as_deref(),
        beside,
        &launcher_home(),
    )
    .map_err(|e| json!({ "error": e, "kind": "launch" }))?;
    // Exclusive: a file or symlink planted at the log's name (the socket directory may
    // be shared) is kept, and the log takes a random sibling name instead. The game
    // writes through this handle, so it never reopens the name either.
    let (log, file) = crate::secure_temp::create_new_with_random_retry(&socket.with_extension("log"))
        .map_err(|e| {
            json!({ "error": format!("{}: {e}", socket.with_extension("log").display()), "kind": "launch" })
        })?;
    let mut cmd = Command::new(&install.game);
    let gave_resources = o.game_args.iter().any(|a| a == "--resources");
    if let Some(resources) = install.resources.as_ref().filter(|_| !gave_resources) {
        cmd.arg("--resources").arg(resources);
    }
    if let Some(cwd) = &install.cwd {
        let _ = std::fs::create_dir_all(cwd);
        cmd.current_dir(cwd);
    }
    let stderr = file
        .try_clone()
        .map_err(|e| json!({ "error": e.to_string(), "kind": "launch" }))?;
    // Windows: the game would otherwise hold our caller's pipes open (horizon-threads).
    #[cfg(windows)]
    horizon_threads::keep_stdio_from_children();
    let mut child = cmd
        .args(&o.game_args)
        .arg("--control-socket")
        .arg(socket)
        .stdin(Stdio::null())
        .stdout(file)
        .stderr(stderr)
        .spawn()
        .map_err(
            |e| json!({ "error": format!("{}: {e}", install.game.display()), "kind": "launch" }),
        )?;
    let deadline = Instant::now() + Duration::from_secs(300);
    let info = json!({
        "pid": child.id(),
        "socket": socket,
        "log": log,
        "game": install.game,
        "source": install.source,
        "version": install.version,
        "resources": install.resources,
        "home": install.cwd,
    });
    while Instant::now() < deadline {
        if horizon_client::control::connect(socket).is_ok() {
            let mut reply = json!({ "ok": true });
            reply
                .as_object_mut()
                .unwrap()
                .extend(info.as_object().unwrap().clone());
            return Ok(reply);
        }
        if let Ok(Some(status)) = child.try_wait() {
            // Read lossily: a path or a driver's message in it needn't be UTF-8.
            let tail = horizon_client::logging::tail(&log, 15).unwrap_or_default();
            return Err(json!({
                "error": format!("the game exited ({status}) before opening the control socket"),
                "kind": "launch",
                "log_tail": tail,
                "log": log,
            }));
        }
        thread::sleep(Duration::from_millis(100));
    }
    Err(
        json!({ "error": "control socket did not open within 300 seconds", "kind": "launch", "log": log }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Refused up front: a usage error, with no game started and no log beside the socket.
    #[cfg(unix)]
    #[test]
    #[ignore = "daily"]
    fn launch_refuses_a_socket_path_too_long() {
        let dir = temp("long-socket");
        let socket = dir.join(format!("{}.sock", "x".repeat(150)));
        let reply = launch(&socket, &[]).unwrap_err();
        assert_eq!(reply["kind"], "usage", "{reply}");
        assert!(reply["error"].as_str().unwrap().contains("too long"));
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
    }

    /// What the game wrote before it ended is reported even where a line of it isn't UTF-8.
    #[cfg(unix)]
    #[test]
    #[ignore = "daily"]
    fn launch_reports_the_end_of_a_log_that_is_not_utf_8() {
        use std::os::unix::fs::PermissionsExt;
        let dir = temp("log-not-utf-8");
        let game = dir.join(CLIENT);
        let script =
            "#!/bin/sh\nprintf 'no such folder: caf\\351\\nno graphics card\\n' >&2\nexit 1\n";
        std::fs::write(&game, script).unwrap();
        std::fs::set_permissions(&game, std::fs::Permissions::from_mode(0o755)).unwrap();
        let args = ["--game".to_owned(), game.display().to_string()];
        let reply = launch(&dir.join("ctl.sock"), &args).unwrap_err();
        assert_eq!(reply["kind"], "launch", "{reply}");
        assert_eq!(
            reply["log_tail"],
            json!(["no such folder: caf\u{fffd}", "no graphics card"]),
        );
    }

    /// The game starts in another directory than the caller's, yet gets the socket the ctl polls.
    #[cfg(unix)]
    #[test]
    #[ignore = "daily"]
    fn launch_gives_the_game_a_relative_socket_as_an_absolute_path() {
        use std::os::unix::fs::PermissionsExt;
        let caller = temp("relative-socket");
        let game = temp("relative-socket-game").join(CLIENT);
        let seen = game.with_file_name("args");
        let script = format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\nexit 1\n",
            seen.display()
        );
        std::fs::write(&game, script).unwrap();
        std::fs::set_permissions(&game, std::fs::Permissions::from_mode(0o755)).unwrap();
        let args = ["--game".to_owned(), game.display().to_string()];
        let reply = launch_from(&caller, Path::new("ctl.sock"), &args).unwrap_err();
        assert_eq!(reply["kind"], "launch", "{reply}");
        let seen = std::fs::read_to_string(&seen).unwrap();
        let given = seen.lines().skip_while(|a| *a != "--control-socket").nth(1);
        assert_eq!(
            given,
            Some(caller.join("ctl.sock").to_str().unwrap()),
            "{seen}"
        );
        assert!(caller.join("ctl.log").is_file(), "{reply}");
        let _ = std::fs::remove_dir_all(caller);
        let _ = std::fs::remove_dir_all(game.parent().unwrap());
    }

    /// A prepared install runs in the game home, so a relative `--game` has to be resolved from the
    /// caller's directory first.
    #[cfg(unix)]
    #[test]
    #[ignore = "daily"] // starts processes
    fn launch_starts_a_prepared_game_given_by_a_relative_path() {
        use std::os::unix::fs::PermissionsExt;
        let caller = temp("relative-game");
        let build = fake_version(&caller, "build", true);
        let seen = build.join("args");
        let script = format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\nexit 1\n",
            seen.display()
        );
        std::fs::write(build.join(CLIENT), script).unwrap();
        std::fs::set_permissions(build.join(CLIENT), std::fs::Permissions::from_mode(0o755))
            .unwrap();
        // Relative to `caller`, which isn't this process's directory.
        let mut args = vec!["--game".to_owned(), format!("build/{CLIENT}")];
        for resources in [
            build.join(".local/horizon-client/26.3"),
            caller.join("custom"),
        ] {
            let reply = launch_from(&caller, Path::new("ctl.sock"), &args).unwrap_err();
            let seen = std::fs::read_to_string(&seen).unwrap_or_else(|e| panic!("{e}: {reply}"));
            let given = seen.lines().skip_while(|a| *a != "--resources").nth(1);
            assert_eq!(given, resources.to_str(), "{seen}");
            args.extend(["--resources".to_owned(), "custom".to_owned()]);
        }
        let _ = std::fs::remove_dir_all(caller);
    }

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("horizon-ctl-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }
    fn fake_version(versions: &Path, tag: &str, prepared: bool) -> PathBuf {
        let dir = versions.join(tag);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(CLIENT), "").unwrap();
        std::fs::write(dir.join(".installed"), "").unwrap();
        std::fs::write(
            dir.join("research-lock.json"),
            r#"{"minecraft":{"version":"26.3"}}"#,
        )
        .unwrap();
        if prepared {
            let res = dir.join(".local/horizon-client/26.3");
            std::fs::create_dir_all(&res).unwrap();
            std::fs::write(res.join("horizon-resources.json"), "{}").unwrap();
        }
        dir
    }

    #[test]
    fn versions_sort_newest_first() {
        let home = temp("sort");
        let versions = home.join("versions");
        for tag in ["v2026.9.30", "v2026.10.13", "v2026.10.13.1", "v2026.10.2"] {
            fake_version(&versions, tag, true);
        }
        assert_eq!(
            installed(&versions),
            ["v2026.10.13.1", "v2026.10.13", "v2026.10.2", "v2026.9.30"]
        );
        let install = find(None, None, None, &home).unwrap();
        assert_eq!(install.version.as_deref(), Some("v2026.10.13.1"));
        assert!(
            install
                .resources
                .unwrap()
                .ends_with(".local/horizon-client/26.3")
        );
        assert_eq!(install.cwd, Some(game_home()));
        let picked = find(None, Some("2026.10.2"), None, &home).unwrap();
        assert_eq!(picked.version.as_deref(), Some("v2026.10.2"));
        assert!(find(None, Some("v1.0"), None, &home).is_err());
        let _ = std::fs::remove_dir_all(home);
    }

    /// The launcher's order (`release_order` in launcher/src/backend.rs).
    #[test]
    fn a_nightly_is_newer_than_every_release_and_an_older_nightly() {
        let home = temp("nightly");
        let versions = home.join("versions");
        for tag in [
            "nightly-2026-12-20-1a2b3c4d",
            "v0.2.80",
            "nightly-2026-12-28-5e6f7a8b",
            "v2026.10.13",
            "nightly-2026-11-30-9c0d1e2f",
        ] {
            fake_version(&versions, tag, true);
        }
        assert_eq!(
            installed(&versions),
            [
                "nightly-2026-12-28-5e6f7a8b",
                "nightly-2026-12-20-1a2b3c4d",
                "nightly-2026-11-30-9c0d1e2f",
                "v0.2.80",
                "v2026.10.13",
            ]
        );
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn a_game_beside_ctl_wins_and_dev_builds_keep_the_directory() {
        let home = temp("beside");
        fake_version(&home.join("versions"), "v2026.10.13", true);
        let build = temp("build");
        std::fs::write(build.join(CLIENT), "").unwrap();
        let install = find(None, None, Some(&build), &home).unwrap();
        assert_eq!(install.source, "beside horizon-ctl");
        assert_eq!((install.resources, install.cwd), (None, None));
        // --version always means a launcher install.
        assert_eq!(
            find(None, Some("v2026.10.13"), Some(&build), &home)
                .unwrap()
                .source,
            "launcher"
        );
        let _ = std::fs::remove_dir_all(home);
        let _ = std::fs::remove_dir_all(build);
    }

    #[test]
    fn unprepared_or_missing_installs_explain_themselves() {
        let home = temp("unprepared");
        assert!(
            find(None, None, None, &home)
                .unwrap_err()
                .contains("no Horizon found")
        );
        fake_version(&home.join("versions"), "v2026.10.13", false);
        assert!(
            find(None, None, None, &home)
                .unwrap_err()
                .contains("not prepared")
        );
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn launch_options_pass_the_rest_to_the_game() {
        let args: Vec<String> = ["--world", "A", "--version", "v1", "--wait", "--seed", "3"]
            .map(String::from)
            .to_vec();
        let o = parse(&args).unwrap();
        assert_eq!(o.version.as_deref(), Some("v1"));
        assert!(o.wait);
        assert_eq!(o.game_args, ["--world", "A", "--seed", "3"]);
        assert!(parse(&["--game".to_owned()]).is_err());
    }
}
