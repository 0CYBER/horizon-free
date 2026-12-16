//! Deterministic launcher download-path baseline (Phase 0 instrument, no
//! optimisation claims): `cargo run --release --manifest-path
//! launcher/Cargo.toml --example launcher_download_bench -- --json
//! --repeats 7` (the launcher is its own workspace).
//!
//! A local `127.0.0.1` ephemeral-port HTTP server (std `TcpListener`, one
//! thread per connection) serves seeded synthetic bodies of varied sizes.
//! No external network, no wall-clock inputs, no real user dirs. Three
//! phases per repeat, all through the public API where one exists:
//!
//! 1. `hash_verify`: stream SHA-1 (what `downloads.rs` verifies artifacts
//!    with) and SHA-256 over every body in 8 KiB chunks, compare to the
//!    precomputed digests.
//! 2. `disk_roundtrip`: write every body to a scratch dir, read it back,
//!    compare bytes.
//! 3. `download_batch`: full parallel batch download via the public
//!    `horizon_launcher::downloads::Downloader::batch` over the local
//!    server, then read back and compare. Verification reads are outside
//!    the timed region; the transfer itself is timed.
//!
//! The output hash is SHA-256 over each phase's hash (itself over file
//! index, length and contents/digests in fixture order). It is checked
//! against a hash taken directly from the fixture bodies and across
//! repeats: any mismatch exits non-zero. The scratch dir is the dedicated
//! subdir `.launcher-download-bench-<pid>` under the cwd, or under
//! `LAUNCHER_DOWNLOAD_BENCH_SCRATCH` when that is set (e.g. under `$HOME`
//! on a testbox); only that dedicated subdir is removed on exit, never
//! the directory named by the env var itself. The system temp dir is
//! never used. Launcher-home env vars are pointed at scratch subdirs when
//! unset before the downloader is built. The default fixture includes one
//! 33 MiB file, above `Config::default`'s 32 MiB segmented threshold, so
//! `download_batch` exercises the probe/segmented `Range` transfer path;
//! `--small` omits it to stay fast under callgrind.
//!
//! `--small` shrinks the fixture (21 files, ~1.25 MiB) so the binary runs
//! fast enough under callgrind: `valgrind --tool=callgrind <binary>
//! --small --repeats 1 --json`. Timing samples are medians with MAD
//! (mirroring `crates/horizon-world/examples/support/bench_support.rs`);
//! every repeat sample is emitted so spread on shared VMs stays visible.

use horizon_launcher::downloads::{Artifact, Config, Downloader};
use serde_json::{json, Value};
use sha1::Sha1;
use sha2::Sha256;
use std::{
    hint::black_box,
    io::{BufRead, BufReader, Write},
    net::{TcpListener, TcpStream},
    path::{Path, PathBuf},
    process::ExitCode,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
        Arc,
    },
    time::Instant,
};

const SEED: u64 = 0x5eed_cafe_1234_5678;
const HASH_CHUNK: usize = 8 << 10;
const DISK_CHUNK: usize = 64 << 10;

/// (count, bytes each) per size class.
fn size_classes(small: bool) -> Vec<(usize, usize)> {
    if small {
        vec![(16, 1 << 10), (4, 64 << 10), (1, 1 << 20)]
    } else {
        // The 33 MiB file clears `Config::default`'s 32 MiB segmented
        // threshold (`downloads.rs`), so the probe + segmented Range
        // transfer path executes in `download_batch`.
        vec![(512, 1 << 10), (32, 64 << 10), (4, 1 << 20), (1, 33 << 20)]
    }
}

/// Seeded xorshift64* byte stream; one body per seed, in-code only.
fn gen_body(seed: u64, len: usize) -> Vec<u8> {
    let mut state = seed | 1;
    let mut body = Vec::with_capacity(len);
    while body.len() < len {
        state ^= state >> 12;
        state ^= state << 25;
        state ^= state >> 27;
        let word = state.wrapping_mul(0x2545_f491_4f6c_dd1d);
        let take = (len - body.len()).min(8);
        body.extend_from_slice(&word.to_le_bytes()[..take]);
    }
    body
}

