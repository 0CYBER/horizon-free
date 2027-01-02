//! Saved chunks for far readers: far terrain's sampling threads and a
//! player's far ring (`lan::far`).
//!
//! A far read stays out of the gameplay region cache: the far view spans
//! more region files than the cache keeps open, and would push the ones the
//! game plays in out of it. It opened the region file for each chunk
//! instead, which reads the file's 8 KiB header for a record about as long
//! (#6386: tens of gigabytes read under a far view). The header is kept
//! here, one a region, and a far read opens the file for the record alone.
//!
//! A kept header is only good until the region is written: a write moves the
//! chunk and frees its old sectors, which the next chunk written can take
//! (`RegionFile::write`). So each region has a write stamp, in the cache the
//! writer goes through (`writing`), and a far read uses a kept header only
//! where the stamp says that nothing was written since it was read.
use super::{far_decode::FarDecoder, *};
use horizon_world::region::RegionHeader;
use std::time::{Duration, Instant};

/// How long a far read trusts a kept header that this process did not write
/// under: what another program saved shows in the far view this long after.
const HEADER_TTL: Duration = Duration::from_secs(10);
/// The kept headers (8 KiB each) past which the ones too old to be used
/// again are dropped.
const KEPT_HEADERS: usize = 256;

/// A region file's header, `None` without the file, as of `checked` and read
/// while the region's write stamp was `written`.
struct FarRegion {
    checked: Instant,
    written: u64,
    header: Option<Arc<RegionHeader>>,
}

#[derive(Default)]
pub(super) struct FarRegions(Mutex<crate::fast_hash::FxHashMap<(i32, i32), FarRegion>>);

/// The writer at work on a region, from `writing` until it is dropped.
pub(super) struct Writing<'a>(&'a RegionCache, (i32, i32));

/// Count a step of the writer on a region: once before it writes the region's
/// chunks and once when it is done with them, also when a write failed. The
/// stamp is odd while they are being written, and never comes back to a value
/// it had: a header read under one stamp is right for as long as the stamp
/// stays.
fn mark_written(cache: &RegionCache, region: (i32, i32)) {
    if let Ok(mut cache) = cache.lock() {
        *cache.written.entry(region).or_default() += 1;
    }
}
pub(super) fn writing(cache: &RegionCache, region: (i32, i32)) -> Writing<'_> {
    mark_written(cache, region);
    Writing(cache, region)
}
impl Drop for Writing<'_> {
    fn drop(&mut self) {
        mark_written(self.0, self.1);
    }
}

impl FarRegions {
    /// Drops all kept 8 KiB region headers and shrinks backing storage.
    pub(super) fn clear(&self) {
        if let Ok(mut regions) = self.0.lock() {
            regions.clear();
            regions.shrink_to_fit();
        }
    }

    /// The chunk's record at the place the region's kept header gives it. The
    /// header is read from `path` where none is kept, or the kept one is
    /// older than `HEADER_TTL` or was read under another stamp than `written`.
    fn read(
        &self,
        chunk: ChunkPos,
        written: u64,
        path: impl FnOnce() -> PathBuf,
    ) -> Option<ChunkRecord> {
        let region = (chunk.x >> 5, chunk.z >> 5);
        self.header(region, written, path)?.read_chunk(chunk).ok()?
    }

    /// The region's kept header, read again as `read` says.
    fn header(
        &self,
        region: (i32, i32),
        written: u64,
        path: impl FnOnce() -> PathBuf,
    ) -> Option<Arc<RegionHeader>> {
        {
            let mut regions = self.0.lock().unwrap();
            match regions.get(&region) {
                Some(kept) if kept.written == written && kept.checked.elapsed() < HEADER_TTL => {
                    kept.header.clone()
                }
                _ => {
                    if regions.len() >= KEPT_HEADERS {
                        regions.retain(|_, kept| kept.checked.elapsed() < HEADER_TTL);
                    }
                    let header = RegionHeader::read(path()).ok().map(Arc::new);
                    let kept = FarRegion {
                        checked: Instant::now(),
                        written,
                        header: header.clone(),
                    };
                    regions.insert(region, kept);
                    header
                }
            }
        }
    }
}

