//! A client's stored dist state (docs/security.md, "Signed lists"): the roles checkpoint and the
//! releases and registry records, raised by [`refresh`] and read once per operation by
//! [`snapshot`]. The transport is the caller's: every fetch goes through its closure, which must
//! stop reading past the cap it is given.
//!
//! The state lives in a folder named for the trust anchor's root, so a client built with another
//! root starts clean rather than following state its own root never vouched for. Records are the
//! verified envelopes as served. They only rise, each written to a temporary file and renamed into
//! place while the folder's lock is held, so readers never see half a file and two refreshes never
//! lower one another's record.
//!
//! The folder must be writable only by the account that runs its consumer: the player's launcher
//! data folder, the server's own data folder, the user's SDK cache. Within that boundary the stored
//! roles checkpoint and a superseded list's bases are trusted local state, not re-walked from the
//! anchor on every read. The consumer creates its own data folder; a refresh creates only the state
//! folder inside it.
//!
//! A refresh holds at most [`dist::MAX_STEPS`] roles files of [`dist::MAX_ROLES_ENVELOPE`] each
//! (64 × 64 KiB = 4 MiB) and the best copy of each list (2 × 4 MiB), plus one copy being checked.

use crate::dist::{self, Kind, List, Record, Registry, Releases, Roles, Root, WalkEnd};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

/// The root built into every client: its keys and how many must sign a roles file.
const ROOT_KEYS: &str = include_str!("../root-keys.txt");

/// The signed roles files built into every client, `roles-1.json` first, byte for byte as
/// published; each later file is one more `include_bytes!` line.
const BUILT_IN_CHAIN: &[&[u8]] = &[include_bytes!("../roles-1.json")];

/// The most bases one list is tried from, the built-in ones first.
pub const MAX_BASES: usize = 4;
/// How many of those tries stay with the built-in bases, so a list can't crowd recovery out.
const BUILT_IN_TRIES: usize = 2;

const ROLES_FILE: &str = "roles.json";
const LOCK_FILE: &str = ".lock";

/// The built-in root.
pub fn root() -> Root {
    Root::parse(ROOT_KEYS).expect("root-keys.txt parses (a test checks it)")
}

/// What a client trusts before it has fetched anything: a root, and the roles files it builds in,
/// `roles-1.json` first, each verified from the root with [`Roles::next`].
#[derive(Clone, Debug)]
pub struct Anchor<'a> {
    pub root: Root,
    pub chain: &'a [&'a [u8]],
}

impl Anchor<'static> {
    /// The anchor every Horizon client ships: [`root`] and the built-in roles files.
    pub fn built_in() -> Self {
        Self {
            root: root(),
            chain: BUILT_IN_CHAIN,
        }
    }
}

impl Anchor<'_> {
    /// The roles at the end of the built-in chain.
    fn roles(&self) -> Result<Roles, String> {
        self.chain
            .iter()
            .try_fold(Roles::from_root(self.root.clone()), |roles, bytes| {
                roles
                    .next(bytes)
                    .map_err(|e| format!("the built-in roles: {e}"))
            })
    }
}

/// Makes `dir`, a consumer's records folder, and the anchor's state folder in it ready to hold its
/// state: created if missing, and on Unix private to this account (mode 0700). An existing one that
/// another account could write (group- or world-writable, owned by another user, or a link) is
/// refused, since whoever can write it can replace the roles checkpoint. Its parents are the
/// consumer's to keep.
pub fn private_dir(dir: &Path, anchor: &Anchor) -> Result<(), String> {
    private(dir)?;
    private(&state_dir(dir, anchor))
}

fn private(dir: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
        if let Some(parent) = dir.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
        match fs::DirBuilder::new().mode(0o700).create(dir) {
            Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => {
                return Err(format!("{}: {e}", dir.display()));
            }
            _ => {}
        }
        let meta = fs::symlink_metadata(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        // SAFETY: geteuid has no preconditions and cannot fail.
        let me = unsafe { libc::geteuid() };
        if !meta.is_dir() || meta.uid() != me || meta.permissions().mode() & 0o022 != 0 {
            return Err(format!(
                "{0} could be changed by another account, so Horizon's signed lists can't be kept \
                 there: make it a folder of your own that only you can write (`chmod 700 {0}`)",
                dir.display()
            ));
        }
    }
    #[cfg(not(unix))]
    fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    Ok(())
}

/// The anchor's state folder under `dir`: named for its root alone, so a longer built-in chain
/// keeps the records it has. Whatever removes or inspects a client's state uses this path.
pub fn state_dir(dir: &Path, anchor: &Anchor) -> PathBuf {
    dir.join(&anchor.root.digest()[..16])
}

