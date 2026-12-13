//! Byte layouts: region roots, region indexes, the commit file and record checksums.
use crate::Key;
use xxhash_rust::xxh3::{xxh3_64, xxh3_64_with_seed};

/// The region file header: two root slots of two copies each, 512 bytes apart.
pub const HEADER_BYTES: u64 = 2048;
pub const COPY_BYTES: usize = 512;
pub const ROOT_BYTES: usize = 64;
/// Kind tables are dense: one entry per chunk slot of the region.
pub const SLOTS: usize = 1024;

const ROOT_MAGIC: u32 = u32::from_le_bytes(*b"MCSR");
const INDEX_MAGIC: u32 = u32::from_le_bytes(*b"MCSI");
const COMMIT_MAGIC: u32 = u32::from_le_bytes(*b"MCSC");
const VERSION: u8 = 1;

/// One region root: which index is current and which flush wrote it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Root {
    /// Grows by one with every root written to this file.
    pub seq: u64,
    /// The store-wide flush number that wrote this root (see `Commit`).
    pub flush: u64,
    /// The last flush the store had completed when this root was written: every root
    /// with a flush number up to it is durable.
    pub committed: u64,
    /// Recovery could not establish the region's state. No commit can make it readable.
    pub refused: bool,
    /// log2 of the allocation unit in bytes.
    pub unit_shift: u8,
    /// The index extent, in units, its length in bytes and its checksum.
    pub index_unit: u32,
    pub index_len: u32,
    pub index_hash: u64,
}

impl Root {
    pub fn encode(&self, rx: i32, rz: i32) -> [u8; ROOT_BYTES] {
        let mut b = [0u8; ROOT_BYTES];
        b[0..4].copy_from_slice(&ROOT_MAGIC.to_le_bytes());
        b[4] = VERSION;
        b[5] = self.unit_shift;
        b[6] = u8::from(self.refused);
        b[8..12].copy_from_slice(&rx.to_le_bytes());
        b[12..16].copy_from_slice(&rz.to_le_bytes());
        b[16..24].copy_from_slice(&self.seq.to_le_bytes());
        b[24..32].copy_from_slice(&self.flush.to_le_bytes());
        b[32..36].copy_from_slice(&self.index_unit.to_le_bytes());
        b[36..40].copy_from_slice(&self.index_len.to_le_bytes());
        b[40..48].copy_from_slice(&self.index_hash.to_le_bytes());
        b[48..56].copy_from_slice(&self.committed.to_le_bytes());
        let sum = xxh3_64(&b[..56]);
        b[56..64].copy_from_slice(&sum.to_le_bytes());
        b
    }

    /// `None` for a copy that is empty, torn, damaged, or belongs to another region.
    pub fn decode(b: &[u8], rx: i32, rz: i32) -> Option<Self> {
        let u32_at = |at: usize| u32::from_le_bytes(b[at..at + 4].try_into().unwrap());
        let u64_at = |at: usize| u64::from_le_bytes(b[at..at + 8].try_into().unwrap());
        if b.len() < ROOT_BYTES
            || u32_at(0) != ROOT_MAGIC
            || b[4] != VERSION
            || xxh3_64(&b[..56]) != u64_at(56)
            || u32_at(8) as i32 != rx
            || u32_at(12) as i32 != rz
            || !(8..=16).contains(&b[5])
        {
            return None;
        }
        Some(Self {
            seq: u64_at(16),
            flush: u64_at(24),
            unit_shift: b[5],
            index_unit: u32_at(32),
            index_len: u32_at(36),
            index_hash: u64_at(40),
            committed: u64_at(48),
            refused: b[6] == 1,
        })
    }

    /// Both copies of a root, as one write to its slot.
    pub fn slot_image(&self, rx: i32, rz: i32) -> Vec<u8> {
        let one = self.encode(rx, rz);
        let mut image = vec![0u8; COPY_BYTES * 2];
        image[..ROOT_BYTES].copy_from_slice(&one);
        image[COPY_BYTES..COPY_BYTES + ROOT_BYTES].copy_from_slice(&one);
        image
    }
}

pub fn slot_offset(slot: usize) -> u64 {
    (slot * 2 * COPY_BYTES) as u64
}

/// An index entry as two words: `unit << 32 | len` and the record's checksum.
/// `w0 == 0` is an empty slot: unit 0 lies in the header, so no record starts there.
pub fn pack(unit: u32, len: u32) -> u64 {
    (unit as u64) << 32 | len as u64
}
pub fn unpack(w0: u64) -> (u32, u32) {
    ((w0 >> 32) as u32, w0 as u32)
}

/// A region index: for each kind with records, a table header `[kind u8][mode u8][0 u16]
/// [count u32]`, then either all 1024 entries as `[w0 u64][w1 u64]` (mode 0, dense) or
/// `count` entries as `[slot u32][w0 u64][w1 u64]` (mode 1, sparse), whichever is smaller.
pub fn encode_index(tables: &[(u8, Vec<(u64, u64)>)]) -> Vec<u8> {
    let mut out = Vec::with_capacity(8 + tables.len() * (8 + SLOTS * 16));
    out.extend_from_slice(&INDEX_MAGIC.to_le_bytes());
    out.extend_from_slice(&(tables.len() as u32).to_le_bytes());
    for (kind, entries) in tables {
        let count = entries.iter().filter(|e| e.0 != 0).count();
        let sparse = count * 20 < SLOTS * 16;
        out.push(*kind);
        out.push(sparse as u8);
        out.extend_from_slice(&[0u8; 2]);
        out.extend_from_slice(&(count as u32).to_le_bytes());
        for (slot, &(w0, w1)) in entries.iter().enumerate() {
            if sparse {
                if w0 == 0 {
                    continue;
                }
                out.extend_from_slice(&(slot as u32).to_le_bytes());
            }
            out.extend_from_slice(&w0.to_le_bytes());
            out.extend_from_slice(&w1.to_le_bytes());
        }
    }
    out
}

