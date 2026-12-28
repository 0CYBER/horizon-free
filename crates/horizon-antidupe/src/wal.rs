//! Durable allocation, WAL frames and compact checkpoints. The game thread owns ID reservations;
//! the writer thread owns WAL appends, syncs and checkpoint replacement.
//!
//! The writer keeps a shadow of the ledger's state: it applies every record it is sent with
//! [`State::apply`], as a replay of the log does, so a checkpoint writes the shadow and the server
//! thread copies nothing. Records the ledger made but never sent (a degraded writer refuses them)
//! leave the shadow behind; the writer is then degraded until a checkpoint, and that checkpoint
//! sends the ledger's whole state for the shadow to start again from.
mod codec;
mod history;

pub(crate) use history::{History, TRACE_CHILDREN, TraceRequest, trace_summary};

use crate::ledger::{
    ActiveEntry, PendingCollision, PlaceKey, SealedState, State, VehicleCounts, WatchedCounts,
};
use crate::shards::Shards;
use horizon_core::provenance::{Actor, Cause, MintSource, Minted, StackId, Transaction};
use std::{
    collections::HashSet,
    fs::{self, File, OpenOptions},
    io::{self, BufReader, BufWriter, Read, Write},
    ops::Range,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        mpsc::{self, Receiver, SyncSender},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const VERSION: u8 = 1;
const V2: u8 = 2;
const BATCH_VERSION: u8 = 3;
const MB: u64 = 1024 * 1024;
const MAX_SEQ: u64 = StackId::from_raw(u64::MAX).seq();
const ID_BLOCK: u64 = 4096;
const MAX_FRAME: usize = 64 * 1024 * 1024;
const STATE_FILE: &str = "id_state.bin";
const SNAPSHOT_FILE: &str = "snapshot.bin";
const WAL_FILE: &str = "wal.log";

#[derive(Debug)]
pub(crate) enum RecordKind {
    Minted(Minted),
    Taint(u64),
    Release(u64),
    Mint {
        id: u64,
        entry: ActiveEntry,
        source: MintSource,
        actor: Option<Actor>,
    },
    Split {
        id: u64,
        entry: ActiveEntry,
        source: MintSource,
        actor: Option<Actor>,
    },
    Merge {
        id: u64,
        into: u64,
    },
    Move {
        id: u64,
        entry: ActiveEntry,
    },
    Consume {
        id: u64,
    },
    Retire {
        id: u64,
    },
    Load {
        place: PlaceKey,
        ids: HashSet<u64>,
        unloaded: bool,
    },
    Seal {
        place: PlaceKey,
        ids: HashSet<u64>,
        watched: Option<Arc<WatchedCounts>>,
        vehicles: VehicleCounts,
    },
    Pending {
        id: u64,
        sight: PendingCollision,
    },
    ClearPending {
        id: u64,
    },
    ClearCandidate {
        id: u64,
        place: PlaceKey,
    },
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Batch {
    pub(crate) tick: u64,
    pub(crate) actor: Option<Actor>,
    pub(crate) cause: Option<Cause>,
    pub(crate) mint: MintSource,
}

impl Batch {
    pub(crate) fn census(tick: u64) -> Self {
        Self {
            tick,
            actor: None,
            cause: None,
            mint: MintSource::Unattributed,
        }
    }

    pub(crate) fn transaction(t: &Transaction<'_>) -> Self {
        Self {
            tick: t.tick,
            actor: Some(t.actor),
            cause: Some(t.cause),
            mint: t.mint,
        }
    }

    pub(crate) fn minted(m: &Minted) -> Self {
        Self {
            tick: m.tick,
            actor: Some(m.actor),
            cause: None,
            mint: m.source,
        }
    }
}

#[derive(Clone, Copy)]
struct Limits {
    checkpoint: u64,
    history: u64,
    age: Duration,
}

impl From<&crate::Config> for Limits {
    fn from(config: &crate::Config) -> Self {
        Self {
            checkpoint: config.checkpoint_mb.saturating_mul(MB),
            history: config.history_mb.saturating_mul(MB),
            age: Duration::from_secs(config.history_days.saturating_mul(86_400)),
        }
    }
}

pub(crate) struct Allocator {
    dir: PathBuf,
    instance: u16,
    next: u64,
    bound: u64,
    _lock: File,
}

impl Allocator {
    pub(crate) fn recovery_bound(&self) -> u64 {
        self.bound
    }

    /// The ID state of the store `lock` holds ([`lock`]).
    fn open(dir: &Path, instance: u16, lock: File) -> io::Result<(Self, bool)> {
        let (bound, clean) = match read_state_file(&dir.join(STATE_FILE)) {
            Ok(bytes) => {
                let body = verify_crc(&bytes)?;
                if body.len() != 12 || body[0] != VERSION || body[11] > 1 {
                    return Err(invalid("invalid ID state"));
                }
                let old_instance = u16::from_le_bytes(body[1..3].try_into().unwrap());
                if old_instance != instance {
                    return Err(invalid(format!(
                        "antidupe.instance is {instance}, but this world uses {old_instance}; restore that setting"
                    )));
                }
                let bound = u64::from_le_bytes(body[3..11].try_into().unwrap());
                if bound > MAX_SEQ {
                    return Err(invalid("ID state exceeds available sequence numbers"));
                }
                (bound, body[11] == 1)
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                if dir.join(WAL_FILE).try_exists()? || dir.join(SNAPSHOT_FILE).try_exists()? {
                    return Err(invalid("missing id_state.bin for existing ledger"));
                }
                (0, true)
            }
            Err(err) => return Err(err),
        };
        Ok((
            Self {
                dir: dir.to_owned(),
                instance,
                next: bound + 1,
                bound,
                _lock: lock,
            },
            !clean,
        ))
    }

    fn persist(&self, bound: u64, clean: bool) -> io::Result<()> {
        let mut bytes = vec![VERSION];
        bytes.extend_from_slice(&self.instance.to_le_bytes());
        bytes.extend_from_slice(&bound.to_le_bytes());
        bytes.push(u8::from(clean));
        append_crc(&mut bytes);
        atomic_write(&self.dir, STATE_FILE, &bytes)
    }

    pub(crate) fn reserve(&mut self, count: u32) -> io::Result<Range<u64>> {
        if count == 0 {
            return Ok(0..0);
        }
        let count = u64::from(count);
        let last = self.next + count - 1;
        // Range<u64> cannot represent a range ending just after u64::MAX.
        let max = MAX_SEQ - u64::from(self.instance == 4095);
        if last > max {
            return Err(io::Error::other("anti-dupe ID space exhausted"));
        }
        if last > self.bound {
            let bound = (self.next - 1 + count.max(ID_BLOCK)).min(max);
            self.persist(bound, false)?;
            self.bound = bound;
        }
        let start = StackId::new(self.instance, self.next).raw();
        self.next = last + 1;
        Ok(start..start + count)
    }

    pub(crate) fn skip_through(&mut self, seq: u64) -> io::Result<()> {
        if seq > self.bound {
            self.persist(seq, false)?;
            self.bound = seq;
        }
        self.next = self.next.max(seq + 1);
        Ok(())
    }

    pub(crate) fn clean_shutdown(&self) -> io::Result<()> {
        self.persist(self.bound, true)
    }
}

/// Takes the store's lock, making its folder first. Nothing else writes the store while the
/// returned file is open.
pub(crate) fn lock(dir: &Path) -> io::Result<File> {
    fs::create_dir_all(dir)?;
    // Persist the directory entry too when the store is opened for the first time.
    if let Some(world) = dir.parent() {
        sync_dir(world)?;
        if let Some(parent) = world.parent().filter(|p| !p.as_os_str().is_empty()) {
            sync_dir(parent)?;
        }
    }
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("ledger.lock"))?;
    lock.try_lock().map_err(io::Error::from)?;
    Ok(lock)
}

pub(crate) fn open_with_config(
    dir: &Path,
    instance: u16,
    config: &crate::Config,
    lock: File,
    ahead: Option<Ahead>,
) -> io::Result<(State, Allocator, Writer, bool)> {
    open_inner(
        dir,
        instance,
        Duration::from_millis(config.flush_ms),
        config.into(),
        lock,
        ahead,
    )
}

/// The snapshot and log, decoded and replayed before the open ([`read_ahead`]), with the digests
/// of the bytes they were read from.
pub(crate) struct Ahead {
    instance: u16,
    files: [Option<(u64, Digest)>; 2],
    state: State,
    shadow: State,
    generation: u64,
}

impl Ahead {
    /// Whether the store [`binding`] named is byte for byte the one decoded here.
    pub(crate) fn matches(&self, found: &Binding, instance: u16) -> bool {
        self.instance == instance && found.0[..2] == self.files
    }
}

/// A reader that hashes what is read through it.
struct Hashed<R> {
    inner: R,
    hasher: sha2::Sha256,
    len: u64,
}

impl<R: Read> Hashed<R> {
    /// The length and SHA-256 of the bytes read.
    fn digest(self) -> (u64, Digest) {
        use sha2::Digest as _;
        (self.len, self.hasher.finalize().into())
    }
}

impl<R: Read> Read for Hashed<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        use sha2::Digest as _;
        let read = self.inner.read(buf)?;
        self.hasher.update(&buf[..read]);
        self.len += read as u64;
        Ok(read)
    }
}

