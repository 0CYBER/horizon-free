use super::*;
use horizon_platform::mod_package::build_data::ARCHIVE;
use horizon_platform::mod_package::sdk::{Build, Mixins, Surface, Toolchain};
use horizon_release_sign::{sha256_hex, sums_file, SigningKey};

const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";
const TRIPLE: &str = "x86_64-unknown-linux-gnu";
/// An xz tar the packager wrote, holding `deps/a.rmeta`.
const SLICE: &[u8] = include_bytes!("../../../crates/horizon-mod-package/src/sdk/fixture.tar.xz");

#[test]
fn mod_build_age_requires_two_orderable_nightlies() {
    use crate::native_mods::fit::Age;

    let older = Some("nightly-2026-11-12-aaaaaaa");
    let newer = Some("nightly-2026-11-13-bbbbbbb");
    assert_eq!(nightly_age(newer, older), Age::Newer);
    assert_eq!(nightly_age(older, newer), Age::Older);
    assert_eq!(nightly_age(None, newer), Age::Unknown);
    assert_eq!(nightly_age(newer, None), Age::Unknown);
    assert_eq!(nightly_age(newer, Some("unknown")), Age::Unknown);
    assert_eq!(
        nightly_age(newer, Some("nightly-2026-11-13-ccccccc")),
        Age::Unknown
    );
}

fn runtime() -> String {
    Asset::name(Kind::Runtime, TRIPLE, Side::Client)
}

fn api() -> String {
    Asset::name(Kind::Api, TRIPLE, Side::Client)
}

fn engine() -> String {
    Asset::name(Kind::Engine, TRIPLE, Side::Client)
}

/// An index for [`COMMIT`] listing `files`, made with this launcher's Rust.
fn index_of(files: &[(&str, &[u8])], rust: &str) -> Index {
    let assets = files
        .iter()
        .map(|(name, bytes)| {
            let (kind, codec, target, side) = Asset::parts_of(name).unwrap();
            let asset = Asset {
                sha256: sha256_hex(bytes),
                size: bytes.len() as u64,
                kind,
                codec,
                target,
                side,
            };
            (name.to_string(), asset)
        })
        .collect();
    Index {
        schema: sdk::SCHEMA,
        build: Build {
            commit: COMMIT.into(),
            game: sdk::GAME.into(),
            date: "2026-11-13".into(),
            nightly: Some("nightly-2026-11-13".into()),
        },
        package_format: sdk::PACKAGE_FORMAT,
        toolchain: Toolchain { rust: rust.into() },
        content_api: horizon_platform::mod_package::manifest::API.into(),
        surface: Surface {
            hash: "ab".repeat(16),
            previous: None,
            source: None,
            changes: Vec::new(),
            notes: Vec::new(),
        },
        mixins: Mixins {
            rev: horizon_platform::mod_package::mixins_tool::REV.into(),
            patch: horizon_platform::mod_package::mixins_tool::patch_hash(),
        },
        assets,
        skipped_assets: BTreeMap::new(),
        inputs: sdk::inputs(),
    }
}

/// A release folder `tag` under `base` holding `files` and an index whose checksums `key` signs
/// for `signed_for`.
fn publish(
    base: &Path,
    tag: &str,
    signed_for: &str,
    key: &SigningKey,
    index: &[u8],
    files: &[(&str, &[u8])],
) {
    let folder = base.join(tag);
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join(INDEX), index).unwrap();
    let mut sums = vec![(INDEX.to_owned(), sha256_hex(index))];
    for (name, bytes) in files {
        fs::write(folder.join(name), bytes).unwrap();
        sums.push((name.to_string(), sha256_hex(bytes)));
    }
    let sums = sums_file(&sums);
    fs::write(folder.join(SUMS), &sums).unwrap();
    let signature = key.sign(signed_for, sums.as_bytes());
    fs::write(folder.join(SIGNATURE), &signature).unwrap();
    fs::write(folder.join(SIGNATURE_V2), &signature).unwrap();
}

#[test]
fn native_update_passes_share_historical_sdk_misses_and_budget() {
    use crate::native_mods::{api, bundle_in, fit::Verdict, world_guard::judge_all_with_history};
    use horizon_platform::mod_package::{index::native, manifest, mod_surface::uses};

    let scratch = tempfile::tempdir().unwrap();
    let fixture_id = sha256_hex(scratch.path().to_string_lossy().as_bytes());
    let pin = |n: usize| format!("{}{:02x}", &fixture_id[..38], n);
    let target = pin(0);
    let missing = pin(1);
    let cached = pin(MAX_HISTORY + 1);
    let deferred = pin(MAX_HISTORY + 2);
    let server = scratch.path().join("server");
    let signing = SigningKey::generate().unwrap().0;
    let mut base = Base::test_base(server.clone());
    base.keys.push(signing.public());
    base.kept_keys.push(signing.public());
    let surface = serde_json::json!({
        "schema": mod_surface::SCHEMA, "hash": "test",
        "functions": [{"id": "fn:give", "hash": "function-hash", "signature": "fn give()", "wasm": true}],
        "hooks": [{
            "id": "hook:player_logged_in", "hash": "hook-hash", "version": 2,
            "side": "server", "contract": "listen", "arguments": [],
        }],
    })
    .to_string();
    let publish_sdk = |commit: &str, game: &str| {
        let assets = [("surface.json", surface.as_bytes())];
        let mut index = index_of(&assets, rust_toolchain::VERSION);
        index.build.commit = commit.to_owned();
        index.build.game = game.to_owned();
        let release = tag(commit);
        publish(
            &server,
            &release,
            &release,
            &signing,
            index.to_json().as_bytes(),
            &assets,
        );
    };
    publish_sdk(&target, "27.1");
    publish_sdk(&cached, "26.1");
    publish_sdk(&deferred, "26.1");
    let sdk = index_in(&scratch.path().join("target-sdk"), &base, &target).unwrap();
    super::surface(&sdk, &base).unwrap();
    let history_dir = scratch.path().join("historical-sdk");
    let cached_sdk = index_in_for(&history_dir, &base, &cached, IndexUse::Surface).unwrap();
    super::surface(&cached_sdk, &base).unwrap();
    let cached_release = server.join(tag(&cached));
    fs::remove_file(cached_release.join(INDEX)).unwrap();
    fs::remove_file(cached_release.join("surface.json")).unwrap();
    let online = Base {
        from: Source::Listed(Vec::new()),
        ..base.clone()
    };
    let make_mod = |id: &str, commit: &str, game: &str, item: &str, hash: &str| {
        let dir = scratch.path().join(id);
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::write(dir.join("src/lib.rs"), "").unwrap();
        fs::write(
            dir.join(manifest::MANIFEST),
            format!("id='{id}'\nname='{id}'\nversion='0.1.0'\napi='0.2'\ncapabilities=['registries']\n[native]\ngame='{game}'\nhorizon='{commit}'\nmixins='{}'\n", "a".repeat(40)),
        ).unwrap();
        fs::write(
            dir.join("Cargo.toml"),
            format!("[package]\nname='{id}'\nversion='0.1.0'\n[dependencies]\nhorizon-mod-api={{ path = '.horizon/sdk/api/crates/horizon-mod-api' }}\n"),
        ).unwrap();
        let table = serde_json::json!({
            "schema": uses::USES_SCHEMA, "made_for": commit, "entries": [{"id": item, "hash": hash}],
        });
        fs::write(dir.join(uses::USES_FILE), table.to_string()).unwrap();
        bundle_in(&dir).unwrap().unwrap()
    };
    let old =
        |id: &str, build: &str| make_mod(id, build, "26.1", "hook:player_logged_in", "hook-hash");
    let missed = old("missed", &missing);
    let kept = old("kept", &cached);
    let over_limit = old("over_limit", &deferred);
    let current = make_mod(
        "current",
        &pin(MAX_HISTORY + 3),
        "27.1",
        "fn:give",
        "function-hash",
    );
    let mut first = vec![old("first_miss", &missing), missed.clone()];
    for n in 2..=MAX_HISTORY {
        first.push(old(&format!("older_{n}"), &pin(n)));
    }
    first.push(kept.clone());
    first.push(over_limit.clone());
    first.push(current.clone());
    let projects: Vec<_> = first
        .iter()
        .map(|bundle| api::Project::read(bundle).unwrap())
        .collect();
    let new_history = || History {
        test_cache: Some(history_dir.clone()),
        ..History::default()
    };
    let history = new_history();
    let stop = || Ok(());
    let verdicts = judge_all_with_history(&projects, &sdk, &online, true, &history, &stop).unwrap();
    let (misses, the_rest) = verdicts.split_at(MAX_HISTORY + 1);
    assert!(misses
        .iter()
        .all(|(_, v)| matches!(v, Verdict::NoList { .. })));
    assert!(matches!(the_rest, [
        (kept_id, Verdict::Fits { .. }),
        (deferred_id, Verdict::NoList { .. }),
        (current_id, Verdict::Fits { .. }),
    ] if kept_id == "kept" && deferred_id == "over_limit" && current_id == "current"));
    assert_eq!(history.reads.borrow().uncached, MAX_HISTORY);
    assert_eq!(history.reads.borrow().checked.len(), MAX_HISTORY + 1);
    assert!(!history.reads.borrow().checked.contains_key(&deferred));

    // Even if the release appears before the second pass, this operation keeps its first result.
    publish_sdk(&missing, "26.1");
    let compare = |history, source: &Base, bundle: &crate::native_mods::Bundle| {
        let fit = LocalFit::new(
            target.clone(),
            Some(sdk.index.content_api.clone()),
            Some(sdk.clone()),
            source.clone(),
        )
        .with_history(history);
        fit.online.replace(Some(source.clone()));
        let package = native::Bundle {
            manifest: bundle.manifest.clone(),
            files: ["Cargo.toml", uses::USES_FILE]
                .into_iter()
                .map(|name| (name.to_owned(), fs::read(bundle.dir.join(name)).unwrap()))
                .collect(),
        };
        fit.compare(package, &stop).unwrap().unwrap()
    };
    assert!(matches!(
        compare(history.clone(), &base, &missed),
        Verdict::NoList { .. }
    ));
    assert!(matches!(
        compare(history.clone(), &online, &over_limit),
        Verdict::NoList { .. }
    ));
    assert!(matches!(
        compare(history.clone(), &online, &current),
        Verdict::Fits { .. }
    ));
    assert!(matches!(
        compare(new_history(), &base, &missed),
        Verdict::Fits { .. }
    ));
    assert!(matches!(
        compare(history.clone(), &base, &over_limit),
        Verdict::Fits { .. }
    ));
    let stopped = || Err("stopped".to_owned());
    assert_eq!(
        judge_all_with_history(&projects, &sdk, &online, true, &history, &stopped),
        Err(Refusal::Cancelled)
    );
}