pub type Tables = Vec<(u8, Vec<(u64, u64)>)>;

pub fn decode_index(b: &[u8]) -> Option<Tables> {
    let u32_at = |at: usize| Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().unwrap()));
    let u64_at = |at: usize| Some(u64::from_le_bytes(b.get(at..at + 8)?.try_into().unwrap()));
    if u32_at(0)? != INDEX_MAGIC {
        return None;
    }
    let tables_count = u32_at(4)? as usize;
    if tables_count > 256 {
        return None;
    }
    let mut at = 8;
    let mut tables = Vec::with_capacity(tables_count);
    let mut kinds = [false; 256];
    for _ in 0..tables_count {
        let kind = *b.get(at)?;
        if std::mem::replace(&mut kinds[kind as usize], true) {
            return None;
        }
        let sparse = *b.get(at + 1)?;
        let count = u32_at(at + 4)? as usize;
        at += 8;
        let mut entries = vec![(0u64, 0u64); SLOTS];
        match sparse {
            0 => {
                for entry in entries.iter_mut() {
                    *entry = (u64_at(at)?, u64_at(at + 8)?);
                    at += 16;
                }
            }
            1 if count <= SLOTS => {
                let mut slots = [false; SLOTS];
                for _ in 0..count {
                    let slot = u32_at(at)? as usize;
                    if std::mem::replace(slots.get_mut(slot)?, true) {
                        return None;
                    }
                    entries[slot] = (u64_at(at + 4)?, u64_at(at + 12)?);
                    at += 20;
                }
            }
            _ => return None,
        }
        tables.push((kind, entries));
    }
    (at == b.len()).then_some(tables)
}

#[cfg(test)]
#[test]
fn sparse_indexes_reject_duplicate_slots_and_duplicate_kinds() {
    let mut index = b"MCSI\x01\x00\x00\x00".to_vec();
    let table = b"\x02\x01\x00\x00\x02\x00\x00\x00\x00\x00\x00\x00\x01\x00\x00\x00\x08\x00\x00\x00\x01\x00\x00\x00\x00\x00\x00\x00\x01\x00\x00\x00\x01\x00\x00\x00\x09\x00\x00\x00\x02\x00\x00\x00\x00\x00\x00\x00";
    index.extend_from_slice(table);
    assert!(decode_index(&index).is_some());
    index[36] = 0;
    assert!(decode_index(&index).is_none());
    index[36] = 1;
    index[4] = 2;
    index.extend_from_slice(table);
    assert!(decode_index(&index).is_none());
}

pub fn index_hash(bytes: &[u8], rx: i32, rz: i32) -> u64 {
    xxh3_64_with_seed(bytes, (rx as u32 as u64) << 32 | rz as u32 as u64)
}

/// A record's corruption check, seeded with its key to distinguish slots in one region.
pub fn record_hash(key: Key, bytes: &[u8]) -> u64 {
    let seed = (key.kind as u64) << 56 ^ (key.x as u32 as u64) << 28 ^ key.z as u32 as u64;
    xxh3_64_with_seed(bytes, seed)
}

/// The commit file: two alternating copies of `[magic][w][committed flush][clean]`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Commit {
    /// Grows with every write of the commit file; picks the newer copy.
    pub w: u64,
    /// Every region root with `flush <= committed` belongs to a completed flush.
    pub committed: u64,
    /// No flush has started since this copy was written: no root on disk is newer than
    /// `committed`, so opening needs no scan.
    pub clean: bool,
}
pub const COMMIT_BYTES: usize = 40;
impl Commit {
    pub fn encode(&self) -> [u8; COMMIT_BYTES] {
        let mut b = [0u8; COMMIT_BYTES];
        b[0..4].copy_from_slice(&COMMIT_MAGIC.to_le_bytes());
        b[4] = VERSION;
        b[5] = self.clean as u8;
        b[8..16].copy_from_slice(&self.w.to_le_bytes());
        b[16..24].copy_from_slice(&self.committed.to_le_bytes());
        let sum = xxh3_64(&b[..32]);
        b[32..40].copy_from_slice(&sum.to_le_bytes());
        b
    }
    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() < COMMIT_BYTES
            || u32::from_le_bytes(b[0..4].try_into().unwrap()) != COMMIT_MAGIC
            || b[4] != VERSION
            || b[5] > 1
            || xxh3_64(&b[..32]) != u64::from_le_bytes(b[32..40].try_into().unwrap())
        {
            return None;
        }
        Some(Self {
            w: u64::from_le_bytes(b[8..16].try_into().unwrap()),
            committed: u64::from_le_bytes(b[16..24].try_into().unwrap()),
            clean: b[5] == 1,
        })
    }
    pub fn offset(&self) -> u64 {
        (self.w % 2) * COPY_BYTES as u64
    }
}
