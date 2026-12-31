//! Installing from a local test registry: a real content `.hmod`, an index
//! naming it, and the game folder the launcher shares.
use super::*;

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "horizon-mod-registry-{name}-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// A content mod `ruby` at `version`: a manifest and one lang file.
fn ruby(version: &str) -> Vec<u8> {
    let manifest = format!(
        "id = \"ruby\"\nname = \"Ruby\"\nversion = \"{version}\"\napi = \"0.2\"\nside = \"both\"\ncapabilities = [\"registries\"]\n"
    );
    horizon_mod_package::Package::write_files(
        &manifest,
        &[(
            "assets/ruby/lang/en_us.json",
            br#"{"item.ruby.ruby": "Ruby"}"#,
        )],
    )
    .unwrap()
}

/// A registry listing `ruby` at `version` with these bytes (the file at `url`),
/// a content mod from an earlier release, a snapshot mod, and a native mod.
fn registry(version: &str, bytes: &[u8], url: &str) -> Index {
    let file = |name: &str, size: usize, sha: String| serde_json::json!({ "name": name, "url": url, "size": size, "sha256": sha });
    let ruby = serde_json::json!({
        "id": "ruby", "kind": "mod", "name": "Ruby", "summary": "Rubies",
        "description": "# Ruby\nGems.", "authors": ["someone"], "license": "MIT",
        "source": "https://github.com/someone/ruby", "categories": ["decoration"],
        "tags": ["gems"], "downloads": 5,
        "versions": [{ "version": version, "published": "2026-11-05", "api": "0.2",
            "side": "both", "capabilities": ["registries"], "game": crate::mod_registry::GAME,
            "file": file(&format!("ruby-{version}.hmod"), bytes.len(), index::sha256(bytes)) }]
    });
    let old = serde_json::json!({
        "id": "old", "kind": "mod", "name": "Old", "summary": "For 1.21",
        "license": "MIT", "source": "https://github.com/someone/old",
        "versions": [{ "version": "1", "api": "0.2", "game": "1.21.1",
            "capabilities": ["registries"],
            "file": file("old-1.hmod", 1, "a".repeat(64)) }]
    });
    let snapshot = serde_json::json!({
        "id": "snapshot", "kind": "mod", "name": "Snapshot", "summary": "For a snapshot",
        "license": "MIT", "source": "https://github.com/someone/snapshot",
        "versions": [{ "version": "1", "api": "0.2", "game": "26.3-snapshot-1",
            "capabilities": ["registries"],
            "file": file("snapshot-1.hmod", 1, "c".repeat(64)) }]
    });
    let native = serde_json::json!({
        "id": "zoom", "kind": "native-mod", "name": "Zoom", "summary": "Zoom",
        "license": "MIT", "source": "https://github.com/someone/zoom", "downloads": 99,
        "versions": [{ "version": "1", "api": "0.2", "game": crate::mod_registry::GAME,
            "file": file("zoom-1.hmod", 1, "b".repeat(64)) }]
    });
    let text =
        serde_json::json!({ "schema": 1, "projects": [ruby, old, snapshot, native] }).to_string();
    Index::parse_local(&text).unwrap()
}

fn serve(bytes: Vec<u8>) -> impl Fn(&str, u64) -> Result<Vec<u8>, String> {
    move |_, max| match bytes.len() as u64 <= max {
        true => Ok(bytes.clone()),
        false => Err("too large".into()),
    }
}

#[test]
fn the_browser_lists_only_content_mods_for_this_game() {
    let bytes = ruby("1.0");
    let index = registry("1.0", &bytes, "file:///ruby.hmod");
    let home = scratch("list");
    let listed = listings(&index, &home);
    let ids: Vec<&str> = listed.iter().map(|l| l.id.as_str()).collect();
    assert_eq!(ids, ["ruby"]);
    let refused = install(&index, &home, "old", &|_, _| {
        panic!("the game browser must not fetch an earlier release")
    });
    assert!(
        refused
            .unwrap_err()
            .contains("has no version this game can install")
    );
    assert_eq!(listed[0].version, "1.0");
    assert_eq!(listed[0].page, "https://playhorizon.dev/mods/ruby");
    assert_eq!(listed[0].installed, None);
    fs::remove_dir_all(&home).unwrap();
}

