//! The registry index through Horizon's signed registry list (mirror v2, #21270): the list verified for this
//! operation pins the index's SHA-256 and size; the index is fetched as `(objects, <sha256>)` from the list's bases
//! and kept in the game folder by that digest (`index::record`), where the game reads it too.
use horizon_platform::mod_package::index::record::{self, Pin, Record};
use horizon_release_sign::dist::{self, Body, Kind, List};
use horizon_release_sign::dist_store::Snapshot;
use std::fs;
use std::io::Read;
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// A registry list as verified at the start of one operation: what the index must be, and where the files it lists
/// may come from. An operation keeps it to the end, whatever a refresh meanwhile verifies.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Verified {
    epoch: u64,
    seq: u64,
    pub(super) pin: Pin,
    bases: Vec<String>,
}

impl Verified {
    pub(super) fn of(list: &List) -> Result<Self, String> {
        let Body::Registry(registry) = &list.body else {
            return Err("Horizon's registry list isn't a registry list.".into());
        };
        Ok(Verified {
            epoch: list.epoch,
            seq: list.seq,
            pin: Pin {
                sha256: registry.index.sha256.clone(),
                size: registry.index.size,
            },
            bases: registry.bases.clone(),
        })
    }

    fn record(&self) -> Record {
        Record {
            epoch: self.epoch,
            seq: self.seq,
            index: self.pin.clone(),
        }
    }

    /// Whether `url` is under one of the list's bases: its origin and path up to the first `{`, so a base on a
    /// shared host allows only its own folder. A path that could climb out of it (`..`, `.`, `\`, or
    /// those encoded: `%2e`, `%2f`, `%5c`) never is.
    pub fn allows(&self, url: &str) -> bool {
        let path = url.split(['?', '#']).next().unwrap_or(url);
        let climbs = path.contains('\\')
            || ["%2e", "%2f", "%5c"]
                .iter()
                .any(|e| path.to_ascii_lowercase().contains(e))
            || path.split('/').any(|s| s == "." || s == "..");
        !climbs
            && self
                .bases
                .iter()
                .filter_map(|b| prefix(b))
                .any(|p| url.starts_with(p))
    }
}

/// `https://<host>/<path up to the last / before the first {>`; None for anything else.
fn prefix(base: &str) -> Option<&str> {
    let head = &base[..base.find('{').unwrap_or(base.len())];
    let after = head.strip_prefix("https://")?;
    let host = &after[..after.find('/')?];
    if host.is_empty() || host.contains('@') {
        return None;
    }
    head.rfind('/').map(|end| &head[..=end])
}

impl Verified {
    /// The registry list `snapshot` holds.
    pub(super) fn in_snapshot(snapshot: Result<Snapshot, String>) -> Result<Self, String> {
        snapshot
            .and_then(|s| s.list(Kind::Registry).cloned())
            .and_then(|list| Verified::of(&list))
    }
}

/// Runs `then` with the registry list the launcher's store holds now, never the network, under the store's shared
/// lock ([`crate::dist::with_snapshot`]): no refresh commits until `then` returns.
pub(super) fn now(then: &mut dyn FnMut(Result<Verified, String>)) {
    crate::dist::with_snapshot(|snapshot| then(Verified::in_snapshot(snapshot)))
}

/// What the store holds now, given to a callback under its lock: [`now`], or a test's store.
pub(super) type Now<'a> = dyn Fn(&mut dyn FnMut(Result<Verified, String>)) + 'a;

/// The list `now` gives, read once.
fn read_now(now: &Now<'_>) -> Result<Verified, String> {
    let mut read = Err("the registry list wasn't read".to_string());
    now(&mut |list| read = list);
    read
}

/// The list the store holds for an operation (`now`). When there is none (never fetched, superseded, damaged),
/// `home`'s copy is cleared too ([`withdraw`]), so the game stops reading the last one.
pub(super) fn verified(home: &Path, now: &Now<'_>) -> Result<Verified, String> {
    let list = read_now(now);
    if list.is_err() {
        withdraw(home, now);
    }
    list
}

/// Removes `home`'s copy, so the game reads none, by the same check as [`follow`]: a copy another operation made
/// the store's record meanwhile stays. Looked for without the install lock first: until the registry list is
/// published there is none, and an operation shouldn't wait on an install for nothing.
fn withdraw(home: &Path, now: &Now<'_>) {
    if !matches!(record::stored(home), Ok(None)) {
        publish(home, None, now);
    }
}

/// When the dist records were last refreshed from the network.
static REFRESHED: Mutex<Option<Instant>> = Mutex::new(None);

/// The registry list for an operation on `home`: the records are refreshed from the network when the last refresh
/// is ten minutes old, and the local snapshot is read every time.
pub fn current(home: &Path) -> Result<Verified, String> {
    current_in(
        &|| crate::dist::refresh().map(drop),
        &now,
        home,
        super::FRESH,
    )
}