impl LocalFit {
    /// Game code the test builds have, of the hash their API has.
    pub(crate) const TEST_GAME_CODE: &str = "game:fn:game::tick";

    /// A signed SDK kept on disk, with no release server available while browsing.
    pub(crate) fn for_registry_test(dir: &Path, commit: &str, hash: &str) -> Self {
        Self::registry_sdk(dir, commit, hash, None)
    }

    pub(crate) fn registry_sdk(
        dir: &Path,
        commit: &str,
        hash: &str,
        archive: Option<&[u8]>,
    ) -> Self {
        Self::published(dir, commit, hash, archive, true)
    }

    /// A build whose SDK is published and not `kept` here yet.
    pub(crate) fn published(
        dir: &Path,
        commit: &str,
        hash: &str,
        archive: Option<&[u8]>,
        kept: bool,
    ) -> Self {
        Self::published_for_game(dir, commit, hash, archive, kept, sdk::GAME)
    }

    pub(crate) fn published_for_game(
        dir: &Path,
        commit: &str,
        hash: &str,
        archive: Option<&[u8]>,
        kept: bool,
        minecraft: &str,
    ) -> Self {
        let surface = serde_json::json!({
            "schema": mod_surface::SCHEMA, "hash": "test",
            "functions": [{"id":"fn:give", "hash":hash, "signature":"fn give()", "wasm":true}],
            "hooks": [{
                "id": "hook:player_logged_in", "hash": "test-hook", "version": 2,
                "side": "server", "contract": "listen", "arguments": [],
            }],
        })
        .to_string();
        let mut assets = vec![("surface.json", surface.as_bytes())];
        if let Some(bytes) = archive {
            assets.push((ARCHIVE, bytes));
        }
        let mut metadata = index_of(&assets, rust_toolchain::VERSION);
        metadata.build.commit = commit.into();
        metadata.build.game = minecraft.into();
        let key = SigningKey::generate().unwrap().0;
        let mut base = Base::test_base(dir.join("server"));
        base.keys.push(key.public());
        base.kept_keys.push(key.public());
        let release = tag(commit);
        publish(
            &dir.join("server"),
            &release,
            &release,
            &key,
            metadata.to_json().as_bytes(),
            &assets,
        );
        let game = std::cell::OnceCell::new();
        if archive.is_none() {
            let code = BTreeMap::from([(Self::TEST_GAME_CODE.to_owned(), hash.to_owned())]);
            game.set(Some(std::rc::Rc::new(code))).unwrap();
        }
        if !kept {
            let mut fit = Self::new(
                commit.to_owned(),
                Some(metadata.content_api),
                None,
                base.clone(),
            );
            fit.game = game;
            fit.online.replace(Some(base));
            return fit;
        }
        // Every publication above has a new signing key, even for an unchanged index.
        let sdk = fetched(
            &base,
            commit,
            dir.join("kept").join(commit),
            IndexUse::Build,
        )
        .unwrap();
        fs::write(sdk.dir.join("surface.json"), surface).unwrap();
        if archive.is_some() {
            game_fingerprints(&sdk, &base, &|| Ok(())).unwrap();
        }
        let mut fit = Self::new(
            commit.to_owned(),
            Some(metadata.content_api),
            Some(sdk),
            base,
        );
        fit.game = game;
        fit
    }
}

struct Fixture {
    scratch: tempfile::TempDir,
    key: SigningKey,
}

impl Fixture {
    fn new() -> Self {
        Self {
            scratch: tempfile::tempdir().unwrap(),
            key: SigningKey::generate().unwrap().0,
        }
    }

    fn base(&self) -> Base {
        Base {
            from: Source::Folder(self.scratch.path().join("base")),
            keys: self.keys().to_vec(),
            kept_keys: self.keys().to_vec(),
            listed: Vec::new(),
        }
    }

    fn kept(&self) -> PathBuf {
        self.scratch.path().join("sdk")
    }

    fn prebuilt(&self) -> PathBuf {
        self.scratch.path().join("prebuilt")
    }

    fn fetch_client(&self, base: &Base) -> Result<Package, Refusal> {
        let sdk = index_in(&self.kept(), base, COMMIT)?;
        slices_in(
            &self.prebuilt(),
            &sdk,
            base,
            Route::Api,
            TRIPLE,
            Side::Client,
            &|_| {},
            &|| Ok(()),
        )
    }

    fn keys(&self) -> [PublicKey; 1] {
        [self.key.public()]
    }

    fn sdk_with_build_data(&self, archive: &[u8]) -> Sdk {
        let sdk = self.sdk(&[(ARCHIVE, archive)]).unwrap();
        let folder = self.scratch.path().join("base").join(tag(COMMIT));
        fs::write(folder.join(ARCHIVE), archive).unwrap();
        sdk
    }

    /// Publishes build [`COMMIT`]'s SDK with a runtime and an api slice and an index listing
    /// `listed` too, then reads its index.
    fn sdk(&self, listed: &[(&str, &[u8])]) -> Result<Sdk, Refusal> {
        let (runtime, api) = (runtime(), api());
        let mut files: Vec<(&str, &[u8])> = vec![(runtime.as_str(), SLICE), (api.as_str(), SLICE)];
        let index = index_of(
            &[files.clone(), listed.to_vec()].concat(),
            rust_toolchain::VERSION,
        )
        .to_json();
        files.retain(|(name, _)| !listed.iter().any(|(other, _)| other == name));
        let tag = tag(COMMIT);
        let base = self.scratch.path().join("base");
        publish(&base, &tag, &tag, &self.key, index.as_bytes(), &files);
        index_in(&self.kept(), &self.base(), COMMIT)
    }
}

/// A base of list bases `template` under a current list holding `fixture`'s keys (no pins):
/// served on the loopback in tests.
fn served(fixture: &Fixture, template: String) -> Base {
    Base {
        from: Source::Listed(vec![template]),
        ..fixture.base()
    }
}

#[test]
fn a_base_is_a_url_or_a_folder() {
    let listed = Source::Listed(vec!["https://dl.example/{tag}/{file}".to_owned()]);
    assert_eq!(Source::parse(None, listed.clone()), listed);
    assert_eq!(Source::parse(Some("".into()), listed.clone()), listed);
    assert_eq!(
        Source::parse(Some("https://mirror.example/sdk/".into()), listed.clone()),
        Source::Url("https://mirror.example/sdk/{tag}/{file}".into())
    );
    assert_eq!(
        Source::parse(Some("http://localhost:8000".into()), listed.clone()),
        Source::Url("http://localhost:8000/{tag}/{file}".into())
    );
    assert_eq!(
        Source::parse(Some("/media/usb/horizon-sdk".into()), listed),
        Source::Folder("/media/usb/horizon-sdk".into())
    );
}

#[test]
fn a_signed_index_is_read_kept_and_used_offline() {
    let fixture = Fixture::new();
    let sdk = fixture.sdk(&[]).unwrap();
    assert_eq!(sdk.commit(), COMMIT);
    assert_eq!(sdk.shown(), "the Nov 13 update");
    assert!(fixture.kept().join(COMMIT).join(INDEX).is_file());
    // With nothing at the base any more, the kept index serves.
    fs::remove_dir_all(fixture.scratch.path().join("base")).unwrap();
    let again = index_in(&fixture.kept(), &fixture.base(), COMMIT).unwrap();
    assert_eq!(again.index, sdk.index);
    // A build id that is not one is refused before any path is made of it.
    assert!(matches!(
        index_in(&fixture.kept(), &fixture.base(), "../x"),
        Err(Refusal::Refused { .. })
    ));
}