/// A stored file's bytes, at most [`dist::MAX_ENVELOPE`] + 1 of them, so a file too large for
/// an envelope is refused by its parser without being read whole.
pub fn read_envelope(path: &Path) -> std::io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(dist::MAX_ENVELOPE as u64 + 1)
        .read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// The file at `path`, or None when there is none.
fn read_stored(path: &Path) -> Result<Option<Vec<u8>>, String> {
    match read_envelope(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

fn record_file(kind: Kind) -> String {
    format!("{}.json", kind.name())
}

/// The roles an operation starts from: the stored checkpoint or the end of the anchor's chain,
/// whichever has the higher epoch. A checkpoint that is there but no longer verifies fails closed,
/// and so does a built-in chain its root didn't sign.
pub fn starting_roles(dir: &Path, anchor: &Anchor) -> Result<Roles, String> {
    Ok(starting_roles_in(&state_dir(dir, anchor), anchor)?.0)
}

/// The starting roles, and the epoch of the stored checkpoint (0 when there is none).
fn starting_roles_in(state: &Path, anchor: &Anchor) -> Result<(Roles, u64), String> {
    let built_in = anchor.roles()?;
    let path = state.join(ROLES_FILE);
    let Some(stored) = read_stored(&path)? else {
        return Ok((built_in, 0));
    };
    let stored = Roles::checkpoint(&stored).map_err(|e| {
        format!(
            "{} is damaged ({e}): no new downloads until it is repaired",
            path.display()
        )
    })?;
    let epoch = stored.epoch;
    let start = if epoch > built_in.epoch {
        stored
    } else {
        built_in
    };
    Ok((start, epoch))
}

/// The stored state one operation uses from start to end.
#[derive(Debug)]
pub struct Snapshot {
    /// The anchor's state folder.
    pub dir: PathBuf,
    pub roles: Roles,
    /// `None` when no list of that kind was ever stored.
    pub releases: Option<Record>,
    pub registry: Option<Record>,
    /// The copies of each list the refresh that read this fetched and refused, and why: empty when
    /// read without a refresh.
    pub refused: Vec<(Kind, String)>,
    /// Why the bases that refresh asked had no copy of each list to give, in the order they were
    /// asked: the built-in ones, then those the stored list of that kind names. A base only the
    /// other list names needn't have this one, so what it answers is no reason.
    pub failed: Vec<(Kind, String)>,
}

impl Snapshot {
    /// The verified releases list, or why there is none to download by.
    pub fn releases(&self) -> Result<&Releases, String> {
        match self.list(Kind::Releases)?.body {
            dist::Body::Releases(ref releases) => Ok(releases),
            dist::Body::Registry(_) => unreachable!("a releases record holds a releases list"),
        }
    }

    /// The verified registry list, or why there is none to download by.
    pub fn registry(&self) -> Result<&Registry, String> {
        match self.list(Kind::Registry)?.body {
            dist::Body::Registry(ref registry) => Ok(registry),
            dist::Body::Releases(_) => unreachable!("a registry record holds a registry list"),
        }
    }

    /// The verified list of `kind`, its record: `(epoch, seq, digest)`, `issued_at` and bytes.
    pub fn list(&self, kind: Kind) -> Result<&List, String> {
        let record = match kind {
            Kind::Releases => self.releases.as_ref(),
            Kind::Registry => self.registry.as_ref(),
            Kind::Roles => return Err("roles are not a list".into()),
        };
        let path = self.dir.join(record_file(kind));
        // A list that arrived and was refused is no host's silence.
        let mut refused: Vec<&str> = (self.refused.iter())
            .filter(|(of, _)| *of == kind)
            .map(|(_, why)| why.as_str())
            .collect();
        refused.sort_unstable();
        refused.dedup();
        let refused = (!refused.is_empty()).then(|| refused.join("; "));
        // The first base asked is the main one.
        let failed = self.failed.iter().find(|(of, _)| *of == kind);
        match (record, refused) {
            (Some(Record::Current(list)), _) => Ok(list),
            (None, None) => Err(match failed {
                Some((_, why)) => {
                    format!("Horizon's {} list could not be fetched: {why}", kind.name())
                }
                None => format!(
                    "no verified {} list yet: Horizon's download hosts haven't answered",
                    kind.name()
                ),
            }),
            (None, Some(why)) => Err(format!(
                "Horizon's {} list arrived but was refused: {why}",
                kind.name()
            )),
            (Some(Record::Superseded { epoch }), None) => Err(format!(
                "the {} list is from epoch {epoch}, before the current roles (epoch {}): {}",
                kind.name(),
                self.roles.epoch,
                match failed {
                    Some((_, why)) => format!("a newer one could not be fetched: {why}"),
                    None => "no newer one has arrived yet".into(),
                }
            )),
            (Some(Record::Superseded { epoch }), Some(why)) => Err(format!(
                "the {} list is from epoch {epoch}, before the current roles (epoch {}), and the \
                 newer one that arrived was refused: {why}",
                kind.name(),
                self.roles.epoch
            )),
            (Some(Record::Damaged(why)), _) => Err(format!(
                "{} is damaged ({why}): no new downloads until it is repaired",
                path.display()
            )),
        }
    }
}

fn read_record(state: &Path, kind: Kind, roles: &Roles) -> Result<Option<Record>, String> {
    Ok(read_stored(&state.join(record_file(kind)))?
        .map(|bytes| dist::read_record(kind, &bytes, roles)))
}

/// `folder` synced on Unix, so what was created or renamed in it survives a power cut. Windows
/// can't open a folder as a file to sync it; NTFS journals those changes itself.
fn sync_folder(folder: &Path) -> Result<(), String> {
    #[cfg(unix)]
    fs::File::open(folder)
        .and_then(|f| f.sync_all())
        .map_err(|e| format!("{}: {e}", folder.display()))?;
    #[cfg(not(unix))]
    let _ = folder;
    Ok(())
}

/// The anchor's state folder, created, with its lock file open for writing. Only `refresh` calls
/// this. The file is never truncated, so opening it doesn't disturb a lock another process holds.
fn lock_file(state: &Path) -> Result<fs::File, String> {
    fs::create_dir_all(state).map_err(|e| format!("{}: {e}", state.display()))?;
    let path = state.join(LOCK_FILE);
    fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .map_err(|e| format!("{}: {e}", path.display()))
}

/// The stored state, read by a caller that holds the folder's lock.
fn load(state: &Path, anchor: &Anchor) -> Result<Snapshot, String> {
    let (roles, _) = starting_roles_in(state, anchor)?;
    Ok(Snapshot {
        dir: state.to_owned(),
        releases: read_record(state, Kind::Releases, &roles)?,
        registry: read_record(state, Kind::Registry, &roles)?,
        roles,
        refused: Vec::new(),
        failed: Vec::new(),
    })
}

/// The stored state as it is now, read once at the start of an operation, under the folder's lock
/// so it never mixes files from before and after a refresh's commit. It only reads: a missing
/// folder is an empty state, and `.lock` is opened read-only, so a read-only data folder works.
pub fn snapshot(dir: &Path, anchor: &Anchor) -> Result<Snapshot, String> {
    with_snapshot(dir, anchor, |snapshot| snapshot)
}

/// [`snapshot`], with `then` run on it while the folder's shared lock is still held, so no
/// refresh commits until `then` returns. For a consumer that publishes what the snapshot holds
/// (the launcher's game-folder copy of the registry list); `then` should be short and must not
/// reach the network. With no lock file yet the state is empty, and nothing holds it.
pub fn with_snapshot<T>(
    dir: &Path,
    anchor: &Anchor,
    then: impl FnOnce(Result<Snapshot, String>) -> T,
) -> T {
    let state = state_dir(dir, anchor);
    let path = state.join(LOCK_FILE);
    let lock = match fs::File::open(&path) {
        Ok(lock) => lock,
        // No refresh has made the lock, and a refresh makes it before any record: the empty state,
        // with nothing read unlocked.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return then(anchor.roles().map(|roles| Snapshot {
                dir: state,
                roles,
                releases: None,
                registry: None,
                refused: Vec::new(),
                failed: Vec::new(),
            }));
        }
        Err(e) => return then(Err(format!("{}: {e}", path.display()))),
    };
    let read = lock
        .lock_shared()
        .map_err(|e| format!("{}: {e}", path.display()))
        .and_then(|()| load(&state, anchor));
    let out = then(read);
    // Closing the file releases the lock: only now may a refresh commit.
    drop(lock);
    out
}

