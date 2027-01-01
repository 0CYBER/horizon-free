use super::*;
use crate::SigningKey;
use crate::dist::Envelope;
use serde_json::json;
use std::collections::HashMap;
use std::sync::mpsc;
use std::time::{Duration, Instant};

const PRIMARY: &str = "https://primary.test/{tag}/{file}";
const SECOND: &str = "https://second.test/{tag}/{file}";

fn key() -> SigningKey {
    SigningKey::generate().unwrap().0
}

/// A fresh folder for one test: `name` must be unique in this file, since tests run in parallel and
/// each call clears its folder.
fn folder(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("dist-store-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    dir
}

fn envelope(kind: Kind, payload: &[u8], keys: &[&SigningKey]) -> Vec<u8> {
    let mut envelope = Envelope::new(payload);
    for key in keys {
        envelope.sign(kind, key).unwrap();
    }
    envelope.to_bytes()
}

/// A test root of one key that also holds the releases role.
struct Chain {
    root: SigningKey,
    releases: SigningKey,
}

impl Chain {
    fn new() -> Self {
        Self {
            root: key(),
            releases: key(),
        }
    }

    fn root(&self) -> Root {
        Root::new(vec![self.root.public()], 1).unwrap()
    }

    /// A client built with this chain's root and `files` as its built-in roles.
    fn anchor(&self, files: &[Vec<u8>]) -> Anchor<'static> {
        let links: Vec<&'static [u8]> = files
            .iter()
            .map(|f| &*Box::leak(f.clone().into_boxed_slice()))
            .collect();
        Anchor {
            root: self.root(),
            chain: Box::leak(links.into_boxed_slice()),
        }
    }

    /// The folder this chain's client keeps its state in under `dir`.
    fn state(&self, dir: &Path) -> PathBuf {
        state_dir(dir, &self.anchor(&[]))
    }

    fn roles(&self, epoch: u64, floor: u64) -> Vec<u8> {
        let body = json!({
            "root": {"keys": [self.root.public_base64()], "threshold": 1},
            "releases": [self.releases.public_base64()],
            "launcher": [], "registry": [],
            "floors": {"releases": floor, "registry": 0},
        });
        let payload =
            dist::make_payload(Kind::Roles, epoch, 0, "t", body.to_string().as_bytes()).unwrap();
        envelope(Kind::Roles, &payload, &[&self.root])
    }

    fn releases(&self, epoch: u64, seq: u64, title: &str, bases: &[&str]) -> Vec<u8> {
        let body = json!({"tags": [{"tag": "nightly-2026-12-07-abcdef0", "title": title,
            "sums": "0".repeat(64), "files": []}], "bases": bases});
        let payload = dist::make_payload(
            Kind::Releases,
            epoch,
            seq,
            "2026-12-07",
            body.to_string().as_bytes(),
        )
        .unwrap();
        envelope(Kind::Releases, &payload, &[&self.releases])
    }
}

/// Hosts that serve what they were given, refusing past the cap as a transport must.
#[derive(Default)]
struct Hosts(HashMap<String, Vec<u8>>);

impl Hosts {
    fn put(&mut self, base: &str, name: &str, bytes: Vec<u8>) {
        self.0.insert(dist::fill(base, "dist", name), bytes);
    }

    fn fetch(&self) -> impl FnMut(&str, usize) -> Result<Vec<u8>, String> + '_ {
        |url, cap| match self.0.get(url) {
            Some(bytes) if bytes.len() <= cap => Ok(bytes.clone()),
            Some(_) => Err("too large".into()),
            None => Err("404".into()),
        }
    }
}

fn built_in(bases: &[&str]) -> Vec<String> {
    bases.iter().map(|b| b.to_string()).collect()
}

fn title(snapshot: &Snapshot) -> String {
    snapshot.releases().unwrap().tags[0].title.clone()
}

#[test]
fn the_built_in_root_is_the_one_root_key() {
    let keys = crate::parse_keys("M552DlGPycMhcT7WEZ9xWhkUE+tAUO1KSNOx1sdQ9lU=").unwrap();
    assert_eq!(root(), Root::new(keys, 1).unwrap());
    // With nothing stored and nothing embedded, the start is the built-in root at epoch 0.
    let bare = Anchor {
        root: root(),
        chain: &[],
    };
    let roles = starting_roles(&folder("root"), &bare).unwrap();
    assert_eq!((roles.epoch, roles.root), (0, root()));
}

/// The embedded `roles-1.json` is the published file to the byte: a line-ending conversion or an
/// edit fails here, not in a player's client.
#[test]
fn the_built_in_roles_are_the_published_bytes() {
    assert_eq!(BUILT_IN_CHAIN.len(), 1);
    assert_eq!(
        crate::sha256_hex(BUILT_IN_CHAIN[0]),
        "9ea72fc797e40db8e417c37c07b2d896679d3babd90fcb21b76d47f700fe0563"
    );
}

