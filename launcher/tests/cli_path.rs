//! `horizon-launcher cli-path`: the command line tool's link and PATH line, installed once.
#![cfg(unix)]

use std::path::Path;
use std::process::Command;

fn cli_path(home: &Path, args: &[&str]) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_horizon-launcher"))
        .arg("cli-path")
        .args(args)
        .env("HOME", home)
        .env("SHELL", "/bin/zsh")
        .env("HORIZON_LAUNCHER_HOME", home.join("launcher"))
        .env("HORIZON_HOME", home.join("game"))
        .env("XDG_DATA_HOME", home.join("data"))
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env("HORIZON_LAUNCHER_TRASH", home.join("trash"))
        .env("HORIZON_LAUNCHER_CLIPBOARD", home.join("clipboard"))
        .env("HORIZON_LAUNCHER_DESKTOP", home.join("desktop"))
        .env("HORIZON_LAUNCHER_NO_SELF_UPDATE", "1")
        .env("HORIZON_NO_AUDIO", "1")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[test]
fn the_command_line_tool_is_linked_and_on_the_path_once() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let link = home.join(".local/bin/horizon-launcher");
    let profile = home.join(".zshrc");

    let said = cli_path(home, &[]);
    assert!(said.contains("horizon-launcher"), "{said}");
    assert!(link.symlink_metadata().unwrap().file_type().is_symlink());
    let line = std::fs::read_to_string(&profile).unwrap();
    assert_eq!(line.matches("# Horizon command line tool").count(), 1);

    // Again: nothing doubles.
    cli_path(home, &[]);
    assert_eq!(std::fs::read_to_string(&profile).unwrap(), line);

    cli_path(home, &["--remove"]);
    assert!(link.symlink_metadata().is_err());
    assert!(!std::fs::read_to_string(&profile)
        .unwrap()
        .contains("Horizon"));
}
