use super::*;

fn strings(args: &[&str]) -> Vec<String> {
    args.iter().map(|a| (*a).to_owned()).collect()
}

fn set_time(path: &Path, time: std::time::SystemTime) {
    std::fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(time)
        .unwrap();
}

fn modified(path: &Path) -> std::time::SystemTime {
    std::fs::metadata(path).unwrap().modified().unwrap()
}

fn set_readonly(path: &Path, readonly: bool) {
    let mut permissions = std::fs::metadata(path).unwrap().permissions();
    #[allow(clippy::permissions_set_readonly_false)]
    permissions.set_readonly(readonly);
    std::fs::set_permissions(path, permissions).unwrap();
}

/// The second build of a member whose `src/lib.rs` was edited while the first ran: older
/// than the first build's output, newer content.
#[test]
fn a_staged_member_is_synced_in_place() {
    let dir = tempfile::tempdir().unwrap();
    let (source, stage) = (dir.path().join("mod"), dir.path().join("stage"));
    let old = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1 << 30);
    let built = old + std::time::Duration::from_secs(60);
    for (root, files) in [
        (
            &source,
            &[
                ("Cargo.toml", "source"),
                ("src/lib.rs", "new"),
                ("src/kept.rs", "same"),
                ("assets/a.json", "{}"),
            ][..],
        ),
        (
            &stage,
            &[
                ("Cargo.toml", "generated"),
                ("src/lib.rs", "old"),
                ("src/kept.rs", "same"),
                ("src/gone.rs", ""),
                ("assets", ""),
            ][..],
        ),
    ] {
        for (path, text) in files {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, text).unwrap();
            set_time(&path, if root == &source { old } else { built });
        }
    }

    copy(&source, &stage, &["Cargo.toml"]).unwrap();
    assert_eq!(
        std::fs::read_to_string(stage.join("src/lib.rs")).unwrap(),
        "new"
    );
    assert!(modified(&stage.join("src/lib.rs")) > built);
    assert_eq!(modified(&stage.join("src/kept.rs")), built);
    assert!(!stage.join("src/gone.rs").exists());
    assert_eq!(
        std::fs::read_to_string(stage.join("assets/a.json")).unwrap(),
        "{}"
    );
    assert_eq!(
        std::fs::read_to_string(stage.join("Cargo.toml")).unwrap(),
        "generated"
    );
    assert_eq!(modified(&stage.join("Cargo.toml")), built);
}

#[test]
fn a_read_only_source_is_staged_writable() {
    let dir = tempfile::tempdir().unwrap();
    let (source, staged) = (dir.path().join("lib.rs"), dir.path().join("staged.rs"));
    std::fs::write(&source, "first").unwrap();
    set_readonly(&source, true);
    copy_file(&source, &staged).unwrap();
    assert_eq!(std::fs::read_to_string(&staged).unwrap(), "first");
    assert!(!std::fs::metadata(&staged).unwrap().permissions().readonly());

    // A read-only staged file an earlier tool copied with the source's permissions.
    set_readonly(&staged, true);
    set_readonly(&source, false);
    std::fs::write(&source, "second").unwrap();
    copy_file(&source, &staged).unwrap();
    assert_eq!(std::fs::read_to_string(&staged).unwrap(), "second");
}

#[test]
fn a_case_only_rename_is_staged_by_its_new_name() {
    let dir = tempfile::tempdir().unwrap();
    let (source, stage) = (dir.path().join("mod"), dir.path().join("stage"));
    for (root, name) in [(&source, "logo.json"), (&stage, "Logo.json")] {
        std::fs::create_dir_all(root).unwrap();
        std::fs::write(root.join(name), "{}").unwrap();
    }
    copy(&source, &stage, &[]).unwrap();
    let names: Vec<_> = std::fs::read_dir(&stage)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(names, ["logo.json"]);
    assert_eq!(
        std::fs::read_to_string(stage.join("logo.json")).unwrap(),
        "{}"
    );
}