#[test]
fn an_index_is_refused_by_name_when_its_signature_or_contents_do_not_hold() {
    let fixture = Fixture::new();
    let base = fixture.scratch.path().join("base");
    let tag = tag(COMMIT);
    let read = || index_in(&fixture.kept(), &fixture.base(), COMMIT);
    // No index at all: no SDK for that build.
    assert_eq!(
        read().unwrap_err(),
        Refusal::NoSdk {
            build: "your Horizon version".into()
        }
    );
    let good = index_of(&[], rust_toolchain::VERSION).to_json();
    // Signed for a game release's tag, not this SDK's: refused.
    publish(
        &base,
        &tag,
        "v2099.01.01",
        &fixture.key,
        good.as_bytes(),
        &[],
    );
    assert!(matches!(read(), Err(Refusal::Unsigned { .. })));
    // Signed, but another index than the signed one is served.
    publish(&base, &tag, &tag, &fixture.key, good.as_bytes(), &[]);
    fs::write(
        base.join(&tag).join(INDEX),
        good.replace("2026-11-13", "2026-11-14"),
    )
    .unwrap();
    assert!(matches!(read(), Err(Refusal::Unsigned { .. })));
    // By a key the launcher doesn't trust.
    let stranger = SigningKey::generate().unwrap().0;
    publish(&base, &tag, &tag, &stranger, good.as_bytes(), &[]);
    assert!(matches!(read(), Err(Refusal::Unsigned { .. })));
    // A newer layout, or a newer Rust, needs a newer launcher; an older Rust, a newer game.
    let mut newer = index_of(&[], rust_toolchain::VERSION);
    newer.package_format += 1;
    publish(
        &base,
        &tag,
        &tag,
        &fixture.key,
        newer.to_json().as_bytes(),
        &[],
    );
    assert!(matches!(read(), Err(Refusal::UpdateLauncher { .. })));
    let newer_rust = index_of(&[], "999.0.0").to_json();
    publish(&base, &tag, &tag, &fixture.key, newer_rust.as_bytes(), &[]);
    assert!(matches!(read(), Err(Refusal::UpdateLauncher { .. })));
    let older_rust = index_of(&[], "1.0.0").to_json();
    publish(&base, &tag, &tag, &fixture.key, older_rust.as_bytes(), &[]);
    assert_eq!(
        read().unwrap_err(),
        Refusal::OlderRust {
            build: "the Nov 13 update".into(),
            rust: "1.0.0".into()
        }
    );
    // Nothing refused was kept.
    assert!(!fixture.kept().join(COMMIT).join(INDEX).exists());
}
#[test]
fn unknown_asset_kind_asks_for_a_newer_launcher() {
    let fixture = Fixture::new();
    let base = fixture.scratch.path().join("base");
    let tag = tag(COMMIT);
    let read = || index_in(&fixture.kept(), &fixture.base(), COMMIT);

    // A good index with runtime and api.
    let good = index_of(
        &[(runtime().as_str(), SLICE), (api().as_str(), SLICE)],
        rust_toolchain::VERSION,
    )
    .to_json();
    publish(
        &base,
        &tag,
        &tag,
        &fixture.key,
        good.as_bytes(),
        &[(runtime().as_str(), SLICE), (api().as_str(), SLICE)],
    );

    // An index with an unknown asset kind: the launcher reads it, skips the unknown kind,
    // and surfaces UpdateLauncher when that asset is looked up.
    let mut value = serde_json::from_str::<serde_json::Value>(&good).unwrap();
    value["assets"]["gizmo.json"] = serde_json::json!({
        "sha256": "ab".repeat(16),
        "size": 100,
        "kind": "gizmo",
        "codec": "none",
    });
    let mutated = serde_json::to_vec(&value).unwrap();
    publish(
        &base,
        &tag,
        &tag,
        &fixture.key,
        &mutated,
        &[(runtime().as_str(), SLICE), (api().as_str(), SLICE)],
    );

    // The index reads (gizmo.json is skipped as unknown kind), but looking it up refuses
    // with UpdateLauncher.
    let sdk = read().unwrap();
    let refusal = agrees(&sdk, &fixture.base(), "gizmo.json").unwrap_err();
    assert!(
        matches!(refusal, Refusal::UpdateLauncher { .. }),
        "expected UpdateLauncher, got {refusal:?}"
    );
    let text = refusal.to_string();
    assert!(
        text.contains("need a newer launcher"),
        "text should say update the launcher: {text}"
    );
    assert!(
        text.contains("unknown asset kind"),
        "text should name the unknown kind: {text}"
    );
}

#[test]
fn unknown_codec_asks_for_a_newer_launcher() {
    let fixture = Fixture::new();
    let base = fixture.scratch.path().join("base");
    let tag = tag(COMMIT);
    let read = || index_in(&fixture.kept(), &fixture.base(), COMMIT);

    // A good index with runtime and api.
    let good = index_of(
        &[(runtime().as_str(), SLICE), (api().as_str(), SLICE)],
        rust_toolchain::VERSION,
    )
    .to_json();
    publish(
        &base,
        &tag,
        &tag,
        &fixture.key,
        good.as_bytes(),
        &[(runtime().as_str(), SLICE), (api().as_str(), SLICE)],
    );

    // An index with an unknown codec on a known kind (runtime): the launcher reads it, and
    // refuses with UpdateLauncher when that asset is looked up.
    let mut value = serde_json::from_str::<serde_json::Value>(&good).unwrap();
    let runtime_name = runtime();
    value["assets"][runtime_name]["codec"] = serde_json::json!("zstd");
    let mutated = serde_json::to_vec(&value).unwrap();
    publish(
        &base,
        &tag,
        &tag,
        &fixture.key,
        &mutated,
        &[(runtime().as_str(), SLICE), (api().as_str(), SLICE)],
    );

    let sdk = read().unwrap();
    let refusal = agrees(&sdk, &fixture.base(), &runtime()).unwrap_err();
    assert!(
        matches!(refusal, Refusal::UpdateLauncher { .. }),
        "expected UpdateLauncher, got {refusal:?}"
    );
    let text = refusal.to_string();
    assert!(
        text.contains("need a newer launcher"),
        "text should say update the launcher: {text}"
    );
    assert!(
        text.contains("unknown codec"),
        "text should name the unknown codec: {text}"
    );

    // Build data listed in an unknown form is not the same as a release without build data.
    let mut sdk = sdk;
    let why = sdk::Refusal::Codec {
        asset: ARCHIVE.into(),
        codec: "zstd".into(),
    };
    sdk.index.skipped_assets.insert(ARCHIVE.into(), why);
    let refusal = game_fingerprints(&sdk, &fixture.base(), &|| Ok(())).unwrap_err();
    assert!(
        matches!(refusal, Refusal::UpdateLauncher { .. }),
        "expected UpdateLauncher, got {refusal:?}"
    );
}

/// A stop during a slice's download ends the fetch as cancelled, its words the build's own, with
/// the download removed and nothing stamped (#19300).
#[test]
fn a_stopped_download_ends_as_cancelled_and_keeps_nothing() {
    use std::io::Write;
    let fixture = Fixture::new();
    let sdk = fixture.sdk(&[]).unwrap();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = served(
        &fixture,
        format!("http://{}/{{tag}}/{{file}}", listener.local_addr().unwrap()),
    );
    std::thread::spawn(move || {
        while let Ok((mut stream, _)) = listener.accept() {
            let _ = stream.read(&mut [0; 4096]);
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                SLICE.len()
            );
            let _ = stream.write_all(SLICE);
        }
    });
    let prebuilt = fixture.scratch.path().join("prebuilt");
    let unit = prebuilt.join(format!("{COMMIT}-{TRIPLE}"));
    let downloaded = || {
        fs::read_dir(&unit)
            .into_iter()
            .flatten()
            .flatten()
            .any(|entry| entry.file_name().to_string_lossy().ends_with(".download"))
    };
    // The player stops the build the moment the first slice has arrived.
    let stop = || match downloaded() {
        true => Err(super::super::CANCELLED.to_string()),
        false => Ok(()),
    };
    let refusal = slices_in(
        &prebuilt,
        &sdk,
        &base,
        Route::Api,
        TRIPLE,
        Side::Client,
        &|_| {},
        &stop,
    )
    .unwrap_err();
    assert_eq!(refusal, Refusal::Cancelled);
    assert_eq!(refusal.to_string(), super::super::CANCELLED);
    assert!(!downloaded());
    let package = Package::at(&unit);
    for slice in [&package.runtime, &package.api] {
        assert!(!stamp_path(slice).exists());
    }
}