/// Decodes a store as [`open_inner`] will, writing and logging nothing. `None` for anything but
/// a whole, current log, and for any error: the open reads those itself, and reports them.
fn read_ahead(dir: &Path, instance: u16) -> Option<Ahead> {
    // This runs before the world's validation, which refuses links out of the world: nothing
    // behind a link is read here.
    let file_type = |path: &Path| fs::symlink_metadata(path).map(|found| found.file_type());
    if !file_type(dir).ok()?.is_dir() || !file_type(&dir.join(WAL_FILE)).ok()?.is_file() {
        return None;
    }
    match file_type(&dir.join(SNAPSHOT_FILE)) {
        Ok(found) if !found.is_file() => return None,
        Err(err) if err.kind() != io::ErrorKind::NotFound => return None,
        _ => {}
    }
    let (snapshot, (mut state, generation)) = match fs::read(dir.join(SNAPSHOT_FILE)) {
        Ok(bytes) => (
            Some(digest_bytes(&bytes)),
            codec::read_snapshot(verify_crc(&bytes).ok()?, instance).ok()?,
        ),
        Err(err) if err.kind() == io::ErrorKind::NotFound => (None, (State::new(instance), 0)),
        Err(_) => return None,
    };
    state.checkpoint_high_water = state.high_water_seq;
    // Streamed, as the open reads it: a log can be large. Only the `len` bytes replayed are
    // hashed, so a log that grew since never matches.
    let file = File::open(dir.join(WAL_FILE)).ok()?;
    let len = file.metadata().ok()?.len();
    let mut log = Hashed {
        inner: file.take(len),
        hasher: Default::default(),
        len: 0,
    };
    let replayed = scan_prefix(&mut log, len, Some(generation), |batch, record| {
        state.apply(batch.tick, &record)
    });
    if !matches!(replayed, Ok(Replay::Current)) {
        return None;
    }
    Some(Ahead {
        instance,
        files: [snapshot, Some(log.digest())],
        shadow: state.for_shadow(),
        state,
        generation,
    })
}

type Reading = (PathBuf, thread::JoinHandle<Option<Ahead>>);

static AHEAD: Mutex<Option<Reading>> = Mutex::new(None);

/// [`read_ahead`] on a thread of its own, for [`take_ahead`].
pub(crate) fn start_ahead(dir: PathBuf, instance: u16) {
    let read = dir.clone();
    if let Ok(reading) = thread::Builder::new()
        .name("horizon-antidupe-read".into())
        .spawn(move || read_ahead(&read, instance))
    {
        *AHEAD.lock().unwrap() = Some((dir, reading));
    }
}

/// What [`start_ahead`] read of `dir`, waited for.
pub(crate) fn take_ahead(dir: &Path) -> Option<Ahead> {
    let (_, reading) = AHEAD.lock().unwrap().take_if(|(of, _)| of == dir)?;
    reading.join().ok().flatten()
}

fn open_inner(
    dir: &Path,
    instance: u16,
    flush_period: Duration,
    limits: Limits,
    lock: File,
    ahead: Option<Ahead>,
) -> io::Result<(State, Allocator, Writer, bool)> {
    let (allocator, mut post_crash) = Allocator::open(dir, instance, lock)?;
    // Publish the ID state first so an interrupted initial open can be retried.
    allocator.persist(allocator.bound, false)?;
    let (mut state, generation, shadow) = match ahead {
        Some(ahead) => (ahead.state, ahead.generation, Some(ahead.shadow)),
        None => {
            let (mut state, generation) = match fs::read(dir.join(SNAPSHOT_FILE)) {
                Ok(bytes) => codec::read_snapshot(verify_crc(&bytes)?, instance)?,
                Err(err) if err.kind() == io::ErrorKind::NotFound => (State::new(instance), 0),
                Err(err) => return Err(err),
            };
            state.checkpoint_high_water = state.high_water_seq;
            (state, generation, None)
        }
    };
    let mut file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(dir.join(WAL_FILE))?;
    // A store read ahead is replayed already, from a current log.
    let replay = match shadow {
        Some(_) => Replay::Current,
        None => replay(&mut file, &mut state, generation)?,
    };
    // No saved holder remains resident across a process restart.
    for saved in state.sealed_places.values_mut() {
        saved.sealed = true;
    }
    if state.high_water_seq > allocator.bound {
        return Err(invalid(
            "ledger high-water mark exceeds the durable ID bound",
        ));
    }
    // The file can be empty after a crash between truncation and the new generation marker.
    match replay {
        Replay::Current => drop(file),
        Replay::Reset(old) => {
            drop(file);
            if let Some(old) = old {
                history::archive(dir, old)?;
            }
            replace_wal(dir, generation)?;
        }
        Replay::Torn { valid, marker } => {
            log::warn!("truncating torn anti-dupe WAL tail at byte {valid}");
            file.set_len(valid)?;
            file.sync_all()?;
            if !marker {
                reset_wal(&mut file, generation)?;
            }
            post_crash = true;
        }
    }
    let file = OpenOptions::new().append(true).open(dir.join(WAL_FILE))?;
    let writer = Writer::start(
        dir.to_owned(),
        file,
        generation,
        flush_period,
        limits,
        shadow.unwrap_or_else(|| state.for_shadow()),
    )?;
    Ok((state, allocator, writer, post_crash))
}

#[cfg(test)]
pub(crate) fn open(
    dir: &Path,
    instance: u16,
    period: Duration,
) -> io::Result<(State, Allocator, Writer, bool)> {
    open_inner(
        dir,
        instance,
        period,
        (&crate::Config::default()).into(),
        lock(dir)?,
        None,
    )
}

enum Replay {
    Current,
    Reset(Option<u64>),
    Torn { valid: u64, marker: bool },
}

fn replay(file: &mut File, state: &mut State, generation: u64) -> io::Result<Replay> {
    scan(file, Some(generation), |batch, record| {
        state.apply(batch.tick, &record);
    })
}

fn scan(
    file: &mut File,
    generation: Option<u64>,
    visit: impl FnMut(Batch, RecordKind),
) -> io::Result<Replay> {
    let len = file.metadata()?.len();
    scan_prefix(file, len, generation, visit)
}

#[cfg(test)]
pub(crate) fn assert_audited_release(dir: &Path, id: u64, tick: u64) {
    let mut file = File::open(dir.join(WAL_FILE)).unwrap();
    let mut found = false;
    scan(&mut file, None, |batch, record| {
        if matches!(record, RecordKind::Release(expected) if expected == id) {
            assert_eq!(batch.tick, tick);
            assert!(matches!(
                batch.actor,
                Some(Actor::Command { by: Some(123) })
            ));
            assert!(matches!(batch.cause, Some(Cause::Command)));
            found = true;
        }
    })
    .unwrap();
    assert!(found);
}

fn scan_prefix(
    file: &mut impl Read,
    len: u64,
    generation: Option<u64>,
    mut visit: impl FnMut(Batch, RecordKind),
) -> io::Result<Replay> {
    if len == 0 {
        return Ok(Replay::Reset(None));
    }
    let mut reader = BufReader::new(file);
    let mut valid = 0u64;
    while valid < len {
        let marker = valid != 0;
        let remaining = len - valid;
        if remaining < 9 {
            return Ok(Replay::Torn { valid, marker });
        }
        let mut header = [0; 5];
        reader.read_exact(&mut header)?;
        if header[0] != VERSION && (!marker || !matches!(header[0], V2 | BATCH_VERSION)) {
            return Err(invalid(format!(
                "unsupported anti-dupe WAL version {}",
                header[0]
            )));
        }
        let size = u32::from_le_bytes(header[1..].try_into().unwrap()) as usize;
        if size as u64 + 9 > remaining {
            // No frame is longer than MAX_FRAME, so nothing past one is needed: a damaged length early in
            // a large log must not hold all of it in memory.
            let mut rest = vec![0; (remaining - 5).min(MAX_FRAME as u64 + 4) as usize];
            reader.read_exact(&mut rest)?;
            if length_damaged(header, &rest) {
                return Err(invalid("anti-dupe WAL frame length is damaged"));
            }
            return Ok(Replay::Torn { valid, marker });
        }
        if size > MAX_FRAME {
            return Err(invalid("anti-dupe WAL record is too large"));
        }
        let mut bytes = header.to_vec();
        bytes.resize(5 + size + 4, 0);
        reader.read_exact(&mut bytes[5..])?;
        let end = valid + bytes.len() as u64;
        let body = match verify_crc(&bytes) {
            Ok(bytes) => &bytes[5..],
            Err(_) if end == len => return Ok(Replay::Torn { valid, marker }),
            Err(err) => return Err(err),
        };
        if !marker {
            let old = codec::read_marker(body)?;
            if let Some(generation) = generation {
                if old < generation {
                    // Keep the snapshot's included WAL intact for history.
                    return Ok(Replay::Reset(Some(old)));
                }
                if old != generation {
                    return Err(invalid("anti-dupe WAL is newer than its snapshot"));
                }
            }
        } else if matches!(header[0], V2 | BATCH_VERSION) {
            // Validate the complete batch before applying any of its records.
            let (batch, records) = codec::read_batch(header[0], body)?;
            for record in records {
                visit(batch, record);
            }
        } else {
            let (tick, record) = codec::read_record(body)?;
            visit(Batch::census(tick), record);
        }
        valid = end;
    }
    Ok(Replay::Current)
}

/// A frame that ends past the file is a torn tail, unless its length is one bit away from
/// a whole frame: that frame was written and damaged later, and the records after it,
/// holds among them, must not be cut off as its tail. `rest` is the file after `header`, up to
/// the longest frame's end.
fn length_damaged(header: [u8; 5], rest: &[u8]) -> bool {
    let size = u32::from_le_bytes(header[1..].try_into().unwrap());
    (0..u32::BITS).any(|bit| {
        let size = (size ^ (1 << bit)) as usize;
        let Some(crc) = rest.get(size..size + 4) else {
            return false;
        };
        let mut hasher = crc32fast::Hasher::new();
        hasher.update(&[header[0]]);
        hasher.update(&(size as u32).to_le_bytes());
        hasher.update(&rest[..size]);
        hasher.finalize().to_le_bytes() == crc
    })
}

fn write_frame(file: &mut impl Write, payload: &[u8]) -> io::Result<()> {
    write_versioned_frame(file, VERSION, payload)
}

fn write_versioned_frame(file: &mut impl Write, version: u8, payload: &[u8]) -> io::Result<()> {
    if payload.len() > MAX_FRAME {
        return Err(invalid("anti-dupe WAL record is too large"));
    }
    let mut frame = Vec::with_capacity(9 + payload.len());
    frame.push(version);
    frame.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    frame.extend_from_slice(payload);
    append_crc(&mut frame);
    file.write_all(&frame)
}

fn reset_wal(file: &mut File, generation: u64) -> io::Result<()> {
    use std::io::{Seek, SeekFrom};
    file.set_len(0)?;
    // Keep the old generation distinguishable from the new one even across a power loss here.
    file.sync_all()?;
    file.seek(SeekFrom::Start(0))?;
    write_frame(file, &codec::marker(generation))?;
    file.sync_all()
}

