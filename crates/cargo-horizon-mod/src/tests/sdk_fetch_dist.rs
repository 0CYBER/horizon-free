//! `sdk_fetch`'s signed-list tests: listed pins, the `nightly` alias, host failover.
use super::*;

/// A releases list offering `tags`, each with the pins of its folder's files in `base`.
fn listing(base: &Path, tags: &[&str]) -> Releases {
    let tags = tags
        .iter()
        .map(|tag| dist::Tag {
            tag: tag.to_string(),
            title: tag.to_string(),
            sums: String::new(),
            files: fs::read_dir(base.join(tag))
                .into_iter()
                .flatten()
                .map(|entry| {
                    let entry = entry.unwrap();
                    let bytes = fs::read(entry.path()).unwrap();
                    dist::File {
                        name: entry.file_name().into_string().unwrap(),
                        sha256: format!("{:x}", Sha256::digest(&bytes)),
                        size: bytes.len() as u64,
                    }
                })
                .collect(),
            minecraft: None,
        })
        .collect();
    Releases {
        tags,
        objects: Default::default(),
        links: serde_json::Value::Null,
        bases: Vec::new(),
    }
}

/// When `or_refreshed`'s refresh finds no list naming the pin (or fails), the stored trust
/// stays, so the by-name signature path still fetches; a listed pin never refreshes (#25144).
#[test]
fn a_pin_the_stored_list_lacks_refreshes_the_list_first() {
    let base = tempfile::tempdir().unwrap();
    let stale = |tags: &[&str]| Trust {
        keys: Vec::new(),
        kept_keys: Vec::new(),
        list: Some(listing(base.path(), tags)),
        ..Trust::empty()
    };
    let newer = format!("sdk-{BUILD}");
    let listed = stale(&[newer.as_str()]).or_refreshed(BUILD, || panic!("a listed pin refreshed"));
    assert!(listed.list.unwrap().tag(&newer).is_some());
    let refreshed = stale(&[]).or_refreshed(BUILD, || Ok(stale(&[newer.as_str()])));
    assert!(refreshed.list.unwrap().tag(&newer).is_some());
    let offline = stale(&[]).or_refreshed(BUILD, || Err("offline".into()));
    assert!(offline.list.unwrap().tag(&newer).is_none());
}

/// A Dist base whose hosts serve no signed list naming the SDK: `fetch` under a trust that
/// trusts the signer still fetches by name, as it did before the refresh existed (#25144).
#[test]
fn a_dist_fetch_without_a_list_still_fetches_by_name() {
    let (base, key) = release(None);
    let port = serve(vec![base.path().to_owned()]);
    let records = tempfile::tempdir().unwrap();
    let source = Base::Dist {
        bases: vec![format!("http://127.0.0.1:{port}/0/{{tag}}/{{file}}")],
        records: records.path().join("dist"),
    };
    let project = tempfile::tempdir().unwrap();
    let pinned = fetch(
        &source,
        &trusting(key),
        BUILD,
        &project.path().join(DIR),
        false,
    )
    .unwrap();
    assert_eq!(pinned.build, BUILD);
}

/// CI publishes an SDK before its Nightly exists, so its `sdk.json` names no Nightly: the Nightly's
/// tag still finds it by the commit it starts with.
#[test]
fn a_nightly_finds_its_listed_sdk_when_the_index_names_no_nightly() {
    let base = tempfile::tempdir().unwrap();
    release_in(base.path(), BUILD, None);
    let tags = ["nightly-2026-12-06-0123456", &format!("sdk-{BUILD}")];
    let trust = Trust {
        list: Some(listing(base.path(), &tags)),
        ..Trust::empty()
    };
    let source = Base::Folder(base.path().to_owned());
    assert_eq!(resolve(&source, &trust, "nightly").unwrap(), BUILD);
}

/// A listed SDK is checked against the releases list's pins, with no signature or key: the list
/// is the trust. A `sdk.json` other than the pinned one is refused.
#[test]
fn a_listed_sdk_is_checked_against_the_lists_pins() {
    let (base, _) = release(None);
    let folder = base.path().join(format!("sdk-{BUILD}"));
    fs::remove_file(folder.join(horizon_release_sign::SIGNATURE)).unwrap();
    let trust = Trust {
        list: Some(listing(base.path(), &[&format!("sdk-{BUILD}")])),
        ..Trust::empty()
    };
    let project = tempfile::tempdir().unwrap();
    let source = Base::Folder(base.path().to_owned());
    fetch(&source, &trust, BUILD, &project.path().join(DIR), true).unwrap();
    let index = fs::read_to_string(folder.join(sdk::INDEX)).unwrap();
    fs::write(
        folder.join(sdk::INDEX),
        index.replacen("\"ab\"", "\"cd\"", 1),
    )
    .unwrap();
    let error = fetch(&source, &trust, BUILD, &project.path().join("other"), false).unwrap_err();
    assert!(
        error.contains("is not the one Horizon's releases list pins"),
        "{error}"
    );
}

/// `nightly` is the newest full Nightly listed, and its SDK the listed one that starts with its
/// commit and says it is that day's Nightly: not merely the first sharing 7 digits.
#[test]
fn a_nightly_is_the_listed_sdk_that_says_it_is_that_nightly() {
    let base = tempfile::tempdir().unwrap();
    let twin = "0123456000000000000000000000000000000000";
    release_in(base.path(), BUILD, Some("nightly-2026-12-06"));
    release_in(base.path(), twin, Some("nightly-2026-12-05"));
    let tags = [
        "nightly-2026-12-05-0123456",
        "nightly-2026-12-06-0123456",
        // Not a full Nightly name: never the newest.
        "nightly-2026-12-09",
        &format!("sdk-{BUILD}"),
        &format!("sdk-{twin}"),
        "sdk-0123456",
    ];
    let trust = Trust {
        list: Some(listing(base.path(), &tags)),
        ..Trust::empty()
    };
    let source = Base::Folder(base.path().to_owned());
    assert_eq!(resolve(&source, &trust, "nightly").unwrap(), BUILD);
    assert_eq!(
        resolve(&source, &trust, "nightly-2026-12-05").unwrap(),
        twin
    );
    let error = resolve(&source, &trust, "nightly-2026-12-07").unwrap_err();
    assert!(
        error.contains("offers no Nightly nightly-2026-12-07"),
        "{error}"
    );
    // A short sha names the listed SDK builds it starts; `sdk-0123456` names no full build.
    let names = tags.map(str::to_owned);
    let error = sdk_starting(&names, "0123456").unwrap_err();
    assert!(error.contains("names 2 SDK builds"), "{error}");
    assert_eq!(sdk_starting(&names, "0123456789").unwrap(), BUILD);
    assert!(
        sdk_starting(&names[5..], "0123456")
            .unwrap_err()
            .contains("no SDK release for a build starting 0123456")
    );
}

