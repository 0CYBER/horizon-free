//! Opaque chunk records. Serialization and compression happen above this layer.
//!
//! Stores use [`vfs::Vfs`] for all file access so tests can run the same code on
//! the real filesystem and a simulated drive.
//!
//! On Windows, durable modes open directories for writing and flush the handles.
//! A standard user may lack write access to an ancestor such as `C:\Users`.
//! If opening an existing ancestor's parent returns `ERROR_ACCESS_DENIED` and
//! no names in that parent are tracked as pending or unresolved, the store assumes
//! the ancestor is already durable. This cannot establish a name left in cache by
//! another process or an earlier run. Newly created names and the store directory's
//! own contents must be flushed; a failure from the flush itself is always an error.
//! As on Unix, the process tracks creations until a successful directory flush so
//! a failed flush cannot be silently retried as if the names were already durable.
use std::io;

pub mod sector;
pub mod vfs;

#[cfg(any(test, feature = "test-support"))]
#[path = "tests/faultkit.rs"]
pub mod faultkit;

#[cfg(any(test, feature = "test-support"))]
#[path = "tests/testkit.rs"]
pub mod testkit;

/// Simulated filesystem for store tests. Enable `test-support` to use it from another crate.
#[cfg(any(test, feature = "test-support"))]
#[path = "tests/sim.rs"]
pub mod sim;

#[cfg(test)]
mod tests;

/// The record kinds vanilla keeps per chunk, one region folder each. Stores that are not
/// bound to region folders accept any kind; kinds from [`KIND_PART`] up are free for
/// sub-chunk records (sections).
pub const KIND_CHUNK: u8 = 0;
pub const KIND_ENTITIES: u8 = 1;
pub const KIND_POI: u8 = 2;
pub const KIND_PART: u8 = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Key {
    pub kind: u8,
    pub x: i32,
    pub z: i32,
}
impl Key {
    pub const fn new(kind: u8, x: i32, z: i32) -> Self {
        Self { kind, x, z }
    }
    pub const fn chunk(x: i32, z: i32) -> Self {
        Self::new(KIND_CHUNK, x, z)
    }
    /// The 32x32 region the chunk lies in.
    pub const fn region(self) -> (i32, i32) {
        (self.x >> 5, self.z >> 5)
    }
    /// The chunk's slot in its region, `x + z * 32`.
    pub const fn slot(self) -> usize {
        ((self.x & 31) + (self.z & 31) * 32) as usize
    }
}

/// One write of a batch: `Some` stores the record, `None` deletes it.
pub type Write<'a> = (Key, Option<&'a [u8]>);

/// What a store holds and what it cost to get there.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StoreStats {
    /// Records the store holds.
    pub records: u64,
    /// Bytes of the records themselves.
    pub live_bytes: u64,
    /// Bytes of the store's files.
    pub file_bytes: u64,
}

/// Reads may run concurrently with the writer and must not wait for a sync.
/// An unsynced record may be lost after a crash, but must never return mixed bytes.
/// A failed mutation may leave partial changes or discard writes since the last
/// successful sync. Reads and queries do not invalidate writes.
pub trait RecordStore: Send + Sync {
    /// The newest record written for `key`, durable or not. A record the store cannot
    /// deliver intact (failed checksum, damaged index) is an error, never wrong bytes.
    fn read(&self, key: Key) -> io::Result<Option<Vec<u8>>>;
    /// Apply `batch`. Later entries for one key win. The writes are visible to `read`
    /// when this returns successfully, and durable after the next `sync` unless an
    /// intervening mutation fails.
    fn write(&self, batch: &[Write<'_>]) -> io::Result<()>;
    /// Make completed writes durable. After a crash the store holds, for each key,
    /// a version at least as new as the last one synced. After a failed `write`,
    /// `sync`, or maintenance operation, replay all intended changes since the last
    /// successful sync before relying on a retry for durability.
    fn sync(&self) -> io::Result<()>;
    /// The keys of `kind` the store holds.
    fn keys(&self, kind: u8) -> io::Result<Vec<Key>>;
    fn stats(&self) -> io::Result<StoreStats>;
    /// Background maintenance (compaction, defragmentation), bounded to about
    /// `budget_bytes` of rewriting. Returns the bytes it rewrote; 0 when there is nothing
    /// to do. Stores without maintenance return 0.
    fn maintain(&self, _budget_bytes: u64) -> io::Result<u64> {
        Ok(0)
    }

    /// Run maintenance over the whole store. Returns the bytes rewritten.
    /// This loops until `maintain` returns 0, so a `maintain` that returns more than 0
    /// must make progress.
    /// Stores whose `maintain` only visits records touched this session must override this.
    fn maintain_all(&self) -> io::Result<u64> {
        let mut total = 0;
        loop {
            let step = self.maintain(64 << 20)?;
            if step == 0 {
                return Ok(total);
            }
            total += step;
        }
    }
}
