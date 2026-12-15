//! Deterministic in-process memory bench for the sector region store cache.
//!
//! ```sh
//! cargo build --release --locked -p horizon-chunk-store --example memory_region_bench
//! ./target/release/examples/memory_region_bench --json --scratch <dir>
//! ./target/release/examples/memory_region_bench --json --small --scratch <dir>
//! ```
//!
//! A counting `GlobalAlloc` records, per phase, allocation counts/bytes,
//! peak live bytes and live bytes after the phase data is dropped. The
//! retained phases keep a `SectorStore` with `max_open_regions = 0` (no
//! eviction cap) alive across N region files, so live-before-drop measures
//! the resident region cache (open `Region`s and their kind tables), and
//! the reopen phases measure the same cache when it is rebuilt by
//! `Region::load`. Every record read back is compared byte-for-byte with
//! the deterministic regenerated record and folded into an FNV-1a hash,
//! together with a hash of every store file's bytes; the suite runs twice
//! in-process and exits non-zero if any phase hash differs between passes.
//! Base and branch runs must print identical phase hashes and file hashes.
//! Fixed seed, no game data. RSS is reported from `/proc/self/status` for
//! context only and is never the metric under test.

use horizon_chunk_store::{
    KIND_CHUNK, KIND_ENTITIES, KIND_POI, Key, RecordStore, Write,
    sector::{
        SectorOptions, SectorStore,
        region::{KindTable, Region},
    },
    vfs::{RealVfs, SyncMode},
};
use std::{
    alloc::{GlobalAlloc, Layout, System},
    env, fs,
    hint::black_box,
    io::{self, Read},
    path::{Path, PathBuf},
    process::ExitCode,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Instant,
};

// --- counting allocator (same pattern as the Phase-0 memory benches) --------

static ALLOC_COUNT: AtomicUsize = AtomicUsize::new(0);
static ALLOC_BYTES: AtomicUsize = AtomicUsize::new(0);
static DEALLOC_COUNT: AtomicUsize = AtomicUsize::new(0);
static LIVE_BYTES: AtomicUsize = AtomicUsize::new(0);
static PEAK_BYTES: AtomicUsize = AtomicUsize::new(0);

struct Counting;

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
            ALLOC_BYTES.fetch_add(layout.size(), Ordering::Relaxed);
            let live = LIVE_BYTES.fetch_add(layout.size(), Ordering::Relaxed) + layout.size();
            PEAK_BYTES.fetch_max(live, Ordering::Relaxed);
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if layout.size() > 0 {
            DEALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
            LIVE_BYTES.fetch_sub(layout.size(), Ordering::Relaxed);
        }
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc_zeroed(layout) };
        if !ptr.is_null() {
            ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
            ALLOC_BYTES.fetch_add(layout.size(), Ordering::Relaxed);
            let live = LIVE_BYTES.fetch_add(layout.size(), Ordering::Relaxed) + layout.size();
            PEAK_BYTES.fetch_max(live, Ordering::Relaxed);
        }
        ptr
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let new_ptr = unsafe { System.realloc(ptr, layout, new_size) };
        if !new_ptr.is_null() {
            ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
            DEALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
            ALLOC_BYTES.fetch_add(new_size, Ordering::Relaxed);
            if new_size >= layout.size() {
                let live = LIVE_BYTES.fetch_add(new_size - layout.size(), Ordering::Relaxed)
                    + (new_size - layout.size());
                PEAK_BYTES.fetch_max(live, Ordering::Relaxed);
            } else {
                LIVE_BYTES.fetch_sub(layout.size() - new_size, Ordering::Relaxed);
            }
        }
        new_ptr
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

fn reset_counters() -> u64 {
    ALLOC_COUNT.store(0, Ordering::Relaxed);
    ALLOC_BYTES.store(0, Ordering::Relaxed);
    DEALLOC_COUNT.store(0, Ordering::Relaxed);
    let live = LIVE_BYTES.load(Ordering::Relaxed);
    PEAK_BYTES.store(live, Ordering::Relaxed);
    live as u64
}

fn live_bytes() -> u64 {
    LIVE_BYTES.load(Ordering::Relaxed) as u64
}

fn rss() -> (u64, u64) {
    let Ok(status) = fs::read_to_string("/proc/self/status") else {
        return (0, 0);
    };
    let (mut rss, mut hwm) = (0u64, 0u64);
    for line in status.lines() {
        if let Some(v) = line.strip_prefix("VmRSS:") {
            rss = v
                .split_whitespace()
                .next()
                .and_then(|s| s.parse().ok())
                .unwrap_or(0);
        } else if let Some(v) = line.strip_prefix("VmHWM:") {
            hwm = v
                .split_whitespace()
                .next()
                .and_then(|s| s.parse().ok())
                .unwrap_or(0);
        }
    }
    (rss, hwm)
}

