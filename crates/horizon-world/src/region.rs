//! Anvil region reading, export to a new region, and in-place chunk writes
//! as vanilla's `RegionFile` makes them (a file opened with `open_writable`).
//! Exports never overwrite a file: use a separate directory for offline
//! edits and copied .mcc data.
use horizon_core::position::ChunkPos;
use std::{
    cell::RefCell,
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    ops::DerefMut,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
    },
};
use {
    crate::compression::{Compression, invalid},
    horizon_core::{
        nbt,
        nbt::{Limits, NamedTag},
    },
};

const SECTOR: usize = 4096;
/// Zero padding for a chunk's last sector: streamed from this instead of a resized Vec.
const ZERO_PAD: [u8; SECTOR] = [0; SECTOR];
const HEADER: usize = SECTOR * 2;
/// The most stored bytes of one chunk. Vanilla has no cap; this is [`Limits::chunks`]'s byte cap.
const MAX_COMPRESSED: usize = 1 << 30;
/// The `.mcc` removals one handle tries before it lists its folder to learn
/// which of them have a file: a few cost less than a listing.
const REMOVALS_BEFORE_LISTING: u32 = 16;
/// Chunk size for a positioned payload read below.
const READ_CHUNK_BYTES: usize = 64 * 1024;

thread_local! {
    /// Decompression storage retained by each region-reading worker.
    static NBT_DECODE_BUFFER: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    /// Initialized scratch a positioned payload read copies through, reused across reads on
    /// this thread so its one-time zero-fill is never paid per chunk.
    static PAYLOAD_READ_SCRATCH: RefCell<Vec<u8>> =
        RefCell::new(vec![0u8; READ_CHUNK_BYTES]);
}

/// Whether a world's chunk writes are each synced ([`RegionFile::sync_shared`]).
/// Set from `ServerProperties.sync_chunk_writes` as a dedicated server starts, and from the
/// player's `syncChunkWrites` option as a single-player world opens. When false, they reach the
/// disk when the system writes them or at the next flush of the world, as in vanilla: a power
/// cut before that may lose or damage them.
static SYNC_CHUNK_WRITES: AtomicBool = AtomicBool::new(true);

/// Set whether chunk writes are synced; before the world's first write.
pub fn set_sync_chunk_writes(writes: bool) {
    SYNC_CHUNK_WRITES.store(writes, Ordering::SeqCst);
}

pub fn sync_chunk_writes() -> bool {
    SYNC_CHUNK_WRITES.load(Ordering::SeqCst)
}

/// The most decode buffer a region-reading worker retains between chunks: a
/// normal chunk decodes to well under this, and a crafted one that expands
/// toward [`Limits::chunks`]'s byte cap must not pin that much per thread for
/// the thread's life.
pub const RETAINED_DECODE_BYTES: usize = 1 << 20;

#[derive(Clone, Debug)]
pub struct ChunkRecord {
    pub compression: Compression,
    pub compressed: Vec<u8>,
    pub timestamp: u32,
}
impl ChunkRecord {
    pub fn from_nbt(
        root: &NamedTag,
        compression: Compression,
        timestamp: u32,
        limits: Limits,
    ) -> io::Result<Self> {
        let bytes = nbt::write_named(root, limits).map_err(|e| invalid(e.to_string()))?;
        Self::from_bytes(&bytes, compression, timestamp)
    }
    /// The record of a root already written as NBT.
    pub fn from_bytes(bytes: &[u8], compression: Compression, timestamp: u32) -> io::Result<Self> {
        Ok(Self {
            compression,
            compressed: compression.encode(bytes)?,
            timestamp,
        })
    }
    /// `RegionFileStorage.read`: the root read straight off the decompressing
    /// stream, so bytes after it, and a damaged stream past it, are never read.
    pub fn nbt(&self, limits: Limits) -> io::Result<NamedTag> {
        self.decoded(limits, |bytes| {
            nbt::read_named(bytes, limits).map(|(root, _)| root)
        })
    }
    /// [`nbt`](Self::nbt) with only the root's entries named in `keys`; the others are read past
    /// with the same checks, not built. It reads and refuses the same records.
    pub fn nbt_entries(&self, limits: Limits, keys: &[&str]) -> io::Result<NamedTag> {
        self.selected_entries(limits, keys, None)
    }
    /// Read the old-chunk fields and, in the same pass, the names under
    /// `structures.starts`. A missing or ambiguous list is not proof of absence.
    pub fn structure_probe(&self, limits: Limits) -> io::Result<(NamedTag, Option<Box<[String]>>)> {
        let mut starts = None;
        let root =
            self.selected_entries(limits, &["DataVersion", "blending_data"], Some(&mut starts))?;
        Ok((root, starts))
    }
    fn selected_entries(
        &self,
        limits: Limits,
        keys: &[&str],
        mut starts: Option<&mut Option<Box<[String]>>>,
    ) -> io::Result<NamedTag> {
        self.decoded(limits, |bytes| {
            let Some(mut file) = nbt::Cursor::file(bytes, limits)? else {
                return nbt::read_named(bytes, limits).map(|(root, _)| root);
            };
            let mut root = nbt::Compound::new();
            while let Some((key, id)) = file.next_key()? {
                if let Some(out) = starts.as_deref_mut()
                    && key.is("structures")
                {
                    *out = if id == 10 {
                        start_names(&mut file)?
                    } else {
                        file.skip(id, 1)?;
                        None
                    };
                    continue;
                }
                match keys.iter().find(|name| key.is(name)) {
                    Some(&name) => {
                        root.insert(name.into(), file.tag(id, 1)?);
                    }
                    None => file.skip(id, 1)?,
                }
            }
            Ok(NamedTag {
                name: Default::default(),
                tag: nbt::Tag::Compound(root),
            })
        })
    }
    /// Like `nbt`, retaining Java table order below the named field.
    pub fn nbt_with_field_order(
        &self,
        limits: Limits,
        field: &[u16],
    ) -> io::Result<(NamedTag, nbt::SavedOrder)> {
        self.decoded(limits, |bytes| {
            nbt::read_named_with_field_order(bytes, limits, field)
                .map(|(root, order, _)| (root, order))
        })
    }
    /// The record's NBT as bytes, handed to `read`.
    pub fn decoded<T>(
        &self,
        limits: Limits,
        read: impl FnOnce(&[u8]) -> Result<T, nbt::Error>,
    ) -> io::Result<T> {
        NBT_DECODE_BUFFER.with_borrow_mut(|bytes| {
            bytes.clear();
            let decoded = self
                .compression
                .decode_into(&self.compressed, limits.max_bytes, bytes);
            let result = match read(bytes) {
                Ok(root) => Ok(root),
                Err(e) => Err(decoded.err().unwrap_or_else(|| invalid(e.to_string()))),
            };
            // The decoded bytes are no longer needed; do not retain a large
            // (possibly crafted) decode's capacity on this thread.
            if bytes.capacity() > RETAINED_DECODE_BYTES {
                *bytes = Vec::with_capacity(bytes.len().min(RETAINED_DECODE_BYTES));
            }
            result
        })
    }
}

/// Skip the pieces, even for a potential match. Bound retained names per
/// chunk and fall back to the full reader for unusual or oversized keys.
fn start_names(file: &mut nbt::Cursor<'_>) -> Result<Option<Box<[String]>>, nbt::Error> {
    file.compound(1)?;
    let mut starts = None;
    while let Some((key, id)) = file.next_key()? {
        if !key.is("starts") {
            file.skip(id, 2)?;
            continue;
        }
        if id != 10 {
            file.skip(id, 2)?;
            starts = None;
            continue;
        }
        file.compound(2)?;
        let mut names = Some(Vec::new());
        let mut budget = 256;
        while let Some((name, id)) = file.next_key()? {
            if let Some(keys) = &mut names {
                if let Some(key) = name.as_ascii()
                    && key.contains(':')
                    && !key.starts_with(':')
                    && keys.len() < 8
                    && key.len() <= budget
                {
                    budget -= key.len();
                    keys.push(key.to_owned());
                } else {
                    names = None;
                }
            }
            file.skip(id, 3)?;
        }
        starts = names.map(Vec::into_boxed_slice);
    }
    Ok(starts)
}

