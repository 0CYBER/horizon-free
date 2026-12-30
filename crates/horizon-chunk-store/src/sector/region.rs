//! One region file: its in-memory index, its free space, and the steps of a flush.
//!
//! Readers snapshot an index entry before reading its payload. Index locks do not
//! cover file I/O or a sync. If an extent was recycled, the reader checks the table
//! generation before reporting a checksum failure.
use super::{
    alloc::{Alloc, extent_end},
    format::{
        self, COPY_BYTES, HEADER_BYTES, Root, SLOTS, Tables, encode_index, pack, record_hash,
        slot_offset, unpack,
    },
};
use crate::{
    Key,
    vfs::{VFile, WriteClass},
};
use std::{
    cell::RefCell,
    collections::HashMap,
    io,
    sync::{
        Arc, Mutex, RwLock,
        atomic::{
            AtomicU64,
            Ordering::{Relaxed, SeqCst},
        },
    },
};

pub fn corrupt(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

/// The entries of one kind: `w0, w1` per chunk slot (see `format::pack`).
type EntrySnapshot = ((u64, u64), u64);
pub struct KindTable(RwLock<Box<[EntrySnapshot]>>);

impl KindTable {
    fn new() -> Self {
        Self(RwLock::new(vec![((0, 0), 0); SLOTS].into_boxed_slice()))
    }
    pub fn load(&self, slot: usize) -> (u64, u64) {
        self.0.read().unwrap()[slot].0
    }
    fn snapshot(&self, slot: usize) -> ((u64, u64), u64) {
        self.0.read().unwrap()[slot]
    }
    /// Every entry's `(w0, w1)` under one read lock, instead of one lock per slot.
    fn entries(&self) -> Vec<(u64, u64)> {
        self.0.read().unwrap().iter().map(|e| e.0).collect()
    }
    fn store(&self, slot: usize, entry: (u64, u64)) {
        let mut entries = self.0.write().unwrap();
        let (stored, generation) = &mut entries[slot];
        *stored = entry;
        *generation = generation.wrapping_add(1);
    }
}

/// The flush a root belongs to, and the last flush completed before it.
#[derive(Clone, Copy, Debug)]
pub struct Epoch {
    pub flush: u64,
    pub committed: u64,
}

/// The highest `flush` and `committed` any readable root of a region file states.
pub fn root_claims(file: &dyn VFile, rx: i32, rz: i32) -> io::Result<Epoch> {
    let mut header = vec![0u8; HEADER_BYTES as usize];
    file.read_at(&mut header, 0)?;
    Ok((0..4)
        .filter_map(|c| Root::decode(&header[c * COPY_BYTES..(c + 1) * COPY_BYTES], rx, rz))
        .fold(
            Epoch {
                flush: 0,
                committed: 0,
            },
            |claims, root| Epoch {
                flush: claims.flush.max(root.flush),
                committed: claims.committed.max(root.committed),
            },
        ))
}

/// Where the root of the next flush goes, and what it will release once durable.
struct Staged {
    slot: usize,
    index: (u32, u32),
}

pub struct RegionWriter {
    alloc: Alloc,
    /// Per kind, the slots whose entry changed since the durable root. Their current
    /// extent is not referenced by the durable root, so it can be freed at once.
    changed: HashMap<u8, [u64; SLOTS / 64]>,
    /// Extents of the durable root that newer writes replaced: free once the flush that
    /// replaces the durable root has synced the file, so the durable root stays whole
    /// until then.
    pending_free: Vec<(u32, u32)>,
    /// The slot holding the durable root. The next root goes to the other slot.
    durable_slot: Option<usize>,
    /// The durable root's index extent `(unit, units)`.
    durable_index: Option<(u32, u32)>,
    /// Highest root sequence number seen in or written to this file.
    max_seq: u64,
    staged: Option<Staged>,
    /// This region began writing a root since its last flush (it may have failed part
    /// way). Only then does the slot beside the durable root hold a root of this
    /// session; otherwise it holds the newest root the file was opened with, which a
    /// region opened with fallbacks still reads records from.
    root_written: bool,
    /// The slot the next root goes to and its bytes as the file was opened, when that
    /// slot holds the newest root and this region was opened with some of its records
    /// taken from the root before it: the repair root goes over it. A wipe puts these
    /// bytes back, so a failed flush leaves the file as it was opened rather than lose
    /// the records only that root has. Dropped once a flush has made a root durable.
    displaced: Option<(usize, Vec<u8>)>,
    /// Written since the last flush.
    pub dirty: bool,
    /// The index this region was opened with passed its checksum, yet places records
    /// over the header, past the address space, or over one another: a bug wrote it.
    /// Freeing the space of one such record would hand out space another entry still
    /// points into, and a later write would destroy that record. So this region frees
    /// nothing until it is rewritten whole, and maintenance leaves it alone; reads go
    /// on and check every record.
    pub suspect: bool,
}

pub struct Region {
    pub rx: i32,
    pub rz: i32,
    pub file: Arc<dyn VFile>,
    pub shift: u32,
    /// Kind tables by kind, grown only to the highest kind in use: entry
    /// `kind` is `Some` once a table exists for it. A region normally holds
    /// only the chunk/entities/poi kinds, so this stays a few entries instead
    /// of reserving a locked slot for all 256 kinds in every open region.
    tables: RwLock<Vec<Option<Arc<KindTable>>>>,
    /// Set when the committed index fails its checksum: every access is an error.
    pub damaged: Option<String>,
    /// No record of this file lies past this many bytes: the file's length at open,
    /// raised before each write. A read checks an entry against it before it allocates,
    /// so a wrong length in an index that passed its checksum costs an error, not
    /// gigabytes.
    limit: AtomicU64,
    /// What opening the file found.
    pub info: LoadInfo,
    pub w: Mutex<RegionWriter>,
    /// When this region was last used, on the store's clock: the least recently used
    /// clean region is the first to be closed when too many are open.
    pub used: AtomicU64,
}

/// What opening a region found about its newest root.
#[derive(Default, Debug)]
pub struct LoadInfo {
    /// The newest root's flush is not committed.
    pub uncommitted: bool,
    /// The state differs from the newest root on disk: a repair root must be written
    /// before the next commit.
    pub needs_repair: bool,
    /// Highest flush number of any readable root.
    pub max_flush: u64,
    /// Records whose newest version failed its check and the older durable one was used.
    pub fell_back: usize,
}

/// Whether the extents of `tables` and the index extent lie over the header, past the
/// 32-bit unit space, or over one another. No index the store writes does.
fn overlapping(first: u32, index: Option<(u32, u32)>, tables: &Tables, shift: u32) -> bool {
    let mut extents: Vec<(u64, u64)> = index
        .iter()
        .map(|&(u, n)| (u as u64, u as u64 + n as u64))
        .collect();
    for (_, entries) in tables {
        for &(w0, _) in entries {
            if w0 != 0 {
                let (unit, len) = unpack(w0);
                extents.push((
                    unit as u64,
                    unit as u64 + units_for(len as usize, shift) as u64,
                ));
            }
        }
    }
    extents.sort_unstable();
    let mut end = first as u64;
    for (start, stop) in extents {
        if start < end || stop > u32::MAX as u64 {
            return true;
        }
        end = stop;
    }
    false
}

/// The first unit after the header. A root may give units of 256 B to 64 KiB; from
/// 4 KiB on, the header lies in unit 0, which holds no record either.
fn first_unit(shift: u32) -> u32 {
    HEADER_BYTES.div_ceil(1 << shift) as u32
}

fn units_for(len: usize, shift: u32) -> u32 {
    (len.div_ceil(1 << shift)).max(1) as u32
}

fn key_of(kind: u8, slot: usize, rx: i32, rz: i32) -> Key {
    Key::new(
        kind,
        rx * 32 + (slot % 32) as i32,
        rz * 32 + (slot / 32) as i32,
    )
}

/// Chunk size for the filling read below.
const READ_CHUNK_BYTES: usize = 64 * 1024;

thread_local! {
    // A native load may hold both a base and a delta. Never lend the same
    // storage twice, or keep oversized records after the load.
    static READ_SCRATCH: RefCell<[Vec<u8>; 2]> = const { RefCell::new([Vec::new(), Vec::new()]) };
}

/// A checked record whose storage can be reused after the reader drops it.
pub struct BufferedRecord {
    bytes: Vec<u8>,
    len: usize,
}

impl BufferedRecord {
    fn scratch() -> Self {
        let bytes = READ_SCRATCH
            .with(|pool| {
                let mut pool = pool.borrow_mut();
                pool.iter_mut()
                    .find(|buf| !buf.is_empty())
                    .map(std::mem::take)
            })
            .unwrap_or_else(|| vec![0; READ_CHUNK_BYTES]);
        Self { bytes, len: 0 }
    }

    fn read(file: &dyn VFile, at: u64, len: usize) -> io::Result<Self> {
        if len > READ_CHUNK_BYTES {
            let bytes = read_owned(file, at, len)?;
            return Ok(Self {
                len: bytes.len(),
                bytes,
            });
        }
        let mut record = Self::scratch();
        while record.len < len {
            let n = file.read_at(&mut record.bytes[record.len..len], at + record.len as u64)?;
            if n == 0 {
                break;
            }
            record.len += n;
        }
        Ok(record)
    }
}

impl std::ops::Deref for BufferedRecord {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        &self.bytes[..self.len]
    }
}

