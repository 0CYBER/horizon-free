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
        })
        .collect();
    Releases {
        tags,
        objects: Default::default(),
        links: serde_json::Value::Null,
        bases: Vec::new(),
    }
}

/// A listed SDK is checked against the releases list's pins, with no signature or key: the list
/// is the trust. A `sdk.json` other than the pinned one is refused.
#[test]
fn a_listed_sdk_is_checked_against_the_lists_pins() {
    let (base, _) = release(None);
    let folder = base.path().join(format!("sdk-{BUILD}"));
    fs::remove_file(folder.join(horizon_release_sign::SIGNATURE)).unwrap();
    let trust = Trust {
        keys: Vec::new(),
        list: Some(listing(base.path(), &[&format!("sdk-{BUILD}")])),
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
        keys: Vec::new(),
        list: Some(listing(base.path(), &tags)),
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
    let mut trust = Trust {
        keys: Vec::new(),
        list: None,
    };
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
        let error =
            build_data_from(&source, &trusting(rotated), project.path(), BUILD).unwrap_err();
        assert!(error.contains("signature doesn't match"), "{error}");
        assert!(!dir.join(BUILD_DATA).exists());
        // A failed fetch leaves the cache as it was, for offline reads, and no staging folder.
        assert_eq!(cached(), before);
        assert_eq!(fs::read_dir(dir.parent().unwrap()).unwrap().count(), 1);
    }
    // A cache kept without its signature (from before they were kept) is fetched again, and the
    // checked files replace it.
    for name in [horizon_release_sign::SUMS, horizon_release_sign::SIGNATURE] {
        fs::remove_file(dir.join(name)).unwrap();
    }
    build_data_from(&source, &trusting(key), project.path(), BUILD).unwrap();
    assert!(dir.join(BUILD_DATA).is_dir());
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
        keys: Vec::new(),
        list: Some(list),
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
            keys: Vec::new(),
            list: Some(list),
        };
        let project = tempfile::tempdir().unwrap();
        let error = if name == build_data::ARCHIVE {
            build_data_from(&source, &trust, project.path(), BUILD).unwrap_err()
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
    let trust = Trust {
        keys: Vec::new(),
        list: None,
    };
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
        keys: Vec::new(),
        list: Some(list),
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
    let error = build_data_from(&source, &trust(moved), project.path(), BUILD).unwrap_err();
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
    let error = build_data_from(&source, &trusting(rotated), project.path(), BUILD).unwrap_err();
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
