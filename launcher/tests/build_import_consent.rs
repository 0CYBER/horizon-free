//! An unsigned game build is installed only with the player's explicit trust: the generic import
//! (`instance import`, which is also the agents' `instance_import` tool) refuses it, and
//! `import-build` takes it only with --trust-unsigned.
use std::{fs, path::Path, process::Command};

fn run(home: &Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_horizon-launcher"))
        .args(args)
        .current_dir(home)
        .env("HORIZON_HOME", home.join("game"))
        .env("HORIZON_LAUNCHER_HOME", home.join("launcher"))
        .env("XDG_DATA_HOME", home.join("data"))
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env("HORIZON_LAUNCHER_TRASH", home.join("trash"))
        .env("HORIZON_LAUNCHER_CLIPBOARD", home.join("clipboard"))
        .env("HORIZON_LAUNCHER_DESKTOP", home.join("desktop"))
        .env("HORIZON_LAUNCHER_NO_SELF_UPDATE", "1")
        .env("HORIZON_NO_AUDIO", "1")
        .output()
        .unwrap()
}

/// `versions --installed --json`: the installed versions and the selected one.
fn versions(home: &Path) -> serde_json::Value {
    let output = run(home, &["versions", "--installed", "--json"]);
    assert!(output.status.success(), "{output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn an_unsigned_build_is_installed_only_with_explicit_trust() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let base = home.join("launcher/versions/v2026.12.05");
    fs::create_dir_all(&base).unwrap();
    fs::write(base.join("research-lock.json"), b"lock").unwrap();
    fs::write(base.join(".installed"), b"").unwrap();
    // A program as this platform's are, carrying the game's identity signature.
    let magic: &[u8] = if cfg!(windows) {
        b"MZ"
    } else if cfg!(target_os = "macos") {
        &[0xcf, 0xfa, 0xed, 0xfe]
    } else {
        b"\x7fELF"
    };
    let program = home.join(format!("horizon-client{}", std::env::consts::EXE_SUFFIX));
    fs::write(
        &program,
        [
            magic,
            &horizon_platform::mod_package::game_identity::MARK[..],
        ]
        .concat(),
    )
    .unwrap();
    let program = program.to_str().unwrap();
    let before = versions(home);
    assert_eq!(before["installed"], serde_json::json!(["v2026.12.05"]));

    for args in [
        &["instance", "import", program][..],
        &["import-build", program],
    ] {
        let output = run(home, args);
        assert!(!output.status.success(), "{args:?}: {output:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("--trust-unsigned"),
            "{args:?}: {output:?}"
        );
        assert_eq!(versions(home), before, "{args:?}");
    }

    let output = run(
        home,
        &["import-build", program, "--trust-unsigned", "--json"],
    );
    assert!(output.status.success(), "{output:?}");
    let imported: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let tag = imported["imported"].as_str().unwrap();
    assert!(tag.starts_with("imported-"), "{tag}");
    let after = versions(home);
    assert_eq!(after["selected"], tag);
    assert!(after["installed"]
        .as_array()
        .unwrap()
        .iter()
        .any(|v| v == tag));
}