impl Drop for BufferedRecord {
    fn drop(&mut self) {
        if self.bytes.capacity() == READ_CHUNK_BYTES {
            let _ = READ_SCRATCH.try_with(|pool| {
                if let Some(slot) = pool.borrow_mut().iter_mut().find(|buf| buf.is_empty()) {
                    *slot = std::mem::take(&mut self.bytes);
                }
            });
        }
    }
}

/// Owned reads and oversized records copy only initialized bytes, avoiding
/// a zero-fill of the entire result. A short result means end of file.
fn read_owned(file: &dyn VFile, at: u64, len: usize) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::with_capacity(len);
    let mut scratch = BufferedRecord::scratch();
    while bytes.len() < len {
        let take = (len - bytes.len()).min(scratch.bytes.len());
        let n = file.read_at(&mut scratch.bytes[..take], at + bytes.len() as u64)?;
        if n == 0 {
            break;
        }
        bytes.extend_from_slice(&scratch.bytes[..n]);
    }
    Ok(bytes)
}

/// The index a root points to; `None` when it is missing, cut short or fails its
/// checksum (a torn or damaged write). An I/O error is an error: taking it for a torn
/// write would let recovery repair synced records away.
fn read_index(
    file: &dyn VFile,
    root: &Root,
    rx: i32,
    rz: i32,
    reissue: bool,
) -> io::Result<Option<Tables>> {
    let max = 8 + 256 * (8 + SLOTS * 20);
    if root.index_len as usize > max || root.index_unit == 0 {
        return Ok(None);
    }
    let len = root.index_len as usize;
    let at = (root.index_unit as u64) << root.unit_shift;
    let bytes = match read_owned(file, at, len) {
        Ok(bytes) if bytes.len() == len => bytes,
        Ok(_) => return Ok(None),
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    };
    if format::index_hash(&bytes, rx, rz) != root.index_hash {
        return Ok(None);
    }
    let tables = format::decode_index(&bytes);
    if reissue && tables.is_some() {
        file.write_classified(&bytes, at, WriteClass::SectorIndex, 0)?;
    }
    Ok(tables)
}