fn append_crc(bytes: &mut Vec<u8>) {
    bytes.extend_from_slice(&crc32fast::hash(bytes).to_le_bytes());
}

/// The ID state's bytes. It is always 16 long: a longer file is damaged, and one byte more than
/// that is enough to fail its CRC.
fn read_state_file(path: &Path) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    File::open(path)?.take(17).read_to_end(&mut bytes)?;
    if bytes.len() > 16 {
        return Err(invalid("invalid ID state"));
    }
    Ok(bytes)
}

fn verify_crc(bytes: &[u8]) -> io::Result<&[u8]> {
    let (data, crc) = bytes
        .split_at_checked(bytes.len().saturating_sub(4))
        .unwrap();
    if crc.len() != 4 || crc32fast::hash(data).to_le_bytes() != crc {
        return Err(invalid("anti-dupe storage CRC mismatch"));
    }
    Ok(data)
}

/// What a crash still leaves in doubt at a clean shutdown: its ID bound and the places not loaded
/// once since, whose first load can still bring back what the crash's save held. Kept until every
/// such place has loaded: without it a clean restart forgets the crash, and what such a load
/// brings back reads as a live dupe. Doubt about single IDs stays with the process that saw them:
/// copies both seen live before a clean restart are no crash's after it. A file of its own, which
/// older binaries ignore, so a store stays readable by them; the WAL's records are not. It is
/// bound to the save it was written with ([`Binding`]).
const CRASH_FILE: &str = "post_crash.bin";

/// The crash's doubt the ledger hands the writer: its ID bound and places, or none. The places
/// are a shared copy of the ledger's: handing them over costs no pass over them.
pub(crate) type Doubt = Option<(u64, Shards<PlaceKey, ()>)>;

pub(crate) struct CrashDoubt {
    pub(crate) bound: u64,
    /// The saves it belongs to: one, or while a checkpoint publishes, each state the disk can
    /// be left in ([`bind_checkpoint`]).
    pub(crate) bindings: Vec<Binding>,
    pub(crate) places: HashSet<PlaceKey>,
}

/// The save a crash state belongs to: the store's snapshot and log, and the world's `level.dat`,
/// as the clean shutdown that wrote it left them (length and SHA-256 of each, None for a missing
/// file). A later save of the store, a crash state restored apart from its store, and a world an
/// engine without anti-dupe ran since (it rewrites `level.dat` and leaves this folder alone) all
/// differ from it. A content digest: a CRC over a frame that ends in its own CRC is the same for
/// every valid frame of a length.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Binding(pub(crate) [Option<(u64, Digest)>; 3]);

pub(crate) type Digest = [u8; 32];

/// The [`Binding`] of the store in `dir` and its world as they are now.
pub(crate) fn binding(dir: &Path) -> io::Result<Binding> {
    let level = match dir.parent() {
        Some(world) => digest(&world.join("level.dat"))?,
        None => None,
    };
    Ok(Binding([
        digest(&dir.join(SNAPSHOT_FILE))?,
        digest(&dir.join(WAL_FILE))?,
        level,
    ]))
}

fn digest(path: &Path) -> io::Result<Option<(u64, Digest)>> {
    match File::open(path) {
        Ok(file) => digest_of(file, u64::MAX).map(Some),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err),
    }
}

/// The length and SHA-256 of `file`'s first `limit` bytes, read a block at a time.
fn digest_of(file: File, limit: u64) -> io::Result<(u64, Digest)> {
    use sha2::{Digest as _, Sha256};
    let mut hasher = Sha256::new();
    let mut reader = BufReader::new(file).take(limit);
    let mut block = vec![0; 1 << 16];
    let mut len = 0u64;
    loop {
        let read = reader.read(&mut block)?;
        if read == 0 {
            return Ok((len, hasher.finalize().into()));
        }
        hasher.update(&block[..read]);
        len += read as u64;
    }
}

/// The length and SHA-256 of `bytes`.
fn digest_bytes(bytes: &[u8]) -> (u64, Digest) {
    use sha2::{Digest as _, Sha256};
    (bytes.len() as u64, Sha256::digest(bytes).into())
}

/// Whether the store in `dir` still continues a save one of `bindings` names after a run that
/// ended in a crash: the run appended to the log and rewrote `level.dat`, but the snapshot is the
/// same and the log starts with the one the binding names, or holds no more than the start of
/// the snapshot's own marker ([`marker_only`]). A checkpoint since (a new snapshot, a new log) or
/// another store reads as not.
pub(crate) fn continues(dir: &Path, bindings: &[Binding]) -> io::Result<bool> {
    let snapshot = digest(&dir.join(SNAPSHOT_FILE))?;
    let mut matched = false;
    for binding in bindings.iter().filter(|binding| binding.0[0] == snapshot) {
        matched = true;
        let continued = match binding.0[1] {
            None => !dir.join(WAL_FILE).exists(),
            Some((len, log)) => match File::open(dir.join(WAL_FILE)) {
                Ok(file) => digest_of(file, len)? == (len, log),
                Err(err) if err.kind() == io::ErrorKind::NotFound => false,
                Err(err) => return Err(err),
            },
        };
        if continued {
            return Ok(true);
        }
    }
    // A log that holds no more than its generation's marker, torn or written anew by an open
    // after the crash, continues the snapshot a binding names: one on the disk, since two
    // missing snapshots name no save.
    if matched && snapshot.is_some() {
        return marker_only(dir);
    }
    Ok(false)
}

/// Whether the log holds no more than the start of the marker for the snapshot's generation: an
/// open after a crash that tore the marker truncates the log and writes that marker anew, and an
/// open interrupted there leaves it so. The snapshot is the one a binding names (its SHA-256), and
/// the log it starts is that snapshot's, empty of records: nothing of another save.
fn marker_only(dir: &Path) -> io::Result<bool> {
    let generation = match fs::read(dir.join(SNAPSHOT_FILE)) {
        Ok(bytes) => {
            let data = verify_crc(&bytes)?;
            let field = data
                .get(1..9)
                .ok_or_else(|| invalid("anti-dupe snapshot too short"))?;
            u64::from_le_bytes(field.try_into().unwrap())
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => 0,
        Err(err) => return Err(err),
    };
    let marker = marker(generation)?;
    let log = match File::open(dir.join(WAL_FILE)) {
        Ok(file) => {
            let mut log = Vec::new();
            file.take(marker.len() as u64 + 1).read_to_end(&mut log)?;
            log
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Vec::new(),
        Err(err) => return Err(err),
    };
    Ok(marker.starts_with(&log))
}

pub(crate) fn read_crash_doubt(dir: &Path) -> io::Result<Option<CrashDoubt>> {
    match fs::read(dir.join(CRASH_FILE)) {
        Ok(bytes) => codec::read_crash_doubt(verify_crc(&bytes)?).map(Some),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err),
    }
}

/// Writes the doubt, or removes the file when there is none, durably (the file synced before its
/// rename, the folder after), bound to the store as it is ([`sealed_binding`]). Only the
/// writer's thread calls it ([`Writer::bind`], a checkpoint).
fn write_crash_doubt(
    dir: &Path,
    doubt: Option<(u64, &Shards<PlaceKey, ()>)>,
    sealed: Option<u64>,
) -> io::Result<()> {
    match doubt {
        Some((bound, places)) => {
            write_crash_doubt_bound(dir, bound, &[sealed_binding(dir, sealed)?], places)
        }
        None => match fs::remove_file(dir.join(CRASH_FILE)) {
            Ok(()) => sync_dir(dir),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(err),
        },
    }
}

/// The store's [`binding`]; with `sealed`, the log by that generation's marker alone. A degraded
/// writer's log can hold bytes no sync confirmed (a sync or a write failed), which a power loss
/// takes back: the marker was synced when the log was made, and a dirty open keeps the crash
/// state while the log starts with it.
fn sealed_binding(dir: &Path, sealed: Option<u64>) -> io::Result<Binding> {
    let mut found = binding(dir)?;
    if let Some(generation) = sealed {
        let marker = marker(generation)?;
        let mut head = Vec::new();
        File::open(dir.join(WAL_FILE))?
            .take(marker.len() as u64)
            .read_to_end(&mut head)?;
        if head != marker {
            return Err(invalid(
                "anti-dupe WAL doesn't start with its generation's marker",
            ));
        }
        found.0[1] = Some(digest_bytes(&marker));
    }
    Ok(found)
}

fn write_crash_doubt_bound(
    dir: &Path,
    bound: u64,
    bindings: &[Binding],
    places: &Shards<PlaceKey, ()>,
) -> io::Result<()> {
    let mut bytes = codec::crash_doubt(bound, bindings, places.len(), places.keys())?;
    append_crc(&mut bytes);
    atomic_write(dir, CRASH_FILE, &bytes)
}

fn atomic_write(dir: &Path, name: &str, bytes: &[u8]) -> io::Result<()> {
    let tmp = dir.join(format!("{name}.tmp"));
    let mut file = File::create(&tmp)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    fs::rename(tmp, dir.join(name))?;
    sync_dir(dir)
}

fn sync_dir(dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    File::open(dir)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}

pub(super) fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

/// A batch of records with the wall time it was made at.
pub(crate) struct Queued {
    pub(crate) batch: Batch,
    pub(crate) wall_ms: u64,
    pub(crate) records: Vec<RecordKind>,
    /// A checkpoint's compaction ([`State::compact`]) the ledger applied here, between the
    /// records before and after it, for the shadow to apply at the same point. It holds no
    /// records and writes nothing to the log.
    pub(crate) compact: Option<u64>,
}

impl Queued {
    /// About the memory this batch holds until the writer has written it, for the bound on what
    /// waits for the writer: an estimate (item names are shared, not counted).
    pub(crate) fn bytes(&self) -> usize {
        std::mem::size_of::<Self>()
            + self.records.capacity() * std::mem::size_of::<RecordKind>()
            + self
                .records
                .iter()
                .map(RecordKind::heap_bytes)
                .sum::<usize>()
    }

    pub(crate) fn now(batch: Batch, records: Vec<RecordKind>) -> Self {
        let wall_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        Self {
            batch,
            wall_ms,
            records,
            compact: None,
        }
    }

    /// The point where the ledger applied checkpoint `seq`'s compaction.
    pub(crate) fn compaction(seq: u64, tick: u64) -> Self {
        Self {
            compact: Some(seq),
            ..Self::now(Batch::census(tick), Vec::new())
        }
    }
}

impl RecordKind {
    /// The heap a load's or a save's record holds beyond itself: a hash set's slot and control
    /// byte per ID, a B-tree entry with its share of a node per count.
    fn heap_bytes(&self) -> usize {
        let set = |ids: &HashSet<u64>| ids.capacity() * (std::mem::size_of::<u64>() + 1);
        let counts = |counts: &WatchedCounts| counts.len() * 48;
        match self {
            Self::Load { ids, .. } => set(ids),
            Self::Seal {
                ids,
                watched,
                vehicles,
                ..
            } => {
                set(ids)
                    + watched.as_deref().map_or(0, counts)
                    + vehicles.values().map(|c| 64 + counts(c)).sum::<usize>()
            }
            _ => 0,
        }
    }
}

enum Work {
    Append {
        batches: Vec<Queued>,
        durable: Option<mpsc::Sender<io::Result<()>>>,
        /// [`Queued::bytes`] of `batches`, counted out once they are written.
        bytes: usize,
    },
    Barrier(mpsc::Sender<io::Result<bool>>),
    Trace(TraceRequest),
    #[cfg(test)]
    Stall(Receiver<()>, mpsc::Sender<()>),
    Checkpoint {
        /// The ledger's whole shadow state, when a degraded writer's shadow may lack records it
        /// refused: the shadow starts again from it. None writes the shadow.
        full: Option<Box<State>>,
        /// Shared copy-on-write handle to the ledger's `sealed_places` at the checkpoint boundary,
        /// dropped once the snapshot is encoded so the shadow never duplicates sealed places.
        sealed_places: Shards<PlaceKey, SealedState>,
        /// How long the server thread took to copy it.
        copied: Duration,
        shutdown: bool,
        /// The crash's doubt to make durable before the checkpoint is published, or none to leave
        /// the crash state as it is.
        doubt: Option<Doubt>,
        /// Its number, and whether the writer was degraded when it was queued: the records
        /// refused since need this snapshot.
        seq: u64,
        needed: bool,
        ack: mpsc::Sender<io::Result<(Vec<u64>, u64)>>,
    },
    /// [`Writer::bind`].
    Bind {
        doubt: Doubt,
        ack: mpsc::Sender<io::Result<()>>,
    },
    /// A copy of the shadow, after everything queued before.
    #[cfg(test)]
    Peek(mpsc::Sender<State>),
    /// An answer once everything queued before is done.
    #[cfg(test)]
    Ping(mpsc::Sender<()>),
    /// The shadow becomes this state: a test that builds the ledger's state directly.
    #[cfg(test)]
    Adopt(Box<State>),
}

#[derive(Default)]
struct WriterHealth {
    degraded: bool,
    failures: Vec<String>,
    wal_bytes: u64,
    /// Appends queued for the writer, and the most at once since the start.
    queued: usize,
    queue_peak: usize,
    /// [`Queued::bytes`] of the queued appends.
    queued_bytes: usize,
    /// Checkpoints queued since the start, and the last of them the worker failed or put off:
    /// the queue clears the degraded flag after it sends one, but not for that one.
    checkpoints: u64,
    kept_degraded: u64,
    /// What saves cost the server thread, and the last checkpoint ([`CheckpointCost`]).
    save_peak: Duration,
    last_checkpoint: Option<CheckpointCost>,
}

/// One checkpoint: its snapshot's copy on the server thread (none unless `full`), and its encoding
/// and publication on the writer's.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct CheckpointCost {
    pub(crate) full: bool,
    pub(crate) copy: Duration,
    pub(crate) write: Duration,
    pub(crate) bytes: u64,
}