/// What a region file's bytes are kept in: the file, or in tests a disk that
/// loses what was not synced when the power goes (`tests::sim`).
enum Disk {
    File(Arc<File>),
    #[cfg(test)]
    Sim(tests::sim::Handle),
}
impl Disk {
    /// The same open file, for `sync_shared` to sync while the region isn't locked.
    fn share(&self) -> Self {
        match self {
            Self::File(file) => Self::File(Arc::clone(file)),
            #[cfg(test)]
            Self::Sim(sim) => Self::Sim(sim.clone()),
        }
    }
    fn sync_data(&self) -> io::Result<()> {
        match self {
            Self::File(file) => file.sync_data(),
            #[cfg(test)]
            Self::Sim(sim) => sim.sync_data(),
        }
    }
}
impl Read for Disk {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::File(file) => file.read(buf),
            #[cfg(test)]
            Self::Sim(sim) => sim.read(buf),
        }
    }
}
impl Disk {
    /// Read into `buf` at `offset`: `pread` on Unix leaves the handle's
    /// position alone, while Windows' `seek_read` moves it to the end of what
    /// was read, so only Unix saves the seek. Elsewhere, and on the test disk,
    /// it seeks and reads as before, so the bytes and their order are the same
    /// either way.
    fn read_at(&mut self, buf: &mut [u8], offset: u64) -> io::Result<usize> {
        match self {
            Self::File(file) => {
                #[cfg(unix)]
                {
                    std::os::unix::fs::FileExt::read_at(&**file, buf, offset)
                }
                #[cfg(windows)]
                {
                    std::os::windows::fs::FileExt::seek_read(&**file, buf, offset)
                }
                #[cfg(not(any(unix, windows)))]
                {
                    file.seek(SeekFrom::Start(offset))?;
                    file.read(buf)
                }
            }
            #[cfg(test)]
            Self::Sim(sim) => {
                sim.seek(SeekFrom::Start(offset))?;
                sim.read(buf)
            }
        }
    }

    /// Fill `buf` from `offset`, looping over short reads the way
    /// `Read::read_exact` does: `UnexpectedEof` when the file ends first.
    #[cfg(test)]
    fn read_exact_at(&mut self, mut buf: &mut [u8], mut offset: u64) -> io::Result<()> {
        while !buf.is_empty() {
            match self.read_at(buf, offset) {
                Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Ok(n) => {
                    buf = &mut buf[n..];
                    offset += n as u64;
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }
}
impl Write for Disk {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Self::File(file) => file.write(buf),
            #[cfg(test)]
            Self::Sim(sim) => sim.write(buf),
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        match self {
            Self::File(file) => file.flush(),
            #[cfg(test)]
            Self::Sim(_) => Ok(()),
        }
    }
}
impl Seek for Disk {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        match self {
            Self::File(file) => file.seek(pos),
            #[cfg(test)]
            Self::Sim(sim) => sim.seek(pos),
        }
    }
}

/// Which chunks a [`RegionFile`] holds, for a reader that must not wait for
/// the file: the writer keeps that locked through a whole batch and its syncs.
/// Each slot follows the header in memory, but a cleared one counts as held
/// until the file's header has it cleared too: until then the clear can still
/// be dropped ([`RegionFile::discard`]), and a reader must wait to know.
#[derive(Default)]
pub struct HeldChunks([AtomicU64; 16]);
impl HeldChunks {
    /// Whether the region has a place for `chunk`, which must be one of its own.
    pub fn holds(&self, chunk: ChunkPos) -> bool {
        let (x, z) = chunk.region_local();
        let i = usize::from(x) + usize::from(z) * 32;
        self.0[i / 64].load(Ordering::Acquire) & (1 << (i % 64)) != 0
    }
    fn set(&self, i: usize, held: bool) {
        let bit = 1 << (i % 64);
        if held {
            self.0[i / 64].fetch_or(bit, Ordering::Release);
        } else {
            self.0[i / 64].fetch_and(!bit, Ordering::Release);
        }
    }
    fn set_all(&self, offsets: &[u32; 1024]) {
        for (i, &offset) in offsets.iter().enumerate() {
            self.set(i, offset != 0);
        }
    }
}

pub struct RegionFile {
    file: Disk,
    path: PathBuf,
    position: ChunkPos,
    offsets: [u32; 1024],
    timestamps: [u32; 1024],
    /// The slots `offsets` gives a place, and those cleared since the header
    /// was last written.
    held: Arc<HeldChunks>,
    /// The sectors in use (`RegionBitmap`): the header's two and every
    /// chunk's, and the old sectors of the chunks written or cleared since
    /// the last `sync` (`pending_free`).
    used: Vec<bool>,
    /// The first free sector (`RegionBitmap`'s low watermark): allocation
    /// starts its first-fit search here instead of at sector 0.
    first_free: usize,
    /// Whether `offsets` and `timestamps` differ from the header in the file:
    /// `write` and `clear` change them in memory, `sync` writes them.
    header_staged: bool,
    /// Whether chunk sectors were written since the last `sync`.
    sectors_written: bool,
    /// Whether a `c.X.Z.mcc` was renamed into the folder since the last `sync`.
    externals_written: bool,
    /// The chunk places of the header last written to the file: what a
    /// reader after a power cut finds, while `offsets` has changes staged.
    durable: [u32; 1024],
    /// That header's timestamps.
    durable_timestamps: [u32; 1024],
    /// A header write that failed after it started, or whose sync failed:
    /// the file may hold that header or the one before. `write` and `clear`
    /// finish it first, the way it was started, so `durable` names what
    /// the file holds before a `.mcc` is matched to it.
    commit_unfinished: Option<Commit>,
    /// Whether `sync_shared` waits for the disk with the region unlocked.
    /// Nothing may change it then: the header going to the disk would name
    /// sectors that are not there yet.
    syncing: bool,
    /// Whether this handle took over an unfinished commit from a handle
    /// closed before it ([`UNCOMMITTED`]).
    inherited_commit: bool,
    /// Opened for writing. Only such a handle takes over a header a closed
    /// one left unfinished, or leaves one: a read-only handle reads through
    /// that header but cannot commit it, and the header it would leave goes
    /// stale once a writer commits a newer one.
    writable: bool,
    /// The sectors of the chunks written or cleared since the last `sync`
    /// (start, count). The header in the file may still point to them, so
    /// they are freed only once the new header is on the disk.
    pending_free: Vec<(usize, usize)>,
    /// Whether two chunks of the header share a sector, as damage leaves it.
    overlaps: bool,
    /// The slots whose `c.X.Z.mcc` goes once the new header is on the disk:
    /// written inline or cleared since the last `sync`, and any whose removal
    /// failed after a header that no longer names it was written.
    pending_removals: Vec<usize>,
    /// The slots known to have no `c.X.Z.mcc` in the folder, one bit each:
    /// their removal is done already.
    without_external: [u64; 16],
    /// How many removals this handle has tried, its one listing of the folder
    /// counted too ([`REMOVALS_BEFORE_LISTING`]).
    removals_tried: u32,
}

/// The region files and folders `open_writable` created whose names their
/// parents have not had synced yet: until they are, a power cut can lose
/// them and what is in them. Shared by every handle, so the first region in
/// one to sync syncs its name, whichever handle created it, and a file
/// closed and opened again before its first sync still has its name synced.
static NEW_NAMES: std::sync::Mutex<BTreeSet<PathBuf>> = std::sync::Mutex::new(BTreeSet::new());

/// The header (offsets, timestamps) a `sync` was committing when its handle
/// was closed with it not made durable, the retry in `Drop` failing too, by
/// region file: the file may hold that header not on the disk, or part of
/// it if the header write itself failed. The next handle on the file takes
/// this header, not the one it reads, and commits it before its first write
/// or clear allocates or changes anything, as the closed one would have.
/// A new file made at the path drops it.
type Header = Box<([u32; 1024], [u32; 1024])>;
static UNCOMMITTED: std::sync::Mutex<std::collections::BTreeMap<PathBuf, Header>> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());
fn uncommitted() -> std::sync::MutexGuard<'static, std::collections::BTreeMap<PathBuf, Header>> {
    UNCOMMITTED.lock().unwrap_or_else(|e| e.into_inner())
}

/// How a header write was started: by `sync` or by `flush`.
#[derive(Clone, Copy)]
enum Commit {
    Sync,
    Flush,
}