impl Region {
    /// A region with no records, for a file just created.
    pub fn empty(rx: i32, rz: i32, file: Arc<dyn VFile>, shift: u32) -> Self {
        Self::build(
            rx,
            rz,
            file,
            0,
            shift,
            Vec::new(),
            None,
            None,
            0,
            None,
            Vec::new(),
        )
        .expect("an empty region has no extents")
    }

    fn build(
        rx: i32,
        rz: i32,
        file: Arc<dyn VFile>,
        file_len: u64,
        shift: u32,
        tables: Tables,
        durable_slot: Option<usize>,
        durable_index: Option<(u32, u32)>,
        max_seq: u64,
        damaged: Option<String>,
        extra_used: Vec<(u32, u32)>,
    ) -> io::Result<Self> {
        let first = first_unit(shift);
        let mut suspect = overlapping(first, durable_index, &tables, shift);
        // Space past the end of the file holds nothing to protect. An entry that points
        // there came from an index that passed its checksum and is still wrong: counted
        // as used, it would send every new record past it, growing the file by as much.
        let file_units = file_len.div_ceil(1 << shift);
        let inside =
            |(unit, units)| Ok::<_, io::Error>(u64::from(extent_end(unit, units)?) <= file_units);
        // The same for the durable index: one past the end (the file was cut short) is
        // not counted as used, so it must never be freed either. The next flush would
        // free it, and by then this region may have placed a record or index there.
        let durable_index = match durable_index {
            Some(extent) if inside(extent)? => Some(extent),
            _ => None,
        };
        let mut used = Vec::new();
        for extent in extra_used.into_iter().chain(durable_index) {
            if inside(extent)? {
                used.push(extent);
            }
        }
        let mut slots: Vec<Option<Arc<KindTable>>> = Vec::new();
        for (kind, entries) in tables {
            // Fill the table's snapshots directly instead of storing entry by
            // entry: the table is not published yet, so no lock is needed. A
            // populated slot starts at generation 1, exactly what one `store`
            // into a fresh table leaves behind; empty slots stay at 0.
            let mut snapshots: Vec<EntrySnapshot> = Vec::with_capacity(entries.len());
            for &(w0, w1) in &entries {
                // An empty slot is `(0, 0)` however large its decoded `w1` was:
                // only populated slots were ever stored into the fresh table.
                snapshots.push(if w0 != 0 { ((w0, w1), 1) } else { ((0, 0), 0) });
                if w0 != 0 {
                    let (unit, len) = unpack(w0);
                    let extent = (unit, units_for(len as usize, shift));
                    if inside(extent)? {
                        used.push(extent);
                    } else {
                        suspect = true;
                    }
                }
            }
            snapshots.truncate(SLOTS);
            snapshots.resize(SLOTS, ((0, 0), 0));
            let table = Arc::new(KindTable(RwLock::new(snapshots.into_boxed_slice())));
            let at = kind as usize;
            if slots.len() <= at {
                slots.resize_with(at + 1, || None);
            }
            slots[at] = Some(table);
        }
        let limit = AtomicU64::new(file_len);
        Ok(Self {
            rx,
            rz,
            file,
            shift,
            tables: RwLock::new(slots),
            damaged,
            limit,
            info: LoadInfo::default(),
            used: AtomicU64::new(0),
            w: Mutex::new(RegionWriter {
                alloc: Alloc::from_used(first, used)?,
                changed: HashMap::new(),
                pending_free: Vec::new(),
                durable_slot,
                durable_index,
                max_seq,
                staged: None,
                root_written: false,
                displaced: None,
                dirty: false,
                suspect,
            }),
        })
    }

