//! The chunks a Horizon server sent, kept on disk so that it need not send them again
//! (`horizon_protocol::chunk_ref`, arismoko/horizon#26733).
//!
//! `chunk-cache/<version>/<server>/<world>/<dimension>/<hash>` in the game folder, each file a
//! chunk packet's payload without its block entity list, deflated and checksummed. A file that
//! does not read is deleted and the chunk asked for again. Writes, and the eviction that keeps
//! the folder under [`CAP`], run on a thread of their own. Unrelated to `server-terrain/`, which
//! keeps a lossy copy for far terrain.

use std::{
    collections::HashMap,
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, LazyLock, Mutex, OnceLock,
        atomic::{AtomicU64, AtomicUsize, Ordering},
        mpsc,
    },
    time::SystemTime,
};

use xxhash_rust::xxh3::{Xxh3, xxh3_64, xxh3_64_with_seed};

/// Bytes the folder may hold.
pub const CAP: u64 = 256 << 20;
/// Files the folder may hold.
const MAX_FILES: usize = 1 << 15;
/// What a file takes on disk is counted in blocks of this many bytes, one at least.
const BLOCK: u64 = 4096;
/// Jobs that may wait for the writer.
const MAX_JOBS: usize = 4096;
/// Payload bytes that may wait to be written. Chunks that come faster than the disk takes them are
/// not kept past this.
const MAX_PENDING: usize = 64 << 20;
static PENDING: AtomicUsize = AtomicUsize::new(0);
/// Bytes written between two evictions.
const PRUNE_EVERY: u64 = 32 << 20;
const MAGIC: &[u8; 4] = b"HZC1";
/// The largest payload a file may give back.
const MAX_PAYLOAD: u64 = 8 << 20;

/// A chunk packet's payload without its block entity list, which goes at `tags_at`.
#[derive(Debug, PartialEq, Eq)]
pub struct Entry {
    pub tags_at: usize,
    pub stripped: Vec<u8>,
}

impl Entry {
    fn digest(&self) -> Option<u64> {
        let (head, tail) = self.stripped.split_at_checked(self.tags_at)?;
        Some(digest(head, tail))
    }
}

/// What a reference says of the payload it stands for (`chunk_ref::Message::Reference`): of what is
/// before the block entity list, of what is after it, and of where the one ends.
pub fn digest(head: &[u8], tail: &[u8]) -> u64 {
    let mut state = Xxh3::with_seed(head.len() as u64);
    state.update(head);
    state.update(tail);
    state.digest()
}

enum Job {
    Write(Arc<Folder>, PathBuf, Arc<Entry>),
    Touch(PathBuf),
    /// Answer once the jobs before it are done.
    Flush(mpsc::Sender<()>),
}

/// A game version's folder and the bytes it may hold.
struct Folder {
    version: PathBuf,
    cap: u64,
}

/// The process's one writer thread, whichever stores are open: a server can have its client open
/// one after another.
struct Writer {
    /// Entries it has not written yet.
    pending: Mutex<HashMap<PathBuf, Arc<Entry>>>,
    jobs: mpsc::SyncSender<Job>,
}

static WRITER: LazyLock<Writer> = LazyLock::new(|| {
    let (jobs, queue) = mpsc::sync_channel(MAX_JOBS);
    let spawned = std::thread::Builder::new()
        .name("chunk-cache".into())
        .spawn(move || write_loop(&queue));
    if let Err(e) = spawned {
        log::warn!("[chunk-cache] no writer thread: {e}");
    }
    Writer {
        pending: Mutex::default(),
        jobs,
    }
});

/// The chunks of one server's world.
pub struct Store {
    folder: Arc<Folder>,
    world: PathBuf,
}

/// The game version's folder under `root`: a cache of another version is deleted.
fn version_dir(root: &Path) -> PathBuf {
    root.join(format!("v1-{}", horizon_protocol::PROTOCOL_VERSION))
}

