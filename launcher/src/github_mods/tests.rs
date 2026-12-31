use super::*;
use serde_json::{json, Value};

const SHA: &str = "0123456789abcdef0123456789abcdef01234567";
const SHA2: &str = "fedcba9876543210fedcba9876543210fedcba98";

fn link(text: &str) -> Link {
    parse(text).unwrap()
}

#[test]
fn links_name_a_repository_release_ref_or_commit() {
    let plain = link("https://github.com/acme/zoom");
    assert_eq!(
        (plain.owner.as_str(), plain.repo.as_str(), plain.target),
        ("acme", "zoom", Target::Latest)
    );
    assert_eq!(link("https://github.com/acme/zoom.git/").repo, "zoom");
    assert_eq!(
        link("https://github.com/acme/zoom/releases").target,
        Target::Latest
    );
    assert_eq!(
        link("https://github.com/acme/zoom/releases/tag/v1.2.0").target,
        Target::Tag("v1.2.0".into())
    );
    // A branch name keeps its slashes.
    assert_eq!(
        link("https://github.com/acme/zoom/tree/feature/x?tab=1").target,
        Target::Ref("feature/x".into())
    );
    assert_eq!(
        link("https://github.com/acme/zoom/commit/ABCDEF1").target,
        Target::Commit("abcdef1".into())
    );
}

/// A release link copied from the browser: GitHub writes a tag's `+` as `%2B`, and an `@` as `%40`.
#[test]
fn links_name_a_tag_or_branch_with_escaped_characters() {
    for (escaped, name) in [
        ("v1.2.0%2B26.3", "v1.2.0+26.3"),
        ("v1.2.0%2b26.3", "v1.2.0+26.3"),
        ("v1.2.0+26.3", "v1.2.0+26.3"),
        ("zoom%401.2.0", "zoom@1.2.0"),
        ("zoom@1.2.0", "zoom@1.2.0"),
    ] {
        assert_eq!(
            link(&format!(
                "https://github.com/acme/zoom/releases/tag/{escaped}"
            ))
            .target,
            Target::Tag(name.into())
        );
        assert_eq!(
            link(&format!("https://github.com/acme/zoom/tree/{escaped}")).target,
            Target::Ref(name.into())
        );
        // The name goes back to GitHub escaped.
        assert!(encode(name).contains("%2B") || encode(name).contains("%40"));
    }
    for bad in [
        "v1%", "v1%2", "v1%zz", "%ff", "a%2e%2eb", "a%20b", "%40", "a@%7Bb",
    ] {
        let url = format!("https://github.com/acme/zoom/releases/tag/{bad}");
        assert!(parse(&url).is_err(), "{url}");
    }
}

#[test]
fn links_that_are_not_github_repositories_are_refused() {
    for bad in [
        "",
        "acme/zoom",
        "http://github.com/acme/zoom",
        "https://gitlab.com/acme/zoom",
        "https://github.com/acme",
        "https://github.com/acme/zoom/issues/3",
        "https://github.com/acme/zoom/commit/not-hex",
        "https://github.com/acme/zoom/tree/a..b",
        "https://github.com/../zoom",
        "https://github.com/acme/zo om",
    ] {
        assert!(parse(bad).is_err(), "{bad:?}");
    }
}

