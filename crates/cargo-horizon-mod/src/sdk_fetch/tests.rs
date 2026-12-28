use super::*;
use ring::signature::{Ed25519KeyPair, KeyPair};

const BUILD: &str = "0123456789abcdef0123456789abcdef01234567";

/// A release folder `sdk-<BUILD>` under a base folder, signed with a fresh key: the base and the
/// key.
fn release(nightly: Option<&str>) -> (tempfile::TempDir, PublicKey) {
    let base = tempfile::tempdir().unwrap();
    let key = release_in(base.path(), BUILD, nightly);
    (base, key)
}

/// The release folder `sdk-<build>` in `base`, signed with a fresh key: the key.
fn release_in(base: &Path, build: &str, nightly: Option<&str>) -> PublicKey {
    release_with(base, build, nightly, |_| {})
}

/// [`release_in`] with its `sdk.json` changed by `edit` before it is signed.
fn release_with(
    base: &Path,
    build: &str,
    nightly: Option<&str>,
    edit: impl FnOnce(&mut Index),
) -> PublicKey {
    let folder = base.join(format!("sdk-{build}"));
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join(SURFACE), r#"{"schema":2,"hash":"ab"}"#).unwrap();
    fs::write(
        folder.join("calls.json"),
        br#"{"schema":1,"core":"original","core_owned":[],"calls":[]}"#,
    )
    .unwrap();
    // Any archive the unpack reads stands in for the API source and the build data.
    for archive in [API_SOURCE, build_data::ARCHIVE] {
        fs::write(
            folder.join(archive),
            include_bytes!("../../../horizon-mod-package/src/sdk/fixture.tar.xz"),
        )
        .unwrap();
    }
    let build_info = sdk::Build {
        commit: build.into(),
        game: sdk::GAME.into(),
        date: "2026-11-13".into(),
        nightly: nightly.map(str::to_owned),
    };
    let mut index = Index::of_folder(&folder, build_info, "1.99.1".into()).unwrap();
    edit(&mut index);
    fs::write(folder.join(sdk::INDEX), index.to_json()).unwrap();
    let digest = |name: &str| format!("{:x}", Sha256::digest(fs::read(folder.join(name)).unwrap()));
    let sums = horizon_release_sign::sums_file(
        &[sdk::INDEX, SURFACE, API_SOURCE].map(|name| (name.to_owned(), digest(name))),
    );
    fs::write(folder.join(horizon_release_sign::SUMS), &sums).unwrap();
    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&ring::rand::SystemRandom::new()).unwrap();
    let pair = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap();
    let message = horizon_release_sign::message(&format!("sdk-{build}"), sums.as_bytes());
    use base64::Engine;
    let signature = base64::engine::general_purpose::STANDARD.encode(pair.sign(&message).as_ref());
    fs::write(
        folder.join(horizon_release_sign::SIGNATURE),
        signature + "\n",
    )
    .unwrap();
    pair.public_key().as_ref().try_into().unwrap()
}

/// The verified index of a signed SDK for `build`, made for another game version and with another
/// mixins revision than this source's.
pub(crate) fn index_of_another_game(build: &str, game: &str, mixins: &str) -> Index {
    let base = tempfile::tempdir().unwrap();
    let key = release_with(base.path(), build, None, |index| {
        index.build.game = game.into();
        index.mixins.rev = mixins.into();
    });
    let base = Base::Folder(base.path().to_owned());
    release_index_from(&base, &trusting(key), build).unwrap()
}

/// SDKs checked by their signatures, against `key` alone.
fn trusting(key: PublicKey) -> Trust {
    Trust {
        keys: vec![key],
        kept_keys: vec![key],
        ..Trust::empty()
    }
}

#[test]
fn a_signed_release_is_unpacked_once_and_reused() {
    let (base, key) = release(Some("nightly-2026-11-13"));
    let project = tempfile::tempdir().unwrap();
    let dir = project.path().join(DIR);
    let base = Base::Folder(base.path().to_owned());
    let pinned = fetch(&base, &trusting(key), BUILD, &dir, true).unwrap();
    assert_eq!(pinned.build, BUILD);
    assert_eq!(pinned.name, "nightly-2026-11-13 (0123456)");
    assert!(dir.join(SURFACE).is_file());
    assert!(dir.join("api/deps/a.rmeta").is_file());
    assert!(!dir.join(API_SOURCE).exists());
    assert_eq!(fs::read_to_string(dir.join(STAMP)).unwrap(), BUILD);
    // The stamp names the build: the folder is used as it is, with nothing read from the base.
    let gone = Base::Folder(project.path().join("nowhere"));
    assert_eq!(
        fetch(&gone, &trusting(key), BUILD, &dir, true)
            .unwrap()
            .name,
        pinned.name
    );
}