/// A slice request that fails while Stop is pending ends as cancelled, not as the server's
/// answer (#19300).
#[test]
fn a_failed_request_while_stopping_ends_as_cancelled() {
    use std::io::Write;
    let fixture = Fixture::new();
    let sdk = fixture.sdk(&[]).unwrap();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = served(
        &fixture,
        format!("http://{}/{{tag}}/{{file}}", listener.local_addr().unwrap()),
    );
    std::thread::spawn(move || {
        while let Ok((mut stream, _)) = listener.accept() {
            let _ = stream.read(&mut [0; 4096]);
            let _ = write!(
                stream,
                "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
        }
    });
    let asked = std::cell::Cell::new(0);
    // Stop is pressed once the request is under way.
    let stop = || {
        asked.set(asked.get() + 1);
        match asked.get() > 1 {
            true => Err(super::super::CANCELLED.to_string()),
            false => Ok(()),
        }
    };
    let refusal = slices_in(
        &fixture.scratch.path().join("prebuilt"),
        &sdk,
        &base,
        Route::Api,
        TRIPLE,
        Side::Client,
        &|_| {},
        &stop,
    )
    .unwrap_err();
    assert_eq!(refusal, Refusal::Cancelled);
}

#[test]
fn missing_slices_for_unpublished_hosts_and_sides_report_an_unsupported_host() {
    let fixture = Fixture::new();
    let sdk = fixture.sdk(&[]).unwrap();
    for (triple, side) in [
        ("x86_64-apple-darwin", Side::Server),
        ("aarch64-pc-windows-gnullvm", Side::Client),
        ("aarch64-pc-windows-gnullvm", Side::Server),
        ("aarch64-apple-darwin", Side::Server),
    ] {
        let refusal = slices_in(
            &fixture.scratch.path().join("prebuilt"),
            &sdk,
            &fixture.base(),
            Route::Api,
            triple,
            side,
            &|_| {},
            &|| Ok(()),
        )
        .unwrap_err();
        assert_eq!(refusal, Refusal::Host, "{triple} {side:?}");
    }
}

#[test]
fn missing_intel_mac_client_slices_report_an_incomplete_sdk() {
    let fixture = Fixture::new();
    let sdk = fixture.sdk(&[]).unwrap();
    let refusal = slices_in(
        &fixture.scratch.path().join("prebuilt"),
        &sdk,
        &fixture.base(),
        Route::Engine,
        "x86_64-apple-darwin",
        Side::Client,
        &|_| {},
        &|| Ok(()),
    )
    .unwrap_err();
    let Refusal::Refused { why, .. } = refusal else {
        panic!("expected a refusal naming the missing slices, got {refusal:?}");
    };
    for kind in ["runtime", "api", "engine"] {
        assert!(
            why.contains(&format!("{kind}-x86_64-apple-darwin.tar.xz")),
            "{why}"
        );
    }
}

#[test]
fn missing_windows_server_slices_name_the_build_and_archives() {
    let fixture = Fixture::new();
    let mut sdk = fixture.sdk(&[]).unwrap();
    for (nightly, expected_build) in [
        (Some("nightly-2026-11-13"), "the Nov 13 update"),
        (Some("your Horizon version"), "your Horizon version"),
        (None, "your Horizon version"),
    ] {
        sdk.index.build.nightly = nightly.map(str::to_owned);
        let refusal = slices_in(
            &fixture.scratch.path().join("prebuilt"),
            &sdk,
            &fixture.base(),
            Route::Engine,
            "x86_64-pc-windows-gnu",
            Side::Server,
            &|_| {},
            &|| Ok(()),
        )
        .unwrap_err();
        let Refusal::Refused { build, why } = refusal else {
            panic!("expected a refusal naming the missing slices, got {refusal:?}");
        };
        assert_eq!(build, expected_build);
        assert_eq!(why.contains(COMMIT), nightly.is_none(), "{why}");
        for kind in ["runtime", "api", "engine"] {
            assert!(
                why.contains(&format!("{kind}-x86_64-pc-windows-gnu-server.tar.xz")),
                "{why}"
            );
        }
    }
}

#[test]
fn a_complete_windows_server_sdk_supplies_all_engine_route_slices() {
    let fixture = Fixture::new();
    let names = [Kind::Runtime, Kind::Api, Kind::Engine]
        .map(|kind| Asset::name(kind, "x86_64-pc-windows-gnu", Side::Server));
    let files = names.each_ref().map(|name| (name.as_str(), SLICE));
    let index = index_of(&files, rust_toolchain::VERSION).to_json();
    let tag = tag(COMMIT);
    publish(
        &fixture.scratch.path().join("base"),
        &tag,
        &tag,
        &fixture.key,
        index.as_bytes(),
        &files,
    );
    let sdk = index_in(&fixture.kept(), &fixture.base(), COMMIT).unwrap();
    let package = slices_in(
        &fixture.scratch.path().join("prebuilt"),
        &sdk,
        &fixture.base(),
        Route::Engine,
        "x86_64-pc-windows-gnu",
        Side::Server,
        &|_| {},
        &|| Ok(()),
    )
    .unwrap();
    for slice in [&package.runtime, &package.api, &package.engine] {
        assert_eq!(fs::read(slice.join("deps/a.rmeta")).unwrap().len(), 8);
        assert!(stamp_path(slice).is_file());
    }
}

#[test]
fn the_api_route_fetches_its_two_slices_only_and_reuses_them_on_their_stamps() {
    let fixture = Fixture::new();
    // The engine slice is listed but not published: the API route never asks for it.
    let engine = engine();
    let sdk = fixture
        .sdk(&[(engine.as_str(), &b"never read"[..])])
        .unwrap();
    let prebuilt = fixture.scratch.path().join("prebuilt");
    let heard = std::cell::RefCell::new(Vec::new());
    let package = slices_in(
        &prebuilt,
        &sdk,
        &fixture.base(),
        Route::Api,
        TRIPLE,
        Side::Client,
        &|fetched| heard.borrow_mut().push(fetched),
        &|| Ok(()),
    )
    .unwrap();
    assert_eq!(
        package,
        Package::at(&prebuilt.join(format!("{COMMIT}-{TRIPLE}")))
    );
    for slice in [&package.runtime, &package.api] {
        assert_eq!(fs::read(slice.join("deps/a.rmeta")).unwrap().len(), 8);
        assert!(stamp_path(slice).is_file());
    }
    assert!(!package.engine.exists());
    let total = 2 * SLICE.len() as u64;
    assert_eq!(heard.borrow().first(), Some(&Fetched { done: 0, total }));
    assert_eq!(heard.borrow().last(), Some(&Fetched { done: total, total }));
    // The engine route needs the slice the base doesn't have: refused by name.
    let refused = slices_in(
        &prebuilt,
        &sdk,
        &fixture.base(),
        Route::Engine,
        TRIPLE,
        Side::Client,
        &|_| {},
        &|| Ok(()),
    )
    .unwrap_err();
    assert!(refused.to_string().contains(&engine), "{refused}");
    // Kept slices are used again on their stamps alone, with nothing at the base.
    fs::remove_dir_all(fixture.scratch.path().join("base")).unwrap();
    heard.borrow_mut().clear();
    let again = slices_in(
        &prebuilt,
        &sdk,
        &fixture.base(),
        Route::Api,
        TRIPLE,
        Side::Client,
        &|fetched| heard.borrow_mut().push(fetched),
        &|| Ok(()),
    )
    .unwrap();
    assert_eq!(again, package);
    assert_eq!(*heard.borrow(), [Fetched { done: 0, total: 0 }]);
    // A file whose size changed, or a file that was added, fails the stamp: fetched again
    // (and here refused, the base being gone).
    let changes: [fn(&Path); 2] = [
        |slice| fs::write(slice.join("deps/a.rmeta"), b"longer than eight").unwrap(),
        |slice| fs::write(slice.join("deps/extra.rmeta"), b"").unwrap(),
    ];
    for change in changes {
        let fresh = slices_in(
            &prebuilt,
            &sdk,
            &fixture.base(),
            Route::Api,
            TRIPLE,
            Side::Client,
            &|_| {},
            &|| Ok(()),
        );
        assert!(fresh.is_ok());
        change(&package.api);
        let stale = slices_in(
            &prebuilt,
            &sdk,
            &fixture.base(),
            Route::Api,
            TRIPLE,
            Side::Client,
            &|_| {},
            &|| Ok(()),
        );
        assert!(matches!(stale, Err(Refusal::Refused { .. })), "{stale:?}");
        // What failed its stamp is gone, never used half-checked.
        assert!(!package.api.exists());
        // Put it back for the next change.
        fs::create_dir_all(package.api.join("deps")).unwrap();
        fs::copy(
            package.runtime.join("deps/a.rmeta"),
            package.api.join("deps/a.rmeta"),
        )
        .unwrap();
        fs::copy(stamp_path(&package.runtime), stamp_path(&package.api)).unwrap();
        let stamp = fs::read_to_string(stamp_path(&package.api)).unwrap();
        fs::write(stamp_path(&package.api), stamp.replace(&runtime(), &api())).unwrap();
    }
}

/// #19294: a build's Stop ends its wait for another fetch unpacking the same folder, and the
/// folder is left to that fetch.
#[test]
fn stop_ends_a_wait_for_another_fetch_of_the_same_folder() {
    let fixture = Fixture::new();
    let sdk = fixture.sdk(&[]).unwrap();
    let package = Package::at(
        &fixture
            .scratch
            .path()
            .join("prebuilt")
            .join(format!("{COMMIT}-{TRIPLE}")),
    );
    fs::create_dir_all(package.runtime.parent().unwrap()).unwrap();
    let mut lock = package.runtime.as_os_str().to_owned();
    lock.push(".fetch.lock");
    let other = crate::native_cache::waited(&PathBuf::from(lock), &|| false)
        .unwrap()
        .unwrap();
    let (sent, got) = std::sync::mpsc::channel();
    let (base, into) = (fixture.base(), package.runtime.clone());
    std::thread::spawn(move || {
        let mut fetched = Fetched::default();
        // Stop comes only once the fetch waits for the lock: the folder base needs no download,
        // so the fetch asks twice before (on starting, before unpacking), then while it waits.
        let asked = std::cell::Cell::new(0);
        let stop = || {
            asked.set(asked.get() + 1);
            match asked.get() > 2 {
                true => Err(super::super::CANCELLED.to_owned()),
                false => Ok(()),
            }
        };
        let stopped = fetch_into(
            &sdk,
            &base,
            &runtime(),
            &into,
            false,
            &mut fetched,
            &|_| {},
            &stop,
        );
        let _ = sent.send((stopped, asked.get()));
    });
    // Bounded: a wait Stop can't end must fail this test, not hang it.
    let result = got.recv_timeout(std::time::Duration::from_secs(10));
    drop(other);
    let (result, asked) = result.expect("Stop ended the wait");
    assert!(asked > 2, "stopped before the wait, after {asked} asks");
    assert!(!package.runtime.exists());
    // The build ends with exactly the words the window shows as a cancel, not as a failure.
    assert_eq!(
        super::super::refused(result.unwrap_err()),
        super::super::CANCELLED
    );
}

#[cfg(unix)]
fn link_dir(from: &Path, to: &Path) {
    std::os::unix::fs::symlink(from, to).unwrap();
}
#[cfg(windows)]
fn link_dir(from: &Path, to: &Path) {
    let made = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(to.to_string_lossy().replace('/', "\\"))
        .arg(from.to_string_lossy().replace('/', "\\"))
        .output()
        .unwrap();
    assert!(
        made.status.success(),
        "{}",
        String::from_utf8_lossy(&made.stderr)
    );
}

/// #19294: a link (a junction on Windows) anywhere between the native root and the folder a
/// fetch works in is refused before anything is read or written through it.
#[test]
fn a_fetch_refuses_a_link_above_its_folder() {
    let _guard = super::super::tests::scratch_state();
    let fixture = Fixture::new();
    let sdk = fixture.sdk(&[]).unwrap();
    let prebuilt = super::super::root().join("prebuilt");
    let _ = fs::remove_dir_all(&prebuilt);
    fs::create_dir_all(prebuilt.parent().unwrap()).unwrap();
    let elsewhere = fixture.scratch.path().join("elsewhere");
    fs::create_dir(&elsewhere).unwrap();
    link_dir(&elsewhere, &prebuilt);
    let package = Package::at(&prebuilt.join(format!("{COMMIT}-{TRIPLE}")));
    let mut fetched = Fetched::default();
    let result = fetch_into(
        &sdk,
        &fixture.base(),
        &runtime(),
        &package.runtime,
        false,
        &mut fetched,
        &|_| {},
        &|| Ok(()),
    );
    let reached: Vec<_> = fs::read_dir(&elsewhere).unwrap().collect();
    #[cfg(windows)]
    fs::remove_dir(&prebuilt).unwrap();
    #[cfg(unix)]
    fs::remove_file(&prebuilt).unwrap();
    assert!(reached.is_empty(), "{reached:?}");
    assert!(matches!(&result, Err(Refusal::Cache(_))), "{result:?}");
}

/// #19294: a fetch hears only the Stop its caller passes, never a build's elsewhere in the
/// process: a check, or a test beside a stopped one, still fetches.
#[test]
fn a_fetch_hears_only_its_callers_stop() {
    let _guard = super::super::tests::scratch_state();
    let fixture = Fixture::new();
    let sdk = fixture.sdk(&[]).unwrap();
    let prebuilt = fixture.scratch.path().join("prebuilt");
    super::super::cancel();
    let package = slices_in(
        &prebuilt,
        &sdk,
        &fixture.base(),
        Route::Api,
        TRIPLE,
        Side::Client,
        &|_| {},
        &|| Ok(()),
    );
    super::super::arm_cancel();
    assert!(package.is_ok(), "{package:?}");
}

#[test]
fn a_stamp_from_another_index_is_not_trusted() {
    let fixture = Fixture::new();
    let sdk = fixture.sdk(&[]).unwrap();
    let prebuilt = fixture.scratch.path().join("prebuilt");
    let package = slices_in(
        &prebuilt,
        &sdk,
        &fixture.base(),
        Route::Api,
        TRIPLE,
        Side::Client,
        &|_| {},
        &|| Ok(()),
    )
    .unwrap();
    let other = Sdk {
        sha256: "0".repeat(64),
        ..sdk.clone()
    };
    assert!(stamp_holds(&sdk, &runtime(), &package.runtime));
    assert!(!stamp_holds(&other, &runtime(), &package.runtime));
    assert!(!stamp_holds(&sdk, &api(), &package.runtime));
}

#[test]
fn a_superseded_nightly_uses_its_archived_signed_index() {
    let fixture = Fixture::new();
    let base = fixture.scratch.path().join("base");
    let kept = fixture.scratch.path().join("versions");
    let version = "nightly-2026-11-18-0123456";
    let replacement = "nightly-2026-11-18-abcdef0";
    let archive = format!("mod-index-{version}");
    let index = index_of(&[], rust_toolchain::VERSION).to_json();
    for tag in ["nightly", "nightly-2026-11-18", &archive] {
        publish(&base, tag, replacement, &fixture.key, index.as_bytes(), &[]);
    }
    let read = || build_of_in(&kept, version, &fixture.base());
    assert!(matches!(read(), Err(Refusal::Unsigned { .. })));
    assert!(!kept.join(version).exists());

    publish(
        &base,
        &archive,
        version,
        &fixture.key,
        index.as_bytes(),
        &[],
    );
    assert_eq!(read().unwrap(), COMMIT);
    fs::remove_dir_all(base).unwrap();
    assert_eq!(read().unwrap(), COMMIT);
}

#[test]
fn a_game_release_names_its_build_through_its_signed_index() {
    let fixture = Fixture::new();
    let base = fixture.scratch.path().join("base");
    let kept = fixture.scratch.path().join("versions");
    let index = index_of(&[], rust_toolchain::VERSION).to_json();
    let version = "nightly-2026-11-13-0123456";
    // A Nightly: its dated release, signed for its own version.
    publish(
        &base,
        "nightly-2026-11-13",
        version,
        &fixture.key,
        index.as_bytes(),
        &[],
    );
    let read = |version: &str| build_of_in(&kept, version, &fixture.base());
    assert_eq!(read(version).unwrap(), COMMIT);
    assert_eq!(fs::read_to_string(kept.join(version)).unwrap(), COMMIT);
    // Kept: known offline.
    fs::remove_dir_all(&base).unwrap();
    assert_eq!(read(version).unwrap(), COMMIT);
    // The Nightly being served, under `nightly`: read there, signed for its own version.
    let current = "nightly-2026-11-14-0123456";
    publish(
        &base,
        horizon_release_sign::NIGHTLY,
        current,
        &fixture.key,
        index.as_bytes(),
        &[],
    );
    assert_eq!(read(current).unwrap(), COMMIT);
    // `nightly` serving another version doesn't pass for this one; its dated tag is read next.
    let older = "nightly-2026-11-12-0123456";
    assert!(matches!(read(older), Err(Refusal::NoSdk { .. })));
    publish(
        &base,
        "nightly-2026-11-12",
        older,
        &fixture.key,
        index.as_bytes(),
        &[],
    );
    assert_eq!(read(older).unwrap(), COMMIT);
    // A Nightly whose index names another commit than its version: refused.
    let other = "nightly-2026-11-13-abcdef0";
    publish(
        &base,
        "nightly-2026-11-13",
        other,
        &fixture.key,
        index.as_bytes(),
        &[],
    );
    assert!(matches!(read(other), Err(Refusal::Refused { .. })));
    // A snapshot, installed by its tag: read there, signed for its own version on its channel.
    let snapshot = "snapshot-2026-11-13-0123456";
    publish(
        &base,
        snapshot,
        snapshot,
        &fixture.key,
        index.as_bytes(),
        &[],
    );
    assert_eq!(read(snapshot).unwrap(), COMMIT);
    // A snapshot is never read as a Nightly: a snapshot's index and signature served under the
    // Nightly's tags, for a Nightly version of the same date and commit, are refused.
    let as_nightly = "nightly-2026-11-15-0123456";
    for tag in [horizon_release_sign::NIGHTLY, "nightly-2026-11-15"] {
        publish(
            &base,
            tag,
            &snapshot.replace("13", "15"),
            &fixture.key,
            index.as_bytes(),
            &[],
        );
    }
    assert!(matches!(read(as_nightly), Err(Refusal::Unsigned { .. })));
    // A version of neither channel's full form, its own tag holding a validly signed index:
    // no build id (a channel's tag never reads as a release).
    for version in [
        "snapshot-2026-11-16",
        "nightly-2026-11-16",
        "snapshot",
        "snapshot-2026-11-16-XYZ1234",
    ] {
        publish(&base, version, version, &fixture.key, index.as_bytes(), &[]);
        assert!(read(version).is_err(), "{version}");
        assert!(!kept.join(version).exists(), "{version}");
    }
    // A release, signed for its tag; one signed for another tag is refused.
    publish(
        &base,
        "v2099.01.01",
        "v2099.01.01",
        &fixture.key,
        index.as_bytes(),
        &[],
    );
    assert_eq!(read("v2099.01.01").unwrap(), COMMIT);
    publish(
        &base,
        "v2099.01.02",
        "v2099.01.01",
        &fixture.key,
        index.as_bytes(),
        &[],
    );
    assert!(matches!(read("v2099.01.02"), Err(Refusal::Unsigned { .. })));
    // A release with no index has no SDK; a version that is not a plain name is never a path.
    fs::create_dir_all(base.join("v2099.01.03")).unwrap();
    assert!(matches!(read("v2099.01.03"), Err(Refusal::NoSdk { .. })));
    assert!(matches!(
        read("../v2099.01.01"),
        Err(Refusal::Refused { .. })
    ));
}

#[test]
fn rust_versions_compare_by_number() {
    use std::cmp::Ordering::*;
    assert_eq!(compare_versions("1.95.0", "1.95.0"), Some(Equal));
    assert_eq!(compare_versions("1.100.0", "1.95.0"), Some(Greater));
    assert_eq!(compare_versions("1.9.0", "1.95.0"), Some(Less));
    assert_eq!(compare_versions("1.95.0-beta", "1.95.0"), None);
}

#[test]
fn sizes_and_builds_read_plainly() {
    assert_eq!(megabytes(71_000_000), "71 MB");
    assert_eq!(megabytes(1), "1 MB");
    // A build with no name here is never shown as its commit.
    assert_eq!(shown(COMMIT, None), "your Horizon version");
    // A pin from a mod's manifest is cut only where a character ends.
    assert_eq!(shown("ééééé", None), "ééééé");
}

#[test]
fn a_refusal_offers_the_way_on_its_text_promises() {
    let build = || "nightly-2026-11-13".to_owned();
    let way = |refusal: Refusal| way_on(&format!("{refusal}"));
    assert_eq!(
        way(Refusal::NoSdk { build: build() }),
        Some(WayOn::OtherBuild)
    );
    assert_eq!(
        way(Refusal::OlderRust {
            build: build(),
            rust: "1.80.0".into()
        }),
        Some(WayOn::OtherBuild)
    );
    assert_eq!(
        way(Refusal::Unsigned {
            build: build(),
            why: "checksum mismatch".into()
        }),
        Some(WayOn::Report)
    );
    for bytes in [None, Some(212_000_000)] {
        assert_eq!(
            way(Refusal::Offline {
                build: build(),
                bytes,
                why: None,
            }),
            Some(WayOn::Retry)
        );
    }
    assert_eq!(way(Refusal::Host), None);
}

/// An SDK's checksums must be signed by the current roles' release keys: not the launcher keys,
/// not the root, and nothing at all before there are roles. (Tests run without the debug key.)
/// Roles whose list is missing, superseded or damaged still hold them.
#[test]
fn sdk_checksums_need_the_current_release_keys() {
    let keys = crate::dist::tests::Keys::new();
    let mut snapshot = keys.snapshot(serde_json::json!([]));
    assert_eq!(keys_from(Some(&snapshot)), [keys.releases.public()]);
    assert!(keys_from(None).is_empty());
    snapshot.releases = None;
    assert_eq!(keys_from(Some(&snapshot)), [keys.releases.public()]);
}

/// A superseded or damaged list leaves today's roles readable: what is kept is checked against
/// their release keys, with no list pins. Only before there are roles is it used as it is.
#[test]
fn kept_entries_follow_todays_roles_without_a_current_list() {
    use horizon_release_sign::dist::Record;
    let fixture = Fixture::new();
    let roles = crate::dist::tests::Keys::new();
    let base_dir = fixture.scratch.path().join("base");
    let kept = fixture.scratch.path().join("versions");
    let version = "nightly-2026-12-06-0123456";
    let index = index_of(&[], rust_toolchain::VERSION).to_json();
    publish(
        &base_dir,
        version,
        version,
        &roles.releases,
        index.as_bytes(),
        &[],
    );
    let signed_by = |keys: Vec<PublicKey>| Base {
        keys,
        ..fixture.base()
    };
    // The reader under `lists`, reading from the fixture's folder (a `HORIZON_SDK_BASE` one).
    let read_in = |kept: &Path, lists: Result<crate::dist::Snapshot, String>| {
        let _held = super::super::Operation::with(lists);
        let base = reader();
        build_of_in(
            kept,
            version,
            &Base {
                from: fixture.base().from,
                ..base.clone()
            },
        )
        .map(|commit| (base, commit))
    };
    let superseded = || {
        let mut snapshot = roles.snapshot(serde_json::json!([]));
        snapshot.releases = Some(Record::Superseded { epoch: 0 });
        snapshot
    };
    // A superseded list authorises no new download, though today's keys signed it.
    let fresh = fixture.scratch.path().join("fresh");
    assert!(read_in(&fresh, Ok(superseded())).is_err());
    let ok = build_of_in(&kept, version, &signed_by(vec![roles.releases.public()]));
    assert_eq!(ok.unwrap(), COMMIT);
    fs::remove_dir_all(&base_dir).unwrap();
    let read_under = |snapshot| read_in(&kept, Ok(snapshot));
    let (base, commit) = read_under(superseded()).unwrap();
    assert!(base.listed.is_empty() && base.keys.is_empty());
    assert_eq!(commit, COMMIT);
    // Records that can't be read: nothing to check by, so nothing kept is used.
    assert!(read_in(&kept, Err("roles.json is damaged".into())).is_err());
    let mut damaged = roles.snapshot(serde_json::json!([]));
    damaged.releases = Some(Record::Damaged("test".into()));
    assert_eq!(read_under(damaged).unwrap().1, COMMIT);
    // Roles rotated since, the list superseded: not used from the cache.
    let mut rotated = crate::dist::tests::Keys::new().snapshot(serde_json::json!([]));
    rotated.releases = Some(Record::Superseded { epoch: 0 });
    assert!(read_under(rotated).is_err());
}

/// #26794: before any download host has answered there is nowhere to ask for a build's tools. That
/// reads as the connection's problem, with Try again, not as tools that aren't published. A list
/// that arrived and was refused says why instead.
#[test]
fn unreachable_downloads_are_not_tools_that_are_not_ready() {
    let fixture = Fixture::new();
    let mut lists = crate::dist::tests::Keys::new().snapshot(serde_json::json!([]));
    lists.releases = None;
    // The other list was refused: the releases list still never arrived.
    lists.refused = vec![(horizon_release_sign::dist::Kind::Registry, "too old".into())];
    let read = |lists: crate::dist::Snapshot| {
        let base = Base {
            from: Source::of_lists(&Ok(lists)),
            ..fixture.base()
        };
        let version = "nightly-2026-12-06-0123456";
        let build = build_of_in(&fixture.scratch.path().join("versions"), version, &base);
        let sdk = index_in(&fixture.kept(), &base, COMMIT);
        [build.unwrap_err(), sdk.unwrap_err()].map(|refusal| refusal.to_string())
    };
    for said in read(lists) {
        assert!(said.contains("download server can't be reached"), "{said}");
        assert_eq!(way_on(&said), Some(WayOn::Retry));
    }
    let mut lists = crate::dist::tests::Keys::new().snapshot(serde_json::json!([]));
    lists.releases = None;
    lists.refused = vec![(horizon_release_sign::dist::Kind::Releases, "too old".into())];
    for said in read(lists) {
        assert!(said.contains("too old"), "{said}");
    }
    // A host that answers with an error was reached, whatever the other one did.
    for status in [403, 451, 503] {
        let done = horizon_release_sign::dist_store::refresh(
            &fixture.scratch.path().join(format!("dist-{status}")),
            &horizon_release_sign::dist_store::Anchor::built_in(),
            &[
                "https://a.example/{tag}/{file}",
                "https://b.example/{tag}/{file}",
            ]
            .map(String::from),
            |url, _| match url.contains("a.example") {
                true => Err(format!("{url} answered {status}")),
                false => Err("No connection: timed out".into()),
            },
        );
        for said in read(done.unwrap().snapshot) {
            assert!(said.contains(&format!("answered {status}")), "{said}");
            assert!(!said.contains("can't be reached"), "{said}");
        }
    }
}

/// #32768: the saved registry list's own base has no releases list, and its 404 never stands in
/// for what became of the main address.
#[test]
fn a_registry_bases_404_never_hides_why_the_releases_list_is_missing() {
    use horizon_release_sign::dist_store::{refresh, Anchor};
    let fixture = Fixture::new();
    let keys = crate::dist::tests::Keys::new();
    let roles = keys.roles(1);
    let anchor = Anchor {
        root: keys.root(),
        chain: &[&roles],
    };
    let dir = fixture.scratch.path().join("dist");
    let main = ["https://dl.example/{tag}/{file}".to_owned()];
    let registry = keys.registry_at(1, 1, "https://dl.example/mods/{tag}/{file}");
    let saved = refresh(&dir, &anchor, &main, |url, _| {
        match url == "https://dl.example/dist/registry.json" {
            true => Ok(registry.clone()),
            false => Err(format!("{url} answered 404")),
        }
    });
    assert!(saved.unwrap().snapshot.registry().is_ok());
    for (why, way) in [
        ("No connection: timed out", Some(WayOn::Retry)),
        ("Download interrupted: timed out", Some(WayOn::Retry)),
        ("https://dl.example/dist/releases.json answered 403", None),
        ("https://dl.example/dist/releases.json answered 404", None),
    ] {
        let mut asked = Vec::new();
        let refreshed = refresh(&dir, &anchor, &main, |url, _| {
            asked.push(url.to_owned());
            Err(match url.contains("/mods/") {
                true => format!("{url} answered 404"),
                false => why.to_owned(),
            })
        });
        let lists = refreshed.unwrap().snapshot;
        let mods = "https://dl.example/mods/dist/releases.json".to_owned();
        assert!(asked.contains(&mods), "{asked:?}");
        let said = lists.releases().unwrap_err();
        assert!(said.contains(why) && !said.contains("/mods/"), "{said}");
        let base = Base {
            from: Source::of_lists(&Ok(lists)),
            ..fixture.base()
        };
        let build = index_in(&fixture.kept(), &base, COMMIT).unwrap_err();
        let said = build.to_string();
        assert!(said.contains(why) && !said.contains("/mods/"), "{said}");
        assert_eq!(way_on(&said), way, "{said}");
    }
}

/// A Nightly the lists offer is published under its full version only: its index is read there.
#[test]
fn a_listed_nightly_names_its_build_from_its_own_version() {
    let fixture = Fixture::new();
    let base = fixture.scratch.path().join("base");
    let kept = fixture.scratch.path().join("versions");
    let version = "nightly-2026-12-06-0123456";
    let index = index_of(&[], rust_toolchain::VERSION).to_json();
    let read = || build_of_in(&kept, version, &fixture.base());
    assert!(matches!(read(), Err(Refusal::NoSdk { .. })));
    publish(&base, version, version, &fixture.key, index.as_bytes(), &[]);
    assert_eq!(read().unwrap(), COMMIT);
}

/// The list's entry for `tag`, pinning `sdk.json` at `bytes`.
fn listed_tag(tag: &str, bytes: &[u8]) -> horizon_release_sign::dist::Tag {
    horizon_release_sign::dist::Tag {
        tag: tag.to_owned(),
        title: String::new(),
        sums: String::new(),
        files: vec![horizon_release_sign::dist::File {
            name: INDEX.to_owned(),
            sha256: sha256(bytes),
            size: bytes.len() as u64,
        }],
        minecraft: None,
    }
}

/// A kept index names a missing slice only while today's keys still vouch for it: under a
/// rotated release key it is fetched again and refused. Fully kept slices need no keys at all.
#[test]
fn a_kept_index_needs_the_current_keys_before_it_names_a_download() {
    let fixture = Fixture::new();
    fixture.sdk(&[]).unwrap();
    // Roles rotated since: their keys check what is kept as well as what is new.
    let rotated = vec![SigningKey::generate().unwrap().0.public()];
    let rotated = Base {
        keys: rotated.clone(),
        kept_keys: rotated,
        ..fixture.base()
    };
    assert!(matches!(
        fixture.fetch_client(&rotated),
        Err(Refusal::Unsigned { .. })
    ));
    fixture.fetch_client(&fixture.base()).unwrap();
    // Offline with no roles: the kept index and stamped slices serve.
    fs::remove_dir_all(fixture.scratch.path().join("base")).unwrap();
    let nothing = Base {
        keys: Vec::new(),
        ..fixture.base()
    };
    fixture.fetch_client(&nothing).unwrap();
}

/// An SDK the list names is taken at the list's pin, with no keys needed; another copy is refused.
#[test]
fn a_listed_sdk_is_read_at_the_lists_pin() {
    let fixture = Fixture::new();
    fixture.sdk(&[]).unwrap();
    let path = fixture.scratch.path().join("base").join(tag(COMMIT));
    let bytes = fs::read(path.join(INDEX)).unwrap();
    let kept = fixture.scratch.path().join("listed");
    let base = |pinned: &[u8]| Base {
        keys: Vec::new(),
        listed: vec![listed_tag(&tag(COMMIT), pinned)],
        ..fixture.base()
    };
    assert!(matches!(
        index_in(&kept, &base(b"another index"), COMMIT),
        Err(Refusal::Unsigned { .. })
    ));
    assert_eq!(
        index_in(&kept, &base(&bytes), COMMIT).unwrap().commit(),
        COMMIT
    );
}

/// A kept index the current list no longer pins (a republished SDK for the
/// same commit) is refreshed at the pin before anything builds on it; with
/// the pin unreachable, the kept index stands.
#[test]
fn a_kept_index_superseded_by_the_lists_pin_is_refreshed() {
    let fixture = Fixture::new();
    fixture.sdk(&[]).unwrap();
    let (runtime, api) = (runtime(), api());
    let index_b = index_of(
        &[(runtime.as_str(), SLICE), (api.as_str(), b"other slice")],
        rust_toolchain::VERSION,
    )
    .to_json();
    let tag = tag(COMMIT);
    publish(
        &fixture.scratch.path().join("base"),
        &tag,
        &tag,
        &fixture.key,
        index_b.as_bytes(),
        &[(runtime.as_str(), SLICE), (api.as_str(), b"other slice")],
    );
    let pinned_b = Base {
        keys: Vec::new(),
        listed: vec![listed_tag(&tag, index_b.as_bytes())],
        ..fixture.base()
    };
    let fresh = index_in(&fixture.kept(), &pinned_b, COMMIT).unwrap();
    assert_eq!(
        fresh.sha256(),
        sha256(index_b.as_bytes()),
        "the pinned index, not the kept one"
    );

    // The pin names bytes nobody serves: the kept (just refreshed) index stands.
    let unreachable = Base {
        from: Source::Folder(fixture.scratch.path().join("nowhere")),
        keys: Vec::new(),
        listed: vec![listed_tag(&tag, b"another index")],
        ..fixture.base()
    };
    let kept = index_in(&fixture.kept(), &unreachable, COMMIT).unwrap();
    assert_eq!(kept.sha256(), sha256(index_b.as_bytes()));
}

/// A game version the list names takes its index at the list's pin, with no signature beside it.
#[test]
fn a_listed_version_names_its_build_at_the_lists_pin() {
    let fixture = Fixture::new();
    let version = "nightly-2026-12-06-0123456";
    let index = index_of(&[], rust_toolchain::VERSION).to_json();
    let folder = fixture.scratch.path().join("base").join(version);
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join(INDEX), &index).unwrap();
    let kept = fixture.scratch.path().join("versions");
    let base = Base {
        keys: Vec::new(),
        listed: vec![listed_tag(version, index.as_bytes())],
        ..fixture.base()
    };
    assert_eq!(build_of_in(&kept, version, &base).unwrap(), COMMIT);
}