pub fn position_from_path(path: &Path) -> io::Result<ChunkPos> {
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| invalid("invalid region filename"))?;
    let parts: Vec<_> = name.split('.').collect();
    if parts.len() != 4 || parts[0] != "r" || parts[3] != "mca" {
        return Err(invalid("expected r.<x>.<z>.mca"));
    }
    let x: i32 = parts[1]
        .parse()
        .map_err(|_| invalid("invalid region x coordinate"))?;
    let z: i32 = parts[2]
        .parse()
        .map_err(|_| invalid("invalid region z coordinate"))?;
    // Regions outside this range cannot be addressed with signed chunk coordinates.
    if !(-67_108_864..=67_108_863).contains(&x) || !(-67_108_864..=67_108_863).contains(&z) {
        return Err(invalid("region coordinate outside chunk coordinate range"));
    }
    Ok(ChunkPos::new(x, z))
}

fn slot(region: ChunkPos, chunk: ChunkPos) -> io::Result<usize> {
    if chunk.region() != region {
        return Err(invalid("chunk does not belong to this region"));
    }
    let (x, z) = chunk.region_local();
    Ok(usize::from(x) + usize::from(z) * 32)
}
fn position(region: ChunkPos, index: usize) -> ChunkPos {
    ChunkPos::new(
        region.x * 32 + (index % 32) as i32,
        region.z * 32 + (index / 32) as i32,
    )
}
fn external_path(directory: &Path, chunk: ChunkPos) -> PathBuf {
    directory.join(format!("c.{}.{}.mcc", chunk.x, chunk.z))
}

/// The slots of `region` with no `c.X.Z.mcc` in `directory`, one bit each. A
/// name counts whatever its case and whatever it names (a folder too).
fn slots_without_external(directory: &Path, region: ChunkPos) -> io::Result<[u64; 16]> {
    let directory = if directory.as_os_str().is_empty() {
        Path::new(".")
    } else {
        directory
    };
    let mut absent = [u64::MAX; 16];
    for entry in fs::read_dir(directory)? {
        let name = entry?.file_name();
        let Some(chunk) = name.to_str().and_then(position_from_external_name) else {
            continue;
        };
        if let Ok(i) = slot(region, chunk) {
            absent[i / 64] &= !(1u64 << (i % 64));
        }
    }
    Ok(absent)
}
/// The chunk of a `c.X.Z.mcc` file name.
fn position_from_external_name(name: &str) -> Option<ChunkPos> {
    let mut parts = name.split('.');
    let mut next = || parts.next();
    let (c, x, z, mcc) = (next()?, next()?, next()?, next()?);
    if next().is_some() || !c.eq_ignore_ascii_case("c") || !mcc.eq_ignore_ascii_case("mcc") {
        return None;
    }
    Some(ChunkPos::new(x.parse().ok()?, z.parse().ok()?))
}

fn write_region_header(
    file: &mut (impl Write + Seek),
    offsets: &[u32; 1024],
    timestamps: &[u32; 1024],
) -> io::Result<()> {
    let mut header = [0; HEADER];
    for i in 0..1024 {
        header[i * 4..i * 4 + 4].copy_from_slice(&offsets[i].to_be_bytes());
        header[SECTOR + i * 4..SECTOR + i * 4 + 4].copy_from_slice(&timestamps[i].to_be_bytes());
    }
    file.seek(SeekFrom::Start(0))?;
    file.write_all(&header)
}

/// The header of a region file, from its start: each chunk's place (sector
/// and sector count) and timestamp.
fn read_header(file: &mut (impl Read + Seek)) -> io::Result<([u32; 1024], [u32; 1024])> {
    read_header_with(file, false)
}

