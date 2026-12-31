use super::*;

/// The mixins revision of [`made_for`]'s SDKs.
const MIXINS: &str = "fedcba9876543210fedcba9876543210fedcba98";

/// The SDK of the build `horizon`, for a game version this source is not.
fn made_for(horizon: Option<&str>) -> Result<Index, String> {
    let build = horizon.expect("a build");
    Ok(sdk_fetch::tests::index_of_another_game(
        build, "1.21.5", MIXINS,
    ))
}

#[test]
fn a_code_mods_pins_come_from_its_sdk_not_from_the_tool() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("greeter");
    let build = "0123456789abcdef0123456789abcdef01234567";
    let args = [
        path.display().to_string(),
        "--template".into(),
        "native".into(),
        "--horizon".into(),
        build.into(),
    ];
    new_from(&args, &made_for).unwrap();
    let native = || {
        let text = std::fs::read_to_string(path.join(MANIFEST)).unwrap();
        let native = Manifest::parse(&text).unwrap().native.unwrap();
        (native.game, native.horizon, native.mixins)
    };
    let pins = |game: &str, build: &str, mixins: &str| (game.into(), build.into(), mixins.into());
    assert_eq!(native(), pins("1.21.5", build, MIXINS));

    // `update` moves the three together.
    let newer = "89abcdef0123456789abcdef0123456789abcdef";
    let mixins = "76543210fedcba9876543210fedcba9876543210";
    let index = sdk_fetch::tests::index_of_another_game(newer, "1.21.6", mixins);
    std::fs::create_dir_all(path.join(".horizon/sdk")).unwrap();
    move_pins(&path, &index).unwrap();
    assert_eq!(native(), pins("1.21.6", newer, mixins));
    assert!(!path.join(".horizon/sdk").exists(), "the old pin's SDK");
}

#[test]
fn an_sdk_with_unusable_pins_leaves_no_new_mod_and_an_old_one_as_it_was() {
    let dir = tempfile::tempdir().unwrap();
    let build = "0123456789abcdef0123456789abcdef01234567";
    let args = |name: &str| {
        [
            dir.path().join(name).display().to_string(),
            "--template".into(),
            "native".into(),
            "--horizon".into(),
            build.into(),
        ]
    };
    new_from(&args("old"), &made_for).unwrap();
    let old = dir.path().join("old");
    let before = std::fs::read(old.join(MANIFEST)).unwrap();
    // Pasted into the TOML, this one lets the mod use the network.
    let injected = "26.3\"\nhttp = true #";
    for (game, mixins) in [
        (injected, MIXINS),
        ("", MIXINS),
        ("26.3", ""),
        ("26.3", "main"),
    ] {
        let sdk = |_: Option<&str>| {
            let mut index = made_for(Some(build))?;
            index.build.game = game.into();
            index.mixins.rev = mixins.into();
            Ok(index)
        };
        assert!(new_from(&args("new"), &sdk).is_err(), "{game:?} {mixins:?}");
        assert!(!dir.path().join("new").exists());
        let refused = move_pins(&old, &sdk(None).unwrap());
        assert!(refused.is_err(), "{game:?} {mixins:?}");
        assert_eq!(std::fs::read(old.join(MANIFEST)).unwrap(), before);
    }
}

#[test]
fn an_sdk_of_another_api_line_is_refused_naming_the_tool_to_install() {
    let dir = tempfile::tempdir().unwrap();
    let build = "0123456789abcdef0123456789abcdef01234567";
    for template in ["native", "wasm"] {
        let path = dir.path().join(template);
        let args = [
            path.display().to_string(),
            "--template".into(),
            template.into(),
            "--horizon".into(),
            build.into(),
        ];
        let error = new_from(&args, &|horizon| {
            let mut index = made_for(horizon)?;
            index.content_api = "9.7".into();
            Ok(index)
        })
        .unwrap_err();
        assert!(error.contains("9.7"), "{error}");
        assert!(error.contains(&format!("--rev {build}")), "{error}");
        assert!(!path.exists());
    }
}