fn sha1_hex(data: &[u8]) -> String {
    format!("{:x}", <Sha1 as sha1::Digest>::digest(data))
}

fn sha256_hex(data: &[u8]) -> String {
    format!("{:x}", <Sha256 as sha2::Digest>::digest(data))
}

/// SHA-256 over (`index`, length, payload) tuples in fixture order.
struct OutputHasher(Sha256);
impl OutputHasher {
    fn new() -> Self {
        Self(<Sha256 as sha2::Digest>::new())
    }
    fn add(&mut self, index: usize, payload: &[u8]) {
        <Sha256 as sha2::Digest>::update(&mut self.0, (index as u64).to_le_bytes());
        <Sha256 as sha2::Digest>::update(&mut self.0, (payload.len() as u64).to_le_bytes());
        <Sha256 as sha2::Digest>::update(&mut self.0, payload);
    }
    fn finish(self) -> String {
        format!("{:x}", <Sha256 as sha2::Digest>::finalize(self.0))
    }
}

struct Fixture {
    bodies: Vec<Vec<u8>>,
    sha1s: Vec<String>,
    sha256s: Vec<String>,
    /// Directly from the fixture bodies, before any phase runs.
    expected_body_hash: String,
    /// From the per-file digests, in fixture order.
    expected_digest_hash: String,
    total_bytes: u64,
}

fn build_fixture(small: bool) -> Fixture {
    let mut bodies = Vec::new();
    for (count, len) in size_classes(small) {
        for _ in 0..count {
            let index = bodies.len() as u64;
            let seed = SEED ^ index.wrapping_mul(0xd1b5_4a32_d192_ed03);
            bodies.push(gen_body(seed, len));
        }
    }
    let sha1s: Vec<String> = bodies.iter().map(|b| sha1_hex(b.as_slice())).collect();
    let sha256s: Vec<String> = bodies.iter().map(|b| sha256_hex(b.as_slice())).collect();
    let mut body_hasher = OutputHasher::new();
    let mut digest_hasher = OutputHasher::new();
    let mut total_bytes = 0u64;
    for (index, body) in bodies.iter().enumerate() {
        total_bytes += body.len() as u64;
        body_hasher.add(index, body);
        digest_hasher.add(index, sha1s[index].as_bytes());
        digest_hasher.add(index, sha256s[index].as_bytes());
    }
    Fixture {
        bodies,
        sha1s,
        sha256s,
        expected_body_hash: body_hasher.finish(),
        expected_digest_hash: digest_hasher.finish(),
        total_bytes,
    }
}

fn phase_hash_verify(fixture: &Fixture) -> (f64, String) {
    let timer = Instant::now();
    let mut hasher = OutputHasher::new();
    for (index, body) in fixture.bodies.iter().enumerate() {
        let mut sha1 = <Sha1 as sha1::Digest>::new();
        let mut sha256 = <Sha256 as sha2::Digest>::new();
        for chunk in body.chunks(HASH_CHUNK) {
            <Sha1 as sha1::Digest>::update(&mut sha1, chunk);
            <Sha256 as sha2::Digest>::update(&mut sha256, chunk);
        }
        let digest1 = format!("{:x}", <Sha1 as sha1::Digest>::finalize(sha1));
        let digest256 = format!("{:x}", <Sha256 as sha2::Digest>::finalize(sha256));
        assert_eq!(digest1, fixture.sha1s[index], "sha1 mismatch file {index}");
        assert_eq!(
            digest256, fixture.sha256s[index],
            "sha256 mismatch file {index}"
        );
        hasher.add(index, digest1.as_bytes());
        hasher.add(index, digest256.as_bytes());
    }
    let elapsed = timer.elapsed().as_secs_f64();
    (elapsed, black_box(hasher.finish()))
}