/// Whether this operation verified the releases record against a host's response.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReleaseSource {
    /// No accepted response: only a previously stored record, if any, is available.
    Stored,
    /// A host supplied the accepted list, even if its bytes were already stored.
    Network,
}

/// The exact releases envelope accepted during one refresh, even if a later write failed.
#[derive(Default)]
pub struct ReleaseConfirmation(Option<String>);

impl ReleaseConfirmation {
    /// A fallback may have read an older record, or one from a concurrent refresh.
    pub fn source(&self, snapshot: &Snapshot) -> ReleaseSource {
        match (&self.0, &snapshot.releases) {
            (Some(digest), Some(Record::Current(list))) if *digest == list.digest => {
                ReleaseSource::Network
            }
            _ => ReleaseSource::Stored,
        }
    }
}

/// What a refresh did: the state after it, with each list copy refused ([`Snapshot::refused`]),
/// and how the roles walk ended.
#[derive(Debug)]
pub struct Refreshed {
    pub snapshot: Snapshot,
    pub roles: WalkEnd,
    pub release_source: ReleaseSource,
}

/// The bases a refresh tries, in order: the first two built-in ones, then the others the stored
/// lists name, at most [`MAX_BASES`].
fn tried_bases(built_in: &[String], named: &[&String]) -> Vec<String> {
    let mut bases: Vec<String> = built_in.iter().take(BUILT_IN_TRIES).cloned().collect();
    for base in built_in
        .iter()
        .skip(BUILT_IN_TRIES)
        .chain(named.iter().copied())
    {
        if bases.len() == MAX_BASES {
            break;
        }
        if !bases.contains(base) {
            bases.push(base.clone());
        }
    }
    bases
}