#[test]
fn native_package_check_keeps_the_json_output_contract() {
    use serde_json::{Value, json};
    use sha2::{Digest, Sha256};
    use std::fs;

    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("greeter.hmod");
    let pin = "0123456789abcdef0123456789abcdef01234567";
    let manifest = format!(
        "id = 'greeter'\nname = 'Greeter'\nversion = '0.1.0'\napi = '0.2'\ncapabilities = ['registries']\n\
             [native]\ngame = '26.3'\nhorizon = '{pin}'\nmixins = '{pin}'\n"
    );
    let cargo = b"[package]\nname = 'greeter'\nversion = '0.1.0'\n\
                      [dependencies]\nhorizon-mod-api = { path = '.horizon/sdk/api/crates/horizon-mod-api' }\n";
    let bytes =
        Package::write_files(&manifest, &[("Cargo.toml", cargo), ("src/lib.rs", b"")]).unwrap();
    fs::write(&path, &bytes).unwrap();

    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let args = [path.to_str().unwrap().to_owned(), "--json".into()];
    check(&args, &mut stdout, &mut stderr).unwrap();

    assert_eq!(
        serde_json::from_slice::<Value>(&stdout).unwrap(),
        json!({
            "ok": true,
            "report": {
                "kind": "native-mod",
                "id": "greeter",
                "version": "0.1.0",
                "api": format!("native-1/{pin}/{pin}"),
                "side": null,
                "capabilities": [],
                "game": "26.3",
                "requires": [],
                "sha256": format!("{:x}", Sha256::digest(&bytes)),
                "size": bytes.len(),
                "signed": false,
                "wasm": false
            }
        })
    );
    assert!(stderr.is_empty(), "{}", String::from_utf8_lossy(&stderr));
}

pub(super) fn usage_table(pin: &str) -> String {
    serde_json::json!({
        "schema": 1, "made_for": pin,
        "entries": [{"id": "type:ItemStack", "hash": "1".repeat(32)}]
    })
    .to_string()
}

#[test]
fn package_check_reports_uses_problems_for_native_and_wasm() {
    use horizon_mod_package::manifest::sha512_of;
    let dir = tempfile::tempdir().unwrap();
    let pin = "0123456789abcdef0123456789abcdef01234567";
    let other = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let module = wat::parse_str(r#"(module (@custom "dylink.0" "\01\04\00\00\00\00")
        (func (export "horizon_layout")) (func (export "horizon_in")) (func (export "horizon_hook")))"#).unwrap();
    let native_manifest = format!(
        "id='m'\nname='M'\nversion='1'\napi='0.2'\ncapabilities=['registries']\n[native]\ngame='26.3'\nhorizon='{pin}'\nmixins='{pin}'\n"
    );
    let wasm_manifest = format!(
        "id='m'\nname='M'\nversion='1'\napi='0.2'\ncapabilities=['registries']\n[wasm]\nsha512='{}'\ntoolchain='1.99.1'\n",
        sha512_of(&module)
    );
    let cargo = format!(
        "[package]\nname='m'\nversion='1'\n[package.metadata.horizon]\nsdk='{pin}'\n[dependencies]\nhorizon-mod-api={{path='.horizon/sdk/api/crates/horizon-mod-api'}}\n"
    );
    let wrong = usage_table(other);
    let valid = usage_table(pin);
    let empty = serde_json::json!({"schema": 1, "made_for": pin, "entries": []}).to_string();
    let bad_revision = usage_table("latest");
    let bad_hash = valid.replace(&"1".repeat(32), "invalid");
    for (manifest, wasm) in [(&native_manifest, false), (&wasm_manifest, true)] {
        for (table, expected) in [
            (None, "missing uses.json"),
            (Some("{"), "invalid uses.json"),
            (Some(wrong.as_str()), "was made for SDK"),
            (Some(empty.as_str()), "uses.json lists no API items"),
            (Some(bad_revision.as_str()), "invalid uses.json SDK"),
            (Some(bad_hash.as_str()), "invalid uses.json item"),
            (Some(valid.as_str()), ""),
        ] {
            let mut files: Vec<(&str, &[u8])> =
                vec![("Cargo.toml", cargo.as_bytes()), ("src/lib.rs", b"")];
            if wasm {
                files.push(("mod.wasm", &module));
            }
            if let Some(table) = table {
                files.push(("uses.json", table.as_bytes()));
            }
            let path = dir.path().join("m.hmod");
            std::fs::write(&path, Package::write_files(manifest, &files).unwrap()).unwrap();
            let mut out = Vec::new();
            let mut err = Vec::new();
            check(&[path.to_str().unwrap().into()], &mut out, &mut err).unwrap();
            let text = String::from_utf8(err).unwrap();
            if expected.is_empty() {
                assert!(!text.contains("Compatibility evidence:"), "{text}");
            } else {
                assert!(text.contains(expected), "{text}");
                assert!(
                    text.contains("unknown") && !text.contains("exact-build-only"),
                    "{text}"
                );
                if table == Some(empty.as_str()) {
                    assert!(
                        text.contains("unknown") && text.contains("If the source uses the API"),
                        "{text}"
                    );
                    assert!(!text.contains("portable"), "{text}");
                }
                assert!(
                    text.contains(if wasm {
                        "cargo horizon-mod build --wasm"
                    } else {
                        "cargo horizon-mod build"
                    }),
                    "{text}"
                );
            }
        }
    }
    let external = format!("{wasm_manifest}built_with='example-converter@abc123'\n");
    let path = dir.path().join("external.hmod");
    for (table, expected) in [
        (None, "missing uses.json"),
        (Some(empty.as_str()), "uses.json lists no API items"),
        (Some(valid.as_str()), "no SDK pin to compare"),
    ] {
        let mut files = vec![("mod.wasm", module.as_slice())];
        if let Some(table) = table {
            files.push(("uses.json", table.as_bytes()));
        }
        std::fs::write(&path, Package::write_files(&external, &files).unwrap()).unwrap();
        let mut err = Vec::new();
        check(&[path.to_str().unwrap().into()], &mut Vec::new(), &mut err).unwrap();
        let text = String::from_utf8(err).unwrap();
        assert!(text.contains(expected), "{text}");
        assert!(
            text.contains("unknown") && text.contains("example-converter@abc123"),
            "{text}"
        );
        assert!(!text.contains("cargo horizon-mod"), "{text}");
    }
}

