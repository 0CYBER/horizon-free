//! Automatic updates against fixture indexes: a content mod `ruby` whose versions are real
//! `.hmod` files on disk, listed in an index the way the registry lists them.
use super::*;
use crate::browser::horizon::tests::{sample, scratch};
use crate::browser::GAME;

const MANIFEST: &str = "id = \"ruby\"\nname = \"Ruby\"\napi = \"0.2\"\nside = \"both\"\n\
                        capabilities = [\"registries\"]\n";
const BLOCK: &[u8] = br#"{"template": "minecraft:iron_block"}"#;
const ITEM: &[u8] = br#"{"template": "minecraft:diamond"}"#;

/// `ruby` at `version` with blocks `blocks` and items `items`, written into `dir`.
fn ruby(dir: &Path, version: &str, blocks: &[&str], items: &[&str]) -> PathBuf {
    let names: Vec<(String, &[u8])> = blocks
        .iter()
        .map(|b| (format!("data/ruby/horizon/block/{b}.json"), BLOCK))
        .chain(
            items
                .iter()
                .map(|i| (format!("data/ruby/horizon/item/{i}.json"), ITEM)),
        )
        .collect();
    let files: Vec<(&str, &[u8])> = names.iter().map(|(n, b)| (n.as_str(), *b)).collect();
    let manifest = format!("{MANIFEST}version = \"{version}\"\n");
    let bytes = horizon_platform::mod_package::Package::write_files(&manifest, &files).unwrap();
    let path = dir.join(format!("ruby-{version}.hmod"));
    fs::write(&path, bytes).unwrap();
    path
}

/// An index listing `ruby`'s `versions` (newest first: version, game, file on disk).
fn index_of(versions: &[(&str, &str, &Path)]) -> Index {
    let mut index = sample();
    let base = index.project("coords_hud").unwrap().clone();
    let listed = versions
        .iter()
        .map(|(version, game, path)| index::Version {
            native_binaries: Vec::new(),
            version: (*version).into(),
            api: "0.2".into(),
            side: Some(mod_vocab::Side::Both),
            capabilities: vec![horizon_platform::mod_package::Capability::Registries].into(),
            game: (*game).into(),
            requires: Vec::new(),
            dependencies: Vec::new(),
            file: index::File {
                name: path.file_name().unwrap().to_string_lossy().into_owned(),
                url: format!("file://{}", path.display()),
                size: fs::metadata(path).unwrap().len(),
                sha256: index::sha256_file(path).unwrap(),
                signature: None,
            },
            ..base.versions[0].clone()
        })
        .collect();
    index.projects.push(index::Project {
        id: "ruby".into(),
        name: "Ruby".into(),
        key: None,
        versions: listed,
        ..base
    });
    index
}

const PLAY: Context = Context { in_pack: false };

/// [`BATCH`] is process-global: a test publishing a batch and a test calling [`at_play_with`]
/// would take each other's batch if they ran together, though their folders differ. Hold this
/// lock for a whole such test, and start from no batch left over.
static AT_PLAY_LOCK: Mutex<()> = Mutex::new(());

fn at_play_lock() -> std::sync::MutexGuard<'static, ()> {
    let guard = AT_PLAY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    *BATCH.lock().unwrap_or_else(|e| e.into_inner()) = None;
    guard
}

/// The browser's entry for `ruby` at `version`.
fn entry(version: &str) -> installed::Entry {
    installed::Entry {
        source: SourceId::Horizon,
        project: "ruby".into(),
        slug: "ruby".into(),
        title: "Ruby".into(),
        kind: Kind::Mod,
        version: version.into(),
        number: version.into(),
        file: "horizon-mods/ruby.hmod".into(),
        checksum: String::new(),
        page: String::new(),
        dependency: false,
        verdict: None,
        skipped: Vec::new(),
        namespaces: Vec::new(),
        required_deps: Vec::new(),
        pinned_deps: Default::default(),
    }
}

fn version_of(d: Decision) -> Option<String> {
    match d {
        Decision::Update(v) => Some(v.version.clone()),
        Decision::Skip => None,
    }
}

