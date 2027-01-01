use super::*;
use horizon_release_sign::dist::{Body, Envelope, Kind, Record, Roles, Root};
use horizon_release_sign::SigningKey;
use serde_json::json;
use std::fs;

/// Test keys for one roles file: a one-key root and one key per role.
pub(crate) struct Keys {
    pub root: SigningKey,
    pub releases: SigningKey,
    pub launcher: SigningKey,
    registry: SigningKey,
}

fn key() -> SigningKey {
    SigningKey::generate().unwrap().0
}

fn envelope(kind: Kind, epoch: u64, seq: u64, body: serde_json::Value, by: &SigningKey) -> Vec<u8> {
    let payload = dist::make_payload(
        kind,
        epoch,
        seq,
        "2026-12-07T10:00:00Z",
        body.to_string().as_bytes(),
    )
    .unwrap();
    let mut envelope = Envelope::new(&payload);
    envelope.sign(kind, by).unwrap();
    envelope.to_bytes()
}

impl Keys {
    pub(crate) fn new() -> Self {
        Self {
            root: key(),
            releases: key(),
            launcher: key(),
            registry: key(),
        }
    }

    /// `roles-<epoch>.json`, signed by the test root.
    pub(crate) fn roles(&self, epoch: u64) -> Vec<u8> {
        let body = json!({
            "root": {"keys": [self.root.public_base64()], "threshold": 1},
            "releases": [self.releases.public_base64()],
            "launcher": [self.launcher.public_base64()],
            "registry": [self.registry.public_base64()],
            "floors": {"releases": 0, "registry": 0},
        });
        envelope(Kind::Roles, epoch, 0, body, &self.root)
    }

    /// `registry.json` at `epoch` naming `base`, signed by the registry key.
    pub(crate) fn registry_at(&self, epoch: u64, seq: u64, base: &str) -> Vec<u8> {
        let index = json!({"sha256": "0".repeat(64), "size": 1});
        let body = json!({"index": index, "bases": [base]});
        envelope(Kind::Registry, epoch, seq, body, &self.registry)
    }

    /// `releases.json` at `epoch` with `tags`, signed by the releases key.
    pub(crate) fn releases_at(&self, epoch: u64, seq: u64, tags: serde_json::Value) -> Vec<u8> {
        let body = json!({"tags": tags, "bases": ["https://dl.example/{tag}/{file}"]});
        envelope(Kind::Releases, epoch, seq, body, &self.releases)
    }

    /// The test root.
    pub(crate) fn root(&self) -> Root {
        Root::new(vec![self.root.public()], 1).unwrap()
    }

    /// What an operation starts from with these roles and a list of `tags`.
    pub(crate) fn snapshot(&self, tags: serde_json::Value) -> Snapshot {
        self.snapshot_of(json!({"tags": tags, "bases": ["https://dl.example/{tag}/{file}"]}))
    }

    /// [`Keys::snapshot`] whose list names `bases`: the tests' plain-http ones too, which a signed
    /// list can't name.
    pub(crate) fn snapshot_at(&self, tags: serde_json::Value, bases: &[&String]) -> Snapshot {
        let mut snapshot = self.snapshot(tags);
        if let Some(Record::Current(list)) = &mut snapshot.releases {
            if let Body::Releases(releases) = &mut list.body {
                releases.bases = bases.iter().map(|b| (*b).clone()).collect();
            }
        }
        snapshot
    }

    /// What an operation starts from with these roles and a list with `body`.
    pub(crate) fn snapshot_of(&self, body: serde_json::Value) -> Snapshot {
        let roles = Roles::from_root(self.root()).next(&self.roles(1)).unwrap();
        let list = envelope(Kind::Releases, 1, 1, body, &self.releases);
        let list = dist::check_list(Kind::Releases, &list, &roles).unwrap();
        Snapshot {
            dir: std::env::temp_dir(),
            roles,
            releases: Some(Record::Current(list)),
            registry: None,
            refused: Vec::new(),
            failed: Vec::new(),
        }
    }
}

