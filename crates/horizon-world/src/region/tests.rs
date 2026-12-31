use super::*;
use horizon_core::nbt::Tag;
use std::rc::Rc;

/// The pre-hint allocator: first fit from sector 0. The hint must keep
/// producing exactly its placements.
fn naive_first_fit(used: &[bool], count: usize) -> usize {
    let mut current = 0;
    loop {
        let start = (current..used.len())
            .find(|&s| !used[s])
            .unwrap_or(used.len());
        let end = (start..used.len()).find(|&s| used[s]);
        if end.is_none_or(|end| end - start >= count) {
            return start;
        }
        current = end.unwrap_or(start);
    }
}

#[test]
fn allocation_matches_first_fit_from_zero() {
    let dir = scratch_folder();
    let path = dir.join("r.0.0.mca");
    let mut region = RegionFile::open_writable(&path, true).unwrap();

    let mut seed = 0x1234_5678u64;
    let mut next = move || {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (seed >> 33) as usize
    };
    for op in 0..120 {
        let slot = next() % 1024;
        let size = match next() % 4 {
            0 => 1, // external: one stub sector
            _ => 2,
        };
        let pos = position(region.position, slot);
        if next() % 5 == 0 {
            assert!(region.clear(pos, op as u32).is_ok());
        } else {
            let record = ChunkRecord {
                compression: Compression::None,
                compressed: vec![0; size * SECTOR - 5],
                timestamp: op as u32,
            };
            assert!(region.write(pos, &record).is_ok());
        }
        // The old sectors are free once the header is synced.
        region.sync().unwrap();
        // The naive bitmap from what the region placed, under the old rule.
        let mut naive = vec![false; region.used.len()];
        naive[0..2].fill(true);
        for i in 0..1024 {
            let o = region.offsets[i];
            if o != 0 {
                let s = (o >> 8) as usize;
                let c = (o & 255) as usize;
                if naive.len() < s + c {
                    naive.resize(s + c, false);
                }
                naive[s..s + c].fill(true);
            }
        }
        assert_eq!(region.used, naive);
        assert_eq!(region.first_free, naive_first_fit(&naive, 1));
    }
}

/// A decode well past the retained size (here a valid empty compound
/// followed by trailing bytes the reader ignores) must not leave its
/// capacity pinned on the reading thread.
#[test]
fn a_large_decode_does_not_stay_retained_on_the_thread() {
    let mut bytes = vec![10, 0, 0, 0];
    bytes.resize(RETAINED_DECODE_BYTES * 2 + 1, 0);
    let record = ChunkRecord {
        compression: Compression::None,
        compressed: bytes,
        timestamp: 0,
    };
    record.nbt(Limits::saved()).unwrap();
    NBT_DECODE_BUFFER.with_borrow(|buffer| {
        assert!(
            buffer.capacity() < RETAINED_DECODE_BYTES * 2,
            "retained {} bytes after a {}-byte decode",
            buffer.capacity(),
            RETAINED_DECODE_BYTES * 2 + 1
        );
    });
}

#[test]
fn a_positioned_read_starts_at_its_offset_and_reports_the_end() {
    let image: Vec<u8> = (0..64).collect();
    let drive = Rc::new(RefCell::new(sim::Drive::synced(image)));
    let mut disk = Disk::Sim(sim::Handle::new(drive));
    let mut eight = [0; 8];
    assert_eq!(disk.read_at(&mut eight, 10).unwrap(), 8);
    assert_eq!(eight, [10, 11, 12, 13, 14, 15, 16, 17]);
    // Each read starts at its own offset, not where the last one ended.
    assert_eq!(disk.read_at(&mut eight, 0).unwrap(), 8);
    assert_eq!(eight, [0, 1, 2, 3, 4, 5, 6, 7]);
    // A short read loops; the end of the file is UnexpectedEof, with what
    // was there kept, as Read::read_exact leaves it.
    let mut tail = [0; 8];
    let err = disk.read_exact_at(&mut tail, 60).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::UnexpectedEof);
    assert_eq!(&tail[..4], &[60, 61, 62, 63]);
}

#[test]
fn an_inline_record_ends_at_its_length_within_its_own_sectors() {
    // The following sector has bytes too. Neither it nor a previous read
    // can supply the missing end of this record.
    let read = |len: u32, available: usize, codec: u8| {
        let mut image = vec![0; HEADER];
        image.extend_from_slice(&len.to_be_bytes());
        image.push(codec);
        image.resize(HEADER + available, 7);
        let drive = Rc::new(RefCell::new(sim::Drive::synced(image)));
        read_record(
            &mut Disk::Sim(sim::Handle::new(drive)),
            Path::new("."),
            ChunkPos::new(0, 0),
            (2 << 8) | 1,
            1,
        )
    };
    let codec = Compression::None as u8;
    let full = read(4092, 4096, codec).unwrap().unwrap();
    assert_eq!(full.compressed, vec![7; 4091]);
    assert!(read(4092, 4095, codec).unwrap().is_none());
    assert!(read(4093, 8192, codec).unwrap().is_none());
    assert!(read(u32::MAX, 4096, codec).unwrap().is_none());
    assert!(read(0, 4096, codec).unwrap().is_none());
    assert!(read(2, 4, codec).unwrap().is_none());
    assert!(read(2, 6, 127).is_err());
    assert_eq!(read(2, 6, codec).unwrap().unwrap().compressed, [7]);
}

#[test]
fn a_kept_header_reads_the_chunks_of_its_file() {
    let dir = scratch_folder();
    let path = dir.join("r.-1.2.mca");
    let record = |fill: u8, len: usize| ChunkRecord {
        compression: Compression::None,
        compressed: vec![fill; len],
        timestamp: u32::from(fill),
    };
    let (first, last) = (ChunkPos::new(-32, 64), ChunkPos::new(-1, 95));
    let missing = ChunkPos::new(-31, 64);
    let mut region = RegionFile::open_writable(&path, true).unwrap();
    region.write(first, &record(7, 100)).unwrap();
    // Two sectors, after the first chunk's one.
    region.write(last, &record(9, 5000)).unwrap();
    region.sync().unwrap();

    let header = RegionHeader::read(&path).unwrap();
    for (chunk, fill, len) in [(first, 7, 100), (last, 9, 5000)] {
        let read = header.read_chunk(chunk).unwrap().unwrap();
        assert_eq!(read.compressed, vec![fill; len]);
        assert_eq!(read.timestamp, u32::from(fill));
    }
    assert!(header.read_chunk(missing).unwrap().is_none());
    // The next region's chunk.
    assert!(header.read_chunk(ChunkPos::new(0, 64)).is_err());
    assert!(RegionHeader::read(dir.join("r.5.5.mca")).is_err());
}

/// Links planted in a region folder never take a write outside it: one at
/// an oversized chunk's temporary or `.mcc` name is replaced by the chunk's
/// file, and a region file that is a link is not opened for writing.
#[cfg(unix)]
#[test]
fn planted_links_do_not_redirect_region_writes() {
    let dir = scratch_folder();
    let outside = scratch_folder();
    for name in ["tmp", "mcc", "mca"] {
        fs::write(outside.join(name), b"keep").unwrap();
    }
    let link = |target: &str, name: &str| {
        std::os::unix::fs::symlink(outside.join(target), dir.join(name)).unwrap();
    };
    link("tmp", ".c.3.4.mcc.tmp");
    link("mcc", "c.3.4.mcc");
    let path = dir.join("r.0.0.mca");
    let big = ChunkRecord {
        compression: Compression::None,
        compressed: vec![7; 256 * SECTOR],
        timestamp: 7,
    };
    let mut region = RegionFile::open_writable(&path, true).unwrap();
    region.write(ChunkPos::new(3, 4), &big).unwrap();
    region.sync().unwrap();
    drop(region);
    let mcc = fs::symlink_metadata(dir.join("c.3.4.mcc")).unwrap();
    assert!(mcc.is_file());
    let read = RegionFile::open(&path).unwrap().read(ChunkPos::new(3, 4));
    assert_eq!(read.unwrap().unwrap().compressed, big.compressed);

    link("mca", "r.1.0.mca");
    for create in [true, false] {
        assert!(RegionFile::open_writable(dir.join("r.1.0.mca"), create).is_err());
    }
    for name in ["tmp", "mcc", "mca"] {
        assert_eq!(fs::read(outside.join(name)).unwrap(), b"keep", "{name}");
    }
}

/// A chunk's `.mcc` stays while the header on the disk names its stub:
/// written inline again it goes at the `sync`, and cleared then written
/// oversized again in one batch it is the new one and stays.
#[test]
fn an_mcc_goes_only_once_the_synced_header_stops_naming_it() {
    let dir = scratch_folder();
    let path = dir.join("r.0.0.mca");
    let (chunk, mcc) = (ChunkPos::new(3, 4), dir.join("c.3.4.mcc"));
    let record = |fill: u8, len: usize| ChunkRecord {
        compression: Compression::None,
        compressed: vec![fill; len],
        timestamp: u32::from(fill),
    };
    let (big, small) = (record(7, 256 * SECTOR), record(8, 100));
    let read = || {
        RegionFile::open(&path)
            .unwrap()
            .read(chunk)
            .unwrap()
            .unwrap()
    };
    let mut region = RegionFile::open_writable(&path, true).unwrap();
    region.write(chunk, &big).unwrap();
    region.sync().unwrap();
    assert!(mcc.exists());

    region.write(chunk, &small).unwrap();
    assert!(mcc.exists());
    assert_eq!(read().compressed, big.compressed);
    region.sync().unwrap();
    assert!(!mcc.exists());
    assert_eq!(read().compressed, small.compressed);

    assert!(region.clear(chunk, 9).unwrap());
    region.write(chunk, &big).unwrap();
    region.sync().unwrap();
    assert!(mcc.exists());
    assert_eq!(read().compressed, big.compressed);
    drop(region);
}