/// A recorded API: the JSON each path answers, 404 for the rest.
fn recorded(answers: Vec<(&'static str, Value)>) -> impl Fn(&str) -> Result<Option<Value>, String> {
    move |path| {
        Ok(answers
            .iter()
            .find(|(p, _)| *p == path)
            .map(|(_, v)| v.clone()))
    }
}

fn release(tag: &str, assets: Value) -> Value {
    json!({ "tag_name": tag, "assets": assets })
}

fn asset(name: &str, digest: Option<&str>) -> Value {
    json!({
        "name": name,
        "browser_download_url": format!("https://github.com/acme/zoom/releases/download/v1/{name}"),
        "digest": digest,
    })
}

#[test]
fn a_repository_resolves_to_its_latest_releases_hmod_and_commit() {
    let digest = format!("sha256:{}", "AB".repeat(32));
    let api = recorded(vec![
        (
            "repos/acme/zoom/releases/latest",
            release(
                "v1",
                json!([asset("zoom.zip", None), asset("zoom-1.hmod", Some(&digest))]),
            ),
        ),
        ("repos/acme/zoom/commits/v1", json!({ "sha": SHA })),
    ]);
    let found = resolve(&link("https://github.com/acme/zoom"), &api).unwrap();
    assert_eq!(
        (found.tag.as_deref(), found.commit.as_str()),
        (Some("v1"), SHA)
    );
    let [file] = found.assets.as_slice() else {
        panic!("expected one release asset")
    };
    assert_eq!(file.name, "zoom-1.hmod");
    assert_eq!(file.sha256, Some("ab".repeat(32)));
}

#[test]
fn a_release_with_no_hmod_falls_back_to_its_commit() {
    let api = recorded(vec![
        (
            "repos/acme/zoom/releases/latest",
            release("v1", json!([asset("zoom.zip", None)])),
        ),
        ("repos/acme/zoom/commits/v1", json!({ "sha": SHA })),
    ]);
    let found = resolve(&link("https://github.com/acme/zoom"), &api).unwrap();
    assert!(found.assets.is_empty());
    assert_eq!(found.commit, SHA);
}

#[test]
fn an_asset_from_another_host_is_ignored() {
    let evil = json!({ "name": "x.hmod", "browser_download_url": "https://evil.example/x.hmod" });
    let api = recorded(vec![
        (
            "repos/acme/zoom/releases/latest",
            release("v1", json!([evil])),
        ),
        ("repos/acme/zoom/commits/v1", json!({ "sha": SHA })),
    ]);
    assert!(resolve(&link("https://github.com/acme/zoom"), &api)
        .unwrap()
        .assets
        .is_empty());
}

/// GitHub answers a link whatever its letter case, and spells a release's files its own way
/// (#18167).
#[test]
fn a_link_in_another_letter_case_still_takes_the_releases_hmod() {
    let other = json!({
        "name": "other.hmod",
        "browser_download_url": "https://github.com/acme/zoom-fork/releases/download/v1/other.hmod",
    });
    let api = recorded(vec![
        (
            "repos/Acme/Zoom/releases/latest",
            release("v1", json!([other, asset("zoom-1.hmod", None)])),
        ),
        ("repos/Acme/Zoom/commits/v1", json!({ "sha": SHA })),
    ]);
    let found = resolve(&link("https://github.com/Acme/Zoom"), &api).unwrap();
    assert_eq!(found.tag.as_deref(), Some("v1"));
    // Another repository's file is still not this one's.
    assert_eq!(
        found.assets.first().map(|file| file.name.as_str()),
        Some("zoom-1.hmod")
    );
}

#[test]
fn no_release_resolves_the_default_branch_to_a_commit() {
    let api = recorded(vec![
        ("repos/acme/zoom", json!({ "default_branch": "dev/main" })),
        ("repos/acme/zoom/commits/dev/main", json!({ "sha": SHA })),
    ]);
    let found = resolve(&link("https://github.com/acme/zoom"), &api).unwrap();
    assert_eq!(
        (&found.tag, found.assets.is_empty(), found.commit.as_str()),
        (&None, true, SHA)
    );
    assert_eq!(found.label(), "acme/zoom @ 0123456");
    assert_eq!(
        found.source_url(),
        format!("https://github.com/acme/zoom/tree/{SHA}")
    );
}

#[test]
fn refs_and_short_commits_become_full_commits_and_unknown_ones_say_so() {
    let api = recorded(vec![
        ("repos/acme/zoom/commits/feature/x", json!({ "sha": SHA })),
        ("repos/acme/zoom/commits/abcdef1", json!({ "sha": SHA2 })),
        ("repos/acme/zoom/releases/tags/v9", Value::Null),
    ]);
    let commit = |url: &str| resolve(&link(url), &api).map(|r| r.commit);
    assert_eq!(
        commit("https://github.com/acme/zoom/tree/feature/x"),
        Ok(SHA.into())
    );
    assert_eq!(
        commit("https://github.com/acme/zoom/commit/abcdef1"),
        Ok(SHA2.into())
    );
    let err = commit("https://github.com/acme/zoom/tree/gone").unwrap_err();
    assert!(err.contains("no commit, tag or branch gone"), "{err}");
    // A tag with no release is a commit.
    assert!(commit("https://github.com/acme/zoom/releases/tag/v9").is_err());
}

#[test]
fn a_rate_limit_is_said_plainly() {
    let limited = |_: &str| Err(RATE_LIMIT.to_string());
    let err = resolve(&link("https://github.com/acme/zoom"), &limited).unwrap_err();
    assert!(
        err.contains("rate limit") && err.contains("Try again"),
        "{err}"
    );
}

fn tree(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("gh-mods-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn project(root: &Path, id: &str, horizon: &str) {
    write(
        &root.join("horizon-mod.toml"),
        &format!(
            "id='{id}'\nname='{id}'\nversion='0.1.0'\napi='0.2'\ncapabilities=['registries']\n[native]\ngame='26.3'\nhorizon='{horizon}'\nmixins='{SHA2}'\n"
        ),
    );
    write(
        &root.join("Cargo.toml"),
        "[package]\nname='cargo-name'\nversion='9.0.0'\n",
    );
    write(&root.join("src/lib.rs"), "pub fn hooks() {}");
}

#[test]
fn mod_folders_are_found_wherever_they_are_and_not_searched_inside() {
    let root = tree("find");
    project(&root.join("zoom"), "zoom", SHA);
    project(&root.join("keys"), "keys", SHA);
    project(&root.join("target/debug"), "built", SHA);
    project(&root.join(".git/x"), "hidden", SHA);
    // Stop at the mod root, not arbitrary nested crates inside its source.
    write(
        &root.join("zoom/src/nested/horizon-mod.toml"),
        "not a package",
    );
    let ids: Vec<String> = find_mods(&root)
        .unwrap()
        .into_iter()
        .map(|b| b.manifest.id)
        .collect();
    assert_eq!(ids, ["keys", "zoom"]);
    assert!(find_mods(&tree("empty")).unwrap().is_empty());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_mod_folder_packs_into_a_bundle_the_registry_checks_accept() {
    let root = tree("pack");
    project(&root, "zoom", SHA);
    write(&root.join("src/zoom.rs"), "pub fn f() {}");
    write(&root.join("data/zoom/a.json"), "{}");
    write(&root.join("README.md"), "# Zoom");
    write(&root.join("data/zoom/table.bin"), "t");
    write(&root.join("LICENSE"), "MIT");
    write(&root.join("logo.png"), "not shipped");
    let bundle = &find_mods(&root).unwrap()[0];
    let bytes = pack(bundle).unwrap();
    assert_eq!(bytes, pack(bundle).unwrap(), "the same files pack the same");
    let packed = checked(&bytes, &tree("pack-output")).unwrap();
    assert_eq!(
        (packed.id.as_str(), packed.version.as_str()),
        ("zoom", "0.1.0")
    );
    assert_eq!(packed.sha256, sha256(&bytes));
    let read = horizon_platform::mod_package::index::native::Bundle::read(&packed.file).unwrap();
    for shipped in [
        "src/zoom.rs",
        "data/zoom/a.json",
        "README.md",
        "data/zoom/table.bin",
        "LICENSE",
    ] {
        assert!(read.files.contains_key(shipped), "{shipped}");
    }
    assert!(!read.files.keys().any(|n| n.contains("logo")));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_mod_with_no_exact_horizon_commit_is_refused_at_read_boundary() {
    let root = tree("unpinned");
    project(&root, "zoom", "main");
    let err = find_mods(&root).unwrap_err();
    assert!(err.contains("exact revisions"), "{err}");
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_flat_hmod_keeps_its_pins_and_ships_only_selected_files() {
    let root = tree("unpacked");
    project(&root, "zoom", SHA);
    write(&root.join("assets/zoom/lang/en_us.json"), "{}");
    let bundle = &find_mods(&root).unwrap()[0];
    assert_eq!(bundle.manifest.native.as_ref().unwrap().mixins, SHA2);
    let packed = checked(&pack(bundle).unwrap(), &tree("unpacked-out")).unwrap();
    let read = horizon_platform::mod_package::index::native::Bundle::read(&packed.file).unwrap();
    assert_eq!(read.manifest.id, "zoom");
    assert!(read.files.contains_key("assets/zoom/lang/en_us.json"));
    let native = read.manifest.native.unwrap();
    assert_eq!(
        (native.horizon.as_str(), native.mixins.as_str()),
        (SHA, SHA2)
    );
    write(&root.join("assets/minecraft/lang/en_us.json"), "{}");
    assert!(pack(bundle).is_err());
    fs::remove_dir_all(root.join("assets/minecraft")).unwrap();
    write(&root.join("evil.exe"), "MZ");
    let again = checked(&pack(bundle).unwrap(), &tree("unpacked-out2")).unwrap();
    assert_eq!(again.sha256, packed.sha256);
    write(&root.join("horizon-mixin.toml"), "[mod]\nid='zoom'\n");
    assert!(find_mods(&root).is_err());
    fs::remove_dir_all(root).unwrap();
}

fn packed(id: &str) -> Packed {
    Packed {
        id: id.into(),
        version: "0.1.0".into(),
        file: PathBuf::new(),
        sha256: String::new(),
        asset: None,
        _staging: Arc::new(tempfile::tempdir().unwrap()),
        requirements: Vec::new(),
    }
}

fn resolved_release(assets: Value) -> Resolved {
    let api = recorded(vec![
        ("repos/acme/zoom/releases/tags/v1", release("v1", assets)),
        ("repos/acme/zoom/commits/v1", json!({ "sha": SHA })),
    ]);
    resolve(&link("https://github.com/acme/zoom/releases/tag/v1"), &api).unwrap()
}

fn release_with(files: &[(&str, &[u8])]) -> Resolved {
    resolved_release(Value::Array(
        files
            .iter()
            .map(|(name, bytes)| asset(name, Some(&format!("sha256:{}", sha256(bytes)))))
            .collect(),
    ))
}

fn wasm_package() -> Vec<u8> {
    use horizon_platform::mod_package::{manifest::sha512_of, Package};
    // A minimal shared Wasm group member (dylink.0 memory info and three guest exports).
    let module = b"\x00asm\x01\x00\x00\x00\x00\x0f\x08dylink.0\x01\x04\x00\x00\x00\x00\
        \x01\x04\x01`\x00\x00\x03\x04\x03\x00\x00\x00\
        \x07.\x03\x0ehorizon_layout\x00\x00\x0ahorizon_in\x00\x01\
        \x0chorizon_hook\x00\x02\x0a\x0a\x03\x02\x00\x0b\x02\x00\x0b\x02\x00\x0b";
    let manifest = format!(
        "id='zoom'\nname='Zoom'\nversion='0.1.0'\napi='0.2'\ncapabilities=['registries']\n[wasm]\nsha512='{}'\ntoolchain='1.99.1'\nbuilt_with='test'\n",
        sha512_of(module)
    );
    Package::write_files(&manifest, &[("mod.wasm", module)]).unwrap()
}

fn read_release_fixture(
    found: &Resolved,
    dir: &Path,
    files: &[(&str, &[u8])],
) -> Result<Packed, String> {
    read_release_for(found, dir, files, None)
}

fn read_release_for(
    found: &Resolved,
    dir: &Path,
    files: &[(&str, &[u8])],
    only: Option<&str>,
) -> Result<Packed, String> {
    fetch_release(found, dir, only, |url| {
        files
            .iter()
            .find(|(name, _)| url.rsplit('/').next() == Some(*name))
            .map(|(_, bytes)| bytes.to_vec())
            .ok_or_else(|| format!("unexpected download {url}"))
    })
}

#[test]
fn release_update_finds_the_installed_id_after_another_native_mod() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    let home = dir.join("home");
    let source = dir.join("source");
    project(&source, "zoom", SHA);
    let zoom = pack(&find_mods(&source).unwrap()[0]).unwrap();
    let wasm = wasm_package();
    let first = [
        ("wasm.hmod", wasm.as_slice()),
        ("zoom.hmod", zoom.as_slice()),
    ];
    let release = release_with(&first);
    let initial = read_release_fixture(&release, dir, &first).unwrap();
    let old = install(&home, &release, &initial).unwrap();

    project(&source, "keys", SHA);
    let keys = pack(&find_mods(&source).unwrap()[0]).unwrap();
    project(&source, "zoom", SHA2);
    let updated = pack(&find_mods(&source).unwrap()[0]).unwrap();
    let next = [
        ("one.hmod", keys.as_slice()),
        ("two.hmod", updated.as_slice()),
    ];
    let mut latest = release_with(&next);
    latest.tag = Some("v2".into());
    latest.commit = SHA2.into();
    assert!(is_update(&old, &latest));
    let wanted = Some(old.id.as_str());
    let missing = read_release_for(&release_with(&next[..1]), dir, &next[..1], wanted).unwrap_err();
    assert!(missing.contains("zoom"), "{missing}");
    assert_eq!(origin(&home, "zoom"), Some(old.clone()));
    assert_eq!(
        fs::read(home.join(INSTALLED).join("zoom.hmod")).unwrap(),
        zoom
    );

    let picked = read_release_for(&latest, dir, &next, wanted).unwrap();
    let new = install(&home, &latest, &picked).unwrap();
    assert_eq!(new.asset.as_deref(), Some("two.hmod"));
    assert_eq!(new.tag.as_deref(), Some("v2"));
    assert_eq!(
        fs::read(home.join(INSTALLED).join("zoom.hmod")).unwrap(),
        updated
    );
    assert!(!home.join(INSTALLED).join("keys.hmod").exists());
}

#[test]
fn another_import_of_the_same_commit_cannot_remove_a_pending_package() {
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("source");
    project(&source, "zoom", SHA);
    let native = pack(&find_mods(&source).unwrap()[0]).unwrap();
    let wasm = wasm_package();
    let files = [
        ("wasm.hmod", wasm.as_slice()),
        ("zoom.hmod", native.as_slice()),
    ];
    let found = release_with(&files);
    let shared = root.path().join("imports");
    let fetch = || read_release_fixture(&found, &shared, &files).unwrap();
    let pending = fetch();
    let chosen = vec![pending.clone()];
    drop(pending);
    let second = fetch();
    install(&root.path().join("other"), &found, &second).unwrap();
    drop(second);
    assert_eq!(fs::read(&chosen[0].file).unwrap(), native);
    let cancelled = fetch();
    drop(cancelled);
    let home = root.path().join("first");
    install_planned(&home, &found, &chosen, &Plan::default(), &|_, _| {}).unwrap();
    assert_eq!(
        fs::read(home.join(INSTALLED).join("zoom.hmod")).unwrap(),
        native
    );
    drop(chosen);
    assert_eq!(fs::read_dir(shared).unwrap().count(), 0);
}

#[test]
fn a_skipped_asset_must_pass_its_own_crc_even_when_the_release_digest_matches() {
    use std::io::{Cursor, Write};
    let root = tempfile::tempdir().unwrap();
    project(root.path(), "zoom", SHA);
    let native = pack(&find_mods(root.path()).unwrap()[0]).unwrap();
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options =
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    zip.start_file("horizon-mod.toml", options).unwrap();
    zip.write_all(CONTENT.as_bytes()).unwrap();
    zip.start_file("assets/zoom/lang/en_us.json", options)
        .unwrap();
    let payload = br#"{"zoom":"original"}"#;
    zip.write_all(payload).unwrap();
    let mut content = zip.finish().unwrap().into_inner();
    let check = |bytes: &[u8]| {
        let files = [("content.hmod", bytes), ("zoom.hmod", native.as_slice())];
        read_release_fixture(&release_with(&files), root.path(), &files)
    };
    assert_eq!(check(&content).unwrap().id, "zoom");
    let offset = content
        .windows(payload.len())
        .position(|w| w == payload)
        .unwrap();
    content[offset + 10] ^= 1;
    let error = check(&content).unwrap_err();
    assert!(error.contains("content.hmod"), "{error}");
}

#[test]
fn mixed_release_installs_the_native_package_and_records_its_asset() {
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("source");
    project(&source, "zoom", SHA);
    let native = pack(&find_mods(&source).unwrap()[0]).unwrap();
    let wasm = wasm_package();
    // The same ID, same version, same extension, and deliberately misleading filenames.
    // Neither a filename heuristic nor choosing the first .hmod can identify the native mod.
    let mut files = [
        ("zoom-native.hmod", wasm.as_slice()),
        ("zoom-wasm.hmod", native.as_slice()),
    ];
    for i in 0..2 {
        let found = release_with(&files);
        let packed = read_release_fixture(&found, &root.path().join("out"), &files).unwrap();
        let selected = choose(std::slice::from_ref(&packed), Some("zoom"), false).unwrap();
        let home = root.path().join(format!("home-{i}"));
        let origin = install(&home, &found, selected[0]).unwrap();
        assert_eq!(origin.asset.as_deref(), Some("zoom-wasm.hmod"));
        assert_eq!(origin.tag.as_deref(), Some("v1"));
        assert_eq!(origin.commit, SHA);
        assert_eq!(origin.sha256, sha256(&native));
        assert_eq!(self::origin(&home, "zoom"), Some(origin));
        assert_eq!(
            fs::read(home.join(INSTALLED).join("zoom.hmod")).unwrap(),
            native
        );
        assert!(java::is_enabled(&home, "zoom"));
        files.reverse();
    }
}

#[test]
fn only_examined_assets_must_have_valid_digests_when_supplied() {
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("source");
    project(&source, "zoom", SHA);
    let native = pack(&find_mods(&source).unwrap()[0]).unwrap();
    let wasm = wasm_package();
    let files = [
        ("first.hmod", wasm.as_slice()),
        ("second.hmod", native.as_slice()),
    ];
    let second = asset("second.hmod", None);
    for invalid in [json!("sha256:abc"), json!(42), json!("md5:abc")] {
        let mut first = asset("first.hmod", None);
        first["digest"] = invalid;
        let found = resolved_release(json!([first, second]));
        let err = read_release_fixture(&found, root.path(), &files).unwrap_err();
        assert!(
            err.contains("first.hmod") && err.contains("checksum"),
            "{err}"
        );
    }
    // Null and missing are both legitimate. Once a native package is selected, stop.
    let mut first = asset("first.hmod", None);
    first.as_object_mut().unwrap().remove("digest");
    let found = resolved_release(json!([
        first,
        second,
        asset("later.hmod", Some("sha256:bad"))
    ]));
    let picked = read_release_fixture(&found, root.path(), &files).unwrap();
    assert_eq!(fs::read(picked.file).unwrap(), native);
}

const CONTENT: &str =
    "id='zoom'\nname='Zoom'\nversion='0.1.0'\napi='0.2'\ncapabilities=['registries']\n";

#[test]
fn release_with_only_content_and_wasm_is_refused() {
    use horizon_platform::mod_package::Package;
    let root = tempfile::tempdir().unwrap();
    let wasm = wasm_package();
    let content = Package::write_files(CONTENT, &[]).unwrap();
    let files = [
        ("content.hmod", content.as_slice()),
        ("wasm.hmod", wasm.as_slice()),
    ];
    let err = read_release_fixture(&release_with(&files), root.path(), &files).unwrap_err();
    assert!(err.contains("No native .hmod package"), "{err}");
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
}

#[test]
fn release_checksum_or_validation_failure_does_not_try_a_later_package() {
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("source");
    project(&source, "zoom", SHA);
    let native = pack(&find_mods(&source).unwrap()[0]).unwrap();
    let wasm = wasm_package();
    let files = [
        ("wasm.hmod", wasm.as_slice()),
        ("native.hmod", native.as_slice()),
    ];
    let out = root.path().join("out");
    // Both the skipped Wasm and selected native archive must match their own digest.
    for index in 0..2 {
        let mut found = release_with(&files);
        found.assets[index].sha256 = Some("0".repeat(64));
        let err = read_release_fixture(&found, &out, &files).unwrap_err();
        assert!(
            err.contains(files[index].0) && err.contains("checksum"),
            "{err}"
        );
        assert!(!out.exists());
    }

    let found = release_with(&files);
    let err = fetch_release(&found, &out, None, |url| {
        assert!(url.ends_with("/wasm.hmod"));
        Err("download interrupted".into())
    })
    .unwrap_err();
    assert!(
        err.contains("wasm.hmod") && err.contains("download interrupted"),
        "{err}"
    );
    assert!(!out.exists());

    // The archive and manifest are valid, but a declared block cannot be parsed.
    let bad_content = horizon_platform::mod_package::Package::write_files(
        CONTENT,
        &[("data/zoom/horizon/block/bad.json", b"{")],
    )
    .unwrap();
    let broken = [("content.hmod", bad_content.as_slice()), files[1]];
    let err = read_release_fixture(&release_with(&broken), &out, &broken).unwrap_err();
    assert!(
        err.contains("content.hmod") && err.contains("bad.json"),
        "{err}"
    );
    assert!(!out.exists());

    let malformed = [("bad.hmod", b"not a package".as_slice()), files[1]];
    let err = read_release_fixture(&release_with(&malformed), &out, &malformed).unwrap_err();
    assert!(err.contains("bad.hmod"), "{err}");
    assert!(!out.exists());
}

#[test]
fn several_mods_list_and_ask_which() {
    let two = [packed("keys"), packed("zoom")];
    let err = choose(&two, None, false).unwrap_err();
    assert!(err.contains("keys, zoom") && err.contains("--all"), "{err}");
    assert_eq!(choose(&two, Some("zoom"), false).unwrap()[0].id, "zoom");
    assert_eq!(choose(&two, None, true).unwrap().len(), 2);
    assert!(choose(&two, Some("map"), false).is_err());
    assert_eq!(choose(&two[..1], None, false).unwrap()[0].id, "keys");
}

#[test]
fn installing_records_the_origin_and_updates_follow_releases_or_the_head() {
    let home = tree("install");
    let source = tree("install-src");
    project(&source, "zoom", SHA);
    let bytes = pack(&find_mods(&source).unwrap()[0]).unwrap();
    let ready = checked(&bytes, &source.join("out")).unwrap();
    let found = Resolved {
        owner: "acme".into(),
        repo: "zoom".into(),
        tag: None,
        commit: SHA.into(),
        assets: Vec::new(),
    };
    let kept = ready.file.clone();
    let origin = install(&home, &found, &ready).unwrap();
    assert!(!kept.exists());
    assert_eq!(origin.label(), "acme/zoom @ 0123456");
    assert_eq!(origin.asset, None);
    assert_eq!(origin.tag, None);
    assert_eq!(origin.sha256, sha256(&bytes));
    assert_eq!(self::origin(&home, "zoom"), Some(origin.clone()));
    assert_eq!(origins(&home), vec![origin.clone()]);
    assert!(java::is_enabled(&home, "zoom"));
    // A commit's mod follows the default branch's head.
    assert_eq!(origin.follows().target, Target::Head);
    let newer = Resolved {
        commit: SHA2.into(),
        ..found.clone()
    };
    assert!(is_update(&origin, &newer));
    assert!(!is_update(&origin, &found));
    // A release's mod follows the latest release.
    let release = Origin {
        tag: Some("v1".into()),
        asset: Some("zoom.hmod".into()),
        ..origin.clone()
    };
    assert_eq!(release.label(), "acme/zoom @ v1");
    assert_eq!(release.follows().target, Target::Latest);
    let v2 = Resolved {
        tag: Some("v2".into()),
        ..found.clone()
    };
    assert!(is_update(&release, &v2));
    assert!(!is_update(
        &release,
        &Resolved {
            tag: Some("v1".into()),
            ..found
        }
    ));
    // A file that isn't from GitHub is never replaced.
    write(&home.join(INSTALLED).join("keys.hmod"), "x");
    let other = Packed {
        id: "keys".into(),
        ..packed("keys")
    };
    assert!(install(&home, &newer, &other)
        .unwrap_err()
        .contains("not from GitHub"));
    assert!(remove(&home, "zoom").unwrap());
    assert!(!remove(&home, "zoom").unwrap());
    assert!(!home.join(INSTALLED).join("zoom.hmod").exists());
    assert!(!java::is_enabled(&home, "zoom"));
    let _ = fs::remove_dir_all(home);
    let _ = fs::remove_dir_all(source);
}

fn req(id: &str, text: &str) -> Requirement {
    Requirement::new(id, text).unwrap()
}

fn mnode(id: &str, version: &str, requirements: Vec<Requirement>) -> Node {
    Node {
        id: id.into(),
        version: version.into(),
        sha256: None,
        requirements,
    }
}

fn minstalled(id: &str, version: &str, enabled: bool) -> InstalledMod {
    InstalledMod {
        id: id.into(),
        version: version.into(),
        enabled,
        sha256: None,
        requirements: Vec::new(),
    }
}

struct FakeCatalogue(Vec<(String, Vec<CatalogueVersion>)>);

impl Catalogue for FakeCatalogue {
    fn versions(&self, id: &str) -> Result<Option<Vec<CatalogueVersion>>, String> {
        Ok(self
            .0
            .iter()
            .find(|(name, _)| name == id)
            .map(|(_, versions)| versions.clone()))
    }
}

fn cver(version: &str, sha256: &str, requirements: Vec<Requirement>) -> CatalogueVersion {
    CatalogueVersion {
        version: version.into(),
        sha256: sha256.into(),
        requirements,
    }
}

#[test]
fn missing_deps_resolve_transitively_dependencies_first_newest_matching() {
    let zoom = mnode("zoom", "0.1.0", vec![req("lib", "^1"), req("keys", "*")]);
    let keys = mnode("keys", "0.1.0", vec![]);
    let catalogue = FakeCatalogue(vec![
        (
            "lib".into(),
            vec![
                cver("2.0.0", "sha-lib2", vec![]),
                cver("1.5.0", "sha-lib15", vec![req("core", "^1")]),
                cver("0.9.0", "sha-lib09", vec![]),
            ],
        ),
        ("core".into(), vec![cver("1.2.0", "sha-core12", vec![])]),
    ]);
    let plan = resolve_plan(&[zoom, keys], &[], &[], &catalogue).unwrap();
    assert_eq!(
        plan.install,
        vec![
            ResolvedDep {
                id: "core".into(),
                version: "1.2.0".into(),
                sha256: "sha-core12".into(),
            },
            ResolvedDep {
                id: "lib".into(),
                version: "1.5.0".into(),
                sha256: "sha-lib15".into(),
            },
        ]
    );
    assert!(plan.enable.is_empty());
}

#[test]
fn enabled_installed_satisfies_and_disabled_installed_is_turned_on() {
    let zoom = mnode("zoom", "0.1.0", vec![req("lib", "^1"), req("off", "^2")]);
    let home_mods = vec![
        minstalled("lib", "1.4.0", true),
        minstalled("off", "2.1.0", false),
    ];
    let catalogue = FakeCatalogue(vec![]);
    let plan = resolve_plan(&[zoom], &home_mods, &[], &catalogue).unwrap();
    assert!(plan.install.is_empty(), "{plan:?}");
    assert_eq!(
        plan.enable,
        vec![TurnOn {
            id: "off".into(),
            version: "2.1.0".into(),
        }]
    );
    assert!(plan.needs_approval());
}

#[test]
fn an_enabled_installed_mod_is_assumed_and_its_own_requirements_resolve() {
    let zoom = mnode("zoom", "0.1.0", vec![req("lib", "^1")]);
    let lib = InstalledMod {
        requirements: vec![req("core", "^1")],
        ..minstalled("lib", "1.4.0", true)
    };
    let catalogue = FakeCatalogue(vec![(
        "core".into(),
        vec![cver("1.2.0", "sha-core12", vec![])],
    )]);
    let plan = resolve_plan(&[zoom], &[lib], &[], &catalogue).unwrap();
    assert_eq!(
        plan.assumed,
        vec![TurnOn {
            id: "lib".into(),
            version: "1.4.0".into(),
        }]
    );
    assert_eq!(
        plan.install,
        vec![ResolvedDep {
            id: "core".into(),
            version: "1.2.0".into(),
            sha256: "sha-core12".into(),
        }]
    );
    assert!(plan.enable.is_empty(), "{plan:?}");
}

#[test]
fn version_mismatch_unknown_and_unmatched_are_refused() {
    let zoom = |deps: Vec<Requirement>| vec![mnode("zoom", "0.1.0", deps)];
    let empty = FakeCatalogue(vec![]);
    let err = resolve_plan(
        &zoom(vec![req("lib", "^1")]),
        &[minstalled("lib", "0.9.0", true)],
        &[],
        &empty,
    )
    .unwrap_err();
    assert!(
        err.contains("zoom requires lib ^1") && err.contains("installed version is 0.9.0"),
        "{err}"
    );
    let err = resolve_plan(
        &zoom(vec![req("off", "^2")]),
        &[minstalled("off", "1.0.0", false)],
        &[],
        &empty,
    )
    .unwrap_err();
    assert!(err.contains("installed and turned off"), "{err}");
    let err = resolve_plan(&zoom(vec![req("ghost", "*")]), &[], &[], &empty).unwrap_err();
    assert!(err.contains("ghost") && err.contains("registry"), "{err}");
    let catalogue = FakeCatalogue(vec![("lib".into(), vec![cver("2.0.0", "sha", vec![])])]);
    let err = resolve_plan(&zoom(vec![req("lib", "^1")]), &[], &[], &catalogue).unwrap_err();
    assert!(
        err.contains("no matching version") && err.contains("lib"),
        "{err}"
    );
}

#[test]
fn cycles_among_selected_and_through_the_registry_are_refused() {
    let a = mnode("a", "1.0.0", vec![req("b", "*")]);
    let b = mnode("b", "1.0.0", vec![req("a", "*")]);
    let err = resolve_plan(&[a, b], &[], &[], &FakeCatalogue(vec![])).unwrap_err();
    assert!(
        err.contains("cycle") && err.contains("a -> b -> a"),
        "{err}"
    );
    let zoom = mnode("zoom", "0.1.0", vec![req("lib", "*")]);
    let catalogue = FakeCatalogue(vec![(
        "lib".into(),
        vec![cver("1.0.0", "sha-lib", vec![req("zoom", "*")])],
    )]);
    let err = resolve_plan(&[zoom], &[], &[], &catalogue).unwrap_err();
    assert!(
        err.contains("cycle") && err.contains("zoom -> lib -> zoom"),
        "{err}"
    );
}

#[test]
fn a_registry_pin_takes_its_exact_version_and_file_or_refuses() {
    let pin = Requirement::exact("core", "1.2.0", "sha-core-pin").unwrap();
    let zoom = mnode("zoom", "0.1.0", vec![req("lib", "*")]);
    let catalogue = FakeCatalogue(vec![
        ("lib".into(), vec![cver("1.0.0", "sha-lib", vec![pin])]),
        (
            "core".into(),
            vec![
                cver("1.3.0", "sha-core-new", vec![]),
                cver("1.2.0", "sha-core-pin", vec![]),
            ],
        ),
    ]);
    let plan = resolve_plan(std::slice::from_ref(&zoom), &[], &[], &catalogue).unwrap();
    assert_eq!(
        plan.install.last().unwrap(),
        &ResolvedDep {
            id: "lib".into(),
            version: "1.0.0".into(),
            sha256: "sha-lib".into(),
        }
    );
    assert!(plan
        .install
        .iter()
        .any(|d| d.id == "core" && d.version == "1.2.0" && d.sha256 == "sha-core-pin"));
    let catalogue = FakeCatalogue(vec![
        (
            "lib".into(),
            vec![cver(
                "1.0.0",
                "sha-lib",
                vec![Requirement::exact("core", "1.2.0", "sha-core-pin").unwrap()],
            )],
        ),
        ("core".into(), vec![cver("1.2.0", "sha-wrong", vec![])]),
    ]);
    let err = resolve_plan(&[zoom], &[], &[], &catalogue).unwrap_err();
    assert!(err.contains("no matching version"), "{err}");
}

#[test]
fn a_second_requirement_on_the_same_dep_is_checked_against_the_pick() {
    let zoom = mnode("zoom", "0.1.0", vec![req("lib", "^1")]);
    let keys = mnode("keys", "0.1.0", vec![req("lib", "^2")]);
    let catalogue = FakeCatalogue(vec![(
        "lib".into(),
        vec![cver("1.5.0", "sha-lib15", vec![])],
    )]);
    let err = resolve_plan(&[zoom, keys], &[], &[], &catalogue).unwrap_err();
    assert!(err.contains("keys requires lib ^2"), "{err}");
}

#[test]
fn manifest_requirements_skip_optional_and_server_only_deps() {
    let manifest = horizon_platform::mod_package::Manifest::parse(
        "id='zoom'\nname='Zoom'\nversion='1'\napi='0.2'\ncapabilities=['registries']\n[dependencies]\nlib='^1'\nopt={version='^1',optional=true}\nsrv={version='^1',side='server'}\ncli={version='^2',side='client'}\n",
    )
    .unwrap();
    let got = requirements_of(&manifest);
    let ids: Vec<&str> = got.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(ids, ["cli", "lib"]);
    assert_eq!(got[1].requirement.to_string(), "^1");
}

#[test]
fn a_packed_mod_carries_its_manifest_requirements() {
    let root = tree("packed-deps");
    project(&root, "zoom", SHA);
    let manifest = std::fs::read_to_string(root.join("horizon-mod.toml")).unwrap();
    write(
        &root.join("horizon-mod.toml"),
        &format!("{manifest}\n[dependencies]\nlib='^1'\nopt={{version='^1',optional=true}}\n"),
    );
    let bundle = &find_mods(&root).unwrap()[0];
    let packed = checked(&pack(bundle).unwrap(), &tree("packed-deps-out")).unwrap();
    assert_eq!(packed.requirements.len(), 1);
    assert_eq!(packed.requirements[0].id, "lib");
    assert_eq!(packed.requirements[0].requirement.to_string(), "^1");
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn installed_mods_reports_what_the_game_finds_and_what_is_on() {
    let home = tree("installed-mods");
    let source = tree("installed-mods-src");
    project(&source, "zoom", SHA);
    let bytes = pack(&find_mods(&source).unwrap()[0]).unwrap();
    let file = home.join(INSTALLED).join("zoom.hmod");
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(&file, &bytes).unwrap();
    write(&home.join("horizon-mods.txt"), "mod.zoom:true\n");
    let found = installed_mods(&home);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].id, "zoom");
    assert_eq!(found[0].version, "0.1.0");
    assert!(found[0].enabled);
    assert_eq!(found[0].sha256.as_deref(), Some(sha256(&bytes).as_str()));
    fs::write(home.join("horizon-mods.txt"), "mod.zoom:false\n").unwrap();
    assert!(!installed_mods(&home)[0].enabled);
    fs::remove_dir_all(home).unwrap();
    fs::remove_dir_all(source).unwrap();
}

#[test]
fn github_plan_skips_a_mismatch_before_pinning_but_keeps_exact_pins_and_errors() {
    let catalogue = FakeCatalogue(vec![(
        "lib".into(),
        vec![
            cver("1.2.0", "new", vec![req("unavailable", "*")]),
            cver("1.1.0", "old", vec![]),
        ],
    )]);
    let selected = [mnode("zoom", "0.1.0", vec![req("lib", "^1")])];
    let probe = |dep: &ResolvedDep| Ok((dep.sha256 == "old").then(Vec::new));
    let plan = plan_with_fetcher(&selected, &[], &[], &catalogue, probe).unwrap();
    assert_eq!(
        plan.install,
        [ResolvedDep {
            id: "lib".into(),
            version: "1.1.0".into(),
            sha256: "old".into(),
        }]
    );
    let pinned = [mnode(
        "zoom",
        "0.1.0",
        vec![Requirement::exact("lib", "1.2.0", "new").unwrap()],
    )];
    assert!(plan_with_fetcher(&pinned, &[], &[], &catalogue, probe).is_err());
    let refused = plan_with_fetcher(&selected, &[], &[], &catalogue, |dep| {
        if dep.sha256 == "new" {
            Err("bad signature".into())
        } else {
            Ok(Some(vec![]))
        }
    });
    assert_eq!(refused.unwrap_err(), "bad signature");
}

#[test]
fn plan_with_fetcher_resolves_transitive_requirements_from_fetched_manifests() {
    let zoom = mnode("zoom", "0.1.0", vec![req("lib", "^1")]);
    let catalogue = FakeCatalogue(vec![
        ("lib".into(), vec![cver("1.0.0", "sha-lib1", vec![])]),
        ("core".into(), vec![cver("1.2.0", "sha-core12", vec![])]),
    ]);
    let mut fetched_ids = Vec::new();
    let plan = plan_with_fetcher(&[zoom], &[], &[], &catalogue, |dep| {
        fetched_ids.push(dep.id.clone());
        Ok(Some(match dep.id.as_str() {
            "lib" => vec![req("core", "^1")],
            _ => Vec::new(),
        }))
    })
    .unwrap();
    assert_eq!(fetched_ids, ["lib", "core"]);
    assert_eq!(
        plan.install,
        vec![
            ResolvedDep {
                id: "core".into(),
                version: "1.2.0".into(),
                sha256: "sha-core12".into(),
            },
            ResolvedDep {
                id: "lib".into(),
                version: "1.0.0".into(),
                sha256: "sha-lib1".into(),
            },
        ]
    );
}

#[test]
fn github_installs_a_registry_mod_using_an_existing_local_library() {
    use horizon_platform::mod_package::{index, Package};
    const CHILD: &str = "HORIZON_TEST_GITHUB_LIBRARY";
    let Some(root) = std::env::var_os(CHILD).map(PathBuf::from) else {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path();
        assert!(std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--include-ignored",
                "--exact",
                "github_mods::tests::github_installs_a_registry_mod_using_an_existing_local_library",
            ])
            .env(CHILD, root)
            .env("HORIZON_HOME", root.join("game"))
            .env("HORIZON_LAUNCHER_HOME", root.join("launcher"))
            .env("HORIZON_LAUNCHER_LOCATION_FILE", root.join("location.json"))
            .env("HORIZON_MOD_INDEX", root.join("registry.json"))
            .status()
            .unwrap()
            .success());
        assert!(root
            .join("game")
            .join(INSTALLED)
            .join("zoom.hmod")
            .is_file());
        return;
    };

    // zoom (GitHub) -> overlay (registry) -> coords_hud (already enabled).
    // The registry's only coords_hud release targets a future game.
    let fixtures =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../crates/horizon-mod-package/tests/index");
    let home = root.join("game");
    let mods = home.join(java::MODS_DIR);
    fs::create_dir_all(&mods).unwrap();
    fs::copy(
        fixtures.join("coords_hud-0.1.0.hmod"),
        mods.join("coords_hud.hmod"),
    )
    .unwrap();
    java::set_enabled(&home, "coords_hud", true).unwrap();
    let mut registry =
        index::Index::parse(&fs::read_to_string(fixtures.join("index-v1.json")).unwrap()).unwrap();
    let mut overlay = registry.project("coords_hud").unwrap().clone();
    registry.projects.truncate(1);
    registry.projects[0].versions[0].game = "99.1".into();
    let bytes = Package::write_files(
        "id='overlay'\nname='Overlay'\nversion='0.1.0'\napi='0.2'\nside='client'\n\
         capabilities=['registries']\n[dependencies]\ncoords_hud='^0.1'\n",
        &[],
    )
    .unwrap();
    let path = root.join("overlay.hmod");
    fs::write(&path, &bytes).unwrap();
    overlay.id = "overlay".into();
    overlay.name = "Overlay".into();
    overlay.key = None;
    let v = &mut overlay.versions[0];
    v.dependencies = index::inspect(&overlay.kind, &path).unwrap().dependencies;
    let slashed = path.display().to_string().replace('\\', "/");
    v.file = index::File {
        name: "overlay.hmod".into(),
        url: format!("file:///{}", slashed.trim_start_matches('/')),
        size: bytes.len() as u64,
        sha256: sha256(&bytes),
        signature: None,
    };
    registry.projects.push(overlay);
    fs::write(
        root.join("registry.json"),
        serde_json::to_vec(&registry).unwrap(),
    )
    .unwrap();
    // A standalone registry pin must still satisfy registry requirements.
    assert!(crate::browser::horizon::install_pinned(
        "overlay",
        "0.1.0",
        &sha256(&bytes),
        &home,
        &|_, _| {}
    )
    .is_err());

    let source = root.join("zoom");
    project(&source, "zoom", SHA);
    let manifest = source.join("horizon-mod.toml");
    write(
        &manifest,
        &format!(
            "{}\n[dependencies]\noverlay='^0.1'\n",
            fs::read_to_string(&manifest).unwrap()
        ),
    );
    let zoom = pack(&find_mods(&source).unwrap()[0]).unwrap();
    let selected = [checked(&zoom, &root.join("out")).unwrap()];
    let plan = plan_for(&home, &selected).unwrap();
    assert_eq!(plan.install[0].id, "overlay");
    assert_eq!(plan.assumed[0].id, "coords_hud");
    install_planned(
        &home,
        &release_with(&[("zoom.hmod", &zoom)]),
        &selected,
        &plan,
        &|_, _| {},
    )
    .unwrap();
    assert_eq!(fs::read(mods.join("overlay.hmod")).unwrap(), bytes);
}

#[test]
fn install_planned_rolls_back_registry_enable_and_first_mod_when_second_fails() {
    let home = tree("planned-rollback");
    let source = tree("planned-rollback-src");
    // Pre-existing disabled mod that the plan will turn on.
    project(&source.join("off"), "off", SHA);
    let off_bytes = pack(&find_mods(&source.join("off")).unwrap()[0]).unwrap();
    let off_file = home.join(INSTALLED).join("off.hmod");
    fs::create_dir_all(off_file.parent().unwrap()).unwrap();
    fs::write(&off_file, &off_bytes).unwrap();
    java::set_enabled(&home, "off", false).unwrap();

    // First selected mod commits cleanly; second points to a missing file so commit fails.
    project(&source.join("zoom"), "zoom", SHA);
    let zoom_bytes = pack(&find_mods(&source.join("zoom")).unwrap()[0]).unwrap();
    let zoom = checked(&zoom_bytes, &source.join("out")).unwrap();
    let missing_keys = Packed {
        id: "keys".into(),
        version: "0.1.0".into(),
        file: source.join("does-not-exist.hmod"),
        sha256: String::new(),
        asset: None,
        _staging: Arc::new(tempfile::tempdir().unwrap()),
        requirements: Vec::new(),
    };
    let found = Resolved {
        owner: "acme".into(),
        repo: "pack".into(),
        tag: None,
        commit: SHA.into(),
        assets: Vec::new(),
    };
    let plan = Plan {
        install: vec![ResolvedDep {
            id: "lib".into(),
            version: "1.0.0".into(),
            sha256: "sha-lib1".into(),
        }],
        enable: vec![TurnOn {
            id: "off".into(),
            version: "0.1.0".into(),
        }],
        assumed: Vec::new(),
    };

    let err = install_planned_with(
        &home,
        &found,
        &[zoom, missing_keys],
        &plan,
        &|_, _| {},
        |id, version, sha, home, _| {
            let rel = format!("{INSTALLED}/{id}.hmod");
            write(&home.join(&rel), "registry-dep");
            let entry = crate::browser::installed::Entry {
                source: crate::browser::SourceId::Horizon,
                project: id.into(),
                slug: id.into(),
                title: id.into(),
                kind: crate::browser::Kind::Mod,
                version: version.into(),
                number: version.into(),
                file: rel,
                checksum: format!("SHA-256:{sha}"),
                page: String::new(),
                dependency: true,
                verdict: None,
                skipped: Vec::new(),
                namespaces: Vec::new(),
                required_deps: Vec::new(),
                pinned_deps: Default::default(),
            };
            let mut list = crate::browser::installed::Installed::load(home)?;
            list.entries.push(entry.clone());
            list.save(home)?;
            Ok(vec![entry])
        },
    )
    .unwrap_err();

    assert!(err.contains("Nothing was installed."), "{err}");
    assert!(!home.join(INSTALLED).join("zoom.hmod").exists());
    assert!(origin(&home, "zoom").is_none());
    assert!(!java::is_enabled(&home, "zoom"));
    assert!(!java::is_enabled(&home, "off"));
    assert!(!home.join(INSTALLED).join("lib.hmod").exists());
    assert!(crate::browser::installed::Installed::load(&home)
        .unwrap()
        .find(crate::browser::SourceId::Horizon, "lib")
        .is_none());
    let _ = fs::remove_dir_all(home);
    let _ = fs::remove_dir_all(source);
}

#[test]
fn rollback_reports_remove_file_failures_on_fresh_installs() {
    let home = tree("rollback-remove-err");
    // A directory at the mod's file path makes fs::remove_file fail on every platform.
    let stuck_file = home.join(INSTALLED).join("zoom.hmod");
    fs::create_dir_all(&stuck_file).unwrap();
    let origin_file = origin_path(&home, "zoom");
    write(&origin_file, "{}");
    java::set_enabled(&home, "zoom", true).unwrap();

    let problems = rollback(
        &home,
        &[GithubPrior {
            id: "zoom".into(),
            file: stuck_file.clone(),
            backup: None,
            origin: None,
            enabled: false,
        }],
        &[],
        &[],
        &[],
    );
    assert!(
        problems.iter().any(|p| p.contains("zoom")),
        "expected removal failure to be reported, got {problems:?}"
    );
    assert!(!origin_file.exists(), "origin should still be cleaned up");
    assert!(!java::is_enabled(&home, "zoom"));
    let _ = fs::remove_dir_all(home);
}