// --- deterministic records and hashing ---------------------------------------

const SEED: u64 = 0x57_09_52_65_9d_3e_11_ab;

struct Fnv(u64);

impl Fnv {
    fn new() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }
    fn bytes(&mut self, bs: &[u8]) {
        for &b in bs {
            self.0 ^= u64::from(b);
            self.0 = self.0.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    fn u64v(&mut self, v: u64) {
        self.bytes(&v.to_le_bytes());
    }
}

fn record_seed(key: Key, version: u64) -> u64 {
    ((key.x as u32 as u64) << 40)
        ^ ((key.z as u32 as u64) << 16)
        ^ ((key.kind as u64) << 8)
        ^ version
        ^ SEED
}

fn record_size(key: Key, version: u64) -> usize {
    let spread = (record_seed(key, version) >> 17) as usize;
    match key.kind {
        KIND_CHUNK => 2048 + spread % 6144,
        KIND_ENTITIES => 384 + spread % 1536,
        _ => 128 + spread % 640,
    }
}

/// The record stored for `key` at `version`: a seed header tiled to size.
fn make_record(key: Key, version: u64) -> Vec<u8> {
    let seed = record_seed(key, version);
    let size = record_size(key, version);
    let mut out: Vec<u8> = Vec::with_capacity(size);
    out.extend_from_slice(&seed.to_le_bytes());
    out.extend_from_slice(&(size as u64).to_le_bytes());
    let mut x = seed | 1;
    while out.len() < 64 {
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        out.extend_from_slice(&x.wrapping_mul(0x2545_F491_4F6C_DD1D).to_le_bytes());
    }
    while out.len() < size {
        let take = out.len().min(size - out.len());
        out.extend_from_within(..take);
    }
    out
}

fn fail(message: &str) -> ! {
    eprintln!("memory_region_bench: oracle mismatch: {message}");
    std::process::exit(3);
}

/// Chunk slots written per region (of the 1024 a region can hold).
const SLOTS_PER_REGION: i32 = 24;
const KINDS: [u8; 3] = [KIND_CHUNK, KIND_ENTITIES, KIND_POI];

fn region_keys(rx: i32) -> Vec<Key> {
    let mut keys = Vec::with_capacity(SLOTS_PER_REGION as usize * KINDS.len());
    for slot in 0..SLOTS_PER_REGION {
        for &kind in &KINDS {
            keys.push(Key::new(kind, rx * 32 + slot % 32, slot / 32));
        }
    }
    keys
}

/// Read every key back, compare with the regenerated record, fold into `hash`.
fn verify_readback(
    store: &SectorStore,
    keys: &[Key],
    version: u64,
    hash: &mut Fnv,
) -> io::Result<()> {
    for &key in keys {
        let want = make_record(key, version);
        let got = store.read(key)?;
        match got.as_deref() {
            Some(bytes) if bytes == want.as_slice() => {
                hash.bytes(bytes);
            }
            _ => fail(&format!("record {key:?} version {version} differs")),
        }
    }
    Ok(())
}

/// FNV over every file in `dir`, in sorted name order, plus each file's len.
fn hash_store_files(dir: &Path, hash: &mut Fnv) -> io::Result<()> {
    let mut paths: Vec<PathBuf> = Vec::new();
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_file() {
            paths.push(path);
        }
    }
    paths.sort();
    let mut buf = [0u8; 8192];
    for path in &paths {
        hash.bytes(path.file_name().unwrap().to_string_lossy().as_bytes());
        hash.u64v(fs::metadata(path)?.len());
        let mut file = fs::File::open(path)?;
        loop {
            let n = file.read(&mut buf)?;
            if n == 0 {
                break;
            }
            hash.bytes(&buf[..n]);
        }
    }
    Ok(())
}

fn open_store(root: &Path) -> io::Result<(Arc<RealVfs>, SectorStore)> {
    let vfs = Arc::new(RealVfs::new(SyncMode::None));
    let options = SectorOptions {
        max_open_regions: 0,
        ..SectorOptions::default()
    };
    let store = SectorStore::open(vfs.clone(), root, options)?;
    Ok((vfs, store))
}

// --- phases -------------------------------------------------------------------

struct Phase {
    name: String,
    items: u64,
    hash: u64,
    baseline: u64,
    peak: u64,
    live_before_drop: u64,
    live_after_drop: u64,
    alloc_count: u64,
    alloc_bytes: u64,
    dealloc_count: u64,
    elapsed_ms: f64,
    rss_kib: u64,
    vmhwm_kib: u64,
}

struct Snap {
    baseline: u64,
    peak: u64,
    live_before_drop: u64,
    alloc_count: u64,
    alloc_bytes: u64,
    dealloc_count: u64,
    elapsed_ms: f64,
}