#[test]
fn an_install_is_checked_then_recorded_as_the_launchers_own() {
    let bytes = ruby("1.0");
    let index = registry("1.0", &bytes, "file:///ruby.hmod");
    let home = scratch("install");
    // An entry of the launcher's this game doesn't model stays as it was.
    let theirs = serde_json::json!({ "entries": [{ "source": "modrinth", "project": "abc",
        "slug": "faithful", "title": "Faithful", "kind": "resource-pack", "version": "1",
        "number": "1", "file": "resourcepacks/faithful.zip", "checksum": "SHA-512:00",
        "page": "https://modrinth.com/resourcepack/faithful" }] });
    fs::write(home.join(MANIFEST), theirs.to_string()).unwrap();

    let done = install(&index, &home, "ruby", &serve(bytes.clone())).unwrap();
    assert_eq!(done.version, "1.0");
    assert!(!done.verified, "the sample isn't signed");
    let path = home.join("horizon-mods/ruby.hmod");
    assert_eq!(fs::read(&path).unwrap(), bytes);
    assert_eq!(
        horizon_mod_package::Package::read(&path)
            .unwrap()
            .manifest
            .id,
        "ruby"
    );
    let record: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(home.join(MANIFEST)).unwrap()).unwrap();
    let entries = record["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0]["slug"], "faithful");
    assert_eq!(entries[1]["source"], "horizon");
    assert_eq!(entries[1]["file"], "horizon-mods/ruby.hmod");
    assert_eq!(entries[1]["verdict"], "Unsigned");
    assert_eq!(listings(&index, &home)[0].installed.as_deref(), Some("1.0"));

    // An update replaces the file and the entry.
    let newer = ruby("1.1");
    let index = registry("1.1", &newer, "file:///ruby.hmod");
    assert!(listings(&index, &home)[0].has_update());
    install(&index, &home, "ruby", &serve(newer.clone())).unwrap();
    assert_eq!(fs::read(&path).unwrap(), newer);
    let record: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(home.join(MANIFEST)).unwrap()).unwrap();
    assert_eq!(record["entries"].as_array().unwrap().len(), 2);
    assert_eq!(record["entries"][1]["version"], "1.1");
    fs::remove_dir_all(&home).unwrap();
}

