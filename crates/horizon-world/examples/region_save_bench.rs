//! Deterministic save/load retention bench for the in-place region path
//! (`RegionFile::write` / `RegionFile::read`), which `region_write_bench`
//! does not cover (it measures the streaming `RegionWriter`).
//!
//! cargo run --release -p horizon-world --example region_save_bench -- <scratch-dir> [--small] [--json]
//!
//! Fixtures are built outside the counted phases and retained across the
//! save phase, as a caller's record is while it writes. Each phase reports
//! counting-allocator peak-live delta, alloc calls/bytes and live-after.
//! The saved file is FNV-1a hashed (streamed) and every record is read
//! back and compared byte-for-byte; a hash or roundtrip mismatch exits
//! nonzero. Fixed seed, no game data.

use horizon_core::position::ChunkPos;
use horizon_world::{
    compression::Compression,
    region::{ChunkRecord, RegionFile},
};
use serde_json::{Value, json};
use std::{
    alloc::{GlobalAlloc, Layout, System},
    fs::{self, File},
    io::{self, Read},
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering::Relaxed},
};

struct CountingAllocator;

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);
static BASE_LIVE: AtomicUsize = AtomicUsize::new(0);
static ALLOC_CALLS: AtomicUsize = AtomicUsize::new(0);
static ALLOC_BYTES: AtomicUsize = AtomicUsize::new(0);

fn note_alloc(size: usize) {
    ALLOC_CALLS.fetch_add(1, Relaxed);
    ALLOC_BYTES.fetch_add(size, Relaxed);
    let live = LIVE.fetch_add(size, Relaxed) + size;
    PEAK.fetch_max(live, Relaxed);
}
fn note_free(size: usize) {
    LIVE.fetch_sub(size, Relaxed);
}

// SAFETY: Every operation forwards the unchanged arguments to System, returns
// its result unchanged, and only touches non-allocating atomic counters.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        note_alloc(layout.size());
        // SAFETY: The caller supplies the layout required by GlobalAlloc::alloc.
        unsafe { System.alloc(layout) }
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        note_alloc(layout.size());
        // SAFETY: The caller supplies the layout required by GlobalAlloc::alloc_zeroed.
        unsafe { System.alloc_zeroed(layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        ALLOC_CALLS.fetch_add(1, Relaxed);
        ALLOC_BYTES.fetch_add(size, Relaxed);
        note_free(layout.size());
        note_alloc_after_realloc(size);
        // SAFETY: The pointer comes from System and the caller guarantees the old layout and new size.
        unsafe { System.realloc(ptr, layout, size) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        note_free(layout.size());
        // SAFETY: The pointer comes from System and the caller provides its layout.
        unsafe { System.dealloc(ptr, layout) }
    }
}

fn note_alloc_after_realloc(size: usize) {
    let live = LIVE.fetch_add(size, Relaxed) + size;
    PEAK.fetch_max(live, Relaxed);
}

fn reset_phase() {
    let live = LIVE.load(Relaxed);
    BASE_LIVE.store(live, Relaxed);
    PEAK.store(live, Relaxed);
    ALLOC_CALLS.store(0, Relaxed);
    ALLOC_BYTES.store(0, Relaxed);
}

#[derive(Clone, Copy)]
struct Phase {
    peak_delta: usize,
    alloc_calls: usize,
    alloc_bytes: usize,
    live_after_delta: usize,
}

fn snapshot() -> Phase {
    let base = BASE_LIVE.load(Relaxed);
    Phase {
        peak_delta: PEAK.load(Relaxed).saturating_sub(base),
        alloc_calls: ALLOC_CALLS.load(Relaxed),
        alloc_bytes: ALLOC_BYTES.load(Relaxed),
        live_after_delta: LIVE.load(Relaxed).saturating_sub(base),
    }
}

fn phase_json(p: Phase) -> Value {
    json!({
        "peak_delta": p.peak_delta,
        "alloc_calls": p.alloc_calls,
        "alloc_bytes": p.alloc_bytes,
        "live_after_delta": p.live_after_delta,
    })
}

/// FNV-1a 64 over the file, streamed in fixed chunks.
fn hash_file(path: &std::path::Path) -> io::Result<(String, u64)> {
    let mut file = File::open(path)?;
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mut len: u64 = 0;
    let mut buf = [0u8; 8192];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        len += n as u64;
        for &b in &buf[..n] {
            hash ^= u64::from(b);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    Ok((format!("{hash:016x}"), len))
}

fn payload(seed: u64, len: usize) -> Vec<u8> {
    let mut state = seed;
    (0..len)
        .map(|i| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 32) as u8 ^ (i as u8).wrapping_mul(31)
        })
        .collect()
}