fn snap(baseline: u64, start: Instant) -> Snap {
    Snap {
        baseline,
        peak: PEAK_BYTES.load(Ordering::Relaxed) as u64,
        live_before_drop: live_bytes(),
        alloc_count: ALLOC_COUNT.load(Ordering::Relaxed) as u64,
        alloc_bytes: ALLOC_BYTES.load(Ordering::Relaxed) as u64,
        dealloc_count: DEALLOC_COUNT.load(Ordering::Relaxed) as u64,
        elapsed_ms: start.elapsed().as_secs_f64() * 1e3,
    }
}

/// Finish a phase after its data has been dropped.
fn finish(name: &str, items: u64, hash: u64, s: Snap) -> Phase {
    let live_after_drop = live_bytes();
    let (rss_kib, vmhwm_kib) = rss();
    Phase {
        name: name.to_string(),
        items,
        hash,
        baseline: s.baseline,
        peak: s.peak,
        live_before_drop: s.live_before_drop,
        live_after_drop,
        alloc_count: s.alloc_count,
        alloc_bytes: s.alloc_bytes,
        dealloc_count: s.dealloc_count,
        elapsed_ms: s.elapsed_ms,
        rss_kib,
        vmhwm_kib,
    }
}

fn run_suite(base: &Path, scales: &[usize], rounds: u64) -> io::Result<(Vec<Phase>, u64)> {
    let mut phases: Vec<Phase> = Vec::new();
    fs::create_dir_all(base)?;

    for &n in scales {
        let dir = base.join(format!("retained{n}"));
        let _ = fs::remove_dir_all(&dir);

        // Write phase: the store (open-region cache) stays alive for the snap.
        let baseline = reset_counters();
        let start = Instant::now();
        let mut hash = Fnv::new();
        let (vfs, store) = open_store(&dir)?;
        for r in 0..n as i32 {
            let keys = region_keys(r);
            let records: Vec<Vec<u8>> = keys.iter().map(|&k| make_record(k, 1)).collect();
            let writes: Vec<Write<'_>> = keys
                .iter()
                .zip(&records)
                .map(|(&k, rec)| (k, Some(rec.as_slice())))
                .collect();
            store.write(&writes)?;
        }
        store.sync()?;
        for r in 0..n as i32 {
            let keys = region_keys(r);
            verify_readback(&store, &keys, 1, &mut hash)?;
        }
        hash_store_files(&dir, &mut hash)?;
        let s = snap(baseline, start);
        let h = hash.0;
        drop(store);
        drop(vfs);
        phases.push(finish(
            &format!("write_retained_regions_{n}"),
            n as u64,
            h,
            s,
        ));

        // Reopen phase: the same cache rebuilt lazily by Region::load.
        let baseline = reset_counters();
        let start = Instant::now();
        let mut hash = Fnv::new();
        let (vfs, store) = open_store(&dir)?;
        for r in 0..n as i32 {
            let keys = region_keys(r);
            verify_readback(&store, &keys, 1, &mut hash)?;
        }
        let stats = store.stats()?;
        hash.u64v(stats.records);
        hash.u64v(stats.live_bytes);
        hash.u64v(stats.file_bytes);
        let s = snap(baseline, start);
        let h = hash.0;
        drop(store);
        drop(vfs);
        phases.push(finish(
            &format!("reopen_retained_regions_{n}"),
            n as u64,
            h,
            s,
        ));
    }

    // Write-batch phase: repeated overwrites of one region's records.
    {
        let dir = base.join("batches");
        let _ = fs::remove_dir_all(&dir);
        let keys = region_keys(0);
        let baseline = reset_counters();
        let start = Instant::now();
        let mut hash = Fnv::new();
        let (vfs, store) = open_store(&dir)?;
        for version in 1..=rounds {
            let records: Vec<Vec<u8>> = keys.iter().map(|&k| make_record(k, version)).collect();
            let writes: Vec<Write<'_>> = keys
                .iter()
                .zip(&records)
                .map(|(&k, rec)| (k, Some(rec.as_slice())))
                .collect();
            store.write(&writes)?;
        }
        store.sync()?;
        verify_readback(&store, &keys, rounds, &mut hash)?;
        hash_store_files(&dir, &mut hash)?;
        let s = snap(baseline, start);
        let h = hash.0;
        drop(store);
        drop(vfs);
        phases.push(finish("write_batches", keys.len() as u64, h, s));
    }

    let mut h = Fnv::new();
    h.u64v(SEED);
    for p in &phases {
        h.bytes(p.name.as_bytes());
        h.u64v(p.items);
        h.u64v(p.hash);
    }
    Ok((phases, h.0))
}

// --- main ---------------------------------------------------------------------