/// A wrong copy of an SDK's index or slice on one list base gives way to the next base.
#[test]
fn a_wrong_sdk_copy_falls_over_to_the_next_base() {
    let fixture = Fixture::new();
    fixture.sdk(&[]).unwrap();
    let tag = tag(COMMIT);
    let folder = fixture.scratch.path().join("base").join(&tag);
    let files = |wrong: bool| {
        let file = |entry: fs::DirEntry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let bytes = match wrong {
                true => b"wrong".to_vec(),
                false => fs::read(entry.path()).unwrap(),
            };
            (format!("{tag}/{name}"), bytes)
        };
        fs::read_dir(&folder).unwrap().flatten().map(file).collect()
    };
    let bases = [false, true].map(|right| crate::dist::tests::serve(files(!right)));
    let base = Base {
        from: Source::Listed(bases.to_vec()),
        ..fixture.base()
    };
    let sdk = index_in(&fixture.scratch.path().join("again"), &base, COMMIT).unwrap();
    slices_in(
        &fixture.scratch.path().join("prebuilt"),
        &sdk,
        &base,
        Route::Api,
        TRIPLE,
        Side::Client,
        &|_| {},
        &|| Ok(()),
    )
    .unwrap();
}

/// A version the list names is read only at its pin: with that index gone from every host, an
/// index signed for the same version elsewhere is not taken instead.
#[test]
fn a_listed_version_whose_pinned_index_is_gone_is_refused() {
    let fixture = Fixture::new();
    let base_dir = fixture.scratch.path().join("base");
    let kept = fixture.scratch.path().join("versions");
    let version = "nightly-2026-12-06-0123456";
    let index = index_of(&[], rust_toolchain::VERSION).to_json();
    publish(
        &base_dir,
        "nightly-2026-12-06",
        version,
        &fixture.key,
        index.as_bytes(),
        &[],
    );
    let base = Base {
        listed: vec![listed_tag(version, index.as_bytes())],
        ..fixture.base()
    };
    assert!(matches!(
        build_of_in(&kept, version, &base),
        Err(Refusal::Refused { .. })
    ));
    // Unlisted, the historical tags still serve it.
    assert_eq!(
        build_of_in(&kept, version, &fixture.base()).unwrap(),
        COMMIT
    );
}