/// The built-in chain verifies from the built-in root, and with nothing stored a client starts
/// from its end: epoch 1, one key per role (a list needs one of its role's keys), the root
/// unchanged at threshold 1.
#[test]
fn the_built_in_chain_verifies_and_names_the_epoch_1_keys() {
    let roles = starting_roles(&folder("chain"), &Anchor::built_in()).unwrap();
    let key = |text| crate::parse_keys(text).unwrap();
    assert_eq!(roles.epoch, 1);
    assert_eq!(roles.root, root());
    assert_eq!(
        roles.releases,
        key("m++JJAsVOqwwVfOArWR4yvwctB7mxJbeapvFs2ZcUfw=")
    );
    assert_eq!(
        roles.registry,
        key("3rysFA0MhuU6NaCNrlGIV/0phAkCWUnN+w03OkLxKAU=")
    );
    assert_eq!(
        roles.launcher,
        key("c8R3Lgnm6KWN7OOYhVljnO4OPzEPIk8UpoRjc5QuPwI=")
    );
    assert_eq!(roles.bytes, BUILT_IN_CHAIN[0]);
}

#[test]
fn a_refresh_follows_the_roles_and_stores_the_newest_list() {
    let chain = Chain::new();
    let dir = folder("fresh");
    let mut hosts = Hosts::default();
    hosts.put(PRIMARY, "roles-2.json", chain.roles(2, 0));
    hosts.put(
        PRIMARY,
        "releases.json",
        chain.releases(2, 5, "five", &[PRIMARY]),
    );
    let anchor = chain.anchor(&[chain.roles(1, 0)]);
    // Nothing stored yet: nothing to download by.
    assert!(snapshot(&dir, &anchor).unwrap().releases().is_err());
    let done = refresh(&dir, &anchor, &built_in(&[PRIMARY]), hosts.fetch()).unwrap();
    assert_eq!(done.roles, WalkEnd::Current);
    assert_eq!(done.snapshot.roles.epoch, 2);
    assert_eq!(title(&done.snapshot), "five");
    assert_eq!(done.snapshot.dir, state_dir(&dir, &anchor));
    // A later operation reads the same records without fetching anything.
    let later = snapshot(&dir, &anchor).unwrap();
    assert_eq!((later.roles.epoch, title(&later).as_str()), (2, "five"));
}

#[test]
fn a_late_refresh_error_confirms_only_the_accepted_releases_record() {
    let chain = Chain::new();
    let anchor = chain.anchor(&[chain.roles(1, 0)]);
    let dir = folder("late-error");
    let bases = built_in(&[PRIMARY]);
    let mut hosts = Hosts::default();
    hosts.put(
        PRIMARY,
        "releases.json",
        chain.releases(1, 1, "old", &[PRIMARY]),
    );
    let before = refresh(&dir, &anchor, &bases, hosts.fetch())
        .unwrap()
        .snapshot;

    // Make the registry unreadable between the initial read and the commit. The
    // releases record is already in place when the registry read fails.
    hosts.put(
        PRIMARY,
        "releases.json",
        chain.releases(1, 2, "new", &[PRIMARY]),
    );
    let registry = before.dir.join("registry.json");
    let mut confirmed = ReleaseConfirmation::default();
    let mut fetch = hosts.fetch();
    let error = refresh_with_confirmation(
        &dir,
        &anchor,
        &bases,
        |url, cap| {
            if url.ends_with("/registry.json") {
                fs::create_dir_all(&registry).unwrap();
            }
            fetch(url, cap)
        },
        &mut confirmed,
    )
    .unwrap_err();
    assert!(error.contains("registry.json"), "{error}");
    fs::remove_dir(registry).unwrap();
    let after = snapshot(&dir, &anchor).unwrap();
    assert_eq!(title(&after), "new");
    assert_eq!(confirmed.source(&after), ReleaseSource::Network);
    assert_eq!(confirmed.source(&before), ReleaseSource::Stored);
}

