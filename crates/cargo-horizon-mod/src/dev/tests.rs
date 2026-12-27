use super::*;

const PIN: &str = "0123456789abcdef0123456789abcdef01234567";

fn write_native_project(dir: &Path, extra_cargo: &str, extra_manifest: &str) {
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(
        dir.join(MANIFEST),
        format!(
            "id = \"greeter\"\nname = \"Greeter\"\nversion = \"0.1.0\"\napi = \"0.2\"\nside = \"both\"\ncapabilities = [\"registries\"]\n[native]\ngame = \"26.3\"\nhorizon = \"{PIN}\"\nmixins = \"{PIN}\"\n{extra_manifest}"
        ),
    )
    .unwrap();
    fs::write(
        dir.join("Cargo.toml"),
        format!(
            "[package]\nname = \"mod-greeter\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[dependencies]\nhorizon-mod-api = {{ path = \".horizon/sdk/api/crates/horizon-mod-api\" }}\n{extra_cargo}"
        ),
    )
    .unwrap();
    fs::write(dir.join("src/lib.rs"), "// mod root\n").unwrap();
}

#[test]
fn detects_native_vs_content_and_wasm_projects() {
    let tmp = tempfile::tempdir().unwrap();
    // Content project: no Cargo.toml
    let content = tmp.path().join("content");
    fs::create_dir_all(&content).unwrap();
    fs::write(
        content.join(MANIFEST),
        "id = \"gems\"\nname = \"Gems\"\nversion = \"0.1.0\"\napi = \"0.2\"\ncapabilities = [\"registries\"]\n",
    )
    .unwrap();
    assert!(!is_native_project(&content).unwrap());

    // Wasm project: Cargo.toml but no [native]
    let wasm = tmp.path().join("wasm");
    fs::create_dir_all(&wasm).unwrap();
    fs::write(
        wasm.join(MANIFEST),
        "id = \"w\"\nname = \"W\"\nversion = \"0.1.0\"\napi = \"0.2\"\ncapabilities = [\"registries\"]\n",
    )
    .unwrap();
    fs::write(wasm.join("Cargo.toml"), "[package]\nname = \"w\"\n").unwrap();
    assert!(!is_native_project(&wasm).unwrap());

    // Native project: both [native] and Cargo.toml
    let native = tmp.path().join("native");
    write_native_project(&native, "", "");
    assert!(is_native_project(&native).unwrap());
}

#[test]
fn classifies_api_and_registry_routes_and_validates_constraints() {
    let tmp = tempfile::tempdir().unwrap();

    let api_dir = tmp.path().join("api_mod");
    write_native_project(&api_dir, "", "");
    let proj = NativeProject::read(&api_dir).unwrap();
    assert_eq!(proj.route, NativeRoute::Api);
    assert_eq!(proj.route.inputs(), "api");
    assert_eq!(proj.commit, PIN);
    assert_eq!(proj.crate_name, "mod_greeter");
    assert_eq!(proj.edition, "2024");

    let reg_dir = tmp.path().join("reg_mod");
    write_native_project(&reg_dir, "serde = \"1\"\n", "");
    let reg = NativeProject::read(&reg_dir).unwrap();
    assert_eq!(reg.route, NativeRoute::Registry);
    assert_eq!(reg.route.inputs(), "engine");

    // So is one of a local crate
    let sub_dir = tmp.path().join("sub_mod");
    write_native_project(&sub_dir, "helper = { path = \"src/helper\" }\n", "");
    let helper = sub_dir.join("src/helper");
    fs::create_dir_all(&helper).unwrap();
    fs::write(helper.join("Cargo.toml"), "[package]\nname = \"helper\"\n").unwrap();
    fs::write(helper.join("build.rs"), "fn main() {}").unwrap();
    assert!(
        NativeProject::read(&sub_dir)
            .unwrap_err()
            .contains("E_NATIVE_BUILD_SCRIPT")
    );

    // Nor one inherited from the workspace, or in a folder only named like the SDK's
    for (name, dependencies) in [
        (
            "ws_mod",
            "[dependencies]\nhelper = { workspace = true }\n[workspace.dependencies]\nhelper = { path = \"src/helper.horizon\" }\n",
        ),
        (
            "named_mod",
            "[dependencies]\nhelper = { path = \"src/helper.horizon\" }\n",
        ),
    ] {
        let mod_dir = tmp.path().join(name);
        write_native_project(&mod_dir, "", "");
        let cargo = mod_dir.join("Cargo.toml");
        let mut text: toml::Table = fs::read_to_string(&cargo).unwrap().parse().unwrap();
        for (key, value) in dependencies.parse::<toml::Table>().unwrap() {
            match (
                text.get_mut(&key).and_then(toml::Value::as_table_mut),
                value,
            ) {
                (Some(into), toml::Value::Table(from)) => into.extend(from),
                (_, value) => drop(text.insert(key, value)),
            }
        }
        fs::write(&cargo, text.to_string()).unwrap();
        let helper = mod_dir.join("src/helper.horizon");
        fs::create_dir_all(&helper).unwrap();
        fs::write(helper.join("Cargo.toml"), "[package]\nname = \"helper\"\n").unwrap();
        fs::write(helper.join("build.rs"), "fn main() {}").unwrap();
        let refused = NativeProject::read(&mod_dir).unwrap_err();
        assert!(
            refused.contains("E_NATIVE_BUILD_SCRIPT"),
            "{name}: {refused}"
        );
    }

    // Build script is refused
    let bs_dir = tmp.path().join("bs_mod");
    write_native_project(&bs_dir, "", "");
    fs::write(bs_dir.join("build.rs"), "fn main() {}").unwrap();
    assert!(
        NativeProject::read(&bs_dir)
            .unwrap_err()
            .contains("E_NATIVE_BUILD_SCRIPT")
    );

    // Custom features on SDK dep are refused
    let feat_dir = tmp.path().join("feat_mod");
    write_native_project(&feat_dir, "[features]\nextra = []\n", "");
    assert!(
        NativeProject::read(&feat_dir)
            .unwrap_err()
            .contains("E_NATIVE_FEATURES")
    );
}

