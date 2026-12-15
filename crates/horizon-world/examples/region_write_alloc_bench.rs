//! Deterministic counting-allocator bench for `RegionFile::write` (#24470): allocations during
//! the writes only, a full save+load roundtrip assert, and an FNV-1a hash of the finished
//! region file (the byte-identical oracle: layout must not change).
use horizon_core::position::ChunkPos;
use horizon_world::compression::Compression;
use horizon_world::region::{ChunkRecord, RegionFile};
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

struct Counting;
static ON: AtomicBool = AtomicBool::new(false);
static ALLOCS: AtomicUsize = AtomicUsize::new(0);
static BYTES: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if ON.load(Ordering::Relaxed) {
            ALLOCS.fetch_add(1, Ordering::Relaxed);
            BYTES.fetch_add(layout.size(), Ordering::Relaxed);
        }
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

fn main() -> std::io::Result<()> {
    let dir = std::env::temp_dir().join(format!("region-write-bench-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir)?;
    let path = dir.join("r.0.0.mca");
    // Deterministic payloads: 64 chunks of ~100 KiB (25 sectors each).
    let mut records = Vec::new();
    for i in 0..64u32 {
        let len = 100 * 1024 + (i as usize % 7) * 977;
        let mut compressed = vec![0u8; len];
        for (j, b) in compressed.iter_mut().enumerate() {
            *b = ((j as u32).wrapping_mul(31).wrapping_add(i * 17) % 251) as u8;
        }
        records.push(ChunkRecord {
            compression: Compression::None,
            compressed,
            timestamp: 1_700_000_000 + i,
        });
    }
    let mut region = RegionFile::open_writable(&path, true)?;
    ALLOCS.store(0, Ordering::Relaxed);
    BYTES.store(0, Ordering::Relaxed);
    ON.store(true, Ordering::Relaxed);
    for (i, record) in records.iter().enumerate() {
        region.write(
            ChunkPos {
                x: (i % 32) as i32,
                z: (i / 32) as i32,
            },
            record,
        )?;
    }
    region.sync()?;
    ON.store(false, Ordering::Relaxed);
    let allocs = ALLOCS.load(Ordering::Relaxed);
    let bytes = BYTES.load(Ordering::Relaxed);
    drop(region);
    // Roundtrip: every chunk reads back byte-identical.
    let mut read_back = RegionFile::open(&path)?;
    for (i, record) in records.iter().enumerate() {
        let pos = ChunkPos {
            x: (i % 32) as i32,
            z: (i / 32) as i32,
        };
        let got = read_back.read(pos)?.expect("chunk present");
        assert_eq!(&got.compressed, &record.compressed, "chunk {i} roundtrip");
    }
    drop(read_back);
    let file_bytes = std::fs::read(&path)?;
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for b in &file_bytes {
        hash ^= u64::from(*b);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    println!(
        "writes_allocs={allocs} writes_bytes={bytes} file_bytes={} fnv={hash:016x}",
        file_bytes.len()
    );
    let _ = std::fs::remove_dir_all(&dir);
    Ok(())
}