    /// Open a region file. `committed` is the store's last committed flush: a newest
    /// root at or below it is trusted whole; one above it may be a flush cut short by a
    /// crash, and its records are checked against the root before it. A root of an
    /// `abandoned` flush (one this store gave up, whose wipe has not happened yet) is
    /// never used: its records may read whole from the page cache and still be lost.
    /// During recovery, reissue the header and the verified bytes adopted from the
    /// uncommitted root. A failed sync on this boot may have discarded their writeback
    /// while leaving them readable, so syncing without rewriting them is insufficient.
    pub fn load(
        rx: i32,
        rz: i32,
        file: Arc<dyn VFile>,
        committed: u64,
        abandoned: &std::collections::BTreeSet<u64>,
        recovering: bool,
        recover_whole_regions: bool,
    ) -> io::Result<Self> {
        let file_len = file.len()?;
        let mut header = vec![0u8; HEADER_BYTES as usize];
        let header_len = file.read_at(&mut header, 0)?;
        // The newest valid copy of each slot.
        let mut slots: [Option<Root>; 2] = [None, None];
        let mut max_seq = 0;
        let mut info = LoadInfo::default();
        for (slot, best) in slots.iter_mut().enumerate() {
            for copy in 0..2 {
                let at = (slot * 2 + copy) * COPY_BYTES;
                if let Some(root) = Root::decode(&header[at..at + COPY_BYTES], rx, rz) {
                    max_seq = max_seq.max(root.seq);
                    info.max_flush = info.max_flush.max(root.flush);
                    if best.is_none_or(|b| (b.seq, b.refused) < (root.seq, root.refused)) {
                        *best = Some(root);
                    }
                }
            }
        }
        let (h_slot, h) = match (slots[0], slots[1]) {
            (None, None) => {
                return Err(corrupt(format!("region {rx},{rz}: no valid root")));
            }
            (Some(a), Some(b)) => {
                if a.seq > b.seq {
                    (0, a)
                } else {
                    (1, b)
                }
            }
            (Some(a), None) => (0, a),
            (None, Some(b)) => (1, b),
        };
        if recovering {
            file.write_classified(&header[..header_len], 0, WriteClass::SectorRoot, 0)?;
        }
        let p = slots[1 - h_slot].filter(|p| p.seq < h.seq);
        let shift = h.unit_shift as u32;
        let refuse = |reason: &str| {
            if recovering {
                let marker = Root { refused: true, ..h };
                file.write_classified(
                    &marker.slot_image(rx, rz),
                    slot_offset(h_slot),
                    WriteClass::SectorRoot,
                    0,
                )?;
            }
            let region = Self::build(
                rx,
                rz,
                file.clone(),
                file_len,
                shift,
                Vec::new(),
                None,
                None,
                max_seq,
                Some(format!("region {rx},{rz}: {reason}")),
                Vec::new(),
            )?;
            Ok(region.with(LoadInfo {
                max_flush: info.max_flush,
                ..LoadInfo::default()
            }))
        };
        if h.refused {
            return refuse("recovery could not establish a readable index");
        }
        let index_extent = |r: &Root| {
            (
                r.index_unit,
                units_for(r.index_len as usize, r.unit_shift as u32),
            )
        };
        let h_tables = read_index(&*file, &h, rx, rz, recovering && h.flush > committed)?;

        if h.flush <= committed {
            // A completed flush wrote this root: anything that fails a check is damage.
            let Some(tables) = h_tables else {
                let message = format!("region {rx},{rz}: committed index fails its checksum");
                let region = Self::build(
                    rx,
                    rz,
                    file,
                    file_len,
                    shift,
                    Vec::new(),
                    None,
                    None,
                    max_seq,
                    Some(message),
                    Vec::new(),
                )?;
                return Ok(region.with(info));
            };
            let region = Self::build(
                rx,
                rz,
                file,
                file_len,
                shift,
                tables,
                Some(h_slot),
                Some(index_extent(&h)),
                max_seq,
                None,
                Vec::new(),
            )?;
            return Ok(region.with(info));
        }

        // The newest root may come from a flush that a crash cut short. The root before
        // it was durable when that flush began, and none of its extents were reused.
        info.uncommitted = true;
        let p_tables = match &p {
            Some(p) => read_index(&*file, p, rx, rz, false)?,
            None => None,
        };
        // The store never changes a file's unit, so a newest root whose unit differs from
        // the durable one before it is damage, never a flush: its entries would be read in
        // the wrong unit. The root before it is the region's, in its own unit.
        let h_usable = p.is_none_or(|p| p.unit_shift == h.unit_shift);
        // Until the repair is committed nothing either root references is reused.
        let mut used: Vec<(u32, u32)> = Vec::new();
        for (root, tables) in [(h_usable.then_some(&h), &h_tables), (p.as_ref(), &p_tables)] {
            let Some(root) = root else { continue };
            used.push(index_extent(root));
            for (_, entries) in tables.iter().flatten() {
                for &(w0, _) in entries {
                    if w0 != 0 {
                        let (unit, len) = unpack(w0);
                        used.push((unit, units_for(len as usize, root.unit_shift as u32)));
                    }
                }
            }
        }
        let older: HashMap<u8, &Vec<(u64, u64)>> = p_tables
            .iter()
            .flatten()
            .map(|(kind, entries)| (*kind, entries))
            .collect();
        // The slot the repair root goes to: the newest root's. The older root stays.
        let durable_slot = Some(1 - h_slot);
        let given_up = abandoned.contains(&h.flush);
        let Some(mut tables) = h_tables.clone().filter(|_| !given_up && h_usable) else {
            // The newest root is whole but its index is not, its flush was given up, or
            // its unit is not the file's: the root before it is the region's.
            if p.is_some() && p_tables.is_none() {
                return refuse("fallback index fails its checksum");
            }
            if p.is_none() && h_tables.is_none() {
                return refuse("sole published index fails its checksum");
            }
            info.needs_repair = true;
            let tables = p_tables.unwrap_or_default();
            let shift = p.map_or(shift, |p| p.unit_shift as u32);
            let region = Self::build(
                rx,
                rz,
                file,
                file_len,
                shift,
                tables,
                durable_slot,
                p.as_ref().map(index_extent),
                max_seq,
                None,
                used,
            )?;
            return Ok(region.with(info));
        };
        for (kind, entries) in tables.iter_mut() {
            for (slot, entry) in entries.iter_mut().enumerate() {
                let before = older.get(kind).map_or((0, 0), |t| t[slot]);
                if *entry == before || entry.0 == 0 {
                    continue;
                }
                let key = key_of(*kind, slot, rx, rz);
                if !verify(&*file, file_len, shift, key, *entry, recovering)? {
                    *entry = before;
                    info.fell_back += 1;
                }
            }
        }
        if info.fell_back > 0 && p.is_some() && p_tables.is_none() {
            // A record of the newest flush failed its check, and the durable index that says
            // what it was before fails its checksum: refuse the region rather than read the
            // record as absent and commit that.
            return refuse("fallback index fails its checksum");
        }
        if info.fell_back == 0 {
            // The newest flush reached the disk whole for this region.
            let region = Self::build(
                rx,
                rz,
                file,
                file_len,
                shift,
                tables,
                Some(h_slot),
                Some(index_extent(&h)),
                max_seq,
                None,
                used,
            )?;
            return Ok(region.with(info));
        }
        // A torn replacement may also have removed a companion record. A deletion
        // has no payload to verify, so keeping it could split the old pair.
        if recover_whole_regions {
            let Some(previous) = p_tables else {
                return refuse("torn record has no previous region index");
            };
            tables = previous;
        }
        info.needs_repair = true;
        let region = Self::build(
            rx,
            rz,
            file,
            file_len,
            shift,
            tables,
            durable_slot,
            p.as_ref().map(index_extent),
            max_seq,
            None,
            used,
        )?;
        // The repair root goes over the newest root, which still holds the records that
        // passed their checks; until the repair is durable a wipe must put it back. Its
        // extents stay in use until then (`used` above).
        let at = slot_offset(h_slot) as usize;
        region.w.lock().unwrap().displaced =
            Some((h_slot, header[at..at + COPY_BYTES * 2].to_vec()));
        Ok(region.with(info))
    }