/// Hashes recorded from the base tree at introduction; a mismatch is an
/// oracle failure. Empty while probing a new scale/mode combination.
const EXPECTED: &[(bool, usize, &str)] = &[
    (false, 16, "3e1c7ff81f13a068"),
    (false, 128, "47a82b1e22b697d5"),
    (false, 512, "75e694f844fc9e55"),
    (true, 16, "efb6abd8195c3158"),
    (true, 128, "3f9a9623335f99c1"),
];

fn run_scale(
    scratch: &std::path::Path,
    chunks: usize,
    payload_len: usize,
    small: bool,
) -> io::Result<Value> {
    let dir = scratch.join(format!("scale-{chunks}"));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir)?;
    let path = dir.join("r.0.0.mca");

    // Fixture retained across the save phase, outside the counted window.
    let records: Vec<(ChunkPos, ChunkRecord)> = (0..chunks as i32)
        .map(|i| {
            let pos = ChunkPos::new(i % 32, i / 32);
            let record = ChunkRecord {
                compression: Compression::None,
                compressed: payload(
                    0x2545_f491_4f6c_dd1d ^ (i as u64).wrapping_mul(9_876_543_219),
                    payload_len,
                ),
                timestamp: 1_700_000_000 + i as u32,
            };
            (pos, record)
        })
        .collect();

    reset_phase();
    {
        let mut region = RegionFile::open_writable(&path, true)?;
        for (pos, record) in &records {
            region.write(*pos, record)?;
        }
        region.sync()?;
    }
    let save = snapshot();

    let (hash, file_bytes) = hash_file(&path)?;
    let expected = EXPECTED
        .iter()
        .find(|&&(s, n, _)| s == small && n == chunks)
        .map(|&(_, _, h)| h);
    let hash_ok = expected.is_none_or(|h| h == hash);

    reset_phase();
    let mut roundtrip_ok = true;
    {
        let mut reader = RegionFile::open(&path)?;
        for (pos, want) in &records {
            let got = reader.read(*pos)?;
            match got {
                Some(got) => {
                    roundtrip_ok &= got.compression == want.compression
                        && got.timestamp == want.timestamp
                        && got.compressed == want.compressed;
                }
                None => roundtrip_ok = false,
            }
        }
    }
    let load = snapshot();

    let _ = fs::remove_dir_all(&dir);
    if !hash_ok || !roundtrip_ok {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "oracle mismatch at {chunks} chunks: hash_ok={hash_ok} roundtrip_ok={roundtrip_ok} hash={hash}"
            ),
        ));
    }
    Ok(json!({
        "chunks": chunks,
        "payload_bytes": payload_len,
        "file_bytes": file_bytes,
        "fnv1a64": hash,
        "hash_expected": expected.is_some(),
        "roundtrip_ok": roundtrip_ok,
        "save": phase_json(save),
        "load": phase_json(load),
    }))
}

fn main() -> io::Result<()> {
    let mut scratch: Option<PathBuf> = None;
    let mut small = false;
    for arg in std::env::args_os().skip(1) {
        match arg.to_str() {
            Some("--small") => small = true,
            Some("--json") => {}
            Some(other) if other.starts_with("--") => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("unknown flag {other}"),
                ));
            }
            _ => scratch = Some(PathBuf::from(arg)),
        }
    }
    let scratch = scratch.ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "expected a scratch directory")
    })?;
    fs::create_dir_all(&scratch)?;
    let scales: &[(usize, usize)] = if small {
        &[(16, 8192), (128, 8192)]
    } else {
        &[(16, 24_576), (128, 24_576), (512, 24_576)]
    };
    let mut results = Vec::new();
    for &(chunks, payload_len) in scales {
        results.push(run_scale(&scratch, chunks, payload_len, small)?);
    }
    println!(
        "{}",
        json!({"bench": "region_save_bench", "small": small, "scales": results})
    );
    Ok(())
}