/// A listed SDK's files must be the ones the list pins: an index naming another slice is refused
/// before any download, and a kept index whose size isn't the pin's is not vouched for.
#[test]
fn a_listed_sdk_must_agree_with_the_lists_pins() {
    let fixture = Fixture::new();
    let sdk = fixture.sdk(&[]).unwrap();
    let slice = sdk.index.asset(&runtime()).unwrap();
    let mut other = listed_tag(&tag(COMMIT), b"");
    other.files[0] = horizon_release_sign::dist::File {
        name: runtime(),
        sha256: "0".repeat(64),
        size: slice.size,
    };
    let refused = fixture
        .fetch_client(&Base {
            listed: vec![other],
            ..fixture.base()
        })
        .unwrap_err();
    assert!(
        refused.to_string().contains("releases list pins"),
        "{refused}"
    );
    // The kept index at its digest but another size: fetched again at the pin, and refused.
    let bytes = fs::read(fixture.kept().join(COMMIT).join(INDEX)).unwrap();
    let mut longer = listed_tag(&tag(COMMIT), &bytes);
    longer.files[0].size += 1;
    let base = Base {
        listed: vec![longer],
        ..fixture.base()
    };
    assert!(!index_in(&fixture.kept(), &base, COMMIT).unwrap().vouched);
    assert!(fixture.fetch_client(&base).is_err());
    let package = Package::at(&fixture.prebuilt().join(format!("{COMMIT}-{TRIPLE}")));
    assert!(!stamp_path(&package.runtime).exists());
}