    fn with(mut self, info: LoadInfo) -> Self {
        self.info = info;
        self
    }

    /// Recompute free space from the current entries and the durable index alone, once
    /// a repair is committed and the extents kept for it are no longer needed.
    pub fn rebuild_free_space(&self) -> io::Result<()> {
        let mut w = self.w.lock().unwrap();
        let file_units = self.file.len()?.div_ceil(1 << self.shift);
        let mut used: Vec<(u32, u32)> = w.durable_index.into_iter().collect();
        used.extend(w.pending_free.iter().copied());
        for (_, table) in self.tables_present() {
            for slot in 0..SLOTS {
                let (w0, _) = table.load(slot);
                if w0 != 0 {
                    let (unit, len) = unpack(w0);
                    let units = units_for(len as usize, self.shift);
                    if u64::from(extent_end(unit, units)?) <= file_units {
                        used.push((unit, units));
                    }
                }
            }
        }
        w.alloc = Alloc::from_used(first_unit(self.shift), used)?;
        Ok(())
    }

    pub fn table(&self, kind: u8) -> Option<Arc<KindTable>> {
        self.tables
            .read()
            .unwrap()
            .get(kind as usize)
            .cloned()
            .flatten()
    }

    /// The table for `kind`, creating it (and growing the slot list to it) on
    /// first use.
    fn table_or_init(&self, kind: u8) -> Arc<KindTable> {
        if let Some(table) = self.table(kind) {
            return table;
        }
        let mut tables = self.tables.write().unwrap();
        let at = kind as usize;
        if tables.len() <= at {
            tables.resize_with(at + 1, || None);
        }
        tables[at]
            .get_or_insert_with(|| Arc::new(KindTable::new()))
            .clone()
    }

    /// `(kind, table)` for every kind that has a table, in kind order.
    fn tables_present(&self) -> Vec<(u8, Arc<KindTable>)> {
        self.tables
            .read()
            .unwrap()
            .iter()
            .enumerate()
            .filter_map(|(kind, table)| table.clone().map(|table| (kind as u8, table)))
            .collect()
    }

    pub fn check(&self) -> io::Result<()> {
        match &self.damaged {
            Some(message) => Err(corrupt(message.clone())),
            None => Ok(()),
        }
    }

    /// One positional read, checked against the entry's checksum.
    pub fn read(&self, key: Key) -> io::Result<Option<Vec<u8>>> {
        self.read_with(key, read_owned)
    }

    pub(super) fn read_buffered(&self, key: Key) -> io::Result<Option<BufferedRecord>> {
        self.read_with(key, BufferedRecord::read)
    }