/// Serves `roots[i]`'s files as `http://127.0.0.1:<port>/<i>/<path>`: the port.
fn serve(roots: Vec<PathBuf>) -> u16 {
    serve_then(roots, Box::new(|| {}))
}

/// As [`serve`], running `first` before it answers the first request.
fn serve_then(roots: Vec<PathBuf>, first: Box<dyn FnOnce() + Send>) -> u16 {
    use std::io::{BufRead, BufReader, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let mut first = Some(first);
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let mut header = String::new();
            while reader.read_line(&mut header).unwrap() > 2 {
                header.clear();
            }
            if let Some(first) = first.take() {
                first();
            }
            let path = line.split(' ').nth(1).unwrap_or_default();
            let body = path
                .trim_start_matches('/')
                .split_once('/')
                .and_then(|(i, rest)| fs::read(roots[i.parse::<usize>().ok()?].join(rest)).ok());
            let _ = match body {
                Some(body) => write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                )
                .and_then(|()| stream.write_all(&body)),
                None => stream.write_all(
                    b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                ),
            };
        }
    });
    port
}

/// Horizon's hosts are tried in order, file by file: a host serving a wrong `sdk.json` or a wrong
/// archive is passed over for the next one's, as one serving none is. They are asked over https
/// only, redirects included.
#[test]
fn a_wrong_copy_on_one_host_falls_over_to_the_next() {
    let (good, key) = release(None);
    let bad = tempfile::tempdir().unwrap();
    let (from, to) = (
        good.path().join(format!("sdk-{BUILD}")),
        bad.path().join(format!("sdk-{BUILD}")),
    );
    fs::create_dir_all(&to).unwrap();
    for entry in fs::read_dir(&from).unwrap() {
        let entry = entry.unwrap();
        fs::copy(entry.path(), to.join(entry.file_name())).unwrap();
    }
    let index = fs::read_to_string(to.join(sdk::INDEX)).unwrap();
    fs::write(to.join(sdk::INDEX), index.replacen("\"ab\"", "\"cd\"", 1)).unwrap();
    let mut archive = fs::read(to.join(API_SOURCE)).unwrap();
    archive[0] ^= 1;
    fs::write(to.join(API_SOURCE), archive).unwrap();
    let port = serve(vec![bad.path().to_owned(), good.path().to_owned()]);
    let base = Base::Dist {
        bases: (0..2)
            .map(|i| format!("http://127.0.0.1:{port}/{i}/{{tag}}/{{file}}"))
            .collect(),
        records: PathBuf::new(),
    };
    let project = tempfile::tempdir().unwrap();
    let dir = project.path().join(DIR);
    fetch(&base, &trusting(key), BUILD, &dir, true).unwrap();
    assert!(dir.join("api/deps/a.rmeta").is_file());
    let url = format!("http://127.0.0.1:{port}/1/sdk-{BUILD}/{}", sdk::INDEX);
    assert!(dist_agent(&url, true).get(&url).call().is_err());
    assert!(dist_agent(&url, false).get(&url).call().is_ok());
}

/// Horizon's hosts are the releases list's bases once there is one, and the built-in ones before.
#[test]
fn the_hosts_are_the_lists_bases_once_there_is_one() {
    let base = Base::Dist {
        bases: vec!["https://built.in/{tag}/{file}".into()],
        records: PathBuf::new(),
    };
    let urls = |trust: &Trust| -> Vec<String> {
        base.hosts(trust)
            .iter()
            .map(|host| host.url("t", "f"))
            .collect()
    };
    let mut trust = Trust::empty();
    assert_eq!(urls(&trust), ["https://built.in/t/f"]);
    let mut list = listing(Path::new("nowhere"), &[]);
    list.bases = vec!["https://moved.to/{tag}/{file}".into()];
    trust.list = Some(list);
    assert_eq!(urls(&trust), ["https://moved.to/t/f"]);
}

/// A cached SDK authorizes no new download by itself: once the roles no longer hold the key that
/// signed it, its missing build data is refused, and under that key it is still fetched.
#[test]
fn a_cached_sdk_is_checked_again_before_it_authorizes_a_download() {
    let (base, key) = release(None);
    let source = Base::Folder(base.path().to_owned());
    let project = tempfile::tempdir().unwrap();
    let dir = project.path().join(CACHE).join(BUILD);
    fetch(&source, &trusting(key), BUILD, &dir, false).unwrap();
    let cached = || [STAMP, sdk::INDEX, SURFACE].map(|name| fs::read(dir.join(name)).unwrap());
    let before = cached();
    let rotated = release_in(tempfile::tempdir().unwrap().path(), BUILD, None);
    // The cache stays stamped under the old key throughout, as if another call had restored it:
    // each fetch is still checked under the rotated key, and refused.
    for _ in 0..2 {
        let error = build_data_from(&source, &trusting(rotated), project.path(), BUILD)
            .unwrap_err()
            .to_string();
        assert!(error.contains("signature doesn't match"), "{error}");
        assert_eq!(data_folders(&dir).count(), 0);
        // A failed fetch leaves the cache as it was, for offline reads, and no staging folder.
        assert_eq!(cached(), before);
        assert_eq!(fs::read_dir(dir.parent().unwrap()).unwrap().count(), 1);
    }
    // A cache kept without its signature (from before they were kept) is fetched again, and the
    // checked files replace it.
    for name in [horizon_release_sign::SUMS, horizon_release_sign::SIGNATURE] {
        fs::remove_file(dir.join(name)).unwrap();
    }
    let into = build_data_from(&source, &trusting(key), project.path(), BUILD).unwrap();
    assert!(into.is_dir());
    assert!(dir.join(horizon_release_sign::SIGNATURE).is_file());
    assert_eq!(fs::read_dir(dir.parent().unwrap()).unwrap().count(), 1);
}

/// Unpacked build data is used only while the `sdk.json` it came from still checks: not once the
/// roles no longer hold its key, nor while the list pins another archive. It stays for a later check.
#[test]
fn unpacked_build_data_is_checked_again_before_use() {
    let (base, key) = release(None);
    let source = Base::Folder(base.path().to_owned());
    let project = tempfile::tempdir().unwrap();
    let into = build_data_from(&source, &trusting(key), project.path(), BUILD).unwrap();
    let gone = Base::Folder(project.path().join("nowhere"));
    assert_eq!(
        build_data_from(&gone, &trusting(key), project.path(), BUILD).unwrap(),
        into
    );
    let rotated = release_in(tempfile::tempdir().unwrap().path(), BUILD, None);
    assert!(build_data_from(&gone, &trusting(rotated), project.path(), BUILD).is_err());
    let tag = format!("sdk-{BUILD}");
    let listed = || listing(base.path(), &[&tag]);
    let trust = |list| Trust {
        list: Some(list),
        ..Trust::empty()
    };
    assert_eq!(
        build_data_from(&gone, &trust(listed()), project.path(), BUILD).unwrap(),
        into
    );
    let mut other = listed();
    let pin = other.tags[0]
        .files
        .iter_mut()
        .find(|f| f.name == build_data::ARCHIVE)
        .unwrap();
    pin.sha256 = "00".repeat(32);
    assert!(build_data_from(&gone, &trust(other), project.path(), BUILD).is_err());
    assert!(into.join("deps/a.rmeta").is_file());
}