/// What a far read of a chunk found ([`SaveDir::read_far`]).
pub enum FarRead {
    Full(Box<Chunk>),
    /// Saved before it was full or lit: so until its region is written again.
    Unfinished,
    /// Not saved, or not readable just now.
    Unread,
}

/// A bit for each chunk of a region.
pub type RegionBits = [u64; 16];

/// The word and the bit of chunk `x z` in its region's [`RegionBits`].
pub fn region_bit(x: i32, z: i32) -> (usize, u64) {
    let i = ((z & 31) * 32 + (x & 31)) as usize;
    (i / 64, 1 << (i % 64))
}

/// What a region file doesn't hold, read from its header alone.
pub struct Unsaved {
    /// The same for as long as no chunk of the region was written.
    pub revision: u64,
    /// The chunks neither in the file nor on their way to it.
    pub unsaved: RegionBits,
    /// The chunks on their way to it: whatever the file says of them is about to change.
    pub queued: RegionBits,
}

impl SaveDir {
    /// What the region of chunk `x z` doesn't hold. `None` when its header can't say: it is being written,
    /// or the saves are not region files.
    pub fn far_unsaved(&self, x: i32, z: i32) -> Option<Unsaved> {
        use std::hash::Hasher;
        if self.backend.is_some() {
            return None;
        }
        let region = (x >> 5, z >> 5);
        // Before the header: a chunk leaves the queue only once it is in the file.
        let mut queued = RegionBits::default();
        for &(folder, x, z) in self.pending.lock().ok()?.keys() {
            if folder == Folder::Region && (x >> 5, z >> 5) == region {
                let (word, bit) = region_bit(x, z);
                queued[word] |= bit;
            }
        }
        let stamp = || {
            let cache = self.regions.lock().ok()?;
            Some(cache.written.get(&region).copied().unwrap_or(0))
        };
        let before = stamp()?;
        if before & 1 == 1 {
            return None;
        }
        let path = || self.region_path("region", region.0, region.1);
        let header = self.far_regions.header(region, before, path);
        let mut unsaved = RegionBits::default();
        let mut revision = crate::fast_hash::FxHasher::default();
        revision.write_u64(before);
        for z in 0..32 {
            for x in 0..32 {
                let at = ChunkPos::new(region.0 * 32 + x, region.1 * 32 + z);
                let saved = header.as_ref().and_then(|header| header.timestamp(at));
                revision.write_u64(saved.map_or(u64::MAX, u64::from));
                let (word, bit) = region_bit(x, z);
                if saved.is_none() && queued[word] & bit == 0 {
                    unsaved[word] |= bit;
                }
            }
        }
        (stamp()? == before).then(|| Unsaved {
            revision: revision.finish(),
            unsaved,
            queued,
        })
    }

    /// The saved chunk `x z` for a far reader, brought to the current
    /// version: its queued write, else its record in the region file. `None`
    /// for a chunk not saved, without opening a file where there is none.
    pub(super) fn far_record(&self, x: i32, z: i32) -> Option<NamedTag> {
        let pending = self
            .pending
            .lock()
            .ok()?
            .get(&(Folder::Region, x, z))
            .map(|(_, record)| record.clone());
        if let Some(record) = pending {
            return record.tag().map(|tag| (*tag).clone());
        }
        let mut root = self.far_region_record(x, z)?;
        self.upgrade_record(Folder::Region, &mut root).ok()?;
        Some(root)
    }

    /// When chunk `x z`'s region record was written, as a far read finds it;
    /// None while its region is being written, or for a chunk not saved.
    pub(super) fn far_timestamp(&self, x: i32, z: i32) -> Option<u32> {
        self.far_saved_at(x, z).flatten()
    }