/// `bytes` written as `path`: a temporary file renamed over it. On Unix the rename is durable
/// before this returns; on Windows a power cut can still undo it (docs/security.md).
fn store(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let temporary = path.with_extension("json.new");
    let written = (|| {
        let mut file = fs::File::create(&temporary)?;
        std::io::Write::write_all(&mut file, bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temporary, path)?;
        // The rename is durable once the folder is synced. NTFS journals the rename itself, and
        // Windows can't open a folder as a file to sync it.
        #[cfg(unix)]
        fs::File::open(path.parent().expect("a record has a folder"))?.sync_all()?;
        Ok::<(), std::io::Error>(())
    })();
    written.map_err(|e| {
        let _ = fs::remove_file(&temporary);
        format!("{}: {e}", path.display())
    })
}

/// Raises the anchor's records under `dir` from the bases: walks the roles chain from the starting
/// roles, then takes each list's highest copy accepted under them. `fetch(url, cap)` returns the
/// body, or an error for a base without it; it must read no more than `cap` + 1 bytes, and a body
/// that long is refused as too large, as any copy that doesn't verify. A refused copy
/// keeps the record and is named in [`Snapshot::refused`]; a damaged record is left for its owner
/// to repair. The folder is created if it is missing.
///
/// The lock is held only to read the starting state and to commit: fetching happens unlocked, so a
/// snapshot never waits on the network. The commit reads the state again and checks the fetched
/// copies against it, so a refresh that finished meanwhile is never undone.
pub fn refresh(
    dir: &Path,
    anchor: &Anchor,
    built_in: &[String],
    fetch: impl FnMut(&str, usize) -> Result<Vec<u8>, String>,
) -> Result<Refreshed, String> {
    refresh_with_confirmation(
        dir,
        anchor,
        built_in,
        fetch,
        &mut ReleaseConfirmation::default(),
    )
}