/// `flush` (a cache's commit) puts the header in the file for another
/// handle without a sync, and frees the old sectors at once.
#[test]
fn a_flushed_write_is_in_the_file_and_frees_its_old_sectors() {
    let dir = scratch_folder();
    let path = dir.join("r.0.0.mca");
    let record = |fill: u8| ChunkRecord {
        compression: Compression::None,
        compressed: vec![fill; 5000],
        timestamp: u32::from(fill),
    };
    let chunk = ChunkPos::new(1, 2);
    let mut region = RegionFile::open_writable(&path, true).unwrap();
    // Two sectors each: 2..4, then 4..6, then 2..4 again.
    region.write(chunk, &record(1)).unwrap();
    region.flush().unwrap();
    let read = || {
        RegionFile::open(&path)
            .unwrap()
            .read(chunk)
            .unwrap()
            .unwrap()
    };
    assert_eq!(read().compressed, record(1).compressed);
    region.write(chunk, &record(2)).unwrap();
    region.flush().unwrap();
    assert_eq!(read().compressed, record(2).compressed);
    region.write(chunk, &record(3)).unwrap();
    assert_eq!(
        region.offsets[slot(region.position, chunk).unwrap()] >> 8,
        2
    );
    drop(region);
}

/// A disk with a volatile write cache, for power cuts. What was synced
/// stays. Of each 512-byte block written since the last sync, a cut keeps
/// any one of its versions: none, the last, or one in between, each block
/// chosen on its own. That covers the kernel writing a file's dirty pages
/// back in any order, and a drive tearing a write between its sectors.
///
/// The `.mcc` files are real ones, in the region's own folder: a cut
/// keeps them as they are at that moment, every rename already on the
/// disk. That is the worst case for a stub the header in the file still
/// names.
pub(super) mod sim {
    use std::{
        cell::RefCell,
        collections::BTreeMap,
        ffi::OsString,
        io::{self, SeekFrom},
        path::PathBuf,
        rc::Rc,
    };

    const BLOCK: usize = 512;

    /// A folder's `.mcc` files: name and bytes.
    pub(crate) type Externals = Vec<(OsString, Vec<u8>)>;

    #[derive(Default)]
    pub(crate) struct Drive {
        /// The bytes as the program reads them.
        cache: Vec<u8>,
        /// The bytes as of the last sync.
        durable: Vec<u8>,
        /// Each block written since the last sync: its bytes after each
        /// of those writes, oldest first.
        versions: BTreeMap<usize, Vec<Vec<u8>>>,
        /// Writes and syncs so far.
        pub(crate) ops: usize,
        /// The cut: before the operation numbered `.0`, its choices
        /// drawn from the seed `.1`.
        cut: Option<(usize, u64)>,
        image: Option<(Vec<u8>, Externals)>,
        /// The folder of the region's `.mcc` files.
        folder: Option<PathBuf>,
        /// The operation that fails instead of taking place, once.
        pub(crate) fail: Option<usize>,
        /// The write that stores only its first `.1` bytes and then
        /// fails, once.
        pub(crate) tear: Option<(usize, usize)>,
        /// What other threads do while a sync waits for this drive.
        pub(crate) meanwhile: Option<Rc<dyn Fn()>>,
    }
    impl Drive {
        pub(crate) fn new(cut: Option<(usize, u64)>, folder: PathBuf) -> Self {
            Self {
                cut,
                folder: Some(folder),
                ..Self::default()
            }
        }
        /// A drive holding `bytes`, all of them synced.
        pub(crate) fn synced(bytes: Vec<u8>) -> Self {
            Self {
                durable: bytes.clone(),
                cache: bytes,
                ..Self::default()
            }
        }
        fn before_op(&mut self) -> io::Result<()> {
            if let Some((at, seed)) = self.cut
                && at == self.ops
            {
                self.image = Some((self.crash(seed), self.externals()));
            }
            self.ops += 1;
            if self.fail == Some(self.ops - 1) {
                self.fail = None;
                return Err(io::Error::other("injected fault"));
            }
            Ok(())
        }
        /// The bytes as the program reads them: what a power cut leaves
        /// when every write since the last sync reached the disk.
        pub(crate) fn cached(&self) -> Vec<u8> {
            self.cache.clone()
        }
        /// The bytes as of the last sync: what a power cut leaves when
        /// nothing written since reached the disk.
        pub(crate) fn synced_bytes(&self) -> Vec<u8> {
            self.durable.clone()
        }
        /// What a power cut now leaves on the disk.
        pub(crate) fn crash(&self, seed: u64) -> Vec<u8> {
            let mut rng = super::Rng(seed);
            let mut image = self.durable.clone();
            // The file's new length reached the disk, or it did not.
            if rng.below(2) == 0 {
                image.resize(self.cache.len(), 0);
            }
            for (&block, versions) in &self.versions {
                let start = block * BLOCK;
                if start >= image.len() {
                    continue;
                }
                let kept = match rng.below(versions.len() + 1) {
                    0 => continue,
                    n => &versions[n - 1],
                };
                let end = (start + BLOCK).min(image.len());
                image[start..end].copy_from_slice(&kept[..end - start]);
            }
            image
        }
        /// The `.mcc` files in the region's folder now.
        fn externals(&self) -> Externals {
            let Some(folder) = &self.folder else {
                return Vec::new();
            };
            let mut out = Vec::new();
            for entry in std::fs::read_dir(folder).unwrap() {
                let entry = entry.unwrap();
                let name = entry.file_name();
                let text = name.to_string_lossy();
                if text.starts_with("c.") && text.ends_with(".mcc") {
                    out.push((name, std::fs::read(entry.path()).unwrap()));
                }
            }
            out
        }
        /// The image of the cut, or of a cut after the last operation.
        pub(crate) fn take_image(&mut self, seed: u64) -> (Vec<u8>, Externals) {
            self.image
                .take()
                .unwrap_or_else(|| (self.crash(seed), self.externals()))
        }
    }

    /// A handle on a [`Drive`], with its own position.
    #[derive(Clone)]
    pub(crate) struct Handle {
        drive: Rc<RefCell<Drive>>,
        at: u64,
    }
    impl Handle {
        pub(crate) fn new(drive: Rc<RefCell<Drive>>) -> Self {
            Self { drive, at: 0 }
        }
        pub(crate) fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let drive = self.drive.borrow();
            let start = (self.at as usize).min(drive.cache.len());
            let n = buf.len().min(drive.cache.len() - start);
            buf[..n].copy_from_slice(&drive.cache[start..start + n]);
            self.at += n as u64;
            Ok(n)
        }
        pub(crate) fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            let mut drive = self.drive.borrow_mut();
            let tear = drive.tear.filter(|t| t.0 == drive.ops).map(|t| t.1);
            drive.before_op()?;
            let buf = match tear {
                Some(kept) => {
                    drive.tear = None;
                    drop(drive);
                    self.write(&buf[..kept])?;
                    return Err(io::Error::other("injected torn write"));
                }
                None => buf,
            };
            let (start, end) = (self.at as usize, self.at as usize + buf.len());
            if drive.cache.len() < end {
                drive.cache.resize(end, 0);
            }
            drive.cache[start..end].copy_from_slice(buf);
            for block in start / BLOCK..end.div_ceil(BLOCK) {
                let mut bytes = drive.cache
                    [block * BLOCK..((block + 1) * BLOCK).min(drive.cache.len())]
                    .to_vec();
                bytes.resize(BLOCK, 0);
                drive.versions.entry(block).or_default().push(bytes);
            }
            self.at = end as u64;
            Ok(buf.len())
        }
        pub(crate) fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
            let len = self.drive.borrow().cache.len() as i64;
            let at = match pos {
                SeekFrom::Start(n) => n as i64,
                SeekFrom::End(n) => len + n,
                SeekFrom::Current(n) => self.at as i64 + n,
            };
            self.at = u64::try_from(at).map_err(|_| io::Error::other("seek before 0"))?;
            Ok(self.at)
        }
        pub(crate) fn sync_data(&self) -> io::Result<()> {
            let meanwhile = self.drive.borrow().meanwhile.clone();
            if let Some(meanwhile) = meanwhile {
                meanwhile();
            }
            let mut drive = self.drive.borrow_mut();
            if let Err(e) = drive.before_op() {
                // As Linux after a failed fsync: what was written since
                // the last sync is no longer dirty, so no later sync
                // writes it, while the program still reads it.
                drive.versions.clear();
                return Err(e);
            }
            let drive = &mut *drive;
            drive.durable.resize(drive.cache.len(), 0);
            for (block, versions) in std::mem::take(&mut drive.versions) {
                let start = block * BLOCK;
                let end = (start + BLOCK).min(drive.durable.len());
                if start < end {
                    drive.durable[start..end]
                        .copy_from_slice(&versions.last().unwrap()[..end - start]);
                }
            }
            Ok(())
        }
    }
}

struct Rng(u64);
impl Rng {
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
    /// splitmix64
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
}

