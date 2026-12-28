use super::tests::{lock, read, text};
use super::{apply_patches, Plan, Project, RegistryLock};
use crate::native_mods::{self, crates, registry_generate};
use std::{fs, path::Path, process::Command};

const EMPTY: &str = "version=4\npackage=[]\n";

#[test]
fn a_shared_pin_must_meet_each_request_and_have_a_reachable_supplier() {
    let a = ("mod_a", "0.0.0", ' ', "'leaf'");
    let b = ("mod_b", "0.0.0", ' ', "'leaf'");
    let low = ("leaf", "1.0.1", 'a', "");
    let high = ("leaf", "1.0.2", 'b', "");
    let asks = [("leaf", "1")];
    let low_only = [("leaf", "=1.0.1")];
    let high_only = [("leaf", "=1.0.2")];
    let mods = |first, second| {
        [
            ("mod_a", first, text(&[a, low])),
            ("mod_b", second, text(&[b, high])),
        ]
    };
    let plan = read(EMPTY, &mods(&asks[..], &asks[..])).unwrap();
    for accepted in [low, high] {
        plan.check(&lock(&[a, b, accepted])).unwrap();
    }
    let pinned = read(EMPTY, &mods(&low_only, &asks)).unwrap();
    pinned.check(&lock(&[a, b, low])).unwrap();
    assert!(pinned.check(&lock(&[a, b, high])).is_err());
    let error = read(EMPTY, &mods(&low_only, &high_only)).err().unwrap();
    for word in ["mod_a", "mod_b", "leaf", "=1.0.1", "=1.0.2"] {
        assert!(error.contains(word), "{error}");
    }
    for bad in [("leaf", "1.0.3", 'c', ""), ("leaf", "1.0.2", 'a', "")] {
        assert!(plan.check(&lock(&[a, b, bad])).is_err());
    }
    // The donor must also reach the selected record in the staged resolution.
    let absent = ("mod_b", "0.0.0", ' ', "");
    assert!(plan.check(&lock(&[a, absent, high])).is_err());
    let mut conflicting = mods(&asks, &asks);
    conflicting[1].2 = text(&[b, ("leaf", "1.0.1", 'b', "")]);
    assert!(read(EMPTY, &conflicting)
        .err()
        .unwrap()
        .contains("conflicting pins"));
}

#[test]
fn a_feature_removed_during_staging_does_not_move_its_former_user() {
    let a = ("mod_a", "0.0.0", ' ', "'gate'");
    let b = ("mod_b", "0.0.0", ' ', "'leaf'");
    let gate = ("gate", "1.0.0", 'a', "'leaf'");
    let old = ("leaf", "1.0.1", 'b', "");
    let new = ("leaf", "1.0.2", 'c', "");
    let mods = [
        ("mod_a", &[("gate", "1")][..], text(&[a, gate, old])),
        ("mod_b", &[("leaf", "1")][..], text(&[b, new])),
    ];
    let plan = read(EMPTY, &mods).unwrap();
    let staged = lock(&[a, b, ("gate", "1.0.0", 'a', ""), new]);
    plan.check(&staged).unwrap();
    assert!(plan.private_changes(&staged).unwrap().is_empty());
    let active = lock(&[a, b, gate, new]);
    plan.check(&active).unwrap();
    let notes = plan.private_changes(&active).unwrap();
    assert!(matches!(&notes[..], [note] if note.contains("mod_a") && note.contains("leaf")));
}