/// An invalid `HORIZON_DIST` sends no SDK request: every read is refused with its reason.
#[test]
fn a_refused_override_sends_no_sdk_request() {
    let fixture = Fixture::new();
    let base = Base {
        from: Source::Refused("HORIZON_DIST is invalid".into()),
        ..fixture.base()
    };
    let refused = index_in(&fixture.kept(), &base, COMMIT).unwrap_err();
    assert!(
        refused.to_string().contains("HORIZON_DIST is invalid"),
        "{refused}"
    );
}

/// A kept build id is used only while the current list or today's keys still vouch for the index
/// it was read from; with neither, it isn't used.
#[test]
fn a_kept_build_id_follows_the_current_list() {
    let fixture = Fixture::new();
    let base_dir = fixture.scratch.path().join("base");
    let kept = fixture.scratch.path().join("versions");
    let version = "nightly-2026-12-06-0123456";
    let index = index_of(&[], rust_toolchain::VERSION).to_json();
    publish(
        &base_dir,
        version,
        version,
        &fixture.key,
        index.as_bytes(),
        &[],
    );
    assert_eq!(
        build_of_in(&kept, version, &fixture.base()).unwrap(),
        COMMIT
    );
    // Offline from here.
    fs::remove_dir_all(&base_dir).unwrap();
    let current = |listed, keys: Vec<PublicKey>| Base {
        listed,
        kept_keys: keys.clone(),
        keys,
        ..fixture.base()
    };
    let read = |base: &Base| build_of_in(&kept, version, base);
    let pinned = vec![listed_tag(version, index.as_bytes())];
    assert_eq!(
        read(&current(vec![], fixture.keys().to_vec())).unwrap(),
        COMMIT
    );
    assert_eq!(read(&current(pinned, vec![])).unwrap(), COMMIT);
    // A list that pins another index, or a release key rotated since: not used from the cache.
    let other = vec![listed_tag(version, b"another index")];
    assert!(read(&current(other, fixture.keys().to_vec())).is_err());
    let rotated = vec![SigningKey::generate().unwrap().0.public()];
    assert!(read(&current(vec![], rotated)).is_err());
    // No list and no keys: nothing vouches for it.
    let none = Base {
        keys: Vec::new(),
        kept_keys: Vec::new(),
        ..fixture.base()
    };
    assert!(read(&none).is_err());
}