impl Store {
    /// The store under `root` for the server at `address`, in the world it names `world`.
    pub fn open(root: &Path, address: &str, world: u64, cap: u64) -> Self {
        let version = version_dir(root);
        let server = format!("{:016x}", xxh3_64(address.as_bytes()));
        Self {
            world: version.join(server).join(format!("{world:016x}")),
            folder: Arc::new(Folder { version, cap }),
        }
    }

    fn path(&self, dimension: &str, hash: u64) -> PathBuf {
        let dimension = format!("{:016x}", xxh3_64(dimension.as_bytes()));
        self.world.join(dimension).join(format!("{hash:016x}"))
    }

    /// The hashes held of this world, the most recently used first, at most `most`.
    pub fn held(&self, most: usize) -> Vec<u64> {
        let mut found: Vec<(SystemTime, u64)> = files(&self.world)
            .into_iter()
            .filter_map(|f| {
                let hash = u64::from_str_radix(f.path.file_name()?.to_str()?, 16).ok()?;
                Some((f.used, hash))
            })
            .collect();
        found.sort_unstable_by(|a, b| b.cmp(a));
        found.truncate(most);
        found.into_iter().map(|f| f.1).collect()
    }

    /// Keep `entry`, unless the writer is too far behind.
    pub fn put(&self, dimension: &str, hash: u64, entry: Entry) {
        let len = entry.stripped.len();
        if PENDING.fetch_add(len, Ordering::Relaxed) + len > MAX_PENDING {
            PENDING.fetch_sub(len, Ordering::Relaxed);
            return;
        }
        let path = self.path(dimension, hash);
        let entry = Arc::new(entry);
        WRITER
            .pending
            .lock()
            .unwrap()
            .insert(path.clone(), entry.clone());
        let job = Job::Write(self.folder.clone(), path.clone(), entry);
        if WRITER.jobs.try_send(job).is_err() {
            // Too many jobs, or no writer thread: nothing would take the entry out again.
            PENDING.fetch_sub(len, Ordering::Relaxed);
            WRITER.pending.lock().unwrap().remove(&path);
        }
    }

    /// The entry under `hash`, none when there is none, its file is damaged or its content is not
    /// what `digest` says.
    pub fn get(&self, dimension: &str, hash: u64, digest: u64) -> Option<Arc<Entry>> {
        let path = self.path(dimension, hash);
        let pending = WRITER.pending.lock().unwrap().get(&path).cloned();
        if let Some(entry) = pending {
            return (entry.digest() == Some(digest)).then_some(entry);
        }
        let bytes = fs::read(&path).ok()?;
        let entry = parse(&bytes, hash).filter(|e| e.digest() == Some(digest));
        let Some(entry) = entry else {
            let _ = fs::remove_file(&path);
            return None;
        };
        let _ = WRITER.jobs.try_send(Job::Touch(path));
        Some(Arc::new(entry))
    }

    /// Wait for what was put to be on disk.
    pub fn flush(&self) {
        let (done, wait) = mpsc::channel();
        if WRITER.jobs.send(Job::Flush(done)).is_ok() {
            let _ = wait.recv();
        }
    }
}

/// Magic, `tags_at`, the payload's length, a checksum seeded with the hash over both and the
/// deflated payload, then the deflated payload.
fn file_bytes(hash: u64, entry: &Entry) -> std::io::Result<Vec<u8>> {
    let mut deflate = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
    deflate.write_all(&entry.stripped)?;
    let packed = deflate.finish()?;
    let mut checked = Vec::with_capacity(8 + packed.len());
    checked.extend_from_slice(&(entry.tags_at as u32).to_le_bytes());
    checked.extend_from_slice(&(entry.stripped.len() as u32).to_le_bytes());
    checked.extend_from_slice(&packed);
    let mut out = MAGIC.to_vec();
    out.extend_from_slice(&xxh3_64_with_seed(&checked, hash).to_le_bytes());
    out.append(&mut checked);
    Ok(out)
}