#[test]
fn a_fetched_sdk_keeps_its_verified_surface_bytes_after_the_file_changes() {
    let (base, key) = release(None);
    let project = tempfile::tempdir().unwrap();
    let dir = project.path().join(DIR);
    let base = Base::Folder(base.path().to_owned());
    // Fresh fetch: the retained bytes are the verified ones, even once the file on disk is
    // replaced afterwards.
    let pinned = fetch(&base, &trusting(key), BUILD, &dir, false).unwrap();
    assert_eq!(pinned.surface_bytes, br#"{"schema":2,"hash":"ab"}"#);
    fs::write(dir.join(SURFACE), br#"{"schema":2,"hash":"zz"}"#).unwrap();
    let surface = crate::uses_table::surface_of(&pinned).unwrap();
    assert_eq!(surface.hash, "ab");
    // Parsed once: a second look is the cached value, not a re-read or a re-parse.
    assert!(std::ptr::eq(
        surface,
        crate::uses_table::surface_of(&pinned).unwrap()
    ));
    // Kept entry: the bytes retained on the way in are likewise the verified ones, even once
    // the file is gone.
    fs::write(dir.join(SURFACE), br#"{"schema":2,"hash":"ab"}"#).unwrap();
    let gone = Base::Folder(project.path().join("nowhere"));
    let pinned = fetch(&gone, &trusting(key), BUILD, &dir, false).unwrap();
    assert_eq!(pinned.surface_bytes, br#"{"schema":2,"hash":"ab"}"#);
    fs::remove_file(dir.join(SURFACE)).unwrap();
    let surface = crate::uses_table::surface_of(&pinned).unwrap();
    assert_eq!(surface.hash, "ab");
    assert!(std::ptr::eq(
        surface,
        crate::uses_table::surface_of(&pinned).unwrap()
    ));
}

#[test]
fn a_release_not_signed_by_a_trusted_key_or_not_matching_its_sums_is_refused() {
    let (base, key) = release(None);
    let project = tempfile::tempdir().unwrap();
    let dir = project.path().join(DIR);
    let folder = base.path().join(format!("sdk-{BUILD}"));
    let base = Base::Folder(base.path().to_owned());
    let (_, other) = release(None);
    let error = fetch(&base, &trusting(other), BUILD, &dir, true).unwrap_err();
    assert!(error.contains("signature doesn't match"), "{error}");
    assert!(!dir.join(STAMP).exists());
    // A changed sdk.json is not the one the signed sums list.
    let index = fs::read_to_string(folder.join(sdk::INDEX)).unwrap();
    fs::write(
        folder.join(sdk::INDEX),
        index.replacen("\"ab\"", "\"cd\"", 1),
    )
    .unwrap();
    let error = fetch(&base, &trusting(key), BUILD, &dir, true).unwrap_err();
    assert!(
        error.contains("is not the one its signed SHA256SUMS list"),
        "{error}"
    );
    fs::write(folder.join(sdk::INDEX), index).unwrap();
    // An archive that is not the one sdk.json lists.
    fs::write(folder.join(API_SOURCE), b"not the archive").unwrap();
    let error = fetch(&base, &trusting(key), BUILD, &dir, true).unwrap_err();
    assert!(error.starts_with(&format!("sdk-{BUILD}: ")), "{error}");
    assert!(!dir.join(STAMP).exists());
    // Another build's release under this build's name.
    let other = "89abcdef0123456789abcdef0123456789abcdef";
    fs::rename(&folder, base_folder(&base).join(format!("sdk-{other}"))).unwrap();
    assert!(fetch(&base, &trusting(key), other, &dir, false).is_err());
}

#[test]
fn build_data_comes_from_the_signed_sdk_once_and_only_from_it() {
    let (base, key) = release(None);
    let folder = base.path().join(format!("sdk-{BUILD}"));
    let base = Base::Folder(base.path().to_owned());
    let project = tempfile::tempdir().unwrap();
    // A build with no SDK release is refused by name.
    let other = "89abcdef0123456789abcdef0123456789abcdef";
    let error = build_data_from(&base, &trusting(key), project.path(), other)
        .unwrap_err()
        .to_string();
    assert!(
        error.starts_with(&format!(
            "game build {other} has no signed SDK (release sdk-{other}): "
        )),
        "{error}"
    );
    // An archive that is not the one sdk.json lists leaves no build data.
    let archive = fs::read(folder.join(build_data::ARCHIVE)).unwrap();
    fs::write(folder.join(build_data::ARCHIVE), b"not the archive").unwrap();
    let error = build_data_from(&base, &trusting(key), project.path(), BUILD)
        .unwrap_err()
        .to_string();
    assert!(error.starts_with(&format!("sdk-{BUILD}: ")), "{error}");
    let entry = project.path().join(CACHE).join(BUILD);
    assert_eq!(data_folders(&entry).count(), 0);
    fs::write(folder.join(build_data::ARCHIVE), archive).unwrap();
    let into = build_data_from(&base, &trusting(key), project.path(), BUILD).unwrap();
    assert_eq!(
        data_folders(&entry).collect::<Vec<_>>(),
        std::slice::from_ref(&into)
    );
    assert!(into.join("deps/a.rmeta").is_file());
    assert!(!into.with_file_name(build_data::ARCHIVE).exists());
    // Unpacked once: later reads need no release.
    let gone = Base::Folder(project.path().join("nowhere"));
    assert_eq!(
        build_data_from(&gone, &trusting(key), project.path(), BUILD).unwrap(),
        into
    );
}

#[test]
fn fetching_history_never_replaces_a_build_catalog() {
    let (mirror, key) = release(None);
    let project = tempfile::tempdir().unwrap();
    let base = Base::Folder(mirror.path().to_owned());
    let offline = Base::Folder(project.path().join("offline"));
    let trust = trusting(key);
    let root = project.path();
    let data = build_data_from(&base, &trust, root, BUILD).unwrap();
    let cached = fetch_predecessor(&offline, &trust, root, BUILD).unwrap();

    // A report misses the cache while the build entry is being completed.
    let stamp = root.join(CACHE).join(BUILD).join(STAMP);
    fs::remove_file(&stamp).unwrap();
    let downloaded = fetch_predecessor(&base, &trust, root, BUILD).unwrap();
    assert_eq!(cached.surface_bytes, downloaded.surface_bytes);
    fs::write(stamp, BUILD).unwrap();
    let reused = build_data_from(&offline, &trust, root, BUILD).unwrap();
    assert_eq!(reused, data);
    assert!(reused.join("deps/a.rmeta").is_file());
}

fn base_folder(base: &Base) -> &Path {
    match base {
        Base::Folder(folder) => folder,
        _ => unreachable!("a folder"),
    }
}

#[test]
fn a_build_is_named_by_sha_short_sha_or_nightly() {
    let (base, _) = release(None);
    let nightly = base.path().join("nightly-2026-11-13");
    fs::create_dir_all(&nightly).unwrap();
    fs::write(
        nightly.join(sdk::INDEX),
        format!(r#"{{"schema":1,"build":{{"commit":"{BUILD}"}}}}"#),
    )
    .unwrap();
    let base = Base::Folder(base.path().to_owned());
    assert_eq!(resolve(&base, &Trust::empty(), BUILD).unwrap(), BUILD);
    assert_eq!(resolve(&base, &Trust::empty(), "0123456").unwrap(), BUILD);
    assert_eq!(
        resolve(&base, &Trust::empty(), "nightly-2026-11-13").unwrap(),
        BUILD
    );
    let error = resolve(&base, &Trust::empty(), "nightly").unwrap_err();
    assert!(error.starts_with("Nightly nightly has no SDK"), "{error}");
    assert!(
        resolve(&base, &Trust::empty(), "89abcde")
            .unwrap_err()
            .contains("no SDK release")
    );
    assert!(
        resolve(&base, &Trust::empty(), "main")
            .unwrap_err()
            .contains("is not a build")
    );
}

#[test]
fn a_nightly_name_is_only_nightly_or_a_dated_one() {
    let root = tempfile::tempdir().unwrap();
    let base = root.path().join("releases");
    // A name that read through the base would reach this decoy outside it.
    fs::create_dir_all(base.join("nightly-")).unwrap();
    let decoy = root.path().join("decoy");
    fs::create_dir_all(&decoy).unwrap();
    fs::write(
        decoy.join(sdk::INDEX),
        format!(r#"{{"schema":1,"build":{{"commit":"{BUILD}"}}}}"#),
    )
    .unwrap();
    let base = Base::Folder(base);
    for text in [
        "nightly-/../../decoy",
        "nightly-2026-11-1x",
        "nightly-2026/11/13",
        "nightly-2026-11-130",
        "nightly-",
    ] {
        let error = resolve(&base, &Trust::empty(), text).unwrap_err();
        assert!(error.contains("is not a build"), "{text}: {error}");
    }
}

#[test]
fn the_pin_is_the_native_tables_or_the_cargo_metadata() {
    let project = tempfile::tempdir().unwrap();
    let write = |name: &str, text: &str| fs::write(project.path().join(name), text).unwrap();
    let header = "id='m'\nname='m'\nversion='1'\napi='0.2'\ncapabilities=['registries']\n";
    write(MANIFEST, header);
    write("Cargo.toml", "[package]\nname='m'\nversion='1.0.0'\n");
    assert!(
        pin(project.path())
            .unwrap_err()
            .contains("[package.metadata.horizon] sdk")
    );
    // Replaced whole, never rewritten in place: another link to the old file keeps its text.
    let old = project.path().join("old.toml");
    fs::hard_link(project.path().join("Cargo.toml"), &old).unwrap();
    let before = fs::read_to_string(&old).unwrap();
    fs::create_dir_all(project.path().join(DIR)).unwrap();
    repin(project.path(), BUILD).unwrap();
    assert_eq!(pin(project.path()).unwrap(), BUILD);
    assert_eq!(fs::read_to_string(&old).unwrap(), before);
    assert!(!project.path().join(DIR).exists());
    let other = "89abcdef0123456789abcdef0123456789abcdef";
    write(
        MANIFEST,
        &format!("{header}[native]\ngame='26.3'\nhorizon='{other}'\nmixins='{BUILD}'\n"),
    );
    assert_eq!(pin(project.path()).unwrap(), other);
}

#[test]
fn a_project_inside_a_game_checkout_builds_against_it_and_a_pinned_one_does_not() {
    let dir = tempfile::tempdir().unwrap();
    let write = |path: &Path, text: &str| {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    };
    let workspace = "[workspace]\nmembers = ['crates/horizon-mod-api']\n";
    let dependency = |path: &str| {
        format!(
            "[package]\nname='m'\nversion='1.0.0'\n[dependencies]\nhorizon-mod-api = {{ path = '{path}' }}\n"
        )
    };
    // The game's own fixture: a project inside the checkout, its dependency the checkout's crate.
    let game = dir.path().join("game");
    write(&game.join("Cargo.toml"), workspace);
    write(&game.join("crates/horizon-mod-api/Cargo.toml"), "");
    let fixture = game.join("mods/fixture");
    write(
        &fixture.join("Cargo.toml"),
        &dependency("../../crates/horizon-mod-api"),
    );
    assert_eq!(
        game_tree(&fixture).unwrap(),
        Some(game.canonicalize().unwrap())
    );
    // A mod made from the template: its dependency is the fetched SDK's own workspace.
    let project = dir.path().join("mod");
    write(&project.join(".horizon/sdk/api/Cargo.toml"), workspace);
    write(
        &project.join(".horizon/sdk/api/crates/horizon-mod-api/Cargo.toml"),
        "",
    );
    write(
        &project.join("Cargo.toml"),
        &dependency(".horizon/sdk/api/crates/horizon-mod-api"),
    );
    assert_eq!(game_tree(&project).unwrap(), None);
    // A project outside the checkout that names its crate is still pinned, not built against it.
    let outside = dir.path().join("outside");
    write(
        &outside.join("Cargo.toml"),
        &dependency("../game/crates/horizon-mod-api"),
    );
    assert_eq!(game_tree(&outside).unwrap(), None);
}

fn proxy_test_guard() -> std::sync::MutexGuard<'static, ()> {
    static TURN: std::sync::Mutex<()> = std::sync::Mutex::new(());
    TURN.lock().unwrap_or_else(|e| e.into_inner())
}

/// URL downloads in `sdk_fetch` re-decide their proxy route via `horizon_port_pack::net`, so a
/// configured proxy receives requests for non-local hosts (`.invalid` never resolves without the
/// proxy).
#[test]
fn url_fetch_routes_through_configured_proxy() {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

    struct ResetProxy;
    impl Drop for ResetProxy {
        fn drop(&mut self) {
            horizon_port_pack::net::set_proxy(None);
        }
    }

    let _turn = proxy_test_guard();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut request_line = String::new();
        reader.read_line(&mut request_line).unwrap();
        let mut header = String::new();
        while reader.read_line(&mut header).unwrap() > 2 {
            header.clear();
        }
        stream
            .write_all(
                b"HTTP/1.1 200 OK\r\nContent-Length: 11\r\nConnection: close\r\n\r\nproxied-sdk",
            )
            .unwrap();
        request_line
    });

    let _reset = ResetProxy;
    horizon_port_pack::net::set_proxy(Some(format!("http://127.0.0.1:{port}")));
    let body = Host::Url("http://horizon.invalid/releases")
        .read("sdk-test", "sdk.json", 64)
        .unwrap();
    assert_eq!(body, b"proxied-sdk");
    let request_line = server.join().unwrap();
    assert!(
        request_line.starts_with("GET http://horizon.invalid/releases/sdk-test/sdk.json "),
        "unexpected proxy request line: {request_line:?}"
    );
}

/// A redirect from a proxied host to a loopback (direct) host switches to the direct agent on the
/// second hop instead of sending the loopback request back through the proxy.
#[test]
fn url_redirect_from_proxied_host_to_loopback_goes_direct() {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

    struct ResetProxy;
    impl Drop for ResetProxy {
        fn drop(&mut self) {
            horizon_port_pack::net::set_proxy(None);
        }
    }

    let _turn = proxy_test_guard();
    let direct_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let direct_port = direct_listener.local_addr().unwrap().port();
    let direct_server = std::thread::spawn(move || {
        let (mut stream, _) = direct_listener.accept().unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut request_line = String::new();
        reader.read_line(&mut request_line).unwrap();
        let mut header = String::new();
        while reader.read_line(&mut header).unwrap() > 2 {
            header.clear();
        }
        stream
            .write_all(
                b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\nConnection: close\r\n\r\ndirect-sdk",
            )
            .unwrap();
        request_line
    });

    let proxy_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let proxy_port = proxy_listener.local_addr().unwrap().port();
    let proxy_server = std::thread::spawn(move || {
        let (mut stream, _) = proxy_listener.accept().unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut request_line = String::new();
        reader.read_line(&mut request_line).unwrap();
        let mut header = String::new();
        while reader.read_line(&mut header).unwrap() > 2 {
            header.clear();
        }
        let response = format!(
            "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:{direct_port}/final/sdk.json\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        );
        stream.write_all(response.as_bytes()).unwrap();
        request_line
    });

    let _reset = ResetProxy;
    horizon_port_pack::net::set_proxy(Some(format!("http://127.0.0.1:{proxy_port}")));
    let body = Host::Url("http://horizon.invalid/releases")
        .read("sdk-test", "sdk.json", 64)
        .unwrap();
    assert_eq!(body, b"direct-sdk");
    let proxy_line = proxy_server.join().unwrap();
    assert!(
        proxy_line.starts_with("GET http://horizon.invalid/releases/sdk-test/sdk.json "),
        "unexpected proxy request line: {proxy_line:?}"
    );
    let direct_line = direct_server.join().unwrap();
    assert!(
        direct_line.starts_with("GET /final/sdk.json "),
        "unexpected direct request line: {direct_line:?}"
    );
}

#[test]
fn redirects_redecide_proxy_route_per_hop() {
    let route = |url: &str| {
        let parsed = url::Url::parse(url).unwrap();
        if parsed.host_str() == Some("direct.example") {
            None
        } else {
            Some("http://proxy.example:3128".to_owned())
        }
    };

    // Proxied host -> NO_PROXY (direct) host switches to direct on the second hop.
    let mut seen = Vec::new();
    let response = follow_with("https://cdn.example/a", true, route, |url, proxy| {
        seen.push((url.to_owned(), proxy.map(str::to_owned)));
        let raw = if seen.len() == 1 {
            "HTTP/1.1 302 Found\r\nLocation: https://direct.example/b\r\n\r\n"
        } else {
            "HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok"
        };
        Ok(raw.parse().unwrap())
    })
    .unwrap();
    assert_eq!(response.into_string().unwrap(), "ok");
    assert_eq!(
        seen,
        [
            (
                "https://cdn.example/a".to_owned(),
                Some("http://proxy.example:3128".to_owned())
            ),
            ("https://direct.example/b".to_owned(), None),
        ]
    );

    // Reverse: direct host -> proxied host switches to the proxy on the second hop.
    let mut seen = Vec::new();
    let response = follow_with("https://direct.example/a", true, route, |url, proxy| {
        seen.push((url.to_owned(), proxy.map(str::to_owned)));
        let raw = if seen.len() == 1 {
            "HTTP/1.1 302 Found\r\nLocation: https://cdn.example/b\r\n\r\n"
        } else {
            "HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok"
        };
        Ok(raw.parse().unwrap())
    })
    .unwrap();
    assert_eq!(response.into_string().unwrap(), "ok");
    assert_eq!(
        seen,
        [
            ("https://direct.example/a".to_owned(), None),
            (
                "https://cdn.example/b".to_owned(),
                Some("http://proxy.example:3128".to_owned())
            ),
        ]
    );
}

#[test]
fn redirects_enforce_https_drop_cross_origin_userinfo_and_preserve_errors() {
    let direct = |_: &str| None;

    // Non-HTTPS redirect target is refused before contacting it.
    let mut seen = Vec::new();
    let err = follow_with("https://cdn.example/a", true, direct, |url, _| {
        seen.push(url.to_owned());
        Ok(
            "HTTP/1.1 302 Found\r\nLocation: http://cdn.example/b\r\n\r\n"
                .parse()
                .unwrap(),
        )
    })
    .unwrap_err();
    assert!(!err.missing);
    assert_eq!(seen, ["https://cdn.example/a"]);

    // An HTTP mirror may redirect to HTTPS, but not back.
    let mut seen = Vec::new();
    follow_with("http://mirror.example/a", false, direct, |url, _| {
        seen.push(url.to_owned());
        let next = if seen.len() == 1 { "https" } else { "http" };
        Ok(
            format!("HTTP/1.1 302 Found\r\nLocation: {next}://mirror.example/b\r\n\r\n")
                .parse()
                .unwrap(),
        )
    })
    .unwrap_err();
    assert_eq!(seen.len(), 2);

    // Cross-origin redirect drops URL userinfo; same-origin relative redirect keeps it.
    let mut seen = Vec::new();
    follow_with(
        "https://alice:secret@a.example/dir/1",
        true,
        direct,
        |url, _| {
            seen.push(url.to_owned());
            let raw = match seen.len() {
                1 => "HTTP/1.1 302 Found\r\nLocation: /dir/2\r\n\r\n",
                2 => "HTTP/1.1 302 Found\r\nLocation: https://b.example/3\r\n\r\n",
                _ => "HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n",
            };
            Ok(raw.parse().unwrap())
        },
    )
    .unwrap();
    assert_eq!(
        seen,
        [
            "https://alice:secret@a.example/dir/1",
            "https://alice:secret@a.example/dir/2",
            "https://b.example/3",
        ]
    );

    // Redirect without Location is a hard error.
    let err = follow_with("https://cdn.example/a", true, direct, |_, _| {
        Ok("HTTP/1.1 302 Found\r\n\r\n".parse().unwrap())
    })
    .unwrap_err();
    assert!(!err.missing);

    // Too many redirects is a hard error.
    let mut count = 0;
    let err = follow_with("https://cdn.example/a", true, direct, |_, _| {
        count += 1;
        Ok("HTTP/1.1 302 Found\r\nLocation: /a\r\n\r\n"
            .parse()
            .unwrap())
    })
    .unwrap_err();
    assert!(!err.missing);
    assert_eq!(count, MAX_REDIRECTS + 1);

    // A final 404 after a redirect still counts as missing.
    let mut hop = 0;
    let err = follow_with("https://cdn.example/a", true, direct, |url, _| {
        hop += 1;
        if hop == 1 {
            Ok("HTTP/1.1 302 Found\r\nLocation: /missing\r\n\r\n"
                .parse()
                .unwrap())
        } else {
            Err(Unread {
                missing: true,
                why: format!("{url}: 404"),
            })
        }
    })
    .unwrap_err();
    assert!(err.missing);
}

pub(crate) fn prepare_project_with_surface(project: &Path, surface_json: &[u8]) -> Trust {
    let base = tempfile::tempdir().unwrap();
    let folder = base.path().join(format!("sdk-{BUILD}"));
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join(SURFACE), surface_json).unwrap();
    for archive in [API_SOURCE, build_data::ARCHIVE] {
        fs::write(
            folder.join(archive),
            include_bytes!("../../../horizon-mod-package/src/sdk/fixture.tar.xz"),
        )
        .unwrap();
    }
    let build_info = sdk::Build {
        commit: BUILD.into(),
        game: sdk::GAME.into(),
        date: "2026-11-13".into(),
        nightly: Some("nightly-2026-11-13".into()),
    };
    let index = Index::of_folder(&folder, build_info, "1.99.1".into()).unwrap();
    fs::write(folder.join(sdk::INDEX), index.to_json()).unwrap();
    let digest = |name: &str| format!("{:x}", Sha256::digest(fs::read(folder.join(name)).unwrap()));
    let sums = horizon_release_sign::sums_file(
        &[sdk::INDEX, SURFACE, API_SOURCE].map(|name| (name.to_owned(), digest(name))),
    );
    fs::write(folder.join(horizon_release_sign::SUMS), &sums).unwrap();
    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&ring::rand::SystemRandom::new()).unwrap();
    let pair = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap();
    let message = horizon_release_sign::message(&format!("sdk-{BUILD}"), sums.as_bytes());
    use base64::Engine;
    let signature = base64::engine::general_purpose::STANDARD.encode(pair.sign(&message).as_ref());
    fs::write(
        folder.join(horizon_release_sign::SIGNATURE),
        signature + "\n",
    )
    .unwrap();
    let key: PublicKey = pair.public_key().as_ref().try_into().unwrap();
    let trust = trusting(key);
    write_pinned_manifest(project, BUILD);
    fetch(
        &Base::Folder(base.path().to_owned()),
        &trust,
        BUILD,
        &project.join(DIR),
        true,
    )
    .unwrap();
    trust
}

fn write_pinned_manifest(project: &Path, build: &str) {
    fs::write(
        project.join(MANIFEST),
        format!(
            "id = 'm'\nname = 'M'\nversion = '0.1.0'\napi = '0.2'\ncapabilities = ['registries']\n\
             [native]\ngame = '26.3'\nhorizon = '{build}'\nmixins = '{build}'\n"
        ),
    )
    .unwrap();
}

#[test]
fn prepared_sdk_reads_verified_sdk_offline_without_writing() {
    let project = tempfile::tempdir().unwrap();
    let trust = prepare_project_with_surface(project.path(), br#"{"schema":2,"hash":"ab"}"#);
    let sdk_dir = project.path().join(DIR);

    // Trust::read_stored does not create missing records directories or contact the network.
    let missing_records = project.path().join("no-such-dist-records");
    let _ = Trust::read_stored(&Base::Dist {
        bases: vec!["http://127.0.0.1:1/{tag}/{file}".into()],
        records: missing_records.clone(),
    })
    .unwrap();
    assert!(!missing_records.exists());

    let entries = |dir: &Path| {
        let mut names: Vec<_> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        names.sort();
        names
    };
    let before = entries(&sdk_dir);

    #[cfg(unix)]
    let _restore = {
        use std::os::unix::fs::PermissionsExt;
        struct Restore(Vec<(PathBuf, u32)>);
        impl Drop for Restore {
            fn drop(&mut self) {
                for (path, mode) in self.0.iter().rev() {
                    let _ = fs::set_permissions(path, fs::Permissions::from_mode(*mode));
                }
            }
        }
        let horizon_dir = project.path().join(".horizon");
        fs::set_permissions(&sdk_dir, fs::Permissions::from_mode(0o555)).unwrap();
        fs::set_permissions(&horizon_dir, fs::Permissions::from_mode(0o555)).unwrap();
        Restore(vec![(horizon_dir, 0o755), (sdk_dir.clone(), 0o755)])
    };

    let pinned = prepared_sdk_with(&trust, project.path()).unwrap();
    assert_eq!(pinned.build, BUILD);
    assert_eq!(pinned.name, "nightly-2026-11-13 (0123456)");
    assert_eq!(pinned.surface_bytes, br#"{"schema":2,"hash":"ab"}"#);
    assert_eq!(entries(&sdk_dir), before);
}

#[test]
fn wasm_boundaries_are_pinned_even_on_a_cache_hit() {
    let (release, key) = release(None);
    let base = Base::Folder(release.path().to_owned());
    let dir = tempfile::tempdir().unwrap();
    let trust = trusting(key);
    let sdk = fetch(&base, &trust, BUILD, &dir.path().join("cache"), false).unwrap();
    assert_eq!(boundary_from(&base, &trust, &sdk).unwrap().core, "original");
    let file = release.path().join(format!("sdk-{BUILD}/calls.json"));
    let changed = br#"{"schema":1,"core":"tampered","core_owned":[],"calls":[]}"#;
    fs::write(&file, changed).unwrap();
    assert_eq!(boundary_from(&base, &trust, &sdk).unwrap().core, "original");
    fs::write(sdk.dir.join("calls.json"), changed).unwrap();
    assert!(boundary_from(&base, &trust, &sdk).is_err());
}

#[test]
fn prepared_sdk_refuses_missing_stale_corrupt_or_linked_sdk_without_writing() {
    // Missing .horizon/sdk: fails naming preparation command and creates nothing.
    let missing = tempfile::tempdir().unwrap();
    write_pinned_manifest(missing.path(), BUILD);
    let empty_trust = Trust::empty();
    let err = prepared_sdk_with(&empty_trust, missing.path()).unwrap_err();
    assert!(err.contains("cargo horizon-mod check"), "{err}");
    assert!(!missing.path().join(".horizon").exists());

    // Stale stamp: fails naming preparation command without rewriting the stamp.
    let stale = tempfile::tempdir().unwrap();
    let trust = prepare_project_with_surface(stale.path(), br#"{"schema":2,"hash":"ab"}"#);
    let other = "89abcdef0123456789abcdef0123456789abcdef";
    fs::write(stale.path().join(DIR).join(STAMP), other).unwrap();
    let err = prepared_sdk_with(&trust, stale.path()).unwrap_err();
    assert!(err.contains("cargo horizon-mod check"), "{err}");
    assert_eq!(
        fs::read_to_string(stale.path().join(DIR).join(STAMP)).unwrap(),
        other
    );

    // Corrupt surface.json: fails naming preparation command without repairing it.
    let corrupt = tempfile::tempdir().unwrap();
    let trust = prepare_project_with_surface(corrupt.path(), br#"{"schema":2,"hash":"ab"}"#);
    fs::write(corrupt.path().join(DIR).join(SURFACE), b"tampered").unwrap();
    let err = prepared_sdk_with(&trust, corrupt.path()).unwrap_err();
    assert!(err.contains("cargo horizon-mod check"), "{err}");
    assert_eq!(
        fs::read(corrupt.path().join(DIR).join(SURFACE)).unwrap(),
        b"tampered"
    );

    // Symlinked .horizon/sdk: refused and destination left untouched.
    #[cfg(unix)]
    {
        let linked = tempfile::tempdir().unwrap();
        let target_project = tempfile::tempdir().unwrap();
        let trust =
            prepare_project_with_surface(target_project.path(), br#"{"schema":2,"hash":"ab"}"#);
        let sentinel = target_project.path().join(DIR).join("sentinel");
        fs::write(&sentinel, b"untouched").unwrap();
        write_pinned_manifest(linked.path(), BUILD);
        fs::create_dir_all(linked.path().join(".horizon")).unwrap();
        std::os::unix::fs::symlink(target_project.path().join(DIR), linked.path().join(DIR))
            .unwrap();
        let err = prepared_sdk_with(&trust, linked.path()).unwrap_err();
        assert!(err.contains("symbolic link"), "{err}");
        assert!(err.contains("cargo horizon-mod check"), "{err}");
        assert!(
            fs::symlink_metadata(linked.path().join(DIR))
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(fs::read(&sentinel).unwrap(), b"untouched");
    }
}

// The signed lists' tests, in a `tests/` folder as horizon-release-sign keeps dist_store's.
#[path = "../tests/sdk_fetch_dist.rs"]
mod signed;

/// An error response from a mirror with credentials in its URL never repeats them.
#[test]
fn error_responses_do_not_reveal_url_credentials() {
    use std::io::{Read, Write};
    use std::net::TcpListener;

    let _turn = proxy_test_guard();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let _ = stream.read(&mut [0; 4096]);
        stream
            .write_all(b"HTTP/1.1 500 Oops\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .unwrap();
    });
    let url = format!("http://alice:secret@127.0.0.1:{port}/a");
    let err = open_url(&url, RouteKind::Url { https_only: false }).unwrap_err();
    server.join().unwrap();
    assert!(err.why.contains("500"), "{}", err.why);
    assert!(!err.why.contains("secret"), "{}", err.why);
}
