#[test]
fn the_uses_table_is_not_part_of_a_mods_digest() {
    let source = [("Cargo.toml", b"a".as_slice()), ("src/lib.rs", b"b")];
    let packed = [source[0], source[1], ("uses.json", b"{}".as_slice())];
    assert_eq!(
        archive_digest(packed.into_iter()),
        archive_digest(source.into_iter())
    );
    assert_eq!(
        archive_digest(source.into_iter()),
        native_mods::digest(source.into_iter())
    );
}

#[test]
fn only_the_changed_mod_needs_a_build() {
    let m = |id: &str, v: &str, d: Option<&str>| (id.into(), v.into(), d.map(Into::into));
    let built = [m("ores", "1.0", Some("a")), m("maps", "2.0", Some("b"))];
    // `maps` updated, `ores` untouched, `tools` new: only the changed and new ones build.
    let enabled = [
        m("ores", "1.0", Some("a")),
        m("maps", "2.1", Some("c")),
        m("tools", "1.0", None),
    ];
    assert_eq!(unbuilt(&enabled, Some(&built)), ["maps", "tools"]);
    // Same version, other files (a reinstalled local `.hmod`): that one builds again.
    assert_eq!(
        unbuilt(&[m("ores", "1.0", Some("z"))], Some(&built)),
        ["ores"]
    );
    // An old record without digests still counts as built.
    assert!(unbuilt(
        &[m("ores", "1.0", Some("a"))],
        Some(&[m("ores", "1.0", None)])
    )
    .is_empty());
    assert_eq!(unbuilt(&enabled[..1], None), ["ores"]);
}

use super::*;

fn m(id: &str, version: &str) -> Mod {
    (id.into(), version.into(), None)
}

fn d(id: &str, version: &str, digest: &str) -> Mod {
    (id.into(), version.into(), Some(digest.into()))
}

#[test]
fn declared_paths_use_the_common_owner_for_both_code_targets() {
    let header = "id='owner'\nname='Owner'\nversion='1.0.0'\napi='0.2'\ncapabilities=['registries']\ninternals=[{path='Game',hash='game'},{path='Game::world',kind='field',hash='world'}]\n";
    for target in [
        format!(
            "[native]\ngame='26.3'\nhorizon='{}'\nmixins='{}'\n",
            "a".repeat(40),
            "b".repeat(40)
        ),
        format!("[wasm]\nsha512='{}'\ntoolchain='1.99.1'\n", "0".repeat(128)),
    ] {
        let manifest =
            horizon_platform::mod_package::Manifest::parse(&format!("{header}{target}")).unwrap();
        assert_eq!(declared_internals(&manifest), ["Game", "Game::world"]);
    }
}