/// [`current`] by these `refresh` and `now`, refreshing when the last refresh is `fresh` old. Offline or refused,
/// the list already verified stays.
pub(super) fn current_in(
    refresh: &dyn Fn() -> Result<(), String>,
    now: &Now<'_>,
    home: &Path,
    fresh: Duration,
) -> Result<Verified, String> {
    let due = {
        let mut at = REFRESHED.lock().unwrap_or_else(|e| e.into_inner());
        let due = at.is_none_or(|at| at.elapsed() >= fresh);
        if due {
            *at = Some(Instant::now());
        }
        due
    };
    let refreshed = !due || refresh().is_ok();
    let list = verified(home, now);
    // Offline with nothing verified yet: the next operation tries the network again.
    if !refreshed && list.is_err() {
        *REFRESHED.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
    list
}

/// A fetch of a URL's body, at most so many bytes.
pub(super) type Get<'a> = dyn Fn(&str, u64) -> Result<Vec<u8>, String> + 'a;

/// The index `list` pins: kept in `home`, else fetched from its bases. `home`'s copy follows the store ([`follow`],
/// `now` being what the store holds then), or is removed when the index can't be had.
pub(super) fn text(
    home: &Path,
    list: &Verified,
    get: &Get<'_>,
    now: &Now<'_>,
) -> Result<String, String> {
    let pin = &list.pin;
    if pin.size > record::MAX_INDEX {
        return Err(format!(
            "The registry index is larger than {} bytes.",
            record::MAX_INDEX
        ));
    }
    let own = record::read(home, Some(pin));
    let kept = own.is_ok();
    let text = match own.or_else(|_| fetch(list, get)) {
        Ok(text) => text,
        Err(e) => {
            withdraw(home, now);
            return Err(e);
        }
    };
    follow(home, list, &text, kept, now);
    Ok(text)
}

fn fetch(list: &Verified, get: &Get<'_>) -> Result<String, String> {
    let pin = &list.pin;
    let mut why = String::from("the registry list names no base");
    let bytes = list.bases.iter().find_map(|base| {
        match get(&dist::fill(base, "objects", &pin.sha256), pin.size) {
            Ok(b)
                if b.len() as u64 == pin.size
                    && horizon_release_sign::sha256_hex(&b) == pin.sha256 =>
            {
                Some(b)
            }
            Ok(_) => {
                why = format!("{base} serves another file");
                None
            }
            Err(e) => {
                why = e;
                None
            }
        }
    });
    let bytes = bytes.ok_or_else(|| format!("The registry index can't be fetched: {why}"))?;
    String::from_utf8(bytes).map_err(|_| "The registry index isn't text.".to_string())
}

/// Makes `home`'s copy `list`'s ([`publish`]), unless `kept` (`text` is `home`'s own file) and its record names this
/// list already.
fn follow(home: &Path, list: &Verified, text: &str, kept: bool, now: &Now<'_>) {
    let record = list.record();
    if kept && record::stored(home).ok().flatten() == Some(record) {
        return;
    }
    publish(home, Some((list, text)), now);
}

/// The one path that writes or clears `home`'s copy. Under the folder's install lock the store is read again (`now`,
/// no network), and its shared lock is held until the copy is written: no refresh commits in between. Only the
/// record the store holds then is written (`ours`, when it is that record): an operation that read its list before
/// another launcher stored a newer one, or a takedown, never writes its older list back. Otherwise the copy is
/// cleared, unless it is the store's record already; the next operation fills it. A failure is logged, not
/// returned: the verified bytes are in hand, and the game reads no copy rather than a wrong one.
///
/// Lock order: the game folder's lock, then the store's (shared). A store refresh takes only the store's lock, and
/// never a game folder's.
fn publish(home: &Path, ours: Option<(&Verified, &str)>, now: &Now<'_>) {
    let mut written = Err("the registry list wasn't read".to_string());
    match crate::browser::lock_home(home) {
        Err(e) => written = Err(format!("{}: {e}", home.display())),
        Ok(_lock) => now(&mut |list| {
            let held = list.map(|list| list.record());
            written = match (held, ours) {
                (Ok(held), Some((list, text))) if held == list.record() => {
                    record::store(home, &held, text.as_bytes())
                        // For games from before v2, which read only this path.
                        .map(|()| drop(fs::write(home.join(super::CACHE), text)))
                }
                (Ok(held), _) if record::stored(home).ok().flatten().as_ref() == Some(&held) => {
                    Ok(())
                }
                _ => record::clear(home),
            };
        }),
    }
    if let Err(e) = written {
        eprintln!("Horizon: the game folder's registry copy wasn't updated: {e}");
    }
}

/// The index the verified list pins, never the network, with `home`'s copy made the list's: read from `home`, else
/// from the launcher's game folder. A pin whose file went (another launcher moved on and pruned it) is tried once
/// more on a fresh snapshot. When the pinned index isn't on this computer, `home`'s copy is cleared.
pub fn sync(home: &Path) -> Result<(Verified, String), String> {
    sync_in(&now, &crate::backend::game_home(), home)
}

/// [`sync`] by the store `now` reads, the launcher's game folder being `main`.
pub(super) fn sync_in(
    now: &Now<'_>,
    main: &Path,
    home: &Path,
) -> Result<(Verified, String), String> {
    let mut retried = false;
    loop {
        let list = verified(home, now)?;
        let own = record::read(home, Some(&list.pin));
        let kept = own.is_ok();
        match own.or_else(|_| record::read(main, Some(&list.pin))) {
            Ok(text) => {
                follow(home, &list, &text, kept, now);
                return Ok((list, text));
            }
            Err(e) if retried => {
                withdraw(home, now);
                return Err(e);
            }
            Err(_) => retried = true,
        }
    }
}

/// `url`'s body, at most `max` bytes, as the launcher's other signed downloads are fetched ([`crate::dist::open`]).
pub(super) fn get(url: &str, max: u64) -> Result<Vec<u8>, String> {
    let response = crate::dist::open(url)?.ok_or_else(|| format!("{url} answered 404"))?;
    let mut body = Vec::new();
    crate::dist::AtMost::new(response.into_reader(), max, url)
        .read_to_end(&mut body)
        .map_err(|e| format!("Download interrupted: {e}"))?;
    Ok(body)
}