/// A kept surface whose bytes the index no longer lists is fetched again, even at the same size.
#[test]
fn a_kept_surface_must_be_the_one_the_index_lists() {
    let fixture = Fixture::new();
    let surface_of = |hash: &str| {
        serde_json::json!({"schema": mod_surface::SCHEMA, "hash": hash, "functions": []})
            .to_string()
            .into_bytes()
    };
    let (listed, other) = (surface_of("a"), surface_of("b"));
    assert_eq!(listed.len(), other.len());
    let sdk = fixture.sdk(&[("surface.json", &listed)]).unwrap();
    let folder = fixture.scratch.path().join("base").join(tag(COMMIT));
    fs::write(folder.join("surface.json"), &listed).unwrap();
    fs::write(sdk.dir.join("surface.json"), &other).unwrap();
    let read = surface(&sdk, &fixture.base()).unwrap();
    assert_eq!(read.hash, "a");
    assert_eq!(fs::read(sdk.dir.join("surface.json")).unwrap(), listed);
}

#[test]
fn historical_surface_uses_its_signed_sdk_without_its_compiler() {
    let fixture = Fixture::new();
    let directory = fixture.scratch.path().join("base");
    let tag = tag(COMMIT);
    let bytes = serde_json::json!({"schema": mod_surface::SCHEMA, "hash": "source"}).to_string();
    let files = [("surface.json", bytes.as_bytes())];
    let index = index_of(&files, "1.0.0").to_json();
    publish(
        &directory,
        &tag,
        &tag,
        &fixture.key,
        index.as_bytes(),
        &files,
    );
    let base = fixture.base();
    let sdk = index_in_for(&fixture.kept(), &base, COMMIT, IndexUse::Surface).unwrap();
    assert!(sdk.vouched);
    assert_eq!(surface(&sdk, &base).unwrap().hash, "source");
    assert!(matches!(
        index_in(&fixture.kept(), &base, COMMIT),
        Err(Refusal::OlderRust { .. })
    ));
}

/// Records that can't be read check what is kept as strictly as roles do: with no keys to check
/// by, stamped slices are not used.
#[test]
fn unreadable_records_use_nothing_kept() {
    let fixture = Fixture::new();
    let sdk = fixture.sdk(&[]).unwrap();
    fixture.fetch_client(&fixture.base()).unwrap();
    drop(sdk);
    fs::remove_dir_all(fixture.scratch.path().join("base")).unwrap();
    let _held = super::super::Operation::with(Err("roles.json is damaged".into()));
    let base = Base {
        from: fixture.base().from,
        ..reader()
    };
    assert!(base.kept_keys.is_empty());
    assert!(fixture.fetch_client(&base).is_err());
}

/// Stamped slices are used only while the current list and today's keys still vouch for them; with
/// neither, the stamps alone don't serve.
#[test]
fn stamped_slices_follow_the_current_list() {
    let fixture = Fixture::new();
    let sdk = fixture.sdk(&[]).unwrap();
    fixture.fetch_client(&fixture.base()).unwrap();
    let current = |listed, keys: Vec<PublicKey>| Base {
        listed,
        kept_keys: keys.clone(),
        keys,
        ..fixture.base()
    };
    assert!(fixture
        .fetch_client(&current(vec![], fixture.keys().to_vec()))
        .is_ok());
    let slice = sdk.index.asset(&runtime()).unwrap();
    let mut other = listed_tag(&tag(COMMIT), b"");
    other.files[0] = horizon_release_sign::dist::File {
        name: runtime(),
        sha256: "0".repeat(64),
        size: slice.size,
    };
    assert!(fixture
        .fetch_client(&current(vec![other], fixture.keys().to_vec()))
        .is_err());
    let rotated = vec![SigningKey::generate().unwrap().0.public()];
    assert!(matches!(
        fixture.fetch_client(&current(vec![], rotated)),
        Err(Refusal::Unsigned { .. })
    ));
    fs::remove_dir_all(fixture.scratch.path().join("base")).unwrap();
    let none = Base {
        keys: Vec::new(),
        kept_keys: Vec::new(),
        ..fixture.base()
    };
    assert!(fixture.fetch_client(&none).is_err());
}

/// A cache miss downloads new bytes, so it needs a current list as any new download does: an index
/// today's roles alone vouch for (the list superseded) names no new slice or surface. What is kept
/// already is still used under it.
#[test]
fn a_cache_miss_needs_a_current_list() {
    let fixture = Fixture::new();
    let listed = serde_json::json!({"schema": mod_surface::SCHEMA, "hash": "a", "functions": []})
        .to_string()
        .into_bytes();
    fixture.sdk(&[("surface.json", &listed)]).unwrap();
    let folder = fixture.scratch.path().join("base").join(tag(COMMIT));
    fs::write(folder.join("surface.json"), &listed).unwrap();
    let prebuilt = fixture.scratch.path().join("prebuilt");
    // As the reader gives it under a superseded list: today's roles' keys for what is kept only.
    let superseded = Base {
        keys: Vec::new(),
        ..fixture.base()
    };
    let index = |base: &Base| index_in(&fixture.kept(), base, COMMIT);
    let slices = |base: &Base| {
        let sdk = index(base)?;
        slices_in(
            &prebuilt,
            &sdk,
            base,
            Route::Api,
            TRIPLE,
            Side::Client,
            &|_| {},
            &|| Ok(()),
        )
    };
    let surfaced = |base: &Base| surface(&index(base)?, base).map(|surface| surface.hash);
    assert!(index(&superseded).unwrap().vouched);
    assert!(slices(&superseded).is_err());
    assert!(surfaced(&superseded).is_err());
    assert!(!fixture.kept().join("surface.json").exists());
    // Fetched under a current list, both are then used under the superseded one, offline.
    slices(&fixture.base()).unwrap();
    surfaced(&fixture.base()).unwrap();
    fs::remove_dir_all(fixture.scratch.path().join("base")).unwrap();
    slices(&superseded).unwrap();
    assert_eq!(surfaced(&superseded).unwrap(), "a");
}

#[test]
fn stamped_build_data_from_earlier_launcher_backfills_kept_archive() {
    use base64::{engine::general_purpose::STANDARD, Engine};

    let fixture = Fixture::new();
    // USTAR + xz: the four build-data files with game::tick = "right".
    let archive = STANDARD.decode("/Td6WFoAAATm1rRGAgAhARYAAAB0L+Wj4Cf/ANpdADMdSf+pYfsTCEx6/NS1x9gg3trWrAmozP+Z0oZ4SABlLQqtlZzW2IaerAbqzAVQJkrrBU6OULx9ySUtpCImUs6qvHZyvbh19TagvZwQHquc8VG9RzqTCVa5cpwuxZ2HZKYUOPXSTZR0JOETgilikKP8UMXqDN632vgBcqQx7XXDYFKdkJe8wAZ26IJ7qjwHIXZ674E65emTi/TBhVDr2Dqi0X9CWmZrC8+x13BcILeSW04KyFDTClmWlX4NmrgNvBm/3BK4FEOy+8uWuDtNqdi/bPALff9kwosAAAAAl+FtlJh38rYAAfYBgFAAAOKfG7yxxGf7AgAAAAAEWVo=").unwrap();

    let sdk = fixture.sdk_with_build_data(&archive);

    let check_fingerprint = || {
        let fps = game_fingerprints(&sdk, &fixture.base(), &|| Ok(())).unwrap();
        assert_eq!(
            fps.get("game:fn:game::tick").map(String::as_str),
            Some("right")
        );
    };

    // First fetch unpacks, stamps, and keeps the verified archive.
    check_fingerprint();
    let kept = sdk.dir.join(ARCHIVE);
    assert!(kept.is_file());

    // Simulate a build-data slice stamped by an older launcher that did not retain the archive.
    fs::remove_file(&kept).unwrap();
    assert!(!kept.exists());

    // A subsequent call backfills the kept archive even though the stamp already holds.
    check_fingerprint();
    assert_eq!(fs::read(&kept).unwrap(), archive);

    // Offline without the archive, the already-stamped slice still succeeds.
    fs::remove_file(&kept).unwrap();
    fs::remove_dir_all(fixture.scratch.path().join("base")).unwrap();
    check_fingerprint();
    assert!(!kept.exists());
}

#[test]
fn stopping_a_mixin_check_leaves_no_fingerprints_or_archive() {
    let fixture = Fixture::new();
    let sdk = fixture.sdk_with_build_data(SLICE);
    let base = fixture.base();
    let archive = sdk.dir.join(ARCHIVE);
    let stop = || Err(super::super::CANCELLED.to_owned());
    assert!(matches!(
        game_fingerprints(&sdk, &base, &stop),
        Err(Refusal::Cancelled)
    ));
    assert!(!archive.exists() && !sdk.dir.join("build-data").exists());
}

#[test]
fn stopping_a_patch_check_keeps_the_build_data_out_of_the_cache() {
    let fixture = Fixture::new();
    let sdk = fixture.sdk_with_build_data(SLICE);
    let base = fixture.base();
    let archive = sdk.dir.join(ARCHIVE);
    let stamp = stamp_path(&sdk.dir.join("build-data"));
    let stop = || Err(super::super::CANCELLED.to_owned());
    patches::functions(&sdk, &base, &stop);
    assert!(!archive.exists() && !stamp.exists());
    patches::functions(&sdk, &base, &|| Ok(()));
    assert!(archive.is_file() && stamp.is_file());
}