fn body_hash(bodies: &[Vec<u8>]) -> String {
    let mut hasher = OutputHasher::new();
    for (index, body) in bodies.iter().enumerate() {
        hasher.add(index, body);
    }
    hasher.finish()
}

fn phase_disk_roundtrip(fixture: &Fixture, dir: &Path) -> (f64, String) {
    let _ = std::fs::remove_dir_all(dir);
    std::fs::create_dir_all(dir).expect("create disk phase dir");
    let timer = Instant::now();
    for (index, body) in fixture.bodies.iter().enumerate() {
        let mut file =
            std::fs::File::create(dir.join(index.to_string())).expect("create bench file");
        for chunk in body.chunks(DISK_CHUNK) {
            file.write_all(chunk).expect("write bench file");
        }
        file.flush().expect("flush bench file");
    }
    let mut readbacks = Vec::with_capacity(fixture.bodies.len());
    for (index, body) in fixture.bodies.iter().enumerate() {
        let back = std::fs::read(dir.join(index.to_string())).expect("read bench file");
        assert_eq!(back, *body, "disk mismatch file {index}");
        readbacks.push(back);
    }
    let elapsed = timer.elapsed().as_secs_f64();
    let hash = body_hash(&readbacks);
    let _ = std::fs::remove_dir_all(dir);
    (elapsed, black_box(hash))
}

/// Local HTTP server: std threads, keep-alive, `Range` -> 206 with
/// `Content-Range`, strong per-file `ETag`, no injected delay. Unknown
/// routes and out-of-range requests get an empty 404/416.
struct Server {
    base_url: String,
    requests: Arc<AtomicU64>,
    accepted: Arc<AtomicU64>,
}

fn handle_connection(stream: TcpStream, bodies: Arc<Vec<Vec<u8>>>, requests: Arc<AtomicU64>) {
    let _ = stream.set_nodelay(true);
    let Ok(clone) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(clone);
    let mut writer = stream;
    loop {
        let mut line = String::new();
        match reader.read_line(&mut line) {
            Ok(0) | Err(_) => return,
            Ok(_) => {}
        }
        let mut parts = line.split_whitespace();
        let method = parts.next().unwrap_or_default().to_owned();
        let path = parts.next().unwrap_or_default().to_owned();
        let mut range: Option<(u64, u64)> = None;
        let mut close = false;
        loop {
            line.clear();
            match reader.read_line(&mut line) {
                Ok(0) | Err(_) => return,
                Ok(_) => {}
            }
            if line == "\r\n" || line == "\n" {
                break;
            }
            let lower = line.to_ascii_lowercase();
            if let Some(value) = lower.strip_prefix("range: bytes=") {
                range = value
                    .trim()
                    .split_once('-')
                    .and_then(|(a, b)| Some((a.parse().ok()?, b.parse().ok()?)));
            } else if lower.starts_with("connection: close") {
                close = true;
            }
        }
        requests.fetch_add(1, Relaxed);
        let index = path
            .strip_prefix("/file/")
            .and_then(|rest| rest.parse::<usize>().ok());
        let (status, extra, body) = match index.filter(|i| *i < bodies.len()) {
            None => ("404 Not Found", String::new(), &[][..]),
            Some(i) => {
                let full = &bodies[i][..];
                match range {
                    Some((start, end)) if end < full.len() as u64 && start <= end => (
                        "206 Partial Content",
                        format!("Content-Range: bytes {start}-{end}/{}\r\n", full.len()),
                        &full[start as usize..=end as usize],
                    ),
                    Some(_) => ("416 Range Not Satisfiable", String::new(), &[][..]),
                    None => ("200 OK", String::new(), full),
                }
            }
        };
        let etag = match index {
            Some(i) => format!("ETag: \"launcher-download-bench-{i}\"\r\n"),
            None => String::new(),
        };
        let header = format!(
            "HTTP/1.1 {status}\r\nContent-Length: {}\r\n{etag}{extra}Accept-Ranges: bytes\r\nConnection: {}\r\n\r\n",
            body.len(),
            if close { "close" } else { "keep-alive" }
        );
        if writer.write_all(header.as_bytes()).is_err() {
            return;
        }
        if method != "HEAD" && writer.write_all(body).is_err() {
            return;
        }
        let _ = writer.flush();
        if close {
            return;
        }
    }
}

