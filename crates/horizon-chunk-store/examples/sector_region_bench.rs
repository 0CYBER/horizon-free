//! Phase-A bench for the native sector store (`sector::region::Region`):
//! write batches, read-back with checksum verification, and index decode
//! (`Region::load`) per chunk, on deterministic records with realistic
//! size variety (chunk / entities / poi kinds).
//!
//! Run: `cargo run --release -p horizon-chunk-store --example sector_region_bench
//! -- --json --small --scratch <dir>` (`--small` shrinks every dimension).
//! The printed `sha256` covers the whole region file and `readback_digest`
//! every record read back. The bench itself exits 3 only when a record read
//! back differs from the record generated for it; it does not compare runs —
//! callers comparing a base/branch pair must check that both arms print the
//! same digests. Timings cover only `Region::write`, `Region::read` and
//! `Region::load`; record generation is untimed. The VFS runs with
//! `SyncMode::None` by design (this bench measures CPU paths, not durability
//! flushes), so `sync_noop_ns` — reported separately and excluded from
//! `total_ns` — only measures one no-op sync dispatch, never a file sync.

use horizon_chunk_store::{
    KIND_CHUNK, KIND_ENTITIES, KIND_POI, Key,
    sector::region::{Epoch, Region},
    vfs::{RealVfs, SyncMode, Vfs},
};
use std::{
    collections::BTreeSet,
    env, fs,
    hint::black_box,
    io,
    path::PathBuf,
    process::ExitCode,
    sync::Arc,
    time::{Duration, Instant},
};

// --- deterministic records ---------------------------------------------------

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
}

fn record_size(rng: &mut Rng, kind: u8) -> usize {
    match kind {
        KIND_CHUNK => 6 * 1024 + (rng.next() % (40 * 1024)) as usize,
        KIND_ENTITIES => 256 + (rng.next() % (6 * 1024)) as usize,
        _ => 64 + (rng.next() % (2 * 1024)) as usize,
    }
}

fn make_record(seed: u64, size: usize) -> Vec<u8> {
    // Deterministic patterned payload: a 64-byte rng block tiled to `size`.
    // Content only needs variety across records; generation is untimed, so
    // keep it cheap and out of the profile.
    let mut rng = Rng(seed | 1);
    let mut out: Vec<u8> = Vec::with_capacity(size);
    out.extend_from_slice(&seed.to_le_bytes());
    out.extend_from_slice(&(size as u64).to_le_bytes());
    while out.len() < 64 {
        out.extend_from_slice(&rng.next().to_le_bytes());
    }
    while out.len() < size {
        let take = out.len().min(size - out.len());
        out.extend_from_within(..take);
    }
    out
}

// --- minimal SHA-256 (oracle; this crate has no digest dependency) -----------

const SHA_K: [u32; 64] = [
    0x428a_2f98,
    0x7137_4491,
    0xb5c0_fbcf,
    0xe9b5_dba5,
    0x3956_c25b,
    0x59f1_11f1,
    0x923f_82a4,
    0xab1c_5ed5,
    0xd807_aa98,
    0x1283_5b01,
    0x2431_85be,
    0x550c_7dc3,
    0x72be_5d74,
    0x80de_b1fe,
    0x9bdc_06a7,
    0xc19b_f174,
    0xe49b_69c1,
    0xefbe_4786,
    0x0fc1_9dc6,
    0x240c_a1cc,
    0x2de9_2c6f,
    0x4a74_84aa,
    0x5cb0_a9dc,
    0x76f9_88da,
    0x983e_5152,
    0xa831_c66d,
    0xb003_27c8,
    0xbf59_7fc7,
    0xc6e0_0bf3,
    0xd5a7_9147,
    0x06ca_6351,
    0x1429_2967,
    0x27b7_0a85,
    0x2e1b_2138,
    0x4d2c_6dfc,
    0x5338_0d13,
    0x650a_7354,
    0x766a_0abb,
    0x81c2_c92e,
    0x9272_2c85,
    0xa2bf_e8a1,
    0xa81a_664b,
    0xc24b_8b70,
    0xc76c_51a3,
    0xd192_e819,
    0xd699_0624,
    0xf40e_3585,
    0x106a_a070,
    0x19a4_c116,
    0x1e37_6c08,
    0x2748_774c,
    0x34b0_bcb5,
    0x391c_0cb3,
    0x4ed8_aa4a,
    0x5b9c_ca4f,
    0x682e_6ff3,
    0x748f_82ee,
    0x78a5_636f,
    0x84c8_7814,
    0x8cc7_0208,
    0x90be_fffa,
    0xa450_6ceb,
    0xbef9_a3f7,
    0xc671_78f2,
];