/// Answers false where this account may not make symlinks (Windows without Developer Mode).
fn symlink(target: &Path, link: &Path, dir: bool) -> bool {
    #[cfg(unix)]
    {
        let _ = dir;
        std::os::unix::fs::symlink(target, link).is_ok()
    }
    #[cfg(windows)]
    {
        if dir {
            std::os::windows::fs::symlink_dir(target, link)
        } else {
            std::os::windows::fs::symlink_file(target, link)
        }
        .is_ok()
    }
}

#[test]
fn a_staged_symlink_is_replaced_not_written_through() {
    let dir = tempfile::tempdir().unwrap();
    let (source, stage, outside) = (
        dir.path().join("mod"),
        dir.path().join("stage"),
        dir.path().join("outside"),
    );
    std::fs::create_dir_all(source.join("assets")).unwrap();
    std::fs::write(source.join("lib.rs"), "mod").unwrap();
    std::fs::write(source.join("assets/a.json"), "{}").unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("victim"), "kept").unwrap();
    std::fs::create_dir_all(&stage).unwrap();
    for (name, target, is_dir) in [
        ("lib.rs", outside.join("victim"), false),
        ("assets", outside.clone(), true),
        ("Cargo.toml", outside.join("victim"), false),
    ] {
        if !symlink(&target, &stage.join(name), is_dir) {
            return;
        }
    }

    copy(&source, &stage, &["Cargo.toml"]).unwrap();
    write_changed(&stage.join("Cargo.toml"), b"generated").unwrap();
    assert_eq!(
        std::fs::read_to_string(outside.join("victim")).unwrap(),
        "kept"
    );
    assert!(!outside.join("a.json").exists());
    for name in ["lib.rs", "assets", "Cargo.toml"] {
        let metadata = std::fs::symlink_metadata(stage.join(name)).unwrap();
        assert!(!metadata.file_type().is_symlink(), "{name}");
    }
    assert_eq!(
        std::fs::read_to_string(stage.join("lib.rs")).unwrap(),
        "mod"
    );
    assert_eq!(
        std::fs::read_to_string(stage.join("assets/a.json")).unwrap(),
        "{}"
    );
}

/// A version edit changes only the metadata the wrapper hands rustc.
#[test]
fn a_changed_wrapper_config_rebuilds_the_member() {
    let dir = tempfile::tempdir().unwrap();
    let stage = dir.path();
    let crate_root = stage.join("lib.rs");
    std::fs::write(&crate_root, "mod").unwrap();
    let mut member = Member {
        root: stage.to_path_buf(),
        stage: stage.to_path_buf(),
        manifest: "id = 'm'\nversion = '1.0.0'\n".parse().unwrap(),
        krate: "m".into(),
        lib: "lib.rs".into(),
        package: "mod-m".into(),
    };
    let built = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1 << 30);
    let track = |member: &Member| {
        track_wrapper(stage, &crate_root, &wrapper_config(member, &["m".into()])).unwrap();
    };

    track(&member);
    set_time(&crate_root, built);
    track(&member);
    assert_eq!(modified(&crate_root), built);
    member.manifest["version"] = toml_edit::value("1.0.1");
    track(&member);
    assert!(modified(&crate_root) > built);
}

#[cfg(unix)]
#[test]
fn an_executable_bit_change_is_staged_with_unchanged_bytes() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let (source, staged) = (dir.path().join("run.sh"), dir.path().join("staged.sh"));
    let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o111;
    let set = |path: &Path, mode: u32| {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    for path in [&source, &staged] {
        std::fs::write(path, "true").unwrap();
    }
    set(&source, 0o755);
    set(&staged, 0o644);
    copy_file(&source, &staged).unwrap();
    assert_eq!(mode(&staged), 0o111);
    set(&source, 0o644);
    copy_file(&source, &staged).unwrap();
    assert_eq!(mode(&staged), 0);
}