fn read_header_with(
    file: &mut (impl Read + Seek),
    strict: bool,
) -> io::Result<([u32; 1024], [u32; 1024])> {
    let len = file.seek(SeekFrom::End(0))?;
    file.seek(SeekFrom::Start(0))?;
    // RegionFile's constructor: a short header (an empty or truncated file)
    // reads as far as it goes, the rest stays zero (no chunks).
    let mut header = [0; HEADER];
    let mut read = 0;
    while read < HEADER {
        match file.read(&mut header[read..])? {
            0 => break,
            n => read += n,
        }
    }
    if strict && read != 0 && read != HEADER {
        return Err(invalid("truncated Anvil header"));
    }
    let mut offsets = [0; 1024];
    let mut timestamps = [0; 1024];
    for i in 0..1024 {
        offsets[i] = u32::from_be_bytes(header[i * 4..i * 4 + 4].try_into().unwrap());
        timestamps[i] = u32::from_be_bytes(
            header[SECTOR + i * 4..SECTOR + i * 4 + 4]
                .try_into()
                .unwrap(),
        );
        if offsets[i] == 0 {
            continue;
        }
        let start = offsets[i] >> 8;
        let count = offsets[i] & 255;
        // Vanilla drops entries that overlap the header, are empty or start past
        // the end of the file (logged as invalid sectors).
        if start < 2 || count == 0 || u64::from(start) * SECTOR as u64 > len {
            if strict {
                return Err(invalid(format!("invalid Anvil sector entry at slot {i}")));
            }
            offsets[i] = 0;
        }
        if strict && u64::from(start + count) * SECTOR as u64 > len {
            return Err(invalid(format!(
                "invalid Anvil sector allocation at slot {i}: extends past end of file"
            )));
        }
    }
    if strict {
        let mut ordered = offsets;
        ordered.sort_unstable();
        let mut end = 2;
        for offset in ordered.into_iter().filter(|offset| *offset != 0) {
            let start = offset >> 8;
            if start < end {
                return Err(invalid("overlapping Anvil sector entries"));
            }
            end = start + (offset & 255);
        }
    }
    Ok((offsets, timestamps))
}
/// The `len` inline payload bytes at `offset`: `None` when the file ends
/// first (a truncated chunk). The positioned read fills a thread-local
/// scratch, then the result Vec copies only the bytes read: not a zero-filled
/// `vec![0; len]` memset per chunk.
fn read_payload(file: &mut Disk, offset: u64, len: usize) -> io::Result<Option<Vec<u8>>> {
    let mut data = Vec::with_capacity(len);
    let mut scratch = PAYLOAD_READ_SCRATCH.with(|slot| {
        let mut slot = slot.borrow_mut();
        if slot.is_empty() {
            vec![0; READ_CHUNK_BYTES]
        } else {
            std::mem::take(&mut *slot)
        }
    });
    let mut done = 0;
    let mut result = Ok(());
    while done < len {
        let take = (len - done).min(scratch.len());
        match file.read_at(&mut scratch[..take], offset + done as u64) {
            Ok(0) => {
                result = Err(io::ErrorKind::UnexpectedEof.into());
                break;
            }
            Ok(n) => {
                data.extend_from_slice(&scratch[..n]);
                done += n;
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => {
                result = Err(e);
                break;
            }
        }
    }
    if PAYLOAD_READ_SCRATCH.with(|slot| slot.borrow_mut().is_empty()) {
        PAYLOAD_READ_SCRATCH.with(|slot| *slot.borrow_mut() = scratch);
    }
    match result {
        Ok(()) => Ok(Some(data)),
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => Ok(None),
        Err(e) => Err(e),
    }
}
/// `RegionFile.getChunkDataInputStream` for the chunk the header puts at
/// `offset`: a chunk the file cannot deliver is absent (`null`), not an
/// error, so a reader skips it the way vanilla does instead of giving up on
/// the whole region.
fn read_record(
    file: &mut Disk,
    directory: &Path,
    chunk: ChunkPos,
    offset: u32,
    timestamp: u32,
) -> io::Result<Option<ChunkRecord>> {
    if offset == 0 {
        return Ok(None);
    }
    let start = u64::from(offset >> 8) * SECTOR as u64;
    // A distant structure search can read thousands of small records. Read
    // their five-byte header and inline data together, within the allocation.
    // On a short read, retry the ordinary path from the header so we never
    // splice together bytes from two attempts.
    let allocated = (offset & 255) as usize * SECTOR;
    if allocated <= READ_CHUNK_BYTES
        && let Some(record) = PAYLOAD_READ_SCRATCH.with_borrow_mut(|scratch| {
            let buf = scratch.get_mut(..allocated)?;
            let n = file.read_at(buf, start).ok()?;
            let (header, bytes) = buf[..n].split_first_chunk::<5>()?;
            let len = u32::from_be_bytes(header[..4].try_into().unwrap()) as usize;
            if header[4] & 128 != 0 {
                return None; // External stub: use the .mcc checks below.
            }
            Some(ChunkRecord {
                compression: Compression::try_from(header[4]).ok()?,
                compressed: bytes.get(..len.checked_sub(1)?)?.to_vec(),
                timestamp,
            })
        })
    {
        return Ok(Some(record));
    }
    let mut header = [0; 5];
    if file.read_at(&mut header, start)? < header.len() {
        return Ok(None); // "Chunk header is truncated"
    }
    let len = u32::from_be_bytes(header[..4].try_into().unwrap()) as usize;
    if len == 0 {
        return Ok(None); // "Chunk is allocated, but stream is missing"
    }
    if len as u64 + 4 > (u64::from(offset & 255) * SECTOR as u64) {
        return Ok(None); // "Chunk stream is truncated"
    }
    let compression = Compression::try_from(header[4] & 127)?;
    let compressed = if header[4] & 128 != 0 {
        // `createExternalChunkInputStream`: the stub's length says nothing
        // about the stream in the `.mcc`, so a stub that also claims inline
        // data only warns; and a stub whose file is gone is a chunk that is
        // not there (`null`), not a damaged one.
        let path = external_path(directory, chunk);
        match fs::metadata(&path) {
            Ok(meta) if !meta.is_file() => return Ok(None),
            // Refused by its size, before any of it is read into memory.
            Ok(meta) if meta.len() > MAX_COMPRESSED as u64 => {
                return Err(invalid("external chunk compressed limit exceeded"));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
            Ok(_) => {}
        }
        let file = File::open(path)?;
        let mut data = Vec::new();
        file.take((MAX_COMPRESSED + 1) as u64)
            .read_to_end(&mut data)?;
        if data.len() > MAX_COMPRESSED {
            return Err(invalid("external chunk compressed limit exceeded"));
        }
        data
    } else {
        match read_payload(file, start + header.len() as u64, len - 1)? {
            Some(data) => data,
            None => return Ok(None),
        }
    };
    Ok(Some(ChunkRecord {
        compression,
        compressed,
        timestamp,
    }))
}
/// `folder` and its missing ancestors created, one at a time, each one made
/// added to `names` ([`NEW_NAMES`], held from each folder's creation to its
/// entry, so a sibling region that opens a file in it and syncs finds the
/// entry). One another process makes meanwhile is theirs to sync.
fn create_folders(names: &mut BTreeSet<PathBuf>, folder: &Path) -> io::Result<()> {
    let mut missing = Vec::new();
    let mut at = folder;
    while !at.as_os_str().is_empty() {
        match fs::symlink_metadata(at) {
            Ok(meta) if meta.file_type().is_dir() => break,
            Ok(meta) if meta.file_type().is_symlink() && !missing.is_empty() => {
                // The world itself may be a link to a selected folder. Once a child folder has
                // been found, links inside that trusted root are refused by world validation.
                break;
            }
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("{} is a symbolic link", at.display()),
                ));
            }
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::NotADirectory,
                    format!("{} is not a directory", at.display()),
                ));
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                missing.push(at.to_owned());
                match at.parent() {
                    Some(parent) => at = parent,
                    None => break,
                }
            }
            Err(e) => return Err(e),
        }
    }
    for folder in missing.into_iter().rev() {
        match fs::create_dir(&folder) {
            Ok(()) => {
                names.insert(folder);
            }
            Err(e)
                if e.kind() == io::ErrorKind::AlreadyExists
                    && fs::symlink_metadata(&folder)
                        .is_ok_and(|meta| meta.file_type().is_dir()) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}
type BTreeSet<T> = std::collections::BTreeSet<T>;
fn new_names() -> std::sync::MutexGuard<'static, BTreeSet<PathBuf>> {
    NEW_NAMES.lock().unwrap_or_else(|e| e.into_inner())
}
/// The names of `files`, region files in `folder` written without waiting for
/// the disk ([`RegionFile::sync_shared`]), made durable: those in
/// [`NEW_NAMES`] and of the `.mcc` files beside them. Each folder is synced once.
pub fn sync_names(folder: &Path, files: &[PathBuf]) -> io::Result<()> {
    let names: BTreeSet<PathBuf> = {
        let new = new_names();
        (files.iter().flat_map(|file| file.ancestors()))
            .filter(|name| new.contains(*name))
            .map(Path::to_path_buf)
            .collect()
    };
    // In order, so the outermost first.
    let mut folders: BTreeSet<&Path> = names.iter().filter_map(|name| name.parent()).collect();
    folders.insert(folder);
    for folder in folders {
        crate::fs_sync::sync_dir(folder)?;
    }
    let mut new = new_names();
    for name in &names {
        new.remove(name);
    }
    Ok(())
}
fn remove_if_exists(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

impl RegionFile {
    /// Forget pending headers for a closed dimension whose region directories have been replaced.
    /// The caller must hold the world's session lock and exclude in-process opens.
    pub fn forget_replaced_headers(dimension: &Path) {
        uncommitted().retain(|file, _| {
            let Some(folder) = file.parent() else {
                return true;
            };
            if !matches!(
                folder.file_name().and_then(|name| name.to_str()),
                Some("region" | "entities" | "poi")
            ) {
                return true;
            }
            let Some(root) = folder.parent() else {
                return true;
            };
            let root = if root.as_os_str().is_empty() {
                Path::new(".")
            } else {
                root
            };
            root != dimension && !root.canonicalize().is_ok_and(|root| root == dimension)
        });
    }

    pub fn position(&self) -> ChunkPos {
        self.position
    }
    /// The chunks this handle holds, readable while the handle is in use.
    pub fn held_chunks(&self) -> Arc<HeldChunks> {
        Arc::clone(&self.held)
    }
    pub fn open(path: impl AsRef<Path>) -> io::Result<Self> {
        let path = path.as_ref().to_owned();
        let file = File::open(&path)?;
        Self::from_file(path, Disk::File(Arc::new(file)), false)
    }

    /// Open an offline source without silently dropping damaged header entries.
    pub fn open_strict(path: impl AsRef<Path>) -> io::Result<Self> {
        let path = path.as_ref().to_owned();
        let mut file = File::open(&path)?;
        let header = read_header_with(&mut file, true)?;
        Self::from_header(path, Disk::File(Arc::new(file)), false, header)
    }

    /// Open for reading and in-place writes (`write`, `clear`, made durable
    /// by `sync`), creating an empty region with `create`, and the folders
    /// it goes in that are missing. The first `sync` of a region in them
    /// makes the names of the file and of those folders durable
    /// ([`NEW_NAMES`]).
    pub fn open_writable(path: impl AsRef<Path>, create: bool) -> io::Result<Self> {
        let path = path.as_ref().to_owned();
        let mut options = OpenOptions::new();
        options.read(true).write(true);
        let file = if create {
            position_from_path(&path)?;
            let mut names = new_names();
            create_folders(&mut names, path.parent().unwrap_or(Path::new("")))?;
            match options.clone().create_new(true).open(&path) {
                Ok(file) => {
                    names.insert(path.clone());
                    // Not the file a closed handle left a header for.
                    uncommitted().remove(&path);
                    file
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                    horizon_core::no_follow::open(&options, &path)?
                }
                Err(e) => return Err(e),
            }
        } else {
            // Chunks are written in place: a region file that is a link is refused, never
            // written where it points.
            horizon_core::no_follow::open(&options, &path)?
        };
        Self::from_file(path, Disk::File(Arc::new(file)), true)
    }

    fn from_file(path: PathBuf, mut file: Disk, writable: bool) -> io::Result<Self> {
        let header = read_header(&mut file)?;
        Self::from_header(path, file, writable, header)
    }

    fn from_header(
        path: PathBuf,
        file: Disk,
        writable: bool,
        (offsets, timestamps): ([u32; 1024], [u32; 1024]),
    ) -> io::Result<Self> {
        let position = position_from_path(&path)?;
        let mut region = Self {
            file,
            path,
            position,
            offsets,
            timestamps,
            held: Arc::default(),
            used: Vec::new(),
            first_free: 0,
            header_staged: false,
            sectors_written: false,
            externals_written: false,
            durable: offsets,
            durable_timestamps: timestamps,
            commit_unfinished: None,
            syncing: false,
            inherited_commit: false,
            writable,
            pending_free: Vec::new(),
            overlaps: false,
            pending_removals: Vec::new(),
            without_external: [0; 16],
            removals_tried: 0,
        };
        region.mark_used();
        let left = uncommitted().get(&region.path).cloned();
        if let Some(header) = left {
            // A commit a closed handle left unfinished: its whole header
            // stands in for the one read, which may be torn. A writable
            // handle stages it, and the next write or clear writes and syncs
            // it before it allocates a sector; a read-only one only reads
            // through it.
            (region.offsets, region.timestamps) = *header;
            region.mark_used();
            if writable {
                region.header_staged = true;
                region.commit_unfinished = Some(Commit::Sync);
                region.inherited_commit = true;
            }
        }
        region.held.set_all(&region.offsets);
        Ok(region)
    }

    /// The sectors in use as `offsets` places them, and the header's two.
    fn mark_used(&mut self) {
        self.used.clear();
        self.first_free = 0;
        self.force(0, 2);
        let mut named = 2;
        for offset in self.offsets.into_iter().filter(|&o| o != 0) {
            self.force((offset >> 8) as usize, (offset & 255) as usize);
            named += (offset & 255) as usize;
        }
        self.overlaps = self.used.iter().filter(|&&used| used).count() < named;
        self.first_free = self
            .used
            .iter()
            .position(|&u| !u)
            .unwrap_or(self.used.len());
    }

    /// `RegionBitmap.force`.
    fn force(&mut self, start: usize, count: usize) {
        if self.used.len() < start + count {
            self.used.resize(start + count, false);
        }
        self.used[start..start + count].fill(true);
        if self.first_free >= start && self.first_free < start + count {
            self.first_free = self.used[start + count..]
                .iter()
                .position(|&u| !u)
                .map_or(self.used.len(), |i| start + count + i);
        }
    }
    /// `RegionBitmap.free`.
    fn free(&mut self, start: usize, count: usize) {
        let end = (start + count).min(self.used.len());
        if start < end {
            self.used[start..end].fill(false);
            self.first_free = self.first_free.min(start);
        }
    }
    /// `RegionBitmap.allocate`: the first run of free sectors long enough
    /// (the end of the file is free).
    fn allocate(&mut self, count: usize) -> usize {
        let mut current = self.first_free;
        loop {
            let start = (current..self.used.len())
                .find(|&s| !self.used[s])
                .unwrap_or(self.used.len());
            let end = (start..self.used.len()).find(|&s| self.used[s]);
            if end.is_none_or(|end| end - start >= count) {
                self.force(start, count);
                return start;
            }
            current = end.unwrap_or(start);
        }
    }

    /// `RegionFile.write`: the chunk goes to the first free run of sectors
    /// that holds it (an oversized one, 256 sectors or more, to its external
    /// `c.X.Z.mcc` file with a one-sector stub), the header points to it,
    /// and only then are its old sectors freed. The other chunks stay where
    /// they are. A chunk's last sector is padded with zeros.
    ///
    /// The sectors are written now and the header in memory points to them,
    /// so this handle reads the new chunk at once; the file's header follows
    /// at the next [`sync`](Self::sync) (or when the handle is dropped),
    /// which frees the old sectors.
    ///
    /// An oversized chunk whose stub in the file's header names another
    /// codec is stored in that codec: its `.mcc` is replaced now, and a
    /// power cut before the next `sync` pairs the new bytes with the old
    /// stub. The new stub is written before the `.mcc` is replaced, so a
    /// write that fails leaves the chunk as it was.
    pub fn write(&mut self, chunk: ChunkPos, record: &ChunkRecord) -> io::Result<()> {
        let i = slot(self.position, chunk)?;
        if record.compressed.len() > MAX_COMPRESSED {
            return Err(invalid("compressed chunk limit exceeded"));
        }
        self.finish_commit()?;
        let oversized =
            |record: &ChunkRecord| (record.compressed.len() + 5).div_ceil(SECTOR) >= 256;
        let durable_codec = if oversized(record) {
            self.durable_external_codec(i)?
        } else {
            None
        };
        let converted;
        let record = match durable_codec {
            Some(codec) if codec != record.compression => {
                let bytes = record
                    .compression
                    .decode(&record.compressed, Limits::chunks().max_bytes)?;
                converted = ChunkRecord {
                    compression: codec,
                    compressed: codec.encode(&bytes)?,
                    timestamp: record.timestamp,
                };
                if converted.compressed.len() > MAX_COMPRESSED {
                    return Err(invalid("compressed chunk limit exceeded"));
                }
                &converted
            }
            _ => record,
        };
        let required = (record.compressed.len() + 5).div_ceil(SECTOR);
        let external = required >= 256;
        let sectors = if external { 1 } else { required };
        let start = self.allocate(sectors);
        if start + sectors > 0x100_0000 {
            self.free(start, sectors);
            return Err(invalid("region sector address limit exceeded"));
        }
        // Only an external chunk needs paths; an inline write streams the
        // record straight to its sectors instead of holding a whole padded
        // copy of it.
        let mut temporary: Option<PathBuf> = None;
        if external {
            // A link at the temporary's name is replaced, never written through; the rename
            // then replaces a link at the `.mcc`'s own name.
            // The region's sync only covers the stub, not this external payload: synced here.
            let directory = self.path.parent().unwrap_or(Path::new(".")).to_owned();
            let path = directory.join(format!(".c.{}.{}.mcc.tmp", chunk.x, chunk.z));
            if let Err(e) = horizon_core::no_follow::write(&path, &record.compressed, true) {
                let _ = fs::remove_file(&path);
                self.free(start, sectors);
                return Err(e);
            }
            temporary = Some(path);
            self.without_external[i / 64] &= !(1u64 << (i % 64));
        }
        // The sectors first, then the `.mcc`: until the rename the chunk's
        // stub in memory still names the `.mcc` it had, so a step that fails
        // leaves the two matched. Payload streams to the file in fixed pieces
        // (length+codec head, the compressed bytes, zero pad under one sector)
        // instead of one sectors-sized Vec copy.
        let written = (|| {
            self.file.seek(SeekFrom::Start((start * SECTOR) as u64))?;
            let mut head = [0u8; 5];
            if external {
                head[..4].copy_from_slice(&1u32.to_be_bytes());
                head[4] = record.compression as u8 | 128;
                self.file.write_all(&head)?;
                self.file.write_all(&ZERO_PAD[..SECTOR - 5])?;
            } else {
                head[..4].copy_from_slice(&(record.compressed.len() as u32 + 1).to_be_bytes());
                head[4] = record.compression as u8;
                self.file.write_all(&head)?;
                self.file.write_all(&record.compressed)?;
                let pad = sectors * SECTOR - (5 + record.compressed.len());
                self.file.write_all(&ZERO_PAD[..pad])?;
            }
            if let Some(path) = &temporary {
                let directory = self.path.parent().unwrap_or(Path::new(".")).to_owned();
                let external_file = external_path(&directory, chunk);
                fs::rename(path, &external_file)
            } else {
                Ok(())
            }
        })();
        if let Err(e) = written {
            if let Some(path) = &temporary {
                let _ = fs::remove_file(path);
            }
            self.free(start, sectors);
            return Err(e);
        }
        self.sectors_written = true;
        if external {
            // The `.mcc` just written is this chunk's: the one an earlier
            // write or clear left to remove is gone already, replaced.
            self.pending_removals.retain(|&s| s != i);
            self.externals_written = true;
        } else if !self.pending_removals.contains(&i) {
            self.pending_removals.push(i);
        }
        let old = self.offsets[i];
        self.offsets[i] = (start as u32) << 8 | sectors as u32;
        self.held.set(i, true);
        self.timestamps[i] = record.timestamp;
        self.stage_old_sectors(old);
        Ok(())
    }

    /// `RegionFile.clear`: the chunk is gone; `timestamp` marks when.
    /// Returns whether the region held it. As with `write`, the file's header
    /// follows at the next `sync`, which frees the sectors and removes the
    /// chunk's `.mcc`.
    pub fn clear(&mut self, chunk: ChunkPos, timestamp: u32) -> io::Result<bool> {
        let i = slot(self.position, chunk)?;
        let old = self.offsets[i];
        if old == 0 {
            return Ok(false);
        }
        self.finish_commit()?;
        self.offsets[i] = 0;
        self.timestamps[i] = timestamp;
        if !self.pending_removals.contains(&i) {
            self.pending_removals.push(i);
        }
        self.stage_old_sectors(old);
        Ok(true)
    }

    /// The codec the stub of chunk `i` names, when the header in the file
    /// points to an external stub. Its sectors stay taken until a new header
    /// is written, so the stub is still there to read.
    fn durable_external_codec(&mut self, i: usize) -> io::Result<Option<Compression>> {
        let offset = self.durable[i];
        if offset == 0 {
            return Ok(None);
        }
        self.file
            .seek(SeekFrom::Start(u64::from(offset >> 8) * SECTOR as u64))?;
        let mut header = [0; 5];
        if self.file.read(&mut header)? < header.len() || header[4] & 128 == 0 {
            return Ok(None);
        }
        Ok(Compression::try_from(header[4] & 127).ok())
    }

    /// The header in memory changed; the sectors at `old` stay taken until
    /// the file's header no longer points to them (`sync`).
    fn stage_old_sectors(&mut self, old: u32) {
        self.header_staged = true;
        if old != 0 {
            self.pending_free
                .push(((old >> 8) as usize, (old & 255) as usize));
        }
    }

    /// Make the writes and clears since the last `sync` durable, in an order
    /// that leaves every chunk the file's header names readable whatever a
    /// power cut keeps of what was not synced: the chunks' new sectors (and
    /// the folder their new `.mcc` files were renamed into) reach the disk,
    /// then the header that points to them; only once that header is on the
    /// disk are the old sectors free for the next write and the `.mcc` files
    /// no chunk uses any more removed.
    ///
    /// Vanilla gets this order by opening the file `DSYNC`: every chunk
    /// write and header write is on the disk before the next starts. Here a
    /// batch of writes costs two syncs (one when it only clears) and one
    /// header write.
    ///
    /// A file `open_writable` created, and the folders it made for it, have
    /// their names synced too ([`NEW_NAMES`]), so they are as durable as the
    /// chunks. Sectors that could not be synced drop the batch
    /// ([`discard_staged`](Self::discard_staged)) rather than being synced
    /// again.
    pub fn sync(&mut self) -> io::Result<()> {
        Self::commit(self, true, |region| {
            let synced = region.file.sync_data();
            (region, synced)
        })
    }

    /// [`sync`](Self::sync) for a region that other threads read: it is
    /// locked while the file or the header in memory changes, but not while
    /// the disk works. That takes milliseconds on an SSD and tens of them on
    /// a hard disk, twice a batch, and every chunk about to be generated asks
    /// its region first whether it was saved.
    ///
    /// A reader that comes in between finds the chunks just written, as it
    /// would after the sync. If the disk then refuses their sectors, the
    /// region drops them and answers with the last ones it has on the disk
    /// again; if it refuses only the header, they stay. Either way whoever
    /// wrote them keeps them until a sync succeeds, and answers with them
    /// first (`SaveDir`'s pending records). For the region's one writer only:
    /// a write, clear or sync by anyone else fails until this returns
    /// (`syncing`).
    ///
    /// Without `durable` the steps are the same, but nothing waits for the
    /// disk: the caller syncs the file and its names ([`sync_names`]) later.
    pub fn sync_shared(region: &Mutex<Self>, durable: bool) -> io::Result<()> {
        let lock = || region.lock().unwrap_or_else(PoisonError::into_inner);
        Self::commit(lock(), durable, |mut held| {
            if !durable {
                return (held, Ok(()));
            }
            held.syncing = true;
            let file = held.file.share();
            drop(held);
            let synced = file.sync_data();
            let mut held = lock();
            held.syncing = false;
            (held, synced)
        })
    }

    /// The steps of a sync. `sync_data` puts what the file was given so far
    /// on the disk; it may let go of the region meanwhile. Without `durable`
    /// the folder is not synced either: some file systems (ext4) then write
    /// all they hold back, and a new region would wait seconds for that.
    fn commit<R: DerefMut<Target = Self>>(
        mut region: R,
        durable: bool,
        sync_data: impl Fn(R) -> (R, io::Result<()>),
    ) -> io::Result<()> {
        region.check_not_syncing()?;
        let mut synced;
        if !region.header_staged {
            (region, synced) = sync_data(region);
            synced?;
            region.sectors_written = false;
            region.sync_folder(durable)?;
            return region.remove_unused_externals();
        }
        if region.sectors_written {
            (region, synced) = sync_data(region);
            if let Err(e) = synced {
                // A retried sync could report written pages the kernel
                // dropped after this failure as on the disk, and the header
                // would then name sectors that are not there.
                if region.commit_unfinished.is_none() {
                    region.discard_staged();
                }
                return Err(e);
            }
            region.sectors_written = false;
        }
        region.sync_folder(durable)?;
        region.commit_unfinished = Some(Commit::Sync);
        region.write_header()?;
        (region, synced) = sync_data(region);
        synced?;
        region.header_written();
        region.remove_unused_externals()
    }

    fn check_not_syncing(&self) -> io::Result<()> {
        if self.syncing {
            return Err(io::Error::other("the region is being synced"));
        }
        Ok(())
    }

    /// The writes and clears that are staged dropped, for a caller that
    /// wants all of them or none. A header commit that began stays.
    pub fn discard(&mut self) {
        if self.commit_unfinished.is_none() {
            self.discard_staged();
        }
    }

    /// The writes and clears since the last commit dropped, after their
    /// sectors could not be synced: the header in memory is the last one
    /// written to the file again (kept in memory, so this can't fail
    /// halfway), the sectors they took are free, and only the `.mcc` files
    /// that header doesn't name stay queued for removal (one whose stub
    /// can't be read stays). The caller still has the chunks and writes
    /// them again.
    fn discard_staged(&mut self) {
        let staged = self.offsets;
        self.offsets = self.durable;
        self.held.set_all(&self.offsets);
        self.timestamps = self.durable_timestamps;
        self.mark_used();
        self.pending_free.clear();
        self.header_staged = false;
        self.sectors_written = false;
        let mut slots = std::mem::take(&mut self.pending_removals);
        let changed: Vec<usize> = (0..1024)
            .filter(|&i| staged[i] != self.durable[i] && !slots.contains(&i))
            .collect();
        slots.extend(changed);
        for i in slots {
            if !self.stub_may_be_external(self.durable[i]) {
                self.pending_removals.push(i);
            }
        }
    }

    /// Whether the record at `offset` may be an external chunk's stub: yes
    /// unless all five bytes of its record header read back and say inline.
    fn stub_may_be_external(&mut self, offset: u32) -> bool {
        if offset == 0 {
            return false;
        }
        let mut header = [0; 5];
        let read = self
            .file
            .seek(SeekFrom::Start(u64::from(offset >> 8) * SECTOR as u64))
            .and_then(|_| self.file.read_exact(&mut header));
        read.is_err() || header[4] & 128 != 0
    }

    /// Whether writes or clears are staged that no `sync` or `flush` has
    /// put in the file yet, a failed one included.
    pub fn has_staged_changes(&self) -> bool {
        self.header_staged
    }

    /// Whether anything is left for the next `sync`, after one that failed: a
    /// header, sectors or `.mcc` names not on the disk yet, or old `.mcc`
    /// files to remove. Another handle on the file would not know.
    pub fn needs_sync(&self) -> bool {
        self.header_staged
            || self.sectors_written
            || self.externals_written
            || self.commit_unfinished.is_some()
            || !self.pending_removals.is_empty()
    }

    /// A header commit that failed partway finished the way it started,
    /// before the header in memory changes again.
    fn finish_commit(&mut self) -> io::Result<()> {
        self.check_not_syncing()?;
        match self.commit_unfinished {
            Some(Commit::Sync) => self.sync(),
            Some(Commit::Flush) => self.flush(),
            None => Ok(()),
        }
    }

    /// The parent of each name in [`NEW_NAMES`] that the file is or is in,
    /// outermost first; and the file's folder, if a `.mcc` was renamed into
    /// it since it last was synced. Without `durable`, left to [`sync_names`].
    fn sync_folder(&mut self, durable: bool) -> io::Result<()> {
        if !durable {
            // Nor does the file stay open for its `.mcc` names: any handle's next sync finds this.
            if std::mem::take(&mut self.externals_written) {
                new_names().insert(self.path.clone());
            }
            return Ok(());
        }
        // The file and its folders, outermost first: only these are looked
        // up, however many names other regions left.
        let mut unsynced: Vec<PathBuf> = {
            let names = new_names();
            self.path
                .ancestors()
                .filter(|a| names.contains(*a))
                .map(Path::to_path_buf)
                .collect()
        };
        unsynced.reverse();
        let named = unsynced.last() == Some(&self.path);
        for name in unsynced {
            crate::fs_sync::sync_dir(name.parent().unwrap_or(Path::new("")))?;
            new_names().remove(&name);
        }
        if self.externals_written && !named {
            crate::fs_sync::sync_dir(self.path.parent().unwrap_or(Path::new(".")))?;
        }
        self.externals_written = false;
        Ok(())
    }

    /// For a file that is only a cache: the staged header goes to the file
    /// now, without waiting for the disk, and the old sectors are free at
    /// once. The writes survive the process ending, but a power cut may lose
    /// the chunks written since the last `sync` or read them as another
    /// chunk's bytes. Whatever must survive a power cut uses `sync`.
    pub fn flush(&mut self) -> io::Result<()> {
        self.check_not_syncing()?;
        if self.header_staged {
            self.commit_unfinished = Some(Commit::Flush);
            self.write_header()?;
            self.header_written();
        }
        self.remove_unused_externals()
    }

    /// The header in memory is the file's now: the old sectors are free.
    fn header_written(&mut self) {
        if std::mem::take(&mut self.inherited_commit) {
            uncommitted().remove(&self.path);
        }
        self.commit_unfinished = None;
        self.header_staged = false;
        self.durable = self.offsets;
        self.held.set_all(&self.offsets);
        self.durable_timestamps = self.timestamps;
        let old = std::mem::take(&mut self.pending_free);
        if self.overlaps {
            // An old sector may be another chunk's too: it stays that one's.
            self.mark_used();
            return;
        }
        for (start, count) in old {
            self.free(start, count);
        }
    }

    /// The `.mcc` files that no chunk the file's header names uses any more
    /// removed. One that can't be removed stays queued, with those after it,
    /// for the next `sync` or `flush` to retry.
    ///
    /// Vanilla tries the removal at every inline write, as the last stub can't
    /// tell: a crash between a `.mcc`'s rename and the header, or between the
    /// header and the removal, leaves a file no stub names. So the folder is
    /// asked: once it is listed, a slot with no file there needs no removal
    /// until this handle writes one.
    fn remove_unused_externals(&mut self) -> io::Result<()> {
        let directory = self.path.parent().unwrap_or(Path::new(".")).to_owned();
        while let Some(&i) = self.pending_removals.first() {
            let (word, bit) = (i / 64, 1u64 << (i % 64));
            if self.without_external[word] & bit == 0
                && self.removals_tried == REMOVALS_BEFORE_LISTING
                && let Ok(absent) = slots_without_external(&directory, self.position)
            {
                self.without_external = absent;
                self.removals_tried += 1;
            }
            if self.without_external[word] & bit == 0 {
                self.removals_tried = self.removals_tried.saturating_add(1);
                remove_if_exists(&external_path(&directory, position(self.position, i)))?;
                self.without_external[word] |= bit;
            }
            self.pending_removals.remove(0);
        }
        Ok(())
    }

    /// `RegionFile.writeHeader`: both header sectors from memory, so the
    /// entries dropped as invalid when the file was opened are zero on disk too.
    fn write_header(&mut self) -> io::Result<()> {
        write_region_header(&mut self.file, &self.offsets, &self.timestamps)
    }

    /// The header timestamp of `chunk` (seconds since the Unix epoch), `None` for a chunk the
    /// file does not hold or one that is not in this region.
    pub fn timestamp(&self, chunk: ChunkPos) -> Option<u32> {
        let i = slot(self.position, chunk).ok()?;
        (self.offsets[i] != 0).then_some(self.timestamps[i])
    }

    pub fn chunks(&self) -> impl Iterator<Item = (ChunkPos, u32)> + '_ {
        self.offsets
            .iter()
            .enumerate()
            .filter(|(_, value)| **value != 0)
            .map(|(i, _)| (position(self.position, i), self.timestamps[i]))
    }

    /// The chunk's record, `None` for a chunk the file does not hold or cannot
    /// deliver (`read_record`).
    pub fn read(&mut self, chunk: ChunkPos) -> io::Result<Option<ChunkRecord>> {
        let i = slot(self.position, chunk)?;
        let directory = self.path.parent().unwrap_or(Path::new("."));
        read_record(
            &mut self.file,
            directory,
            chunk,
            self.offsets[i],
            self.timestamps[i],
        )
    }

    /// What the file has of a chunk that does not read: its sectors as far as
    /// the file goes, or for an external chunk the stub's five bytes and its
    /// `.mcc`. Empty when nothing is there, or only a stub whose `.mcc` is
    /// gone. An error for a `.mcc` past the reader's limit, and for one beside
    /// anything but a whole stub: damage may have changed the flag, and a write
    /// would remove a `.mcc` that has all of the chunk.
    pub fn stored_bytes(&mut self, chunk: ChunkPos) -> io::Result<Vec<u8>> {
        let offset = self.offsets[slot(self.position, chunk)?];
        if offset == 0 {
            return Ok(Vec::new());
        }
        let sectors = u64::from(offset & 255).max(1);
        self.file
            .seek(SeekFrom::Start(u64::from(offset >> 8) * SECTOR as u64))?;
        let mut bytes = Vec::new();
        Read::by_ref(&mut self.file)
            .take(sectors * SECTOR as u64)
            .read_to_end(&mut bytes)?;
        let external = external_path(self.path.parent().unwrap_or(Path::new(".")), chunk);
        let flagged = bytes.get(4).is_some_and(|codec| codec & 128 != 0);
        match fs::metadata(&external) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                if flagged && bytes.iter().skip(5).all(|byte| *byte == 0) {
                    bytes.clear();
                }
            }
            Err(e) => return Err(e),
            Ok(meta) if !meta.is_file() => {
                return Err(invalid(format!("{} is not a file", external.display())));
            }
            // A stub is a length of 1 and the flag, here and in vanilla.
            Ok(_) if !flagged || bytes[..4] != [0, 0, 0, 1] => {
                return Err(invalid(format!(
                    "either the record or {} has the chunk's data",
                    external.display()
                )));
            }
            Ok(meta) if meta.len() > MAX_COMPRESSED as u64 => {
                return Err(invalid("external chunk compressed limit exceeded"));
            }
            Ok(_) => {
                bytes.truncate(5);
                let limit = MAX_COMPRESSED + 1;
                let file = File::open(external)?;
                if file.take(limit as u64).read_to_end(&mut bytes)? == limit {
                    return Err(invalid("external chunk compressed limit exceeded"));
                }
            }
        }
        Ok(bytes)
    }

    pub fn read_nbt(&mut self, chunk: ChunkPos) -> io::Result<Option<NamedTag>> {
        self.read(chunk)?
            .map(|record| record.nbt(Limits::chunks()))
            .transpose()
    }

    /// The chunk as [`read`](Self::read) would give it with its `c.X.Z.mcc`
    /// taken from `directory`: `None` unless its stub marks it as stored in
    /// that file (and that file is there).
    pub fn read_external_from(
        &mut self,
        chunk: ChunkPos,
        directory: &Path,
    ) -> io::Result<Option<ChunkRecord>> {
        if !self.is_external(chunk)? {
            return Ok(None);
        }
        let i = slot(self.position, chunk)?;
        read_record(
            &mut self.file,
            directory,
            chunk,
            self.offsets[i],
            self.timestamps[i],
        )
    }

    /// Whether the chunk's stub marks it as stored in its own `c.X.Z.mcc`.
    pub fn is_external(&mut self, chunk: ChunkPos) -> io::Result<bool> {
        let offset = self.offsets[slot(self.position, chunk)?];
        self.stub_is_external(offset)
    }
    /// Whether the record at `offset` is a stub of an external chunk.
    fn stub_is_external(&mut self, offset: u32) -> io::Result<bool> {
        if offset == 0 {
            return Ok(false);
        }
        let mut header = [0; 5];
        let start = u64::from(offset >> 8) * SECTOR as u64;
        Ok(self.file.read_at(&mut header, start)? == header.len() && header[4] & 128 != 0)
    }

    /// The `c.X.Z.mcc` files this region's oversized chunks are stored in
    /// (`createExternalChunkPath`): one per chunk whose stub marks it as
    /// external ([`is_external`](Self::is_external)), in the folder this
    /// region was opened from. Empty when none of its chunks is oversized.
    pub fn external_payloads(&mut self) -> io::Result<Vec<PathBuf>> {
        let directory = self.path.parent().unwrap_or(Path::new(".")).to_owned();
        let positions: Vec<ChunkPos> = self.chunks().map(|(pos, _)| pos).collect();
        let mut out = Vec::new();
        for pos in positions {
            if self.is_external(pos)? {
                out.push(external_path(&directory, pos));
            }
        }
        Ok(out)
    }

    /// Export all chunks, preserving untouched compressed bytes and timestamps.
    /// Overrides are keyed by chunk position; None deletes a chunk in the export.
    pub fn export(
        &mut self,
        destination: impl AsRef<Path>,
        changes: &[(ChunkPos, Option<ChunkRecord>)],
    ) -> io::Result<()> {
        let destination = destination.as_ref();
        if position_from_path(destination)? != self.position {
            return Err(invalid("export region coordinates differ"));
        }
        let mut replacements = BTreeChanges::new();
        for (chunk, record) in changes {
            let i = slot(self.position, *chunk)?;
            if replacements.insert(i, record.as_ref()).is_some() {
                return Err(invalid("duplicate chunk override"));
            }
        }
        let mut writer = RegionWriter::create(destination)?;
        for i in 0..1024 {
            let chunk = position(self.position, i);
            if let Some(record) = replacements.get(&i) {
                if let Some(record) = record {
                    writer.write(chunk, record)?;
                }
            } else if let Some(record) = self.read(chunk)? {
                writer.write(chunk, &record)?;
            }
        }
        writer.finish()
    }
}
impl Drop for RegionFile {
    /// A handle closed with writes not yet synced makes them durable as
    /// `sync` does, so the file's header names them for the next reader;
    /// one with only `.mcc` removals left over retries them. An error here
    /// has no caller to go to; a writer that must know syncs. A header
    /// written but not made durable is left to the next handle on the file
    /// ([`UNCOMMITTED`]).
    fn drop(&mut self) {
        if self.header_staged {
            if self.sync().is_err()
                && self.writable
                && matches!(self.commit_unfinished, Some(Commit::Sync))
            {
                uncommitted().insert(self.path.clone(), Box::new((self.offsets, self.timestamps)));
            }
        } else if !self.pending_removals.is_empty() {
            let _ = self.remove_unused_externals();
        }
    }
}
type BTreeChanges<'a> = std::collections::BTreeMap<usize, Option<&'a ChunkRecord>>;

