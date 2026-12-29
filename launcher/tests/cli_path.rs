//! `horizon-launcher cli-path`: the command line tool's link and PATH line, installed once.
#![cfg(unix)]

use std::path::Path;
use std::process::Command;

fn cli_path(home: &Path, shell: &str, config: Option<&Path>, args: &[&str]) -> String {
    let mut command = Command::new(env!("CARGO_BIN_EXE_horizon-launcher"));
    if let Some(config) = config {
        command.env("XDG_CONFIG_HOME", config);
    } else {
        command.env_remove("XDG_CONFIG_HOME");
    }
    let out = command
        .arg("cli-path")
        .args(args)
        .env("HOME", home)
        .env("SHELL", shell)
        .env("HORIZON_LAUNCHER_HOME", home.join("launcher"))
        .env("HORIZON_HOME", home.join("game"))
        .env("XDG_DATA_HOME", home.join("data"))
        .env("PATH", "/usr/bin:/bin")
        .current_dir(home)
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

    let said = cli_path(home, "/bin/zsh", Some(&home.join("config")), &[]);
    assert!(said.contains("horizon-launcher"), "{said}");
    assert!(link.symlink_metadata().unwrap().file_type().is_symlink());
    let line = std::fs::read_to_string(&profile).unwrap();
    assert_eq!(line.matches("# Horizon command line tool").count(), 1);

    // Again: nothing doubles.
    cli_path(home, "/bin/zsh", Some(&home.join("config")), &[]);
    assert_eq!(std::fs::read_to_string(&profile).unwrap(), line);

    cli_path(home, "/bin/zsh", Some(&home.join("config")), &["--remove"]);
    assert!(link.symlink_metadata().is_err());
    assert!(!std::fs::read_to_string(&profile)
        .unwrap()
        .contains("Horizon"));
}

#[test]
fn fish_uses_its_xdg_config_home() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let config = home.join("custom config");
    let active = config.join("fish/conf.d/horizon.fish");
    let legacy = home.join(".config/fish/conf.d/horizon.fish");
    let link = home.join(".local/bin/horizon-launcher");

    // Removing before setup must not create either fish configuration directory.
    cli_path(home, "/bin/fish", Some(&config), &["--remove"]);
    assert!(!active.parent().unwrap().exists());
    assert!(!legacy.parent().unwrap().exists());

    // Start with a user's existing snippet, including a non-UTF-8 comment.
    let original = b"# caf\xe9\r\nset -gx EDITOR vi\r\n";
    std::fs::create_dir_all(active.parent().unwrap()).unwrap();
    std::fs::write(&active, original).unwrap();
    cli_path(home, "/bin/fish", Some(&config), &[]);
    let installed = std::fs::read(&active).unwrap();
    let added = std::str::from_utf8(installed.strip_prefix(original).unwrap()).unwrap();
    assert!(
        added.starts_with("fish_add_path --path --prepend "),
        "{added}"
    );
    assert!(
        added.contains(home.join(".local/bin").to_str().unwrap()),
        "{added}"
    );
    assert!(added.ends_with("# Horizon command line tool\n"), "{added}");
    assert_eq!(added.lines().count(), 1);
    assert!(link.symlink_metadata().unwrap().file_type().is_symlink());
    assert!(!legacy.exists());

    cli_path(home, "/bin/fish", Some(&config), &[]);
    assert_eq!(std::fs::read(&active).unwrap(), installed);

    // A previous launcher could have put the same line in the old, default location.
    let legacy_original = b"# keep this too\n";
    std::fs::create_dir_all(legacy.parent().unwrap()).unwrap();
    let mut legacy_bytes = legacy_original.to_vec();
    legacy_bytes.extend_from_slice(added.as_bytes());
    std::fs::write(&legacy, legacy_bytes).unwrap();
    cli_path(home, "/bin/fish", Some(&config), &["--remove"]);
    assert!(link.symlink_metadata().is_err());
    assert_eq!(std::fs::read(&active).unwrap(), original);
    assert_eq!(std::fs::read(&legacy).unwrap(), legacy_original);
}

#[test]
fn fish_falls_back_to_home_config_when_xdg_is_unset_empty_or_relative() {
    for config in [
        None,
        Some(Path::new("")),
        Some(Path::new("relative config")),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let profile = home.join(".config/fish/conf.d/horizon.fish");
        cli_path(home, "/bin/fish", config, &[]);
        assert!(std::fs::read_to_string(&profile)
            .unwrap()
            .ends_with("# Horizon command line tool\n"));
        assert!(!home
            .join("relative config/fish/conf.d/horizon.fish")
            .exists());
        cli_path(home, "/bin/fish", config, &["--remove"]);
        assert_eq!(std::fs::read(&profile).unwrap(), b"");
    }
}