static FOLDERS: AtomicU32 = AtomicU32::new(0);
/// A folder a test made for itself, removed when the test is done with
/// it.
struct Scratch(PathBuf);
impl std::ops::Deref for Scratch {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.0
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
/// A new, empty folder of its own for a test's region, so the `.mcc`
/// files it writes and removes are never another test's or the working
/// directory's. A name already taken is skipped, never cleared.
fn scratch_folder() -> Scratch {
    loop {
        let dir = std::env::temp_dir().join(format!(
            "horizon-region-sim-{}-{}",
            std::process::id(),
            FOLDERS.fetch_add(1, Ordering::Relaxed)
        ));
        match fs::create_dir(&dir) {
            Ok(()) => return Scratch(dir),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => panic!("no scratch folder: {e}"),
        }
    }
}

#[test]
fn strict_region_refuses_allocation_past_eof() {
    let directory = scratch_folder();
    let path = directory.join("r.0.0.mca");
    let mut bytes = vec![0; SECTOR * 3];
    bytes[..4].copy_from_slice(&0x201_u32.to_be_bytes());
    bytes[SECTOR * 2..SECTOR * 2 + 6].copy_from_slice(&[0, 0, 0, 2, 3, 42]);
    fs::write(&path, &bytes).unwrap();
    let pos = ChunkPos::new(0, 0);
    let read = |file: io::Result<RegionFile>| file.unwrap().read(pos).unwrap().unwrap().compressed;
    assert_eq!(read(RegionFile::open_strict(&path)), [42]);
    bytes[3] = 2;
    fs::write(&path, &bytes).unwrap();
    assert_eq!(read(RegionFile::open(&path)), [42]);
    assert!(
        matches!(RegionFile::open_strict(&path), Err(error) if error.kind() == io::ErrorKind::InvalidData)
    );
}

/// A record that names its chunk and version in its first six bytes,
/// followed by bytes drawn from both, which no codec shrinks much.
fn tagged(slot: usize, version: u32, len: usize) -> Vec<u8> {
    let mut bytes = vec![0; len.max(6)];
    bytes[..2].copy_from_slice(&(slot as u16).to_be_bytes());
    bytes[2..6].copy_from_slice(&version.to_be_bytes());
    let mut rng = Rng((slot as u64) << 32 | u64::from(version));
    for chunk in bytes[6..].chunks_mut(8) {
        let n = chunk.len();
        chunk.copy_from_slice(&rng.next().to_le_bytes()[..n]);
    }
    bytes
}
/// The chunk and version of a [`tagged`] record, `None` for any other bytes.
fn untag(bytes: &[u8]) -> Option<(usize, u32)> {
    let slot = usize::from(u16::from_be_bytes(bytes.get(..2)?.try_into().ok()?));
    let version = u32::from_be_bytes(bytes.get(2..6)?.try_into().ok()?);
    (tagged(slot, version, bytes.len()) == bytes).then_some((slot, version))
}
/// The chunk and version of a record read back, in whatever codec its
/// stub names.
fn untag_record(record: &ChunkRecord) -> Option<(usize, u32)> {
    let bytes = record
        .compression
        .decode(&record.compressed, Limits::saved().max_bytes)
        .ok()?;
    untag(&bytes)
}

#[derive(Clone, Copy)]
enum Order {
    /// `write`, `clear` and `sync_shared`, as the game saves.
    Synced,
    /// The order before it: the header written after each chunk's sectors
    /// with no sync between, the old sectors free at once, one sync a batch.
    Unsynced,
}
fn write_unsynced(region: &mut RegionFile, chunk: ChunkPos, record: &ChunkRecord) {
    let i = slot(region.position, chunk).unwrap();
    let sectors = (record.compressed.len() + 5).div_ceil(SECTOR);
    let start = region.allocate(sectors);
    let mut data = (record.compressed.len() as u32 + 1).to_be_bytes().to_vec();
    data.push(record.compression as u8);
    data.extend_from_slice(&record.compressed);
    data.resize(sectors * SECTOR, 0);
    region
        .file
        .seek(SeekFrom::Start((start * SECTOR) as u64))
        .unwrap();
    region.file.write_all(&data).unwrap();
    let old = region.offsets[i];
    region.offsets[i] = (start as u32) << 8 | sectors as u32;
    region.timestamps[i] = record.timestamp;
    region.write_header().unwrap();
    if old != 0 {
        region.free((old >> 8) as usize, (old & 255) as usize);
    }
}
fn clear_unsynced(region: &mut RegionFile, chunk: ChunkPos, timestamp: u32) {
    let i = slot(region.position, chunk).unwrap();
    let old = region.offsets[i];
    if old != 0 {
        region.offsets[i] = 0;
        region.timestamps[i] = timestamp;
        region.write_header().unwrap();
        region.free((old >> 8) as usize, (old & 255) as usize);
    }
}

/// What a power-cut run writes.
#[derive(Clone, Copy)]
struct Workload {
    /// The chunks written, the first of region 0 0.
    slots: usize,
    batches: usize,
    /// The most writes and clears in a batch.
    per_batch: usize,
    /// Whether half the writes are oversized chunks (a `.mcc` each), in
    /// a codec drawn for each write.
    oversized: bool,
}
/// Chunks of one to four sectors, uncompressed.
const INLINE: Workload = Workload {
    slots: 40,
    batches: 40,
    per_batch: 10,
    oversized: false,
};
/// A few chunks, oversized or not, each write in any codec: an oversized
/// chunk is often written again in another codec than its synced stub's.
const OVERSIZED: Workload = Workload {
    slots: 3,
    batches: 10,
    per_batch: 3,
    oversized: true,
};

/// A batch of a power-cut run: the drive's operations `start..end`, the
/// acknowledged versions before it, and what it wrote (`None` clears)
/// with the operation count when each was issued.
struct Batch {
    start: usize,
    end: usize,
    before: Vec<Option<u32>>,
    writes: Vec<(usize, Option<u32>, usize)>,
    after: Vec<Option<u32>>,
}

/// What a cut left: the region file's bytes and the `.mcc` files.
type Image = (Vec<u8>, sim::Externals);

/// `workload.batches` batches of writes and clears, each batch
/// acknowledged once its sync returns, on a drive cut at `cut`. The
/// batches, and what the cut left on the disk.
fn power_cut_run(
    order: Order,
    workload: Workload,
    seed: u64,
    cut: Option<(usize, u64)>,
) -> (Vec<Batch>, Image) {
    assert!(
        matches!(order, Order::Synced) || !workload.oversized,
        "the old order is only modelled for inline chunks"
    );
    let folder = scratch_folder();
    let drive = Rc::new(RefCell::new(sim::Drive::new(cut, folder.to_path_buf())));
    let disk = Disk::Sim(sim::Handle::new(drive.clone()));
    let mut region = RegionFile::from_file(folder.join("r.0.0.mca"), disk, true).unwrap();
    let mut rng = Rng(seed);
    let mut acked = vec![None; workload.slots];
    let mut version = 0;
    let mut batches = Vec::new();
    for _ in 0..workload.batches {
        let start = drive.borrow().ops;
        let before = acked.clone();
        let mut writes = Vec::new();
        for _ in 0..1 + rng.below(workload.per_batch) {
            let s = rng.below(workload.slots);
            let chunk = position(region.position, s);
            version += 1;
            let issued = drive.borrow().ops;
            if rng.below(6) == 0 {
                match order {
                    Order::Synced => {
                        region.clear(chunk, version).unwrap();
                    }
                    Order::Unsynced => clear_unsynced(&mut region, chunk, version),
                }
                writes.push((s, None, issued));
            } else {
                let (compression, len) = if workload.oversized {
                    let codec =
                        [Compression::None, Compression::Zlib, Compression::Lz4][rng.below(3)];
                    let len = match rng.below(2) {
                        0 => 6 + rng.below(4 * SECTOR - 11),
                        _ => 256 * SECTOR + rng.below(SECTOR),
                    };
                    (codec, len)
                } else {
                    (Compression::None, 6 + rng.below(4 * SECTOR - 11))
                };
                let record = ChunkRecord {
                    compression,
                    compressed: compression.encode(&tagged(s, version, len)).unwrap(),
                    timestamp: version,
                };
                match order {
                    Order::Synced => region.write(chunk, &record).unwrap(),
                    Order::Unsynced => write_unsynced(&mut region, chunk, &record),
                }
                writes.push((s, Some(version), issued));
            }
        }
        match order {
            Order::Synced => {
                let shared = Mutex::new(region);
                RegionFile::sync_shared(&shared, true).unwrap();
                region = shared.into_inner().unwrap();
            }
            Order::Unsynced => region.file.sync_data().unwrap(),
        }
        for &(s, v, _) in &writes {
            acked[s] = v;
        }
        let end = drive.borrow().ops;
        let after = acked.clone();
        batches.push(Batch {
            start,
            end,
            before,
            writes,
            after,
        });
    }
    drop(region);
    let image = drive.borrow_mut().take_image(cut.map_or(seed, |c| c.1));
    (batches, image)
}

/// The acknowledged chunks a cut at `cut` lost (gone, or an older
/// version), and the reads that gave another chunk's bytes or failed. A
/// write or clear of the batch in flight counts only if it was issued
/// before the cut, as the drive's snapshot at `cut` sees it.
fn after_the_cut(batches: &[Batch], (image, externals): Image, cut: usize) -> (usize, usize) {
    let folder = scratch_folder();
    for (name, bytes) in externals {
        fs::write(folder.join(name), bytes).unwrap();
    }
    let drive = Rc::new(RefCell::new(sim::Drive::synced(image)));
    let disk = Disk::Sim(sim::Handle::new(drive));
    let mut region =
        RegionFile::from_file(folder.join("r.0.0.mca"), disk, true).expect("a crash image opens");
    let batch = batches.iter().find(|b| b.start <= cut && cut < b.end);
    let (mut lost, mut wrong) = (0, 0);
    for s in 0..batches[0].before.len() {
        // The acknowledged version, or one the batch in flight issued
        // before the cut.
        let allowed: Vec<Option<u32>> = match batch {
            Some(b) => std::iter::once(b.before[s])
                .chain(
                    b.writes
                        .iter()
                        .filter(|w| w.0 == s && w.2 <= cut)
                        .map(|w| w.1),
                )
                .collect(),
            None => vec![batches.last().unwrap().after[s]],
        };
        match region.read(position(region.position, s)) {
            Ok(None) if !allowed.contains(&None) => lost += 1,
            Ok(None) => {}
            Ok(Some(record)) => match untag_record(&record) {
                Some((got, v)) if got == s => lost += usize::from(!allowed.contains(&Some(v))),
                _ => wrong += 1,
            },
            Err(_) => wrong += 1,
        }
    }
    drop(region);
    (lost, wrong)
}

/// Cuts at operations spread over `runs` workloads: the chunks lost and
/// the wrong reads in all of them.
fn power_cuts(order: Order, workload: Workload, runs: u64, cuts: usize) -> (usize, usize) {
    let (mut lost, mut wrong) = (0, 0);
    for run in 0..runs {
        let seed = 0x5eed_0000 + run;
        let (batches, _) = power_cut_run(order, workload, seed, None);
        let ops = batches.last().unwrap().end;
        let mut rng = Rng(seed ^ 0xc0ffee);
        for _ in 0..cuts {
            let cut = rng.below(ops + 1);
            let (batches, image) = power_cut_run(
                order,
                workload,
                seed,
                Some((cut, rng.below(usize::MAX) as u64)),
            );
            let (l, w) = after_the_cut(&batches, image, cut);
            lost += l;
            wrong += w;
        }
    }
    (lost, wrong)
}

/// Whatever a power cut keeps of the writes since the last sync, every
/// chunk a synced batch wrote reads back as that version or one the batch
/// in flight wrote, and no read gives another chunk's bytes.
#[test]
#[ignore = "daily"]
fn a_power_cut_loses_no_synced_chunk_and_mixes_none_up() {
    assert_eq!(power_cuts(Order::Synced, INLINE, 3, 200), (0, 0));
}

/// The same with oversized chunks written again in other codecs: a cut
/// between a `.mcc`'s rename and the next header finds bytes the codec
/// of the synced stub decodes.
#[test]
#[ignore = "daily"]
fn a_power_cut_reads_every_oversized_chunk_in_its_stubs_codec() {
    assert_eq!(power_cuts(Order::Synced, OVERSIZED, 2, 60), (0, 0));
}

/// The test above can fail: the old order loses synced chunks and reads
/// other chunks' bytes under the same cuts.
#[test]
#[ignore = "daily"]
fn the_old_write_order_loses_and_mixes_up_synced_chunks() {
    let (lost, wrong) = power_cuts(Order::Unsynced, INLINE, 3, 200);
    assert!(lost > 0, "lost {lost}");
    assert!(wrong > 0, "wrong {wrong}");
}

/// Chunk 0 is acknowledged, then a batch writes chunk 1 and clears chunk
/// 0. A cut before the clear is issued keeps chunk 0's version, and the
/// oracle allows nothing else for it: a disk without chunk 0 counts as a
/// loss at that cut, though not at a cut after the clear.
#[test]
fn a_cut_before_a_clear_keeps_the_chunk_it_clears() {
    let record = |s, v| ChunkRecord {
        compression: Compression::None,
        compressed: tagged(s, v, 100),
        timestamp: v,
    };
    let run = |cut: Option<usize>| {
        let folder = scratch_folder();
        let drive = Rc::new(RefCell::new(sim::Drive::new(
            cut.map(|c| (c, 7)),
            folder.to_path_buf(),
        )));
        let disk = Disk::Sim(sim::Handle::new(drive.clone()));
        let mut region = RegionFile::from_file(folder.join("r.0.0.mca"), disk, true).unwrap();
        let (a, b) = (position(region.position, 0), position(region.position, 1));
        let ops = || drive.borrow().ops;
        let start = ops();
        region.write(a, &record(0, 1)).unwrap();
        region.sync().unwrap();
        let first = Batch {
            start,
            end: ops(),
            before: vec![None, None],
            writes: vec![(0, Some(1), start)],
            after: vec![Some(1), None],
        };
        let start = ops();
        region.write(b, &record(1, 2)).unwrap();
        let cleared = ops();
        assert!(region.clear(a, 3).unwrap());
        region.sync().unwrap();
        let second = Batch {
            start,
            end: ops(),
            before: first.after.clone(),
            writes: vec![(1, Some(2), start), (0, None, cleared)],
            after: vec![None, Some(2)],
        };
        drop(region);
        let image = drive.borrow_mut().take_image(7);
        (vec![first, second], image, cleared)
    };
    let (batches, end, cleared) = run(None);
    let before_clear = batches[1].start;
    assert!(before_clear < cleared);
    // The batch's end, chunk 0 gone, checked as of before the clear.
    assert_eq!(after_the_cut(&batches, end.clone(), before_clear), (1, 0));
    assert_eq!(after_the_cut(&batches, end, cleared), (0, 0));
    // A real cut there: chunk 0 is still version 1.
    let (batches, image, _) = run(Some(before_clear));
    let folder = scratch_folder();
    let mut region = RegionFile::from_file(
        folder.join("r.0.0.mca"),
        Disk::Sim(sim::Handle::new(Rc::new(RefCell::new(sim::Drive::synced(
            image.0.clone(),
        ))))),
        true,
    )
    .unwrap();
    let read = region.read(position(region.position, 0)).unwrap();
    assert_eq!(read.as_ref().and_then(untag_record), Some((0, 1)));
    drop(region);
    drop(folder);
    assert_eq!(after_the_cut(&batches, image, before_clear), (0, 0));
}

/// An oversized chunk written again in another codec: until the `sync`,
/// a reader of the file finds the stub synced before, and the new
/// `.mcc` in that stub's codec; after it, the new chunk.
#[test]
fn an_oversized_chunk_keeps_the_codec_its_synced_stub_names() {
    let dir = scratch_folder();
    let path = dir.join("r.0.0.mca");
    let chunk = ChunkPos::new(2, 3);
    let bytes = |v| tagged(5, v, 256 * SECTOR + 100);
    let read = |region: &mut RegionFile| {
        let record = region.read(chunk).unwrap().unwrap();
        (record.compression, untag_record(&record))
    };
    let mut region = RegionFile::open_writable(&path, true).unwrap();
    region
        .write(
            chunk,
            &ChunkRecord {
                compression: Compression::None,
                compressed: bytes(1),
                timestamp: 1,
            },
        )
        .unwrap();
    region.sync().unwrap();
    region
        .write(
            chunk,
            &ChunkRecord {
                compression: Compression::Zlib,
                compressed: Compression::Zlib.encode(&bytes(2)).unwrap(),
                timestamp: 2,
            },
        )
        .unwrap();
    // What a power cut now leaves: the file's header names the old stub.
    let mut reader = RegionFile::open(&path).unwrap();
    assert_eq!(read(&mut reader), (Compression::None, Some((5, 2))));
    assert_eq!(read(&mut region), (Compression::None, Some((5, 2))));
    region.sync().unwrap();
    drop(region);
    let mut reader = RegionFile::open(&path).unwrap();
    assert_eq!(read(&mut reader), (Compression::None, Some((5, 2))));
}

/// A `.mcc` that can't be removed after the header stopped naming it
/// stays queued, with the ones after it, and the next `sync` removes
/// them though it has no header to write.
#[test]
fn a_failed_mcc_removal_is_retried_at_the_next_sync() {
    let dir = scratch_folder();
    let path = dir.join("r.0.0.mca");
    let (a, b) = (ChunkPos::new(0, 0), ChunkPos::new(1, 0));
    let (mcc_a, mcc_b) = (dir.join("c.0.0.mcc"), dir.join("c.1.0.mcc"));
    let record = |fill: u8, len: usize| ChunkRecord {
        compression: Compression::None,
        compressed: vec![fill; len],
        timestamp: u32::from(fill),
    };
    let mut region = RegionFile::open_writable(&path, true).unwrap();
    region.write(a, &record(1, 256 * SECTOR)).unwrap();
    region.write(b, &record(2, 256 * SECTOR)).unwrap();
    region.sync().unwrap();
    region.write(a, &record(3, 10)).unwrap();
    region.write(b, &record(4, 10)).unwrap();
    // A folder with a file in it where a's .mcc was: removing it fails.
    fs::remove_file(&mcc_a).unwrap();
    fs::create_dir_all(mcc_a.join("x")).unwrap();
    assert!(region.sync().is_err());
    assert!(mcc_b.exists(), "b's removal waits behind a's");
    let used = region.used.clone();
    fs::remove_dir_all(&mcc_a).unwrap();
    fs::write(&mcc_a, b"left over").unwrap();
    region.sync().unwrap();
    assert!(!mcc_a.exists() && !mcc_b.exists());
    // The retry freed no sectors a second time.
    assert_eq!(region.used, used);
    for (chunk, fill) in [(a, 3), (b, 4)] {
        assert_eq!(
            region.read(chunk).unwrap().unwrap().compressed,
            vec![fill; 10]
        );
    }
    drop(region);
}

/// A region file `open_writable` creates has its folder synced at the
/// first `sync`, even with only inline chunks; one that was there
/// already needs no folder sync.
#[test]
fn a_created_region_syncs_its_folder_once() {
    let dir = scratch_folder();
    let path = dir.join("r.0.0.mca");
    let mut region = RegionFile::open_writable(&path, true).unwrap();
    assert_eq!(unsynced_under(&dir), std::slice::from_ref(&path));
    region
        .write(ChunkPos::new(0, 0), &slot_0(Compression::None, 1, false))
        .unwrap();
    crate::fs_sync::SYNCED.with(|s| s.borrow_mut().clear());
    region.sync().unwrap();
    assert_eq!(
        crate::fs_sync::SYNCED.with(|s| s.take()),
        [dir.to_path_buf()]
    );
    assert!(unsynced_under(&dir).is_empty());
    drop(region);
    drop(RegionFile::open_writable(&path, true).unwrap());
    drop(RegionFile::open_writable(&path, false).unwrap());
    assert!(unsynced_under(&dir).is_empty());
}

/// Written without waiting for the disk, a new region file leaves its folder
/// alone too, until the caller syncs the names.
#[test]
fn a_region_written_without_waiting_leaves_its_folder_to_sync_names() {
    let dir = scratch_folder();
    let paths = [dir.join("r.0.0.mca"), dir.join("r.1.0.mca")];
    crate::fs_sync::SYNCED.with(|s| s.borrow_mut().clear());
    for (x, path) in paths.iter().enumerate() {
        let region = Mutex::new(RegionFile::open_writable(path, true).unwrap());
        (region.lock().unwrap())
            .write(
                ChunkPos::new(x as i32 * 32, 0),
                &slot_0(Compression::None, 1, false),
            )
            .unwrap();
        RegionFile::sync_shared(&region, false).unwrap();
    }
    assert!(crate::fs_sync::SYNCED.with(|s| s.take()).is_empty());
    assert_eq!(unsynced_under(&dir), paths);
    sync_names(&dir, &paths).unwrap();
    assert_eq!(
        crate::fs_sync::SYNCED.with(|s| s.take()),
        [dir.to_path_buf()]
    );
    assert!(unsynced_under(&dir).is_empty());
}

/// A `.mcc` written without waiting for the disk, in a region file whose own name is there already:
/// the next sync that waits syncs the folder, also from another handle.
#[test]
fn an_mcc_written_without_waiting_has_its_name_synced_by_the_next_sync() {
    let dir = scratch_folder();
    let path = dir.join("r.0.0.mca");
    let mut region = RegionFile::open_writable(&path, true).unwrap();
    region
        .write(ChunkPos::new(0, 0), &slot_0(Compression::None, 1, false))
        .unwrap();
    region.sync().unwrap();
    let region = Mutex::new(region);
    let big = ChunkRecord {
        compression: Compression::None,
        compressed: vec![7; 256 * SECTOR],
        timestamp: 2,
    };
    region
        .lock()
        .unwrap()
        .write(ChunkPos::new(3, 4), &big)
        .unwrap();
    crate::fs_sync::SYNCED.with(|s| s.borrow_mut().clear());
    RegionFile::sync_shared(&region, false).unwrap();
    assert!(crate::fs_sync::SYNCED.with(|s| s.take()).is_empty());
    // Nothing keeps the file open.
    assert!(!region.lock().unwrap().needs_sync());
    drop(region);
    let mut region = RegionFile::open_writable(&path, false).unwrap();
    region
        .write(ChunkPos::new(0, 0), &slot_0(Compression::None, 1, false))
        .unwrap();
    region.sync().unwrap();
    assert_eq!(
        crate::fs_sync::SYNCED.with(|s| s.take()),
        [dir.to_path_buf()]
    );
    assert!(unsynced_under(&dir).is_empty());
}

/// A region file closed before its first sync and opened again: the
/// name its creation left unsynced is synced at the next sync.
#[test]
fn a_region_reopened_before_its_first_sync_still_syncs_its_name() {
    let dir = scratch_folder();
    let path = dir.join("r.0.0.mca");
    drop(RegionFile::open_writable(&path, true).unwrap());
    let mut region = RegionFile::open_writable(&path, true).unwrap();
    region
        .write(ChunkPos::new(0, 0), &slot_0(Compression::None, 1, false))
        .unwrap();
    crate::fs_sync::SYNCED.with(|s| s.borrow_mut().clear());
    region.sync().unwrap();
    assert_eq!(
        crate::fs_sync::SYNCED.with(|s| s.take()),
        [dir.to_path_buf()]
    );
    assert!(unsynced_under(&dir).is_empty());
}

/// A region on a simulated drive in its own folder, and the drive.
fn sim_region(folder: &Path) -> (RegionFile, Rc<RefCell<sim::Drive>>) {
    let drive = Rc::new(RefCell::new(sim::Drive::new(None, folder.to_path_buf())));
    let disk = Disk::Sim(sim::Handle::new(drive.clone()));
    let region = RegionFile::from_file(folder.join("r.0.0.mca"), disk, true).unwrap();
    (region, drive)
}
/// What a reader finds in `folder` if every write so far reached the
/// disk: the chunk of slot 0's tag.
fn read_cached(folder: &Path, drive: &RefCell<sim::Drive>) -> Option<(usize, u32)> {
    read_image(folder, drive.borrow().cached())
}
/// The chunk of slot 0's tag in the region file `bytes`, with the
/// `.mcc` files of `folder`.
fn read_image(folder: &Path, bytes: Vec<u8>) -> Option<(usize, u32)> {
    read_image_slots(folder, bytes, 1)[0].0
}
/// The tags of the chunks of the first `slots` slots in the region file
/// `bytes`, and the timestamp its header gives each.
fn read_image_slots(
    folder: &Path,
    bytes: Vec<u8>,
    slots: usize,
) -> Vec<(Option<(usize, u32)>, u32)> {
    let disk = Disk::Sim(sim::Handle::new(Rc::new(RefCell::new(sim::Drive::synced(
        bytes,
    )))));
    let mut reader = RegionFile::from_file(folder.join("r.0.0.mca"), disk, true).unwrap();
    (0..slots)
        .map(|s| {
            let record = reader.read(position(reader.position, s)).unwrap();
            (record.as_ref().and_then(untag_record), reader.timestamps[s])
        })
        .collect()
}
/// Slot 0's chunk: inline, or oversized in `codec`.
fn slot_0(codec: Compression, version: u32, oversized: bool) -> ChunkRecord {
    let len = if oversized { 256 * SECTOR + 100 } else { 100 };
    ChunkRecord {
        compression: codec,
        compressed: codec.encode(&tagged(0, version, len)).unwrap(),
        timestamp: version,
    }
}

/// Chunks load and generate while the disk works on a batch: a reader gets in
/// during both syncs and finds what the region was given. Nobody else may
/// change the region then.
#[test]
fn a_shared_sync_lets_readers_in_and_writers_not() {
    let folder = scratch_folder();
    let (mut region, drive) = sim_region(&folder);
    let chunk = |slot| position(ChunkPos::new(0, 0), slot);
    let record = |slot, version| ChunkRecord {
        compression: Compression::None,
        compressed: tagged(slot, version, 5000),
        timestamp: version,
    };
    region.write(chunk(0), &record(0, 1)).unwrap();
    region.sync().unwrap();
    region.write(chunk(1), &record(1, 2)).unwrap();
    let region = Rc::new(Mutex::new(region));
    let syncs = Rc::new(std::cell::Cell::new(0));
    let (shared, counted) = (region.clone(), syncs.clone());
    drive.borrow_mut().meanwhile = Some(Rc::new(move || {
        let mut region = shared.try_lock().expect("locked while the disk works");
        let found: Vec<_> = (0..3)
            .map(|slot| region.read(chunk(slot)).unwrap())
            .map(|record| record.as_ref().and_then(untag_record))
            .collect();
        assert_eq!(found, [Some((0, 1)), Some((1, 2)), None]);
        assert!(region.write(chunk(2), &record(2, 3)).is_err());
        assert!(region.clear(chunk(0), 3).is_err());
        assert!(region.flush().is_err());
        assert!(region.sync().is_err());
        counted.set(counted.get() + 1);
    }));
    RegionFile::sync_shared(&region, true).unwrap();
    drive.borrow_mut().meanwhile = None;
    assert_eq!(syncs.get(), 2, "the chunk's sectors, then the header");
    assert_eq!(
        read_image_slots(&folder, drive.borrow().synced_bytes(), 3),
        [(Some((0, 1)), 1), (Some((1, 2)), 2), (None, 0)]
    );
    // And it can be written again.
    region
        .lock()
        .unwrap()
        .write(chunk(2), &record(2, 3))
        .unwrap();
}

/// The disk refuses a batch while a reader is in: until then it finds what the
/// region was given, a chunk replaced and one cleared, and afterwards what the
/// disk has, never a mix. The batch written again is stored.
#[test]
fn a_reader_during_a_failed_shared_sync_finds_the_batch_until_it_is_dropped() {
    let folder = scratch_folder();
    let (mut region, drive) = sim_region(&folder);
    let chunk = |slot| position(ChunkPos::new(0, 0), slot);
    let record = |slot, version| ChunkRecord {
        compression: Compression::None,
        compressed: tagged(slot, version, 5000),
        timestamp: version,
    };
    let change = move |region: &mut RegionFile| {
        region.write(chunk(0), &record(0, 2)).unwrap();
        assert!(region.clear(chunk(1), 2).unwrap());
    };
    let found = move |region: &Mutex<RegionFile>| {
        let mut region = region.try_lock().expect("locked while the disk works");
        [0, 1].map(|slot| {
            let record = region.read(chunk(slot)).unwrap();
            record.as_ref().and_then(untag_record)
        })
    };
    let (before, after) = ([Some((0, 1)), Some((1, 1))], [Some((0, 2)), None]);
    region.write(chunk(0), &record(0, 1)).unwrap();
    region.write(chunk(1), &record(1, 1)).unwrap();
    region.sync().unwrap();
    change(&mut region);
    let region = Rc::new(Mutex::new(region));
    let reads = Rc::new(std::cell::Cell::new(0));
    let (shared, counted) = (region.clone(), reads.clone());
    drive.borrow_mut().meanwhile = Some(Rc::new(move || {
        assert_eq!(found(&shared), after);
        counted.set(counted.get() + 1);
    }));

    // The sync's first operation: the sectors' sync.
    let ops = drive.borrow().ops;
    drive.borrow_mut().fail = Some(ops);
    assert!(RegionFile::sync_shared(&region, true).is_err());
    assert_eq!(reads.get(), 1);
    assert_eq!(found(&region), before);

    change(&mut region.lock().unwrap());
    RegionFile::sync_shared(&region, true).unwrap();
    drive.borrow_mut().meanwhile = None;
    assert_eq!(found(&region), after);
    assert_eq!(
        read_image_slots(&folder, drive.borrow().synced_bytes(), 2),
        [(Some((0, 2)), 2), (None, 2)]
    );
}

/// A sync whose header reached the file but whose own sync failed: the
/// file may hold that header, which names a stub in another codec than
/// the one synced before. The next write finishes that commit first,
/// so its `.mcc` is in the codec of the stub the file names.
#[test]
fn a_write_after_a_failed_header_sync_matches_the_header_it_left() {
    let folder = scratch_folder();
    let (mut region, drive) = sim_region(&folder);
    let chunk = position(region.position, 0);
    region
        .write(chunk, &slot_0(Compression::None, 1, false))
        .unwrap();
    region.sync().unwrap();
    region
        .write(chunk, &slot_0(Compression::None, 2, true))
        .unwrap();
    // The sync: the sectors' sync, the header write, then the header's
    // sync, which fails.
    let ops = drive.borrow().ops;
    drive.borrow_mut().fail = Some(ops + 2);
    assert!(region.sync().is_err());
    assert_eq!(read_cached(&folder, &drive), Some((0, 2)));
    region
        .write(chunk, &slot_0(Compression::Zlib, 3, true))
        .unwrap();
    assert_eq!(read_cached(&folder, &drive), Some((0, 3)));
    region.sync().unwrap();
    assert_eq!(read_cached(&folder, &drive), Some((0, 3)));
}

/// An oversized write whose stub can't be written leaves the chunk's
/// `.mcc` as it was, still matched to the stub the handle names.
#[test]
fn a_failed_stub_write_keeps_the_mcc_it_had() {
    let folder = scratch_folder();
    let (mut region, drive) = sim_region(&folder);
    let chunk = position(region.position, 0);
    region
        .write(chunk, &slot_0(Compression::None, 1, false))
        .unwrap();
    region.sync().unwrap();
    region
        .write(chunk, &slot_0(Compression::None, 2, true))
        .unwrap();
    // The next drive operation is the new stub's write.
    let ops = drive.borrow().ops;
    drive.borrow_mut().fail = Some(ops);
    assert!(
        region
            .write(chunk, &slot_0(Compression::Zlib, 3, true))
            .is_err()
    );
    let read = region.read(chunk).unwrap();
    assert_eq!(read.as_ref().and_then(untag_record), Some((0, 2)));
    region.sync().unwrap();
    assert_eq!(read_cached(&folder, &drive), Some((0, 2)));
}

/// The files and folders under `dir` waiting for their names to be synced.
fn unsynced_under(dir: &Path) -> Vec<PathBuf> {
    new_names()
        .iter()
        .filter(|f| f.starts_with(dir))
        .cloned()
        .collect()
}

/// A region created in folders that are not there yet: the handle makes
/// them, and its first `sync` syncs the parent of each, outermost first,
/// then the file's own folder. The next sync syncs no folder.
#[test]
fn a_region_in_new_folders_syncs_their_names_at_the_first_sync() {
    let dir = scratch_folder();
    let (dimensions, sky) = (dir.join("dimensions"), dir.join("dimensions/sky"));
    let folder = sky.join("region");
    let path = folder.join("r.0.0.mca");
    let mut region = RegionFile::open_writable(&path, true).unwrap();
    assert_eq!(
        unsynced_under(&dir),
        [dimensions.clone(), sky.clone(), folder.clone(), path]
    );
    region
        .write(ChunkPos::new(0, 0), &slot_0(Compression::None, 1, false))
        .unwrap();
    crate::fs_sync::SYNCED.with(|s| s.borrow_mut().clear());
    region.sync().unwrap();
    assert_eq!(
        crate::fs_sync::SYNCED.with(|s| s.take()),
        [dir.to_path_buf(), dimensions, sky, folder]
    );
    assert!(unsynced_under(&dir).is_empty());
    region
        .write(ChunkPos::new(1, 0), &slot_0(Compression::None, 2, false))
        .unwrap();
    region.sync().unwrap();
    assert!(crate::fs_sync::SYNCED.with(|s| s.take()).is_empty());
}

/// A handle that made a region's folders and never synced leaves their
/// names to the next region in them to sync: a sibling region can't
/// acknowledge a save while the folder it is in may be lost.
#[test]
fn a_sibling_region_syncs_the_folders_another_handle_made() {
    let dir = scratch_folder();
    let folder = dir.join("entities");
    let first = folder.join("r.0.0.mca");
    drop(RegionFile::open_writable(&first, true).unwrap());
    assert_eq!(unsynced_under(&dir), [folder.clone(), first.clone()]);
    let mut sibling = RegionFile::open_writable(folder.join("r.1.0.mca"), true).unwrap();
    sibling
        .write(ChunkPos::new(32, 0), &slot_0(Compression::None, 1, false))
        .unwrap();
    crate::fs_sync::SYNCED.with(|s| s.borrow_mut().clear());
    sibling.sync().unwrap();
    assert_eq!(
        crate::fs_sync::SYNCED.with(|s| s.take()),
        [dir.to_path_buf(), folder]
    );
    // The first region's own name waits for a sync of that region.
    assert_eq!(unsynced_under(&dir), [first]);
}

/// A flush puts the header in the file and leaves the disk to the next sync, which finishes it.
#[test]
fn a_flushed_region_needs_a_sync_until_it_is_synced() {
    let folder = scratch_folder();
    let (mut region, _drive) = sim_region(&folder);
    let chunk = position(region.position, 0);
    region
        .write(chunk, &slot_0(Compression::None, 1, false))
        .unwrap();
    region.flush().unwrap();
    assert!(!region.has_staged_changes() && region.needs_sync());
    region.sync().unwrap();
    assert!(!region.needs_sync());
}

/// A clear whose sync failed is still staged: retried, the clear finds
/// nothing to change, and the region says it has changes to sync.
#[test]
fn a_clear_retried_after_a_failed_sync_is_still_staged() {
    let folder = scratch_folder();
    let (mut region, drive) = sim_region(&folder);
    let chunk = position(region.position, 0);
    region
        .write(chunk, &slot_0(Compression::None, 1, false))
        .unwrap();
    region.sync().unwrap();
    assert!(!region.has_staged_changes());
    assert!(region.clear(chunk, 2).unwrap());
    let ops = drive.borrow().ops;
    drive.borrow_mut().fail = Some(ops);
    assert!(region.sync().is_err());
    assert!(!region.clear(chunk, 3).unwrap());
    assert!(region.has_staged_changes());
    region.sync().unwrap();
    assert!(!region.has_staged_changes());
    assert_eq!(read_cached(&folder, &drive), None);
}

/// A sync whose chunk sectors could not be synced drops the batch: a
/// retry would find those pages clean and write a header naming
/// sectors that never reached the disk. The handle reads the chunk as
/// last committed, and the chunk written again commits.
#[test]
fn a_failed_sector_sync_drops_the_batch_it_could_not_make_durable() {
    let folder = scratch_folder();
    let (mut region, drive) = sim_region(&folder);
    let chunk = position(region.position, 0);
    let synced = || read_image(&folder, drive.borrow().synced_bytes());
    region
        .write(chunk, &slot_0(Compression::None, 1, false))
        .unwrap();
    region.sync().unwrap();
    region
        .write(chunk, &slot_0(Compression::None, 2, false))
        .unwrap();
    // The sync's first operation: the sectors' sync.
    let ops = drive.borrow().ops;
    drive.borrow_mut().fail = Some(ops);
    assert!(region.sync().is_err());
    assert!(!region.has_staged_changes());
    let read = region.read(chunk).unwrap();
    assert_eq!(read.as_ref().and_then(untag_record), Some((0, 1)));
    assert_eq!(region.chunks().collect::<Vec<_>>(), [(chunk, 1)]);
    region.sync().unwrap();
    assert_eq!(synced(), Some((0, 1)));
    region
        .write(chunk, &slot_0(Compression::None, 3, false))
        .unwrap();
    region.sync().unwrap();
    assert_eq!(synced(), Some((0, 3)));
}

/// A handle closed after its header commit failed, the retry in `Drop`
/// failing too: the file holds a header that is not on the disk. The
/// next handle on the file finishes the commit before it writes, so it
/// never writes over a chunk the header on the disk names.
#[test]
fn a_region_reopened_after_a_failed_commit_finishes_it_before_writing() {
    let folder = scratch_folder();
    let (mut region, drive) = sim_region(&folder);
    let first = position(region.position, 0);
    region
        .write(first, &slot_0(Compression::None, 1, false))
        .unwrap();
    region.sync().unwrap();
    region
        .write(first, &slot_0(Compression::None, 2, false))
        .unwrap();
    // The sectors' sync, the header write, then the header's sync,
    // which fails; then the retry in `Drop`: the header write and its
    // sync, which fails too.
    let ops = drive.borrow().ops;
    drive.borrow_mut().fail = Some(ops + 2);
    assert!(region.sync().is_err());
    let ops = drive.borrow().ops;
    drive.borrow_mut().fail = Some(ops + 1);
    drop(region);
    let disk = Disk::Sim(sim::Handle::new(drive.clone()));
    let mut region = RegionFile::from_file(folder.join("r.0.0.mca"), disk, true).unwrap();
    assert!(region.has_staged_changes());
    // A chunk of the same size in another slot: the first free sectors
    // must not be the ones the header on the disk names for slot 0.
    let record = ChunkRecord {
        compression: Compression::None,
        compressed: tagged(1, 3, 100),
        timestamp: 3,
    };
    region.write(position(region.position, 1), &record).unwrap();
    // The header on the disk with every sector written since.
    let image = {
        let drive = drive.borrow();
        let mut bytes = drive.cached();
        bytes[..HEADER].copy_from_slice(&drive.synced_bytes()[..HEADER]);
        bytes
    };
    // The write finished the commit first: the header on the disk is
    // the one the closed handle wrote.
    assert_eq!(read_image(&folder, image), Some((0, 2)));
    region.sync().unwrap();
    assert!(!uncommitted().contains_key(&folder.join("r.0.0.mca")));
}

#[test]
fn a_replaced_region_ignores_the_old_files_pending_header() {
    let dimension = scratch_folder();
    let active = dimension.join("region");
    fs::create_dir(&active).unwrap();
    let path = active.join("r.0.0.mca");
    let (mut original, drive) = sim_region(&active);
    let original_position = position(original.position, 0);
    original
        .write(original_position, &slot_0(Compression::None, 1, false))
        .unwrap();
    let ops = drive.borrow().ops;
    drive.borrow_mut().fail = Some(ops + 2);
    assert!(original.sync().is_err());
    let ops = drive.borrow().ops;
    drive.borrow_mut().fail = Some(ops + 1);
    drop(original);

    let staged = dimension.join("stage/r.0.0.mca");
    let mut replacement = RegionFile::open_writable(&staged, true).unwrap();
    let new_position = position(replacement.position, 1);
    let record = ChunkRecord {
        compression: Compression::None,
        compressed: tagged(1, 7, 100),
        timestamp: 7,
    };
    replacement.write(new_position, &record).unwrap();
    replacement.sync().unwrap();
    drop(replacement);
    fs::rename(staged, &path).unwrap();

    RegionFile::forget_replaced_headers(&dimension.canonicalize().unwrap());
    let mut reopened = RegionFile::open_writable(path, false).unwrap();
    assert!(reopened.read(original_position).unwrap().is_none());
    assert_eq!(
        reopened
            .read(new_position)
            .unwrap()
            .as_ref()
            .and_then(untag_record),
        Some((1, 7))
    );
}

/// A handle closed after its header write failed partway, the retry in
/// `Drop` failing too: the file holds a torn header, one chunk's new
/// entry and the other's old one. The next handle on the file commits
/// the whole header the closed one meant, not the torn one it reads.
#[test]
fn a_region_reopened_after_a_torn_header_write_commits_the_whole_header() {
    let folder = scratch_folder();
    let (mut region, drive) = sim_region(&folder);
    let record = |s, v| ChunkRecord {
        compression: Compression::None,
        compressed: tagged(s, v, 100),
        timestamp: v,
    };
    for s in 0..2 {
        region
            .write(position(region.position, s), &record(s, 1))
            .unwrap();
    }
    region.sync().unwrap();
    for s in 0..2 {
        region
            .write(position(region.position, s), &record(s, 2))
            .unwrap();
    }
    // The sectors' sync, then the header write: only slot 0's entry
    // reaches the file. Then the retry in `Drop`: its header write fails.
    let ops = drive.borrow().ops;
    drive.borrow_mut().tear = Some((ops + 1, 4));
    assert!(region.sync().is_err());
    let ops = drive.borrow().ops;
    drive.borrow_mut().fail = Some(ops);
    drop(region);
    let disk = Disk::Sim(sim::Handle::new(drive.clone()));
    let mut region = RegionFile::from_file(folder.join("r.0.0.mca"), disk, true).unwrap();
    region
        .write(position(region.position, 2), &record(2, 3))
        .unwrap();
    region.sync().unwrap();
    // Read back as written, with no pending header to stand in for it.
    assert!(!uncommitted().contains_key(&folder.join("r.0.0.mca")));
    let synced = drive.borrow().synced_bytes();
    // Each chunk's new version, under its own timestamp.
    assert_eq!(
        read_image_slots(&folder, synced, 3),
        [(Some((0, 2)), 2), (Some((1, 2)), 2), (Some((2, 3)), 3)]
    );
}

/// A read-only handle opened while a closed handle's header commit is
/// pending reads through that header but does not take the commit over:
/// once a writer has committed a newer header, the reader's close leaves
/// nothing for the next handle to replay over it.
#[test]
fn a_read_only_handle_reads_a_pending_header_without_taking_its_commit() {
    let folder = scratch_folder();
    let (mut region, drive) = sim_region(&folder);
    let record = |s, v| ChunkRecord {
        compression: Compression::None,
        compressed: tagged(s, v, 100),
        timestamp: v,
    };
    let open = |writable| {
        let disk = Disk::Sim(sim::Handle::new(drive.clone()));
        RegionFile::from_file(folder.join("r.0.0.mca"), disk, writable).unwrap()
    };
    region
        .write(position(region.position, 0), &record(0, 1))
        .unwrap();
    region.sync().unwrap();
    region
        .write(position(region.position, 0), &record(0, 2))
        .unwrap();
    // The sectors' sync, then the header write fails, and so does the
    // retry in `Drop`: the header naming version 2 is left pending.
    let ops = drive.borrow().ops;
    drive.borrow_mut().fail = Some(ops + 1);
    assert!(region.sync().is_err());
    let ops = drive.borrow().ops;
    drive.borrow_mut().fail = Some(ops);
    drop(region);
    assert!(uncommitted().contains_key(&folder.join("r.0.0.mca")));

    let mut reader = open(false);
    assert!(!reader.has_staged_changes());
    let read = reader.read(position(reader.position, 0)).unwrap();
    assert_eq!(read.as_ref().and_then(untag_record), Some((0, 2)));
    // A writer commits the pending header, then a newer one, and reuses
    // version 2's sectors once that one is synced.
    let mut writer = open(true);
    for (s, v) in [(0, 3), (1, 1)] {
        writer
            .write(position(writer.position, s), &record(s, v))
            .unwrap();
    }
    writer.sync().unwrap();
    writer
        .write(position(writer.position, 2), &record(2, 1))
        .unwrap();
    writer.sync().unwrap();
    drop(writer);
    // The reader's close: a write on its read-only file fails.
    let ops = drive.borrow().ops;
    drive.borrow_mut().fail = Some(ops);
    drop(reader);
    drive.borrow_mut().fail = None;

    assert!(!uncommitted().contains_key(&folder.join("r.0.0.mca")));
    let synced = drive.borrow().synced_bytes();
    assert_eq!(
        read_image_slots(&folder, synced, 3),
        [(Some((0, 3)), 3), (Some((1, 1)), 1), (Some((2, 1)), 1)]
    );
}

/// A damaged chunk's place reaches into a healthy one's: replacing the first must not give the second's sector away.
#[test]
fn replacing_a_chunk_leaves_a_sector_another_chunk_shares() {
    let folder = scratch_folder();
    let path = folder.join("r.0.0.mca");
    let record = |byte: u8| ChunkRecord {
        compression: Compression::None,
        compressed: vec![byte; 100],
        timestamp: 1,
    };
    let [damaged, healthy] = [0, 1].map(|x| ChunkPos::new(x, 0));
    let mut region = RegionFile::open_writable(&path, true).unwrap();
    region.write(damaged, &record(1)).unwrap();
    region.write(healthy, &record(2)).unwrap();
    region.sync().unwrap();
    drop(region);
    // The first chunk claims sectors 2 and 3; the second is in 3.
    let mut bytes = fs::read(&path).unwrap();
    assert_eq!(bytes[..8], [0, 0, 2, 1, 0, 0, 3, 1]);
    bytes[3] = 2;
    fs::write(&path, bytes).unwrap();

    let mut region = RegionFile::open_writable(&path, false).unwrap();
    region.write(damaged, &record(3)).unwrap();
    region.sync().unwrap();
    for x in 2..6 {
        region
            .write(ChunkPos::new(x, 0), &record(x as u8 + 2))
            .unwrap();
    }
    region.sync().unwrap();
    drop(region);
    let mut region = RegionFile::open(&path).unwrap();
    let read = |region: &mut RegionFile, x| region.read(ChunkPos::new(x, 0)).unwrap().unwrap();
    assert_eq!(read(&mut region, 1).compressed, vec![2; 100]);
    assert_eq!(read(&mut region, 0).compressed, vec![3; 100]);
    for x in 2..6 {
        assert_eq!(read(&mut region, x).compressed, vec![x as u8 + 2; 100]);
    }
    // The sector only the damaged chunk had is used again.
    assert_eq!(region.offsets[2] >> 8, 2);
}

/// The folder is listed once instead of a removal tried for every inline
/// chunk, and that leaves the folder as removing each would: files no stub
/// names go, before and after the listing, other regions' files stay, and
/// an `.mcc` this handle writes after it goes when its chunk is inline again.
#[test]
fn unused_externals_go_without_a_removal_for_every_chunk() {
    let dir = scratch_folder();
    let path = dir.join("r.-1.0.mca");
    let region_position = ChunkPos::new(-1, 0);
    let record = |fill: u8, len: usize| ChunkRecord {
        compression: Compression::None,
        compressed: vec![fill; len],
        timestamp: u32::from(fill),
    };
    let externals = || {
        let mut names: Vec<_> = fs::read_dir(&*dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .filter(|name| name.ends_with(".mcc"))
            .collect();
        names.sort();
        names
    };
    // Left by a crash: before the listing, right after it, and the last slot.
    let leftovers = [3, REMOVALS_BEFORE_LISTING as usize, 1023];
    for i in leftovers {
        fs::write(external_path(&dir, position(region_position, i)), b"old").unwrap();
    }
    for name in ["c.5.0.mcc", "c.x.0.mcc"] {
        fs::write(dir.join(name), b"not this region's").unwrap();
    }
    let mut region = RegionFile::open_writable(&path, true).unwrap();
    for batch in 0..16 {
        for i in batch * 64..(batch + 1) * 64 {
            region
                .write(position(region_position, i), &record(1, 10))
                .unwrap();
        }
        region.sync().unwrap();
    }
    assert_eq!(externals(), ["c.5.0.mcc", "c.x.0.mcc"]);
    // The first ones, the listing, and the two leftovers it found.
    assert_eq!(region.removals_tried, REMOVALS_BEFORE_LISTING + 3);

    let chunk = position(region_position, 500);
    region.write(chunk, &record(2, 256 * SECTOR)).unwrap();
    region.sync().unwrap();
    assert!(external_path(&dir, chunk).exists());
    region.write(chunk, &record(3, 10)).unwrap();
    region.sync().unwrap();
    assert!(!external_path(&dir, chunk).exists());
    // Written oversized and inline in one batch, then oversized and cleared.
    region.write(chunk, &record(4, 256 * SECTOR)).unwrap();
    region.write(chunk, &record(5, 10)).unwrap();
    region.sync().unwrap();
    assert!(!external_path(&dir, chunk).exists());
    region.write(chunk, &record(6, 256 * SECTOR)).unwrap();
    region.sync().unwrap();
    region.clear(chunk, 7).unwrap();
    region.sync().unwrap();
    assert_eq!(externals(), ["c.5.0.mcc", "c.x.0.mcc"]);
    drop(region);
}

/// The slots a folder listing clears: any file name `remove_file` could match
/// counts as there, whatever its case or kind.
#[test]
fn a_folder_listing_clears_only_slots_without_an_mcc() {
    let dir = scratch_folder();
    fs::write(dir.join("c.0.0.mcc"), b"").unwrap();
    fs::write(dir.join("C.31.1.MCC"), b"").unwrap();
    fs::create_dir(dir.join("c.31.31.mcc")).unwrap();
    for other in ["c.32.0.mcc", "c.-1.0.mcc", ".c.2.0.mcc.tmp", "r.0.0.mca"] {
        fs::write(dir.join(other), b"").unwrap();
    }
    let absent = slots_without_external(&dir, ChunkPos::new(0, 0)).unwrap();
    let there: Vec<usize> = (0..1024)
        .filter(|i| absent[i / 64] & (1u64 << (i % 64)) == 0)
        .collect();
    assert_eq!(there, [0, 63, 1023]);
    assert!(slots_without_external(&dir.join("gone"), ChunkPos::new(0, 0)).is_err());
}

/// [`HeldChunks`] follows the header in memory through writes, a batch dropped
/// by a failed sync, and a reopened file; a cleared chunk counts as held until
/// the clear is in the file.
#[test]
fn held_chunks_follow_the_header_in_memory() {
    let folder = scratch_folder();
    let (mut region, drive) = sim_region(&folder);
    let held = region.held_chunks();
    let check = |region: &RegionFile, want: &[usize]| {
        let found: Vec<usize> = (0..1024)
            .filter(|&i| held.holds(position(region.position, i)))
            .collect();
        assert_eq!(found, want);
        assert!((0..1024).all(|i| region.offsets[i] == 0 || found.contains(&i)));
    };
    check(&region, &[]);
    for i in [0, 63, 64, 1023] {
        region
            .write(
                position(region.position, i),
                &slot_0(Compression::None, 1, i == 64),
            )
            .unwrap();
    }
    check(&region, &[0, 63, 64, 1023]);
    region.sync().unwrap();
    region.clear(position(region.position, 63), 2).unwrap();
    region
        .write(
            position(region.position, 5),
            &slot_0(Compression::None, 2, false),
        )
        .unwrap();
    check(&region, &[0, 5, 63, 64, 1023]);
    // The sectors can't be synced: the batch is dropped.
    let next = drive.borrow().ops;
    drive.borrow_mut().fail = Some(next);
    assert!(region.sync().is_err());
    check(&region, &[0, 63, 64, 1023]);
    region.clear(position(region.position, 64), 3).unwrap();
    check(&region, &[0, 63, 64, 1023]);
    region.sync().unwrap();
    check(&region, &[0, 63, 1023]);

    let disk = Disk::Sim(sim::Handle::new(drive.clone()));
    let reopened = RegionFile::from_file(folder.join("r.0.0.mca"), disk, false).unwrap();
    let held = reopened.held_chunks();
    for i in 0..1024 {
        assert_eq!(
            held.holds(position(region.position, i)),
            [0, 63, 1023].contains(&i),
            "slot {i}"
        );
    }
}

#[cfg(unix)]
#[test]
fn an_external_metadata_error_is_not_a_missing_record() {
    let dir = scratch_folder();
    let path = dir.join("r.0.0.mca");
    let (chunk, mcc) = (ChunkPos::new(3, 4), dir.join("c.3.4.mcc"));
    let mut region = RegionFile::open_writable(&path, true).unwrap();
    region
        .write(
            chunk,
            &ChunkRecord {
                compression: Compression::None,
                compressed: vec![7; 256 * SECTOR],
                timestamp: 7,
            },
        )
        .unwrap();
    region.sync().unwrap();
    fs::remove_file(&mcc).unwrap();
    assert!(region.read(chunk).unwrap().is_none());
    std::os::unix::fs::symlink(&mcc, &mcc).unwrap();
    assert!(region.read(chunk).is_err());
}

/// `nbt_entries` against `nbt`: the named entries alone, and the same records refused.
#[test]
fn chosen_entries_are_the_whole_reads_and_damage_is_refused_alike() {
    let root = NamedTag {
        name: "".into(),
        tag: Tag::compound([
            ("DataVersion", Tag::Int(4997)),
            (
                "sections",
                Tag::List(vec![Tag::compound([
                    ("Y", Tag::Byte(-4)),
                    ("BlockLight", Tag::ByteArray(vec![7; 64])),
                    ("data", Tag::LongArray(vec![-1; 9])),
                ])]),
            ),
            (
                "structures",
                Tag::compound([(
                    "starts",
                    Tag::compound([("minecraft:mineshaft", Tag::Int(3))]),
                )]),
            ),
            ("Status", Tag::String("minecraft:full".into())),
        ]),
    };
    let keys = ["DataVersion", "structures", "absent"];
    let bytes = nbt::write_named(&root, Limits::saved()).unwrap();
    let record =
        |bytes: &[u8]| ChunkRecord::from_bytes(bytes, Compression::Zlib, 0).expect("record");
    let chosen = record(&bytes).nbt_entries(Limits::saved(), &keys).unwrap();
    let Tag::Compound(entries) = &chosen.tag else {
        panic!("a compound")
    };
    assert_eq!(entries.len(), 2);
    for key in ["DataVersion", "structures"] {
        assert_eq!(chosen.tag.get(key), root.tag.get(key), "{key}");
    }
    // Cut at every byte, and each byte set to a tag type nothing has or to a negative length.
    let agree = |bytes: &[u8], what: &str| {
        let whole = record(bytes).nbt(Limits::saved());
        let chosen = record(bytes).nbt_entries(Limits::saved(), &keys);
        assert_eq!(whole.is_ok(), chosen.is_ok(), "{what}");
        if let (Ok(whole), Ok(chosen)) = (whole, chosen) {
            for key in keys {
                assert_eq!(chosen.tag.get(key), whole.tag.get(key), "{what}: {key}");
            }
        }
    };
    for at in 0..bytes.len() {
        agree(&bytes[..at], &format!("cut at {at}"));
        for value in [0, 1, 13, 0xff] {
            let mut damaged = bytes.clone();
            damaged[at] = value;
            agree(&damaged, &format!("{value} at {at}"));
        }
    }
    // A root that is no compound has no entries.
    agree(&[3, 0, 0, 0, 0, 0, 5], "an int");
}