struct Sha256 {
    state: [u32; 8],
    buf: [u8; 64],
    buf_len: usize,
    total: u64,
}

impl Sha256 {
    fn new() -> Self {
        Self {
            state: [
                0x6a09_e667,
                0xbb67_ae85,
                0x3c6e_f372,
                0xa54f_f53a,
                0x510e_527f,
                0x9b05_688c,
                0x1f83_d9ab,
                0x5be0_cd19,
            ],
            buf: [0; 64],
            buf_len: 0,
            total: 0,
        }
    }
    fn compress(state: &mut [u32; 8], block: &[u8]) {
        // SAFETY: indexes are in range by construction (64-word schedule over a
        // full 64-byte block); this bench-only hash keeps the oracle cheap.
        let mut w = [0u32; 64];
        unsafe {
            for i in 0..16 {
                let at = i * 4;
                *w.get_unchecked_mut(i) = u32::from_be_bytes([
                    *block.get_unchecked(at),
                    *block.get_unchecked(at + 1),
                    *block.get_unchecked(at + 2),
                    *block.get_unchecked(at + 3),
                ]);
            }
            for i in 16..64 {
                let x = *w.get_unchecked(i - 15);
                let s0 = x.rotate_right(7) ^ x.rotate_right(18) ^ (x >> 3);
                let y = *w.get_unchecked(i - 2);
                let s1 = y.rotate_right(17) ^ y.rotate_right(19) ^ (y >> 10);
                *w.get_unchecked_mut(i) = (*w.get_unchecked(i - 16))
                    .wrapping_add(s0)
                    .wrapping_add(*w.get_unchecked(i - 7))
                    .wrapping_add(s1);
            }
            let (mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h) = (
                *state.get_unchecked(0),
                *state.get_unchecked(1),
                *state.get_unchecked(2),
                *state.get_unchecked(3),
                *state.get_unchecked(4),
                *state.get_unchecked(5),
                *state.get_unchecked(6),
                *state.get_unchecked(7),
            );
            for i in 0..64 {
                let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
                let ch = (e & f) ^ (!e & g);
                let t1 = h
                    .wrapping_add(s1)
                    .wrapping_add(ch)
                    .wrapping_add(*SHA_K.get_unchecked(i))
                    .wrapping_add(*w.get_unchecked(i));
                let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
                let maj = (a & b) ^ (a & c) ^ (b & c);
                let t2 = s0.wrapping_add(maj);
                h = g;
                g = f;
                f = e;
                e = d.wrapping_add(t1);
                d = c;
                c = b;
                b = a;
                a = t1.wrapping_add(t2);
            }
            for (slot, v) in state.iter_mut().zip([a, b, c, d, e, f, g, h]) {
                *slot = slot.wrapping_add(v);
            }
        }
    }
    fn update(&mut self, mut data: &[u8]) {
        self.total = self.total.wrapping_add(data.len() as u64);
        if self.buf_len > 0 {
            let take = (64 - self.buf_len).min(data.len());
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
            self.buf_len += take;
            data = &data[take..];
            if self.buf_len == 64 {
                let block = self.buf;
                Self::compress(&mut self.state, &block);
                self.buf_len = 0;
            }
        }
        while data.len() >= 64 {
            Self::compress(&mut self.state, &data[..64]);
            data = &data[64..];
        }
        if !data.is_empty() {
            self.buf[..data.len()].copy_from_slice(data);
            self.buf_len = data.len();
        }
    }
    fn hex(mut self) -> String {
        let bit_len = self.total.wrapping_mul(8);
        self.update(&[0x80]);
        while self.buf_len != 56 {
            self.update(&[0]);
        }
        // `total` was bumped by the padding updates; write the length directly.
        self.buf[56..64].copy_from_slice(&bit_len.to_be_bytes());
        let block = self.buf;
        Self::compress(&mut self.state, &block);
        let mut out = String::with_capacity(64);
        for word in self.state {
            out.push_str(&format!("{word:08x}"));
        }
        out
    }
}