/// Like [`refresh`], retaining confirmation for a caller that reads a fallback on error.
pub fn refresh_with_confirmation(
    dir: &Path,
    anchor: &Anchor,
    built_in: &[String],
    mut fetch: impl FnMut(&str, usize) -> Result<Vec<u8>, String>,
    confirmed: &mut ReleaseConfirmation,
) -> Result<Refreshed, String> {
    confirmed.0 = None;
    let state = state_dir(dir, anchor);
    let lock = lock_file(&state)?;
    let lock_error = |e: std::io::Error| format!("{}: {e}", state.join(LOCK_FILE).display());

    lock.lock_shared().map_err(lock_error)?;
    let before = load(&state, anchor)?;
    // Bases are transport only: what they serve is verified under the current roles. So a list
    // the roles have superseded still points at hosts worth trying.
    let mut named: Vec<(Kind, String)> = Vec::new();
    for (kind, record) in [
        (Kind::Releases, &before.releases),
        (Kind::Registry, &before.registry),
    ] {
        let bases = match record {
            Some(Record::Current(list)) => dist::bases(&list.body).to_vec(),
            Some(Record::Superseded { .. }) => {
                let bytes = read_stored(&state.join(record_file(kind)))?.unwrap_or_default();
                dist::hinted_bases(kind, &bytes)
            }
            _ => Vec::new(),
        };
        named.extend(bases.into_iter().map(|base| (kind, base)));
    }
    lock.unlock().map_err(lock_error)?;

    // Fetched with no lock held, keeping only what verifies: the first good copy of each roles
    // epoch, and the highest good copy of each list.
    let bases = tried_bases(
        built_in,
        &named.iter().map(|(_, base)| base).collect::<Vec<_>>(),
    );
    let mut get =
        |name: &str, cap: usize, base: &String| fetch(&dist::fill(base, "dist", name), cap);
    let first = before.roles.epoch.saturating_add(1);
    let mut tip = before.roles.clone();
    let mut successors: Vec<Vec<u8>> = Vec::new();
    let mut asked = before.roles.epoch;
    let fetched = dist::walk(before.roles, |epoch| {
        asked = epoch;
        let name = format!("roles-{epoch}.json");
        let mut refused = None;
        for base in &bases {
            let Ok(bytes) = get(&name, dist::MAX_ROLES_ENVELOPE, base) else {
                continue;
            };
            match tip.next(&bytes) {
                Ok(next) => {
                    tip = next;
                    successors.push(bytes.clone());
                    return vec![bytes];
                }
                // One refused copy is kept, so the walk can say why.
                Err(_) => refused = Some(bytes),
            }
        }
        refused.into_iter().collect()
    });
    let (mut refused, mut failed) = (Vec::new(), Vec::new());
    let lists = [Kind::Releases, Kind::Registry].map(|kind| {
        let mut best: Option<List> = None;
        for base in &bases {
            let bytes = match get(&record_file(kind), dist::MAX_ENVELOPE, base) {
                Ok(bytes) => bytes,
                Err(why) => {
                    // See [`Snapshot::failed`].
                    if built_in.contains(base) || named.contains(&(kind, base.clone())) {
                        failed.push((kind, why));
                    }
                    continue;
                }
            };
            match dist::check_list(kind, &bytes, &fetched.roles) {
                Ok(list)
                    if best
                        .as_ref()
                        .is_none_or(|b| (list.epoch, list.seq) > (b.epoch, b.seq)) =>
                {
                    best = Some(list);
                }
                Ok(_) => {}
                Err(e) => refused.push((kind, e)),
            }
        }
        best
    });

    // The commit: the state as it is now, raised by what was fetched, with no network.
    lock.lock().map_err(lock_error)?;
    let (start, stored) = starting_roles_in(&state, anchor)?;
    let mut beyond = false;
    let walk = dist::walk(start, |epoch| {
        // Another refresh got further than this fetch looked: this one can't say the chain ends.
        beyond |= epoch > asked;
        let at = epoch
            .checked_sub(first)
            .and_then(|i| usize::try_from(i).ok());
        at.and_then(|i| successors.get(i))
            .cloned()
            .into_iter()
            .collect()
    });
    let end = if beyond {
        WalkEnd::Capped
    } else if walk.roles.epoch == fetched.roles.epoch {
        fetched.end
    } else {
        walk.end
    };
    // A built-in chain that ends above the stored checkpoint is stored too, before any list, so
    // clients with a shorter chain and old lists in this folder catch up.
    if walk.roles.epoch > stored {
        store(&state.join(ROLES_FILE), &walk.roles.bytes)?;
    }
    let roles = walk.roles;

    for (kind, list) in [Kind::Releases, Kind::Registry].into_iter().zip(lists) {
        let record = match read_record(&state, kind, &roles)? {
            Some(Record::Damaged(_)) => continue,
            Some(Record::Current(list)) => Some(list),
            Some(Record::Superseded { .. }) | None => None,
        };
        let Some(list) = list else { continue };
        match dist::accept(kind, &list.bytes, &roles, record.as_ref()) {
            Ok(list) => {
                // A rename can succeed even when the subsequent directory sync fails.
                if kind == Kind::Releases {
                    confirmed.0 = Some(list.digest);
                }
                if record.as_ref().is_none_or(|r| r.bytes != list.bytes) {
                    store(&state.join(record_file(kind)), &list.bytes)?;
                }
            }
            Err(e) => refused.push((kind, e)),
        }
    }
    // Every commit syncs the folder and its parent, whoever created them.
    sync_folder(&state)?;
    sync_folder(state.parent().expect("a state folder has a parent"))?;

    let mut snapshot = load(&state, anchor)?;
    drop(lock);
    snapshot.refused = refused;
    snapshot.failed = failed;
    Ok(Refreshed {
        release_source: confirmed.source(&snapshot),
        snapshot,
        roles: end,
    })
}

#[cfg(test)]
#[path = "tests/dist_store.rs"]
mod tests;