    fn read_with<T: std::ops::Deref<Target = [u8]>>(
        &self,
        key: Key,
        read: impl Fn(&dyn VFile, u64, usize) -> io::Result<T>,
    ) -> io::Result<Option<T>> {
        self.check()?;
        let Some(table) = self.table(key.kind) else {
            return Ok(None);
        };
        let slot = key.slot();
        let mut snapshot = table.snapshot(slot);
        loop {
            let (entry, generation) = snapshot;
            if entry.0 == 0 {
                return Ok(None);
            }
            let (unit, len) = unpack(entry.0);
            // The header is rewritten in place by every root: bytes there that pass a
            // record's checksum were never that record, and the next root changes them.
            let misplaced = if unit < first_unit(self.shift) {
                Some("in the region header")
            } else if ((unit as u64) << self.shift) + len as u64 > self.limit.load(SeqCst) {
                Some("past the end of the file")
            } else {
                None
            };
            if let Some(place) = misplaced {
                snapshot = table.snapshot(slot);
                if snapshot.1 == generation {
                    return Err(corrupt(format!(
                        "{key:?}: the index places the record {place}"
                    )));
                }
                continue;
            }
            let bytes = read(
                self.file.as_ref(),
                (unit as u64) << self.shift,
                len as usize,
            )?;
            if bytes.len() == len as usize && record_hash(key, &bytes) == entry.1 {
                return Ok(Some(bytes));
            }
            // The writer may have moved the record and reused its extent meanwhile.
            snapshot = table.snapshot(slot);
            if snapshot.1 == generation {
                return Err(corrupt(format!("{key:?}: record fails its checksum")));
            }
        }
    }