/// Serves `files` (`<tag>/<name>` and its bytes) over plain http on the loopback for the rest of
/// the test run, anything else as a 404; the base template that reaches them.
pub(crate) fn serve(files: Vec<(String, Vec<u8>)>) -> String {
    use std::io::Write;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}/{{tag}}/{{file}}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut request = Vec::new();
            let mut buf = [0u8; 1024];
            while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                match stream.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => request.extend_from_slice(&buf[..n]),
                }
            }
            let text = String::from_utf8_lossy(&request);
            let path = text.split(' ').nth(1).unwrap_or("").trim_start_matches('/');
            let found = files.iter().find(|(p, _)| p == path);
            let (status, body) = found.map_or(("404 Not Found", &[][..]), |(_, b)| ("200 OK", b));
            let head = format!(
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream
                .write_all(head.as_bytes())
                .and_then(|()| stream.write_all(body));
        }
    });
    base
}

/// Reading the records never makes their folder: a missing one is the empty state.
#[test]
fn a_snapshot_makes_no_folder() {
    let dir = folder("read-only").join("dist");
    let snapshot = snapshot_in(&dir).unwrap();
    assert!(snapshot.releases.is_none());
    assert!(!dir.exists());
}

fn folder(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("launcher-dist-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn an_invalid_dist_override_is_refused_never_replaced_by_the_default() {
    let bases_from = |value: Option<&str>| super::bases_from(value.map(OsStr::new));
    assert_eq!(
        bases_from(None).unwrap(),
        ["https://dl.playhorizon.dev/{tag}/{file}"]
    );
    assert_eq!(
        bases_from(Some(
            " https://a.example/{tag}/{file}  https://b.example/x/{tag}/{file} "
        ))
        .unwrap(),
        [
            "https://a.example/{tag}/{file}",
            "https://b.example/x/{tag}/{file}"
        ]
    );
    for bad in [
        "",
        "  ",
        "http://a.example/{tag}/{file}",
        "https://a.example/{tag}",
        "https://a.example/{file}",
        "https://a.example/{tag}/{file} ftp://b/{tag}/{file}",
        // Filled, these name no host, or carry a user part.
        "https://?tag={tag}&file={file}",
        "https:///{tag}/{file}",
        "https://:443/{tag}/{file}",
        "https://user@a.example/{tag}/{file}",
    ] {
        assert!(bases_from(Some(bad)).is_err(), "{bad:?}");
    }
    // A value that isn't text is refused too, never read as unset or with the bad part replaced.
    let base = "https://dl.example/{tag}/{file}";
    #[cfg(unix)]
    let odd =
        <OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(&[base.as_bytes(), &[0xff]].concat())
            .to_owned();
    #[cfg(windows)]
    let odd = <std::ffi::OsString as std::os::windows::ffi::OsStringExt>::from_wide(
        &base.encode_utf16().chain([0xd800]).collect::<Vec<_>>(),
    );
    let why = super::bases_from(Some(&odd)).unwrap_err();
    assert!(why.contains("not valid text"), "{why}");
}

#[test]
fn at_most_refuses_a_body_past_its_limit() {
    let mut body = Vec::new();
    AtMost::new(&b"12345"[..], 5, "u")
        .read_to_end(&mut body)
        .unwrap();
    assert_eq!(body, b"12345");
    let mut body = Vec::new();
    let refused = AtMost::new(&b"123456"[..], 5, "u").read_to_end(&mut body);
    assert!(refused
        .unwrap_err()
        .to_string()
        .contains("longer than 5 bytes"));
    assert!(body.len() <= 5);
    // Exactly: a short body is refused too.
    let mut body = Vec::new();
    AtMost::exactly(&b"12345"[..], 5, "u")
        .read_to_end(&mut body)
        .unwrap();
    let short = AtMost::exactly(&b"1234"[..], 5, "u").read_to_end(&mut Vec::new());
    assert!(short
        .unwrap_err()
        .to_string()
        .contains("shorter than 5 bytes"));
}

#[test]
fn only_a_list_older_than_14_days_shows_a_notice() {
    let signed = Some("2026-12-01T00:00:00Z");
    let day = 86_400;
    let at = unix_seconds("2026-12-01T00:00:00Z").unwrap();
    assert_eq!(at, 1_796_083_200);
    assert_eq!(stale_notice(signed, at + 14 * day), None);
    // Past 14 days by a second: the notice, with the age it shows rounded down.
    assert_eq!(
        stale_notice(signed, at + 14 * day + 1).as_deref(),
        Some("Horizon's update list is 14 days old.")
    );
    assert_eq!(
        stale_notice(signed, at + 15 * day).as_deref(),
        Some("Horizon's update list is 15 days old.")
    );
    // A list from the future, or one that doesn't say when in this form, shows nothing.
    assert_eq!(stale_notice(signed, at - day), None);
    for odd in [
        "2026-12-01",
        "2026-12-01T00:00:00+01:00",
        "yesterday",
        "2026-13-01T00:00:00Z",
        "0000-01-01T00:00:00Z",
        "0000-02-29T00:00:00Z",
    ] {
        assert_eq!(stale_notice(Some(odd), at + 100 * day), None, "{odd}");
    }
    assert_eq!(stale_notice(None, at + 100 * day), None);
}

/// The launcher reads the records again after its refresh: a list that arrived and was refused
/// still says so then, for that folder only, and a failed refresh forgets it.
#[test]
fn a_refused_list_is_remembered_past_the_refresh() {
    let dir = folder("refused");
    let keys = Keys::new();
    let roles_1 = keys.roles(1);
    let anchor = Anchor {
        root: keys.root(),
        chain: &[&roles_1],
    };
    let wrong = Keys::new().releases_at(1, 5, json!([]));
    let refreshed = dist_store::refresh(
        &dir,
        &anchor,
        &["https://dl.example/{tag}/{file}".into()],
        |url, _| match url.ends_with("/releases.json") {
            true => Ok(wrong.clone()),
            false => Err("404".into()),
        },
    )
    .unwrap();
    let read = || dist_store::snapshot(&dir, &anchor).unwrap();
    assert!(read().releases().unwrap_err().contains("haven't answered"));
    remember(Some(&refreshed.snapshot));
    let why = recall(read()).releases().unwrap_err();
    assert!(why.contains("was refused"), "{why}");
    // So does the read under the records' lock, as the registry list is read.
    let locked = with_snapshot_in(&dir, &anchor, |s| s.unwrap().releases().unwrap_err());
    assert!(locked.contains("was refused"), "{locked}");
    let mut elsewhere = read();
    elsewhere.dir = std::env::temp_dir();
    assert!(recall(elsewhere)
        .releases()
        .unwrap_err()
        .contains("haven't answered"));
    remember(None);
    assert!(recall(read())
        .releases()
        .unwrap_err()
        .contains("haven't answered"));
}

/// A list longer than the size cap arrived and was refused as too large: it never reads as hosts
/// that didn't answer.
#[test]
fn a_list_past_the_size_cap_is_refused_as_too_large() {
    let dir = folder("too-large");
    let keys = Keys::new();
    let roles_1 = keys.roles(1);
    let anchor = Anchor {
        root: keys.root(),
        chain: &[&roles_1],
    };
    let big = vec![b' '; dist::MAX_ENVELOPE + 1];
    let base = serve(vec![("dist/releases.json".to_owned(), big)]);
    let why = dist_store::refresh(&dir, &anchor, &[base], fetch_capped)
        .unwrap()
        .snapshot
        .releases()
        .unwrap_err();
    assert!(
        why.contains("was refused") && why.contains("larger than"),
        "{why}"
    );
    let _ = fs::remove_dir_all(dir);
}

/// A record that was there and no longer verifies blocks new downloads, naming the file;
/// `dist-reset` keeps the readable roles checkpoint, authorises nothing until a refresh brings a
/// list, and the refresh recovers through the retained roles.
#[test]
fn a_damaged_record_blocks_downloads_until_dist_reset_and_a_refresh() {
    let dir = folder("damaged");
    let keys = Keys::new();
    let roles_1 = keys.roles(1);
    let anchor = Anchor {
        root: keys.root(),
        chain: &[&roles_1],
    };
    let tags = json!([{"tag": "nightly-2026-12-07-abcdef0", "title": "Nightly 2026-12-07 · abcdef0",
                       "sums": "0".repeat(64), "files": []}]);
    // A refresh walks to roles-2 and stores it as the checkpoint, then takes the epoch-2 list.
    let (roles_2, list) = (keys.roles(2), keys.releases_at(2, 5, tags.clone()));
    let refresh = || {
        dist_store::refresh(
            &dir,
            &anchor,
            &["https://dl.example/{tag}/{file}".into()],
            |url, cap| {
                let body = match url.rsplit('/').next() {
                    Some("roles-2.json") => roles_2.clone(),
                    Some("releases.json") => list.clone(),
                    _ => return Err("404".into()),
                };
                if body.len() > cap {
                    return Err(format!("{url} is longer than {cap} bytes"));
                }
                Ok(body)
            },
        )
    };
    let state = refresh().unwrap().snapshot.dir;
    let mut damaged = fs::read(state.join("releases.json")).unwrap();
    let at = damaged.len() / 2;
    damaged[at] ^= 1;
    fs::write(state.join("releases.json"), &damaged).unwrap();

    let why = dist_store::snapshot(&dir, &anchor)
        .unwrap()
        .releases()
        .unwrap_err();
    assert!(
        why.contains("releases.json") && why.contains("damaged"),
        "{why}"
    );

    reset_in(&dir, &anchor).unwrap();
    assert!(!state.join("releases.json").exists());
    let snapshot = dist_store::snapshot(&dir, &anchor).unwrap();
    assert_eq!(snapshot.roles.epoch, 2, "the checkpoint is kept");
    assert!(
        snapshot.releases().is_err(),
        "nothing authorised before a refresh"
    );

    assert_eq!(
        refresh().unwrap().snapshot.releases().unwrap().tags.len(),
        1
    );
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn dist_reset_drops_a_roles_checkpoint_that_no_longer_verifies() {
    let dir = folder("roles");
    let keys = Keys::new();
    let anchor = Anchor {
        root: keys.root(),
        chain: &[],
    };
    // Only a refresh makes the state folder; this one finds nothing to fetch.
    let state = dist_store::refresh(
        &dir,
        &anchor,
        &["https://dl.example/{tag}/{file}".into()],
        |_, _| Err("404".into()),
    )
    .unwrap()
    .snapshot
    .dir;
    assert_eq!(state, dist_store::state_dir(&dir, &anchor));
    let mut roles = keys.roles(1);
    let at = roles.len() / 2;
    roles[at] ^= 1;
    fs::write(state.join("roles.json"), roles).unwrap();
    assert!(dist_store::snapshot(&dir, &anchor).is_err());
    reset_in(&dir, &anchor).unwrap();
    assert!(!state.join("roles.json").exists());
    assert!(dist_store::snapshot(&dir, &anchor).is_ok());
    let _ = fs::remove_dir_all(dir);
}

/// Each base is tried in order until one serves exactly the pinned bytes; a body past the pinned
/// size or with another SHA-256 is never kept.
#[test]
fn a_file_comes_from_the_first_base_with_its_pinned_bytes() {
    let good = b"the build".to_vec();
    let sha256 = horizon_release_sign::sha256_hex(&good);
    let file = |bytes: &[u8]| vec![("t/f.zip".to_owned(), bytes.to_vec())];
    let (wrong, longer, right) = (
        serve(file(b"not the build")),
        serve(file(b"the build!")),
        serve(file(&good)),
    );
    let missing = serve(Vec::new());
    let dir = folder("download");
    let to = dir.join("f.zip");
    let get = |bases: &[&String], size| {
        let bases: Vec<String> = bases.iter().map(|b| (*b).clone()).collect();
        download(&bases, "t", ("f.zip", &sha256, size), &to, &|_| {}, &|| {
            Ok(())
        })
    };
    get(&[&missing, &wrong, &longer, &right], Some(9)).unwrap();
    assert_eq!(fs::read(&to).unwrap(), good);
    fs::remove_file(&to).unwrap();
    let why = get(&[&right, &longer], Some(8)).unwrap_err();
    assert!(why.contains("longer than 8 bytes"), "{why}");
    // Its SHA-256 matches, but a size-bearing pin needs exactly that many bytes.
    let why = get(&[&right], Some(10)).unwrap_err();
    assert!(why.contains("shorter than 10 bytes"), "{why}");
    assert!(get(&[&wrong], None).is_err());
    assert!(get(&[&missing], Some(9)).is_err());
    assert!(!to.exists());
    // Fetched by name: any length up to the cap.
    get(&[&right], None).unwrap();
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn a_small_file_is_read_whole_only_within_its_limit() {
    let base = serve(vec![("t/SHA256SUMS".to_owned(), b"123456".to_vec())]);
    let bases = [base];
    let any = |_: &[u8]| Ok(());
    assert_eq!(
        small_from(&bases, "t", "SHA256SUMS", 6, any)
            .unwrap()
            .unwrap(),
        b"123456"
    );
    assert!(small_from(&bases, "t", "SHA256SUMS", 5, any).is_err());
    assert_eq!(small_from(&bases, "t", "other", 6, any).unwrap(), None);
}

/// A copy its check refuses gives way to the next base; with none left, the refusal is said.
#[test]
fn a_wrong_small_file_falls_over_to_the_next_base() {
    let copy = |bytes: &[u8]| serve(vec![("t/SHA256SUMS".to_owned(), bytes.to_vec())]);
    let (wrong, right, missing) = (copy(b"wrong"), copy(b"right"), serve(Vec::new()));
    let check = |bytes: &[u8]| match bytes {
        b"right" => Ok(()),
        _ => Err("not the pinned copy".to_owned()),
    };
    let read = |bases: &[&String]| {
        let bases: Vec<String> = bases.iter().map(|b| (*b).clone()).collect();
        small_from(&bases, "t", "SHA256SUMS", 1 << 10, check)
    };
    assert_eq!(
        read(&[&missing, &wrong, &right]).unwrap().unwrap(),
        b"right"
    );
    assert_eq!(read(&[&wrong]).unwrap_err(), "not the pinned copy");
    assert_eq!(read(&[&missing]).unwrap(), None);
}

/// The records folder is this account's alone on Unix: made 0700, and one another account could
/// write is refused. (Tests run as one user, so the other-owner case isn't exercised here.)
#[cfg(unix)]
#[test]
fn the_records_folder_is_private() {
    use std::os::unix::fs::PermissionsExt;
    let dir = folder("private").join("dist");
    private_dir(&dir).unwrap();
    let mode = |dir: &Path| fs::metadata(dir).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&dir), 0o700);
    for open in [0o770, 0o707, 0o777] {
        fs::set_permissions(&dir, fs::Permissions::from_mode(open)).unwrap();
        let why = private_dir(&dir).unwrap_err();
        assert!(why.contains("chmod 700"), "{why}");
    }
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o750)).unwrap();
    private_dir(&dir).unwrap();
}

/// The launcher's agent refuses plain http (redirects use the same check); tests turn it off only
/// to reach their loopback server.
#[test]
fn the_launcher_agent_fetches_over_https_only() {
    let base = serve(vec![("t/f".to_owned(), b"bytes".to_vec())]);
    let url = dist::fill(&base, "t", "f");
    assert!(open_with(&agent(&url, true), &url).is_err());
    assert!(open_with(&agent(&url, false), &url).unwrap().is_some());
}