/// A region file's header kept without the file open: which chunks the file
/// holds and where, as of when it was read. For a reader of many chunks that
/// must not keep every file open (far terrain: a region file for each 32
/// chunks of the view), so that the header is read once and not once a chunk.
///
/// It goes stale when the file is written: `RegionFile::write` moves the
/// chunk, and its `sync` frees the old sectors for the next chunk written.
/// Whoever keeps a header must know when that happens.
pub struct RegionHeader {
    path: PathBuf,
    position: ChunkPos,
    offsets: [u32; 1024],
    timestamps: [u32; 1024],
}
impl RegionHeader {
    pub fn read(path: impl AsRef<Path>) -> io::Result<Self> {
        let path = path.as_ref().to_owned();
        let position = position_from_path(&path)?;
        let (offsets, timestamps) = read_header(&mut File::open(&path)?)?;
        Ok(Self {
            path,
            position,
            offsets,
            timestamps,
        })
    }
    /// When the chunk's record was written (seconds since 1970), None for a
    /// chunk the file doesn't hold.
    pub fn timestamp(&self, chunk: ChunkPos) -> Option<u32> {
        let i = slot(self.position, chunk).ok()?;
        (self.offsets[i] != 0).then_some(self.timestamps[i])
    }
    /// `RegionFile::read` at the place this header gives the chunk, with the
    /// file opened for this one record.
    pub fn read_chunk(&self, chunk: ChunkPos) -> io::Result<Option<ChunkRecord>> {
        let i = slot(self.position, chunk)?;
        if self.offsets[i] == 0 {
            return Ok(None);
        }
        let directory = self.path.parent().unwrap_or(Path::new("."));
        read_record(
            &mut Disk::File(Arc::new(File::open(&self.path)?)),
            directory,
            chunk,
            self.offsets[i],
            self.timestamps[i],
        )
    }
}