    /// Write the records of one batch to free extents, point the entries at them, then
    /// write the region's index and a root for flush `flush` (see `stage`).
    /// `writes` holds at most one entry per key.
    pub fn write(&self, writes: &[(Key, Option<&[u8]>)], epoch: Epoch) -> io::Result<()> {
        self.check()?;
        let mut w = self.w.lock().unwrap();
        // Refused before any byte is placed: the batch could not be staged.
        w.next_seq()?;
        let shift = self.shift;
        let mut placed: Vec<(u32, u32, usize)> = Vec::new(); // (unit, units, index in writes)
        let mut total = 0u64;
        for (i, (_, value)) in writes.iter().enumerate() {
            if let Some(bytes) = value {
                if bytes.len() > u32::MAX as usize {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "records are limited to 4 GiB",
                    ));
                }
                let units = units_for(bytes.len(), shift);
                total += units as u64;
                placed.push((0, units, i));
            }
        }
        // One hole for the whole batch when there is one, so it goes out in one write;
        // else each record in the smallest hole that fits it, or at the end.
        match u32::try_from(total).ok().and_then(|t| w.alloc.take_hole(t)) {
            Some(mut at) => {
                for p in placed.iter_mut() {
                    p.0 = at;
                    at += p.1;
                }
            }
            None => {
                for index in 0..placed.len() {
                    match w.alloc.alloc(placed[index].1) {
                        Ok(unit) => placed[index].0 = unit,
                        Err(error) => {
                            for &(start, units, _) in placed[..index].iter().rev() {
                                w.alloc.free(start, units);
                            }
                            return Err(error);
                        }
                    }
                }
            }
        }
        // Neighbouring extents go out as one write; a record's tail padding is written
        // only between records.
        let mut order: Vec<usize> = (0..placed.len()).collect();
        order.sort_by_key(|&i| placed[i].0);
        // The batch's whole footprint (payloads plus the unit padding between
        // records in one run): sizing the coalescing buffer once avoids the
        // doubling copies of growing it record by record.
        let mut run: Vec<u8> = Vec::with_capacity((total as usize).saturating_mul(1 << shift));
        let mut run_start = 0u32;
        let mut run_end = 0u32;
        let mut padding = 0;
        for &i in &order {
            let (unit, units, wi) = placed[i];
            let bytes = writes[wi].1.unwrap();
            if !run.is_empty() && unit == run_end {
                let next = ((run_end - run_start) as usize) << shift;
                padding += next - run.len();
                run.resize(next, 0);
            } else {
                if !run.is_empty() {
                    self.file.write_classified(
                        &run,
                        (run_start as u64) << shift,
                        WriteClass::SectorPayload,
                        padding,
                    )?;
                }
                run.clear();
                padding = 0;
                run_start = unit;
            }
            run.extend_from_slice(bytes);
            run_end = unit + units;
        }
        if !run.is_empty() {
            self.file.write_classified(
                &run,
                (run_start as u64) << shift,
                WriteClass::SectorPayload,
                padding,
            )?;
        }
        if let Some(empty_end) = placed
            .iter()
            .filter(|&&(_, _, index)| writes[index].1.is_some_and(<[u8]>::is_empty))
            .map(|&(unit, units, _)| (u64::from(unit) + u64::from(units)) << shift)
            .max()
            && self.file.len()? < empty_end
        {
            self.file.set_len(empty_end)?;
        }
        if let Some(end) = placed
            .iter()
            .map(|p| (p.0 as u64 + p.1 as u64) << shift)
            .max()
        {
            self.limit.fetch_max(end, SeqCst);
        }
        // The data is in place: publish the entries, then release what they replaced.
        let mut placed = placed.into_iter();
        for &(key, value) in writes {
            let slot = key.slot();
            let old = match value {
                Some(bytes) => {
                    let (unit, _, _) = placed.next().unwrap();
                    let table = self.table_or_init(key.kind);
                    let old = table.load(slot);
                    table.store(
                        slot,
                        (pack(unit, bytes.len() as u32), record_hash(key, bytes)),
                    );
                    old
                }
                None => {
                    let Some(table) = self.table(key.kind) else {
                        continue;
                    };
                    let old = table.load(slot);
                    if old.0 == 0 {
                        continue;
                    }
                    table.store(slot, (0, 0));
                    old
                }
            };
            w.replaced(key.kind, slot, old, shift);
        }
        w.dirty = true;
        self.stage_locked(&mut w, epoch, None)?;
        Ok(())
    }

    /// Move the record in `slot` to `to`, for defragmentation. Returns the bytes moved.
    pub fn relocate(
        &self,
        w: &mut RegionWriter,
        kind: u8,
        slot: usize,
        to: u32,
    ) -> io::Result<u64> {
        let table = self.table(kind).expect("relocating an existing record");
        let entry = table.load(slot);
        let (_, len) = unpack(entry.0);
        let key = key_of(kind, slot, self.rx, self.rz);
        let bytes = self
            .read(key)?
            .ok_or_else(|| corrupt("relocated record vanished"))?;
        self.file.write_classified(
            &bytes,
            (to as u64) << self.shift,
            WriteClass::SectorRelocation,
            0,
        )?;
        self.limit
            .fetch_max(((to as u64) << self.shift) + len as u64, SeqCst);
        table.store(slot, (pack(to, len), entry.1));
        w.replaced(kind, slot, entry, self.shift);
        w.dirty = true;
        Ok(bytes.len() as u64)
    }

    /// The current entries of every kind that has records.
    fn snapshot(&self) -> Tables {
        let mut tables = Vec::new();
        for (kind, table) in self.tables_present() {
            let entries = table.entries();
            if entries.iter().any(|e| e.0 != 0) {
                tables.push((kind, entries));
            }
        }
        tables
    }

    pub fn stage(&self, epoch: Epoch) -> io::Result<()> {
        let mut w = self.w.lock().unwrap();
        self.stage_locked(&mut w, epoch, None)?;
        Ok(())
    }

    /// Re-stage the unchanged index in a free hole strictly below `limit` units,
    /// so a later flush can free a tail-stranded index and truncate the file.
    /// Returns the index byte length written, or 0 if no fitting hole exists.
    pub fn stage_index_below(&self, epoch: Epoch, limit: u32) -> io::Result<u64> {
        let mut w = self.w.lock().unwrap();
        self.stage_locked(&mut w, epoch, Some(limit))
    }

    /// Keep the newest access timestamp, even if concurrent readers publish out of order.
    pub fn touch(&self, now: u64) {
        if self.used.load(Relaxed) < now {
            self.used.fetch_max(now, Relaxed);
        }
    }

    /// Nothing written since the last flush, no root staged and no extent waiting for a
    /// flush: the file says all the region knows, so it can be closed and loaded again.
    /// `false` while the writer holds the region's lock.
    pub fn is_clean(&self) -> bool {
        self.w
            .try_lock()
            .is_ok_and(|w| !w.dirty && w.staged.is_none() && w.pending_free.is_empty())
    }

    /// A root of this file claims the highest sequence number: no root can be written.
    pub fn roots_exhausted(&self) -> bool {
        self.w.lock().unwrap().next_seq().is_err()
    }

    pub fn is_staged(&self) -> bool {
        self.w.lock().unwrap().staged.is_some()
    }

    /// Write the current index and a root pointing to it into the slot that does not
    /// hold the durable root. Done after every batch, so the files describe every
    /// completed write even if the store is never closed; nothing is synced here. The
    /// root replaces the one of the previous batch, whose index extent is free at once:
    /// no durable root references it.
    fn stage_locked(
        &self,
        w: &mut RegionWriter,
        epoch: Epoch,
        index_below: Option<u32>,
    ) -> io::Result<u64> {
        let seq = w.next_seq()?;
        let index = encode_index(&self.snapshot());
        let units = units_for(index.len(), self.shift);
        let unit = match index_below {
            Some(limit) => {
                let Some(to) = w.alloc.lowest_hole_below(units, limit) else {
                    return Ok(0);
                };
                w.alloc.take_at(to, units);
                to
            }
            None => w.alloc.alloc(units)?,
        };
        self.file.write_classified(
            &index,
            (unit as u64) << self.shift,
            WriteClass::SectorIndex,
            0,
        )?;
        if w.displaced.is_some() {
            self.file.sync()?;
        }
        let slot = w.durable_slot.map_or(0, |s| 1 - s);
        w.root_written = true;
        let root = Root {
            seq,
            flush: epoch.flush,
            committed: epoch.committed,
            refused: false,
            unit_shift: self.shift as u8,
            index_unit: unit,
            index_len: index.len() as u32,
            index_hash: format::index_hash(&index, self.rx, self.rz),
        };
        self.file.write_classified(
            &root.slot_image(self.rx, self.rz),
            slot_offset(slot),
            WriteClass::SectorRoot,
            0,
        )?;
        w.max_seq = seq;
        if let Some(old) = w.staged.replace(Staged {
            slot,
            index: (unit, units),
        }) {
            w.alloc.free(old.index.0, old.index.1);
        }
        Ok(index.len() as u64)
    }

    /// After a write or sync of this file failed: wipe the root slot that does not hold
    /// the durable root, both copies, and sync, so that only the durable root is left
    /// (none, for a file no flush has completed). A failed sync may have dropped pages
    /// that reads still return, and a root write that failed part way may have left a
    /// whole copy of a root that was never synced; without this, the region read back
    /// from the file would take that root for its own, and the next flush would write
    /// over the one durable root. Fails while the disk does.
    ///
    /// A region that wrote no root since its last flush has nothing to wipe: that slot
    /// holds the newest root it was opened with, which the next load judges the same
    /// way again. Wiping it would lose the records only that root has. For the same
    /// reason a repair root written over the newest root is undone by putting that root
    /// back (`displaced`), not by zeros.
    pub fn wipe_staged(&self) -> io::Result<()> {
        let w = self.w.lock().unwrap();
        if !w.root_written {
            return Ok(());
        }
        let slots: Vec<usize> = match w.durable_slot {
            Some(durable) => vec![1 - durable],
            None => vec![0, 1],
        };
        for slot in slots {
            match &w.displaced {
                Some((displaced, image)) if *displaced == slot => {
                    self.file.write_at(image, slot_offset(slot))?
                }
                _ => self
                    .file
                    .write_at(&[0u8; COPY_BYTES * 2], slot_offset(slot))?,
            }
        }
        self.file.sync()
    }

    /// Last step of a flush, after the root is durable and committed: the extents the
    /// previous root alone referenced are free.
    pub fn finish(&self) {
        let mut w = self.w.lock().unwrap();
        let Some(staged) = w.staged.take() else {
            return;
        };
        let pending = std::mem::take(&mut w.pending_free);
        let suspect = w.suspect;
        for (unit, units) in pending.into_iter().filter(|_| !suspect) {
            w.alloc.free(unit, units);
        }
        if let Some((unit, units)) = w.durable_index.replace(staged.index)
            && !suspect
        {
            w.alloc.free(unit, units);
        }
        w.durable_slot = Some(staged.slot);
        w.root_written = false;
        w.displaced = None;
        w.changed.clear();
        w.dirty = false;
    }

    /// Records and their bytes, per kind.
    pub fn count(&self) -> (u64, u64) {
        let (mut records, mut bytes) = (0, 0);
        for (_, table) in self.tables_present() {
            for slot in 0..SLOTS {
                let (w0, _) = table.load(slot);
                if w0 != 0 {
                    records += 1;
                    bytes += unpack(w0).1 as u64;
                }
            }
        }
        (records, bytes)
    }

    pub fn keys(&self, kind: u8) -> Vec<Key> {
        let Some(table) = self.table(kind) else {
            return Vec::new();
        };
        (0..SLOTS)
            .filter(|&s| table.load(s).0 != 0)
            .map(|s| key_of(kind, s, self.rx, self.rz))
            .collect()
    }

    /// Records ordered by their position, highest first: `(unit, units, kind, slot)`.
    pub fn extents_from_tail(&self) -> Vec<(u32, u32, u8, usize)> {
        let mut out = Vec::new();
        for (kind, table) in self.tables_present() {
            for slot in 0..SLOTS {
                let (w0, _) = table.load(slot);
                if w0 != 0 {
                    let (unit, len) = unpack(w0);
                    out.push((unit, units_for(len as usize, self.shift), kind, slot));
                }
            }
        }
        out.sort_unstable_by_key(|entry| std::cmp::Reverse(entry.0));
        out
    }
}