/// A listed SDK's surface, API source and build data must be the files the releases list pins,
/// not only the ones its `sdk.json` pins.
#[test]
fn a_listed_sdk_file_must_be_the_one_the_list_pins() {
    let (base, _) = release(None);
    let source = Base::Folder(base.path().to_owned());
    let tag = format!("sdk-{BUILD}");
    for name in [SURFACE, API_SOURCE, build_data::ARCHIVE] {
        let mut list = listing(base.path(), &[&tag]);
        let pin = list.tags[0]
            .files
            .iter_mut()
            .find(|f| f.name == name)
            .unwrap();
        pin.sha256 = "00".repeat(32);
        let trust = Trust {
            list: Some(list),
            ..Trust::empty()
        };
        let project = tempfile::tempdir().unwrap();
        let error = if name == build_data::ARCHIVE {
            build_data_from(&source, &trust, project.path(), BUILD)
                .unwrap_err()
                .to_string()
        } else {
            fetch(&source, &trust, BUILD, &project.path().join(DIR), true).unwrap_err()
        };
        assert!(
            error.contains(&format!("pin different {name} files")),
            "{name}: {error}"
        );
    }
}

/// On Horizon's hosts only the signed releases list names a Nightly: with none, `nightly` is
/// refused rather than read from an unsigned pointer.
#[test]
fn a_nightly_needs_the_signed_list_on_horizons_hosts() {
    let base = Base::Dist {
        bases: vec!["http://127.0.0.1:9/{tag}/{file}".into()],
        records: PathBuf::new(),
    };
    let trust = Trust::empty();
    for text in ["nightly", "nightly-2026-12-06"] {
        let error = resolve(&base, &trust, text).unwrap_err();
        assert!(
            error.contains("only Horizon's signed releases list names"),
            "{error}"
        );
    }
}

/// A cached listed SDK is checked against today's list before it authorizes a download: once the
/// list pins another `sdk.json`, the cached one is fetched again, and refused.
#[test]
fn a_cached_listed_sdk_is_checked_against_todays_list() {
    let (base, _) = release(None);
    let source = Base::Folder(base.path().to_owned());
    let tag = format!("sdk-{BUILD}");
    let list = listing(base.path(), &[&tag]);
    let trust = |list: Releases| Trust {
        list: Some(list),
        ..Trust::empty()
    };
    let project = tempfile::tempdir().unwrap();
    let dir = project.path().join(CACHE).join(BUILD);
    fetch(&source, &trust(list.clone()), BUILD, &dir, false).unwrap();
    let mut moved = list.clone();
    let pin = moved.tags[0]
        .files
        .iter_mut()
        .find(|f| f.name == sdk::INDEX)
        .unwrap();
    pin.sha256 = "00".repeat(32);
    let error = build_data_from(&source, &trust(moved), project.path(), BUILD)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("is not the one Horizon's releases list pins"),
        "{error}"
    );
    build_data_from(&source, &trust(list), project.path(), BUILD).unwrap();
}

/// A leftover staging folder at the name a retry would take first, stamped under the old key, is
/// passed over: the retry still fetches and checks under today's roles.
#[test]
fn a_leftover_staging_folder_is_never_taken() {
    let (base, key) = release(None);
    let source = Base::Folder(base.path().to_owned());
    let project = tempfile::tempdir().unwrap();
    let dir = project.path().join(CACHE).join(BUILD);
    let leftover = dir.with_file_name(format!(".{BUILD}-{}-0", std::process::id()));
    let made = project.path().join("made");
    fetch(&source, &trusting(key), BUILD, &made, false).unwrap();
    fetch(&source, &trusting(key), BUILD, &dir, false).unwrap();
    fs::rename(&made, &leftover).unwrap();
    let rotated = release_in(tempfile::tempdir().unwrap().path(), BUILD, None);
    let error = build_data_from(&source, &trusting(rotated), project.path(), BUILD)
        .unwrap_err()
        .to_string();
    assert!(error.contains("signature doesn't match"), "{error}");
    assert!(leftover.join(STAMP).is_file());
}

/// A swap that fails between its two moves puts the old entry back, whole and stamped, without the
/// marker that dated it.
#[test]
fn a_failed_swap_puts_the_old_entry_back() {
    let (base, key) = release(None);
    let project = tempfile::tempdir().unwrap();
    let dir = project.path().join(CACHE).join(BUILD);
    let source = Base::Folder(base.path().to_owned());
    fetch(&source, &trusting(key), BUILD, &dir, false).unwrap();
    let before = fs::read(dir.join(sdk::INDEX)).unwrap();
    // There is no staging folder to move in, so the second move fails.
    publish(&dir.with_file_name(".gone"), &dir).unwrap_err();
    assert_eq!(fs::read_to_string(dir.join(STAMP)).unwrap(), BUILD);
    assert_eq!(fs::read(dir.join(sdk::INDEX)).unwrap(), before);
    assert!(markers(&dir).is_empty(), "{:?}", markers(&dir));
    assert_eq!(fs::read_dir(dir.parent().unwrap()).unwrap().count(), 1);
}

/// A retry clears this build's staging folders (and their `-old` entries) older than a day, and
/// keeps young ones and folders of other names.
#[cfg(unix)]
#[test]
fn a_retry_clears_only_staging_folders_older_than_a_day() {
    let (base, key) = release(None);
    let source = Base::Folder(base.path().to_owned());
    let project = tempfile::tempdir().unwrap();
    let dir = project.path().join(CACHE).join(BUILD);
    fetch(&source, &trusting(key), BUILD, &dir, false).unwrap();
    // A cache without its kept signature is fetched again: a retry.
    fs::remove_file(dir.join(horizon_release_sign::SIGNATURE)).unwrap();
    let day = std::time::Duration::from_secs(24 * 60 * 60);
    let cases = [
        (format!(".{BUILD}-1-0"), 2 * day, false),
        (format!(".{BUILD}-1-1-old"), 2 * day, false),
        (format!(".{BUILD}-2-0"), day / 2, true),
        (format!(".{BUILD}-notes"), 2 * day, true),
    ];
    for (name, age, _) in &cases {
        let folder = dir.with_file_name(name);
        fs::create_dir(&folder).unwrap();
        let modified = std::time::SystemTime::now() - *age;
        fs::File::open(&folder)
            .unwrap()
            .set_modified(modified)
            .unwrap();
    }
    build_data_from(&source, &trusting(key), project.path(), BUILD).unwrap();
    for (name, _, kept) in &cases {
        assert_eq!(dir.with_file_name(name).exists(), *kept, "{name}");
    }
}

