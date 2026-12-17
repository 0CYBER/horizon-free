//! Exercise the native author CLI with a local prebuilt identity and an offline Cargo source.
#![cfg(target_os = "linux")]

use horizon_mod_package::sdk;
use std::{fs, path::Path, process::Command};

const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn pin(version: &str) -> String {
    format!(
        "[[package]]\nname='shared'\nversion='{version}'\nsource='{}'\nchecksum='{}'\n",
        horizon_addresses::CARGO_CRATES_IO_SOURCE,
        "a".repeat(64)
    )
}

#[test]
#[ignore = "daily"]
fn native_stage_uses_the_prebuilt_game_line_but_not_for_a_private_minor() {
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path();
    let project = root.join("mod");
    let sdk = root.join("sdk");
    let rustc = Command::new("rustc").arg("-vV").output().unwrap();
    let version = String::from_utf8(rustc.stdout).unwrap();
    let host = version
        .lines()
        .find_map(|s| s.strip_prefix("host: "))
        .unwrap();
    write(
        &root.join("Cargo.toml"),
        "[workspace]\nmembers=['crates/horizon-mod-api']\n",
    );
    write(
        &root.join("crates/horizon-mod-api/Cargo.toml"),
        "[package]\nname='horizon-mod-api'\nversion='0.1.0'\n",
    );
    write(
        &root.join(".cargo/config.toml"),
        "[source.crates-io]\nreplace-with='offline'\n[source.offline]\ndirectory='vendor'\n",
    );
    for (number, version) in [(1, "0.1.1"), (2, "0.1.2"), (3, "0.2.1"), (4, "0.2.2")] {
        let dir = root.join(format!("vendor/shared-{version}"));
        write(
            &dir.join("Cargo.toml"),
            &format!("[package]\nname='shared'\nversion='{version}'\n"),
        );
        write(
            &dir.join("src/lib.rs"),
            &format!("pub const VERSION: u8 = {number};"),
        );
        write(
            &dir.join(".cargo-checksum.json"),
            &format!(r#"{{"files":{{}},"package":"{}"}}"#, "a".repeat(64)),
        );
    }
    let identity = sdk.join("horizon-prebuilt.json");
    write(
        &identity,
        &serde_json::json!({
            "commit": COMMIT, "rustc": version, "target": host, "side": "client",
            "package_format": sdk::PACKAGE_FORMAT,
            "registry_lock": format!("version=4\n{}", pin("0.1.1")),
        })
        .to_string(),
    );
    write(
        &sdk.join("native_mod_entry.rs.template"),
        "const _: u8 = mod_api::API + mod_vocab::API;",
    );
    fs::create_dir_all(sdk.join("deps")).unwrap();
    write(&sdk.join("lib.rs"), "pub const API: u8 = 1;");
    for krate in ["mod_api", "mod_vocab"] {
        assert!(
            Command::new("rustc")
                .current_dir(&sdk)
                .args([
                    "--crate-name",
                    krate,
                    "--crate-type=dylib",
                    "-Cprefer-dynamic",
                    "--out-dir",
                    "deps",
                    "lib.rs"
                ])
                .status()
                .unwrap()
                .success()
        );
    }
    write(
        &project.join("horizon-mod.toml"),
        &format!(
            "id='greeter'\nname='Greeter'\nversion='1.0.0'\napi='0.2'\ncapabilities=['registries']\n[native]\ngame='26.3'\nhorizon='{COMMIT}'\nmixins='{COMMIT}'\n"
        ),
    );
    write(
        &project.join("src/lib.rs"),
        "const _: () = assert!(alias::VERSION == 1 && private::VERSION == 3);",
    );
    let own = format!("version=4\n{}{}", pin("0.1.2"), pin("0.2.1"));
    write(&project.join("Cargo.lock"), &own);
    let build = |requirement: &str| {
        write(
            &project.join("Cargo.toml"),
            &format!(
                "[package]\nname='mod-package'\nversion='1.0.0'\nedition='2024'\n[workspace]\n[dependencies]\nhorizon-mod-api={{path='../crates/horizon-mod-api'}}\nalias={{package='shared',version='{requirement}'}}\nprivate={{package='shared',version='0.2'}}\n"
            ),
        );
        Command::new(env!("CARGO_BIN_EXE_cargo-horizon-mod"))
            .current_dir(&project)
            .arg("build")
            .env("HORIZON_PREBUILT_SDK", &sdk)
            .env("CARGO_HOME", root.join("cargo"))
            .env("CARGO_NET_OFFLINE", "true")
            .env("CARGO_ENCODED_RUSTFLAGS", "")
            .env_remove("RUSTC_WRAPPER")
            .env_remove("RUSTC_WORKSPACE_WRAPPER")
            .output()
            .unwrap()
    };
    let result = build("0.1");
    assert!(result.status.success(), "{result:?}");
    assert!(
        project
            .join("target/horizon-mod/native/0123456789ab/libmod_package.so")
            .is_file()
    );
    let result = build("=0.1.2");
    assert!(!result.status.success());
    let error = String::from_utf8(result.stderr).unwrap();
    for word in ["greeter", "shared", "=0.1.2", "0.1.1"] {
        assert!(error.contains(word), "{error}");
    }
    assert_eq!(fs::read_to_string(project.join("Cargo.lock")).unwrap(), own);
}