static NEXT_TEMP: AtomicU32 = AtomicU32::new(0);

/// Writes a complete new region to a temporary sibling, then publishes it with
/// an atomic, non-overwriting hard link. Drop rolls back unpublished files.
pub struct RegionWriter {
    file: File,
    temporary: PathBuf,
    destination: PathBuf,
    position: ChunkPos,
    offsets: [u32; 1024],
    timestamps: [u32; 1024],
    next_sector: u32,
    externals: Vec<PathBuf>,
    committed: bool,
    failed: bool,
}
impl RegionWriter {
    pub fn create(destination: impl AsRef<Path>) -> io::Result<Self> {
        let destination = destination.as_ref().to_owned();
        let position = position_from_path(&destination)?;
        if destination.try_exists()? {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "destination region already exists",
            ));
        }
        let parent = destination
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        fs::create_dir_all(parent)?;
        let (temporary, file) = loop {
            let path = parent.join(format!(
                ".horizon-{}-{}.tmp",
                std::process::id(),
                NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
            ));
            match OpenOptions::new()
                .read(true)
                .write(true)
                .create_new(true)
                .open(&path)
            {
                Ok(file) => break (path, file),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        };
        let mut writer = Self {
            file,
            temporary,
            destination,
            position,
            offsets: [0; 1024],
            timestamps: [0; 1024],
            next_sector: 2,
            externals: Vec::new(),
            committed: false,
            failed: false,
        };
        writer.file.write_all(&[0; HEADER])?;
        Ok(writer)
    }

    pub fn write(&mut self, chunk: ChunkPos, record: &ChunkRecord) -> io::Result<()> {
        if self.failed {
            return Err(invalid("region writer failed previously"));
        }
        let result = self.write_record(chunk, record);
        if result.is_err() {
            self.failed = true;
        }
        result
    }

    fn write_record(&mut self, chunk: ChunkPos, record: &ChunkRecord) -> io::Result<()> {
        let i = slot(self.position, chunk)?;
        if self.offsets[i] != 0 {
            return Err(invalid("chunk already written"));
        }
        if record.compressed.len() > MAX_COMPRESSED {
            return Err(invalid("compressed chunk limit exceeded"));
        }
        let required = (record.compressed.len() + 5).div_ceil(SECTOR);
        let external = required >= 256;
        let sectors = if external { 1 } else { required as u32 };
        if self.next_sector + sectors > 0x100_0000 {
            return Err(invalid("region sector address limit exceeded"));
        }
        if external {
            let path = external_path(self.destination.parent().unwrap_or(Path::new(".")), chunk);
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)?;
            self.externals.push(path);
            file.write_all(&record.compressed)?;
            file.sync_all()?;
        }
        self.file
            .seek(SeekFrom::Start(u64::from(self.next_sector) * SECTOR as u64))?;
        let len = if external {
            1
        } else {
            record.compressed.len() as u32 + 1
        };
        let [a, b, c, d] = len.to_be_bytes();
        let compression = record.compression as u8 | if external { 128 } else { 0 };
        self.file.write_all(&[a, b, c, d, compression])?;
        if !external {
            self.file.write_all(&record.compressed)?;
        }
        self.offsets[i] = self.next_sector << 8 | sectors;
        self.timestamps[i] = record.timestamp;
        self.next_sector += sectors;
        Ok(())
    }

    /// The `c.X.Z.mcc` files written so far beside the destination, one per
    /// oversized chunk.
    pub fn external_files(&self) -> &[PathBuf] {
        &self.externals
    }

    pub fn finish(mut self) -> io::Result<()> {
        if self.failed {
            return Err(invalid("cannot publish a failed region writer"));
        }
        self.file
            .set_len(u64::from(self.next_sector) * SECTOR as u64)?;
        write_region_header(&mut self.file, &self.offsets, &self.timestamps)?;
        self.file.sync_all()?;
        // Hard-link publication fails atomically if another writer won the name.
        fs::hard_link(&self.temporary, &self.destination)?;
        self.committed = true;
        Ok(())
    }
}
impl Drop for RegionWriter {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.temporary);
        if !self.committed {
            for path in &self.externals {
                let _ = fs::remove_file(path);
            }
        }
    }
}

#[cfg(test)]
mod tests;