#[test]
fn the_content_template_builds_and_checks_with_no_code() {
    let dir = std::env::temp_dir().join(format!("horizon-mod-content-{}", std::process::id()));
    let path = dir.join("gems");
    let new_args = [
        path.display().to_string(),
        "--template".into(),
        "content".into(),
    ];
    new(&new_args).unwrap();
    assert!(!path.join("Cargo.toml").exists());
    let recipe_path = "data/gems/recipe/legacy.json";
    std::fs::create_dir_all(path.join("data/gems/recipe")).unwrap();
    let source = br#"{"type":"minecraft:crafting_shapeless","ingredients":[{"item":"minecraft:stone"}],"result":{"id":"minecraft:stick"}}"#;
    std::fs::write(path.join(recipe_path), source).unwrap();
    let hmod = build_in(&path).unwrap();
    assert_eq!(hmod, path.join("target/horizon-mod/gems.hmod"));
    let package = Package::read(&hmod).unwrap();
    let content = Content::read(&hmod, &package.manifest).unwrap();
    assert!(
        content
            .files
            .contains(&"data/gems/horizon/block/glowing_amethyst.json".into())
    );
    assert!(content.files.contains(&recipe_path.into()));
    assert_eq!(content.files.len(), 9, "{:?}", content.files);
    let packed = Package::entry(&hmod, recipe_path, 4096).unwrap().unwrap();
    let packed: serde_json::Value = serde_json::from_slice(&packed).unwrap();
    assert_eq!(packed["ingredients"][0], "minecraft:stone");
    assert_eq!(std::fs::read(path.join(recipe_path)).unwrap(), source);
    let report = check::check(&hmod, check::kind_of(&hmod).unwrap(), None, None).unwrap();
    assert!(
        report.text().contains("no code: content only"),
        "{}",
        report.text()
    );
    let executable = path.join("assets/gems/mod.wasm");
    std::fs::write(&executable, b"\0asm").unwrap();
    assert!(
        build_in(&path)
            .unwrap_err()
            .contains("unsupported executable file")
    );
    assert!(!hmod.exists());
    std::fs::remove_file(executable).unwrap();
    // Code is native now.
    std::fs::write(path.join("Cargo.toml"), "").unwrap();
    assert!(build_in(&path).unwrap_err().contains("native"));
    assert!(
        new(&[
            dir.join("x").display().to_string(),
            "--template".into(),
            "lua".into()
        ])
        .is_err()
    );
    let bad_dir = dir.join("typo");
    let err = new(&[
        bad_dir.display().to_string(),
        "--templat".into(),
        "native".into(),
    ])
    .unwrap_err();
    assert!(err.contains("--templat"), "{err}");
    assert!(!bad_dir.exists());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_quoted_name_reaches_the_manifest_unchanged_in_every_template() {
    let dir = tempfile::tempdir().unwrap();
    let commit = "0123456789abcdef0123456789abcdef01234567";
    let name = "-My \"Mod\" \\ back";
    for template in ["content", "native", "wasm"] {
        let path = dir.path().join(format!("quoted-{template}"));
        let mut args = vec![
            path.display().to_string(),
            "--name".into(),
            name.into(),
            "--template".into(),
            template.into(),
        ];
        if template != "content" {
            args.extend(["--horizon".into(), commit.into()]);
        }
        new_from(&args, &made_for).unwrap();
        let manifest =
            Manifest::parse(&std::fs::read_to_string(path.join(MANIFEST)).unwrap()).unwrap();
        assert_eq!(manifest.name, name, "{template}");
    }
}

#[test]
fn a_name_with_a_newline_cannot_add_manifest_keys() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sneaky");
    let name = "x\"\nversion = \"9.9.9";
    match new(&[path.display().to_string(), "--name".into(), name.into()]) {
        Ok(_) => {
            let manifest =
                Manifest::parse(&std::fs::read_to_string(path.join(MANIFEST)).unwrap()).unwrap();
            assert_eq!(manifest.version, "0.1.0");
            assert_eq!(manifest.name, name);
        }
        Err(_) => assert!(!path.exists()),
    }
}

