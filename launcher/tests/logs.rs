//! `horizon-launcher logs`: the end of the game's latest.log, and its newest crash report.
use std::path::Path;
use std::process::Command;

fn logs(root: &Path, args: &[&str]) -> (bool, String, String) {
    run(root, "logs", args)
}

fn run(root: &Path, command: &str, args: &[&str]) -> (bool, String, String) {
    // Every folder in scratch: startup migrates the launcher's settings before `logs` runs.
    let out = Command::new(env!("CARGO_BIN_EXE_horizon-launcher"))
        .arg(command)
        .current_dir(root)
        .args(args)
        .env("USER", "synthetic-runner")
        .env("USERNAME", "synthetic-runner")
        .env("LOGNAME", "synthetic-runner")
        .env("HORIZON_HOME", root.join("game"))
        .env("HORIZON_LAUNCHER_HOME", root.join("launcher"))
        .env("XDG_DATA_HOME", root.join("data"))
        .env("XDG_CONFIG_HOME", root.join("config"))
        .env("HORIZON_LAUNCHER_TRASH", root.join("trash"))
        .env("HORIZON_LAUNCHER_CLIPBOARD", root.join("clipboard"))
        .env("HORIZON_LAUNCHER_DESKTOP", root.join("desktop"))
        .env("HORIZON_LAUNCHER_NO_SELF_UPDATE", "1")
        .env("HORIZON_NO_AUDIO", "1")
        .output()
        .unwrap();
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn launcher_log_records_failures_without_arguments_and_reading_it_does_not_append() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let (ok, _, _) = run(root, "prepare", &["--version", "synthetic-private-tag"]);
    assert!(!ok);
    let path = root.join("launcher/logs/launcher.log");
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("Launcher started"));
    assert!(!text.contains("synthetic-private-tag"));
    let (ok, out, err) = logs(root, &["--launcher", "--json", "--lines", "1"]);
    assert!(ok, "{err}");
    let json: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(std::path::Path::new(json["path"].as_str().unwrap()), path);
    assert_eq!(json["text"].as_str().unwrap().lines().count(), 1);
    assert!(json["text"]
        .as_str()
        .unwrap()
        .ends_with("ERROR CLI prepare: failed\n"));
    assert!(!logs(root, &["--launcher", "--crash"]).0);
    assert_eq!(std::fs::read_to_string(path).unwrap(), text);
}

#[test]
fn the_first_launcher_entry_already_hides_private_world_names() {
    let dir = tempfile::tempdir().unwrap();
    // A name matching ordinary diagnostics makes the initial scrub observable without
    // putting any player-supplied values into the launcher's messages.
    std::fs::create_dir_all(dir.path().join("game/saves/Launcher")).unwrap();
    let (ok, _, _) = run(dir.path(), "prepare", &["--version", "not-installed"]);
    assert!(!ok);
    let text = std::fs::read_to_string(dir.path().join("launcher/logs/launcher.log")).unwrap();
    assert!(text
        .lines()
        .next()
        .unwrap()
        .ends_with("INFO <private> started"));
    assert!(!text.contains("Launcher"));
}

#[test]
fn logs_prints_the_log_tail_and_the_newest_crash_report() {
    let root = tempfile::tempdir().unwrap();
    let home = root.path().join("game");

    let (ok, _, err) = logs(root.path(), &[]);
    assert!(!ok);
    assert!(err.contains("latest.log"), "{err}");

    std::fs::create_dir_all(home.join("logs")).unwrap();
    let text: String = (1..=150)
        .map(|i| format!("[10:00:00] [Render thread/INFO]: line {i}\n"))
        .collect();
    std::fs::write(home.join("logs/latest.log"), text).unwrap();
    let (ok, out, _) = logs(root.path(), &[]);
    assert!(ok);
    assert_eq!(out.lines().count(), 100);
    assert!(out.starts_with("[10:00:00] [Render thread/INFO]: line 51\n"));
    let (_, out, _) = logs(root.path(), &["--lines", "1"]);
    assert_eq!(out, "[10:00:00] [Render thread/INFO]: line 150\n");
    let (_, out, _) = logs(root.path(), &["--json", "--lines", "1"]);
    let json: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(json["text"], "[10:00:00] [Render thread/INFO]: line 150\n");
    assert!(json["path"].as_str().unwrap().ends_with("latest.log"));

    let (ok, _, err) = logs(root.path(), &["--crash"]);
    assert!(!ok);
    assert!(err.contains("No crash report"), "{err}");
    std::fs::create_dir_all(home.join("crash-reports")).unwrap();
    std::fs::write(
        home.join("crash-reports/crash-2026-10-13_08.00.00-client.txt"),
        "old\n",
    )
    .unwrap();
    std::fs::write(
        home.join("crash-reports/crash-2026-10-14_08.00.00-client.txt"),
        "new\n",
    )
    .unwrap();
    let (ok, out, _) = logs(root.path(), &["--crash"]);
    assert!(ok);
    assert_eq!(out, "new\n");
}