#[test]
fn std_identity_ignores_the_host() {
    let unit = |metadata: &str, target: &str| {
        let mut args = strings(&[
            "--crate-name",
            "alloc",
            "--edition=2024",
            "--cfg",
            "feature=\"compiler-builtins-mem\"",
            "-C",
            metadata,
            "-C",
            "extra-filename=-0b1c",
            "--target",
            target,
        ]);
        std_identity(&mut args, "alloc", "0.0.0");
        args
    };
    let windows = unit("metadata=7d3e9a0c1b2f4e56", crate::wasm::TARGET);
    let linux = unit("metadata=13f0a9be65c2d871", crate::wasm::TARGET);
    assert_eq!(windows, linux);
    assert!(!windows.iter().any(|a| a.starts_with("metadata=")));
    let ours: Vec<_> = windows
        .iter()
        .filter(|a| a.starts_with("-Cmetadata=horizon-std:"))
        .collect();
    assert_eq!(ours.len(), 1);
    assert!(ours[0].contains(&format!("{}:alloc@0.0.0:alloc:", crate::wasm::TOOLCHAIN)));
    // Cargo's file names stay: the std-artifact markers and the link step key on them.
    assert!(windows.contains(&"extra-filename=-0b1c".to_owned()));

    let mut joined = strings(&["-Cmetadata=abc", "--target", crate::wasm::TARGET]);
    std_identity(&mut joined, "core", "0.0.0");
    assert_eq!(joined.len(), 3);
    assert!(joined[2].starts_with("-Cmetadata=horizon-std:"));
    let mut other = strings(&["-Cmetadata=abc", "--target", crate::wasm::TARGET]);
    other.extend(strings(&["--cfg", "feature=\"x\""]));
    std_identity(&mut other, "core", "0.0.0");
    assert_ne!(joined.last(), other.last(), "features keep units apart");
}

#[test]
fn std_units_are_the_wasm_units_build_std_marks() {
    let wasm = crate::wasm::TARGET;
    let feature = "feature=\"rustc-dep-of-std\"";
    // What cargo passes a `-Zbuild-std` unit, a crates.io dependency of std included.
    assert!(std_unit(&strings(&[
        "--crate-name",
        "hashbrown",
        "--cfg",
        feature,
        "-Z",
        "force-unstable-if-unmarked",
        "--target",
        wasm,
    ])));
    assert!(std_unit(&strings(&[
        "-Zforce-unstable-if-unmarked",
        &format!("--target={wasm}"),
    ])));
    // A mod's ordinary dependency that enables `rustc-dep-of-std` keeps its own identity and
    // stays in the mod's link.
    assert!(!std_unit(&strings(&[
        "--crate-name",
        "hashbrown",
        "--cfg",
        feature,
        "--target",
        wasm,
    ])));
    // std's build scripts run on the host.
    assert!(!std_unit(&strings(&[
        "--crate-name",
        "build_script_build",
        "-Z",
        "force-unstable-if-unmarked",
    ])));
}