/// A list that arrived and was refused says so, and why; one no host had says why it could not be
/// fetched.
#[test]
fn a_refused_list_says_it_was_refused_and_why() {
    let chain = Chain::new();
    let anchor = chain.anchor(&[chain.roles(1, 5)]);
    let refused = |hosts: &Hosts, name: &str| {
        let done = refresh(
            &folder(name),
            &anchor,
            &built_in(&[PRIMARY, SECOND]),
            hosts.fetch(),
        );
        done.unwrap().snapshot.releases().unwrap_err()
    };
    let silent = refused(&Hosts::default(), "silent");
    assert!(silent.contains("could not be fetched: 404"), "{silent}");
    // One host has none (404), the other serves a list that is refused.
    let mut hosts = Hosts::default();
    hosts.put(
        PRIMARY,
        "releases.json",
        Chain::new().releases(1, 6, "x", &[]),
    );
    let why = refused(&hosts, "wrong-key");
    assert!(
        why.contains("was refused") && why.contains("signed with another key"),
        "{why}"
    );
    let body = br#"{"tags": [], "bases": []}"#;
    let payload = dist::make_payload(Kind::Releases, 1, 6, "t", body).unwrap();
    hosts.put(
        PRIMARY,
        "releases.json",
        envelope(Kind::Releases, &payload, &[]),
    );
    let why = refused(&hosts, "unsigned");
    assert!(
        why.contains("was refused") && why.contains("signed with another key"),
        "{why}"
    );
    hosts.put(PRIMARY, "releases.json", chain.releases(1, 4, "x", &[]));
    let why = refused(&hosts, "below-floor");
    assert!(
        why.contains("was refused") && why.contains("older than"),
        "{why}"
    );
    // Newer roles arrived; the list served is from the epoch they superseded.
    let mut hosts = Hosts::default();
    hosts.put(PRIMARY, "roles-2.json", chain.roles(2, 0));
    hosts.put(PRIMARY, "releases.json", chain.releases(1, 6, "x", &[]));
    let why = refused(&hosts, "superseded-list");
    assert!(
        why.contains("was refused") && why.contains("superseded"),
        "{why}"
    );
    // A kept list from the epoch before: its error names the refused newer one too.
    let dir = folder("superseded-record");
    let mut hosts = Hosts::default();
    hosts.put(PRIMARY, "releases.json", chain.releases(1, 6, "kept", &[]));
    refresh(&dir, &anchor, &built_in(&[PRIMARY]), hosts.fetch()).unwrap();
    hosts.put(PRIMARY, "roles-2.json", chain.roles(2, 0));
    hosts.put(
        PRIMARY,
        "releases.json",
        Chain::new().releases(2, 1, "x", &[]),
    );
    let done = refresh(&dir, &anchor, &built_in(&[PRIMARY]), hosts.fetch()).unwrap();
    let why = done.snapshot.releases().unwrap_err();
    assert!(
        why.contains("epoch 1") && why.contains("was refused"),
        "{why}"
    );
    // Read again without a refresh: the store knows nothing of what was refused.
    let why = snapshot(&dir, &anchor).unwrap().releases().unwrap_err();
    assert!(why.contains("no newer one has arrived"), "{why}");
}

#[test]
fn the_same_seq_with_other_bytes_is_refused_and_the_record_kept() {
    let chain = Chain::new();
    let dir = folder("conflict");
    let anchor = chain.anchor(&[chain.roles(1, 0)]);
    let mut hosts = Hosts::default();
    hosts.put(
        PRIMARY,
        "releases.json",
        chain.releases(1, 3, "first", &[PRIMARY]),
    );
    refresh(&dir, &anchor, &built_in(&[PRIMARY]), hosts.fetch()).unwrap();
    hosts.put(
        PRIMARY,
        "releases.json",
        chain.releases(1, 3, "other", &[PRIMARY]),
    );
    let done = refresh(&dir, &anchor, &built_in(&[PRIMARY]), hosts.fetch()).unwrap();
    assert_eq!(title(&done.snapshot), "first");
    assert_eq!(done.release_source, ReleaseSource::Stored);
    assert_eq!(
        done.snapshot.refused.len(),
        1,
        "{:?}",
        done.snapshot.refused
    );
    // An older seq is refused too; a newer one rises.
    hosts.put(
        PRIMARY,
        "releases.json",
        chain.releases(1, 2, "older", &[PRIMARY]),
    );
    let done = refresh(&dir, &anchor, &built_in(&[PRIMARY]), hosts.fetch()).unwrap();
    assert_eq!(title(&done.snapshot), "first");
    hosts.put(
        PRIMARY,
        "releases.json",
        chain.releases(1, 4, "newer", &[PRIMARY]),
    );
    let done = refresh(&dir, &anchor, &built_in(&[PRIMARY]), hosts.fetch()).unwrap();
    assert_eq!(title(&done.snapshot), "newer");
}

#[test]
fn a_damaged_record_blocks_downloads_and_a_refresh_leaves_it() {
    let chain = Chain::new();
    let dir = folder("damaged");
    let anchor = chain.anchor(&[chain.roles(1, 0)]);
    let mut hosts = Hosts::default();
    hosts.put(
        PRIMARY,
        "releases.json",
        chain.releases(1, 1, "one", &[PRIMARY]),
    );
    refresh(&dir, &anchor, &built_in(&[PRIMARY]), hosts.fetch()).unwrap();
    let path = chain.state(&dir).join("releases.json");
    let mut bytes = fs::read(&path).unwrap();
    let at = bytes.len() / 2;
    bytes[at] ^= 1;
    fs::write(&path, &bytes).unwrap();
    let error = snapshot(&dir, &anchor).unwrap().releases().unwrap_err();
    assert!(error.contains("releases.json is damaged"), "{error}");
    hosts.put(
        PRIMARY,
        "releases.json",
        chain.releases(1, 2, "two", &[PRIMARY]),
    );
    let done = refresh(&dir, &anchor, &built_in(&[PRIMARY]), hosts.fetch()).unwrap();
    assert!(done.snapshot.releases().is_err());
    assert_eq!(fs::read(&path).unwrap(), bytes);
}

