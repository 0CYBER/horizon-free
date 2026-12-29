//! Horizon-free: no account that owns Minecraft: Java Edition is needed. `horizon-launcher
//! play` and the MCP server's play ask for an unprepared version to be prepared instead of
//! refusing, and `prepare --download` fetches from Mojang without the owner gate.
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

/// The gate upstream has and the fork removed: these tests fail if it comes back.
const REFUSED: &str = "Sign in with a Microsoft account that owns Minecraft: Java Edition to play.";

/// Fresh homes with one installed (not prepared) version and an offline name, as a player who
/// played offline before the gate has.
fn home(name: &str) -> PathBuf {
    let root =
        std::env::temp_dir().join(format!("horizon-owner-gate-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let version = root.join("launcher/versions/v2026.10.27.01");
    std::fs::create_dir_all(&version).unwrap();
    std::fs::write(version.join(".installed"), "").unwrap();
    std::fs::write(
        root.join("launcher/accounts.json"),
        r#"{"accounts":[],"selected":null,"offline":["Builder_1"],"offline_selected":"Builder_1"}"#,
    )
    .unwrap();
    root
}

fn launcher(root: &Path, args: &[&str]) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_horizon-launcher"));
    cmd.args(args)
        .env("HORIZON_HOME", root.join("game"))
        .env("HORIZON_LAUNCHER_HOME", root.join("launcher"))
        .env("XDG_DATA_HOME", root.join("data"))
        .env("XDG_CONFIG_HOME", root.join("config"))
        .env("HORIZON_LAUNCHER_NO_SELF_UPDATE", "1")
        .env("HORIZON_NO_AUDIO", "1")
        .env("HORIZON_TELEMETRY_URL", "off")
        // Memory only: the test never reads the player's keychain.
        .env("HORIZON_NO_KEYCHAIN", "1")
        .env("HORIZON_MSA_CLIENT_ID", "test-client");
    cmd
}

fn text(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr)
}

#[test]
fn the_cli_asks_to_prepare_instead_of_refusing() {
    let root = home("cli");
    let out = launcher(&root, &["play"]).output().unwrap();
    let said = text(&out);
    assert!(!out.status.success(), "{said}");
    assert!(!said.contains(REFUSED), "{said}");
    assert!(said.contains("is not prepared yet"), "{said}");
    assert!(
        said.contains("horizon-launcher prepare --version v2026.10.27.01"),
        "{said}"
    );
    // Nothing of the game ran, and the offline name is still there.
    assert!(!root.join("game/sessions").exists());
    let accounts = std::fs::read_to_string(root.join("launcher/accounts.json")).unwrap();
    assert!(accounts.contains("Builder_1"), "{accounts}");
    let _ = std::fs::remove_dir_all(&root);
}

/// The fork downloads 26.3 from Mojang without an owner, so this one now really downloads the
/// game (hundreds of megabytes): it only runs by hand, on a machine where that is wanted.
#[test]
#[ignore = "Horizon-free downloads 26.3 from Mojang without an owner: this needs the network"]
fn prepare_download_does_not_ask_for_a_sign_in() {
    let root = home("prepare-download");
    std::fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../research-lock.json"),
        root.join("launcher/versions/v2026.10.27.01/research-lock.json"),
    )
    .unwrap();
    let out = launcher(
        &root,
        &["prepare", "--download", "--version", "v2026.10.27.01"],
    )
    .current_dir(&root)
    .env("HOME", &root)
    .env("HORIZON_LAUNCHER_TRASH", root.join("trash"))
    .env("HORIZON_LAUNCHER_CLIPBOARD", root.join("clipboard"))
    .env("HORIZON_LAUNCHER_DESKTOP", root.join("desktop"))
    .output()
    .unwrap();
    let said = text(&out);
    assert_eq!(out.status.code(), Some(0), "{said}");
    assert!(!said.contains(REFUSED), "{said}");
    assert!(root.join("launcher/minecraft").exists(), "{said}");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn the_mcp_server_asks_to_prepare_instead_of_refusing() {
    let root = home("mcp");
    let mut child = launcher(&root, &["mcp"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let requests = [
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#,
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"play","arguments":{}}}"#,
    ];
    let mut stdin = child.stdin.take().unwrap();
    for r in requests {
        writeln!(stdin, "{r}").unwrap();
    }
    drop(stdin);
    let out = child.wait_with_output().unwrap();
    let reply = String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap())
        .find(|v| v["id"] == 2)
        .expect("a reply to play");
    assert_eq!(reply["result"]["isError"], true, "{reply}");
    let said = reply["result"]["content"][0]["text"].as_str().unwrap();
    assert!(!said.contains(REFUSED), "{said}");
    assert!(said.contains("is not prepared yet"), "{said}");
    let _ = std::fs::remove_dir_all(&root);
}

#[cfg(target_os = "linux")]
#[test]
fn steam_play_requires_the_exact_instance_and_a_minecraft_owner() {
    let root = home("steam");
    let run = |args: &[&str]| {
        launcher(&root, args)
            .current_dir(&root)
            .env("HOME", &root)
            .env("HORIZON_LAUNCHER_TRASH", root.join("trash"))
            .env("HORIZON_LAUNCHER_CLIPBOARD", root.join("clipboard"))
            .env("HORIZON_LAUNCHER_DESKTOP", root.join("desktop"))
            .env_remove("DISPLAY")
            .env_remove("WAYLAND_DISPLAY")
            .output()
            .unwrap()
    };
    // "horizon" is the default id. Its display name can change.
    let renamed = run(&["instance", "rename", "horizon", "雪 and caves"]);
    assert!(renamed.status.success(), "{}", text(&renamed));
    let play = run(&["play", "--steam-instance=aG9yaXpvbg"]);
    assert!(!play.status.success());
    assert!(text(&play).contains("雪 and caves"), "{}", text(&play));
    assert!(text(&play).contains(REFUSED), "{}", text(&play));
    // "missing" used to be a shortcut's id. Someone else's display name
    // must not reach the owner gate in its place.
    let renamed = run(&["instance", "rename", "horizon", "missing"]);
    assert!(renamed.status.success(), "{}", text(&renamed));
    let gone = run(&["play", "--steam-instance=bWlzc2luZw"]);
    assert!(!gone.status.success());
    assert!(
        text(&gone).contains("no longer available"),
        "{}",
        text(&gone)
    );
    assert!(!root.join("game/sessions").exists());
    let _ = std::fs::remove_dir_all(&root);
}