impl RegionWriter {
    /// The sequence number of the next root. The newest root on disk wins by it, so a
    /// root that cannot be numbered above every one in the file is never written: a
    /// wrapped number would lose to a stale root at the next open, which would bring
    /// back extents this region has since reused.
    fn next_seq(&self) -> io::Result<u64> {
        self.max_seq.checked_add(1).ok_or_else(|| {
            corrupt("region file root numbers are exhausted: a root claims the highest one")
        })
    }

    /// The entry for `(kind, slot)` no longer points to `old`.
    fn replaced(&mut self, kind: u8, slot: usize, old: (u64, u64), shift: u32) {
        let bits = self.changed.entry(kind).or_insert([0; SLOTS / 64]);
        let mask = 1u64 << (slot % 64);
        let was_changed = bits[slot / 64] & mask != 0;
        bits[slot / 64] |= mask;
        if old.0 != 0 && !self.suspect {
            let (unit, len) = unpack(old.0);
            let units = units_for(len as usize, shift);
            if was_changed {
                self.alloc.free(unit, units);
            } else {
                self.pending_free.push((unit, units));
            }
        }
    }
    pub fn alloc(&mut self) -> &mut Alloc {
        &mut self.alloc
    }
    pub fn durable_index(&self) -> Option<(u32, u32)> {
        self.durable_index
    }
    pub fn has_pending(&self) -> bool {
        !self.pending_free.is_empty()
    }
}

/// Whether the record an entry points to is there whole. An I/O error is an error, not
/// a record that is not there.
fn verify(
    file: &dyn VFile,
    file_len: u64,
    shift: u32,
    key: Key,
    (w0, w1): (u64, u64),
    reissue: bool,
) -> io::Result<bool> {
    let (unit, len) = unpack(w0);
    let at = (unit as u64) << shift;
    if unit < first_unit(shift) || at + len as u64 > file_len {
        return Ok(false);
    }
    let mut bytes = vec![0u8; len as usize];
    let n = file.read_at(&mut bytes, at)?;
    let valid = n == bytes.len() && record_hash(key, &bytes) == w1;
    if reissue && valid {
        file.write_classified(&bytes, at, WriteClass::SectorPayload, 0)?;
    }
    Ok(valid)
}
