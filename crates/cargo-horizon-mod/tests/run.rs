use std::{path::Path, process::Command};

#[test]
#[ignore = "daily"]
fn run_refuses_code_mods_without_building() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target")
        .join(format!("native-run-refusal-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let project = dir.join("machine");
    let executable = env!("CARGO_BIN_EXE_cargo-horizon-mod");
    // An empty folder as the SDK base: `new` writes the project, then names the SDK it could not
    // fetch, and nothing reaches the network.
    let no_sdk = dir.join("no-sdk");
    std::fs::create_dir_all(&no_sdk).unwrap();
    let created = Command::new(executable)
        .env("HORIZON_SDK_BASE", &no_sdk)
        .args([
            "new",
            project.to_str().unwrap(),
            "--template",
            "native",
            "--horizon",
        ])
        .arg("0123456789abcdef0123456789abcdef01234567")
        .output()
        .unwrap();
    assert!(!created.status.success(), "{created:?}");
    assert!(
        String::from_utf8_lossy(&created.stderr).contains("SHA256SUMS"),
        "{created:?}"
    );
    assert!(project.join("Cargo.toml").is_file());
    assert!(!project.join("target").exists());

    let attempted = Command::new(executable)
        .current_dir(&project)
        .env("HORIZON_SDK_BASE", &no_sdk)
        .env("HORIZON_HOME", dir.join("home"))
        .args(["run", "--game"])
        .arg(dir.join("must-not-start"))
        .output()
        .unwrap();
    assert!(!attempted.status.success(), "{attempted:?}");
    let error = String::from_utf8(attempted.stderr).unwrap();
    // Native mods now attempt to fetch the pinned SDK and build directly instead of refusing
    // with the old launcher-only message.
    assert!(!error.contains("horizon-launcher native-build"), "{error}");
    assert!(
        error.contains("SHA256SUMS") || error.contains("no signed SDK"),
        "{error}"
    );
    assert!(
        !project.join("target").exists(),
        "run must not leave target/ when SDK fetch fails"
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
#[ignore = "daily"]
fn build_rejects_unrecognized_arguments_before_doing_work() {
    let dir = tempfile::tempdir().unwrap();
    let no_sdk = dir.path().join("no-sdk");
    std::fs::create_dir_all(&no_sdk).unwrap();
    let project = dir.path().join("mod");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(project.join("Cargo.toml"), "[package]\nname = \"m\"\n").unwrap();
    let executable = env!("CARGO_BIN_EXE_cargo-horizon-mod");

    for (args, offending) in [
        (&["build", "stray"][..], "stray"),
        (&["build", "--release"][..], "--release"),
        (&["build", "--wasm", "--with"][..], "--with"),
        (&["build", "--", "--wasm"][..], "--"),
        (&["build", "--with", "dep.hmod"][..], "--with"),
        (&["build", "--wasm", "--wit", "dep.hmod"][..], "--wit"),
    ] {
        let output = Command::new(executable)
            .current_dir(&project)
            .env("HORIZON_SDK_BASE", &no_sdk)
            .args(args)
            .output()
            .unwrap();
        assert!(!output.status.success(), "{args:?}: {output:?}");
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(
            stderr.contains(offending),
            "{args:?}: expected `{offending}` in stderr, got: {stderr}"
        );
        assert!(
            !stderr.contains("SHA256SUMS") && !stderr.contains("horizon-mod.toml"),
            "{args:?}: argument validation must run before SDK fetch or build: {stderr}"
        );
    }
    assert!(
        !project.join("target").exists() && !project.join(".horizon").exists(),
        "rejected build arguments must not create target/ or .horizon/"
    );
}

#[test]
#[ignore = "daily"]
fn check_rejects_unrecognized_arguments_before_doing_work() {
    let dir = tempfile::tempdir().unwrap();
    let no_sdk = dir.path().join("no-sdk");
    std::fs::create_dir_all(&no_sdk).unwrap();
    let executable = env!("CARGO_BIN_EXE_cargo-horizon-mod");

    for (args, offending) in [
        (&["check", "first.hmod", "stray"][..], "stray"),
        (&["check", "--bogus"][..], "--bogus"),
        (&["check", "mod.hmod", "--kind"][..], "--kind"),
        (&["check", "--", "--uses"][..], "--"),
        (&["check", "--json"][..], "--json"),
        (&["check", "mod.hmod", "--uses"][..], "--uses"),
        (&["check", "mod.hmod", "--key", "abc"][..], "--signature"),
    ] {
        let output = Command::new(executable)
            .current_dir(dir.path())
            .env("HORIZON_SDK_BASE", &no_sdk)
            .args(args)
            .output()
            .unwrap();
        assert!(!output.status.success(), "{args:?}: {output:?}");
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(
            stderr.contains(offending),
            "{args:?}: expected `{offending}` in stderr, got: {stderr}"
        );
        assert!(
            !stderr.contains("SHA256SUMS") && !stderr.contains("No such file"),
            "{args:?}: argument validation must run before SDK fetch or file reads: {stderr}"
        );
    }
}

#[test]
#[ignore = "daily"]
fn run_and_update_reject_unrecognized_arguments() {
    let dir = tempfile::tempdir().unwrap();
    let no_sdk = dir.path().join("no-sdk");
    std::fs::create_dir_all(&no_sdk).unwrap();
    let executable = env!("CARGO_BIN_EXE_cargo-horizon-mod");

    for (args, offending) in [
        (&["run", "stray"][..], "stray"),
        (&["run", "--bogus", "--", "--ok"][..], "--bogus"),
        (&["update", "stray"][..], "stray"),
        (&["update", "--"][..], "--"),
        (&["unknown-command"][..], "unknown-command"),
        (&["hooks", "-damage", "--bogus"][..], "--bogus"),
        (&["fits", "--build"][..], "--build"),
        (&["sdk", "diff", "a", "b", "stray"][..], "stray"),
        (&["registry", "list", "--bogus"][..], "--bogus"),
        (&["internals", "sync", "stray"][..], "stray"),
        (&["use-jar", "mod.jar", "--url"][..], "--url"),
        (&["wasm-std", "out.wasm", "stray"][..], "stray"),
    ] {
        let output = Command::new(executable)
            .current_dir(dir.path())
            .env("HORIZON_SDK_BASE", &no_sdk)
            .args(args)
            .output()
            .unwrap();
        assert!(!output.status.success(), "{args:?}: {output:?}");
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(
            stderr.contains(offending),
            "{args:?}: expected `{offending}` in stderr, got: {stderr}"
        );
    }
}