#[test]
fn updates_forward_on_the_same_game_only() {
    let dir = scratch("auto-decide");
    let (a, b, c) = (
        ruby(&dir, "1.0.0", &["a"], &[]),
        ruby(&dir, "1.1.0", &["a"], &[]),
        ruby(&dir, "1.2.0", &["a"], &[]),
    );
    let index = index_of(&[
        ("1.2.0", GAME, &c),
        ("1.1.0", GAME, &b),
        ("1.0.0", GAME, &a),
    ]);
    let to = |e: &installed::Entry, ctx: &Context| version_of(decide(&index, e, ctx));
    assert_eq!(to(&entry("1.0.0"), &PLAY), Some("1.2.0".into()));
    assert_eq!(to(&entry("1.2.0"), &PLAY), None, "already the newest");
    assert_eq!(
        to(&entry("0.9.0"), &PLAY),
        None,
        "a version the index no longer lists"
    );
    let in_pack = Context { in_pack: true };
    assert_eq!(to(&entry("1.0.0"), &in_pack), None, "a modpack's profile");
    let native = installed::Entry {
        file: "horizon-native-mods/ruby.hmod".into(),
        ..entry("1.0.0")
    };
    assert_eq!(
        to(&native, &PLAY),
        None,
        "native mods require an explicit update"
    );
    let data = installed::Entry {
        kind: Kind::DataPack,
        ..entry("1.0.0")
    };
    assert_eq!(to(&data, &PLAY), None);
    let modrinth = installed::Entry {
        source: SourceId::Modrinth,
        ..entry("1.0.0")
    };
    assert_eq!(to(&modrinth, &PLAY), None);

    // Never backwards: the newest was taken down while it is installed.
    let mut down = index.clone();
    down.revoked.push(index::Revoked {
        id: "ruby".into(),
        sha256: Some(index::sha256_file(&c).unwrap()),
        reason: "Test.".into(),
        date: String::new(),
    });
    assert_eq!(version_of(decide(&down, &entry("1.2.0"), &PLAY)), None);
    // Never across Minecraft versions: what is installed was for another game.
    let other = index_of(&[("1.2.0", GAME, &c), ("1.0.0", "26.2", &a)]);
    assert_eq!(version_of(decide(&other, &entry("1.0.0"), &PLAY)), None);
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn wider_release_support_only_offers_the_replacement_for_explicit_install() {
    let dir = scratch("auto-game-policy");
    let home = dir.join("home");
    let old = ruby(&dir, "1.0.0", &["lamp"], &[]);
    let new = ruby(&dir, "1.1.0", &["lamp", "ore"], &[]);
    let current_game = ruby(&dir, "1.2.0", &["lamp", "ore"], &[]);
    let first = index_of(&[("1.0.0", "26.2", &old)]);
    let install_explicit = |index: &index::Index| {
        let p = index.project("ruby").unwrap();
        super::super::install_planned(
            index,
            &Files::LOCAL,
            p,
            &home,
            super::super::Pick {
                exact: Some(&p.versions[0]),
                back: None,
            },
            || Ok(()),
            &|_, _| {},
        )
        .unwrap();
    };
    install_explicit(&first);

    let same_origin = index_of(&[("1.1.0", "26.2", &new), ("1.0.0", "26.2", &old)]);
    let different_origin = index_of(&[("1.2.0", GAME, &current_game), ("1.0.0", "26.2", &old)]);
    for index in [&same_origin, &different_origin] {
        let report = run_with(index, &Files::LOCAL, &home, &PLAY, &|_, _| {});
        assert!(report.updated.is_empty(), "{report:?}");
        assert_eq!(
            installed_ruby(&home),
            ("1.0.0".into(), fs::read(&old).unwrap())
        );
    }

    install_explicit(&same_origin);
    assert_eq!(
        installed_ruby(&home),
        ("1.1.0".into(), fs::read(&new).unwrap())
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_new_version_that_drops_content_is_named() {
    let dir = scratch("auto-dropped");
    let old = ruby(&dir, "1.0.0", &["lamp", "ore"], &["gem"]);
    let more = ruby(&dir, "1.1.0", &["lamp", "ore", "brick"], &["gem"]);
    let less = ruby(&dir, "1.2.0", &["lamp"], &[]);
    assert!(dropped(&old, &more).unwrap().is_empty());
    assert_eq!(
        dropped(&old, &less).unwrap(),
        ["block ruby:ore", "item ruby:gem"]
    );
    fs::remove_dir_all(&dir).unwrap();
}

/// The installed ruby: the browser's entry and the file's bytes.
fn installed_ruby(home: &Path) -> (String, Vec<u8>) {
    let list = installed::Installed::load(home).unwrap();
    let e = list.find(SourceId::Horizon, "ruby").unwrap();
    (e.version.clone(), fs::read(home.join(&e.file)).unwrap())
}

#[test]
fn updates_holds_and_keeps_the_replaced_file_until_the_next_start() {
    let dir = scratch("auto-run");
    let home = dir.join("home");
    let v1 = ruby(&dir, "1.0.0", &["lamp", "ore"], &[]);
    let v2 = ruby(&dir, "1.1.0", &["lamp", "ore", "brick"], &[]);
    let v3 = ruby(&dir, "1.2.0", &["lamp"], &[]);
    let first = index_of(&[("1.0.0", GAME, &v1)]);
    let p = first.project("ruby").unwrap();
    install_version_guarded(
        &first,
        &Files::LOCAL,
        p,
        &p.versions[0],
        &home,
        |_| Ok(None),
        &|_, _| {},
    )
    .unwrap();

    // 1.1.0 adds a block: updated, the 1.0.0 file kept aside.
    let index = index_of(&[("1.1.0", GAME, &v2), ("1.0.0", GAME, &v1)]);
    let report = run_with(&index, &Files::LOCAL, &home, &PLAY, &|_, _| {});
    assert_eq!(report.updated, ["Ruby 1.1.0"]);
    assert!(
        report.held.is_empty() && report.failed.is_empty(),
        "{report:?}"
    );
    assert_eq!(
        installed_ruby(&home),
        ("1.1.0".into(), fs::read(&v2).unwrap())
    );
    let kept = kept_list(&home);
    assert_eq!(kept.len(), 1);
    assert_eq!(
        fs::read(home.join(&kept[0].copy)).unwrap(),
        fs::read(&v1).unwrap()
    );
    // A second run in the same launcher keeps it; the next start drops it, the update done.
    run_with(&index, &Files::LOCAL, &home, &PLAY, &|_, _| {});
    assert!(home.join(&kept[0].copy).is_file());
    save_kept(
        &home,
        &[Kept {
            pid: 0,
            ..kept[0].clone()
        }],
    )
    .unwrap();
    recover(&home);
    assert!(!home.join(&kept[0].copy).exists());
    assert!(kept_list(&home).is_empty());

    // 1.2.0 drops two blocks: it waits, and 1.1.0 stays as it was.
    let index = index_of(&[
        ("1.2.0", GAME, &v3),
        ("1.1.0", GAME, &v2),
        ("1.0.0", GAME, &v1),
    ]);
    let report = run_with(&index, &Files::LOCAL, &home, &PLAY, &|_, _| {});
    assert!(report.updated.is_empty(), "{report:?}");
    assert_eq!(report.held.len(), 1);
    assert!(
        report.held[0].contains("block ruby:brick, block ruby:ore"),
        "{}",
        report.held[0]
    );
    assert_eq!(
        installed_ruby(&home),
        ("1.1.0".into(), fs::read(&v2).unwrap())
    );
    assert!(kept_list(&home).is_empty());
    assert!(!home.join("mod-browser/downloads/ruby-1.2.0.hmod").exists());
    fs::remove_dir_all(&dir).unwrap();
}

fn wasm_ruby(dir: &Path, declarations: &str) -> PathBuf {
    // The smallest shared group member the package check accepts, as bytes: header, `dylink.0` with
    // memory info, one `() -> ()` type, three functions exported as `horizon_layout`, `horizon_in`
    // and `horizon_hook`, and their empty bodies.
    let module: &[u8] = &[
        b'\0', b'a', b's', b'm', 1, 0, 0, 0, //
        0, 15, 8, b'd', b'y', b'l', b'i', b'n', b'k', b'.', b'0', 1, 4, 0, 0, 0, 0, //
        1, 4, 1, 0x60, 0, 0, //
        3, 4, 3, 0, 0, 0, //
        7, 46, 3, //
        14, b'h', b'o', b'r', b'i', b'z', b'o', b'n', b'_', b'l', b'a', b'y', b'o', b'u', b't', 0,
        0, //
        10, b'h', b'o', b'r', b'i', b'z', b'o', b'n', b'_', b'i', b'n', 0, 1, //
        12, b'h', b'o', b'r', b'i', b'z', b'o', b'n', b'_', b'h', b'o', b'o', b'k', 0, 2, //
        10, 10, 3, 2, 0, 0x0b, 2, 0, 0x0b, 2, 0, 0x0b,
    ];
    let manifest = format!(
        "{MANIFEST}version = \"1.1.0\"\n{declarations}\n[wasm]\nsha512 = \"{}\"\ntoolchain = \"1.99.1\"\nbuilt_with = \"test\"\n",
        horizon_platform::mod_package::manifest::sha512_of(module)
    );
    let new = dir.join("ruby-1.1.0.hmod");
    fs::write(
        &new,
        horizon_platform::mod_package::Package::write_files(&manifest, &[("mod.wasm", module)])
            .unwrap(),
    )
    .unwrap();
    new
}

#[test]
fn previous_game_wasm_must_not_declare_internals() {
    let dir = scratch("previous-wasm");
    let home = dir.join("home");
    let install = |declarations| {
        let file = wasm_ruby(&dir, declarations);
        let index = index_of(&[("1.1.0", "26.3", &file)]);
        let p = index.project("ruby").unwrap();
        crate::browser::horizon::install_version(
            &index,
            &Files::LOCAL,
            p,
            &p.versions[0],
            &home,
            &|_, _| {},
        )
    };
    let error = install("[[internals]]\nkind='fn'\npath='game::helper'").unwrap_err();
    assert!(error.contains("uses game internals"), "{error}");
    assert!(installed::Installed::load(&home)
        .unwrap()
        .entries
        .is_empty());
    install("").unwrap();
    assert_eq!(installed_ruby(&home).0, "1.1.0");
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn wasm_update_waits_for_the_player() {
    let dir = scratch("auto-wasm");
    let home = dir.join("home");
    let old = ruby(&dir, "1.0.0", &["lamp"], &[]);
    let new = wasm_ruby(&dir, "");
    let first = index_of(&[("1.0.0", GAME, &old)]);
    let p = first.project("ruby").unwrap();
    install_version_guarded(
        &first,
        &Files::LOCAL,
        p,
        &p.versions[0],
        &home,
        |_| Ok(None),
        &|_, _| {},
    )
    .unwrap();
    let index = index_of(&[("1.1.0", GAME, &new), ("1.0.0", GAME, &old)]);
    let report = run_with(&index, &Files::LOCAL, &home, &PLAY, &|_, _| {});
    assert!(report.updated.is_empty(), "{report:?}");
    assert_eq!(report.held.len(), 1, "{report:?}");
    assert_eq!(
        installed_ruby(&home),
        ("1.0.0".into(), fs::read(&old).unwrap())
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn backup_paths_stay_in_the_backup_folder() {
    let dir = scratch("auto-backup-path");
    let home = dir.join("home");
    let v1 = ruby(&dir, "1.0.0", &["lamp"], &[]);
    let index = index_of(&[("1.0.0", GAME, &v1)]);
    let p = index.project("ruby").unwrap();
    install_version_guarded(
        &index,
        &Files::LOCAL,
        p,
        &p.versions[0],
        &home,
        |_| Ok(None),
        &|_, _| {},
    )
    .unwrap();
    let mut entry = installed::Installed::load(&home).unwrap().entries.remove(0);
    entry.version = "../../outside".into();
    let kept = keep(&home, &entry).unwrap();
    assert_eq!(kept.copy, "mod-browser/replaced/ruby");
    assert!(home.join(&kept.copy).is_file());

    let outside = home.join("outside");
    fs::write(&outside, b"untouched").unwrap();
    save_kept(
        &home,
        &[Kept {
            copy: "mod-browser/replaced/../../outside".into(),
            pid: 0,
            ..kept
        }],
    )
    .unwrap();
    recover(&home);
    assert_eq!(fs::read(outside).unwrap(), b"untouched");
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn failed_restore_keeps_its_record_for_retry() {
    let dir = scratch("auto-restore-retry");
    let home = dir.join("home");
    let v1 = ruby(&dir, "1.0.0", &["lamp"], &[]);
    let index = index_of(&[("1.0.0", GAME, &v1)]);
    let p = index.project("ruby").unwrap();
    install_version_guarded(
        &index,
        &Files::LOCAL,
        p,
        &p.versions[0],
        &home,
        |_| Ok(None),
        &|_, _| {},
    )
    .unwrap();
    let entry = installed::Installed::load(&home).unwrap().entries.remove(0);
    let mut kept = keep(&home, &entry).unwrap();
    kept.pid = 0;
    save_kept(&home, &[kept.clone()]).unwrap();
    let target = entry.path(&home).unwrap();
    fs::remove_file(&target).unwrap();
    fs::create_dir(&target).unwrap();
    recover(&home);
    assert_eq!(kept_list(&home).len(), 1);
    assert!(home.join(&kept.copy).is_file());
    let v2 = ruby(&dir, "1.1.0", &["lamp", "brick"], &[]);
    let newer = index_of(&[("1.1.0", GAME, &v2), ("1.0.0", GAME, &v1)]);
    let report = run_with(&newer, &Files::LOCAL, &home, &PLAY, &|_, _| {});
    assert!(report.updated.is_empty());
    assert_eq!(kept_list(&home).len(), 1);
    assert!(home.join(&kept.copy).is_file());
    fs::remove_dir(target).unwrap();
    recover(&home);
    assert_eq!(
        installed_ruby(&home),
        ("1.0.0".into(), fs::read(v1).unwrap())
    );
    assert!(kept_list(&home).is_empty());
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn an_update_cut_short_is_rolled_back_at_the_next_start() {
    let dir = scratch("auto-rollback");
    let home = dir.join("home");
    let v1 = ruby(&dir, "1.0.0", &["lamp"], &[]);
    let index = index_of(&[("1.0.0", GAME, &v1)]);
    let p = index.project("ruby").unwrap();
    install_version_guarded(
        &index,
        &Files::LOCAL,
        p,
        &p.versions[0],
        &home,
        |_| Ok(None),
        &|_, _| {},
    )
    .unwrap();
    let before = installed::Installed::load(&home).unwrap();
    let old = before.find(SourceId::Horizon, "ruby").unwrap().clone();
    // An earlier launcher kept 1.0.0, then stopped with a half-written file and the list still
    // naming 1.0.0.
    let mut k = keep(&home, &old).unwrap();
    k.pid = 0;
    save_kept(&home, &[k]).unwrap();
    fs::write(home.join(&old.file), b"half").unwrap();
    assert!(run(&home, &PLAY, false, &AtomicBool::new(false), &|_, _| {}).is_none());
    assert_eq!(
        installed_ruby(&home),
        ("1.0.0".into(), fs::read(&v1).unwrap())
    );
    assert!(kept_list(&home).is_empty());
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn the_report_says_what_changed_and_nothing_otherwise() {
    assert!(Report::default().lines().is_empty());
    let r = Report {
        updated: vec!["Ruby 1.1.0".into(), "Glow 2.0".into()],
        held: vec!["held".into()],
        ..Report::default()
    };
    assert_eq!(
        r.lines(),
        ["Updated automatically: Ruby 1.1.0, Glow 2.0.", "held"]
    );
}

/// Turning a mod off in the Mods page is the player's choice, and an automatic update replaces
/// the file without undoing it (#10071). A new install and the player's own install turn it on.
#[test]
fn an_automatic_update_keeps_a_disabled_mod_off() {
    use crate::browser::horizon::install_version;
    use crate::browser::java;
    let dir = scratch("auto-disabled");
    let home = dir.join("home");
    let v1 = ruby(&dir, "1.0.0", &["lamp"], &[]);
    let v2 = ruby(&dir, "1.1.0", &["lamp", "ore"], &[]);
    let v3 = ruby(&dir, "1.2.0", &["lamp", "ore", "brick"], &[]);
    let first = index_of(&[("1.0.0", GAME, &v1)]);
    let p = first.project("ruby").unwrap();
    install_version(&first, &Files::LOCAL, p, &p.versions[0], &home, &|_, _| {}).unwrap();
    assert!(java::is_enabled(&home, "ruby"), "a new install is on");

    // The player turns it off; the automatic update replaces its file and leaves it off.
    java::set_enabled(&home, "ruby", false).unwrap();
    let index = index_of(&[("1.1.0", GAME, &v2), ("1.0.0", GAME, &v1)]);
    let report = run_with(&index, &Files::LOCAL, &home, &PLAY, &|_, _| {});
    assert_eq!(report.updated, ["Ruby 1.1.0"], "{report:?}");
    assert!(!java::is_enabled(&home, "ruby"), "the update kept it off");
    assert_eq!(
        installed_ruby(&home),
        ("1.1.0".into(), fs::read(&v2).unwrap())
    );

    // Turned back on, the next automatic update leaves it on.
    java::set_enabled(&home, "ruby", true).unwrap();
    let index = index_of(&[("1.2.0", GAME, &v3), ("1.1.0", GAME, &v2)]);
    let report = run_with(&index, &Files::LOCAL, &home, &PLAY, &|_, _| {});
    assert_eq!(report.updated, ["Ruby 1.2.0"], "{report:?}");
    assert!(java::is_enabled(&home, "ruby"));

    // The player's own install of the installed, disabled mod turns it on again.
    java::set_enabled(&home, "ruby", false).unwrap();
    let v4 = ruby(&dir, "1.3.0", &["lamp"], &[]);
    let index = index_of(&[("1.3.0", GAME, &v4), ("1.2.0", GAME, &v3)]);
    let p = index.project("ruby").unwrap();
    install_version(&index, &Files::LOCAL, p, &p.versions[0], &home, &|_, _| {}).unwrap();
    assert!(java::is_enabled(&home, "ruby"), "an explicit install is on");
    assert_eq!(
        installed_ruby(&home),
        ("1.3.0".into(), fs::read(&v4).unwrap())
    );
}

#[test]
fn auto_update_and_manual_mutation_do_not_race_or_lose_entries() {
    use std::sync::mpsc::channel;
    use std::sync::Arc;
    use std::time::Duration;

    let dir = scratch("auto-race-install");
    let home = dir.join("home");
    let v1 = ruby(&dir, "1.0.0", &["block1"], &[]);
    let v2 = ruby(&dir, "1.1.0", &["block1"], &[]);
    let index = Arc::new(index_of(&[("1.1.0", GAME, &v2), ("1.0.0", GAME, &v1)]));

    // Start with Ruby 1.0.0 installed.
    let p_ruby = index.project("ruby").unwrap();
    install_version_guarded(
        &index,
        &Files::LOCAL,
        p_ruby,
        &p_ruby.versions[1], // 1.0.0
        &home,
        |_| Ok(None),
        &|_, _| {},
    )
    .unwrap();

    let initial = installed::Installed::load(&home).unwrap();
    assert_eq!(initial.entries.len(), 1);
    assert_eq!(initial.entries[0].version, "1.0.0");

    let (auto_started_tx, auto_started_rx) = channel();
    let (auto_resume_tx, auto_resume_rx) = channel();

    let home_auto = home.clone();
    let index_auto = index.clone();
    let auto_thread = std::thread::spawn(move || {
        let resume = std::sync::Mutex::new(auto_resume_rx);
        run_with(
            &index_auto,
            &Files::LOCAL,
            &home_auto,
            &PLAY,
            &|_line, _fraction| {
                let _ = auto_started_tx.send(());
                if let Ok(rx) = resume.lock() {
                    let _ = rx.recv_timeout(Duration::from_secs(5));
                }
            },
        )
    });

    auto_started_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("auto update started");

    let home_manual = home.clone();
    let index_manual = index.clone();
    let manual_thread = std::thread::spawn(move || {
        let p_coords = index_manual.project("coords_hud").unwrap();
        install_version_guarded(
            &index_manual,
            &Files::LOCAL,
            p_coords,
            &p_coords.versions[0],
            &home_manual,
            |_| Ok(None),
            &|_, _| {},
        )
    });

    let _ = auto_resume_tx.send(());

    let report = auto_thread.join().expect("auto thread finished");
    assert_eq!(report.updated, vec!["Ruby 1.1.0"]);

    let manual_result = manual_thread.join().expect("manual thread finished");
    assert!(manual_result.is_ok(), "{:?}", manual_result.err());

    let final_installed = installed::Installed::load(&home).unwrap();
    assert_eq!(
        final_installed.entries.len(),
        2,
        "entries clobbered: {:?}",
        final_installed.entries
    );
    let ruby_entry = final_installed
        .find(SourceId::Horizon, "ruby")
        .expect("ruby present");
    assert_eq!(ruby_entry.version, "1.1.0");
    let coords_entry = final_installed
        .find(SourceId::Horizon, "coords_hud")
        .expect("coords_hud present");
    assert_eq!(coords_entry.version, "0.1.0");

    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn auto_update_does_not_revive_concurrently_removed_mod() {
    use std::sync::mpsc::channel;
    use std::sync::Arc;
    use std::time::Duration;

    let dir = scratch("auto-race-remove");
    let home = dir.join("home");
    let v1 = ruby(&dir, "1.0.0", &["block1"], &[]);
    let v2 = ruby(&dir, "1.1.0", &["block1"], &[]);
    let index = Arc::new(index_of(&[("1.1.0", GAME, &v2), ("1.0.0", GAME, &v1)]));

    let p_ruby = index.project("ruby").unwrap();
    install_version_guarded(
        &index,
        &Files::LOCAL,
        p_ruby,
        &p_ruby.versions[1],
        &home,
        |_| Ok(None),
        &|_, _| {},
    )
    .unwrap();
    let p_coords = index.project("coords_hud").unwrap();
    install_version_guarded(
        &index,
        &Files::LOCAL,
        p_coords,
        &p_coords.versions[0],
        &home,
        |_| Ok(None),
        &|_, _| {},
    )
    .unwrap();

    assert_eq!(installed::Installed::load(&home).unwrap().entries.len(), 2);

    let (auto_started_tx, auto_started_rx) = channel();
    let (auto_resume_tx, auto_resume_rx) = channel();

    let home_auto = home.clone();
    let index_auto = index.clone();
    let auto_thread = std::thread::spawn(move || {
        let resume = std::sync::Mutex::new(auto_resume_rx);
        run_with(
            &index_auto,
            &Files::LOCAL,
            &home_auto,
            &PLAY,
            &|_line, _fraction| {
                let _ = auto_started_tx.send(());
                if let Ok(rx) = resume.lock() {
                    let _ = rx.recv_timeout(Duration::from_secs(5));
                }
            },
        )
    });

    auto_started_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("auto update started");

    let home_manual = home.clone();
    let remove_thread = std::thread::spawn(move || installed::remove(&home_manual, "coords_hud"));

    let _ = auto_resume_tx.send(());

    let _report = auto_thread.join().expect("auto thread finished");
    let remove_result = remove_thread.join().expect("remove thread finished");
    assert!(remove_result.is_ok(), "{:?}", remove_result.err());

    let final_installed = installed::Installed::load(&home).unwrap();
    assert_eq!(final_installed.entries.len(), 1);
    assert!(final_installed
        .find(SourceId::Horizon, "coords_hud")
        .is_none());
    let ruby_entry = final_installed
        .find(SourceId::Horizon, "ruby")
        .expect("ruby present");
    assert_eq!(ruby_entry.version, "1.1.0");

    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn an_update_that_needs_another_mod_waits_for_the_player() {
    let dir = scratch("auto-new-dependency");
    let v1 = ruby(&dir, "1.0.0", &["a"], &[]);
    let v2 = dir.join("ruby-1.1.0.hmod");
    let manifest = format!("{MANIFEST}version = \"1.1.0\"\n[dependencies]\ncore = \"^1\"\n");
    let block = [("data/ruby/horizon/block/a.json", BLOCK)];
    let bytes = horizon_platform::mod_package::Package::write_files(&manifest, &block).unwrap();
    fs::write(&v2, bytes).unwrap();
    let home = with_ruby(&dir, &v1);

    let mut index = index_of(&[("1.1.0", GAME, &v2), ("1.0.0", GAME, &v1)]);
    let mut core = index.project("ruby").unwrap().clone();
    core.id = "core".into();
    core.name = "Core".into();
    core.versions.truncate(1);
    core.versions[0].version = "1.0.0".into();
    index.projects.push(core);
    let ruby = index.projects.iter_mut().find(|p| p.id == "ruby").unwrap();
    ruby.versions[0].dependencies = vec![index::Requirement {
        id: "core".into(),
        version: "^1".into(),
        sha256: String::new(),
    }];

    let report = run_with(&index, &Files::LOCAL, &home, &PLAY, &|_, _| {});
    assert_eq!(installed_ruby(&home).0, "1.0.0", "{report:?}");
    assert!(report.held[0].contains("also needs Core"), "{report:?}");
    fs::remove_dir_all(&dir).unwrap();
}

/// App's update needs Ruby ^1 and goes first: Ruby 2.0.0, in the same pass, would break it.
#[test]
fn an_update_another_installed_mod_cant_use_waits_for_the_player() {
    let dir = scratch("auto-dependent");
    let app = |version: &str, dependencies: &str| {
        let manifest = format!(
            "id = \"app\"\nname = \"App\"\napi = \"0.2\"\nside = \"both\"\n\
             capabilities = [\"registries\"]\nversion = \"{version}\"\n{dependencies}"
        );
        let block = [("data/app/horizon/block/a.json", BLOCK)];
        let bytes = horizon_platform::mod_package::Package::write_files(&manifest, &block).unwrap();
        let path = dir.join(format!("app-{version}.hmod"));
        fs::write(&path, bytes).unwrap();
        path
    };
    let (app1, app2) = (
        app("1.0.0", ""),
        app("1.1.0", "[dependencies]\nruby = \"^1\"\n"),
    );
    let ruby1 = ruby(&dir, "1.0.0", &["a"], &[]);
    let ruby2 = ruby(&dir, "2.0.0", &["a"], &[]);
    let mut index = index_of(&[("2.0.0", GAME, &ruby2), ("1.0.0", GAME, &ruby1)]);
    let listed = index_of(&[("1.1.0", GAME, &app2), ("1.0.0", GAME, &app1)]);
    let mut app = listed.project("ruby").unwrap().clone();
    (app.id, app.name) = ("app".into(), "App".into());
    app.versions[0].dependencies = vec![index::Requirement {
        id: "ruby".into(),
        version: "^1".into(),
        sha256: String::new(),
    }];
    index.projects.push(app);

    let home = dir.join("home");
    for id in ["app", "ruby"] {
        let p = index.project(id).unwrap();
        let first = &p.versions[1];
        let on = |_: &Path| Ok(Some(true));
        install_version_guarded(&index, &Files::LOCAL, p, first, &home, on, &|_, _| {}).unwrap();
    }
    let report = run_with(&index, &Files::LOCAL, &home, &PLAY, &|_, _| {});
    assert_eq!(report.updated, ["App 1.1.0"], "{report:?}");
    assert_eq!(installed_ruby(&home).0, "1.0.0", "{report:?}");
    assert!(report.held[0].contains("App can't use"), "{report:?}");
    // Nothing else needs it back: with App off, Ruby updates.
    java::set_enabled(&home, "app", false).unwrap();
    let report = run_with(&index, &Files::LOCAL, &home, &PLAY, &|_, _| {});
    assert_eq!(report.updated, ["Ruby 2.0.0"], "{report:?}");
    fs::remove_dir_all(&dir).unwrap();
}

/// The game goes by a mod's manifest id, so a file put in by hand can have any name.
#[test]
fn an_update_waits_for_an_installed_mod_whatever_its_file_is_called() {
    let dir = scratch("auto-dependent-file");
    let ruby1 = ruby(&dir, "1.0.0", &["a"], &[]);
    let ruby2 = ruby(&dir, "2.0.0", &["a"], &[]);
    let home = with_ruby(&dir, &ruby1);
    let manifest = "id = \"app\"\nname = \"App\"\napi = \"0.2\"\nside = \"both\"\n\
                    capabilities = [\"registries\"]\nversion = \"1.0.0\"\n\
                    [dependencies]\nruby = \"^1\"\n";
    let block = [("data/app/horizon/block/a.json", BLOCK)];
    let bytes = horizon_platform::mod_package::Package::write_files(manifest, &block).unwrap();
    fs::write(home.join(java::MODS_DIR).join("app-1.0.hmod"), bytes).unwrap();
    java::set_enabled(&home, "app", true).unwrap();

    let index = index_of(&[("2.0.0", GAME, &ruby2), ("1.0.0", GAME, &ruby1)]);
    let report = run_with(&index, &Files::LOCAL, &home, &PLAY, &|_, _| {});
    assert_eq!(installed_ruby(&home).0, "1.0.0", "{report:?}");
    assert!(report.held[0].contains("App can't use"), "{report:?}");
    fs::remove_dir_all(&dir).unwrap();
}

/// Ruby 1.0.0 installed in a new game folder in `dir`, from its file `v1`.
fn with_ruby(dir: &Path, v1: &Path) -> PathBuf {
    let home = dir.join("home");
    let first = index_of(&[("1.0.0", GAME, v1)]);
    let p = first.project("ruby").unwrap();
    install_version_guarded(
        &first,
        &Files::LOCAL,
        p,
        &p.versions[0],
        &home,
        |_: &Path| Ok(None),
        &|_, _| {},
    )
    .unwrap();
    home
}

/// Play fetches no index for a folder with no registry project installed, nor for one a run
/// went through in the last ten minutes.
#[test]
fn play_fetches_no_index_without_registry_projects_or_after_a_recent_run() {
    let _at_play = at_play_lock();
    let dir = scratch("auto-at-play");
    let never = || -> Result<Loaded, String> { panic!("the index was fetched") };
    let empty = dir.join("empty");
    fs::create_dir_all(&empty).unwrap();
    let ran = at_play_with(&empty, &PLAY, true, &never, &|_, _| {});
    assert_eq!((ran.0, ran.1), (None, false));

    let v1 = ruby(&dir, "1.0.0", &["lamp"], &[]);
    let home = with_ruby(&dir, &v1);
    went_through(&home);
    let ran = at_play_with(&home, &PLAY, true, &never, &|_, _| {});
    assert_eq!((ran.0, ran.1), (None, false));
    assert_eq!(installed_ruby(&home).0, "1.0.0");

    // The shortcut still recovers an interrupted update a crash left here, as every Play did
    // before it: the file it half-wrote is put back, still without fetching the index.
    let old = installed::Installed::load(&home)
        .unwrap()
        .find(SourceId::Horizon, "ruby")
        .unwrap()
        .clone();
    let mut kept = keep(&home, &old).unwrap();
    kept.pid = 0;
    save_kept(&home, &[kept]).unwrap();
    fs::write(home.join(&old.file), b"half").unwrap();
    let ran = at_play_with(&home, &PLAY, false, &never, &|_, _| {});
    assert_eq!((ran.0, ran.1), (None, false));
    assert_eq!(
        installed_ruby(&home),
        ("1.0.0".into(), fs::read(&v1).unwrap())
    );
    assert!(kept_list(&home).is_empty());
    fs::remove_dir_all(&dir).unwrap();
}

/// A stop asked during a mod's update lets that mod finish and starts no other; Play asks it of
/// the start's batch and has the updates run again after the game.
#[test]
fn a_stopped_run_ends_between_two_mods() {
    let _at_play = at_play_lock();
    let dir = scratch("auto-stop");
    let v1 = ruby(&dir, "1.0.0", &["lamp"], &[]);
    let v2 = ruby(&dir, "1.1.0", &["lamp", "ore"], &[]);
    let v3 = ruby(&dir, "1.2.0", &["lamp", "ore", "brick"], &[]);
    let home = with_ruby(&dir, &v1);
    let index = index_of(&[("1.1.0", GAME, &v2), ("1.0.0", GAME, &v1)]);
    let stop = AtomicBool::new(false);
    let report = run_until(&index, &Files::LOCAL, &home, &PLAY, &stop, &|_, _| {
        stop.store(true, Ordering::Relaxed)
    });
    assert_eq!(report.updated, ["Ruby 1.1.0"], "the mod it was on finishes");
    assert_eq!(
        installed_ruby(&home),
        ("1.1.0".into(), fs::read(&v2).unwrap())
    );
    let index = index_of(&[
        ("1.2.0", GAME, &v3),
        ("1.1.0", GAME, &v2),
        ("1.0.0", GAME, &v1),
    ]);
    let report = run_until(&index, &Files::LOCAL, &home, &PLAY, &stop, &|_, _| {});
    assert_eq!(report, Report::default(), "no other starts");
    assert_eq!(installed_ruby(&home).0, "1.1.0");

    let batch = Batch::start();
    let never = || -> Result<Loaded, String> { panic!("the index was fetched") };
    let ran = at_play_with(&home, &PLAY, true, &never, &|_, _| {});
    assert_eq!((ran.0, ran.1), (None, true), "again after the game");
    assert!(batch.stop().load(Ordering::Relaxed));
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn auto_update_skips_incompatible_wasm_versions() {
    let dir = scratch("auto-incompatible-wasm");
    let v1 = ruby(&dir, "1.0.0", &["lamp"], &[]);
    let v2 = ruby(&dir, "1.1.0", &["lamp", "ore"], &[]);
    let home = with_ruby(&dir, &v1);
    let mut index = index_of(&[("1.1.0", GAME, &v2), ("1.0.0", GAME, &v1)]);
    let ruby_proj = index.projects.iter_mut().find(|p| p.id == "ruby").unwrap();
    ruby_proj.versions[0].wasm = Some(index::Wasm {
        denied_calls: vec!["ClientHost::clipboard_text".into()],
        unused_denied_calls: Vec::new(),
        legacy_transport: false,
        sdk: None,
    });
    let entry = installed::Installed::load(&home)
        .unwrap()
        .find(SourceId::Horizon, "ruby")
        .unwrap()
        .clone();
    assert_eq!(decide(&index, &entry, &PLAY), Decision::Skip);
    let _ = fs::remove_dir_all(&dir);
}