#[test]
fn install_holds_the_shared_lock_through_download_and_releases_it_on_error() {
    let bytes = ruby("1.0");
    let index = registry("1.0", &bytes, "file:///ruby.hmod");
    let home = scratch("transaction-error");
    let error = install(&index, &home, "ruby", &|_, _| {
        std::thread::scope(|scope| {
            scope
                .spawn(|| {
                    assert!(horizon_mod_package::install_lock::try_lock_home(&home).is_none());
                })
                .join()
                .unwrap();
        });
        Err("download failed".into())
    })
    .unwrap_err();
    assert_eq!(error, "download failed");
    assert!(!home.join(MANIFEST).exists());
    assert!(!home.join("horizon-mods/ruby.hmod").exists());
    std::thread::scope(|scope| {
        scope
            .spawn(|| {
                let _guard = horizon_mod_package::install_lock::try_lock_home(&home).unwrap();
            })
            .join()
            .unwrap();
    });
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn install_reads_the_manifest_after_the_other_installer_finishes() {
    let bytes = ruby("1.0");
    let index = registry("1.0", &bytes, "file:///ruby.hmod");
    let home = scratch("transaction-read");
    std::thread::scope(|scope| {
        let guard = horizon_mod_package::install_lock::lock_home(&home).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let target = &home;
        let registry = &index;
        let worker = scope.spawn(move || {
            tx.send(()).unwrap();
            install(registry, target, "ruby", &serve(bytes)).unwrap();
        });
        rx.recv().unwrap();
        let mut installed = Installed::default();
        installed.entries.push(serde_json::json!({
            "source": "modrinth", "project": "pack", "file": "resourcepacks/pack.zip"
        }));
        installed.save(&home).unwrap();
        drop(guard);
        worker.join().unwrap();
    });
    let installed = Installed::load(&home).unwrap();
    assert_eq!(installed.entries.len(), 2);
    assert_eq!(installed.entries[0]["project"], "pack");
    assert!(installed.position("ruby").is_some());
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn a_lock_error_never_downloads_or_changes_installed_files() {
    let bytes = ruby("1.0");
    let index = registry("1.0", &bytes, "file:///ruby.hmod");
    let home = scratch("lock-error");
    fs::create_dir(home.join(".mod-browser.lock")).unwrap();
    let error = install(&index, &home, "ruby", &|_, _| {
        panic!("lock errors must refuse the operation before downloading")
    })
    .unwrap_err();
    assert!(error.contains("cannot lock mod browser"), "{error}");
    assert!(!home.join(MANIFEST).exists());
    assert!(!home.join("horizon-mods").exists());
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn a_native_pin_is_not_replaced_by_a_content_version_of_the_same_project() {
    let bytes = ruby("1.1");
    let index = registry("1.1", &bytes, "file:///ruby.hmod");
    let home = scratch("native-pin");
    // A missing native file is still the launcher's pin, not permission for
    // the game to replace its metadata or switch its kind.
    let entry = serde_json::json!({
        "source": "horizon", "project": "ruby", "version": "1.0",
        "file": "horizon-native-mods/ruby.hmod", "pin": "exact-build"
    });
    let manifest = serde_json::json!({ "entries": [entry] }).to_string();
    fs::write(home.join(MANIFEST), &manifest).unwrap();
    let error = install(&index, &home, "ruby", &|_, _| {
        panic!("a native pin must be refused before download")
    })
    .unwrap_err();
    assert!(error.contains("launcher"), "{error}");
    assert_eq!(fs::read_to_string(home.join(MANIFEST)).unwrap(), manifest);
    assert!(!home.join("horizon-mods/ruby.hmod").exists());
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn an_unrecognized_managed_entry_is_not_replaced() {
    let bytes = ruby("1.1");
    let index = registry("1.1", &bytes, "file:///ruby.hmod");
    let home = scratch("unknown-entry");
    let manifest = serde_json::json!({ "entries": [{
        "source": "horizon", "project": "ruby", "version": "1.0",
        "pin": "exact-build"
    }] })
    .to_string();
    fs::write(home.join(MANIFEST), &manifest).unwrap();
    let error = install(&index, &home, "ruby", &|_, _| {
        panic!("unknown managed metadata must be refused before download")
    })
    .unwrap_err();
    assert!(error.contains("launcher"), "{error}");
    assert_eq!(fs::read_to_string(home.join(MANIFEST)).unwrap(), manifest);
    assert!(!home.join("horizon-mods/ruby.hmod").exists());
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn an_unreadable_manifest_is_not_treated_as_an_empty_installation() {
    let bytes = ruby("1.0");
    let index = registry("1.0", &bytes, "file:///ruby.hmod");
    let home = scratch("invalid-manifest");
    for manifest in ["not json", r#"{"entries": {}}"#] {
        fs::write(home.join(MANIFEST), manifest).unwrap();
        let error = install(&index, &home, "ruby", &|_, _| {
            panic!("an unreadable manifest must be refused before download")
        })
        .unwrap_err();
        assert!(error.contains(MANIFEST), "{error}");
        assert_eq!(fs::read_to_string(home.join(MANIFEST)).unwrap(), manifest);
        assert!(!home.join("horizon-mods/ruby.hmod").exists());
    }
    fs::remove_file(home.join(MANIFEST)).unwrap();
    fs::create_dir(home.join(MANIFEST)).unwrap();
    let error = install(&index, &home, "ruby", &|_, _| {
        panic!("a manifest read error must be refused before download")
    })
    .unwrap_err();
    assert!(error.contains(MANIFEST), "{error}");
    assert!(home.join(MANIFEST).is_dir());
    assert!(!home.join("horizon-mods/ruby.hmod").exists());
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn bytes_other_than_the_index_lists_never_reach_the_mods_folder() {
    let bytes = ruby("1.0");
    let index = registry("1.0", &bytes, "file:///ruby.hmod");
    let home = scratch("tampered");
    let mut tampered = bytes.clone();
    *tampered.last_mut().unwrap() ^= 1;
    let error = install(&index, &home, "ruby", &serve(tampered)).unwrap_err();
    assert!(error.contains("SHA-256"), "{error}");
    assert!(!home.join("horizon-mods/ruby.hmod").exists());
    assert!(!home.join("mod-browser/downloads/ruby.hmod.part").exists());
    assert!(!home.join(MANIFEST).exists());
    // A taken-down file is refused before anything is downloaded.
    let mut index = index;
    index.revoked.push(index::Revoked {
        id: "ruby".into(),
        sha256: Some(index::sha256(&bytes)),
        reason: "bad".into(),
        date: "2026-11-05".into(),
    });
    assert!(install(&index, &home, "ruby", &serve(bytes)).is_err());
    assert!(!home.join("horizon-mods/ruby.hmod").exists());
    fs::remove_dir_all(&home).unwrap();
}

#[test]
fn a_mod_the_player_put_there_is_never_replaced() {
    let bytes = ruby("1.0");
    let index = registry("1.0", &bytes, "file:///ruby.hmod");
    let home = scratch("theirs");
    fs::create_dir_all(home.join("horizon-mods")).unwrap();
    fs::write(home.join("horizon-mods/ruby.hmod"), b"their own").unwrap();
    let error = install(&index, &home, "ruby", &serve(bytes)).unwrap_err();
    assert!(error.contains("already in horizon-mods"), "{error}");
    assert_eq!(
        fs::read(home.join("horizon-mods/ruby.hmod")).unwrap(),
        b"their own"
    );
    fs::remove_dir_all(&home).unwrap();
}

/// A wasm package can declare only registries too; the browser must inspect the package,
/// rather than treat that capability list as proof that it contains no code.
#[test]
fn code_packages_never_reach_the_content_browser_install_path() {
    // The smallest shared group member: `dylink.0` memory info and the three guest exports.
    let module = &[
        b"\0asm\x01\0\0\0".as_slice(),
        b"\0\x0f\x08dylink.0\x01\x04\0\0\0\0",
        b"\x01\x04\x01\x60\0\0",
        b"\x03\x04\x03\0\0\0",
        b"\x07\x2e\x03\x0ehorizon_layout\0\0\x0ahorizon_in\0\x01\x0chorizon_hook\0\x02",
        b"\x0a\x0a\x03\x02\0\x0b\x02\0\x0b\x02\0\x0b",
    ]
    .concat()[..];
    let manifest = format!(
        "id = \"ruby\"\nname = \"Ruby\"\nversion = \"1.0\"\napi = \"0.2\"\nside = \"both\"\ncapabilities = [\"registries\"]\n[wasm]\nsha512 = \"{}\"\ntoolchain = \"1.99.1\"\nbuilt_with = \"test\"\n",
        horizon_mod_package::manifest::sha512_of(module)
    );
    let bytes =
        horizon_mod_package::Package::write_files(&manifest, &[("mod.wasm", module)]).unwrap();
    let index = registry("1.0", &bytes, "file:///ruby.hmod");
    let home = scratch("code");
    let error = install(&index, &home, "ruby", &serve(bytes.clone())).unwrap_err();
    assert!(error.contains("code mods"), "{error}");
    assert!(!home.join("horizon-mods/ruby.hmod").exists());
    assert!(!home.join("mod-browser/downloads/ruby.hmod.part").exists());
    assert!(!home.join(MANIFEST).exists());

    // A code package installed through the launcher is not silently replaced by content.
    fs::create_dir_all(home.join("horizon-mods")).unwrap();
    fs::write(home.join("horizon-mods/ruby.hmod"), &bytes).unwrap();
    fs::write(home.join(MANIFEST), serde_json::json!({"entries": [{
        "source": "horizon", "project": "ruby", "version": "1.0", "file": "horizon-mods/ruby.hmod"
    }]}).to_string()).unwrap();
    let content = ruby("1.1");
    let index = registry("1.1", &content, "file:///ruby.hmod");
    let error = install(&index, &home, "ruby", &serve(content)).unwrap_err();
    assert!(error.contains("code mods"), "{error}");
    assert_eq!(
        fs::read(home.join("horizon-mods/ruby.hmod")).unwrap(),
        bytes
    );
    fs::remove_dir_all(home).unwrap();
}

/// The game reads the index the launcher's verified list pins, through the
/// record, and nothing else: no record, no index, even with the old cache.
#[test]
fn the_game_reads_only_the_index_the_launcher_verified() {
    use horizon_mod_package::index::record::{self, Pin, Record};
    let home = scratch("v2-read");
    fs::create_dir_all(home.join("mod-browser")).unwrap();
    let text = serde_json::to_string(&registry(
        "1.0.0",
        &ruby("1.0.0"),
        "https://example.org/ruby.hmod",
    ))
    .unwrap();
    fs::write(home.join("mod-browser/horizon-index.json"), &text).unwrap();
    assert!(
        load_index(&home, None)
            .unwrap_err()
            .contains("open the launcher")
    );
    let pinned = Record {
        epoch: 1,
        seq: 1,
        index: Pin {
            sha256: index::sha256(text.as_bytes()),
            size: text.len() as u64,
        },
    };
    record::store(&home, &pinned, text.as_bytes()).unwrap();
    let listed = listings(&load_index(&home, None).unwrap(), &home);
    let ids: Vec<&str> = listed.iter().map(|l| l.id.as_str()).collect();
    assert_eq!(ids, ["ruby"]);
    fs::write(record::index_path(&home, &pinned.index.sha256), "{}").unwrap();
    assert!(load_index(&home, None).is_err());
    fs::remove_dir_all(&home).unwrap();
}

/// An install reads the launcher's record again: the index the page showed may be
/// older, or withdrawn.
#[test]
fn an_install_goes_by_the_record_as_it_is_now() {
    use horizon_mod_package::index::record::{self, Pin, Record};
    let home = scratch("v2-install");
    let bytes = ruby("1.0");
    let text =
        serde_json::to_string(&registry("1.0", &bytes, "https://example.org/ruby.hmod")).unwrap();
    let pinned = Record {
        epoch: 1,
        seq: 1,
        index: Pin {
            sha256: index::sha256(text.as_bytes()),
            size: text.len() as u64,
        },
    };
    record::store(&home, &pinned, text.as_bytes()).unwrap();
    let shown = Arc::new(Index::parse(r#"{"schema": 1, "projects": []}"#).unwrap());
    let (done, now) = install_current(shown.clone(), &home, "ruby", &serve(bytes.clone()));
    assert_eq!(done.unwrap().version, "1.0");
    assert!(now.unwrap().project("ruby").is_some());
    record::clear(&home).unwrap();
    let (done, now) = install_current(shown, &home, "ruby", &serve(bytes));
    assert!(done.unwrap_err().contains("open the launcher"));
    assert!(now.is_none());
    fs::remove_dir_all(&home).unwrap();
}