/// A cache miss never deletes the cache entry. One another call publishes while this fetch runs
/// gives way to this one's whole entry, and a miss whose fetch fails leaves the entry as it was.
#[test]
fn a_cache_miss_never_deletes_the_cache_entry() {
    let (base, key) = release(None);
    let project = tempfile::tempdir().unwrap();
    let dir = project.path().join(DIR);
    // Another call's whole, stamped entry, published as this fetch asks for its first file.
    let theirs = project.path().join("theirs");
    let folder = Base::Folder(base.path().to_owned());
    fetch(&folder, &trusting(key), BUILD, &theirs, false).unwrap();
    let to = dir.clone();
    let port = serve_then(
        vec![base.path().to_owned()],
        Box::new(move || fs::rename(theirs, to).unwrap()),
    );
    let source = Base::Url(format!("http://127.0.0.1:{port}/0"));
    fetch(&source, &trusting(key), BUILD, &dir, false).unwrap();
    assert_eq!(fs::read_to_string(dir.join(STAMP)).unwrap(), BUILD);
    Index::read(&fs::read(dir.join(sdk::INDEX)).unwrap(), BUILD).unwrap();
    assert!(dir.join(SURFACE).is_file());
    // A miss for a build with no release leaves the entry stamped for this one.
    let other = "89abcdef0123456789abcdef0123456789abcdef";
    fetch(&folder, &trusting(key), other, &dir, false).unwrap_err();
    assert_eq!(fs::read_to_string(dir.join(STAMP)).unwrap(), BUILD);
    assert!(dir.join(SURFACE).is_file());
}

/// An entry set aside mid-swap is dated now, however old it was, so another call's cleanup of
/// day-old staging folders leaves it for the swap to finish or undo.
#[cfg(unix)]
#[test]
fn an_entry_set_aside_outlives_the_cleanup() {
    let (base, key) = release(None);
    let project = tempfile::tempdir().unwrap();
    let dir = project.path().join(CACHE).join(BUILD);
    fetch(
        &Base::Folder(base.path().to_owned()),
        &trusting(key),
        BUILD,
        &dir,
        false,
    )
    .unwrap();
    let day = std::time::Duration::from_secs(24 * 60 * 60);
    let old = std::time::SystemTime::now() - 2 * day;
    fs::File::open(&dir).unwrap().set_modified(old).unwrap();
    // The first move of a swap whose second hasn't happened yet.
    let aside = dir.with_file_name(format!(".{BUILD}-1-0-old"));
    assert!(set_aside(&dir, &aside).unwrap().is_some());
    // Another call's cleanup runs now.
    let staging = claim_staging(&dir, BUILD).unwrap();
    assert!(aside.join(STAMP).is_file());
    fs::remove_dir(staging).unwrap();
}

/// Setting an entry aside dates it with a new file only: a link already in the marker's place,
/// to a file outside the cache, is never opened, and that file stays as it was.
#[cfg(unix)]
#[test]
fn setting_an_entry_aside_never_opens_a_link_in_it() {
    let (base, key) = release(None);
    let project = tempfile::tempdir().unwrap();
    let dir = project.path().join(CACHE).join(BUILD);
    fetch(
        &Base::Folder(base.path().to_owned()),
        &trusting(key),
        BUILD,
        &dir,
        false,
    )
    .unwrap();
    let outside = project.path().join("outside");
    fs::write(&outside, b"keep me").unwrap();
    for name in [
        ".aside".to_owned(),
        format!(".aside-{}-0", std::process::id()),
    ] {
        std::os::unix::fs::symlink(&outside, dir.join(name)).unwrap();
    }
    let aside = dir.with_file_name(format!(".{BUILD}-1-0-old"));
    assert!(set_aside(&dir, &aside).unwrap().is_some());
    assert_eq!(fs::read(&outside).unwrap(), b"keep me");
}

/// The names in the entry `dir` that a swap left behind: its markers.
fn markers(dir: &Path) -> Vec<String> {
    fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with(".aside"))
        .collect()
}

/// A swap that can't put its entry in place, with no old entry to put back, fails and asks for a
/// rerun: whatever another call may have put there meanwhile is never taken.
#[test]
fn a_swap_with_nothing_to_put_back_fails_closed() {
    let project = tempfile::tempdir().unwrap();
    let dir = project.path().join(CACHE).join(BUILD);
    fs::create_dir_all(dir.parent().unwrap()).unwrap();
    let error = publish(&dir.with_file_name(".gone"), &dir).unwrap_err();
    assert!(error.contains("run this again"), "{error}");
    assert!(!dir.exists());
}

/// An entry that can't be moved aside stays where it is, without a marker.
#[test]
fn an_entry_that_cant_move_aside_keeps_no_marker() {
    let (base, key) = release(None);
    let project = tempfile::tempdir().unwrap();
    let dir = project.path().join(CACHE).join(BUILD);
    fetch(
        &Base::Folder(base.path().to_owned()),
        &trusting(key),
        BUILD,
        &dir,
        false,
    )
    .unwrap();
    let aside = dir.with_file_name(format!(".{BUILD}-1-0-old"));
    fs::create_dir(&aside).unwrap();
    fs::write(aside.join("taken"), b"").unwrap();
    set_aside(&dir, &aside).unwrap_err();
    assert_eq!(fs::read_to_string(dir.join(STAMP)).unwrap(), BUILD);
    assert!(markers(&dir).is_empty(), "{:?}", markers(&dir));
}

/// A kept SDK is used only while it still checks under today's trust: its `sdk.json` under today's
/// keys or list, its surface the one that index lists, and the list's pins for its surface and API
/// source that index's own. Otherwise it is fetched again (here from nowhere, so refused).
#[test]
fn a_kept_sdk_is_used_only_while_it_still_checks() {
    let (base, key) = release(None);
    let project = tempfile::tempdir().unwrap();
    let dir = project.path().join(DIR);
    fetch(
        &Base::Folder(base.path().to_owned()),
        &trusting(key),
        BUILD,
        &dir,
        true,
    )
    .unwrap();
    let gone = Base::Folder(project.path().join("nowhere"));
    let reuse = |trust: &Trust| fetch(&gone, trust, BUILD, &dir, true).map(|sdk| sdk.build);
    assert_eq!(reuse(&trusting(key)).unwrap(), BUILD);
    let rotated = release_in(tempfile::tempdir().unwrap().path(), BUILD, None);
    assert!(reuse(&trusting(rotated)).is_err());
    // A surface of the same size with other bytes.
    let surface = fs::read(dir.join(SURFACE)).unwrap();
    let mut other = surface.clone();
    let at = other.len() - 3;
    other[at] ^= 1;
    fs::write(dir.join(SURFACE), &other).unwrap();
    assert!(reuse(&trusting(key)).is_err());
    fs::write(dir.join(SURFACE), &surface).unwrap();
    let tag = format!("sdk-{BUILD}");
    let listed = |moved: Option<&str>| {
        let mut list = listing(base.path(), &[&tag]);
        if let Some(name) = moved {
            let pin = list.tags[0].files.iter_mut();
            pin.filter(|f| f.name == name)
                .for_each(|f| f.sha256 = "00".repeat(32));
        }
        Trust {
            list: Some(list),
            ..Trust::empty()
        }
    };
    assert_eq!(reuse(&listed(None)).unwrap(), BUILD);
    for name in [SURFACE, API_SOURCE] {
        assert!(reuse(&listed(Some(name))).is_err(), "{name}");
    }
}

