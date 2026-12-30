use super::*;

#[test]
fn an_update_timeout_past_a_day_is_refused() {
    assert_eq!(seconds("90").unwrap(), Duration::from_secs(90));
    assert!(seconds("86400").is_ok());
    assert!(seconds("86401").is_err());
    assert!(seconds("18446744073709551615").is_err());
    assert!(seconds("0").is_err());
}
#[test]
fn windows_updates_choose_the_machine_architecture() {
    assert_eq!(
        assets_for("windows", "x86_64", false),
        &["horizon-windows-x64.zip"]
    );
    assert_eq!(
        assets_for("windows", "aarch64", false),
        &["horizon-windows-arm64.zip", "horizon-windows-x64.zip"]
    );
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "horizon-server-update-{name}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// An install as install.sh leaves it, with releases `tags`, the first in use.
#[cfg(unix)]
fn installed(name: &str, tags: &[&str]) -> Install {
    // Canonical, as `around` sees it (macOS's temporary folder is behind a link).
    let root = std::fs::canonicalize(scratch(name)).unwrap();
    for tag in tags {
        let release = root.join("releases").join(tag);
        std::fs::create_dir_all(&release).unwrap();
        std::fs::write(release.join("horizon-server"), tag).unwrap();
    }
    std::os::unix::fs::symlink(root.join("releases").join(tags[0]), root.join("current")).unwrap();
    Install { root }
}

/// Real junctions, in a folder whose name cmd would split on unquoted (`&`, no space so std doesn't
/// quote it): `current` moves from one release to the other and nothing else changes.
#[cfg(windows)]
#[test]
fn junctions_switch_in_a_folder_cmd_would_split() {
    let root = std::env::temp_dir().join(format!(
        "horizon-server-junction-mc&co-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    for tag in ["v1", "v2", "v%3"] {
        let release = root.join("releases").join(tag);
        std::fs::create_dir_all(&release).unwrap();
        std::fs::write(release.join(exe("horizon-server")), tag).unwrap();
    }
    let install = Install { root: root.clone() };
    let running = root.join("current").join(exe("horizon-server"));
    install.switch("v1").unwrap();
    assert_eq!(std::fs::read_to_string(&running).unwrap(), "v1");
    install.switch("v2").unwrap();
    assert_eq!(std::fs::read_to_string(&running).unwrap(), "v2");
    assert!(root.join("current.switching").symlink_metadata().is_err());
    // Replacing the junction never touched the release it pointed at.
    let v1 = root.join("releases").join("v1").join(exe("horizon-server"));
    assert_eq!(std::fs::read_to_string(v1).unwrap(), "v1");
    // `%` keeps a meaning inside cmd's quotes: refused, and `current` stays where it was.
    let refused = install.switch("v%3").unwrap_err();
    assert!(refused.contains('%'), "{refused}");
    assert_eq!(std::fs::read_to_string(&running).unwrap(), "v2");
    // A rollback still goes to the release before the one in use.
    assert_eq!(install.previous().as_deref(), Some("v1"));
    assert!(root.join("current.switching").symlink_metadata().is_err());
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn a_junctions_paths_are_quoted_for_cmd() {
    assert_eq!(
        mklink_line(r#""D:\mc&co\current""#, r#""D:\mc&co\releases\v0.2.95""#),
        r#"/D /S /C "mklink /J "D:\mc&co\current" "D:\mc&co\releases\v0.2.95"""#
    );
}

#[test]
fn tags_compare_by_number() {
    assert!(newer("v2026.10.19", "v2026.10.18.27"));
    assert!(newer("v2026.10.18.27", "v2026.10.18.9"));
    assert!(newer("v2026.10.19.1", "v2026.10.19"));
    assert!(!newer("v2026.10.19", "v2026.10.19"));
    assert!(!newer("v2026.10.18", "v2026.10.19"));
    // An archive installed by hand: any release is newer, and it is never newer than one.
    assert!(newer("v2026.10.19", "local"));
    assert!(!newer("local", "v2026.10.19"));
}

#[test]
fn semver_tags_follow_every_date_tag() {
    // 0.2 follows the last date tags, whatever their numbers.
    assert!(newer("v0.2.0", "v2026.10.19.15"));
    assert!(newer("v0.2.0", "v2026.10.21"));
    assert!(!newer("v2026.10.19.15", "v0.2.0"));
    assert!(!newer("v2099.12.31.99", "v0.2.0"));
    // Within 0.2: patch, minor, and numbers compared as numbers.
    assert!(newer("v0.2.1", "v0.2.0"));
    assert!(!newer("v0.2.0", "v0.2.1"));
    assert!(newer("v0.2.10", "v0.2.9"));
    assert!(newer("v0.3.0", "v0.2.57"));
    assert!(newer("v1.0.0", "v0.99.0"));
    assert!(!newer("v0.2.0", "v0.2.0"));
    // A semver tag is a release: an archive installed by hand is older.
    assert!(newer("v0.2.0", "local"));
    assert!(!newer("local", "v0.2.0"));
}

#[test]
fn prereleases_come_before_their_release() {
    assert!(newer("v0.3.0", "v0.3.0-rc.1"));
    assert!(newer("v0.3.0-rc.1", "v0.2.9"));
    assert!(newer("v0.3.0-beta.2", "v0.3.0-beta.1"));
    assert!(newer("v0.3.0-beta.11", "v0.3.0-beta.2"));
    assert!(newer("v0.3.0-rc.1", "v0.3.0-beta.9"));
    assert!(newer("v0.3.0-beta.1", "v0.3.0-beta"));
    // Numbers come before words; any pre-release still follows every date tag.
    assert!(newer("v0.3.0-alpha", "v0.3.0-1"));
    assert!(newer("v0.2.1-beta.1", "v2026.10.21"));
    assert!(!newer("v0.2.1-beta.1", "v0.2.1"));
    // Not tags: a date tag with a suffix, an empty identifier.
    assert!(newer("v0.2.0", "v2026.10.21-x"));
    assert!(newer("v0.2.0", "v0.3.0-"));
    assert!(newer("v0.2.0", "v0.3.0-rc..1"));
}

#[test]
fn nightlies_follow_every_release() {
    let today = "nightly-2026-10-28-0c02067";
    assert!(newer(today, "v0.2.95"));
    assert!(newer(today, "v2026.10.21"));
    assert!(newer(today, "nightly-2026-10-27-1a2b3c4"));
    assert!(!newer("v0.2.95", today));
    assert!(newer(today, "local"));
    // Two builds of one day: neither is newer, but the one listed is the update.
    let later = "nightly-2026-10-28-9b772b2";
    assert!(!newer(later, today) && !newer(today, later));
    assert!(update_available(later, today));
    assert!(update_available(today, "v0.2.95"));
    assert!(!update_available(today, today));
    assert!(!update_available("v0.2.95", today));
    assert!(!update_available("nightly-2026-10-27-1a2b3c4", today));
    assert!(update_available("v0.2.96", "v0.2.95"));
    assert!(!update_available("v0.2.94", "v0.2.95"));
}

#[test]
fn pruning_orders_dated_and_semver_releases() {
    // `prune` sorts with `newer`: semver releases first, then the dated ones.
    let mut tags = vec!["v2026.10.19.15", "v0.2.1", "v2026.10.21", "v0.2.0", "local"];
    tags.sort_by(|a, b| {
        if newer(a, b) {
            std::cmp::Ordering::Less
        } else if newer(b, a) {
            std::cmp::Ordering::Greater
        } else {
            b.cmp(a)
        }
    });
    assert_eq!(
        tags,
        ["v0.2.1", "v0.2.0", "v2026.10.21", "v2026.10.19.15", "local"]
    );
}

#[test]
fn backup_names_are_valid() {
    let name = backup_name("v2026.10.19");
    assert_eq!(name, "before-v2026-10-19");
    crate::backup::file_name(std::time::SystemTime::now(), Some(&name)).unwrap();
}

#[cfg(unix)]
#[test]
fn switching_keeps_the_previous_release() {
    let install = installed("switch", &["v1", "v2"]);
    let exe = install.root.join("current/horizon-server");
    assert_eq!(Install::around(&exe), Some(install.clone()));
    assert_eq!(
        Install::around(&install.release("v2").join("horizon-server")),
        Some(install.clone())
    );
    assert_eq!(install.current().as_deref(), Some("v1"));
    assert_eq!(install.previous(), None);
    install.switch("v2").unwrap();
    assert_eq!(install.current().as_deref(), Some("v2"));
    assert_eq!(install.previous().as_deref(), Some("v1"));
    assert_eq!(std::fs::read_to_string(&exe).unwrap(), "v2");
    // Undoing it leaves `previous` as it was.
    install.switch_back("v1", None).unwrap();
    assert_eq!(install.current().as_deref(), Some("v1"));
    assert_eq!(install.previous(), None);
    install.switch("v2").unwrap();
    // Rolling back is a switch to the previous release, which then becomes the one to go back to.
    install.switch("v1").unwrap();
    assert_eq!(install.current().as_deref(), Some("v1"));
    assert_eq!(install.previous().as_deref(), Some("v2"));
    // Switching to the release in use changes nothing; to a missing one is refused.
    install.switch("v1").unwrap();
    assert_eq!(install.previous().as_deref(), Some("v2"));
    assert!(
        install
            .switch("v3")
            .unwrap_err()
            .contains("no horizon-server")
    );
    assert_eq!(install.current().as_deref(), Some("v1"));
    // A switch that cannot move `current` (a folder is where the new link goes) leaves both.
    std::fs::create_dir(install.root.join("current.switching")).unwrap();
    install.switch("v2").unwrap_err();
    assert_eq!(install.current().as_deref(), Some("v1"));
    assert_eq!(install.previous().as_deref(), Some("v2"));
    std::fs::remove_dir_all(&install.root).unwrap();
}

#[cfg(unix)]
#[test]
fn pruning_keeps_current_previous_and_the_newest_others() {
    let tags = [
        "v2026.10.19",
        "v2026.10.1",
        "v2026.10.2",
        "v2026.10.10",
        "v2026.10.18.3",
        "local",
    ];
    let install = installed("prune", &tags);
    // After a rollback `previous` can be any release, even the oldest.
    std::fs::write(install.root.join("previous"), "v2026.10.1\n").unwrap();
    std::fs::create_dir_all(install.root.join("releases/.v2026.10.20.unpacking")).unwrap();
    std::fs::write(install.root.join("releases/notes.txt"), "").unwrap();
    let left = || {
        let mut names: Vec<String> = std::fs::read_dir(install.root.join("releases"))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    };
    let (removed, failed) = install.prune(1);
    assert_eq!(removed, ["v2026.10.10", "v2026.10.2", "local"]);
    assert!(failed.is_empty());
    assert_eq!(
        left(),
        [
            ".v2026.10.20.unpacking",
            "notes.txt",
            "v2026.10.1",
            "v2026.10.18.3",
            "v2026.10.19"
        ]
    );
    assert_eq!(
        pruned(&removed, &failed),
        "Deleted old releases: v2026.10.10, v2026.10.2, local"
    );
    // Nothing more to delete at the same count; none at all kept besides current and previous.
    assert_eq!(install.prune(1), (Vec::new(), Vec::new()));
    assert_eq!(install.prune(0).0, ["v2026.10.18.3"]);
    assert_eq!(install.current().as_deref(), Some("v2026.10.19"));
    assert_eq!(install.previous().as_deref(), Some("v2026.10.1"));
    // Without a `current` nothing is deleted.
    std::fs::remove_file(install.root.join("current")).unwrap();
    assert_eq!(install.prune(0), (Vec::new(), Vec::new()));
    assert!(install.release("v2026.10.19").is_dir());
    std::fs::remove_dir_all(&install.root).unwrap();
}

#[cfg(unix)]
#[test]
#[ignore = "daily"]
fn an_archive_unpacks_beside_the_others_with_the_game_files_linked() {
    let install = installed("unpack", &["v1"]);
    let source = scratch("unpack-source");
    let inner = source.join("horizon-v2");
    std::fs::create_dir_all(&inner).unwrap();
    std::fs::write(inner.join("horizon-server"), "v2").unwrap();
    std::fs::write(inner.join("horizon-engine"), "engine").unwrap();
    let archive = source.join("horizon-server-linux-x86_64.tar.gz");
    let status = std::process::Command::new("tar")
        .arg("-czf")
        .arg(&archive)
        .arg("-C")
        .arg(&source)
        .arg("horizon-v2")
        .status()
        .unwrap();
    assert!(status.success());
    let release = unpack(&install, &archive, "v2").unwrap();
    assert_eq!(release, install.release("v2"));
    assert_eq!(
        std::fs::read_to_string(release.join("horizon-engine")).unwrap(),
        "engine"
    );
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(release.join("horizon-engine"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o111, 0o111);
    }
    assert_eq!(
        std::fs::canonicalize(release.join(".local/horizon-client")).unwrap(),
        std::fs::canonicalize(install.root.join("game-files/horizon-client")).unwrap()
    );
    // Not switched yet; nothing left behind; the release in use can't be unpacked over.
    assert_eq!(install.current().as_deref(), Some("v1"));
    assert!(!install.root.join("releases/.v2.unpacking").exists());
    assert!(
        unpack(&install, &archive, "v1")
            .unwrap_err()
            .contains("in use")
    );
    assert!(unpack(&install, &archive, "../x").is_err());
    let empty = source.join("empty.zip");
    zip::ZipWriter::new(std::fs::File::create(&empty).unwrap())
        .finish()
        .unwrap();
    assert!(
        unpack(&install, &empty, "v3")
            .unwrap_err()
            .contains("holds no horizon-server")
    );
    assert!(!install.release("v3").exists());
    std::fs::remove_dir_all(&install.root).unwrap();
    std::fs::remove_dir_all(&source).unwrap();
}

const SERVER: &str = "horizon-server-linux-x86_64.tar.gz";
const BASES: [&str; 2] = [
    "https://one.test/{tag}/{file}",
    "https://two.test/{tag}/{file}",
];

fn hex(byte: char) -> String {
    byte.to_string().repeat(64)
}

/// A snapshot whose releases list offers `tags` (each with the files named), whose roles'
/// release key is `key`.
fn listing(tags: &[(&str, &[&str])], key: &horizon_release_sign::SigningKey) -> Snapshot {
    use horizon_release_sign::dist::{Body, List, Record, Roles, Root};
    let tags: Vec<_> = tags
        .iter()
        .map(|(tag, files)| {
            let files: Vec<_> = files
                .iter()
                .map(|name| json!({"name": name, "sha256": hex('a'), "size": 7}))
                .collect();
            json!({"tag": tag, "title": tag, "sums": hex('b'), "files": files})
        })
        .collect();
    let body = json!({"tags": tags, "bases": BASES});
    let list = List {
        epoch: 1,
        seq: 1,
        digest: hex('c'),
        issued_at: None,
        body: Body::Releases(serde_json::from_value(body).unwrap()),
        bytes: Vec::new(),
    };
    let mut roles = Roles::from_root(Root::new(vec![key.public()], 1).unwrap());
    roles.epoch = 1;
    roles.releases = vec![key.public()];
    Snapshot {
        dir: PathBuf::new(),
        roles,
        releases: Some(Record::Current(list)),
        registry: None,
        refused: Vec::new(),
        failed: Vec::new(),
    }
}

fn offline(url: &str, _: usize) -> Result<Vec<u8>, String> {
    panic!("a listed release fetches nothing before its archive ({url})")
}

#[test]
fn the_newest_listed_build_for_this_computer_is_chosen_with_its_pin() {
    let (key, _) = horizon_release_sign::SigningKey::generate().unwrap();
    let snapshot = listing(
        &[
            ("v0.2.97", &[SERVER]),
            (
                "nightly-2026-12-06-bbbbbbb",
                &[SERVER, "horizon-macos-arm64.zip"],
            ),
            ("nightly-2026-12-07-ccccccc", &["horizon-macos-arm64.zip"]),
            ("sdk-0123456789012345678901234567890123456789", &[SERVER]),
            ("launcher@0.2.109", &[SERVER]),
        ],
        &key,
    );
    let chosen = choose(&snapshot, &[], None, &[SERVER], offline).unwrap();
    assert_eq!(
        chosen,
        Release {
            tag: "nightly-2026-12-06-bbbbbbb".into(),
            asset: SERVER.into(),
            urls: vec![
                format!("https://one.test/nightly-2026-12-06-bbbbbbb/{SERVER}"),
                format!("https://two.test/nightly-2026-12-06-bbbbbbb/{SERVER}"),
            ],
            sha256: hex('a'),
            size: Some(7),
        }
    );
    // The moving `nightly` means the newest; a listed tag by name takes its pin.
    assert_eq!(
        choose(&snapshot, &[], Some("nightly"), &[SERVER], offline).unwrap(),
        chosen
    );
    let older = choose(&snapshot, &[], Some("v0.2.97"), &[SERVER], offline).unwrap();
    assert_eq!((older.tag.as_str(), older.size), ("v0.2.97", Some(7)));
    // The later of two Nightlies of one day.
    let same_day = listing(
        &[
            ("nightly-2026-12-06-aaaaaaa", &[SERVER]),
            ("nightly-2026-12-06-bbbbbbb", &[SERVER]),
        ],
        &key,
    );
    let later = choose(&same_day, &[], None, &[SERVER], offline).unwrap();
    assert_eq!(later.tag, "nightly-2026-12-06-bbbbbbb");
}

#[test]
fn musl_update_refuses_glibc_before_downloading() {
    let (key, _) = horizon_release_sign::SigningKey::generate().unwrap();
    let snapshot = listing(&[("nightly-2026-12-06-bbbbbbb", &[SERVER])], &key);
    let error = choose(
        &snapshot,
        &[],
        None,
        assets_for("linux", "x86_64", true),
        offline,
    )
    .unwrap_err();
    assert!(error.contains("no build for this computer"), "{error}");
}

#[test]
fn without_a_verified_list_nothing_newest_is_offered() {
    let (key, _) = horizon_release_sign::SigningKey::generate().unwrap();
    let mut snapshot = listing(&[], &key);
    snapshot.releases = None;
    let error = choose(&snapshot, &[], None, &[SERVER], offline).unwrap_err();
    assert!(error.contains("no verified releases list"), "{error}");
    snapshot.releases = Some(dist::Record::Damaged("bad".into()));
    let error = choose(&snapshot, &[], None, &[SERVER], offline).unwrap_err();
    assert!(error.contains("damaged"), "{error}");
    // Not by name either: `offline` would panic at a fetch.
    let error = choose(&snapshot, &[], Some("v0.2.90"), &[SERVER], offline).unwrap_err();
    assert!(error.contains("damaged"), "{error}");
    // A list whose only archives for this computer are under a release, an incomplete Nightly
    // name, SDK or launcher tags offers no build: only a Nightly is ever the newest.
    let others = listing(
        &[
            ("v0.2.97", &[SERVER]),
            ("nightly-2026-12-09", &[SERVER]),
            ("nightly-2026-12-06-bbbbbbb", &["horizon-macos-arm64.zip"]),
            ("sdk-0123456789012345678901234567890123456789", &[SERVER]),
            ("launcher@0.2.109", &[SERVER]),
        ],
        &key,
    );
    let error = choose(&others, &[], None, &[SERVER], offline).unwrap_err();
    assert!(error.contains("no build for this computer"), "{error}");
}

#[test]
fn a_release_not_listed_installs_by_name_only_signed_for_its_tag_by_the_roles_key() {
    use horizon_release_sign::{SigningKey, sums_file};
    let (key, _) = SigningKey::generate().unwrap();
    let (other, _) = SigningKey::generate().unwrap();
    let snapshot = listing(&[("nightly-2026-12-07-ccccccc", &[SERVER])], &key);
    let sums = sums_file(&[(SERVER.to_string(), hex('d'))]);
    let sums = sums.as_bytes();
    // The hosts: the first base has nothing, the second serves `tag`'s files signed by `signer`
    // for `signed_for`.
    let hosts = |signer: &SigningKey, signed_for: &str, file: &'static str| {
        let line = signer.sign(signed_for, sums);
        move |url: &str, cap: usize| -> Result<Vec<u8>, String> {
            assert_eq!(cap, MAX_SUMS);
            let (host, rest) = url.trim_start_matches("https://").split_once('/').unwrap();
            match (host, rest.rsplit('/').next().unwrap()) {
                ("two.test", "SHA256SUMS") => Ok(sums.to_vec()),
                ("two.test", name) if name == file => Ok(line.as_bytes().to_vec()),
                _ => Err("404".into()),
            }
        }
    };
    let old = "nightly-2026-11-30-aaaaaaa";
    let chosen = choose(
        &snapshot,
        &[],
        Some(old),
        &[SERVER],
        hosts(&key, old, "SHA256SUMS.v2.sig"),
    )
    .unwrap();
    assert_eq!(
        (chosen.tag.as_str(), chosen.sha256.clone()),
        (old, hex('d'))
    );
    assert_eq!((chosen.size, chosen.urls.len()), (None, 2));
    // A release tag reads SHA256SUMS.sig; a dated snapshot, like a Nightly, its own.
    let ok = choose(
        &snapshot,
        &[],
        Some("v0.2.90"),
        &[SERVER],
        hosts(&key, "v0.2.90", "SHA256SUMS.sig"),
    );
    assert_eq!(ok.unwrap().tag, "v0.2.90");
    let snap = "snapshot-2026-11-29-bbbbbbb";
    let ok = choose(
        &snapshot,
        &[],
        Some(snap),
        &[SERVER],
        hosts(&key, snap, "SHA256SUMS.v2.sig"),
    );
    assert_eq!(ok.unwrap().tag, snap);
    // A base whose sums aren't signed for the tag is passed over for the next one's.
    let (wrong, right) = (other.sign(old, sums), key.sign(old, sums));
    let mixed = move |url: &str, _: usize| -> Result<Vec<u8>, String> {
        match url.rsplit('/').next().unwrap() {
            "SHA256SUMS" => Ok(sums.to_vec()),
            _ if url.contains("one.test") => Ok(wrong.as_bytes().to_vec()),
            _ => Ok(right.as_bytes().to_vec()),
        }
    };
    let found = choose(&snapshot, &[], Some(old), &[SERVER], mixed).unwrap();
    assert_eq!(found.sha256, hex('d'));
    // Another key, another tag's signature, or a Nightly's channel signature: refused.
    assert!(
        choose(
            &snapshot,
            &[],
            Some(old),
            &[SERVER],
            hosts(&other, old, "SHA256SUMS.v2.sig")
        )
        .is_err()
    );
    assert!(
        choose(
            &snapshot,
            &[],
            Some(old),
            &[SERVER],
            hosts(&key, "nightly-2026-12-07-ccccccc", "SHA256SUMS.v2.sig")
        )
        .is_err()
    );
    assert!(
        choose(
            &snapshot,
            &[],
            Some(old),
            &[SERVER],
            hosts(&key, old, "SHA256SUMS.sig")
        )
        .is_err()
    );
    // With no list, the built-in bases are asked.
    let mut bare = listing(&[], &key);
    bare.releases = None;
    let built_in = [BASES[1].to_string()];
    let found = choose(
        &bare,
        &built_in,
        Some(old),
        &[SERVER],
        hosts(&key, old, "SHA256SUMS.v2.sig"),
    )
    .unwrap();
    assert_eq!(found.urls, vec![format!("https://two.test/{old}/{SERVER}")]);
}

#[test]
fn a_download_takes_the_first_base_that_serves_the_pinned_bytes() {
    let install = Install {
        root: scratch("download-bases"),
    };
    let good = b"archive".to_vec();
    let release = Release {
        tag: "v1".into(),
        asset: "a.tar.gz".into(),
        urls: vec!["short".into(), "long".into(), "wrong".into(), "good".into()],
        sha256: horizon_release_sign::sha256_hex(&good),
        size: Some(good.len() as u64),
    };
    let served = |url: &str| -> Result<std::io::Cursor<Vec<u8>>, String> {
        Ok(std::io::Cursor::new(match url {
            "short" => b"archiv".to_vec(),
            "long" => b"archive!".to_vec(),
            "wrong" => b"ARCHIVE".to_vec(),
            _ => good.clone(),
        }))
    };
    let path = download_with(&install, &release, served).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), good);
    // None serves it: refused, and nothing is left behind.
    let mut bad = release.clone();
    bad.urls.truncate(3);
    let error = download_with(&install, &bad, served).unwrap_err();
    assert!(error.contains("doesn't match its SHA-256"), "{error}");
    // The bytes are counted apart from the hash: a longer or shorter body than the listed size
    // is refused even when the list pins its SHA-256.
    let error = download_with(
        &install,
        &Release {
            urls: vec!["long".into()],
            sha256: horizon_release_sign::sha256_hex(b"archive!"),
            ..release.clone()
        },
        served,
    )
    .unwrap_err();
    assert!(error.contains("is larger than 7 bytes"), "{error}");
    let error = download_with(
        &install,
        &Release {
            urls: vec!["short".into()],
            sha256: horizon_release_sign::sha256_hex(b"archiv"),
            ..release
        },
        served,
    )
    .unwrap_err();
    assert!(error.contains("is 6 bytes, not the 7 listed"), "{error}");
    let left: Vec<_> = std::fs::read_dir(install.root.join("downloads"))
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(
        left.len(),
        1,
        "only the first good download stays: {left:?}"
    );
    // An update's archive goes however it ends.
    drop(Staged(path.clone()));
    assert!(!path.exists());
}

/// A download clears staging files older than a day, which a killed update left, and keeps
/// younger ones: another update may still be writing them.
#[test]
fn a_download_clears_only_staging_files_older_than_a_day() {
    let install = Install {
        root: scratch("download-stale"),
    };
    let folder = install.root.join("downloads");
    std::fs::create_dir_all(&folder).unwrap();
    let day = Duration::from_secs(24 * 60 * 60);
    // A computer no release archive is built for keeps no staging files.
    let Some(asset) = ASSETS.first() else {
        return;
    };
    let (old, young) = (format!(".1-0-{asset}"), format!(".2-0-{asset}"));
    let unnumbered = format!(".1-x-{asset}");
    for (name, age) in [
        (old.as_str(), 2 * day),
        (young.as_str(), day / 2),
        (".keep", 2 * day),
        (".1-x-other", 2 * day),
        (".123-0-notes.txt", 2 * day),
        (unnumbered.as_str(), 2 * day),
    ] {
        let file = std::fs::File::create(folder.join(name)).unwrap();
        file.set_modified(std::time::SystemTime::now() - age)
            .unwrap();
    }
    let good = b"archive".to_vec();
    let release = Release {
        tag: "v1".into(),
        asset: "a.tar.gz".into(),
        urls: vec!["good".into()],
        sha256: horizon_release_sign::sha256_hex(&good),
        size: Some(good.len() as u64),
    };
    download_with(&install, &release, |_| {
        Ok(std::io::Cursor::new(good.clone()))
    })
    .unwrap();
    assert!(!folder.join(old).exists());
    assert!(folder.join(young).exists());
    // Old dot files the updater didn't make stay.
    for kept in [".keep", ".1-x-other", ".123-0-notes.txt", &unnumbered] {
        assert!(folder.join(kept).exists(), "{kept}");
    }
}

/// Two updates at once each check and keep only the bytes they downloaded: one that fails while
/// the other is mid-download neither changes nor removes the other's file.
#[test]
fn two_downloads_at_once_each_keep_only_their_own_bytes() {
    use std::sync::{Arc, Barrier};
    struct Paused(std::io::Cursor<Vec<u8>>, Option<Arc<Barrier>>);
    impl Read for Paused {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if self.0.position() == 3
                && let Some(gate) = self.1.take()
            {
                gate.wait();
            }
            let end = buf.len().min(3);
            self.0.read(&mut buf[..end])
        }
    }
    let install = Install {
        root: scratch("download-at-once"),
    };
    let good = b"archive".to_vec();
    let release = Release {
        tag: "v1".into(),
        asset: "a.tar.gz".into(),
        urls: vec!["one".into()],
        sha256: horizon_release_sign::sha256_hex(&good),
        size: Some(7),
    };
    let gate = Arc::new(Barrier::new(2));
    let first = {
        let (install, release, gate, good) =
            (install.clone(), release.clone(), gate.clone(), good.clone());
        std::thread::spawn(move || {
            download_with(&install, &release, |_| {
                Ok(Paused(
                    std::io::Cursor::new(good.clone()),
                    Some(gate.clone()),
                ))
            })
        })
    };
    let second = download_with(&install, &release, |_| {
        Ok(Paused(std::io::Cursor::new(b"ARCHIVE".to_vec()), None))
    });
    gate.wait();
    assert!(second.is_err());
    let path = first.join().unwrap().unwrap();
    assert_eq!(std::fs::read(path).unwrap(), good);
}