#[test]
fn a_damaged_roles_checkpoint_fails_closed() {
    let chain = Chain::new();
    let dir = folder("damaged-roles");
    lock_file(&chain.state(&dir)).unwrap();
    let mut roles = chain.roles(2, 0);
    let at = roles.len() / 2;
    roles[at] ^= 1;
    fs::write(chain.state(&dir).join("roles.json"), roles).unwrap();
    let error = snapshot(&dir, &chain.anchor(&[chain.roles(1, 0)])).unwrap_err();
    assert!(error.contains("roles.json is damaged"), "{error}");
}

#[test]
fn a_checkpoint_reads_back_only_when_its_own_root_signed_it() {
    let chain = Chain::new();
    let one = chain.roles(1, 0);
    assert_eq!(Roles::checkpoint(&one).unwrap().bytes, one);
    let body = json!({
        "root": {"keys": [chain.root.public_base64()], "threshold": 1},
        "releases": [], "launcher": [], "registry": [],
        "floors": {"releases": 0, "registry": 0},
    });
    let payload = dist::make_payload(Kind::Roles, 1, 0, "t", body.to_string().as_bytes()).unwrap();
    assert!(Roles::checkpoint(&envelope(Kind::Roles, &payload, &[&key()])).is_err());
}

#[test]
fn the_higher_of_the_checkpoint_and_the_built_in_chain_is_where_the_roles_start() {
    let chain = Chain::new();
    let dir = folder("stored-checkpoint");
    let one = chain.anchor(&[chain.roles(1, 0)]);
    let two = chain.anchor(&[chain.roles(1, 0), chain.roles(2, 0)]);
    // Nothing stored: the end of the built-in chain.
    assert_eq!(starting_roles(&dir, &two).unwrap().epoch, 2);
    fs::create_dir_all(chain.state(&dir)).unwrap();
    fs::write(chain.state(&dir).join("roles.json"), chain.roles(3, 0)).unwrap();
    // A checkpoint above the chain's end wins, whatever the chain's length.
    assert_eq!(starting_roles(&dir, &one).unwrap().epoch, 3);
    assert_eq!(starting_roles(&dir, &chain.anchor(&[])).unwrap().epoch, 3);
    // A longer chain that passes the checkpoint wins.
    let four = chain.anchor(&(1..=4).map(|e| chain.roles(e, 0)).collect::<Vec<_>>());
    assert_eq!(starting_roles(&dir, &four).unwrap().epoch, 4);
}

#[test]
fn a_new_epoch_supersedes_the_old_list_until_its_own_arrives() {
    let chain = Chain::new();
    let dir = folder("superseded");
    let anchor = chain.anchor(&[chain.roles(1, 0)]);
    let mut hosts = Hosts::default();
    hosts.put(
        PRIMARY,
        "releases.json",
        chain.releases(1, 9, "old", &[PRIMARY]),
    );
    refresh(&dir, &anchor, &built_in(&[PRIMARY]), hosts.fetch()).unwrap();
    // The new roles arrive before the publisher re-signed the list: nothing to download by.
    hosts.put(PRIMARY, "roles-2.json", chain.roles(2, 0));
    let done = refresh(&dir, &anchor, &built_in(&[PRIMARY]), hosts.fetch()).unwrap();
    assert_eq!(
        done.snapshot.releases,
        Some(Record::Superseded { epoch: 1 })
    );
    assert!(done.snapshot.releases().is_err());
    // Any list of the new epoch outranks it, whatever its seq.
    hosts.put(
        PRIMARY,
        "releases.json",
        chain.releases(2, 0, "new", &[PRIMARY]),
    );
    let done = refresh(&dir, &anchor, &built_in(&[PRIMARY]), hosts.fetch()).unwrap();
    assert_eq!(title(&done.snapshot), "new");
}

#[test]
fn a_capped_walk_keeps_its_last_epoch_and_resumes_from_it() {
    let chain = Chain::new();
    let dir = folder("capped");
    let anchor = chain.anchor(&[chain.roles(1, 0)]);
    let mut hosts = Hosts::default();
    let last = 2 + dist::MAX_STEPS as u64;
    for epoch in 2..=last {
        hosts.put(
            PRIMARY,
            &format!("roles-{epoch}.json"),
            chain.roles(epoch, 0),
        );
    }
    let done = refresh(&dir, &anchor, &built_in(&[PRIMARY]), hosts.fetch()).unwrap();
    assert_eq!(done.roles, WalkEnd::Capped);
    assert_eq!(done.snapshot.roles.epoch, last - 1);
    let done = refresh(&dir, &anchor, &built_in(&[PRIMARY]), hosts.fetch()).unwrap();
    assert_eq!(done.roles, WalkEnd::Current);
    assert_eq!(done.snapshot.roles.epoch, last);
}