impl WriterHealth {
    fn fail(&mut self, path: &Path, action: &str, err: &io::Error) {
        if !self.degraded {
            self.degraded = true;
            let detail = format!(
                "anti-dupe storage at {} degraded during {action}: {err}",
                path.display()
            );
            log::error!("{detail}");
            self.failures.push(detail);
        }
    }
}

/// The writer's queue, in pieces of work: an append is one tick's batches, or more.
pub(crate) const QUEUE: usize = 256;

pub(crate) struct Writer {
    dir: PathBuf,
    tx: Option<SyncSender<Work>>,
    join: Option<JoinHandle<()>>,
    health: Arc<Mutex<WriterHealth>>,
    history: History,
    /// The checkpoint queued last, by its number, until its answer is collected.
    checkpoint: Option<(u64, CheckpointReply)>,
    /// Whether the last save queued a checkpoint, and whether it sent the whole state.
    last_save_full: Option<bool>,
}

type CheckpointReply = Receiver<io::Result<(Vec<u64>, u64)>>;

impl Writer {
    /// `shadow` is the state the store opened with, which the writer keeps up to date.
    fn start(
        dir: PathBuf,
        file: File,
        generation: u64,
        period: Duration,
        limits: Limits,
        shadow: State,
    ) -> io::Result<Self> {
        let (tx, rx) = mpsc::sync_channel(QUEUE);
        let health = Arc::new(Mutex::new(WriterHealth {
            wal_bytes: file.metadata()?.len(),
            ..WriterHealth::default()
        }));
        let history = History::start(dir.join("history"))?;
        let index_writer = history.index_writer(limits)?;
        let trace_history = history.clone();
        let worker_health = health.clone();
        let worker_dir = dir.clone();
        let join = thread::Builder::new()
            .name("horizon-antidupe-wal".into())
            .spawn(move || {
                run_writer(
                    worker_dir,
                    BufWriter::new(file),
                    generation,
                    period,
                    rx,
                    worker_health,
                    (limits, index_writer, trace_history),
                    shadow,
                )
            })?;
        Ok(Self {
            dir,
            tx: Some(tx),
            join: Some(join),
            health,
            history,
            checkpoint: None,
            last_save_full: None,
        })
    }

    /// Queues `batches` as one piece of work, whatever their number.
    #[cfg(test)]
    pub(crate) fn append_batches(&self, batches: Vec<Queued>) -> io::Result<()> {
        self.enqueue_append(batches)
    }

    /// Queues `batches` as one piece of work, whatever their number. With `wait` it waits for
    /// room; without, a full queue gives them back: the writer is behind (on a sync the disk
    /// stalls), and the caller sends them with its next ones. A degraded writer refuses them,
    /// as it does every append until a checkpoint captures the state.
    pub(crate) fn offer_batches(&self, batches: Vec<Queued>, wait: bool) -> Option<Vec<Queued>> {
        let tx = self.tx.as_ref().filter(|_| !self.is_degraded())?;
        let bytes = batches.iter().map(Queued::bytes).sum();
        let work = Work::Append {
            batches,
            durable: None,
            bytes,
        };
        let counted = self.count_in(bytes);
        let sent = if wait {
            tx.send(work).map_err(|_| writer_stopped())
        } else {
            match tx.try_send(work) {
                Ok(()) => Ok(()),
                Err(mpsc::TrySendError::Full(Work::Append { batches, .. })) => {
                    self.count_out(bytes);
                    return Some(batches);
                }
                Err(_) => Err(writer_stopped()),
            }
        };
        match sent {
            Ok(()) => self.mark_peak(counted),
            Err(err) => {
                self.count_out(bytes);
                self.health
                    .lock()
                    .unwrap()
                    .fail(&self.dir, "WAL enqueue", &err);
            }
        }
        None
    }

    /// What waits for the writer (held back in the ledger and queued) passed its bound: as a
    /// full queue did before, the writer degrades until a checkpoint captures the state.
    pub(crate) fn overflow(&self, records: usize, bytes: usize) {
        let err = io::Error::other(format!(
            "anti-dupe WAL writer is behind: about {} MiB wait for it, {records} records held back",
            bytes >> 20
        ));
        self.health
            .lock()
            .unwrap()
            .fail(&self.dir, "WAL enqueue", &err);
    }

    /// The longest a save held the server thread since the start, and the last checkpoint's cost.
    pub(crate) fn save_costs(&self) -> (Duration, Option<CheckpointCost>) {
        let health = self.health.lock().unwrap();
        (health.save_peak, health.last_checkpoint)
    }

    /// The most appends queued at once since the start.
    pub(crate) fn queue_peak(&self) -> usize {
        self.health.lock().unwrap().queue_peak
    }

    /// [`Queued::bytes`] of the appends queued for the writer.
    pub(crate) fn queued_bytes(&self) -> usize {
        self.health.lock().unwrap().queued_bytes
    }

    /// Counts an append in before it is sent: the writer can take it and count it out first.
    /// The count with it, for [`Self::mark_peak`] once it is sent.
    fn count_in(&self, bytes: usize) -> usize {
        let mut health = self.health.lock().unwrap();
        health.queued += 1;
        health.queued_bytes += bytes;
        health.queued
    }

    fn count_out(&self, bytes: usize) {
        let mut health = self.health.lock().unwrap();
        health.queued = health.queued.saturating_sub(1);
        health.queued_bytes = health.queued_bytes.saturating_sub(bytes);
    }

    fn mark_peak(&self, queued: usize) {
        let mut health = self.health.lock().unwrap();
        health.queue_peak = health.queue_peak.max(queued);
    }

    /// Holds the writer still, as a sync the disk stalls does, until the sender sends or drops.
    /// It returns once the writer has stopped.
    #[cfg(test)]
    pub(crate) fn stall(&self) -> mpsc::Sender<()> {
        let (resume, until) = mpsc::channel();
        let (stalled, taken) = mpsc::channel();
        self.send(Work::Stall(until, stalled)).unwrap();
        let _ = taken.recv();
        resume
    }

    #[cfg(test)]
    pub(crate) fn append_batch(&self, batch: Batch, records: Vec<RecordKind>) -> io::Result<()> {
        self.append_batches(vec![Queued::now(batch, records)])
    }