#[test]
fn overlapping_native_stages_publish_only_their_own_library_and_fingerprint() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    write_native_project(dir, "", "");
    let project = NativeProject::read(dir).unwrap();
    let out = dir.join("target/out");
    fs::create_dir_all(&out).unwrap();
    let first = NativeStage::new(&project, &out, "first entry").unwrap();
    fs::write(dir.join("src/lib.rs"), "// edited\n").unwrap();
    let second = NativeStage::new(&project, &out, "second entry").unwrap();
    for (stage, root, entry) in [
        (&first, "// mod root\n", "first entry"),
        (&second, "// edited\n", "second entry"),
    ] {
        let source = fs::read_to_string(&stage.source).unwrap();
        assert!(source.starts_with(root));
        assert_eq!(source.matches("mod __horizon_entry;").count(), 1);
        assert_eq!(
            fs::read_to_string(stage.source.with_file_name("__horizon_entry.rs")).unwrap(),
            entry
        );
    }

    let name = dylib_name(&project.crate_name);
    let library = out.join(&name);
    let fp = library.with_extension("fingerprint");
    let lock = native_lock(&out, "build.lock").unwrap();
    let contender = fs::File::options()
        .read(true)
        .write(true)
        .open(out.join("build.lock"))
        .unwrap();
    assert!(matches!(
        contender.try_lock(),
        Err(std::fs::TryLockError::WouldBlock)
    ));
    fs::write(first.work.path().join(&name), b"first").unwrap();
    first.publish(&library, Some("first hash")).unwrap();
    assert_eq!(fs::read(&library).unwrap(), b"first");
    assert_eq!(fs::read_to_string(&fp).unwrap(), "first hash");
    drop(first);
    drop(lock);

    contender.try_lock().unwrap();
    // A registry build replaces the API library, not just its bytes under a stale key.
    fs::copy(
        second.source.with_file_name("__horizon_entry.rs"),
        second.work.path().join(name),
    )
    .unwrap();
    second.publish(&library, None).unwrap();
    assert_eq!(fs::read(&library).unwrap(), b"second entry");
    assert!(!fp.exists());
    assert_eq!(
        fs::read_to_string(dir.join("src/lib.rs")).unwrap(),
        "// edited\n"
    );
}

#[test]
fn native_entry_injection_cannot_modify_an_unstaged_library() {
    let tmp = tempfile::tempdir().unwrap();
    write_native_project(tmp.path(), "", "");
    let mut project = NativeProject::read(tmp.path()).unwrap();
    let original = tmp.path().join("src/lib.rs");
    project.lib_path = original.to_string_lossy().into_owned();
    let out = tmp.path().join("target");
    fs::create_dir(&out).unwrap();
    assert!(NativeStage::new(&project, &out, "entry").is_err());
    assert_eq!(fs::read_to_string(&original).unwrap(), "// mod root\n");
    assert!(!original.with_file_name("__horizon_entry.rs").exists());
}