/// Records whose roles can't be read.
fn damage_records(records: &Path) {
    let state = dist_store::state_dir(records, &Anchor::built_in());
    fs::create_dir_all(&state).unwrap();
    fs::write(state.join(".lock"), "").unwrap();
    fs::write(state.join("roles.json"), "damaged").unwrap();
}

/// Offline, a pinned SDK is used only while today's trust vouches for it: one signed with a key
/// the built-in roles don't name is refused, and so is every SDK when the records can't be read.
#[test]
fn a_pinned_sdk_the_built_in_roles_dont_vouch_for_is_refused() {
    let (base, key) = release(None);
    let project = tempfile::tempdir().unwrap();
    fs::write(
        project.path().join(MANIFEST),
        format!(
            "id='example'\nname='Example'\nversion='0.1.0'\napi='0.2'\ncapabilities=['registries']\n\
             [native]\ngame='26.3'\nhorizon='{BUILD}'\nmixins='{}'\n",
            "b".repeat(40)
        ),
    )
    .unwrap();
    let dir = project.path().join(DIR);
    fetch(
        &Base::Folder(base.path().to_owned()),
        &trusting(key),
        BUILD,
        &dir,
        true,
    )
    .unwrap();
    let records = project.path().join("records");
    let offline = Base::Dist {
        bases: Vec::new(),
        records: records.clone(),
    };
    assert!(ensure_sdk_from(&offline, project.path()).is_err());
    assert!(dir.join(sdk::INDEX).is_file());
    damage_records(&records);
    assert!(ensure_sdk_from(&offline, project.path()).is_err());
}

/// Unpacked build data is used only when its stamp names the archive the index in use lists:
/// build data from another archive is unpacked again where that archive can be fetched, and
/// refused where it can't.
#[test]
fn unpacked_build_data_is_bound_to_its_archive() {
    let (base, key) = release(None);
    let source = Base::Folder(base.path().to_owned());
    let project = tempfile::tempdir().unwrap();
    let into = build_data_from(&source, &trusting(key), project.path(), BUILD).unwrap();
    let stamp = into.join(BUILD_DATA_STAMP);
    let archive = base
        .path()
        .join(format!("sdk-{BUILD}"))
        .join(build_data::ARCHIVE);
    let sha = format!("{:x}", Sha256::digest(fs::read(archive).unwrap()));
    assert_eq!(fs::read_to_string(&stamp).unwrap(), sha);
    let gone = Base::Folder(project.path().join("nowhere"));
    assert_eq!(
        build_data_from(&gone, &trusting(key), project.path(), BUILD).unwrap(),
        into
    );
    fs::write(&stamp, "00".repeat(32)).unwrap();
    fs::write(into.join("stale"), "").unwrap();
    assert!(build_data_from(&gone, &trusting(key), project.path(), BUILD).is_err());
    let again = build_data_from(&source, &trusting(key), project.path(), BUILD).unwrap();
    assert_eq!(again, into);
    assert!(!into.join("stale").exists() && into.join("deps/a.rmeta").is_file());
    assert_eq!(fs::read_to_string(&stamp).unwrap(), sha);
}

/// Build data kept from before its stamp is never used as it is: it is unpacked again where its
/// release can be fetched. Under lists that no longer offer its release it is refused, naming the
/// newer build to move to, and stays on disk.
#[test]
fn unstamped_build_data_is_unpacked_again_or_refused() {
    let (base, key) = release(None);
    let project = tempfile::tempdir().unwrap();
    let source = Base::Folder(base.path().to_owned());
    let keyed = build_data_from(&source, &trusting(key), project.path(), BUILD).unwrap();
    fs::remove_file(keyed.join(BUILD_DATA_STAMP)).unwrap();
    // As build data unpacked before the stamps was kept: `build-data/`, unstamped.
    let into = keyed.with_file_name(BUILD_DATA);
    fs::rename(&keyed, &into).unwrap();
    let gone = Base::Folder(project.path().join("nowhere"));
    assert!(build_data_from(&gone, &trusting(key), project.path(), BUILD).is_err());
    assert!(into.join("deps/a.rmeta").is_file());
    // Lists that offer only a newer Nightly: the old release is gone.
    let newer = "89abcdef0123456789abcdef0123456789abcdef";
    let hosts = tempfile::tempdir().unwrap();
    release_in(hosts.path(), newer, Some("nightly-2026-12-08"));
    let tags = ["nightly-2026-12-08-89abcde", &format!("sdk-{newer}")];
    let trust = Trust {
        keys: vec![key],
        kept_keys: vec![key],
        list: Some(listing(hosts.path(), &tags)),
        ..Trust::empty()
    };
    let moved = Base::Folder(hosts.path().to_owned());
    let BuildDataError::MovedOn(why) =
        build_data_from(&moved, &trust, project.path(), BUILD).unwrap_err()
    else {
        panic!("the release every host lacks has moved on");
    };
    let error = moved_on(&moved, &trust, BUILD, why);
    assert!(
        error.contains(&format!("update --horizon {newer}")),
        "{error}"
    );
    assert!(into.join("deps/a.rmeta").is_file());
}

/// A superseded releases list authorises no new SDK download, from `HORIZON_SDK_BASE` or anywhere,
/// though today's roles' keys signed it; an SDK kept from before is still used while those keys
/// vouch for it.
#[test]
fn a_superseded_list_authorises_no_new_download() {
    let (base, key) = release(None);
    let source = Base::Folder(base.path().to_owned());
    let project = tempfile::tempdir().unwrap();
    let records = project.path().join("records");
    let mut snapshot = dist_store::snapshot(&records, &Anchor::built_in()).unwrap();
    snapshot.roles.releases = vec![key];
    snapshot.releases = Some(dist::Record::Superseded { epoch: 0 });
    let superseded = Trust::from_snapshot(&snapshot);
    let dir = project.path().join(CACHE).join(BUILD);
    let error = fetch(&source, &superseded, BUILD, &dir, false).unwrap_err();
    assert!(error.contains("isn't current"), "{error}");
    assert!(!dir.exists());
    fetch(&source, &trusting(key), BUILD, &dir, false).unwrap();
    let gone = Base::Folder(project.path().join("nowhere"));
    assert_eq!(
        fetch(&gone, &superseded, BUILD, &dir, false).unwrap().build,
        BUILD
    );
}