#[test]
fn a_cold_start_with_the_primary_blocked_recovers_through_the_second_base() {
    let chain = Chain::new();
    let dir = folder("second-base");
    let anchor = chain.anchor(&[chain.roles(1, 0)]);
    let mut hosts = Hosts::default();
    hosts.put(SECOND, "roles-2.json", chain.roles(2, 0));
    hosts.put(
        SECOND,
        "releases.json",
        chain.releases(2, 1, "second", &[PRIMARY, SECOND]),
    );
    let bases = built_in(&[PRIMARY, SECOND]);
    let done = refresh(&dir, &anchor, &bases, hosts.fetch()).unwrap();
    assert_eq!(
        (done.snapshot.roles.epoch, title(&done.snapshot).as_str()),
        (2, "second")
    );
}

#[test]
fn a_list_named_base_is_tried_after_the_built_in_ones() {
    let chain = Chain::new();
    let dir = folder("named-base");
    let anchor = chain.anchor(&[chain.roles(1, 0)]);
    let mut hosts = Hosts::default();
    hosts.put(
        PRIMARY,
        "releases.json",
        chain.releases(1, 1, "one", &[PRIMARY, SECOND]),
    );
    refresh(&dir, &anchor, &built_in(&[PRIMARY]), hosts.fetch()).unwrap();
    // The primary goes away; the base the stored list names still serves the next list.
    let mut hosts = Hosts::default();
    hosts.put(
        SECOND,
        "releases.json",
        chain.releases(1, 2, "two", &[SECOND]),
    );
    let done = refresh(&dir, &anchor, &built_in(&[PRIMARY]), hosts.fetch()).unwrap();
    assert_eq!(title(&done.snapshot), "two");
    // Only the releases list names the second base, so its missing registry list is no reason.
    let gone = |kind| (kind, "404".to_owned());
    assert_eq!(
        done.snapshot.failed,
        [gone(Kind::Releases), gone(Kind::Registry)]
    );
}

#[test]
fn the_built_in_bases_keep_their_tries() {
    let named: Vec<String> = (0..6)
        .map(|i| format!("https://n{i}/{{tag}}/{{file}}"))
        .collect();
    let named: Vec<&String> = named.iter().collect();
    let tried = tried_bases(&built_in(&[PRIMARY, SECOND]), &named);
    assert_eq!(tried.len(), MAX_BASES);
    assert_eq!(&tried[..2], &[PRIMARY.to_string(), SECOND.to_string()]);
    // A base named twice is tried once.
    let again = [&tried[0]];
    assert_eq!(
        tried_bases(&built_in(&[PRIMARY]), &again),
        vec![PRIMARY.to_string()]
    );
}

#[test]
fn the_highest_copy_the_bases_serve_is_stored() {
    let chain = Chain::new();
    let dir = folder("highest");
    let anchor = chain.anchor(&[chain.roles(1, 0)]);
    let mut hosts = Hosts::default();
    hosts.put(
        PRIMARY,
        "releases.json",
        chain.releases(1, 3, "three", &[PRIMARY]),
    );
    hosts.put(
        SECOND,
        "releases.json",
        chain.releases(1, 5, "five", &[PRIMARY]),
    );
    let done = refresh(&dir, &anchor, &built_in(&[PRIMARY, SECOND]), hosts.fetch()).unwrap();
    assert_eq!(title(&done.snapshot), "five");
}

#[test]
fn every_fetch_is_capped_at_its_files_cap() {
    let chain = Chain::new();
    let dir = folder("cap");
    let anchor = chain.anchor(&[chain.roles(1, 0)]);
    let mut caps = Vec::new();
    refresh(&dir, &anchor, &built_in(&[PRIMARY]), |url, cap| {
        caps.push((url.rsplit('/').next().unwrap().to_string(), cap));
        Err("404".into())
    })
    .unwrap();
    let want = [
        ("roles-2.json", dist::MAX_ROLES_ENVELOPE),
        ("releases.json", dist::MAX_ENVELOPE),
        ("registry.json", dist::MAX_ENVELOPE),
    ];
    let want: Vec<_> = want.iter().map(|(n, c)| (n.to_string(), *c)).collect();
    assert_eq!(caps, want);
}

#[test]
fn a_refresh_fetches_unlocked_and_commits_under_the_lock() {
    let chain = Chain::new();
    let dir = folder("lock");
    let anchor = chain.anchor(&[chain.roles(1, 0)]);
    let mut hosts = Hosts::default();
    hosts.put(
        PRIMARY,
        "releases.json",
        chain.releases(1, 5, "five", &[PRIMARY]),
    );
    let lock_path = chain.state(&dir).join(LOCK_FILE);
    let mut fetch = hosts.fetch();
    let mut holder = None;
    refresh(&dir, &anchor, &built_in(&[PRIMARY]), |url, cap| {
        if holder.is_none() {
            // Nothing holds the lock while fetching: take it, and give it back a little later.
            let other = fs::File::open(&lock_path).unwrap();
            other.try_lock().unwrap();
            holder = Some(std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(300));
                let released = Instant::now();
                drop(other);
                released
            }));
        }
        fetch(url, cap)
    })
    .unwrap();
    let committed = Instant::now();
    let released = holder.unwrap().join().unwrap();
    assert!(committed > released, "the commit didn't wait for the lock");
    assert_eq!(title(&snapshot(&dir, &anchor).unwrap()), "five");
}