#[test]
fn an_over_long_id_fails_before_anything_is_left_on_disk() {
    let dir = tempfile::tempdir().unwrap();
    let commit = "0123456789abcdef0123456789abcdef01234567";
    let long = "a".repeat(65);
    for template in ["content", "native", "wasm"] {
        let path = dir.path().join(format!("{long}{template}"));
        let mut args = vec![
            path.display().to_string(),
            "--template".into(),
            template.into(),
        ];
        if template != "content" {
            args.extend(["--horizon".into(), commit.into()]);
        }
        let error = new(&args).unwrap_err();
        assert!(error.contains("id"), "{template}: {error}");
        assert!(!path.exists(), "{template}");
    }
    let left: Vec<_> = std::fs::read_dir(dir.path()).unwrap().collect();
    assert!(left.is_empty(), "{left:?}");
}

#[test]
fn a_failed_new_takes_back_the_parents_it_created_and_keeps_those_that_existed() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("old")).unwrap();
    // A parent name no filesystem accepts: `fresh` is made, then the next component fails.
    let long = "x".repeat(300);
    let path = dir.path().join("old/fresh").join(&long).join("mod");
    assert!(new(&[path.display().to_string()]).is_err());
    assert!(dir.path().join("old").is_dir());
    assert!(!dir.path().join("old/fresh").exists());
    let path = dir.path().join("new/parents").join(&long).join("mod");
    assert!(new(&[path.display().to_string()]).is_err());
    assert!(!dir.path().join("new").exists());
}

#[test]
fn publishing_never_replaces_a_destination_that_appeared_meanwhile() {
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("mine");
    // The folder shows up after `new` looked, while the staged one is being checked.
    let error = stage(&dest, &[("a.txt".into(), "x".into())], &[], |_| {
        std::fs::create_dir(&dest).unwrap();
        std::fs::write(dest.join("keep.txt"), "keep").unwrap();
        Ok(())
    })
    .unwrap_err();
    assert!(error.contains("mine"), "{error}");
    assert_eq!(
        std::fs::read_to_string(dest.join("keep.txt")).unwrap(),
        "keep"
    );
    assert!(!dest.join("a.txt").exists());
    let left: Vec<_> = std::fs::read_dir(dir.path()).unwrap().collect();
    assert_eq!(left.len(), 1, "{left:?}");
}