/// Each call downloads the build-data archive under a name of its own, so another call can't
/// rewrite the bytes it verified before it unpacks them: what sits at the shared name is never
/// written, read or removed.
#[test]
fn build_data_downloads_under_its_own_name() {
    let (base, key) = release(None);
    let source = Base::Folder(base.path().to_owned());
    let project = tempfile::tempdir().unwrap();
    let dir = project.path().join(CACHE).join(BUILD);
    fetch(&source, &trusting(key), BUILD, &dir, false).unwrap();
    let shared = dir.join(build_data::ARCHIVE);
    fs::write(&shared, "another call's download").unwrap();
    let into = build_data_from(&source, &trusting(key), project.path(), BUILD).unwrap();
    assert!(into.join("deps/a.rmeta").is_file());
    assert_eq!(
        fs::read_to_string(&shared).unwrap(),
        "another call's download"
    );
}

/// A build-data miss downloads new bytes, so it needs a current list as any new download does: an
/// SDK kept under today's roles alone names no new build data. Build data already unpacked from
/// its archive is still used under that list.
#[test]
fn a_build_data_miss_needs_a_current_list() {
    let (base, key) = release(None);
    let source = Base::Folder(base.path().to_owned());
    let project = tempfile::tempdir().unwrap();
    let records = project.path().join("records");
    let mut snapshot = dist_store::snapshot(&records, &Anchor::built_in()).unwrap();
    snapshot.roles.releases = vec![key];
    snapshot.releases = Some(dist::Record::Superseded { epoch: 0 });
    let superseded = Trust::from_snapshot(&snapshot);
    let dir = project.path().join(CACHE).join(BUILD);
    fetch(&source, &trusting(key), BUILD, &dir, false).unwrap();
    let entry = || {
        let mut names: Vec<_> = (fs::read_dir(&dir).unwrap().flatten())
            .map(|e| e.file_name())
            .collect();
        names.sort();
        names
    };
    let before = entry();
    let error = build_data_from(&source, &superseded, project.path(), BUILD)
        .unwrap_err()
        .to_string();
    assert!(error.contains("isn't current"), "{error}");
    assert_eq!(entry(), before, "nothing was unpacked");
    let into = build_data_from(&source, &trusting(key), project.path(), BUILD).unwrap();
    let gone = Base::Folder(project.path().join("nowhere"));
    assert_eq!(
        build_data_from(&gone, &superseded, project.path(), BUILD).unwrap(),
        into
    );
}

/// Build data is unpacked into a folder named by its archive's full SHA-256, so two archives never
/// share one. Placing it removes nothing else: a folder starting with `build-data` may not be the
/// cache's own (the entry can be a link to another volume).
#[test]
fn build_data_is_kept_under_its_archives_name() {
    let (base, key) = release(None);
    let source = Base::Folder(base.path().to_owned());
    let project = tempfile::tempdir().unwrap();
    let dir = project.path().join(CACHE).join(BUILD);
    fetch(&source, &trusting(key), BUILD, &dir, false).unwrap();
    let archive = (base.path().join(format!("sdk-{BUILD}"))).join(build_data::ARCHIVE);
    let sha = format!("{:x}", Sha256::digest(fs::read(archive).unwrap()));
    let others = [
        dir.join("build-data-x"),
        dir.join(format!("build-data-{}", &sha[..16])),
        dir.join(BUILD_DATA),
    ];
    for other in &others {
        fs::create_dir_all(other).unwrap();
    }
    fs::write(dir.join(build_data::ARCHIVE), "a file").unwrap();
    let into = build_data_from(&source, &trusting(key), project.path(), BUILD).unwrap();
    assert_eq!(into, dir.join(format!("build-data-{sha}")));
    assert!(into.join("deps/a.rmeta").is_file());
    assert!(others.iter().all(|other| other.is_dir()));
    assert!(dir.join(build_data::ARCHIVE).is_file());
}

/// A stored releases list that newer roles superseded is no list to download by: reading the trust
/// (as `ensure_sdk` and `build_data` do) asks Horizon's hosts for the current one first.
#[test]
fn a_superseded_list_stored_refreshes_on_read() {
    use horizon_release_sign::dist::{Envelope, Kind};
    use std::sync::atomic::{AtomicBool, Ordering};
    let asked = std::sync::Arc::new(AtomicBool::new(false));
    let seen = asked.clone();
    let empty = tempfile::tempdir().unwrap();
    let port = serve_then(
        vec![empty.path().to_owned()],
        Box::new(move || seen.store(true, Ordering::SeqCst)),
    );
    let home = tempfile::tempdir().unwrap();
    let records = home.path().join("dist");
    let anchor = Anchor::built_in();
    dist_store::private_dir(&records, &anchor).unwrap();
    // A list of epoch 0, below the built-in roles' epoch 1: read back as superseded.
    let state = dist_store::state_dir(&records, &anchor);
    let body = br#"{"tags": [], "bases": []}"#;
    let payload = dist::make_payload(Kind::Releases, 0, 1, "2026-12-07", body).unwrap();
    fs::write(state.join(".lock"), "").unwrap();
    fs::write(
        state.join("releases.json"),
        Envelope::new(&payload).to_bytes(),
    )
    .unwrap();
    let stored = dist_store::snapshot(&records, &anchor).unwrap();
    assert_eq!(stored.releases, Some(dist::Record::Superseded { epoch: 0 }));
    let base = Base::Dist {
        bases: vec![format!("http://127.0.0.1:{port}/0/{{tag}}/{{file}}")],
        records: records.clone(),
    };
    Trust::read(&base, false).unwrap();
    assert!(asked.load(Ordering::SeqCst));
}

/// With no releases list stored, reading the trust asks Horizon's hosts first, even though the
/// built-in roles already name release keys: a new install starts from the list. Hosts that serve
/// nothing leave the built-in roles' keys for what is kept, and no list to download by, as offline.
#[test]
fn a_first_read_with_no_list_stored_refreshes() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let asked = std::sync::Arc::new(AtomicBool::new(false));
    let seen = asked.clone();
    let empty = tempfile::tempdir().unwrap();
    let port = serve_then(
        vec![empty.path().to_owned()],
        Box::new(move || seen.store(true, Ordering::SeqCst)),
    );
    let records = tempfile::tempdir().unwrap();
    let base = Base::Dist {
        bases: vec![format!("http://127.0.0.1:{port}/0/{{tag}}/{{file}}")],
        records: records.path().join("dist"),
    };
    let trust = Trust::read(&base, false).unwrap();
    assert!(asked.load(Ordering::SeqCst));
    assert!(trust.list.is_none());
    let release_key =
        horizon_release_sign::parse_keys("m++JJAsVOqwwVfOArWR4yvwctB7mxJbeapvFs2ZcUfw=").unwrap();
    assert!(trust.kept_keys.contains(&release_key[0]));
    assert!(!trust.keys.contains(&release_key[0]));
}

