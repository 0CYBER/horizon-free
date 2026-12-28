//! Exercise both commands against a signed local mirror, then only their verified cache.
use horizon_mod_package::{manifest::MANIFEST, sdk};
use horizon_release_sign::{SDK_KEY_VAR, SIGNATURE, SUMS, SigningKey, sums_file};
use mod_surface::{Counterparts, Hook, HookContract, HookEngine, HookKind, Side, Surface};
use sha2::{Digest, Sha256};
use std::{fs, path::Path, process::Command};

const A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const C: &str = "cccccccccccccccccccccccccccccccccccccccc";

fn release(root: &Path, key: &SigningKey, build: &str, previous: Option<&str>, steps: &[&str]) {
    let folder = root.join(format!("sdk-{build}"));
    fs::create_dir_all(&folder).unwrap();
    let hooks = if build == C {
        vec![]
    } else {
        vec![Hook::new(
            "hook:example_event",
            "Example",
            HookEngine::default(),
            Counterparts::default(),
            HookContract {
                version: if build == A { 1 } else { 2 },
                side: Side::Server,
                contract: HookKind::Listen,
                scope: None,
                cancellable: None,
                context: None,
                host: None,
                owner: None,
                answered_by_mod: false,
                arguments: vec![],
                output: None,
                refs: vec![],
            },
        )]
    };
    let surface = Surface::new(
        hooks,
        vec![],
        vec![],
        vec![],
        vec![],
        vec![],
        vec![],
        vec![],
    );
    fs::write(
        folder.join("surface.json"),
        serde_json::to_vec(&surface).unwrap(),
    )
    .unwrap();
    fs::write(
        folder.join("api-source.tar.xz"),
        include_bytes!("../../horizon-mod-package/src/sdk/fixture.tar.xz"),
    )
    .unwrap();
    let slice = folder.join("runtime-x86_64-unknown-linux-gnu.tar.xz");
    fs::write(&slice, b"compiled").unwrap();
    let info = sdk::Build {
        commit: build.into(),
        game: sdk::GAME.into(),
        date: "2026-12-01".into(),
        nightly: None,
    };
    let mut index = sdk::Index::of_folder(&folder, info, "1.99.1".into()).unwrap();
    index.surface.previous = previous.map(str::to_owned);
    for step in steps {
        index.surface.notes.push(sdk::ChangeNote {
            ids: vec!["hook:example_event".into()],
            why: format!("Reason for {step}"),
            migrate: Some(step.to_string()),
        });
    }
    let bytes = index.to_json();
    fs::write(folder.join(sdk::INDEX), &bytes).unwrap();
    let sums = sums_file(&[(
        sdk::INDEX.into(),
        format!("{:x}", Sha256::digest(bytes.as_bytes())),
    )]);
    fs::write(folder.join(SUMS), &sums).unwrap();
    fs::write(
        folder.join(SIGNATURE),
        key.sign(&format!("sdk-{build}"), sums.as_bytes()),
    )
    .unwrap();
    fs::remove_file(slice).unwrap();
}

#[test]
#[ignore = "daily"]
fn skipped_sdk_notes_survive_pruning_and_expiry_but_not_tampering() {
    let project = tempfile::tempdir().unwrap();
    let root = project.path().join("demo");
    let mirror = project.path().join("mirror");
    let key = SigningKey::generate().unwrap().0;
    release(&mirror, &key, A, None, &[]);
    release(&mirror, &key, B, Some(A), &["first step", "second step"]);
    release(&mirror, &key, C, Some(B), &["second step", "last step"]);
    let run_in = |cwd: &Path, args: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_cargo-horizon-mod"))
            .args(args)
            .current_dir(cwd)
            .env("HORIZON_SDK_BASE", &mirror)
            .env("HORIZON_HOME", project.path().join("home"))
            .env(SDK_KEY_VAR, key.public_base64())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    };
    for name in ["demo", "missing"] {
        run_in(
            project.path(),
            &["new", name, "--template", "native", "--horizon", A],
        );
        fs::write(
            project.path().join(name).join("src/lib.rs"),
            "fn example_event() {}\n",
        )
        .unwrap();
    }
    let missing = project.path().join("missing");
    run_in(&missing, &["sdk", "diff", C, C]);
    let run = |args: &[&str]| run_in(&root, args);
    let diff = || run(&["sdk", "diff", A, C]);
    let online = diff();
    assert!(online.contains("hook:example_event (removed)"), "{online}");
    assert!(
        online.contains("why (bbbbbbb): Reason for first step"),
        "{online}"
    );
    assert!(
        online.contains("why (ccccccc): Reason for last step"),
        "{online}"
    );
    assert_eq!(online.matches("migrate: second step").count(), 1);
    fs::create_dir(mirror.join("nightly")).unwrap();
    fs::copy(
        mirror.join(format!("sdk-{C}/sdk.json")),
        mirror.join("nightly/sdk.json"),
    )
    .unwrap();
    assert_eq!(run(&["sdk", "diff", A, "nightly"]), online);
    let same = run(&["sdk", "diff", C, C]);
    assert!(
        same.contains("Surface: identical") && !same.contains("history gap"),
        "{same}"
    );
    assert!(online.find("first step").unwrap() < online.find("last step").unwrap());

    let cache = root.join(".horizon/cache/history");
    fs::remove_dir_all(&mirror).unwrap();
    let gap = run_in(&missing, &["update", "--horizon", C]);
    assert!(
        gap.contains("history gap") && gap.contains("example_event"),
        "{gap}"
    );
    assert!(
        fs::read_to_string(missing.join(MANIFEST))
            .unwrap()
            .contains(C)
    );
    assert_eq!(diff(), online);
    let update = run(&["update", "--horizon", C]);
    assert!(
        update.find("first step").unwrap() < update.find("second step").unwrap(),
        "{update}"
    );
    assert!(
        update.find("second step").unwrap() < update.find("last step").unwrap(),
        "{update}"
    );
    assert_eq!(update.matches("second step").count(), 1);
    assert!(fs::read_to_string(root.join(MANIFEST)).unwrap().contains(C));

    let file = cache.join(B).join(sdk::INDEX);
    let fake = fs::read_to_string(&file)
        .unwrap()
        .replace("first step", "bogus step");
    fs::write(&file, fake).unwrap();
    for report in [
        diff(),
        {
            fs::remove_dir_all(cache.join(B)).unwrap();
            diff()
        },
        run(&["sdk", "diff", C, A]),
    ] {
        assert!(report.contains("history gap"), "{report}");
        assert!(report.contains("hook:example_event"), "{report}");
        assert!(!report.contains("bogus step"), "{report}");
    }
    for (previous, reason) in [(C, "cycle"), ("../outside", "invalid predecessor")] {
        release(&mirror, &key, B, Some(previous), &["not connected"]);
        let report = diff();
        assert!(
            report.contains("history gap") && report.contains(reason),
            "{report}"
        );
        assert!(report.contains("hook:example_event (removed)"), "{report}");
        assert!(
            !report.contains("not connected") && !report.contains("last step"),
            "{report}"
        );
        fs::remove_dir_all(cache.join(B)).unwrap();
    }
}