    /// Appends `record` and returns once it is in the log. It waits for room in the queue, as a
    /// save does: an operator's command doesn't degrade the writer for a disk that is behind.
    pub(crate) fn append_durable(&self, batch: Batch, record: RecordKind) -> io::Result<()> {
        if self.is_degraded() {
            return Err(io::Error::other("anti-dupe WAL is degraded"));
        }
        let tx = self.tx.as_ref().ok_or_else(writer_stopped)?;
        let (ack, reply) = mpsc::channel();
        let batches = vec![Queued::now(batch, vec![record])];
        let bytes = batches.iter().map(Queued::bytes).sum();
        let counted = self.count_in(bytes);
        let work = Work::Append {
            batches,
            durable: Some(ack),
            bytes,
        };
        if tx.send(work).is_err() {
            self.count_out(bytes);
            return Err(writer_stopped());
        }
        self.mark_peak(counted);
        reply.recv().map_err(|_| writer_stopped())?
    }

    #[cfg(test)]
    fn enqueue_append(&self, batches: Vec<Queued>) -> io::Result<()> {
        if self.is_degraded() {
            return Err(io::Error::other("anti-dupe WAL is degraded"));
        }
        let tx = self.tx.as_ref().ok_or_else(writer_stopped)?;
        let bytes = batches.iter().map(Queued::bytes).sum();
        let counted = self.count_in(bytes);
        let work = Work::Append {
            batches,
            durable: None,
            bytes,
        };
        tx.try_send(work)
            .map(|()| self.mark_peak(counted))
            .map_err(|err| {
                self.count_out(bytes);
                let err = match err {
                    mpsc::TrySendError::Full(_) => io::Error::other("anti-dupe WAL queue is full"),
                    mpsc::TrySendError::Disconnected(_) => writer_stopped(),
                };
                self.health
                    .lock()
                    .unwrap()
                    .fail(&self.dir, "WAL enqueue", &err);
                err
            })
    }

    pub(crate) fn history(&self) -> &History {
        &self.history
    }

    pub(crate) fn trace(&self, request: TraceRequest) -> bool {
        self.tx
            .as_ref()
            .is_some_and(|sender| sender.try_send(Work::Trace(request)).is_ok())
    }

    pub(crate) fn wal_bytes(&self) -> u64 {
        self.health.lock().unwrap().wal_bytes
    }

    /// Applies the last checkpoint's compaction to `state` once the writer has answered, and
    /// returns its number: the caller sends the shadow the same compaction at the same point
    /// between records ([`Queued::compaction`]).
    #[must_use]
    pub(crate) fn collect_checkpoint(&mut self, state: &mut State) -> Option<u64> {
        let (seq, reply) = self.checkpoint.as_ref()?;
        let seq = *seq;
        let compacted = match reply.try_recv() {
            Ok(Ok((compacted, mark))) => {
                state.compact(&compacted, mark);
                Some(seq)
            }
            Err(mpsc::TryRecvError::Empty) => return None,
            _ => None,
        };
        self.checkpoint = None;
        compacted
    }

    /// A copy of the shadow as it is after everything queued so far, or none from a stopped
    /// writer.
    #[cfg(test)]
    pub(crate) fn peek(&self) -> Option<State> {
        let (ack, reply) = mpsc::channel();
        self.send(Work::Peek(ack)).ok()?;
        reply.recv().ok()
    }

    /// Whether a test holds the writer at a step ([`test_pause`]): it answers nothing until then.
    #[cfg(test)]
    pub(crate) fn held_by_test(&self) -> bool {
        fs::read_dir(&self.dir).is_ok_and(|entries| {
            entries
                .flatten()
                .any(|entry| (entry.file_name().to_string_lossy()).starts_with("test-pause-"))
        })
    }

    /// Returns once the writer has done everything queued so far.
    #[cfg(test)]
    pub(crate) fn ping(&self) {
        let (ack, reply) = mpsc::channel();
        self.send(Work::Ping(ack)).unwrap();
        reply.recv().unwrap();
    }

    /// Makes the shadow `state`, after everything queued so far.
    #[cfg(test)]
    pub(crate) fn adopt(&self, state: State) {
        self.send(Work::Adopt(Box::new(state))).unwrap();
    }

    /// Whether the last save queued a checkpoint, and whether it copied the ledger's state.
    pub(crate) fn last_save_full(&self) -> Option<bool> {
        self.last_save_full
    }

    /// Binds the crash state on the disk to the store as it is now, or removes it with no doubt
    /// left. The writer's thread writes it, after what is queued, as it does for a checkpoint:
    /// no other thread writes the file.
    pub(crate) fn bind(&self, doubt: Doubt) -> io::Result<()> {
        let (ack, reply) = mpsc::channel();
        self.send(Work::Bind { doubt, ack })?;
        #[cfg(test)]
        test_pause(&self.dir, "bind-sent");
        reply.recv().map_err(|_| writer_stopped())?
    }

    /// A save whose checkpoint leaves the crash state as it is: the tests' alone, since a
    /// checkpoint that doesn't carry it would publish a store the crash state doesn't name. Its
    /// checkpoint writes `state`, which these tests build apart from the writer.
    #[cfg(test)]
    pub(crate) fn save(&mut self, state: &mut State, shutdown: bool) -> io::Result<()> {
        self.save_inner(state, shutdown, || None, true)
    }

    /// [`Self::save`]; with `doubt`, a checkpoint it writes first makes the crash's doubt durable
    /// for every state its publication can leave on the disk ([`bind_checkpoint`]), and binds
    /// it to the new one after. Without, the crash state is left as it is. `doubt` is asked for
    /// only when a checkpoint is queued. The checkpoint writes the shadow, which holds every
    /// record sent so far: the caller sends all it has first.
    pub(crate) fn save_with(
        &mut self,
        state: &mut State,
        shutdown: bool,
        doubt: impl FnOnce() -> Option<Doubt>,
    ) -> io::Result<()> {
        self.save_inner(state, shutdown, doubt, false)
    }

    fn save_inner(
        &mut self,
        state: &mut State,
        shutdown: bool,
        doubt: impl FnOnce() -> Option<Doubt>,
        full: bool,
    ) -> io::Result<()> {
        let started = Instant::now();
        self.last_save_full = None;
        if !shutdown {
            let (ack, reply) = mpsc::channel();
            self.send(Work::Barrier(ack))?;
            let checkpoint = reply.recv().map_err(|_| writer_stopped())?;
            // The writer has taken everything sent so far, so the compaction comes after it.
            if let Some(seq) = self.collect_checkpoint(state) {
                let _ = self.offer_batches(vec![Queued::compaction(seq, 0)], true);
            }
            if !checkpoint? {
                self.note_save(started.elapsed());
                return Ok(());
            }
        }
        let (seq, reply, full) = self.queue_checkpoint(state, shutdown, doubt(), full)?;
        self.last_save_full = Some(full);
        self.note_save(started.elapsed());
        if shutdown {
            let result = reply.recv().map_err(|_| writer_stopped())?.map(|_| ());
            self.join();
            result
        } else {
            self.checkpoint = Some((seq, reply));
            Ok(())
        }
    }

    /// A checkpoint of `state`, which the test built apart from the writer.
    #[cfg(test)]
    pub(crate) fn checkpoint(&mut self, state: &State, shutdown: bool) -> io::Result<()> {
        self.queue_checkpoint(state, shutdown, None, true)?
            .1
            .recv()
            .map_err(|_| writer_stopped())?
            .map(|_| ())
    }

    /// Time to enqueue a shadow checkpoint and total time through publication.
    /// Both exclude the save barrier.
    #[cfg(test)]
    pub(crate) fn checkpoint_shadow(
        &mut self,
        state: &State,
        shutdown: bool,
    ) -> io::Result<(Duration, Duration)> {
        let started = Instant::now();
        let (_, reply, _) = self.queue_checkpoint(state, shutdown, None, false)?;
        let queued = started.elapsed();
        reply.recv().map_err(|_| writer_stopped())??;
        Ok((queued, started.elapsed()))
    }

    #[cfg(test)]
    pub(crate) fn append(&self, tick: u64, records: Vec<RecordKind>) -> io::Result<()> {
        self.append_batch(Batch::census(tick), records)
    }

    /// How long a save held the server thread: the barrier's wait and the snapshot's copy, or
    /// the ledger's whole save.
    pub(crate) fn note_save(&self, took: Duration) {
        let mut health = self.health.lock().unwrap();
        health.save_peak = health.save_peak.max(took);
    }

    /// Queues a checkpoint, with its number and whether it sent `state` whole: when the writer
    /// is degraded (it refused records, so its shadow may lack them) or `full` asks for it.
    fn queue_checkpoint(
        &self,
        state: &State,
        shutdown: bool,
        doubt: Option<Doubt>,
        full: bool,
    ) -> io::Result<(u64, CheckpointReply, bool)> {
        let (ack, reply) = mpsc::channel();
        let (seq, needed) = {
            let mut health = self.health.lock().unwrap();
            // After the save barrier, tests must see only this round's publication.
            #[cfg(test)]
            {
                health.last_checkpoint = None;
            }
            health.checkpoints += 1;
            (health.checkpoints, health.degraded)
        };
        let full = full || needed;
        let copying = Instant::now();
        let sealed_places = state.sealed_places.clone();
        let snapshot = full.then(|| Box::new(state.for_shadow()));
        let copied = copying.elapsed();
        self.send(Work::Checkpoint {
            full: snapshot,
            sealed_places,
            copied,
            shutdown,
            doubt,
            seq,
            needed,
            ack,
        })?;
        // The snapshot holds every record made so far, so new ones are taken again from here:
        // they queue behind it. Cleared only once the worker had written it, the records made
        // meanwhile were refused and in no snapshot. A failed or put-off checkpoint degrades it
        // anew, also when the worker got to it before this line.
        let mut health = self.health.lock().unwrap();
        if health.kept_degraded != seq {
            health.degraded = false;
        }
        Ok((seq, reply, full))
    }

    pub(crate) fn is_degraded(&self) -> bool {
        self.health.lock().unwrap().degraded
    }

    pub(crate) fn take_failures(&self) -> Vec<String> {
        std::mem::take(&mut self.health.lock().unwrap().failures)
    }

    fn send(&self, work: Work) -> io::Result<()> {
        let tx = self.tx.as_ref().ok_or_else(writer_stopped)?;
        tx.send(work).map_err(|_| writer_stopped())
    }