fn parse(bytes: &[u8], hash: u64) -> Option<Entry> {
    let rest = bytes.strip_prefix(MAGIC)?;
    let (sum, checked) = rest.split_first_chunk::<8>()?;
    if u64::from_le_bytes(*sum) != xxh3_64_with_seed(checked, hash) {
        return None;
    }
    let (tags_at, checked) = checked.split_first_chunk::<4>()?;
    let (len, packed) = checked.split_first_chunk::<4>()?;
    let (tags_at, len) = (
        u32::from_le_bytes(*tags_at) as usize,
        u64::from(u32::from_le_bytes(*len)),
    );
    if len > MAX_PAYLOAD || tags_at as u64 > len {
        return None;
    }
    let mut stripped = Vec::with_capacity(len as usize);
    flate2::read::ZlibDecoder::new(packed)
        .take(len + 1)
        .read_to_end(&mut stripped)
        .ok()?;
    (stripped.len() as u64 == len).then_some(Entry { tags_at, stripped })
}

fn write_loop(queue: &mpsc::Receiver<Job>) {
    // What each version's folder took since its last eviction; the first write to one evicts.
    let mut folders: HashMap<PathBuf, u64> = HashMap::new();
    for job in queue {
        match job {
            Job::Write(folder, path, entry) => {
                let Folder { version, cap } = &*folder;
                let written = folders.entry(version.clone()).or_insert_with(|| {
                    if let Some(root) = version.parent() {
                        drop_other_versions(root, version);
                    }
                    prune(version, *cap);
                    0
                });
                match write(&path, &entry) {
                    Ok(bytes) => *written += bytes,
                    Err(e) => log::warn!("[chunk-cache] {}: {e}", path.display()),
                }
                WRITER.pending.lock().unwrap().remove(&path);
                PENDING.fetch_sub(entry.stripped.len(), Ordering::Relaxed);
                if *written >= PRUNE_EVERY.min(cap / 4).max(1) {
                    *written = 0;
                    prune(version, *cap);
                }
            }
            Job::Touch(path) => {
                if let Ok(file) = fs::File::options().write(true).open(path) {
                    let _ = file.set_modified(SystemTime::now());
                }
            }
            Job::Flush(done) => {
                let _ = done.send(());
            }
        }
    }
}

/// Write an entry whole: a reader never sees half a file. Gives what it takes on disk.
fn write(path: &Path, entry: &Entry) -> std::io::Result<u64> {
    let hash = path
        .file_name()
        .and_then(|n| u64::from_str_radix(n.to_str()?, 16).ok())
        .ok_or(std::io::ErrorKind::InvalidInput)?;
    let dir = path.parent().ok_or(std::io::ErrorKind::InvalidInput)?;
    let bytes = file_bytes(hash, entry)?;
    fs::create_dir_all(dir)?;
    // Unique per write: another game may write in the same folder.
    static WRITES: AtomicU64 = AtomicU64::new(0);
    let write = WRITES.fetch_add(1, Ordering::Relaxed);
    let partial = path.with_extension(format!("{}-{write}.part", std::process::id()));
    fs::write(&partial, &bytes)?;
    fs::rename(&partial, path)?;
    Ok(on_disk(bytes.len() as u64))
}

fn on_disk(len: u64) -> u64 {
    len.div_ceil(BLOCK).max(1) * BLOCK
}

struct Found {
    path: PathBuf,
    used: SystemTime,
    /// Bytes it takes on disk.
    size: u64,
}

fn files(dir: &Path) -> Vec<Found> {
    let mut found = Vec::new();
    let mut dirs = vec![dir.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if meta.is_dir() {
                dirs.push(entry.path());
            } else {
                found.push(Found {
                    path: entry.path(),
                    used: meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                    size: on_disk(meta.len()),
                });
            }
        }
    }
    found
}

/// Delete the least recently used files until the folder is under `cap` and [`MAX_FILES`].
fn prune(dir: &Path, cap: u64) {
    let mut found = files(dir);
    let mut total: u64 = found.iter().map(|f| f.size).sum();
    let mut count = found.len();
    if total <= cap && count <= MAX_FILES {
        return;
    }
    found.sort_unstable_by_key(|f| f.used);
    for file in found {
        // A little under, so that the next writes do not prune at once.
        if total <= cap / 10 * 9 && count <= MAX_FILES / 10 * 9 {
            break;
        }
        if fs::remove_file(&file.path).is_ok() {
            total -= file.size;
            count -= 1;
            // Its dimension's and world's folders go with their last file: this fails on others.
            for dir in file.path.ancestors().skip(1).take(2) {
                if fs::remove_dir(dir).is_err() {
                    break;
                }
            }
        }
    }
}