/// Build data that can't be used has moved on only when every host answers that its release is
/// gone: a base folder without it, an HTTP 404. A release that is served but fails its
/// checks, a host that can't be reached or answers with a server error, and a base folder that
/// isn't there all stay errors, so a mod is never moved past a release that may still be there.
#[test]
fn only_a_release_every_host_lacks_has_moved_on() {
    use std::io::Write;
    let (base, key) = release(None);
    let project = tempfile::tempdir().unwrap();
    let source = Base::Folder(base.path().to_owned());
    let into = build_data_from(&source, &trusting(key), project.path(), BUILD).unwrap();
    // Without its kept signature, nothing vouches for the entry: each read fetches it again.
    let dir = project.path().join(CACHE).join(BUILD);
    fs::remove_file(dir.join(horizon_release_sign::SIGNATURE)).unwrap();
    let read = |base: &Base, trust: &Trust| build_data_from(base, trust, project.path(), BUILD);
    let http = |ports: &[u16]| Base::Dist {
        bases: (ports.iter())
            .map(|port| format!("http://127.0.0.1:{port}/0/{{tag}}/{{file}}"))
            .collect(),
        records: PathBuf::new(),
    };
    let other =
        |error: BuildDataError| assert!(matches!(error, BuildDataError::Other(_)), "{error:?}");
    // Served, but signed with a key that isn't trusted.
    let rotated = release_in(tempfile::tempdir().unwrap().path(), BUILD, None);
    other(read(&source, &trusting(rotated)).unwrap_err());
    let untrusted = tempfile::tempdir().unwrap();
    release_in(untrusted.path(), BUILD, None);
    // No connection: port 0 is never listened on.
    other(read(&http(&[0]), &trusting(key)).unwrap_err());
    // A server error.
    let failing = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let failing_port = failing.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in failing.incoming() {
            let mut stream = stream.unwrap();
            let _ = stream.write_all(
                b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            );
        }
    });
    other(read(&http(&[failing_port]), &trusting(key)).unwrap_err());
    // One host lacks it, the other fails: not every host said it is gone.
    let empty = tempfile::tempdir().unwrap();
    let lacking = serve(vec![empty.path().to_owned()]);
    other(read(&http(&[lacking, 0]), &trusting(key)).unwrap_err());
    other(read(&http(&[lacking, failing_port]), &trusting(key)).unwrap_err());
    // A wrong copy before a host that lacks it: the wrong copy is what is said.
    let wrong = serve(vec![untrusted.path().to_owned()]);
    let error = read(&http(&[wrong, lacking]), &trusting(key)).unwrap_err();
    assert!(
        error.to_string().contains("signature doesn't match"),
        "{error}"
    );
    other(error);
    // A base folder that isn't there says nothing about the release.
    let nowhere = Base::Folder(project.path().join("nowhere"));
    other(read(&nowhere, &trusting(key)).unwrap_err());
    // Every host lacks it: an HTTP 404, a base folder without it.
    let error = read(&http(&[lacking]), &trusting(key)).unwrap_err();
    assert!(matches!(error, BuildDataError::MovedOn(_)), "{error:?}");
    let error = read(&Base::Folder(empty.path().to_owned()), &trusting(key)).unwrap_err();
    assert!(matches!(error, BuildDataError::MovedOn(_)), "{error:?}");
    assert!(into.join("deps/a.rmeta").is_file());
}

struct TestChain {
    root: horizon_release_sign::SigningKey,
    releases: horizon_release_sign::SigningKey,
}

impl TestChain {
    fn new() -> Self {
        Self {
            root: horizon_release_sign::SigningKey::generate().unwrap().0,
            releases: horizon_release_sign::SigningKey::generate().unwrap().0,
        }
    }

    fn anchor(&self) -> Anchor<'static> {
        use horizon_release_sign::dist::{Envelope, Kind, Root};
        let body = serde_json::json!({
            "root": {"keys": [self.root.public_base64()], "threshold": 1},
            "releases": [self.releases.public_base64()],
            "launcher": [],
            "registry": [],
            "floors": {"releases": 0, "registry": 0},
        });
        let payload =
            dist::make_payload(Kind::Roles, 1, 0, "2026-12-10", body.to_string().as_bytes())
                .unwrap();
        let mut envelope = Envelope::new(&payload);
        envelope.sign(Kind::Roles, &self.root).unwrap();
        let bytes: &'static [u8] = Box::leak(envelope.to_bytes().into_boxed_slice());
        let chain: &'static [&'static [u8]] = Box::leak(vec![bytes].into_boxed_slice());
        Anchor {
            root: Root::new(vec![self.root.public()], 1).unwrap(),
            chain,
        }
    }

    fn signed_releases(
        &self,
        epoch: u64,
        seq: u64,
        base: &Path,
        tags: &[&str],
        bases: &[&str],
        signer: &horizon_release_sign::SigningKey,
    ) -> Vec<u8> {
        use horizon_release_sign::dist::{Envelope, Kind};
        let list = listing(base, tags);
        let tags_json: Vec<_> = list
            .tags
            .iter()
            .map(|t| {
                let files: Vec<_> = t
                    .files
                    .iter()
                    .map(|f| {
                        serde_json::json!({
                            "name": f.name,
                            "sha256": f.sha256,
                            "size": f.size,
                        })
                    })
                    .collect();
                serde_json::json!({
                    "tag": t.tag,
                    "title": t.title,
                    "sums": "0".repeat(64),
                    "files": files,
                })
            })
            .collect();
        let body = serde_json::json!({
            "tags": tags_json,
            "bases": bases,
        });
        let payload = dist::make_payload(
            Kind::Releases,
            epoch,
            seq,
            "2026-12-13",
            body.to_string().as_bytes(),
        )
        .unwrap();
        let mut envelope = Envelope::new(&payload);
        envelope.sign(Kind::Releases, signer).unwrap();
        envelope.to_bytes()
    }

    fn seed_releases(records: &Path, anchor: &Anchor<'static>, bytes: &[u8]) {
        dist_store::private_dir(records, anchor).unwrap();
        let state = dist_store::state_dir(records, anchor);
        fs::write(state.join(".lock"), "").unwrap();
        fs::write(state.join("releases.json"), bytes).unwrap();
    }
}

/// As [`serve`], incrementing `releases_hits` on every request for `dist/releases.json`.
fn serve_counting(
    roots: Vec<PathBuf>,
    releases_hits: std::sync::Arc<std::sync::atomic::AtomicUsize>,
) -> u16 {
    use std::io::{BufRead, BufReader, Write};
    use std::sync::atomic::Ordering;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let mut header = String::new();
            while reader.read_line(&mut header).unwrap() > 2 {
                header.clear();
            }
            let path = line.split(' ').nth(1).unwrap_or_default();
            if path.ends_with("/dist/releases.json") {
                releases_hits.fetch_add(1, Ordering::SeqCst);
            }
            let body = path
                .trim_start_matches('/')
                .split_once('/')
                .and_then(|(i, rest)| fs::read(roots[i.parse::<usize>().ok()?].join(rest)).ok());
            let _ = match body {
                Some(body) => write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                )
                .and_then(|()| stream.write_all(&body)),
                None => stream.write_all(
                    b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                ),
            };
        }
    });
    port
}