#[test]
fn an_existing_empty_destination_is_not_replaced() {
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("mine");
    let error = stage(&dest, &[("a.txt".into(), "x".into())], &[], |_| {
        std::fs::create_dir(&dest).unwrap();
        Ok(())
    })
    .unwrap_err();
    assert!(error.contains("mine"), "{error}");
    assert!(dest.is_dir());
    assert_eq!(std::fs::read_dir(&dest).unwrap().count(), 0);
}

#[test]
fn a_relative_parents_walk_stops_before_the_empty_path() {
    let missing = missing_parents(Path::new("zz-no-such-folder/inner"));
    assert_eq!(
        missing,
        [
            Path::new("zz-no-such-folder"),
            Path::new("zz-no-such-folder/inner")
        ]
    );
    assert!(missing_parents(Path::new("")).is_empty());
}

#[test]
fn a_long_folder_name_still_stages() {
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("a".repeat(250));
    stage(&dest, &[("a.txt".into(), "x".into())], &[], |_| Ok(())).unwrap();
    assert!(dest.join("a.txt").is_file());
}

#[test]
fn a_failed_new_never_removes_a_folder_that_existed() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("taken");
    std::fs::create_dir(&path).unwrap();
    std::fs::write(path.join("mine.txt"), "keep").unwrap();
    assert!(new(&[path.display().to_string()]).is_err());
    assert_eq!(
        std::fs::read_to_string(path.join("mine.txt")).unwrap(),
        "keep"
    );
}

#[test]
fn run_keeps_its_options_out_of_the_games_arguments() {
    let args = |list: &[&str]| list.iter().map(|a| a.to_string()).collect::<Vec<_>>();
    let given = args(&["--game", "mine", "--", "--game", "foo", "--template", "x"]);
    let (game, extra) = run_options(&given).unwrap();
    assert_eq!(game, Some("mine"));
    assert_eq!(extra, ["--game", "foo", "--template", "x"]);
    // After `--` the tool's own flag names mean nothing.
    let given = args(&["--", "--game", "foo"]);
    let (game, extra) = run_options(&given).unwrap();
    assert_eq!(game, None);
    assert_eq!(extra, ["--game", "foo"]);
    assert_eq!(run_options(&[]).unwrap(), (None, &[][..]));
}

#[test]
fn an_option_without_a_value_is_an_error_naming_it() {
    let args = |list: &[&str]| list.iter().map(|a| a.to_string()).collect::<Vec<_>>();
    for (given, option) in [
        (args(&["--game"]), "--game"),
        (args(&["--game", "--", "x"]), "--game"),
        (args(&["--game", "--template"]), "--game"),
    ] {
        let error = run_options(&given).unwrap_err();
        assert!(error.contains(option), "{error}");
    }
    // The same reading serves every command: a missing value never means the default.
    let given = args(&["gems", "--template"]);
    assert_eq!(
        NEW_SPEC.parse(&given).unwrap_err(),
        "--template needs a value"
    );
    let given = args(&["gems", "--template", "--horizon", "abc"]);
    assert_eq!(
        NEW_SPEC.parse(&given).unwrap_err(),
        "--template needs a value"
    );
    let given = args(&["gems", "--horizon", "abc"]);
    let parsed = NEW_SPEC.parse(&given).unwrap();
    assert_eq!(parsed.value("--horizon"), Some("abc"));
    assert_eq!(parsed.value("--name"), None);
    // A value after `--` is not this tool's.
    let given = args(&["--", "--game", "x"]);
    assert_eq!(run_options(&given).unwrap().0, None);
}