#[test]
fn sharing_never_imports_a_different_parents_or_an_orphans_edges() {
    let a = ("mod_a", "0.0.0", ' ', "'parent'");
    let b = ("mod_b", "0.0.0", ' ', "'parent', 'other'");
    let old = ("parent", "1.0.1", 'a', "'feature'");
    let new = ("parent", "1.0.2", 'b', "");
    let other = ("other", "1.0.0", 'c', "");
    let feature = ("feature", "1.0.0", 'd', "");
    let mods = [
        ("mod_a", &[("parent", "1")][..], text(&[a, old, feature])),
        (
            "mod_b",
            &[("parent", "1"), ("other", "1")][..],
            text(&[b, new, other]),
        ),
    ];
    let plan = read(EMPTY, &mods).unwrap();
    plan.check(&lock(&[a, b, new, other])).unwrap();
    plan.check(&lock(&[a, b, old, feature, other])).unwrap();
    // A real feature edge of another release is not a feature edge of this one.
    for edge in ["'feature'", "'other'"] {
        let changed = ("parent", "1.0.2", 'b', edge);
        assert!(plan.check(&lock(&[a, b, changed, other, feature])).is_err());
    }
    let unrelated = ("mod_a", "0.0.0", ' ', "'parent', 'other'");
    assert!(plan.check(&lock(&[unrelated, b, new, other])).is_err());
    let mut orphan = mods;
    orphan[1].2 = text(&[("mod_b", "0.0.0", ' ', "'other'"), new, other]);
    let plan = read(EMPTY, &orphan).unwrap();
    assert!(plan.check(&lock(&[a, b, new, other])).is_err());
}

#[test]
fn private_zero_major_series_stay_separate_and_cannot_rewrite_an_sdk_edge() {
    let a = ("mod_a", "0.0.0", ' ', "'leaf 0.2.2'");
    let b = ("mod_b", "0.0.0", ' ', "'leaf 0.2.2'");
    let c = ("mod_c", "0.0.0", ' ', "'leaf 0.3.1'");
    let second = ("leaf", "0.2.2", 'b', "");
    let third = ("leaf", "0.3.1", 'c', "");
    let api = ("api", "1.0.0", ' ', "'stable'");
    let stable = ("stable", "1.0.0", 'd', "");
    let game = text(&[api, stable]);
    let plan = read(
        &game,
        &[
            (
                "mod_a",
                &[("leaf", "0.2")],
                text(&[
                    ("mod_a", "0.0.0", ' ', "'leaf'"),
                    ("leaf", "0.2.1", 'a', ""),
                ]),
            ),
            ("mod_b", &[("leaf", "0.2")], text(&[b, second])),
            ("mod_c", &[("leaf", "0.3")], text(&[c, third])),
        ],
    )
    .unwrap();
    plan.check(&lock(&[a, b, c, second, third, api, stable]))
        .unwrap();
    let wrong = ("mod_a", "0.0.0", ' ', "'leaf 0.3.1'");
    let moved = ("api", "1.0.0", ' ', "'leaf 0.2.2'");
    assert!(plan
        .check(&lock(&[wrong, b, c, second, third, api, stable]))
        .is_err());
    assert!(plan
        .check(&lock(&[a, b, c, second, third, moved, stable]))
        .is_err());
}

fn cargo(home: &Path, directory: &Path, subcommand: &str) -> Command {
    let mut command = Command::new("cargo");
    command
        .arg(subcommand)
        .arg("--offline")
        .current_dir(directory)
        .env("CARGO_HOME", home.join("cargo-home"))
        .env("CARGO_TARGET_DIR", home.join("target"));
    command
}

fn run(command: &mut Command) {
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "{command:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn package(dir: &Path, name: &str, version: &str, extra: &str) {
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(dir.join("src/lib.rs"), "").unwrap();
    fs::write(
        dir.join("Cargo.toml"),
        format!("[package]\nname='{name}'\nversion='{version}'\nedition='2021'\n{extra}"),
    )
    .unwrap();
}

fn vendor(home: &Path, name: &str, version: &str, digit: char, extra: &str) {
    let dir = home.join(format!("vendor/{name}-{version}"));
    package(&dir, name, version, extra);
    fs::write(
        dir.join(".cargo-checksum.json"),
        format!(
            r#"{{"package":"{}","files":{{}}}}"#,
            digit.to_string().repeat(64)
        ),
    )
    .unwrap();
}