#[test]
fn wasm_package_changes_invalidate_the_build_view_cache() {
    let home = std::env::temp_dir().join(format!("wasm-build-view-{}", std::process::id()));
    fs::create_dir_all(home.join(horizon_platform::mod_package::mod_list::DIR)).unwrap();
    let package = home
        .join(horizon_platform::mod_package::mod_list::DIR)
        .join("example.hmod");
    fs::write(&package, b"a").unwrap();
    let before = fingerprint(&home, None);
    fs::write(&package, b"ab").unwrap();
    // Package changes must re-read the manifest to notice added or removed listeners.
    assert_ne!(
        before,
        fingerprint(&home, None),
        "wasm packages invalidate the selection cache"
    );
    let native = home.join(native_mods::INSTALLED);
    fs::create_dir_all(&native).unwrap();
    fs::write(native.join("example.hmod"), b"a").unwrap();
    assert_ne!(
        before,
        fingerprint(&home, None),
        "a native package is a build input"
    );
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn an_enabled_wasm_mod_needs_no_native_build() {
    let home = tempfile::tempdir().unwrap();
    let folder = home
        .path()
        .join(horizon_platform::mod_package::mod_list::DIR);
    fs::create_dir_all(&folder).unwrap();
    // A shared wasm member with the required three exports.
    let mut module = b"\0asm\x01\0\0\0".to_vec();
    let mut section = |id: u8, bytes: &[u8]| {
        module.extend([id, bytes.len() as u8]);
        module.extend(bytes);
    };
    section(0, b"\x08dylink.0\x01\x04\0\0\0\0");
    section(1, &[1, 0x60, 0, 0]);
    section(3, &[1, 0]);
    let mut exports = vec![3];
    for name in ["horizon_layout", "horizon_in", "horizon_hook"] {
        exports.push(name.len() as u8);
        exports.extend(name.as_bytes());
        exports.extend([0, 0]);
    }
    section(7, &exports);
    section(10, &[1, 2, 0, 0x0b]);
    let manifest = format!("id='wasm_test'\nname='Wasm test'\nversion='1.0.0'\napi='0.2'\ncapabilities=['registries']\n[wasm]\nsha512='{}'\ntoolchain='1.99.1'\nbuilt_with='selection fixture'\n", horizon_platform::mod_package::manifest::sha512_of(&module));
    let bytes =
        horizon_platform::mod_package::Package::write_files(&manifest, &[("mod.wasm", &module)])
            .unwrap();
    fs::write(folder.join("test.hmod"), bytes).unwrap();
    java::set_enabled(home.path(), "wasm_test", true).unwrap();
    assert!(enabled(home.path()).is_empty());
}

/// Writes native mod `memo` at `version` to `path`, last written at `time`.
pub(crate) fn write_memo_bundle(path: &Path, version: &str, time: std::time::SystemTime) {
    write_memo_source(path, version, time, "pub fn hooks() {}\n");
}

fn write_memo_source(path: &Path, version: &str, time: std::time::SystemTime, source: &str) {
    use std::io::Write;
    let pin = "a".repeat(40);
    let file = fs::File::create(path).unwrap();
    let mut zip = zip::ZipWriter::new(&file);
    let manifest = format!(
        "id = 'memo'\nname = 'memo'\nversion = '{version}'\napi = '0.2'\ncapabilities = ['registries']\n[native]\ngame = '26.3'\nhorizon = '{pin}'\nmixins = '{pin}'\n"
    );
    for (name, bytes) in [
        ("horizon-mod.toml", manifest.as_str()),
        ("Cargo.toml", "[package]\nname = 'memo'\nversion = '1'\n"),
        ("src/lib.rs", source),
    ] {
        zip.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(bytes.as_bytes()).unwrap();
    }
    zip.finish().unwrap();
    file.set_modified(time).unwrap();
}

/// The window's thread keys the mods it turned on by its last read of the folder, which may
/// be from before the on/off list changed: the answer read for the new list is never given
/// for the old one, on any thread.
#[test]
fn a_mod_turned_on_and_off_again_is_off_on_every_thread() {
    use std::time::SystemTime;
    let scratch = tempfile::tempdir().unwrap();
    let home = scratch.path().to_path_buf();
    fs::create_dir_all(home.join(native_mods::INSTALLED)).unwrap();
    let path = home.join(native_mods::INSTALLED).join("memo.hmod");
    write_memo_bundle(&path, "1.0", SystemTime::now() - Duration::from_secs(60));
    let on = |home: &Path| enabled(home).len();
    std::thread::spawn({
        let home = home.clone();
        move || {
            draws_here();
            files_fingerprint(&home);
            java::set_enabled(&home, "memo", true).unwrap();
            assert_eq!(on(&home), 1, "turned on");
            java::set_enabled(&home, "memo", false).unwrap();
            assert_eq!(on(&home), 0, "turned off again, on the window's thread");
        }
    })
    .join()
    .unwrap();
    assert_eq!(on(&home), 0, "turned off again, on another thread");
}

#[test]
fn enabled_reads_again_whatever_changed_since() {
    use std::time::SystemTime;
    let home = std::env::temp_dir().join(format!("native-memo-{}", std::process::id()));
    let _ = fs::remove_dir_all(&home);
    fs::create_dir_all(home.join(native_mods::INSTALLED)).unwrap();
    let path = home.join(native_mods::INSTALLED).join("memo.hmod");
    // Every version has the same length, so only the file's time can tell them apart.
    let write = |version: &str, time: SystemTime| write_memo_bundle(&path, version, time);
    let versions = || -> Vec<String> { enabled(&home).into_iter().map(|m| m.1).collect() };
    let old = SystemTime::now() - Duration::from_secs(60);
    write("1.1", old);
    java::set_enabled(&home, "memo", true).unwrap();
    assert_eq!(versions(), ["1.1"]);
    assert_eq!(versions(), ["1.1"], "asked again, the same answer");
    java::set_enabled(&home, "memo", false).unwrap();
    assert!(versions().is_empty(), "turned off");
    java::set_enabled(&home, "memo", true).unwrap();
    write("1.2", old - Duration::from_secs(60));
    assert_eq!(
        versions(),
        ["1.2"],
        "replaced with an older file of the same size"
    );
    // Written now, then again within the same time: read each time, never kept.
    let now = SystemTime::now();
    write("1.3", now);
    assert_eq!(versions(), ["1.3"]);
    write("1.4", now);
    assert_eq!(versions(), ["1.4"], "a file just written is read again");
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn github_and_local_files_are_listed_once_and_drive_build_state() {
    use crate::browser::{installed, Kind, SourceId};
    use std::io::Write;
    let home = std::env::temp_dir().join(format!("native-list-{}", std::process::id()));
    let _ = fs::remove_dir_all(&home);
    fs::create_dir_all(home.join(native_mods::INSTALLED)).unwrap();
    let pin = "a".repeat(40);
    for (file, id) in [
        ("registry", "registry"),
        ("github", "github"),
        ("renamed", "local"),
    ] {
        let path = home
            .join(native_mods::INSTALLED)
            .join(format!("{file}.hmod"));
        let mut zip = zip::ZipWriter::new(fs::File::create(path).unwrap());
        let manifest = format!(
            "id = '{id}'\nname = '{id}'\nversion = '1.2'\napi = '0.2'\ncapabilities = ['registries']\n[native]\ngame = '26.3'\nhorizon = '{pin}'\nmixins = '{pin}'\n"
        );
        for (name, bytes) in [
            ("horizon-mod.toml", manifest.as_str()),
            (
                "Cargo.toml",
                "[package]\nname = 'unrelated'\nversion = '9'\n",
            ),
            ("src/lib.rs", "pub fn hooks() {}\n"),
        ] {
            zip.start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(bytes.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
    }
    let record = crate::github_mods::Origin {
        id: "github".into(),
        version: "1.2".into(),
        owner: "example".into(),
        repo: "mods".into(),
        tag: None,
        commit: pin,
        asset: None,
        sha256: "ab".repeat(32),
    };
    fs::write(
        home.join(native_mods::INSTALLED).join("github.origin.json"),
        serde_json::to_vec(&record).unwrap(),
    )
    .unwrap();
    installed::Installed {
        entries: vec![installed::Entry {
            source: SourceId::Horizon,
            project: "registry".into(),
            slug: "registry".into(),
            title: "Registry mod".into(),
            kind: Kind::Mod,
            version: "1.2".into(),
            number: "1.2".into(),
            file: format!("{}/registry.hmod", native_mods::INSTALLED),
            checksum: String::new(),
            page: String::new(),
            dependency: false,
            verdict: None,
            skipped: vec![],
            namespaces: vec![],
            required_deps: vec![],
            pinned_deps: Default::default(),
        }],
    }
    .save(&home)
    .unwrap();
    let files = untracked(&home);
    let seen: Vec<_> = files
        .iter()
        .map(|m| (m.id.as_str(), m.version.as_str(), m.origin.is_some()))
        .collect();
    assert_eq!(seen, [("github", "1.2", true), ("local", "1.2", false)]);
    assert!(files.iter().all(|m| matches!(&m.icon, Ok(None))));
    for id in ["registry", "github", "local"] {
        java::set_enabled(&home, id, true).unwrap();
    }
    assert_eq!(state(&enabled(&home), None), State::NotBuilt);
    let mut pins = pinning(&home, &"a".repeat(40));
    pins.sort();
    assert_eq!(
        pins,
        ["github", "local", "registry"],
        "fit reads the enabled flat packages, including a renamed local file"
    );
    assert!(pinning(&home, &"b".repeat(40)).is_empty());
    for id in ["registry", "github", "local"] {
        java::set_enabled(&home, id, false).unwrap();
    }
    assert_eq!(state(&enabled(&home), None), State::NoMods);
    assert!(
        bundles_on(&home).is_empty(),
        "disabled packages pin nothing"
    );
    assert_eq!(
        untracked(&home).len(),
        2,
        "disabled mods remain in the list"
    );
    let before = fingerprint(&home, None);
    fs::remove_file(home.join(&files[0].file)).unwrap();
    assert_ne!(before, fingerprint(&home, None));
    assert_eq!(
        untracked(&home).len(),
        1,
        "a stale origin is not an installed mod"
    );
    fs::write(
        home.join(native_mods::INSTALLED).join("broken.hmod"),
        b"broken",
    )
    .unwrap();
    let files = untracked(&home);
    assert_eq!(
        files[0].id, "broken",
        "unreadable files can still be removed"
    );
    assert!(files[0].icon.is_err(), "a refusal is not an absent icon");
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn an_unreadable_copy_has_no_switch_and_a_renamed_tracked_file_no_second_row() {
    use crate::browser::installed;
    use std::io::Write;
    let home = tempfile::tempdir().unwrap();
    let folder = home
        .path()
        .join(horizon_platform::mod_package::mod_list::DIR);
    fs::create_dir_all(&folder).unwrap();
    // Its id would be only its file name, which could be another mod's.
    fs::write(folder.join("ruby.hmod"), b"corrupt").unwrap();
    fs::write(folder.join("Gem.hmod"), b"corrupt").unwrap();
    // A valid copy whose id is the corrupt file's name keeps its switch.
    let mut zip = zip::ZipWriter::new(fs::File::create(folder.join("my-build.hmod")).unwrap());
    zip.start_file("horizon-mod.toml", zip::write::SimpleFileOptions::default())
        .unwrap();
    zip.write_all(
        b"id = 'ruby'
name = 'Ruby'
version = '1'
api = '0.2'
capabilities = ['registries']
",
    )
    .unwrap();
    zip.finish().unwrap();
    let entry: installed::Entry = serde_json::from_value(serde_json::json!({"source":"horizon","project":"gem","slug":"gem","title":"Gem","kind":"mod","version":"1","number":"1","file":"horizon-mods/gem.hmod","checksum":"","page":""})).unwrap();
    installed::Installed {
        entries: vec![entry],
    }
    .save(home.path())
    .unwrap();
    let files = untracked(home.path());
    let seen: Vec<_> = files.iter().map(|f| (f.file.as_str(), f.switch)).collect();
    // A folder that ignores case: `Gem.hmod` is the tracked `gem.hmod` renamed, not a second
    // mod. A case-sensitive one holds two files.
    let renamed = folder.join("gem.hmod").exists();
    let mut expected = vec![
        ("horizon-mods/my-build.hmod", true),
        ("horizon-mods/ruby.hmod", false),
    ];
    if !renamed {
        expected.insert(0, ("horizon-mods/Gem.hmod", false));
    }
    assert_eq!(seen, expected);
}

/// The window's thread gets a folder's files as last read and never reads them again itself:
/// a change shows once a worker has read it, from the window's timer alone, and counts as an
/// answer (#25505).
#[test]
fn the_window_sees_a_changed_folder_after_a_worker_read_it() {
    let scratch = tempfile::tempdir().unwrap();
    let home = scratch.path().to_path_buf();
    let folder = home.join(native_mods::INSTALLED);
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("first.hmod"), b"one").unwrap();
    std::thread::spawn(move || {
        draws_here();
        let before = files_fingerprint(&home);
        let answers_before = answers();
        fs::write(folder.join("second.hmod"), b"two").unwrap();
        assert_eq!(
            files_fingerprint(&home),
            before,
            "read again on the window's thread"
        );
        // Nothing asks again: the message timer alone reads the change.
        let kept = || {
            let reads = files_read();
            let read = reads.iter().find(|read| read.home == home).unwrap();
            read.files.clone()
        };
        let deadline = Instant::now() + Duration::from_secs(10);
        while kept() == before {
            assert!(Instant::now() < deadline, "no worker read the change");
            std::thread::sleep(Duration::from_millis(20));
            refresh();
        }
        assert!(answers() > answers_before, "a change counts as an answer");
        let after = files_fingerprint(&home);
        assert_ne!(after, before);
        assert_eq!(
            after,
            files_fingerprint_with(&home, &java::mods_list(&home))
        );
    })
    .join()
    .unwrap();
}

#[test]
fn a_retired_hnmod_is_listed_to_remove_but_never_built() {
    use std::io::Write;
    let home = tempfile::tempdir().unwrap();
    let folder = home.path().join(native_mods::INSTALLED);
    fs::create_dir_all(&folder).unwrap();
    let before = fingerprint(home.path(), None);
    // As launchers before 0.2.70 installed them (#17934): `horizon-native.json` and
    // `mixins/<id>/`, which today's package reader refuses.
    for name in ["teem_client-0.1.0.hnmod", "zoom.hnmod"] {
        let mut zip = zip::ZipWriter::new(fs::File::create(folder.join(name)).unwrap());
        zip.start_file(
            "horizon-native.json",
            zip::write::SimpleFileOptions::default(),
        )
        .unwrap();
        zip.write_all(b"{\"schema\": 1}").unwrap();
        zip.finish().unwrap();
    }
    let record = crate::github_mods::Origin {
        id: "zoom".into(),
        version: "1.0".into(),
        owner: "example".into(),
        repo: "zoom".into(),
        tag: None,
        commit: "a".repeat(40),
        asset: None,
        sha256: "ab".repeat(32),
    };
    fs::write(
        folder.join("zoom.origin.json"),
        serde_json::to_vec(&record).unwrap(),
    )
    .unwrap();
    assert_ne!(
        before,
        fingerprint(home.path(), None),
        "the Mods page reads the folder again"
    );
    let files = untracked(home.path());
    let seen: Vec<_> = files.iter().map(|m| m.file.as_str()).collect();
    assert_eq!(
        seen,
        [
            "horizon-native-mods/teem_client-0.1.0.hnmod",
            "horizon-native-mods/zoom.hnmod"
        ]
    );
    assert!(
        files.iter().all(|m| m.icon.is_err()),
        "each row says why it doesn't load"
    );
    assert!(
        files[1].origin.is_none(),
        "Remove deletes the file itself, not a GitHub install's .hmod"
    );
    for file in &files {
        java::set_enabled(home.path(), &file.id, true).unwrap();
    }
    assert!(enabled(home.path()).is_empty(), "nothing to build");
    assert!(bundles_on(home.path()).is_empty());
}

#[test]
fn an_old_format_hmod_says_it_needs_a_new_sdk_version_and_asks_for_no_build() {
    let home = tempfile::tempdir().unwrap();
    let folder = home.path().join(native_mods::INSTALLED);
    fs::create_dir_all(&folder).unwrap();
    let mut zip = zip::ZipWriter::new(fs::File::create(folder.join("fullbright.hmod")).unwrap());
    zip.start_file(
        "horizon-native.json",
        zip::write::SimpleFileOptions::default(),
    )
    .unwrap();
    std::io::Write::write_all(&mut zip, b"{\"schema\": 1}").unwrap();
    zip.finish().unwrap();
    let files = untracked(home.path());
    assert!(files[0].legacy && !files[0].retired());
    assert_eq!(files[0].note(), Some(legacy_note()));
    assert!(!asks_for_build(&files));
    assert!(enabled(home.path()).is_empty());
}

/// `<file>.hmod` in `home`'s native folder: a package whose id is the TOML value `id`, with
/// `[[inject]]` when `inject`.
fn write_hmod(home: &Path, file: &str, id: &str, inject: bool) {
    let rows = if inject {
        "[[inject]]\nid = 'tick'\nat = 'game::tick'\nkind = 'head'\nwith = 'tick'\n"
    } else {
        ""
    };
    write_hmod_rows(home, file, id, rows);
}

/// [`write_hmod`] with `rows` after the `[native]` table.
fn write_hmod_rows(home: &Path, file: &str, id: &str, rows: &str) {
    use std::io::Write;
    let folder = home.join(native_mods::INSTALLED);
    fs::create_dir_all(&folder).unwrap();
    let pin = "a".repeat(40);
    let manifest = format!(
        "id = {id}\nname = 'Tick'\nversion = '1.0'\napi = '0.2'\ncapabilities = ['registries']\n[native]\ngame = '26.3'\nhorizon = '{pin}'\nmixins = '{pin}'\n{rows}"
    );
    let mut zip =
        zip::ZipWriter::new(fs::File::create(folder.join(format!("{file}.hmod"))).unwrap());
    for (name, bytes) in [
        ("horizon-mod.toml", manifest.as_str()),
        (
            "Cargo.toml",
            "[package]\nname = 'tick'\nversion = '1.0.0'\n",
        ),
        ("src/lib.rs", "pub fn hooks() {}\n"),
    ] {
        zip.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(bytes.as_bytes()).unwrap();
    }
    zip.finish().unwrap();
}

/// A mod an older build compiled with an OVERWRITE mixin that pins no fingerprint (before
/// #20554) still matches that build, so Play starts the build instead of making a new one
/// that would refuse the mod (#21360).
#[test]
fn an_older_builds_unpinned_overwrite_mod_matches_its_build() {
    let home = tempfile::tempdir().unwrap();
    write_hmod_rows(
        home.path(),
        "aerobatica",
        "'aerobatica'",
        "[[native.mixin]]\nid = 'turn-handler'\ntarget = 'game::Game::tick'\nkind = 'OVERWRITE'\nhelper = 'src/lib.rs'\n",
    );
    java::set_enabled(home.path(), "aerobatica", true).unwrap();
    let on = enabled(home.path());
    let digest = on.first().and_then(|m| m.2.clone());
    assert!(digest.is_some(), "{on:?}");
    let built = [("aerobatica".to_owned(), "1.0".to_owned(), digest)];
    assert_eq!(state(&on, Some(built.as_slice())), State::UpToDate);
    let undigested = [("aerobatica".to_owned(), "1.0".to_owned(), None)];
    assert_eq!(state(&on, Some(undigested.as_slice())), State::UpToDate);

    // Other files at the same version are another mod than the one built.
    write_hmod_rows(
        home.path(),
        "aerobatica",
        "'aerobatica'",
        "[[native.mixin]]\nid = 'turn-handler-2'\ntarget = 'game::Game::tick'\nkind = 'OVERWRITE'\nhelper = 'src/lib.rs'\n",
    );
    assert_eq!(
        state(&enabled(home.path()), Some(built.as_slice())),
        State::Outdated
    );
}

#[test]
fn a_mod_with_the_removed_inject_keeps_its_id_and_switch() {
    let home = tempfile::tempdir().unwrap();
    write_hmod(home.path(), "listener", "'tick_listener'", true);
    let files = untracked(home.path());
    assert_eq!(files.len(), 1);
    assert_eq!(
        files[0].id, "tick_listener",
        "the manifest's id, not the file name"
    );
    assert!(files[0].switch, "the Mods page can turn it off");
    assert_eq!(files[0].note(), None);
}

/// A mod that can't be read holds up a build only while it is on, when its manifest still
/// says which mod it is.
#[test]
fn a_switched_off_mod_that_cant_be_read_holds_up_no_build() {
    let home = tempfile::tempdir().unwrap();
    write_hmod(home.path(), "good", "'good'", false);
    write_hmod_rows(
        home.path(),
        "stale-1.0",
        "'stale'",
        "[[native.mixin]]\nid = 'x'\n",
    );
    java::set_enabled(home.path(), "good", true).unwrap();
    let out = tempfile::tempdir().unwrap();
    let stage = || native_mods::stage_installed(home.path(), out.path().join("mods"));

    assert!(unreadable_enabled(home.path()).is_empty());
    assert!(unreadable_files(home.path()).is_empty());
    stage().unwrap();

    java::set_enabled(home.path(), "stale", true).unwrap();
    assert_eq!(unreadable_enabled(home.path()), ["stale"]);
    assert_eq!(unreadable_files(home.path()).len(), 1);
    assert!(stage().unwrap_err().contains("stale-1.0.hmod"));
}

#[test]
fn a_retired_inject_file_beside_its_replacement_switches_only_the_replacement() {
    let home = tempfile::tempdir().unwrap();
    write_hmod(home.path(), "old_listener", "'tick_listener'", true);
    write_hmod(home.path(), "tick_listener", "'tick_listener'", false);
    let rows: Vec<_> = untracked(home.path())
        .iter()
        .map(|f| (f.file.clone(), f.id.clone(), f.switch, f.note().is_some()))
        .collect();
    let folder = native_mods::INSTALLED;
    assert_eq!(
        rows,
        [
            (
                format!("{folder}/old_listener.hmod"),
                "tick_listener".into(),
                false,
                true
            ),
            (
                format!("{folder}/tick_listener.hmod"),
                "tick_listener".into(),
                true,
                false
            ),
        ]
    );
}

#[test]
fn removing_a_github_retired_inject_file_leaves_its_replacement_on() {
    let home = tempfile::tempdir().unwrap();
    write_hmod(home.path(), "tick_listener", "'tick_listener'", true);
    write_hmod(home.path(), "tick_v2", "'tick_listener'", false);
    let origin = crate::github_mods::Origin {
        id: "tick_listener".into(),
        version: "1.0".into(),
        owner: "acme".into(),
        repo: "tick".into(),
        tag: None,
        commit: "a".repeat(40),
        asset: None,
        sha256: String::new(),
    };
    let folder = home.path().join(native_mods::INSTALLED);
    fs::write(
        folder.join("tick_listener.origin.json"),
        serde_json::to_string(&origin).unwrap(),
    )
    .unwrap();
    java::set_enabled(home.path(), "tick_listener", true).unwrap();
    let files = untracked(home.path());
    let old = files
        .iter()
        .find(|f| f.file.ends_with("/tick_listener.hmod"))
        .unwrap();
    assert!(old.origin.is_some() && old.shares_id());
    crate::github_mods::remove_installed(home.path(), old).unwrap();
    assert!(!folder.join("tick_listener.hmod").exists());
    assert!(folder.join("tick_v2.hmod").exists());
    assert!(
        java::is_enabled(home.path(), "tick_listener"),
        "the replacement stays on"
    );
}

#[test]
fn a_retired_inject_file_with_an_id_no_manifest_could_have_gets_no_switch() {
    let home = tempfile::tempdir().unwrap();
    for (file, id) in [("broken", "\"tick\\nmod.other:true\""), ("upper", "'Tick'")] {
        write_hmod(home.path(), file, id, true);
    }
    for file in untracked(home.path()) {
        assert!(!file.switch, "{}", file.file);
        assert!(!file.id.contains('\n'), "{:?}", file.id);
    }
}

#[test]
fn a_retired_hnmod_offers_only_remove_and_asks_for_no_build() {
    use std::io::Write;
    let home = tempfile::tempdir().unwrap();
    let folder = home.path().join(native_mods::INSTALLED);
    fs::create_dir_all(&folder).unwrap();
    let mut zip = zip::ZipWriter::new(fs::File::create(folder.join("zoom.hnmod")).unwrap());
    zip.start_file(
        "horizon-native.json",
        zip::write::SimpleFileOptions::default(),
    )
    .unwrap();
    zip.write_all(b"{\"schema\": 1}").unwrap();
    zip.finish().unwrap();
    let files = untracked(home.path());
    assert!(files[0].retired());
    assert_eq!(
        files[0].note(),
        Some("Old format (.hnmod): ask its author to republish it as .hmod"),
        "the row says why, not the package reader's refusal"
    );
    assert!(!asks_for_build(&files), "no build card for it alone");

    // A supported mod with the id the retired file's name gives: only it has a switch, so
    // switching the retired row can't turn `zoom` on or off.
    let pin = "a".repeat(40);
    let mut zip = zip::ZipWriter::new(fs::File::create(folder.join("zoom.hmod")).unwrap());
    let manifest = format!(
        "id = 'zoom'\nname = 'zoom'\nversion = '1.0'\napi = '0.2'\ncapabilities = ['registries']\n[native]\ngame = '26.3'\nhorizon = '{pin}'\nmixins = '{pin}'\n"
    );
    for (name, bytes) in [
        ("horizon-mod.toml", manifest.as_str()),
        (
            "Cargo.toml",
            "[package]\nname = 'zoom'\nversion = '1.0.0'\n",
        ),
        ("src/lib.rs", "pub fn hooks() {}\n"),
    ] {
        zip.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(bytes.as_bytes()).unwrap();
    }
    zip.finish().unwrap();
    let files = untracked(home.path());
    let rows: Vec<_> = files
        .iter()
        .map(|f| {
            (
                f.file.as_str(),
                f.id.as_str(),
                f.retired(),
                f.note().is_some(),
            )
        })
        .collect();
    assert_eq!(
        rows,
        [
            ("horizon-native-mods/zoom.hmod", "zoom", false, false),
            ("horizon-native-mods/zoom.hnmod", "zoom", true, true)
        ]
    );
    assert!(asks_for_build(&files));

    // A readable backup of the live mod saved as `.hnmod` still never switches `zoom`.
    fs::copy(folder.join("zoom.hmod"), folder.join("zoom.hnmod")).unwrap();
    let switches: Vec<_> = untracked(home.path())
        .iter()
        .map(|f| (f.file.clone(), f.switch))
        .collect();
    assert_eq!(
        switches,
        [
            ("horizon-native-mods/zoom.hmod".to_owned(), true),
            ("horizon-native-mods/zoom.hnmod".to_owned(), false)
        ]
    );
}

#[test]
fn a_native_build_with_no_mods_on_plays_its_base() {
    let installed = ["v1".to_string(), "native-abc1234".to_string()];
    // The mod deleted or turned off since the build: its base plays, so the deleted
    // mod is not compiled into the game that starts.
    assert_eq!(
        unmodded_base("native-abc1234", Some("v1"), &installed),
        "v1"
    );
    // The base is not installed: nothing better to play than the build itself.
    assert_eq!(
        unmodded_base("native-abc1234", Some("v1"), &installed[1..]),
        "native-abc1234"
    );
    // No native build, or a record naming itself: the version stands.
    assert_eq!(unmodded_base("v1", None, &installed), "v1");
    assert_eq!(unmodded_base("v1", Some("v1"), &installed), "v1");
}

#[test]
fn a_built_native_source_project_counts_while_present_and_enabled() {
    let home = tempfile::tempdir().unwrap();
    let project = home
        .path()
        .join(native_mods::INSTALLED)
        .join("local-project");
    fs::create_dir_all(&project).unwrap();
    let pin = "a".repeat(40);
    let manifest = project.join(horizon_platform::mod_package::manifest::MANIFEST);
    fs::write(
        &manifest,
        format!(
            "id = 'tick'\nname = 'Tick'\nversion = '1.0'\napi = '0.2'\ncapabilities = ['registries']\n[native]\ngame = '26.3'\nhorizon = '{pin}'\nmixins = '{pin}'\n\
                [[native.mixin]]\nid='autosave'\ntarget='game::Game::next_autosave'\nkind='OVERWRITE'\nhelper='src/autosave.rs'\n"
        ),
    )
    .unwrap();
    fs::write(
        project.join("Cargo.toml"),
        "[package]\nname = 'tick'\nversion = '1.0.0'\n",
    )
    .unwrap();
    let build = serde_json::json!({"mods": [{"id": "tick", "version": "1.0"}]});
    let other_build =
        serde_json::json!({"external_source": false, "mods": [{"id": "other", "version": "1.0"}]});
    let list = home.path().join("horizon-mods.txt");
    fs::write(&list, "mod.tick:true\n").unwrap();
    assert!(all_compiled_mods_enabled(home.path(), &build));
    assert!(!all_compiled_mods_enabled(home.path(), &other_build));
    fs::write(&list, "mod.tick:false\n").unwrap();
    assert!(!all_compiled_mods_enabled(home.path(), &build));
    fs::write(&list, "mod.tick:true\n").unwrap();
    let both = serde_json::json!({"mods": [{"id": "tick"}, {"id": "other"}]});
    let other = project.with_file_name("second-project");
    fs::create_dir(&other).unwrap();
    fs::copy(project.join("Cargo.toml"), other.join("Cargo.toml")).unwrap();
    fs::write(
        other.join(horizon_platform::mod_package::manifest::MANIFEST),
        fs::read_to_string(&manifest)
            .unwrap()
            .replace("tick", "other"),
    )
    .unwrap();
    fs::write(&list, "mod.tick:true\nmod.other:true\n").unwrap();
    assert!(all_compiled_mods_enabled(home.path(), &both));
    fs::write(&list, "mod.tick:true\nmod.other:false\n").unwrap();
    assert!(!all_compiled_mods_enabled(home.path(), &both));
    fs::write(&list, "mod.tick:true\nmod.other:true\n").unwrap();
    fs::remove_dir_all(&other).unwrap();
    assert!(!all_compiled_mods_enabled(home.path(), &both));
    fs::remove_file(manifest).unwrap();
    assert!(!all_compiled_mods_enabled(home.path(), &build));
}

#[test]
fn a_build_that_left_out_every_mod_can_play() {
    let home = tempfile::tempdir().unwrap();
    assert!(all_compiled_mods_enabled(
        home.path(),
        &serde_json::json!({"mods": []}),
    ));
    assert!(!all_compiled_mods_enabled(
        home.path(),
        &serde_json::json!({}),
    ));
}

#[test]
fn a_build_made_by_other_rules_needs_a_build() {
    // The records of the launchers before the rules counted say nothing of them.
    for (record, same) in [
        (serde_json::json!({}), false),
        (serde_json::json!({"rules": native_mods::RULES - 1}), false),
        (serde_json::json!({"rules": native_mods::RULES}), true),
    ] {
        assert_eq!(by_these_rules(&record), same, "{record}");
    }
    assert_eq!(in_rules(State::UpToDate, false), State::Outdated);
    assert_eq!(in_rules(State::UpToDate, true), State::UpToDate);
    assert_eq!(in_rules(State::NoMods, false), State::NoMods);
}

#[test]
fn a_build_made_in_another_mode_needs_a_build() {
    use native_mods::Profile::Optimized;
    assert_eq!(in_mode(State::UpToDate, None, Optimized), State::Outdated);
    assert_eq!(
        in_mode(State::UpToDate, Some(Optimized), Optimized),
        State::UpToDate
    );
    assert_eq!(in_mode(State::NoMods, None, Optimized), State::NoMods);
}

#[test]
fn a_build_is_needed_until_the_version_holds_the_mods_turned_on() {
    let on = [m("veinminer", "1.0"), m("zoom", "2.1")];
    assert_eq!(state(&[], None), State::NoMods);
    assert_eq!(
        state(&[], Some(&on)),
        State::NoMods,
        "nothing on: nothing to build"
    );
    assert_eq!(state(&on, None), State::NotBuilt, "not a native build");
    let reordered = [m("zoom", "2.1"), m("veinminer", "1.0")];
    assert_eq!(state(&on, Some(&reordered)), State::UpToDate);
    assert_eq!(
        state(&on, Some(&[m("veinminer", "1.0")])),
        State::Outdated,
        "a mod turned on since"
    );
    assert_eq!(
        state(&on[..1], Some(&on)),
        State::Outdated,
        "a mod turned off since"
    );
    assert_eq!(
        state(&on, Some(&[m("veinminer", "1.1"), m("zoom", "2.1")])),
        State::Outdated,
        "a mod updated since"
    );
}

#[test]
fn the_same_version_with_other_files_needs_a_build() {
    let on = [d("zoom", "2.1", "aa")];
    assert_eq!(state(&on, Some(&[d("zoom", "2.1", "aa")])), State::UpToDate);
    assert_eq!(
        state(&on, Some(&[d("zoom", "2.1", "bb")])),
        State::Outdated,
        "reinstalled without a version bump"
    );
    assert_eq!(
        state(&on, Some(&[m("zoom", "2.1")])),
        State::UpToDate,
        "a build from before the digest was kept"
    );
}

#[test]
fn native_mods_json_gives_the_built_mods() {
    let about = serde_json::json!({
        "base": "v0.1.0", "horizon": "abc", "rust": "1.99.1",
        "mods": [{"id": "zoom", "version": "2.1"}, {"id": "x"}, {"id": "y", "version": "1", "sha256": "ab"}],
    });
    assert_eq!(parse_built(&about), [m("zoom", "2.1"), d("y", "1", "ab")]);
    assert!(parse_built(&serde_json::json!({})).is_empty());
    let about = serde_json::json!({
        "mods": [{"id": "zoom", "version": "2.1"}],
        "left_out": [{"id": "hitbox_plus", "version": "1.3.0", "sha256": "aa", "why": "other-version"}],
    });
    let build = parse_built(&about);
    let on = [m("zoom", "2.1"), d("hitbox_plus", "1.3.0", "aa")];
    assert_eq!(state(&on, Some(build.as_slice())), State::UpToDate);
    let on = [m("zoom", "2.1"), m("hitbox_plus", "1.3.1")];
    assert_eq!(state(&on, Some(build.as_slice())), State::Outdated);
    let on = [m("zoom", "2.1"), d("hitbox_plus", "1.3.0", "bb")];
    assert_eq!(state(&on, Some(build.as_slice())), State::Outdated);
    assert_eq!(built("v0.1.0"), None, "not a native build");
}

#[test]
fn builds_name_the_horizon_they_were_built_on() {
    assert_eq!(horizon_label("v0.2.93"), "v0.2.93");
    assert_eq!(
        horizon_label("nightly-2026-10-29-4baa571"),
        "Nightly 2026-10-29"
    );
    assert_eq!(horizon_label("nightly-2026-10-29"), "Nightly 2026-10-29");
    let build = Build {
        base: "nightly-2026-10-28-0c02067".into(),
        ..Build::default()
    };
    assert_eq!(build.horizon(), "Nightly 2026-10-28");
    assert_eq!(build.horizon_short(), "Nightly 10-28");
    let release = Build {
        base: "v0.2.93".into(),
        ..Build::default()
    };
    assert_eq!(release.horizon_short(), "v0.2.93");
    assert_eq!(Build::read("v0.1.0"), None, "not a native build");
}

/// A build from before pins were recorded that compiled another commit than its Nightly's
#[test]
fn only_hmods_in_the_native_folder_are_native() {
    assert!(is_native_file("horizon-native-mods/veinminer.hmod"));
    assert!(!is_native_file("horizon-native-mods-old/x.hmod"));
    assert!(!is_native_file("horizon-mods/zoom.hmod"));
    assert!(!is_native_file("resourcepacks/x.zip"));
}

/// Old switches and notices never count as native-code consent.
#[test]
fn old_settings_with_the_native_mods_switch_still_read() {
    let s: backend::Settings =
        serde_json::from_str(r#"{"native_mods": true, "native_mods_noticed": true}"#).unwrap();
    assert!(s.native_mods_allowed_at.is_none());
    let s: backend::Settings = serde_json::from_str(r#"{"native_mods": false}"#).unwrap();
    assert!(s.native_mods_allowed_at.is_none());
    let saved = serde_json::to_string(&s).unwrap();
    assert!(!saved.contains("native_mods"), "{saved}");
}

#[test]
fn enabled_names_matches_enabled_ids() {
    let home = tempfile::tempdir().unwrap();
    write_hmod(home.path(), "a_readable", "'tick_mod'", false);
    write_hmod(home.path(), "b_retired", "'retired_mod'", true);
    java::set_enabled(home.path(), "tick_mod", true).unwrap();
    java::set_enabled(home.path(), "retired_mod", true).unwrap();
    let folder = home.path().join(native_mods::INSTALLED);
    fs::write(folder.join("c_garbage.hmod"), b"not a zip").unwrap();

    let enabled_ids: Vec<String> = enabled(home.path())
        .into_iter()
        .map(|(id, _, _)| id)
        .collect();
    let names = enabled_names(home.path());
    let name_ids: Vec<String> = names.iter().map(|(id, _)| id.clone()).collect();
    assert_eq!(name_ids, enabled_ids);
    assert_eq!(
        names,
        vec![
            ("tick_mod".into(), "Tick".into()),
            ("retired_mod".into(), "retired_mod".into()),
            ("c_garbage".into(), "c_garbage".into()),
        ]
    );
}

#[test]
fn replacing_a_trial_archive_before_play_stops_the_old_build() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let folder = home.join(native_mods::INSTALLED);
    fs::create_dir_all(&folder).unwrap();
    let path = folder.join("memo.hmod");
    write_memo_bundle(&path, "1", std::time::SystemTime::now());
    java::set_enabled(home, "memo", true).unwrap();
    let record = serde_json::json!({"trial_build": true, "external_source": false,
        "mods": [{"id":"memo", "version":"1", "sha256":digest_of_archive(&path).unwrap()}],
        "left_out":[]});
    assert!(trial_inputs_current(home, &record));
    write_memo_source(
        &path,
        "1",
        std::time::SystemTime::now(),
        "pub fn other() {}\n",
    );
    assert!(!trial_inputs_current(home, &record));
}

#[test]
fn an_exact_pin_rollback_still_checks_the_files_after_a_deferred_start() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let folder = home.join(native_mods::INSTALLED);
    fs::create_dir_all(&folder).unwrap();
    let path = folder.join("memo.hmod");
    write_memo_bundle(&path, "1", std::time::SystemTime::now());
    java::set_enabled(home, "memo", true).unwrap();
    let record = serde_json::json!({"trial_build": false, "startup_retry": true,
        "mods": [{"id":"memo", "version":"1", "sha256":digest_of_archive(&path).unwrap()}],
        "left_out":[]});
    assert!(trial_inputs_current(home, &record));
    write_memo_source(
        &path,
        "1",
        std::time::SystemTime::now(),
        "pub fn other() {}\n",
    );
    assert!(!trial_inputs_current(home, &record));
}