#[test]
fn staged_paths_keep_aliases_features_and_target_dependencies() {
    let root = std::env::temp_dir().join(format!("horizon-group-paths-{}", std::process::id()));
    let library = root.join("library");
    let ordinary = root.join("ordinary");
    std::fs::create_dir_all(&library).unwrap();
    std::fs::create_dir_all(&ordinary).unwrap();
    let source = r#"
[dependencies]
renamed = { package = "library-package", path = "library", features = ["special"], optional = true }
registry_mod = "^1.2"
git_mod = { package = "another-library", git = "https://invalid.test/library", rev = "abc", features = ["extra"] }
[target.'cfg(target_arch = "wasm32")'.build-dependencies]
ordinary = { path = "ordinary", default-features = false }
"#;
    let mut manifest: toml_edit::DocumentMut = source.parse().unwrap();
    let relocated = root.join("staged/library");
    let staged = BTreeMap::from([(dunce::canonicalize(&library).unwrap(), relocated.clone())]);
    // The consumer is first in a clean build. Its library has not been staged yet.
    assert!(!relocated.exists());
    let mod_paths = BTreeMap::from([
        ("registry_mod".into(), relocated.clone()),
        ("git_mod".into(), relocated.clone()),
    ]);
    relocate_member_paths(manifest.as_table_mut(), &root, &staged, &mod_paths).unwrap();
    let dependency = &manifest["dependencies"]["renamed"];
    assert_eq!(dependency["path"].as_str(), relocated.to_str());
    assert_eq!(dependency["package"].as_str(), Some("library-package"));
    assert_eq!(
        dependency["features"]
            .as_array()
            .unwrap()
            .get(0)
            .unwrap()
            .as_str(),
        Some("special")
    );
    assert_eq!(dependency["optional"].as_bool(), Some(true));
    let ordinary =
        &manifest["target"]["cfg(target_arch = \"wasm32\")"]["build-dependencies"]["ordinary"];
    assert_eq!(ordinary["path"].as_str(), root.join("ordinary").to_str());
    assert_eq!(ordinary["default-features"].as_bool(), Some(false));
    assert_eq!(
        manifest["dependencies"]["registry_mod"]["path"].as_str(),
        relocated.to_str()
    );
    assert_eq!(
        manifest["dependencies"]["registry_mod"]["version"].as_str(),
        Some("^1.2")
    );
    let git = &manifest["dependencies"]["git_mod"];
    assert_eq!(git["path"].as_str(), relocated.to_str());
    assert!(git.get("git").is_none());
    assert!(git.get("rev").is_none());
    assert_eq!(git["package"].as_str(), Some("another-library"));
    assert_eq!(
        git["features"].as_array().unwrap().get(0).unwrap().as_str(),
        Some("extra")
    );
    std::fs::remove_dir_all(root).unwrap();
}

/// Every member's stale package goes before compilation, but only once every participating
/// manifest has validated: a malformed member leaves all previous packages untouched.
#[test]
fn group_outputs_are_invalidated_only_after_every_manifest_validates() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let target = root.join("target/horizon-mod");
    std::fs::create_dir_all(&target).unwrap();
    for id in ["alpha", "beta", "unrelated"] {
        std::fs::write(target.join(format!("{id}.hmod")), b"stale").unwrap();
    }
    let member = |id: &str, manifest: &str| Member {
        root: root.join(id),
        stage: target.join("group").join(id),
        manifest: manifest.parse().unwrap(),
        krate: id.to_owned(),
        lib: "lib.rs".into(),
        package: format!("mod-{id}"),
    };
    let good = |id: &str| {
        member(
            id,
            &format!(
                "id = '{id}'\nname = 'M'\nversion = '1.0.0'\napi = '0.2'\ncapabilities = ['registries']\n"
            ),
        )
    };

    // A malformed second member refuses the whole invalidation.
    let members = vec![
        good("alpha"),
        member(
            "beta",
            "id = 'Beta-Bad'\nname = 'M'\nversion = '1.0.0'\napi = '0.2'\ncapabilities = ['registries']\n",
        ),
    ];
    assert!(invalidate_member_outputs(root, &target, &members).is_err());
    assert!(target.join("alpha.hmod").is_file());
    assert!(target.join("beta.hmod").is_file());

    // With every manifest valid, each member's stale package is unlinked.
    let members = vec![good("alpha"), good("beta")];
    invalidate_member_outputs(root, &target, &members).unwrap();
    assert!(!target.join("alpha.hmod").exists());
    assert!(!target.join("beta.hmod").exists());
    assert!(target.join("unrelated.hmod").is_file());
}