fn arg_fail(message: &str) -> ! {
    eprintln!("memory_region_bench: {message}");
    eprintln!("usage: memory_region_bench [--json] [--small] [--scratch DIR]");
    std::process::exit(2);
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let mut as_json = false;
    let mut small = false;
    let mut scratch: Option<PathBuf> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--json" => as_json = true,
            "--small" => small = true,
            "--scratch" => {
                i += 1;
                let Some(dir) = args.get(i) else {
                    arg_fail("--scratch requires a directory value");
                };
                scratch = Some(PathBuf::from(dir));
            }
            other => arg_fail(&format!("unknown argument {other}")),
        }
        i += 1;
    }
    let scales: &[usize] = if small { &[4, 16, 64] } else { &[16, 64, 256] };
    let rounds: u64 = if small { 3 } else { 6 };
    let scratch = scratch.unwrap_or_else(|| PathBuf::from("memory-region-bench-scratch"));
    let (rss0_kib, _) = rss();

    // Two in-process passes; hashes must agree between them.
    let mut reference: Option<Vec<(String, u64)>> = None;
    let mut last: Vec<Phase> = Vec::new();
    let mut global_hash = 0u64;
    for pass in 0..2 {
        let (phases, hash) = match run_suite(&scratch, scales, rounds) {
            Ok(done) => done,
            Err(error) => {
                eprintln!("memory_region_bench: {error}");
                return ExitCode::FAILURE;
            }
        };
        black_box(&phases);
        let hashes: Vec<(String, u64)> = phases.iter().map(|p| (p.name.clone(), p.hash)).collect();
        if let Some(expected) = &reference {
            if *expected != hashes {
                eprintln!(
                    "hash mismatch on pass {}: phase hashes differ from pass 0",
                    pass + 1
                );
                return ExitCode::from(3);
            }
        } else {
            reference = Some(hashes);
        }
        last = phases;
        global_hash = hash;
    }
    let (rss_kib, hwm_kib) = rss();

    if as_json {
        let mut out = format!(
            "{{\"benchmark\":\"memory_region_bench\",\"seed\":\"{SEED:#x}\",\"small\":{small},\
             \"hash\":\"{global_hash:016x}\",\"rss_start_kib\":{rss0_kib},\"rss_end_kib\":{rss_kib},\
             \"vmhwm_end_kib\":{hwm_kib},\
             \"sizes\":{{\"Region\":{},\"KindTable\":{}}},\"phases\":[",
            std::mem::size_of::<Region>(),
            std::mem::size_of::<KindTable>(),
        );
        for (index, p) in last.iter().enumerate() {
            if index > 0 {
                out.push(',');
            }
            out += &format!(
                "{{\"name\":\"{}\",\"items\":{},\"hash\":\"{:016x}\",\"alloc_count\":{},\
                 \"alloc_bytes\":{},\"dealloc_count\":{},\"baseline_live_bytes\":{},\
                 \"peak_live_bytes\":{},\"peak_delta_bytes\":{},\"live_before_drop_bytes\":{},\
                 \"live_before_drop_delta_bytes\":{},\"live_after_drop_bytes\":{},\
                 \"live_after_drop_delta_bytes\":{},\"elapsed_ms\":{:.3},\
                 \"rss_kib\":{},\"vmhwm_kib\":{}}}",
                p.name,
                p.items,
                p.hash,
                p.alloc_count,
                p.alloc_bytes,
                p.dealloc_count,
                p.baseline,
                p.peak,
                p.peak.saturating_sub(p.baseline),
                p.live_before_drop,
                p.live_before_drop as i128 - p.baseline as i128,
                p.live_after_drop,
                p.live_after_drop as i128 - p.baseline as i128,
                p.elapsed_ms,
                p.rss_kib,
                p.vmhwm_kib,
            );
        }
        out += "]}\n";
        print!("{out}");
    } else {
        println!(
            "memory_region_bench seed={SEED:#x} small={small} hash={global_hash:016x} \
             Region={} KindTable={}",
            std::mem::size_of::<Region>(),
            std::mem::size_of::<KindTable>(),
        );
        println!(
            "{:<34} {:>7} {:>10} {:>12} {:>14} {:>16} {:>12}",
            "phase", "items", "allocs", "alloc_B", "peak_delta_B", "live_before_d_B", "ms"
        );
        for p in &last {
            println!(
                "{:<34} {:>7} {:>10} {:>12} {:>14} {:>16} {:>12.3}",
                p.name,
                p.items,
                p.alloc_count,
                p.alloc_bytes,
                p.peak.saturating_sub(p.baseline),
                p.live_before_drop as i128 - p.baseline as i128,
                p.elapsed_ms,
            );
        }
        println!("rss_start_kib={rss0_kib} rss_end_kib={rss_kib} vmhwm_end_kib={hwm_kib}");
    }
    ExitCode::SUCCESS
}