fn start_server(bodies: Arc<Vec<Vec<u8>>>) -> Server {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind bench server");
    let base_url = format!("http://{}", listener.local_addr().unwrap());
    let requests = Arc::new(AtomicU64::new(0));
    let accepted = Arc::new(AtomicU64::new(0));
    let accept_counter = accepted.clone();
    let thread_requests = requests.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { break };
            accept_counter.fetch_add(1, Relaxed);
            let conn_bodies = bodies.clone();
            let conn_requests = thread_requests.clone();
            std::thread::spawn(move || handle_connection(stream, conn_bodies, conn_requests));
        }
    });
    Server {
        base_url,
        requests,
        accepted,
    }
}

fn phase_download_batch(fixture: &Fixture, server: &Server, dir: &Path) -> (f64, String) {
    // Only an absent dir is fine to skip: any other removal failure leaves
    // files the downloader would validate-and-skip, silently benchmarking
    // validation instead of download. Stop before the timer starts.
    if let Err(e) = std::fs::remove_dir_all(dir) {
        if e.kind() != std::io::ErrorKind::NotFound {
            panic!("remove stale download dir {}: {e}", dir.display());
        }
    }
    std::fs::create_dir_all(dir).expect("create download dir");
    let artifacts: Vec<Artifact> = fixture
        .bodies
        .iter()
        .enumerate()
        .map(|(index, body)| Artifact {
            url: format!("{}/file/{index}", server.base_url),
            path: dir.join(index.to_string()),
            sha1: fixture.sha1s[index].clone(),
            size: Some(body.len() as u64),
        })
        .collect();
    // Outside the timed region: if a previous repeat left files behind the
    // downloader would validate and skip them, so the dir starts empty and
    // the engine is fresh per repeat.
    let elapsed = horizon_launcher::downloads::run(async move {
        let engine = Downloader::new(Config::default()).expect("downloader");
        let cancel = AtomicBool::new(false);
        let timer = Instant::now();
        engine
            .batch(&artifacts, &cancel, &|_| {})
            .await
            .expect("batch download");
        timer.elapsed().as_secs_f64()
    });
    let mut readbacks = Vec::with_capacity(fixture.bodies.len());
    for (index, body) in fixture.bodies.iter().enumerate() {
        let back = std::fs::read(dir.join(index.to_string()))
            .unwrap_or_else(|e| panic!("read downloaded file {index}: {e}"));
        assert_eq!(back, *body, "download mismatch file {index}");
        readbacks.push(back);
    }
    let hash = body_hash(&readbacks);
    let _ = std::fs::remove_dir_all(dir);
    (elapsed, black_box(hash))
}

fn median(values: &mut [f64]) -> f64 {
    values.sort_unstable_by(f64::total_cmp);
    let high = values.len() / 2;
    if values.len().is_multiple_of(2) {
        values[high - 1].midpoint(values[high])
    } else {
        values[high]
    }
}

/// Median + MAD with every sample, mirroring `bench_support::stats`.
fn stats(samples: &[f64]) -> Value {
    assert!(
        !samples.is_empty(),
        "benchmark must record at least one sample"
    );
    let mut scratch = samples.to_vec();
    let middle = median(&mut scratch);
    for (deviation, &sample) in scratch.iter_mut().zip(samples) {
        *deviation = (sample - middle).abs();
    }
    let mad = median(&mut scratch);
    let ratio = if middle != 0.0 {
        Some(mad / middle.abs())
    } else if mad == 0.0 {
        Some(0.0)
    } else {
        None
    };
    json!({
        "samples": samples,
        "median": middle,
        "mad": mad,
        "mad_over_median": ratio,
    })
}

struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn scratch_root() -> (Scratch, bool) {
    let (parent, from_env) = match std::env::var_os("LAUNCHER_DOWNLOAD_BENCH_SCRATCH") {
        Some(path) if !path.is_empty() => (PathBuf::from(path), true),
        _ => (std::env::current_dir().expect("cwd"), false),
    };
    // Always a dedicated subdir of the parent: `Scratch`'s Drop removes
    // only this path, never the parent named by the env var, which may
    // be a pre-populated directory (e.g. `$HOME` on a testbox).
    let path = parent.join(format!(".launcher-download-bench-{}", std::process::id()));
    if std::fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_symlink()) {
        panic!(
            "bench scratch {} is a symlink; refusing to use it",
            path.display()
        );
    }
    let _ = std::fs::remove_dir_all(&path);
    std::fs::create_dir_all(&path).expect("create bench scratch");
    (Scratch(path), from_env)
}

/// Point launcher-home env at scratch when unset, so nothing here can touch
/// a real user dir even if a library helper reads one.
fn isolate_env(scratch: &Path) {
    for (key, sub) in [
        ("HORIZON_HOME", "home"),
        ("HORIZON_LAUNCHER_HOME", "launcher-home"),
        ("XDG_DATA_HOME", "xdg-data"),
        ("XDG_CONFIG_HOME", "xdg-config"),
    ] {
        if std::env::var_os(key).is_none() {
            let dir = scratch.join(sub);
            let _ = std::fs::create_dir_all(&dir);
            std::env::set_var(key, dir);
        }
    }
    for key in ["HORIZON_LAUNCHER_NO_SELF_UPDATE", "HORIZON_NO_AUDIO"] {
        if std::env::var_os(key).is_none() {
            std::env::set_var(key, "1");
        }
    }
}

fn usage() -> ! {
    eprintln!(
        "usage: launcher_download_bench [--json] [--repeats N|--repeats=N] [--small] [--help]"
    );
    std::process::exit(2)
}