    fn join(&mut self) {
        self.tx.take();
        if let Some(join) = self.join.take()
            && join.join().is_err()
        {
            log::error!("anti-dupe WAL writer panicked");
        }
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        self.join();
    }
}

fn sync_wal(wal: &mut BufWriter<File>) -> io::Result<()> {
    wal.flush()?;
    wal.get_ref().sync_all()
}

/// [`sync_wal`] on the writer's thread; in a test that asks for it (a `test-fail-sync` file in
/// the store), the bytes reach the file but the sync fails, as on a disk that loses them.
fn sync_log(dir: &Path, wal: &mut BufWriter<File>) -> io::Result<()> {
    #[cfg(test)]
    if dir.join("test-fail-sync").exists() {
        wal.flush()?;
        return Err(io::Error::other("test: the sync fails"));
    }
    let _ = dir;
    sync_wal(wal)
}

fn writer_stopped() -> io::Error {
    io::Error::other("anti-dupe WAL writer stopped")
}

fn run_writer(
    dir: PathBuf,
    mut wal: BufWriter<File>,
    mut generation: u64,
    period: Duration,
    rx: Receiver<Work>,
    health: Arc<Mutex<WriterHealth>>,
    (limits, index_writer, trace_history): (Limits, history::IndexWriter, History),
    mut shadow: State,
) {
    // The last published checkpoint's compaction, until the ledger says where it applied it.
    let mut compaction: Option<(u64, Vec<u64>, u64)> = None;
    let mut synced_at = Instant::now();
    let mut dirty = false;
    let mut degraded = false;
    let mut wal_generation = generation;
    let mut snapshot_size =
        fs::metadata(dir.join(SNAPSHOT_FILE)).map_or(0, |meta| meta.len() as usize);
    let report = |action, err: &io::Error| health.lock().unwrap().fail(&dir, action, err);
    let mut maintained_at = Instant::now();
    loop {
        if synced_at.elapsed() >= period {
            if dirty && !degraded {
                if let Err(err) = sync_log(&dir, &mut wal) {
                    report("WAL sync", &err);
                    degraded = true;
                }
                dirty = false;
            }
            synced_at = Instant::now();
        }
        if maintained_at.elapsed() >= Duration::from_secs(60) {
            index_writer.refresh();
            maintained_at = Instant::now();
        }
        match rx.recv_timeout(period.saturating_sub(synced_at.elapsed())) {
            Ok(Work::Append {
                batches,
                durable,
                bytes,
            }) => {
                // The ledger applied these records when it made them, whether or not the log
                // takes them: so does the shadow. An operator's durable write is applied by the
                // ledger only once it is in the log.
                if durable.is_none() {
                    for queued in &batches {
                        shadow_apply(&mut shadow, &mut compaction, queued);
                    }
                }
                let result = if degraded || durable.is_some() && health.lock().unwrap().degraded {
                    Err(io::Error::other("anti-dupe WAL is degraded"))
                } else {
                    batches.iter().filter(|queued| queued.compact.is_none()).try_for_each(|queued| {
                        codec::batch(queued.batch, queued.wall_ms, &queued.records).and_then(|payload| {
                            if durable.is_some() {
                                // Flush preceding history first. On a failed admin write,
                                // discard its buffered bytes and restore the preceding tail.
                                sync_log(&dir, &mut wal)?;
                                let end = wal.get_ref().metadata()?.len();
                                let file = wal.get_ref().try_clone()?;
                                if let Err(err) = write_versioned_frame(&mut wal, BATCH_VERSION, &payload)
                                    .and_then(|()| sync_log(&dir, &mut wal))
                                {
                                    let old = std::mem::replace(&mut wal, BufWriter::new(file));
                                    let _ = old.into_parts();
                                    if let Err(rollback) = wal.get_ref().set_len(end)
                                        .and_then(|()| wal.get_ref().sync_all())
                                    {
                                        log::error!("restore anti-dupe WAL after failed operator write: {rollback}");
                                    }
                                    return Err(err);
                                }
                                synced_at = Instant::now();
                                dirty = false;
                            } else {
                                write_versioned_frame(&mut wal, BATCH_VERSION, &payload)?;
                                dirty = true;
                            }
                            health.lock().unwrap().wal_bytes += payload.len() as u64 + 9;
                            Ok(())
                        })
                    })
                };
                if let Err(err) = &result {
                    report("WAL append", err);
                    degraded = true;
                } else if durable.is_some() {
                    for queued in &batches {
                        shadow_apply(&mut shadow, &mut compaction, queued);
                    }
                }
                {
                    // Counted out once written: until then the batches are still in memory.
                    let mut health = health.lock().unwrap();
                    health.queued = health.queued.saturating_sub(1);
                    health.queued_bytes = health.queued_bytes.saturating_sub(bytes);
                }
                if let Some(ack) = durable {
                    let _ = ack.send(result);
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            #[cfg(test)]
            Ok(Work::Stall(until, stalled)) => {
                let _ = stalled.send(());
                let _ = until.recv();
            }
            Ok(Work::Barrier(ack)) => {
                #[cfg(test)]
                test_pause(&dir, "save-barrier");
                if dirty && !degraded {
                    if let Err(err) = sync_log(&dir, &mut wal) {
                        report("WAL save barrier", &err);
                        degraded = true;
                    }
                    dirty = false;
                }
                synced_at = Instant::now();
                let health = health.lock().unwrap();
                let _ = ack.send(Ok(degraded
                    || health.degraded
                    || health.wal_bytes > limits.checkpoint));
            }
            Ok(Work::Trace(request)) => {
                // The writer owns the rotation boundary. Open a separate
                // read handle here so the query can keep that inode and only
                // scan bytes that precede this request.
                if dirty
                    && !degraded
                    && let Err(err) = wal.flush()
                {
                    report("WAL trace flush", &err);
                    degraded = true;
                }
                let active = File::open(dir.join(WAL_FILE)).and_then(|file| {
                    let bytes = file.metadata()?.len();
                    Ok(history::ActiveWal {
                        file,
                        bytes,
                        generation: wal_generation,
                    })
                });
                trace_history.submit(request, active);
            }
            Ok(Work::Checkpoint {
                full,
                sealed_places,
                copied,
                shutdown,
                doubt,
                seq,
                needed,
                ack,
            }) => {
                let copied_full = full.is_some();
                if let Some(state) = full {
                    // The old shadow is dropped here, on the writer's thread.
                    shadow = *state;
                    compaction = None;
                }
                let state = &shadow;
                // The snapshot didn't land: the writer stays degraded, the queue's clear after
                // sending it notwithstanding.
                let keep_degraded = |err: &io::Error| {
                    let mut health = health.lock().unwrap();
                    health.kept_degraded = seq;
                    health.fail(&dir, "checkpoint", err);
                };
                if dirty
                    && !degraded
                    && let Err(err) = sync_log(&dir, &mut wal)
                {
                    report("WAL sync", &err);
                    degraded = true;
                }
                let writing = Instant::now();
                let prepared = snapshot_file(generation, state, sealed_places, snapshot_size);
                if let Ok((_, bytes)) = &prepared {
                    snapshot_size = bytes.len();
                }
                let size = prepared.as_ref().map_or(0, |(_, bytes)| bytes.len() as u64);
                let result = prepared.and_then(|(next, bytes)| {
                    kill_point(&dir, "start");
                    // The crash state first, durably: a checkpoint without it waits.
                    let sealed = degraded.then_some(wal_generation);
                    if let Some(doubt) = &doubt
                        && let Err(err) = bind_checkpoint(&dir, next, &bytes, doubt, sealed)
                    {
                        return Ok(Err(err));
                    }
                    publish_snapshot(&dir, (&mut generation, wal_generation), next, &bytes).map(Ok)
                });
                match result {
                    Ok(Ok(file)) => {
                        let cost = CheckpointCost {
                            full: copied_full,
                            copy: copied,
                            write: writing.elapsed(),
                            bytes: size,
                        };
                        if cost.full {
                            log::info!(
                                "anti-dupe checkpoint: state copied in {} ms on the server thread, \
                                 encoded and published in {} ms ({} KiB)",
                                cost.copy.as_millis(),
                                cost.write.as_millis(),
                                cost.bytes >> 10
                            );
                        } else {
                            log::info!(
                                "anti-dupe checkpoint: the writer's shadow encoded and published in \
                                 {} ms ({} KiB)",
                                cost.write.as_millis(),
                                cost.bytes >> 10
                            );
                        }
                        health.lock().unwrap().last_checkpoint = Some(cost);
                        let bytes = file.metadata().map_or(18, |meta| meta.len());
                        let _ = std::mem::replace(&mut wal, BufWriter::new(file)).into_parts();
                        wal_generation = generation;
                        if degraded {
                            log::info!("anti-dupe storage at {} recovered", dir.display());
                        }
                        degraded = false;
                        health.lock().unwrap().wal_bytes = bytes;
                        dirty = false;
                        synced_at = Instant::now();
                        let compacted: Vec<u64> = state
                            .terminal
                            .keys()
                            .copied()
                            .filter(|id| StackId::from_raw(*id).instance() == state.instance)
                            .collect();
                        index_writer.refresh();
                        // Bound to the one state the store is in now. Should this fail, the
                        // bindings written for the publication still name it.
                        if let Some(doubt) = &doubt {
                            let doubt = doubt.as_ref().map(|(bound, places)| (*bound, places));
                            if let Err(err) = write_crash_doubt(&dir, doubt, None) {
                                log::error!("keep the anti-dupe crash state: {err}");
                            }
                            kill_point(&dir, "rebound");
                        }
                        let mark = state.high_water_seq;
                        compaction = Some((seq, compacted.clone(), mark));
                        let _ = ack.send(Ok((compacted, mark)));
                    }
                    Ok(Err(err)) => {
                        // The old snapshot and log stay, with the crash state that names them;
                        // the next checkpoint tries again.
                        log::error!(
                            "anti-dupe checkpoint put off: can't keep the crash state with it: {err}"
                        );
                        // A writer degraded before (here, or by the ledger's enqueue) needed
                        // this snapshot for the records it refused meanwhile: it stays degraded,
                        // here too, so the appends queued behind it aren't written after them.
                        if degraded || needed {
                            keep_degraded(&err);
                            degraded = true;
                        }
                        let _ = ack.send(Err(err));
                    }
                    Err(err) => {
                        keep_degraded(&err);
                        degraded = true;
                        let _ = ack.send(Err(err));
                    }
                }
                if shutdown {
                    let _ = wal.into_parts();
                    return;
                }
            }
            #[cfg(test)]
            Ok(Work::Peek(ack)) => {
                let _ = ack.send(shadow.clone());
            }
            #[cfg(test)]
            Ok(Work::Ping(ack)) => {
                let _ = ack.send(());
            }
            #[cfg(test)]
            Ok(Work::Adopt(state)) => {
                shadow = *state;
                compaction = None;
            }
            Ok(Work::Bind { doubt, ack }) => {
                // The binding names the log as the file holds it: synced first, as a checkpoint
                // does, so a power loss can't take back bytes it names.
                let mut synced = Ok(());
                if dirty && !degraded {
                    synced = sync_log(&dir, &mut wal);
                    match &synced {
                        Ok(()) => dirty = false,
                        Err(err) => {
                            report("WAL sync", err);
                            degraded = true;
                        }
                    }
                }
                let doubt = doubt.as_ref().map(|(bound, places)| (*bound, places));
                let sealed = degraded.then_some(wal_generation);
                let _ = ack.send(synced.and_then(|()| write_crash_doubt(&dir, doubt, sealed)));
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                if dirty
                    && !degraded
                    && let Err(err) = sync_log(&dir, &mut wal)
                {
                    report("final WAL sync", &err);
                }
                let _ = wal.into_parts();
                return;
            }
        }
    }
}

/// Applies a batch the ledger sent to the writer's shadow: its records, or the compaction the
/// ledger applied at that point. A compaction is the last published checkpoint's, which the
/// ledger collected before it sent anything else.
fn shadow_apply(
    shadow: &mut State,
    compaction: &mut Option<(u64, Vec<u64>, u64)>,
    queued: &Queued,
) {
    if let Some(seq) = queued.compact {
        match compaction.take() {
            Some((published, ids, mark)) if published == seq => shadow.compact(&ids, mark),
            other => {
                debug_assert!(false, "compaction {seq} is not the last checkpoint's");
                *compaction = other;
            }
        }
    }
    for record in &queued.records {
        shadow.apply(queued.batch.tick, record);
    }
}

/// The next generation's snapshot file, framed and checked, not yet published.
fn snapshot_file(
    generation: u64,
    state: &State,
    sealed_places: Shards<PlaceKey, SealedState>,
    previous_size: usize,
) -> io::Result<(u64, Vec<u8>)> {
    let next = generation
        .checked_add(1)
        .ok_or_else(|| invalid("snapshot generation exhausted"))?;
    // Allow normal growth without doubling a large buffer at the very end.
    let capacity = previous_size.saturating_add(previous_size / 16);
    let mut bytes = codec::snapshot(
        state,
        &sealed_places,
        codec::SNAPSHOT_VERSION,
        next,
        capacity,
    )?;
    drop(sealed_places);
    append_crc(&mut bytes);
    Ok((next, bytes))
}

/// Before a checkpoint publishes `bytes` as generation `next`: the crash's doubt, durable, bound
/// to each state a kill can leave from here on (the old snapshot and log, the new snapshot with
/// the old log, and with the new log, which an open after a kill between the two also starts),
/// or no crash state with no doubt left. A dirty open keeps it while the store continues one
/// ([`continues`]). Only the writer's thread writes the crash state, so no other write can
/// come between this one and the publication. A degraded writer's old log is named by its
/// marker (`sealed`, [`sealed_binding`]).
fn bind_checkpoint(
    dir: &Path,
    next: u64,
    bytes: &[u8],
    doubt: &Doubt,
    sealed: Option<u64>,
) -> io::Result<()> {
    let Some((bound, places)) = doubt else {
        return write_crash_doubt(dir, None, None);
    };
    let old = sealed_binding(dir, sealed)?;
    let snapshot = Some(digest_bytes(bytes));
    let fresh = Some(digest_bytes(&marker(next)?));
    let bindings = [
        old,
        Binding([snapshot, old.0[1], old.0[2]]),
        Binding([snapshot, fresh, old.0[2]]),
    ];
    write_crash_doubt_bound(dir, *bound, &bindings, places)?;
    kill_point(dir, "sidecar");
    Ok(())
}

/// Publishes the snapshot `bytes` as generation `next`, then a log of its own.
fn publish_snapshot(
    dir: &Path,
    (generation, wal_generation): (&mut u64, u64),
    next: u64,
    bytes: &[u8],
) -> io::Result<File> {
    atomic_write(dir, SNAPSHOT_FILE, bytes)?;
    *generation = next;
    kill_point(dir, "snapshot");
    // If interrupted here, open() sees the old marker and archives it before
    // resetting. Never truncate the old inode after publishing its history link.
    history::archive(dir, wal_generation)?;
    kill_point(dir, "archive");
    replace_wal(dir, next)?;
    kill_point(dir, "log");
    OpenOptions::new().append(true).open(dir.join(WAL_FILE))
}

/// A log that holds only its generation's marker, as a checkpoint or a reset starts it.
fn marker(generation: u64) -> io::Result<Vec<u8>> {
    let mut marker = Vec::new();
    write_frame(&mut marker, &codec::marker(generation))?;
    Ok(marker)
}

fn replace_wal(dir: &Path, generation: u64) -> io::Result<()> {
    atomic_write(dir, WAL_FILE, &marker(generation)?)
}

/// In a test that asks for it (a `test-pause-<step>` file in the store), holds this thread at
/// `step` until the file is gone, after leaving `paused-<step>`: a test orders two threads' steps
/// without timing.
#[cfg(test)]
pub(crate) fn test_pause(dir: &Path, step: &str) {
    let hold = dir.join(format!("test-pause-{step}"));
    if hold.exists() {
        let _ = fs::write(dir.join(format!("paused-{step}")), b"");
        while hold.exists() {
            thread::sleep(Duration::from_millis(2));
        }
    }
}

/// A crash state as a test makes it, with the bindings it names.
#[cfg(test)]
pub(crate) fn craft_crash_doubt(dir: &Path, doubt: &CrashDoubt) -> io::Result<()> {
    let mut places = Shards::new();
    for place in &doubt.places {
        places.insert(place.clone(), ());
    }
    write_crash_doubt_bound(dir, doubt.bound, &doubt.bindings, &places)
}

/// In a test that asks for it (a `test-kill-points` file in the store), copies the store as a
/// kill at `step` of a checkpoint's publication leaves it, to `<world>/kill-<step>/`; then holds
/// at `step` if the test asks ([`test_pause`]).
#[cfg(test)]
pub(crate) fn kill_point(dir: &Path, step: &str) {
    fn copy(from: &Path, to: &Path) -> io::Result<()> {
        fs::create_dir_all(to)?;
        for entry in fs::read_dir(from)? {
            let entry = entry?;
            let name = entry.file_name();
            let text = name.to_string_lossy();
            // A `.tmp` here is another thread's write in flight (the history index's), renamed
            // away mid-copy; no reopen reads one.
            if text.starts_with("test-")
                || text.starts_with("paused-")
                || text.ends_with(".tmp")
                || name == "ledger.lock"
            {
                continue;
            }
            if entry.file_type()?.is_dir() {
                copy(&entry.path(), &to.join(&name))?;
            } else {
                fs::copy(entry.path(), to.join(&name))?;
            }
        }
        Ok(())
    }
    if let Some(world) = dir.parent()
        && dir.join("test-kill-points").exists()
    {
        let to = world.join(format!("kill-{step}")).join("horizon-antidupe");
        let _ = fs::remove_dir_all(&to);
        copy(dir, &to).unwrap();
    }
    test_pause(dir, step);
}

#[cfg(not(test))]
pub(crate) fn kill_point(_: &Path, _: &str) {}

#[cfg(test)]
mod tests {
    use super::*;

    fn recovery_case(name: &str, run: impl FnOnce(&Path, Duration) + std::panic::UnwindSafe) {
        let root = std::env::temp_dir().join(format!("{name}-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let result = std::panic::catch_unwind(|| run(&root, Duration::from_secs(60)));
        for name in [WAL_FILE, SNAPSHOT_FILE, STATE_FILE, "ledger.lock"] {
            if let Err(err) = fs::remove_file(root.join(name)) {
                assert_eq!(err.kind(), io::ErrorKind::NotFound);
            }
        }
        fs::remove_dir_all(&root).unwrap();
        if let Err(panic) = result {
            std::panic::resume_unwind(panic);
        }
    }

    fn readonly_writer(root: &Path, period: Duration) -> (State, Allocator, Writer) {
        let (state, allocator, writer, _) = open(root, 0, period).unwrap();
        drop(writer);
        // A read-only file descriptor deterministically fails actual WAL writes.
        let readonly = File::open(root.join(WAL_FILE)).unwrap();
        let writer = Writer::start(
            root.to_owned(),
            readonly,
            0,
            period,
            (&crate::Config::default()).into(),
            State::new(0),
        )
        .unwrap();
        (state, allocator, writer)
    }

    /// A log of `len` bytes: `start`, then zeros. It counts what is read of it.
    struct LongLog<'a> {
        start: &'a [u8],
        read: u64,
    }

    impl Read for LongLog<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let read = if self.start.is_empty() {
                buf.fill(0);
                buf.len()
            } else {
                self.start.read(buf)?
            };
            self.read += read as u64;
            Ok(read)
        }
    }

    /// A generation's marker and one whole record, the bit `flip` of the record's length wrong.
    fn log_with_damaged_length(flip: u32) -> Vec<u8> {
        let mut bytes = Vec::new();
        write_frame(&mut bytes, &codec::marker(0)).unwrap();
        let record = bytes.len();
        write_frame(&mut bytes, &[7; 100]).unwrap();
        let length = record + 1..record + 5;
        let size = u32::from_le_bytes(bytes[length.clone()].try_into().unwrap()) ^ (1 << flip);
        bytes[length].copy_from_slice(&size.to_le_bytes());
        bytes
    }

    #[test]
    fn a_damaged_length_early_in_a_long_log_reads_no_more_than_a_frame() {
        let len = 4 * MAX_FRAME as u64;
        // Two lengths no frame has: neither is one bit away from a whole frame here.
        for size in [1u32 << 30 | 1, u32::MAX] {
            let mut bytes = Vec::new();
            write_frame(&mut bytes, &codec::marker(0)).unwrap();
            let valid = bytes.len() as u64;
            bytes.push(BATCH_VERSION);
            bytes.extend_from_slice(&size.to_le_bytes());
            bytes.push(1);
            let mut log = LongLog {
                start: &bytes,
                read: 0,
            };
            let replay = scan_prefix(&mut log, len, Some(0), |_, _| {}).unwrap();
            assert!(matches!(replay, Replay::Torn { valid: at, marker: true } if at == valid));
            assert!(
                log.read <= MAX_FRAME as u64 + (1 << 16),
                "{} bytes read for {size}",
                log.read
            );
        }
    }

    #[test]
    fn a_whole_record_with_one_wrong_length_bit_is_still_found_in_a_long_log() {
        let bytes = log_with_damaged_length(30);
        let mut log = LongLog {
            start: &bytes,
            read: 0,
        };
        let error = scan_prefix(&mut log, 4 * MAX_FRAME as u64, Some(0), |_, _| {})
            .map(|_| ())
            .unwrap_err();
        assert!(error.to_string().contains("length is damaged"), "{error}");
        // The longest record there can be, at the end of what is read.
        let mut bytes = Vec::new();
        write_frame(&mut bytes, &codec::marker(0)).unwrap();
        let record = bytes.len();
        write_frame(&mut bytes, &vec![0; MAX_FRAME]).unwrap();
        bytes[record + 4] ^= 0x80;
        let mut log = LongLog {
            start: &bytes,
            read: 0,
        };
        let error = scan_prefix(&mut log, 4 * MAX_FRAME as u64, Some(0), |_, _| {})
            .map(|_| ())
            .unwrap_err();
        assert!(error.to_string().contains("length is damaged"), "{error}");
    }

    #[test]
    fn an_id_state_longer_than_it_can_be_is_refused() {
        recovery_case("horizon-long-id-state", |root, period| {
            drop(open(root, 0, period).unwrap());
            let path = root.join(STATE_FILE);
            let whole = fs::read(&path).unwrap();
            assert_eq!(whole.len(), 16);
            assert_eq!(read_state_file(&path).unwrap(), whole);
            fs::write(&path, [whole, vec![0; 100]].concat()).unwrap();
            let error = open(root, 0, period).map(|_| ()).unwrap_err();
            assert!(error.to_string().contains("invalid ID state"), "{error}");
        });
    }

    #[test]
    fn provenance_save_recovers_a_failed_below_threshold_wal() {
        recovery_case("horizon-antidupe-writer", |root, period| {
            let (mut state, mut allocator, mut writer) = readonly_writer(root, period);
            let id = allocator.reserve(2).unwrap().start;
            writer
                .append_batch(Batch::census(1), vec![RecordKind::Retire { id }])
                .unwrap();
            state.apply(1, &RecordKind::Retire { id });
            assert!(writer.wal_bytes() < MB);
            writer.save(&mut state, false).unwrap();
            writer
                .checkpoint
                .take()
                .expect("degraded save queues recovery below the threshold")
                .1
                .recv()
                .unwrap()
                .unwrap();
            assert!(!writer.is_degraded());
            assert_eq!(writer.take_failures().len(), 1);
            assert!(writer.take_failures().is_empty());
            writer
                .append_batch(Batch::census(2), vec![RecordKind::Retire { id: id + 1 }])
                .unwrap();
            drop(writer);
            drop(allocator);
            let (recovered, _, _, _) = open(root, 0, period).unwrap();
            assert_eq!(recovered.high_water_seq, id + 1);
            assert!(recovered.terminal.contains_key(&(id + 1)));
        });
    }

    /// The records made while a recovery checkpoint is written are newer than its snapshot, so
    /// they must reach the WAL that follows it, and survive a crash.
    #[test]
    fn provenance_records_made_during_a_recovery_checkpoint_survive_a_crash() {
        recovery_case("horizon-antidupe-writer-gap", |root, period| {
            let (mut state, mut allocator, mut writer) = readonly_writer(root, period);
            let id = allocator.reserve(2).unwrap().start;
            let _ = writer.append(1, vec![RecordKind::Retire { id }]);
            state.apply(1, &RecordKind::Retire { id });
            writer.save(&mut state, false).unwrap();
            let checkpoint = writer
                .checkpoint
                .take()
                .expect("degraded save queues recovery")
                .1;
            // The worker is still writing the snapshot.
            let _ = writer.append(2, vec![RecordKind::Retire { id: id + 1 }]);
            checkpoint.recv().unwrap().unwrap();
            assert!(!writer.is_degraded());
            // A crash: no clean shutdown of the allocator, no checkpoint at the end.
            drop(writer);
            drop(allocator);
            let (recovered, _, _, _) = open(root, 0, period).unwrap();
            assert!(recovered.terminal.contains_key(&(id + 1)));
        });
    }
}

#[cfg(test)]
mod provenance_format_tests {
    use super::*;
    use horizon_core::provenance::Destroy;

    #[test]
    fn provenance_full_wal_queue_degrades_without_a_reader() {
        let dir = std::env::temp_dir().join(format!("horizon-wal-full-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (tx, rx) = mpsc::sync_channel(1);
        let writer = Writer {
            dir: dir.clone(),
            tx: Some(tx),
            join: None,
            health: Default::default(),
            history: History::start(dir.join("history")).unwrap(),
            checkpoint: None,
            last_save_full: None,
        };
        writer
            .append_batch(Batch::census(1), vec![RecordKind::Taint(1)])
            .unwrap();
        let err = writer
            .append_batch(Batch::census(2), vec![RecordKind::Release(1)])
            .unwrap_err();
        assert!(err.to_string().contains("queue is full"));
        assert!(writer.is_degraded());
        assert_eq!(writer.take_failures().len(), 1);
        drop(rx);
        drop(writer);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn provenance_wal_replays_v1_v2_and_roundtrips_v3_metadata() {
        let path =
            std::env::temp_dir().join(format!("horizon-wal-versions-{}", std::process::id()));
        let mut file = OpenOptions::new()
            .create_new(true)
            .read(true)
            .write(true)
            .open(&path)
            .unwrap();
        write_frame(&mut file, &codec::marker(0)).unwrap();

        // Original v1/v2 encodings independent of today's writer.
        let mut v1 = Vec::new();
        v1.extend(21_u64.to_le_bytes());
        v1.extend(1000_u64.to_le_bytes());
        v1.push(7); // Retire
        v1.extend(42_u64.to_le_bytes());
        write_versioned_frame(&mut file, VERSION, &v1).unwrap();
        let mut v2 = v1[..16].to_vec();
        v2.extend(1_u32.to_le_bytes());
        v2.push(4); // Consume
        v2.extend(43_u64.to_le_bytes());
        write_versioned_frame(&mut file, V2, &v2).unwrap();

        let header = Batch {
            tick: 22,
            actor: Some(Actor::Player {
                uuid: 99,
                creative: false,
                op: 3,
            }),
            cause: Some(Cause::Destroy(Destroy::Burn)),
            mint: MintSource::Smelt,
        };
        let payload = codec::batch(header, 1001, &[RecordKind::Consume { id: 44 }]).unwrap();
        write_versioned_frame(&mut file, BATCH_VERSION, &payload).unwrap();
        use std::io::Seek;
        file.rewind().unwrap();
        let mut batches = Vec::new();
        let mut state = State::new(0);
        assert!(matches!(
            scan(&mut file, Some(0), |batch, record| {
                batches.push(batch);
                state.apply(batch.tick, &record);
            })
            .unwrap(),
            Replay::Current
        ));
        assert_eq!(state.high_water_seq, 44);
        assert_eq!(state.terminal.len(), 3);
        assert_eq!(
            batches.iter().map(|batch| batch.tick).collect::<Vec<_>>(),
            [21, 21, 22]
        );
        assert!(matches!(
            batches[2].actor,
            Some(Actor::Player {
                uuid: 99,
                creative: false,
                op: 3
            })
        ));
        assert!(matches!(
            batches[2].cause,
            Some(Cause::Destroy(Destroy::Burn))
        ));
        assert!(matches!(batches[2].mint, MintSource::Smelt));
        drop(file);
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn provenance_history_prunes_by_age_and_keeps_newest_within_budget() {
        let dir =
            std::env::temp_dir().join(format!("horizon-wal-retention-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let period = Duration::from_secs(60);
        let mut limits = Limits {
            checkpoint: 0,
            history: 512 * MB,
            age: Duration::from_secs(30 * 86400),
        };
        for tick in 1..=3 {
            let (mut state, mut ids, mut writer, _) =
                open_inner(&dir, 0, period, limits, lock(&dir).unwrap(), None).unwrap();
            let id = ids.reserve(1).unwrap().start;
            let record = RecordKind::Retire { id };
            state.apply(tick, &record);
            writer.append(tick, vec![record]).unwrap();
            writer.save(&mut state, true).unwrap();
        }
        let history = dir.join("history");
        let old = File::options()
            .write(true)
            .open(history.join("0.wal"))
            .unwrap();
        old.set_modified(SystemTime::now() - Duration::from_secs(31 * 86400))
            .unwrap();
        // Startup maintenance ages the first segment out without a checkpoint.
        let (_, _, writer, _) =
            open_inner(&dir, 0, period, limits, lock(&dir).unwrap(), None).unwrap();
        drop(writer);
        assert!(!history.join("0.wal").exists() && !history.join("0.idx").exists());
        assert!(history.join("1.wal").is_file() && history.join("1.idx").is_file());
        limits.history = fs::metadata(history.join("2.wal")).unwrap().len() + 8;
        let (_, _, writer, _) =
            open_inner(&dir, 0, period, limits, lock(&dir).unwrap(), None).unwrap();
        drop(writer);
        assert!(!history.join("1.wal").exists() && !history.join("1.idx").exists());
        assert!(history.join("2.wal").is_file() && history.join("2.idx").is_file());
        fs::remove_dir_all(dir).unwrap();
    }
}