    /// `far_timestamp`, telling its two answers apart: `Some(None)` for a
    /// chunk not saved, and `None` while its region is being written, when
    /// nothing can be said about the chunk without reading it.
    pub(super) fn far_saved_at(&self, x: i32, z: i32) -> Option<Option<u32>> {
        let region = (x >> 5, z >> 5);
        let stamp = || {
            let cache = self.regions.lock().ok()?;
            Some(cache.written.get(&region).copied().unwrap_or(0))
        };
        let before = stamp()?;
        if before & 1 == 1 {
            return None;
        }
        let path = || self.region_path("region", region.0, region.1);
        let timestamp = self
            .far_regions
            .header(region, before, path)
            .and_then(|header| header.timestamp(ChunkPos::new(x, z)));
        (stamp()? == before).then_some(timestamp)
    }

    fn far_region_record(&self, x: i32, z: i32) -> Option<NamedTag> {
        if let Some(backend) = &self.backend {
            return backend.read_tag("region", x, z).ok()?;
        }
        if let Some(record) = self.far_stored(x, z) {
            return record?.nbt(Limits::default()).ok();
        }
        // The region is being written, or was a moment ago. The writer's own
        // open file is in the gameplay cache, and exact under its lock.
        read_region_record(&self.root, &self.regions, None, "region", x, z).ok()?
    }

    /// Chunk `x z` decoded from its region file's bytes (`far_decode`); `None` for one that
    /// `far_record` is to read.
    pub(super) fn far_decoded(&self, x: i32, z: i32, decoder: &FarDecoder<'_>) -> Option<Chunk> {
        if self.backend.is_some()
            || (self.pending.lock().ok()?).contains_key(&(Folder::Region, x, z))
        {
            return None;
        }
        let record = self.far_stored(x, z)??;
        (record.decoded(decoder.limits, |bytes| decoder.decode(bytes))).ok()?
    }