fn sha256_hex(data: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(data);
    hasher.hex()
}

// --- bench -------------------------------------------------------------------

fn fail(message: &str) -> ! {
    eprintln!("sector_region_bench: oracle mismatch: {message}");
    std::process::exit(3);
}

fn arg_fail(message: &str) -> ! {
    eprintln!("sector_region_bench: {message}");
    eprintln!(
        "usage: sector_region_bench [--json] [--small] [--chunks N] [--rounds N] \
         [--loads N] [--batch N] [--scratch DIR]"
    );
    std::process::exit(2);
}

/// The value after the option at `*i`, advancing `*i` to it. Missing or
/// non-numeric values are usage errors, never silently defaulted.
fn numeric_arg(args: &[String], i: &mut usize, name: &str) -> usize {
    *i += 1;
    let Some(value) = args.get(*i) else {
        arg_fail(&format!("{name} requires a numeric value"));
    };
    value
        .parse()
        .unwrap_or_else(|_| arg_fail(&format!("invalid value for {name}: {value:?}")))
}

fn run() -> io::Result<String> {
    let args: Vec<String> = env::args().skip(1).collect();
    let mut small = false;
    let mut chunks: Option<usize> = None;
    let mut rounds: Option<usize> = None;
    let mut loads: Option<usize> = None;
    let mut batch: Option<usize> = None;
    let mut scratch: Option<PathBuf> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--json" => {}
            "--small" => small = true,
            "--chunks" => chunks = Some(numeric_arg(&args, &mut i, "--chunks")),
            "--rounds" => rounds = Some(numeric_arg(&args, &mut i, "--rounds")),
            "--loads" => loads = Some(numeric_arg(&args, &mut i, "--loads")),
            "--batch" => batch = Some(numeric_arg(&args, &mut i, "--batch")),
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
    let chunks = chunks.unwrap_or(if small { 64 } else { 512 }).min(1024);
    if chunks == 0 {
        arg_fail("--chunks must be at least 1");
    }
    let rounds = rounds.unwrap_or(if small { 2 } else { 4 });
    let loads = loads.unwrap_or(if small { 3 } else { 10 });
    let batch_positions = batch.unwrap_or(if small { 16 } else { 32 }).max(1);
    let scratch = scratch.unwrap_or_else(|| PathBuf::from("sector-region-bench-scratch"));
    fs::create_dir_all(&scratch)?;
    let path = scratch.join("r.0.0.sr");
    let _ = fs::remove_file(&path);

    // Keys and untimed record versions: versions[v][record].
    let kinds = [KIND_CHUNK, KIND_ENTITIES, KIND_POI];
    let mut keys: Vec<Key> = Vec::with_capacity(chunks * kinds.len());
    for pos in 0..chunks {
        for &kind in &kinds {
            keys.push(Key::new(kind, (pos % 32) as i32, (pos / 32) as i32));
        }
    }
    let mut versions: Vec<Vec<Vec<u8>>> = Vec::with_capacity(rounds + 1);
    for version in 0..=rounds {
        let mut records = Vec::with_capacity(keys.len());
        let mut rng = Rng(0x5eed_0000 + version as u64);
        for &key in &keys {
            let size = record_size(&mut rng, key.kind);
            let seed = (key.x as u64) << 40
                ^ (key.z as u64) << 16
                ^ (key.kind as u64) << 8
                ^ version as u64;
            records.push(make_record(seed, size));
        }
        versions.push(records);
    }
    let records_per_batch = batch_positions * kinds.len();
    let deleted = chunks.min(16); // poi records of the first positions, deleted last

    let vfs = Arc::new(RealVfs::new(SyncMode::None));
    let file = vfs.open(&path, true)?;
    let region = Region::empty(0, 0, file, 8);

    let mut write_elapsed = Duration::ZERO;
    let mut flush = 0u64;
    let mut write_batch = |batch: &[(Key, Option<&[u8]>)]| {
        flush += 1;
        let epoch = Epoch {
            flush,
            committed: flush - 1,
        };
        let started = Instant::now();
        region.write(batch, epoch)?;
        write_elapsed += started.elapsed();
        Ok::<(), io::Error>(())
    };
    for version in 0..=rounds {
        let mut at = 0;
        while at < keys.len() {
            let end = (at + records_per_batch).min(keys.len());
            let batch: Vec<(Key, Option<&[u8]>)> = (at..end)
                .map(|idx| (keys[idx], Some(versions[version][idx].as_slice())))
                .collect();
            write_batch(&batch)?;
            at = end;
        }
    }
    // Delete the poi records of the first `deleted` positions.
    let delete_batch: Vec<(Key, Option<&[u8]>)> = (0..deleted)
        .map(|pos| (keys[pos * kinds.len() + 2], None))
        .collect();
    write_batch(&delete_batch)?;

    // SyncMode::None: this dispatch returns immediately and measures no file
    // sync. Reported as sync_noop_ns, excluded from total_ns (see header).
    let sync_started = Instant::now();
    region.file.sync()?;
    let sync_noop_elapsed = sync_started.elapsed();

    // Read phase: timed reads, untimed verification.
    let mut read_elapsed = Duration::ZERO;
    let mut readback_digest: u64 = 0;
    let final_version = &versions[rounds];
    let mut live_bytes = 0u64;
    for (idx, &key) in keys.iter().enumerate() {
        let started = Instant::now();
        let got = region.read(key)?;
        read_elapsed += started.elapsed();
        let pos = idx / kinds.len();
        let expected: Option<&[u8]> = if key.kind == KIND_POI && pos < deleted {
            None
        } else {
            Some(final_version[idx].as_slice())
        };
        match (got.as_deref(), expected) {
            (Some(bytes), Some(want)) => {
                if bytes != want {
                    fail(&format!("record {idx} bytes differ"));
                }
                black_box(bytes.len());
                live_bytes += bytes.len() as u64;
                readback_digest =
                    readback_digest.rotate_left(5) ^ xxhash_rust::xxh3::xxh3_64(bytes);
            }
            (None, None) => readback_digest = readback_digest.rotate_left(5) ^ 0xff00,
            _ => fail(&format!("record {idx} presence differs")),
        }
    }

    // Load (index decode) phase.
    let mut load_elapsed = Duration::ZERO;
    let abandoned = BTreeSet::new();
    for _ in 0..loads.max(1) {
        let started = Instant::now();
        let handle = vfs.open(&path, false)?;
        let loaded = Region::load(0, 0, handle, flush, &abandoned, false, false)?;
        load_elapsed += started.elapsed();
        black_box(&loaded);
    }

    let file_bytes = fs::metadata(&path)?.len();
    let region_sha = sha256_hex(&fs::read(&path)?);
    let readback_sha = format!("{readback_digest:016x}");
    let total = write_elapsed + read_elapsed + load_elapsed;
    let per = |d: Duration| d.as_nanos() as f64 / chunks as f64;
    Ok(format!(
        "{{\"chunks\":{chunks},\"records\":{},\"rounds\":{rounds},\"bytes\":{live_bytes},\
         \"file_bytes\":{file_bytes},\"total_ns\":{},\"ns_per_chunk\":{:.1},\
         \"write_ns\":{},\"read_ns\":{},\"load_ns\":{},\"sync_noop_ns\":{},\
         \"write_ns_per_chunk\":{:.1},\"read_ns_per_chunk\":{:.1},\
         \"load_ns_per_chunk\":{:.1},\"sha256\":\"{region_sha}\",\
         \"readback_digest\":\"{readback_sha}\"}}",
        keys.len(),
        total.as_nanos(),
        per(total),
        write_elapsed.as_nanos(),
        read_elapsed.as_nanos(),
        load_elapsed.as_nanos(),
        sync_noop_elapsed.as_nanos(),
        per(write_elapsed),
        per(read_elapsed),
        per(load_elapsed),
    ))
}

fn main() -> ExitCode {
    match run() {
        Ok(json) => {
            println!("{json}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("sector_region_bench: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sha256_known_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_hex(&vec![b'a'; 1_000_000]),
            "cdc76e5c9914fb9281a1c7e9a05b45dcc5310d5c055ba86b2b2e4098591a07d"
        );
    }
}