#[test]
fn a_snapshot_held_keeps_the_lock_until_its_callback_returns() {
    let chain = Chain::new();
    let dir = folder("held");
    let anchor = chain.anchor(&[chain.roles(1, 0)]);
    let mut hosts = Hosts::default();
    hosts.put(
        PRIMARY,
        "releases.json",
        chain.releases(1, 5, "five", &[PRIMARY]),
    );
    refresh(&dir, &anchor, &built_in(&[PRIMARY]), hosts.fetch()).unwrap();
    let other = fs::File::open(chain.state(&dir).join(LOCK_FILE)).unwrap();
    let seen = with_snapshot(&dir, &anchor, |held| {
        assert!(
            other.try_lock().is_err(),
            "a writer took the lock inside the callback"
        );
        title(&held.unwrap())
    });
    assert_eq!(seen, "five");
    other.try_lock().unwrap();
}

#[test]
fn a_snapshot_during_a_slow_fetch_returns_at_once() {
    let chain = Chain::new();
    let dir = folder("slow-fetch");
    let anchor = chain.anchor(&[chain.roles(1, 0)]);
    let mut asked = false;
    refresh(&dir, &anchor, &built_in(&[PRIMARY]), |_, _| {
        if !asked {
            asked = true;
            let (sent, read) = mpsc::channel();
            let (dir, anchor) = (dir.clone(), anchor.clone());
            std::thread::spawn(move || sent.send(snapshot(&dir, &anchor).is_ok()).unwrap());
            assert_eq!(read.recv_timeout(Duration::from_secs(5)), Ok(true));
        }
        Err("404".into())
    })
    .unwrap();
    assert!(asked);
}

#[test]
fn a_refresh_never_lowers_a_record_stored_while_it_fetched() {
    let chain = Chain::new();
    let dir = folder("race");
    let anchor = chain.anchor(&[chain.roles(1, 0)]);
    let mut low = Hosts::default();
    low.put(
        PRIMARY,
        "releases.json",
        chain.releases(1, 5, "five", &[PRIMARY]),
    );
    let mut high = Hosts::default();
    high.put(
        PRIMARY,
        "releases.json",
        chain.releases(1, 9, "nine", &[PRIMARY]),
    );
    let high = std::sync::Arc::new(high);
    let mut fetch = low.fetch();
    let mut raced = false;
    refresh(&dir, &anchor, &built_in(&[PRIMARY]), |url, cap| {
        if !raced {
            raced = true;
            // Another refresh runs to the end while this one fetches.
            let (sent, read) = mpsc::channel();
            let (dir, anchor, high) = (dir.clone(), anchor.clone(), high.clone());
            std::thread::spawn(move || {
                let done = refresh(&dir, &anchor, &built_in(&[PRIMARY]), high.fetch());
                sent.send(done.is_ok()).unwrap();
            });
            assert_eq!(read.recv_timeout(Duration::from_secs(5)), Ok(true));
        }
        fetch(url, cap)
    })
    .unwrap();
    assert_eq!(title(&snapshot(&dir, &anchor).unwrap()), "nine");
}

#[test]
fn a_snapshot_without_a_lock_reads_nothing() {
    let chain = Chain::new();
    let dir = folder("no-lock");
    let anchor = chain.anchor(&[chain.roles(1, 0)]);
    // Records with no lock can't come from a refresh, so they are not read.
    let state = state_dir(&dir, &anchor);
    fs::create_dir_all(&state).unwrap();
    fs::write(state.join("roles.json"), chain.roles(2, 0)).unwrap();
    let releases = chain.releases(1, 5, "five", &[PRIMARY]);
    fs::write(state.join("releases.json"), releases).unwrap();
    let empty = snapshot(&dir, &anchor).unwrap();
    assert_eq!((empty.roles.epoch, empty.releases.is_none()), (1, true));
    assert_eq!(empty.dir, chain.state(&dir));
}

#[test]
fn a_roles_file_past_its_cap_is_not_fetched() {
    let chain = Chain::new();
    let dir = folder("roles-cap");
    let anchor = chain.anchor(&[chain.roles(1, 0)]);
    let mut padded = chain.roles(2, 0);
    padded.resize(dist::MAX_ROLES_ENVELOPE + 1, b' ');
    let mut hosts = Hosts::default();
    hosts.put(PRIMARY, "roles-2.json", padded);
    let done = refresh(&dir, &anchor, &built_in(&[PRIMARY]), hosts.fetch()).unwrap();
    assert_eq!(
        (done.snapshot.roles.epoch, done.roles),
        (1, WalkEnd::Current)
    );
}