fn drop_other_versions(root: &Path, keep: &Path) {
    for entry in fs::read_dir(root).into_iter().flatten().flatten() {
        let path = entry.path();
        let ours = entry
            .file_name()
            .to_str()
            .is_some_and(|n| n.starts_with('v'));
        if ours && path != keep && path.is_dir() {
            let _ = fs::remove_dir_all(path);
        }
    }
}

/// The folder in the game folder.
pub fn root() -> Option<&'static Path> {
    static ROOT: OnceLock<Option<PathBuf>> = OnceLock::new();
    ROOT.get_or_init(|| {
        std::env::current_dir().ok().map(|d| {
            // Unit tests of several processes may share a folder.
            #[cfg(test)]
            return d.join(format!("chunk-cache-{}", std::process::id()));
            #[cfg(not(test))]
            d.join("chunk-cache")
        })
    })
    .as_deref()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        horizon_threads::test_game_dir::ensure_linked();
        let dir = std::env::current_dir()
            .unwrap()
            .join(format!("chunk-store-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    fn entry(byte: u8) -> Entry {
        Entry {
            tags_at: 3,
            stripped: (0..5000u32)
                .map(|i| byte.wrapping_add((i % 251) as u8))
                .collect(),
        }
    }

    #[test]
    fn entries_outlast_the_store_and_damage_is_a_miss() {
        let is = |byte| entry(byte).digest().unwrap();
        let root = dir("damage");
        let store = Store::open(&root, "a:25565", 7, CAP);
        store.put("minecraft:overworld", 11, entry(1));
        store.put("minecraft:overworld", 12, entry(2));
        store.flush();
        let store = Store::open(&root, "a:25565", 7, CAP);
        let mut held = store.held(10);
        held.sort_unstable();
        assert_eq!(held, [11, 12]);
        assert_eq!(
            *store.get("minecraft:overworld", 11, is(1)).unwrap(),
            entry(1)
        );
        // Another dimension, world or server holds nothing of it.
        assert!(store.get("minecraft:the_nether", 11, is(1)).is_none());
        assert!(Store::open(&root, "a:25565", 8, CAP).held(10).is_empty());
        assert!(Store::open(&root, "b:25565", 7, CAP).held(10).is_empty());
        let path = store.path("minecraft:overworld", 12);
        let mut bytes = fs::read(&path).unwrap();
        *bytes.last_mut().unwrap() ^= 1;
        fs::write(&path, bytes).unwrap();
        assert!(store.get("minecraft:overworld", 12, is(2)).is_none());
        assert!(!path.exists());
        // Nor is content the server does not mean.
        store.put("minecraft:overworld", 13, entry(3));
        assert!(store.get("minecraft:overworld", 13, is(4)).is_none());
        store.flush();
        assert!(store.get("minecraft:overworld", 13, is(4)).is_none());
        // One chunk's file under another's name is not that chunk.
        fs::copy(store.path("minecraft:overworld", 11), &path).unwrap();
        assert!(store.get("minecraft:overworld", 12, is(1)).is_none());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn eviction_keeps_the_most_recently_used() {
        let root = dir("evict");
        let store = Store::open(&root, "a", 1, CAP);
        for hash in 0..4 {
            store.put("d", hash, entry(hash as u8));
        }
        store.flush();
        for hash in 0..4 {
            let file = fs::File::options()
                .write(true)
                .open(store.path("d", hash))
                .unwrap();
            let used = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1000 + hash);
            file.set_modified(used).unwrap();
        }
        // Each is far smaller than a block, and counts as one.
        prune(&version_dir(&root), BLOCK * 3);
        assert_eq!(store.held(10), [3, 2]);
        let _ = fs::remove_dir_all(root);
    }
}