#[test]
#[ignore = "daily"]
fn group_stage_seeds_game_pins_resolves_for_wasm_and_locks_build() {
    let dir = tempfile::tempdir().unwrap();
    let game = dir.path();
    let mod_root = game.join("mod");
    let stage = game.join("stage");
    let write = |path: PathBuf, body: &str| {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, body).unwrap();
    };
    let checksum = "a".repeat(64);
    let pin = |version: &str| {
        format!(
            "[[package]]\nname='shared'\nversion='{version}'\nsource='{}'\nchecksum='{checksum}'\n",
            horizon_addresses::CARGO_CRATES_IO_SOURCE
        )
    };
    write(
        game.join("Cargo.toml"),
        "[workspace]\nmembers=['crates/horizon-mod-api']\n",
    );
    write(
        game.join("crates/horizon-mod-api/Cargo.toml"),
        "[package]\nname='horizon-mod-api'\nversion='0.1.0'\n",
    );
    write(game.join("crates/horizon-mod-api/src/lib.rs"), "");
    write(
        game.join("Cargo.lock"),
        &format!("version=4\n{}", pin("0.1.1")),
    );
    write(
        mod_root.join("Cargo.toml"),
        "[package]\nname='my-mod'\nversion='0.1.0'\n[dependencies]\nhorizon-mod-api={path='../crates/horizon-mod-api'}\n",
    );
    write(mod_root.join("src/lib.rs"), "");
    let mod_lock = mod_root.join("Cargo.lock");
    let mod_lock_body = format!("version=4\n{}", pin("0.1.2"));
    write(mod_lock.clone(), &mod_lock_body);

    write(
        stage.join(".cargo/config.toml"),
        "[source.crates-io]\nreplace-with='local'\n[source.local]\ndirectory='vendor'\n",
    );
    for (dir, version) in [("vendor/old", "0.1.1"), ("vendor/new", "0.1.2")] {
        write(
            stage.join(format!("{dir}/Cargo.toml")),
            &format!("[package]\nname='shared'\nversion='{version}'\n"),
        );
        write(stage.join(format!("{dir}/src/lib.rs")), "");
        write(
            stage.join(format!("{dir}/.cargo-checksum.json")),
            &format!(r#"{{"package":"{checksum}","files":{{}}}}"#),
        );
    }
    write(
        stage.join("Cargo.toml"),
        "[workspace]\nmembers=['member']\nresolver='3'\n",
    );
    let write_member = |req: &str| {
        write(
            stage.join("member/Cargo.toml"),
            &format!(
                "[package]\nname='my-mod'\nversion='0.1.0'\n[dependencies]\nshared='{req}'\n[features]\nopt=[]\n"
            ),
        );
        write(stage.join("member/src/lib.rs"), "");
    };
    let cargo_cmd = || {
        let mut cargo = Command::new(env!("CARGO"));
        cargo
            .env("CARGO_NET_OFFLINE", "true")
            .env("CARGO_HOME", game.join("cargo-home"))
            .env("CARGO_ENCODED_RUSTFLAGS", "");
        cargo
    };

    write_member("0.1");
    let mut build_cmd = Command::new(env!("CARGO"));
    prepare_group_build(
        &mod_root,
        &stage,
        &mod_lock,
        &[("my-mod", "my_mod")],
        &["my-mod/opt".into()],
        cargo_cmd(),
        &mut build_cmd,
    )
    .unwrap();
    let staged_lock = std::fs::read_to_string(stage.join("Cargo.lock")).unwrap();
    assert!(
        staged_lock.contains("name = \"shared\"\nversion = \"0.1.1\""),
        "{staged_lock}"
    );
    assert!(
        !staged_lock.contains("version = \"0.1.2\""),
        "{staged_lock}"
    );
    assert_eq!(std::fs::read_to_string(&mod_lock).unwrap(), mod_lock_body);
    let args: Vec<_> = build_cmd
        .get_args()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    assert!(args.contains(&"--workspace".to_owned()), "{args:?}");
    assert!(args.contains(&"--locked".to_owned()), "{args:?}");
    assert!(args.contains(&"--features".to_owned()), "{args:?}");
    assert!(args.contains(&"my-mod/opt".to_owned()), "{args:?}");

    write_member("=0.1.2");
    let mut build_cmd = Command::new(env!("CARGO"));
    let error = prepare_group_build(
        &mod_root,
        &stage,
        &mod_lock,
        &[("my-mod", "my_mod")],
        &[],
        cargo_cmd(),
        &mut build_cmd,
    )
    .err()
    .expect("conflicting pin must be refused");
    for word in ["my_mod", "shared", "=0.1.2", "0.1.1"] {
        assert!(error.contains(word), "{error}");
    }
}