#[test]
fn builds_rustc_arguments_with_pinned_sdk_externs() {
    let tmp = tempfile::tempdir().unwrap();
    let mod_dir = tmp.path().join("greeter");
    write_native_project(&mod_dir, "", "");
    let project = NativeProject::read(&mod_dir).unwrap();

    let externs = BTreeMap::from([
        (
            "mod_api".into(),
            PathBuf::from("/sdk/runtime/deps/libmod_api.so"),
        ),
        (
            "mod_vocab".into(),
            PathBuf::from("/sdk/runtime/deps/libmod_vocab.so"),
        ),
    ]);
    let search = [Path::new("/sdk/api/deps"), Path::new("/sdk/runtime/deps")];
    let args = api_rustc_args(
        &project,
        &search,
        &externs,
        Path::new("/out"),
        Path::new("/staged/src/lib.rs"),
    );
    let strs: Vec<String> = args
        .iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    assert!(strs.windows(2).any(|w| w == ["--edition", "2024"]));
    assert!(strs.windows(2).any(|w| w == ["--crate-type", "dylib"]));
    assert!(
        strs.windows(2)
            .any(|w| w == ["--crate-name", "mod_greeter"])
    );
    assert!(strs.windows(2).any(|w| w == ["-C", "prefer-dynamic"]));
    assert!(
        strs.windows(2)
            .any(|w| w == ["--extern", "mod_api=/sdk/runtime/deps/libmod_api.so"])
    );
    assert!(
        strs.windows(2)
            .any(|w| w == ["-L", "dependency=/sdk/api/deps"])
    );
}

#[test]
fn library_entry_fills_build_identity_and_mod_hooks() {
    let tmp = tempfile::tempdir().unwrap();
    let mod_dir = tmp.path().join("greeter");
    write_native_project(&mod_dir, "", "");
    let project = NativeProject::read(&mod_dir).unwrap();
    let template = "\
        fn entries() { /* MOD_ENTRIES */ }\n\
        fn slots() { /* MOD_SLOTS */ }\n\
        fn installs() { /* MOD_REDIRECTS */ }\n\
        static BUILT: &[()] = &[ /* BUILT_MODS */ ];\n\
        const ID: &str = \"/* NATIVE_BUILD */\";\n";
    let generated = library_entry(template, &project.manifest, PIN, "1.95.0");
    assert!(
        generated.contains("\"greeter\" => crate::hooks"),
        "{generated}"
    );
    assert!(
        generated.contains(&format!("{PIN} greeter 0.1.0 1.95.0")),
        "{generated}"
    );
    assert!(!generated.contains("/* "), "{generated}");
}

#[test]
fn assemble_run_plan_stages_native_mods_json_and_scratch_dirs() {
    let tmp = tempfile::tempdir().unwrap();
    let mod_dir = tmp.path().join("greeter");
    write_native_project(&mod_dir, "", "");
    fs::create_dir_all(mod_dir.join("assets/greeter")).unwrap();
    fs::write(mod_dir.join("assets/greeter/test.txt"), "hello").unwrap();

    let out_dir = mod_dir.join("target/out");
    fs::create_dir_all(&out_dir).unwrap();
    let fake_lib = out_dir.join(dylib_name("mod_greeter"));
    fs::write(&fake_lib, b"fake-dylib-bytes").unwrap();
    let fake_runtime_lib = tmp.path().join("libmod_api.so");
    fs::write(&fake_runtime_lib, b"fake-api").unwrap();
    let fake_game = tmp.path().join(client_binary_name());
    fs::write(&fake_game, b"fake-client").unwrap();

    let built = BuiltNative {
        id: "greeter".into(),
        version: "0.1.0".into(),
        commit: PIN.into(),
        rustc_version: "1.95.0".into(),
        library_path: fake_lib,
        log_path: out_dir.join("build.log"),
        runtime_libraries: vec![fake_runtime_lib],
        game_binary: fake_game,
        _publication: native_lock(&out_dir, "build.lock").unwrap().into(),
    };

    let extra = vec!["--offscreen".into()];
    let plan = assemble_run_plan(&built, &mod_dir, None, &extra).unwrap();
    assert!(plan.program.is_file());
    assert!(plan.run_dir.join("libmod_api.so").is_file());
    assert!(plan.run_dir.join(dylib_name("mod_greeter")).is_file());
    let packages = horizon_mod_package::packages::adjacent_manifests(&plan.program).unwrap();
    let [package] = packages.as_slice() else {
        panic!("expected only the greeter package, got {packages:?}");
    };
    assert_eq!(package.manifest.id, "greeter");
    assert_eq!(
        fs::read_to_string(package.path.join("src/lib.rs")).unwrap(),
        "// mod root\n"
    );
    assert!(package.path.join("assets/greeter/test.txt").is_file());
    assert!(package.icon.is_none());
    assert!(!package.path.join("target").exists());

    let record: serde_json::Value =
        serde_json::from_slice(&fs::read(plan.run_dir.join("native-mods.json")).unwrap()).unwrap();
    assert_eq!(record["libraries"][0]["mod"], "greeter");
    assert_eq!(
        record["libraries"][0]["identity"],
        format!("{PIN} greeter 0.1.0 1.95.0")
    );
    assert_eq!(
        record["libraries"][0]["sha256"],
        format!("{:x}", Sha256::digest(b"fake-dylib-bytes"))
    );

    let arg_strs: Vec<String> = plan
        .args
        .iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    assert!(arg_strs.contains(&"--game-dir".into()));
    assert!(arg_strs.contains(&"--home".into()));
    assert!(arg_strs.contains(&"--offscreen".into()));
    assert!(plan.envs.iter().any(|(k, _)| k == "HORIZON_HOME"));

    // When caller passes --game-dir and --home explicitly, run_plan respects them.
    let custom_extra = vec![
        "--game-dir".into(),
        "/my/game".into(),
        "--home".into(),
        "/my/home".into(),
    ];
    // The smallest valid icon, one pixel, is staged too.
    let icon = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01\x08\0\0\0\0:~\x9bU\0\0\0\nIDATx\xdac`\0\0\0\x02\0\x01\xe5'\xde\xfc\0\0\0\0IEND\xaeB`\x82";
    fs::write(mod_dir.join("icon.png"), icon).unwrap();
    let custom = assemble_run_plan(&built, &mod_dir, None, &custom_extra).unwrap();
    let packages = horizon_mod_package::packages::adjacent_manifests(&custom.program).unwrap();
    let staged = packages[0].icon.as_ref();
    assert_eq!(staged.map(|i| i.bytes()), Some(&icon[..]));
    let custom_args: Vec<String> = custom
        .args
        .iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    assert_eq!(custom_args, custom_extra);
    assert!(custom.envs.is_empty());
}