/// A valid cached releases list from before an SDK was published refreshes once when that SDK tag
/// is missing, instead of falling straight through to `by_name` against the releases-list role key.
#[test]
fn a_stale_releases_list_refreshes_once_on_missing_sdk_tag() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let chain = TestChain::new();
    let anchor = chain.anchor();
    let host_dir = tempfile::tempdir().unwrap();
    // Signed with a separate release signing key, not the releases-list role key.
    let _release_key = release_in(host_dir.path(), BUILD, None);
    let hits = std::sync::Arc::new(AtomicUsize::new(0));
    let port = serve_counting(vec![host_dir.path().to_owned()], hits.clone());
    let base_url = format!("http://127.0.0.1:{port}/0/{{tag}}/{{file}}");

    let tag = format!("sdk-{BUILD}");
    let old_list = chain.signed_releases(1, 1, host_dir.path(), &[], &[], &chain.releases);
    let new_list = chain.signed_releases(1, 2, host_dir.path(), &[&tag], &[], &chain.releases);
    fs::create_dir_all(host_dir.path().join("dist")).unwrap();
    fs::write(host_dir.path().join("dist/releases.json"), &new_list).unwrap();

    let home = tempfile::tempdir().unwrap();
    let records = home.path().join("dist");
    TestChain::seed_releases(&records, &anchor, &old_list);
    let base = Base::Dist {
        bases: vec![base_url.clone()],
        records: records.clone(),
    };

    let trust = Trust::read_with(&base, anchor.clone(), false).unwrap();
    assert_eq!(hits.load(Ordering::SeqCst), 0);
    assert!(trust.list.as_ref().unwrap().tag(&tag).is_none());

    let project = tempfile::tempdir().unwrap();
    let dir = project.path().join(DIR);
    fetch(&base, &trust, BUILD, &dir, true).unwrap();
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    assert!(dir.join("api/deps/a.rmeta").is_file());

    // The refreshed list is now stored on disk: a subsequent read + fetch does not refresh again.
    let trust_again = Trust::read_with(&base, anchor.clone(), false).unwrap();
    assert!(trust_again.list.as_ref().unwrap().tag(&tag).is_some());
    fetch(
        &base,
        &trust_again,
        BUILD,
        &project.path().join("other"),
        false,
    )
    .unwrap();
    assert_eq!(hits.load(Ordering::SeqCst), 1);

    // `build_data_from` also refreshes once on a missing tag and uses the refreshed pins.
    let home2 = tempfile::tempdir().unwrap();
    let records2 = home2.path().join("dist");
    TestChain::seed_releases(&records2, &anchor, &old_list);
    let base2 = Base::Dist {
        bases: vec![base_url],
        records: records2,
    };
    let trust2 = Trust::read_with(&base2, anchor, false).unwrap();
    let project2 = tempfile::tempdir().unwrap();
    let into = build_data_from(&base2, &trust2, project2.path(), BUILD).unwrap();
    assert_eq!(hits.load(Ordering::SeqCst), 2);
    assert!(into.join("deps/a.rmeta").is_file());
}

/// Refreshing on a missing SDK tag preserves signature verification, rollback protection, and the
/// once-per-read refresh bound before falling back to `by_name`.
#[test]
fn a_missing_sdk_tag_refresh_preserves_signature_and_rollback_checks() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let chain = TestChain::new();
    let anchor = chain.anchor();
    let host_dir = tempfile::tempdir().unwrap();
    let _release_key = release_in(host_dir.path(), BUILD, None);
    let hits = std::sync::Arc::new(AtomicUsize::new(0));
    let port = serve_counting(vec![host_dir.path().to_owned()], hits.clone());
    let base_url = format!("http://127.0.0.1:{port}/0/{{tag}}/{{file}}");

    let tag = format!("sdk-{BUILD}");
    let stored_list = chain.signed_releases(1, 2, host_dir.path(), &[], &[], &chain.releases);
    fs::create_dir_all(host_dir.path().join("dist")).unwrap();

    let home = tempfile::tempdir().unwrap();
    let records = home.path().join("dist");
    TestChain::seed_releases(&records, &anchor, &stored_list);
    let base = Base::Dist {
        bases: vec![base_url.clone()],
        records: records.clone(),
    };
    let project = tempfile::tempdir().unwrap();

    // A forged releases list (signed by an untrusted key) is refused; fallback checks signatures.
    let untrusted = horizon_release_sign::SigningKey::generate().unwrap().0;
    let forged = chain.signed_releases(1, 3, host_dir.path(), &[&tag], &[], &untrusted);
    fs::write(host_dir.path().join("dist/releases.json"), &forged).unwrap();
    let trust = Trust::read_with(&base, anchor.clone(), false).unwrap();
    let err = fetch(&base, &trust, BUILD, &project.path().join("forged"), false).unwrap_err();
    assert!(err.contains("signature doesn't match"), "{err}");
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    let snap = dist_store::snapshot(&records, &anchor).unwrap();
    assert_eq!(snap.list(dist::Kind::Releases).unwrap().seq, 2);

    // A rolled-back releases list (seq 1 < stored seq 2) is refused even when validly signed.
    let rollback = chain.signed_releases(1, 1, host_dir.path(), &[&tag], &[], &chain.releases);
    fs::write(host_dir.path().join("dist/releases.json"), &rollback).unwrap();
    let trust = Trust::read_with(&base, anchor.clone(), false).unwrap();
    let err = fetch(
        &base,
        &trust,
        BUILD,
        &project.path().join("rollback"),
        false,
    )
    .unwrap_err();
    assert!(err.contains("signature doesn't match"), "{err}");
    assert_eq!(hits.load(Ordering::SeqCst), 2);
    let snap = dist_store::snapshot(&records, &anchor).unwrap();
    assert_eq!(snap.list(dist::Kind::Releases).unwrap().seq, 2);

    // A reading that already refreshed does not refresh a second time when the tag is still absent.
    let still_missing = chain.signed_releases(1, 3, host_dir.path(), &[], &[], &chain.releases);
    fs::write(host_dir.path().join("dist/releases.json"), &still_missing).unwrap();
    let trust = Trust::read_with(&base, anchor, true).unwrap();
    assert_eq!(hits.load(Ordering::SeqCst), 3);
    let err = fetch(&base, &trust, BUILD, &project.path().join("missing"), false).unwrap_err();
    assert!(err.contains("signature doesn't match"), "{err}");
    assert_eq!(hits.load(Ordering::SeqCst), 3);
}