#[test]
fn native_build_and_check_share_the_content_executable_boundary() {
    use horizon_mod_package::manifest::ContentFileError;
    use std::io::Write;

    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target")
        .join(format!("native-content-contract-{}", std::process::id()));
    let path = dir.join("mixed");
    let _ = std::fs::remove_dir_all(&dir);
    let args = [
        path.display().to_string(),
        "--template".into(),
        "native".into(),
        "--horizon".into(),
        "0123456789abcdef0123456789abcdef01234567".into(),
    ];
    new_from(&args, &made_for).unwrap();
    let asset = "assets/mixed/program.bin";
    std::fs::create_dir_all(path.join("assets/mixed")).unwrap();
    std::fs::write(path.join(asset), b"ordinary asset").unwrap();
    // Only selected content ships, not the Git project's executable hooks.
    std::fs::create_dir_all(path.join(".git/hooks")).unwrap();
    std::fs::write(path.join(".git/hooks/pre-commit"), b"#!/bin/sh\nexit 0\n").unwrap();
    let hmod = build_in(&path).unwrap();
    let kind = check::kind_of(&hmod).unwrap();
    assert!(check::check(&hmod, kind.clone(), None, None).is_ok());

    // Model an externally supplied archive with executable bytes under an asset name.
    let original = std::fs::read(&hmod).unwrap();
    let mut input = zip::ZipArchive::new(std::io::Cursor::new(original)).unwrap();
    let mut output = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default().unix_permissions(0o644);
    for i in 0..input.len() {
        let mut entry = input.by_index(i).unwrap();
        let name = entry.name().unwrap().into_owned();
        output.start_file(&name, options).unwrap();
        if name == asset {
            output.write_all(b"MZ-not-an-asset").unwrap();
        } else {
            std::io::copy(&mut entry, &mut output).unwrap();
        }
    }
    std::fs::write(&hmod, output.finish().unwrap().into_inner()).unwrap();
    let expected = ContentFileError::Executable(asset.into()).to_string();
    assert_eq!(
        check::check(&hmod, kind, None, None).err().unwrap(),
        expected
    );
    std::fs::remove_file(&hmod).unwrap();
    std::fs::write(path.join(asset), b"MZ-not-an-asset").unwrap();
    assert_eq!(build_in(&path).unwrap_err(), expected);
    assert!(!hmod.exists());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn the_native_template_packs_into_an_hmod_the_registry_accepts() {
    let dir = std::env::temp_dir().join(format!("horizon-mod-native-{}", std::process::id()));
    let path = dir.join("machine-mod");
    let commit = "0123456789abcdef0123456789abcdef01234567";
    let args = [
        path.display().to_string(),
        "--template".into(),
        "native".into(),
        "--horizon".into(),
        commit.into(),
    ];
    assert_eq!(new_from(&args, &made_for).unwrap(), Some(path.clone()));
    let api = std::fs::read_to_string(path.join("Cargo.toml")).unwrap();
    // The SDK by path, never git: the build is the manifest's pin.
    assert!(
        api.contains(r#"horizon-mod-api = { path = ".horizon/sdk/api/crates/horizon-mod-api" }"#),
        "{api}"
    );
    assert!(
        !api.contains("git") && !api.contains("[package.metadata.horizon]"),
        "{api}"
    );
    assert_eq!(sdk_fetch::pin(&path).unwrap(), commit);
    let hmod = build_in(&path).unwrap();
    let bundle = horizon_mod_package::index::native::Bundle::read(&hmod).unwrap();
    assert_eq!(bundle.manifest.id, "machine_mod");
    let names: Vec<_> = bundle.files.keys().map(String::as_str).collect();
    let language = "assets/machine_mod/lang/en_us.json";
    assert_eq!(
        names,
        ["Cargo.toml", language, "horizon-mod.toml", "src/lib.rs"]
    );
    let messages: std::collections::BTreeMap<String, String> =
        serde_json::from_slice(&bundle.files[language]).unwrap();
    assert_eq!(
        messages["message.machine_mod.greeting"],
        "machine_mod says hello, %s!"
    );
    assert!(path.join("horizon-mod.toml").is_file());
    for old in [
        "api",
        "mixins",
        "content",
        "native",
        "rust",
        "horizon-native.json",
        "horizon-mixin.toml",
    ] {
        assert!(!path.join(old).exists());
    }
    assert_eq!(
        check::kind_of(&hmod),
        Some(horizon_mod_package::index::Kind::NativeMod)
    );
    assert_eq!(check::kind_of(&dir.join("machine_mod.hnmod")), None);
    let report = check::check(&hmod, check::kind_of(&hmod).unwrap(), None, None).unwrap();
    assert!(report.text().contains("machine_mod"), "{}", report.text());
    assert!(
        new(&[
            dir.join("bad").display().to_string(),
            "--template".into(),
            "native".into(),
            "--horizon".into(),
            "main".into(),
        ])
        .unwrap_err()
        .contains("is not a build")
    );
    let newer = "89abcdef0123456789abcdef0123456789abcdef";
    move_pins(&path, &made_for(Some(newer)).unwrap()).unwrap();
    let manifest = Manifest::parse(&std::fs::read_to_string(path.join(MANIFEST)).unwrap()).unwrap();
    assert_eq!(manifest.native.unwrap().horizon, newer);
    assert_eq!(
        std::fs::read_to_string(path.join("Cargo.toml")).unwrap(),
        api
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn the_wasm_template_pins_its_build_in_the_cargo_metadata() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("greeter");
    let commit = "0123456789abcdef0123456789abcdef01234567";
    let args = [
        path.display().to_string(),
        "--template".into(),
        "wasm".into(),
        "--horizon".into(),
        commit.into(),
    ];
    assert_eq!(new_from(&args, &made_for).unwrap(), Some(path.clone()));
    let manifest = Manifest::parse(&std::fs::read_to_string(path.join(MANIFEST)).unwrap()).unwrap();
    assert!(manifest.native.is_none() && manifest.wasm.is_none());
    assert_eq!(sdk_fetch::pin(&path).unwrap(), commit);
    let api = std::fs::read_to_string(path.join("Cargo.toml")).unwrap();
    assert!(
        api.contains(".horizon/sdk/api/crates/horizon-mod-api"),
        "{api}"
    );
    // The SDK the editor reads is never part of the mod or its repository.
    let ignored = std::fs::read_to_string(path.join(".gitignore")).unwrap();
    assert!(ignored.lines().any(|line| line == "/.horizon"), "{ignored}");
}

#[test]
fn repeated_single_value_options_are_refused_before_creating_files() {
    let dir = tempfile::tempdir().unwrap();
    let commit = "0123456789abcdef0123456789abcdef01234567";
    let cases: &[(&str, &[&str])] = &[
        ("--name", &["--name", "First", "--name", "Second"]),
        (
            "--template",
            &["--template", "content", "--template", "native"],
        ),
        (
            "--horizon",
            &[
                "--template",
                "native",
                "--horizon",
                commit,
                "--horizon",
                commit,
            ],
        ),
    ];
    for (index, (flag_name, extra)) in cases.iter().enumerate() {
        let path = dir.path().join(format!("dup-{index}"));
        let mut args = vec![path.display().to_string()];
        args.extend(extra.iter().map(|s| (*s).to_owned()));
        let error = new(&args).unwrap_err();
        assert!(error.contains(flag_name), "{flag_name}: {error}");
        assert!(!path.exists(), "{flag_name}");
    }
    // A single leading dash in a value is still accepted.
    let dash = dir.path().join("dash-name");
    new(&[dash.display().to_string(), "--name".into(), "-dash".into()]).unwrap();
    let manifest = Manifest::parse(&std::fs::read_to_string(dash.join(MANIFEST)).unwrap()).unwrap();
    assert_eq!(manifest.name, "-dash");
}

#[test]
fn content_templates_refuse_horizon_build_pin_before_writing_or_resolving() {
    let dir = tempfile::tempdir().unwrap();
    let cases: &[(&str, &[&str])] = &[
        ("default", &["--horizon", "not-a-build"]),
        (
            "explicit",
            &["--template", "content", "--horizon", "not-a-build"],
        ),
    ];
    for (label, extra) in cases {
        let path = dir.path().join(format!("content-pin-{label}"));
        let mut args = vec![path.display().to_string()];
        args.extend(extra.iter().map(|s| (*s).to_owned()));
        let error = new(&args).unwrap_err();
        assert!(error.contains("--horizon"), "{label}: {error}");
        assert!(!path.exists(), "{label}");
    }
    let left: Vec<_> = std::fs::read_dir(dir.path()).unwrap().collect();
    assert!(left.is_empty(), "{left:?}");
}

#[test]
fn failed_build_unlinks_stale_hmod_only_after_validating_invocation_and_manifest() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("stale");
    let commit = "0123456789abcdef0123456789abcdef01234567";
    let args = [
        path.display().to_string(),
        "--template".into(),
        "native".into(),
        "--horizon".into(),
        commit.into(),
    ];
    new_from(&args, &made_for).unwrap();

    let hmod = build_in(&path).unwrap();
    assert!(hmod.is_file());

    // Invalid CLI option leaves the previous package untouched.
    assert!(
        build_options(&["--unknown".into()])
            .unwrap_err()
            .contains("--unknown")
    );
    assert!(hmod.is_file());

    // Malformed manifest leaves the previous package untouched.
    let manifest_path = path.join(MANIFEST);
    let good_manifest = std::fs::read_to_string(&manifest_path).unwrap();
    std::fs::write(&manifest_path, "id = [broken").unwrap();
    assert!(build_in(&path).is_err());
    assert!(hmod.is_file());
    std::fs::write(&manifest_path, &good_manifest).unwrap();

    // A failure after manifest validation removes the stale `.hmod`.
    std::fs::create_dir_all(path.join("assets/stale")).unwrap();
    std::fs::write(path.join("assets/stale/bad.bin"), b"MZ-not-an-asset").unwrap();
    assert!(
        build_in(&path)
            .unwrap_err()
            .contains("unsupported executable file")
    );
    assert!(!hmod.exists());
}

#[cfg(unix)]
#[test]
fn package_output_refuses_symlinks_without_modifying_targets() {
    use std::os::unix::fs::symlink;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("linked");
    new(&[
        path.display().to_string(),
        "--template".into(),
        "content".into(),
    ])
    .unwrap();

    let outside = dir.path().join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    let sentinel = outside.join("linked.hmod");
    std::fs::write(&sentinel, b"keep").unwrap();

    // 1. Symlinked `target/` directory.
    symlink(&outside, path.join("target")).unwrap();
    let err = build_in(&path).unwrap_err();
    assert!(err.contains("symlink"), "{err}");
    assert_eq!(std::fs::read(&sentinel).unwrap(), b"keep");
    std::fs::remove_file(path.join("target")).unwrap();

    // 2. Symlinked `target/horizon-mod/` directory.
    std::fs::create_dir_all(path.join("target")).unwrap();
    symlink(&outside, path.join("target/horizon-mod")).unwrap();
    let err = build_in(&path).unwrap_err();
    assert!(err.contains("symlink"), "{err}");
    assert_eq!(std::fs::read(&sentinel).unwrap(), b"keep");
    std::fs::remove_file(path.join("target/horizon-mod")).unwrap();

    // 3. Symlinked `target/horizon-mod/<id>.hmod` output file.
    std::fs::create_dir_all(path.join("target/horizon-mod")).unwrap();
    let hmod_link = path.join("target/horizon-mod/linked.hmod");
    symlink(&sentinel, &hmod_link).unwrap();
    let err = build_in(&path).unwrap_err();
    assert!(err.contains("symlink"), "{err}");
    assert!(
        std::fs::symlink_metadata(&hmod_link)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(std::fs::read(&sentinel).unwrap(), b"keep");
    std::fs::remove_file(&hmod_link).unwrap();

    // 4. Symlinked `target/horizon-mod/<id>.hmod.partial` staging file.
    let partial_link = path.join("target/horizon-mod/linked.hmod.partial");
    symlink(&sentinel, &partial_link).unwrap();
    let err = build_in(&path).unwrap_err();
    assert!(err.contains("symlink"), "{err}");
    assert_eq!(std::fs::read(&sentinel).unwrap(), b"keep");
}

#[test]
fn failed_build_removes_stale_package_and_reports_broken_reference() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("glowing-blocks");
    new(&[path.display().to_string()]).unwrap();
    let hmod = build_in(&path).unwrap();
    assert!(hmod.is_file());

    // Break the model's texture reference and rebuild: build must fail and delete the old hmod.
    std::fs::write(
        path.join("assets/glowing_blocks/models/block/glowing_amethyst.json"),
        r#"{"parent":"minecraft:block/cube_all","textures":{"all":"glowing_blocks:block/missing"}}"#,
    )
    .unwrap();
    let err = build_in(&path).unwrap_err();
    assert!(
        err.contains("assets/glowing_blocks/textures/block/missing.png"),
        "{err}"
    );
    assert!(
        !hmod.exists(),
        "failed build should remove stale {}",
        hmod.display()
    );
}