#[cfg(unix)]
#[test]
fn staged_source_does_not_follow_links_out_of_the_mod() {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("src");
    fs::create_dir(&src).unwrap();
    let outside = tmp.path().join("outside.rs");
    fs::write(&outside, "not part of this package").unwrap();
    std::os::unix::fs::symlink(outside, src.join("extra.rs")).unwrap();
    let dest = tmp.path().join("staged");
    let error = copy_dir_all(&src, &dest).unwrap_err();
    assert!(error.contains("extra.rs"), "{error}");
    assert!(!dest.join("extra.rs").exists());
}

#[test]
fn parse_rustc_vv_extracts_release_and_host() {
    let sample = "\
        rustc 1.95.0 (abcdef 2026-04-01)\n\
        binary: rustc\n\
        commit-hash: abcdef\n\
        host: x86_64-unknown-linux-gnu\n\
        release: 1.95.0\n\
        LLVM version: 20.1.0\n";
    assert_eq!(
        parse_rustc_vv(sample),
        Some(("1.95.0".into(), "x86_64-unknown-linux-gnu".into()))
    );
}

#[test]
fn rustc_plan_injects_sdk_args_only_for_target_mod_crate() {
    let tmp = tempfile::tempdir().unwrap();
    let plan = RustcPlan {
        rustc: "/pinned/rustc".into(),
        target: "x86_64-unknown-linux-gnu".into(),
        cache_wrapper: None,
        workspace_wrapper: None,
        search: vec!["/sdk/deps".into()],
        native: "/sdk/native".into(),
        crates: BTreeMap::from([(
            PathBuf::from("/mod"),
            CrateBindings {
                externs: BTreeMap::from([("mod_api".into(), "/sdk/deps/libmod_api.so".into())]),
                link_args: vec!["-Wl,-rpath,$ORIGIN".into()],
            },
        )]),
    };
    let args: Vec<OsString> = [
        "/pinned/rustc",
        "--target",
        "x86_64-unknown-linux-gnu",
        "--crate-type",
        "dylib",
    ]
    .into_iter()
    .map(Into::into)
    .collect();
    let (prog, out) = plan
        .arguments(args.clone(), Some("/mod".into()), tmp.path())
        .unwrap();
    assert_eq!(prog, PathBuf::from("/pinned/rustc"));
    let argfile = out
        .iter()
        .find_map(|a| a.to_str()?.strip_prefix('@'))
        .expect("argfile injected");
    let text = fs::read_to_string(argfile).unwrap();
    assert!(text.contains("--extern\nmod_api=/sdk/deps/libmod_api.so"));

    // Proc-macro crate does not get SDK args.
    let pm_args: Vec<OsString> = [
        "/pinned/rustc",
        "--target",
        "x86_64-unknown-linux-gnu",
        "--crate-type",
        "proc-macro",
    ]
    .into_iter()
    .map(Into::into)
    .collect();
    let (_, pm_out) = plan
        .arguments(pm_args, Some("/mod".into()), tmp.path())
        .unwrap();
    assert!(!pm_out.iter().any(|a| a.to_string_lossy().starts_with('@')));
}