#[test]
fn offline_source_and_sdk_share_installed_transitive_pins_and_features() {
    // The resolver writes the launcher's build log, so run with its own home.
    const ACTOR: &str = "HORIZON_PRIVATE_PIN_ACTOR";
    if std::env::var_os(ACTOR).is_none() {
        let isolated = tempfile::tempdir().unwrap();
        let output = Command::new(std::env::current_exe().unwrap())
            .args(["--include-ignored", "--exact", "native_mods::registry_plan::private_tests::offline_source_and_sdk_share_installed_transitive_pins_and_features", "--nocapture"])
            .env(ACTOR, "1").env("HORIZON_LAUNCHER_HOME", isolated.path())
            .output().unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed;"),
            "{stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }
    native_mods::clear_log().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    fs::create_dir_all(home.join(".cargo")).unwrap();
    fs::write(
        home.join(".cargo/config.toml"),
        "[source.crates-io]\nreplace-with='fixture'\n[source.fixture]\ndirectory='vendor'\n",
    )
    .unwrap();
    for (name, digit) in [("feature-a", 'a'), ("feature-b", 'b'), ("sdk-pin", 'c')] {
        vendor(home, name, "1.0.0", digit, "");
    }
    vendor(home, "common", "1.0.0", 'd', "[dependencies]\nfeature-a={version='1',optional=true}\nfeature-b={version='1',optional=true}\nsdk-pin='1'\n");
    vendor(home, "leaf", "2.0.0", 'e', "");
    for (suffix, patch, requirement) in [("a", '1', "=1.0.1"), ("b", '2', "1")] {
        let id = format!("mod_{suffix}");
        vendor(home, "leaf", &format!("1.0.{patch}"), patch, "");
        vendor(
            home,
            &format!("parent-{suffix}"),
            "1.0.0",
            'f',
            &format!("[dependencies]\nleaf='{requirement}'\n"),
        );
        let folder = home.join("mods").join(&id);
        native_mods::tests::write_bundle(&folder, &id, "");
        let helper = if suffix == "b" {
            package(&folder.join("src/crates/helper"), "helper", "1.0.0", "[dependencies]\nrenamed={package='leaf',version='1'}\nother={package='leaf',version='2'}\n");
            "helper={path='src/crates/helper'}\n"
        } else {
            ""
        };
        package(&folder, &id, "0.0.0", &format!("[dependencies]\nhorizon-mod-api={{path='.horizon/sdk/api/crates/horizon-mod-api'}}\nparent-{suffix}='1'\nalias={{package='common',version='1',features=['feature-{suffix}']}}\n{helper}"));
        let bundle = native_mods::bundle_in(&folder).unwrap().unwrap();
        let inert = home.join("independent").join(&id);
        registry_generate::stage(&bundle, &inert, true).unwrap();
        run(&mut cargo(home, &inert, "generate-lockfile"));
        fs::copy(inert.join("Cargo.lock"), folder.join("Cargo.lock")).unwrap();
    }
    // Available in the local index, but neither mod pinned it.
    vendor(home, "leaf", "1.0.3", '3', "");
    let bundles = native_mods::bundles(&home.join("mods")).unwrap();
    let mut projects: Vec<_> = bundles.iter().map(|b| Project::read(b).unwrap()).collect();
    for mode in ["source", "sdk"] {
        let stage = home.join(mode);
        for bundle in &bundles {
            let dest = stage.join(crates::DIR).join(&bundle.manifest.id);
            registry_generate::stage(bundle, &dest, false).unwrap();
            let path = dest.join("Cargo.toml");
            let mut manifest: toml::Table = fs::read_to_string(&path).unwrap().parse().unwrap();
            manifest.remove("workspace");
            if bundle.manifest.id == "mod_b" {
                // Both local versions differ from the installed lock. Their paths
                // and dependency declarations have not changed.
                manifest["package"]["version"] = "0.1.0".into();
                let helper = dest.join("src/crates/helper/Cargo.toml");
                let mut local: toml::Table = fs::read_to_string(&helper).unwrap().parse().unwrap();
                local["package"]["version"] = "1.1.0".into();
                fs::write(helper, local.to_string()).unwrap();
            }
            if mode == "source" {
                manifest["dependencies"].as_table_mut().unwrap().insert(
                    "horizon-mod-api".into(),
                    toml::toml! { path = "../../crates/horizon-mod-api" }.into(),
                );
            }
            fs::write(path, manifest.to_string()).unwrap();
        }
        if mode == "source" {
            package(
                &stage.join("crates/horizon-mod-api"),
                "horizon-mod-api",
                "1.0.0",
                "",
            );
        }
        package(&home.join("patch"), "sdk-pin", "1.0.0", "");
        let patches: toml::Table = format!(
            "[crates-io]\nsdk-pin={{path={:?}}}\n",
            home.join("patch").to_string_lossy()
        )
        .parse()
        .unwrap();
        let game = text(&[
            ("sdk-pin", "1.0.0", ' ', ""),
            ("horizon-mod-api", "1.0.0", ' ', ""),
        ]);
        fs::write(
            stage.join("Cargo.toml"),
            "[workspace]\nresolver='2'\nmembers=['native-api/*']\n",
        )
        .unwrap();
        let wanted = crates::wanted(&stage, &Default::default()).unwrap();
        let mut plan = Plan::read(&game, &projects, &wanted).unwrap();
        plan.authorize_game_patches(&patches);
        apply_patches(&stage, &patches).unwrap();
        fs::write(stage.join("Cargo.lock"), plan.mods.seed(EMPTY).unwrap()).unwrap();
        plan.resolve_and_fetch(&stage, |sub| cargo(home, &stage, sub), false)
            .unwrap();
        run(cargo(home, &stage, "metadata").args(["--locked", "--format-version", "1"]));
        let resolved = RegistryLock::parse(&native_mods::read_lock(&stage).unwrap()).unwrap();
        plan.check(&resolved).unwrap();
        for name in ["feature-a", "feature-b"] {
            assert!(resolved.packages.keys().any(|id| id.name == name));
        }
        let leaves: Vec<_> = resolved
            .packages
            .keys()
            .filter(|id| id.name == "leaf")
            .map(|id| id.version.to_string())
            .collect();
        assert_eq!(leaves, ["1.0.1", "2.0.0"]);
        assert!(resolved.local.keys().any(|id| id.name == "sdk-pin"));
        assert!(!resolved.packages.keys().any(|id| id.name == "sdk-pin"));
        let changed = plan.private_changes(&resolved).unwrap();
        assert!(matches!(&changed[..], [note] if note.contains("mod_b") && note.contains("leaf")));

        // The helper now insists on a patch that parent-a cannot take.
        // Leave the actual transitive requirements to Cargo's index solver.
        let helper = stage.join("native-api/mod_b/src/crates/helper/Cargo.toml");
        let mut manifest: toml::Table = fs::read_to_string(&helper).unwrap().parse().unwrap();
        manifest["dependencies"]["renamed"]["version"] = "=1.0.2".into();
        fs::write(helper, manifest.to_string()).unwrap();
        let wanted = crates::wanted(&stage, &Default::default()).unwrap();
        let mut refused = Plan::read(&game, &projects, &wanted).unwrap();
        refused.authorize_game_patches(&patches);
        fs::write(stage.join("Cargo.lock"), refused.mods.seed(EMPTY).unwrap()).unwrap();
        let error = refused
            .resolve_and_fetch(&stage, |sub| cargo(home, &stage, sub), false)
            .unwrap_err();
        for detail in ["leaf", "1.0.1", "1.0.2"] {
            assert!(error.contains(detail), "{error}");
        }
        projects.reverse();
    }
}