#[test]
fn a_chain_raised_past_what_was_fetched_is_not_called_current() {
    let chain = Chain::new();
    let dir = folder("beyond");
    let anchor = chain.anchor(&[chain.roles(1, 0)]);
    let mut ahead = Hosts::default();
    ahead.put(PRIMARY, "roles-2.json", chain.roles(2, 0));
    let ahead = std::sync::Arc::new(ahead);
    let mut raced = false;
    let done = refresh(&dir, &anchor, &built_in(&[PRIMARY]), |_, _| {
        if !raced {
            raced = true;
            // Another refresh stores epoch 2 while this one finds no epoch 2.
            let (sent, read) = mpsc::channel();
            let (dir, anchor, ahead) = (dir.clone(), anchor.clone(), ahead.clone());
            std::thread::spawn(move || {
                let done = refresh(&dir, &anchor, &built_in(&[PRIMARY]), ahead.fetch());
                sent.send(done.is_ok()).unwrap();
            });
            assert_eq!(read.recv_timeout(Duration::from_secs(5)), Ok(true));
        }
        Err("404".into())
    })
    .unwrap();
    assert_eq!(
        (done.snapshot.roles.epoch, done.roles),
        (2, WalkEnd::Capped)
    );
}

#[test]
fn a_snapshot_only_reads() {
    let chain = Chain::new();
    let dir = folder("read-only");
    let anchor = chain.anchor(&[chain.roles(1, 0)]);
    // Before any refresh: an empty state, and no folder made.
    let empty = snapshot(&dir, &anchor).unwrap();
    assert_eq!((empty.roles.epoch, empty.releases.is_none()), (1, true));
    assert!(!chain.state(&dir).exists());
    let mut hosts = Hosts::default();
    hosts.put(
        PRIMARY,
        "releases.json",
        chain.releases(1, 5, "five", &[PRIMARY]),
    );
    refresh(&dir, &anchor, &built_in(&[PRIMARY]), hosts.fetch()).unwrap();
    // A lock file that can't be written to still takes a shared lock.
    let lock = chain.state(&dir).join(LOCK_FILE);
    let mut permissions = fs::metadata(&lock).unwrap().permissions();
    permissions.set_readonly(true);
    fs::set_permissions(&lock, permissions.clone()).unwrap();
    let read = snapshot(&dir, &anchor);
    #[allow(clippy::permissions_set_readonly_false)]
    permissions.set_readonly(false);
    fs::set_permissions(&lock, permissions).unwrap();
    assert_eq!(title(&read.unwrap()), "five");
}

#[test]
fn embedded_roles_signed_by_another_root_are_refused() {
    let other = Chain::new();
    let chain = Chain::new();
    let dir = folder("other-root");
    let forged = chain.anchor(&[other.roles(1, 0)]);
    let error = starting_roles(&dir, &forged).unwrap_err();
    assert!(error.contains("the built-in roles"), "{error}");
    assert!(snapshot(&dir, &forged).is_err());
    let anchor = chain.anchor(&[chain.roles(1, 0)]);
    assert_eq!(starting_roles(&dir, &anchor).unwrap().epoch, 1);
}

#[test]
fn a_longer_built_in_chain_is_stored_for_clients_with_a_shorter_one() {
    let chain = Chain::new();
    let dir = folder("longer-chain");
    let mut hosts = Hosts::default();
    hosts.put(
        PRIMARY,
        "releases.json",
        chain.releases(1, 5, "one", &[PRIMARY]),
    );
    let short = chain.anchor(&[chain.roles(1, 0)]);
    refresh(&dir, &short, &built_in(&[PRIMARY]), hosts.fetch()).unwrap();
    // A client built after the bump finds nothing newer than its own chain.
    let long = chain.anchor(&[chain.roles(1, 0), chain.roles(2, 0)]);
    refresh(&dir, &long, &built_in(&[PRIMARY]), Hosts::default().fetch()).unwrap();
    let stored = fs::read(chain.state(&dir).join("roles.json")).unwrap();
    assert_eq!(Roles::checkpoint(&stored).unwrap().epoch, 2);
    let behind = snapshot(&dir, &short).unwrap();
    assert_eq!(behind.roles.epoch, 2);
    assert_eq!(behind.releases, Some(Record::Superseded { epoch: 1 }));
}

#[test]
fn a_new_root_starts_clean_and_the_same_root_keeps_its_state() {
    let old = Chain::new();
    let new = Chain::new();
    let dir = folder("new-root");
    let mut hosts = Hosts::default();
    hosts.put(PRIMARY, "roles-2.json", old.roles(2, 0));
    hosts.put(
        PRIMARY,
        "releases.json",
        old.releases(2, 7, "old", &[PRIMARY]),
    );
    let old_anchor = old.anchor(&[old.roles(1, 0)]);
    refresh(&dir, &old_anchor, &built_in(&[PRIMARY]), hosts.fetch()).unwrap();
    // The same root with a longer built-in chain keeps the checkpoint and the record.
    let longer = old.anchor(&[old.roles(1, 0), old.roles(2, 0)]);
    let kept = snapshot(&dir, &longer).unwrap();
    assert_eq!((kept.roles.epoch, title(&kept).as_str()), (2, "old"));
    // A client built with a new root ignores the old root's checkpoint and records, and takes
    // the new root's lists.
    let new_anchor = new.anchor(&[new.roles(1, 0)]);
    let fresh = snapshot(&dir, &new_anchor).unwrap();
    assert_eq!((fresh.roles.epoch, fresh.releases.is_none()), (1, true));
    let mut hosts = Hosts::default();
    hosts.put(
        PRIMARY,
        "releases.json",
        new.releases(1, 1, "new", &[PRIMARY]),
    );
    let done = refresh(&dir, &new_anchor, &built_in(&[PRIMARY]), hosts.fetch()).unwrap();
    assert_eq!(
        (done.snapshot.roles.epoch, title(&done.snapshot).as_str()),
        (1, "new")
    );
    assert_ne!(old.root().digest(), new.root().digest());
}