    /// Chunk `x z`'s record in its region file, `Some(None)` for a chunk not saved and `None`
    /// while the region is being written.
    fn far_stored(&self, x: i32, z: i32) -> Option<Option<ChunkRecord>> {
        let region = (x >> 5, z >> 5);
        let stamp = || {
            let cache = self.regions.lock().ok()?;
            Some(cache.written.get(&region).copied().unwrap_or(0))
        };
        let before = stamp()?;
        if before & 1 == 0 {
            let path = || self.region_path("region", region.0, region.1);
            let record = self.far_regions.read(ChunkPos::new(x, z), before, path);
            // The same stamp after the read: no write began since the header
            // was read, so the chunk was where the header says all along.
            if stamp()? == before {
                return Some(record);
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn save_dir(name: &str) -> (PathBuf, SaveDir) {
        let dir = std::env::temp_dir().join(format!("horizon-far-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        (dir.clone(), SaveDir::new(dir, LevelShape::OVERWORLD))
    }
    /// A current record that says which chunk it is and which of its saves.
    fn record((x, z): (i32, i32), version: i32) -> Record {
        Record::Tag(Arc::new(NamedTag {
            name: "".into(),
            tag: Tag::compound([
                ("DataVersion", Tag::Int(WORLD_DATA_VERSION)),
                ("xPos", Tag::Int(x)),
                ("zPos", Tag::Int(z)),
                ("version", Tag::Int(version)),
            ]),
        }))
    }
    fn write(save: &SaveDir, records: &[((i32, i32), &Record)]) {
        write_region_records(&save.root, &save.regions, "region", None, records).unwrap();
    }
    /// What a far read finds for the chunk: `(xPos, zPos, version)`.
    fn far(save: &SaveDir, (x, z): (i32, i32)) -> Option<(i64, i64, i64)> {
        let root = save.far_record(x, z)?;
        let field = |name| number(root.tag.get(name)).unwrap();
        Some((field("xPos"), field("zPos"), field("version")))
    }

    /// A region without a file holds nothing. A chunk queued is not called unsaved before it is in the file,
    /// and a write changes the revision.
    #[test]
    fn a_region_header_tells_the_chunks_not_saved() {
        let (dir, save) = save_dir("unsaved");
        let has = |bits: &RegionBits, (x, z)| {
            let (word, bit) = region_bit(x, z);
            bits[word] & bit != 0
        };
        let (a, b) = ((-3, 5), (-4, 5));
        let none = save.far_unsaved(a.0, a.1).unwrap();
        assert_eq!(none.unsaved, [u64::MAX; 16]);
        write(&save, &[(a, &record(a, 1))]);
        save.pending
            .lock()
            .unwrap()
            .insert((Folder::Region, b.0, b.1), (0, record(b, 1)));
        let one = save.far_unsaved(b.0, b.1).unwrap();
        assert!(!has(&one.unsaved, a) && !has(&one.queued, a));
        assert!(!has(&one.unsaved, b) && has(&one.queued, b));
        assert!(has(&one.unsaved, (-5, 5)));
        assert_ne!(one.revision, none.revision);
        assert_eq!(save.far_unsaved(a.0, a.1).unwrap().revision, one.revision);
        let _ = fs::remove_dir_all(dir);
    }

    /// The writer puts a chunk in the first free sectors and then frees its
    /// old ones: the header kept from before names a place that now holds
    /// another chunk.
    #[test]
    fn a_far_read_finds_a_chunk_where_the_writer_moved_it() {
        let (dir, save) = save_dir("moved");
        let (a, b, c) = ((3, 5), (4, 5), (5, 5));
        assert_eq!(far(&save, a), None);
        // The region's first chunk: the sector after the header.
        write(&save, &[(a, &record(a, 1))]);
        assert_eq!(far(&save, a), Some((3, 5, 1)), "saved since the last read");
        assert_eq!(far(&save, b), None);
        // `a` moves to the next free sector, and `b` takes the one it left.
        write(&save, &[(a, &record(a, 2)), (b, &record(b, 1))]);
        assert_eq!(far(&save, a), Some((3, 5, 2)));
        assert_eq!(far(&save, b), Some((4, 5, 1)));
        // `a` is gone, and `c` takes its sector.
        write(&save, &[(a, &Record::Delete), (c, &record(c, 1))]);
        assert_eq!(far(&save, a), None);
        assert_eq!(far(&save, c), Some((5, 5, 1)));
        assert_eq!(far(&save, b), Some((4, 5, 1)));
        let _ = fs::remove_dir_all(&dir);
    }

    /// A record the NBT writer refuses (nested past its depth bound) is
    /// reported, and the valid chunks of its batch are still written.
    #[test]
    fn a_record_that_cannot_be_encoded_does_not_drop_its_batch() {
        let (dir, save) = save_dir("unencodable");
        let (good, bad, other) = ((3, 5), (4, 5), (5, 5));
        let mut deep = Tag::compound([("bottom", Tag::Int(1))]);
        for _ in 0..Limits::saved().max_depth {
            deep = Tag::compound([("nested", deep)]);
        }
        let bad_record = Record::Tag(Arc::new(NamedTag {
            name: "".into(),
            tag: Tag::compound([
                ("DataVersion", Tag::Int(WORLD_DATA_VERSION)),
                ("xPos", Tag::Int(bad.0)),
                ("zPos", Tag::Int(bad.1)),
                ("version", Tag::Int(1)),
                ("block_entities", Tag::List(vec![deep])),
            ]),
        }));
        let batch = [
            (good, &record(good, 1)),
            (bad, &bad_record),
            (other, &record(other, 1)),
        ];
        let result = write_region_records(&save.root, &save.regions, "region", None, &batch);
        let message = result.unwrap_err().to_string();
        assert!(message.contains("4,5"), "{message}");
        assert_eq!(far(&save, good), Some((3, 5, 1)));
        assert_eq!(far(&save, other), Some((5, 5, 1)));
        assert_eq!(far(&save, bad), None);
        let _ = fs::remove_dir_all(&dir);
    }

    /// #6386: each far read opened the region file, and so read its 8 KiB
    /// header again, for a record that is about as long.
    #[cfg(target_os = "linux")]
    #[test]
    fn far_reads_of_a_region_read_its_header_once() {
        // The bytes this thread asked the system for (`man 5 proc_pid_io`).
        let read_so_far = || -> Option<u64> {
            let io = fs::read_to_string("/proc/thread-self/io").ok()?;
            let line = io.lines().find_map(|line| line.strip_prefix("rchar:"))?;
            line.trim().parse().ok()
        };
        if read_so_far().is_none() {
            return;
        }
        let (dir, save) = save_dir("bytes");
        let chunks: Vec<(i32, i32)> = (0..64).map(|i| (-32 + i % 8, 64 + i / 8)).collect();
        let records: Vec<Record> = chunks.iter().map(|&at| record(at, 1)).collect();
        let batch: Vec<_> = chunks.iter().copied().zip(&records).collect();
        write(&save, &batch);
        let file = fs::metadata(save.region_path("region", -1, 2))
            .unwrap()
            .len();
        assert!(
            file >= 8192 + 64 * 4096,
            "a sector a chunk after the header"
        );

        let before = read_so_far().unwrap();
        for &(x, z) in &chunks {
            assert_eq!(far(&save, (x, z)), Some((x.into(), z.into(), 1)));
        }
        let read = read_so_far().unwrap() - before;
        // The header once and a sector a record: the file, and what reading the
        // counter itself takes. A second header is 8 KiB more.
        assert!(
            read < file + 8192,
            "64 far reads took {read} bytes from a region file of {file}"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    /// Two chunks that the writer keeps moving into each other's old sectors,
    /// read meanwhile: a far read may find either save of a chunk, never the
    /// other chunk.
    #[test]
    fn far_reads_meet_no_other_chunk_while_the_writer_moves_them() {
        let (dir, save) = save_dir("moving");
        let save = Arc::new(save);
        let (a, b) = ((-7, 40), (-6, 40));
        write(&save, &[(a, &record(a, 0)), (b, &record(b, 0))]);
        let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let readers: Vec<_> = (0..3)
            .map(|_| {
                let (save, done) = (save.clone(), done.clone());
                std::thread::spawn(move || {
                    let mut reads = 0u32;
                    while !done.load(Ordering::Relaxed) {
                        for at in [a, b] {
                            let (x, z, _) = far(&save, at).expect("a saved chunk");
                            assert_eq!((x, z), (at.0.into(), at.1.into()));
                            reads += 1;
                        }
                    }
                    reads
                })
            })
            .collect();
        for version in 1..=200 {
            write(&save, &[(a, &record(a, version)), (b, &record(b, version))]);
        }
        done.store(true, Ordering::Relaxed);
        for reader in readers {
            assert!(reader.join().expect("a far read met another chunk") > 0);
        }
        assert_eq!(far(&save, a), Some((-7, 40, 200)));
        assert_eq!(far(&save, b), Some((-6, 40, 200)));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn clear_empties_and_shrinks_kept_headers() {
        let regions = FarRegions::default();
        {
            let mut guard = regions.0.lock().unwrap();
            for i in 0..64 {
                guard.insert(
                    (i, 0),
                    FarRegion {
                        checked: Instant::now(),
                        written: 0,
                        header: None,
                    },
                );
            }
            assert!(guard.capacity() >= 64);
        }
        regions.clear();
        let guard = regions.0.lock().unwrap();
        assert!(guard.is_empty());
        assert_eq!(guard.capacity(), 0);
    }
}