fn main() -> ExitCode {
    let mut json = false;
    let mut repeats = 7usize;
    let mut small = false;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--json" => json = true,
            "--small" => small = true,
            "--repeats" => {
                let value = args.next().unwrap_or_else(|| usage());
                repeats = value
                    .parse()
                    .ok()
                    .filter(|&n| n > 0)
                    .unwrap_or_else(|| usage());
            }
            "--help" | "-h" => {
                println!(
                    "usage: launcher_download_bench [--json] [--repeats N|--repeats=N] [--small] [--help]\n\
                     --small: 21 files (~1.25 MiB) for callgrind; default 549 files (~39.5 MiB, incl. one 33 MiB segmented-threshold file)\n\
                     scratch: dedicated .launcher-download-bench-<pid> subdir under LAUNCHER_DOWNLOAD_BENCH_SCRATCH or ./ (only the subdir is cleaned up)"
                );
                return ExitCode::SUCCESS;
            }
            other if other.starts_with("--repeats=") => {
                repeats = other["--repeats=".len()..]
                    .parse()
                    .ok()
                    .filter(|&n| n > 0)
                    .unwrap_or_else(|| usage());
            }
            _ => usage(),
        }
    }

    let (scratch, scratch_from_env) = scratch_root();
    isolate_env(&scratch.0);
    let fixture = build_fixture(small);
    let bodies = Arc::new(fixture.bodies.clone());
    let server = start_server(bodies);

    let mut hash_samples = Vec::with_capacity(repeats);
    let mut disk_samples = Vec::with_capacity(repeats);
    let mut download_samples = Vec::with_capacity(repeats);
    let mut phase_hashes: Vec<[String; 3]> = Vec::with_capacity(repeats);
    for repeat in 0..repeats {
        let (hash_secs, hash_out) = phase_hash_verify(&fixture);
        let (disk_secs, disk_out) =
            phase_disk_roundtrip(&fixture, &scratch.0.join(format!("disk-{repeat}")));
        let (download_secs, download_out) = phase_download_batch(
            &fixture,
            &server,
            &scratch.0.join(format!("download-{repeat}")),
        );
        hash_samples.push(hash_secs);
        disk_samples.push(disk_secs);
        download_samples.push(download_secs);
        phase_hashes.push([hash_out, disk_out, download_out]);
    }

    let mut consistent = true;
    for phase in 0..3 {
        let first = &phase_hashes[0][phase];
        if phase_hashes.iter().any(|hashes| &hashes[phase] != first) {
            consistent = false;
        }
    }
    if phase_hashes[0][0] != fixture.expected_digest_hash
        || phase_hashes[0][1] != fixture.expected_body_hash
        || phase_hashes[0][2] != fixture.expected_body_hash
    {
        consistent = false;
    }
    let mut overall = OutputHasher::new();
    for (phase, digest) in phase_hashes[0].iter().enumerate() {
        overall.add(phase, digest.as_bytes());
    }
    let output_hash = overall.finish();

    let classes: Vec<Value> = size_classes(small)
        .iter()
        .map(|&(count, bytes)| json!({"count": count, "bytes_each": bytes}))
        .collect();
    let report = json!({
        "benchmark": "launcher_download",
        "unit": "s_per_repeat",
        "seed": SEED,
        "small": small,
        "repeats": repeats,
        "files": fixture.bodies.len(),
        "total_bytes": fixture.total_bytes,
        "size_classes": classes,
        "phases": {
            "hash_verify": stats(&hash_samples),
            "disk_roundtrip": stats(&disk_samples),
            "download_batch": stats(&download_samples),
        },
        "downloader": "public horizon_launcher::downloads::Downloader::batch (Config::default)",
        "server": "127.0.0.1 ephemeral, std TcpListener threads, no injected delay",
        "scratch_from_env": scratch_from_env,
        "requests": server.requests.load(Relaxed),
        "accepted_connections": server.accepted.load(Relaxed),
        "expected_body_hash": fixture.expected_body_hash,
        "expected_digest_hash": fixture.expected_digest_hash,
        "phase_output_hashes": {
            "hash_verify": phase_hashes[0][0],
            "disk_roundtrip": phase_hashes[0][1],
            "download_batch": phase_hashes[0][2],
        },
        "output_hash": output_hash,
        "hash_consistent": consistent,
    });

    if json {
        println!("{report}");
    } else {
        println!(
            "Launcher download bench (s/repeat; {} repeats; {} files, {} bytes; small={small})",
            repeats,
            fixture.bodies.len(),
            fixture.total_bytes
        );
        for (name, samples) in [
            ("hash_verify", &hash_samples),
            ("disk_roundtrip", &disk_samples),
            ("download_batch", &download_samples),
        ] {
            let s = stats(samples);
            println!(
                "{name:>15}: median {:.3} ms, MAD {:.3} ms, MAD/median {:.2}%, samples_ms={:?}",
                s["median"].as_f64().unwrap() * 1e3,
                s["mad"].as_f64().unwrap() * 1e3,
                s["mad_over_median"].as_f64().unwrap_or(f64::NAN) * 100.0,
                samples
                    .iter()
                    .map(|v| (v * 1e3 * 100.0).round() / 100.0)
                    .collect::<Vec<_>>(),
            );
        }
        println!("output_hash={output_hash} consistent={consistent}");
    }
    if !consistent {
        eprintln!("launcher_download_bench: output hash differs across repeats or from fixture");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