#[test]
fn a_superseded_lists_bases_are_still_tried() {
    let chain = Chain::new();
    let dir = folder("superseded-bases");
    let anchor = chain.anchor(&[chain.roles(1, 0)]);
    let mut hosts = Hosts::default();
    hosts.put(
        PRIMARY,
        "releases.json",
        chain.releases(1, 1, "one", &[SECOND]),
    );
    refresh(&dir, &anchor, &built_in(&[PRIMARY]), hosts.fetch()).unwrap();
    // The built-in host goes away. The named host has the roles bump but not yet the new list.
    let mut hosts = Hosts::default();
    hosts.put(SECOND, "roles-2.json", chain.roles(2, 0));
    let done = refresh(&dir, &anchor, &built_in(&[PRIMARY]), hosts.fetch()).unwrap();
    assert_eq!(
        done.snapshot.releases,
        Some(Record::Superseded { epoch: 1 })
    );
    // Once it has the new list, the superseded list's base still leads there.
    hosts.put(
        SECOND,
        "releases.json",
        chain.releases(2, 1, "two", &[SECOND]),
    );
    let done = refresh(&dir, &anchor, &built_in(&[PRIMARY]), hosts.fetch()).unwrap();
    assert_eq!(title(&done.snapshot), "two");
}

#[test]
fn a_snapshot_waits_for_a_refresh_to_finish() {
    let chain = Chain::new();
    let dir = folder("snapshot-lock");
    let anchor = chain.anchor(&[chain.roles(1, 0)]);
    let state = chain.state(&dir);
    fs::create_dir_all(&state).unwrap();
    let writer = lock_file(&state).unwrap();
    writer.lock().unwrap();
    let (sent, read) = std::sync::mpsc::channel();
    let reader = std::thread::spawn(move || sent.send(snapshot(&dir, &anchor).is_ok()).unwrap());
    let waited = read.recv_timeout(std::time::Duration::from_millis(300));
    assert!(waited.is_err(), "the snapshot didn't wait for the lock");
    drop(writer);
    assert!(read.recv().unwrap());
    reader.join().unwrap();
}

#[test]
fn an_oversized_stored_file_is_read_only_up_to_the_cap() {
    let chain = Chain::new();
    let dir = folder("oversized");
    let anchor = chain.anchor(&[chain.roles(1, 0)]);
    let path = chain.state(&dir).join("releases.json");
    lock_file(&chain.state(&dir)).unwrap();
    fs::write(&path, vec![b' '; dist::MAX_ENVELOPE + 10]).unwrap();
    assert_eq!(read_envelope(&path).unwrap().len(), dist::MAX_ENVELOPE + 1);
    assert!(matches!(
        snapshot(&dir, &anchor).unwrap().releases,
        Some(Record::Damaged(_))
    ));
    let _ = fs::remove_dir_all(dir);
}

/// A records folder and its state folder are made private, and either one another account could
/// write, or a link in the state folder's place, is refused.
#[cfg(unix)]
#[test]
fn a_records_folder_another_account_could_write_is_refused() {
    use std::os::unix::fs::PermissionsExt;
    let anchor = Anchor::built_in();
    let dir = folder("private").join("records");
    let state = state_dir(&dir, &anchor);
    private_dir(&dir, &anchor).unwrap();
    for made in [&dir, &state] {
        assert_eq!(
            fs::metadata(made).unwrap().permissions().mode() & 0o777,
            0o700
        );
    }
    for (folder, back) in [(&dir, 0o755), (&state, 0o700)] {
        for mode in [0o770, 0o707, 0o777] {
            fs::set_permissions(folder, fs::Permissions::from_mode(mode)).unwrap();
            let error = private_dir(&dir, &anchor).unwrap_err();
            assert!(
                error.contains("could be changed by another account"),
                "{}: {mode:o}: {error}",
                folder.display()
            );
        }
        // Only its owner can write a 0755 records folder.
        fs::set_permissions(folder, fs::Permissions::from_mode(back)).unwrap();
        private_dir(&dir, &anchor).unwrap();
    }
    let elsewhere = dir.with_file_name("elsewhere");
    fs::create_dir(&elsewhere).unwrap();
    fs::set_permissions(&elsewhere, fs::Permissions::from_mode(0o700)).unwrap();
    fs::remove_dir(&state).unwrap();
    std::os::unix::fs::symlink(&elsewhere, &state).unwrap();
    let error = private_dir(&dir, &anchor).unwrap_err();
    assert!(
        error.contains("could be changed by another account"),
        "{error}"
    );
}
