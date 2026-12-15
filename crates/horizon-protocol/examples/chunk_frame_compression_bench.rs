//! Deterministic bench for the production TCP compression path.
//!
//! Drives a real loopback `TcpStream` through
//! `Connection::from_stream` + `set_compression(256)` + `Connection::send`,
//! i.e. `ConnWriter::send` -> `ConnWriter::contents` (`Framing::Network`)
//! -> `frame::contents` -> `deflate_into` for bodies at or above the
//! threshold. This is the path `compression_bench`'s plain mode does not
//! reach (it duplicates the deflate loop inline) and a memory
//! `Connection::local` cannot reach it at all (memory framing bypasses
//! network compression). The receiver is a raw `TcpStream` sink on a
//! second thread: it only drains the socket into a buffer, so the timed
//! region is the sender's compression + framing + `write_all` syscalls.
//! Framing is parsed back out of the drained wire (untimed) to record
//! per-packet compressed-content lengths and SHA-256 digests; every
//! repeat must reproduce the untimed oracle pass byte for byte, or the
//! process exits non-zero. Those lengths/digests are the oracle future
//! `frame.rs` optimisations must preserve.
//!
//! Bodies are synthetic and fixed-seed: small below-threshold packets
//! plus chunk-like packets (one body ~= one chunk packet's worth of
//! section/light data: runs, short periods, low-nibble noise and sparse
//! bytes in 512-byte blocks). No `#[test]` harness, no game resources.
//!
//! ```text
//! cargo run --release -p horizon-protocol --example chunk_frame_compression_bench -- --json --repeats 7
//! cargo run --release -p horizon-protocol --example chunk_frame_compression_bench -- --small --json --repeats 1   # callgrind/cachegrind
//! ```
use horizon_protocol::{buf::write_varint, connection::Connection};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    hint::black_box,
    io::Read,
    net::TcpListener,
    time::{Duration, Instant},
};

#[path = "protocol_bench/bench_support.rs"]
mod bench_support;

const THRESHOLD: i32 = 256;
/// Synthetic packet id carried in every body (1-byte VarInt).
const PACKET_ID: i32 = 42;
const USAGE: &str =
    "usage: chunk_frame_compression_bench [--json] [--repeats N] [--seed N] [--small]";

/// Small fixed-seed xorshift64*; fixture generation only.
struct Lcg(u64);
impl Lcg {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 11
    }
}

fn body_with_id(payload: &[u8]) -> Vec<u8> {
    let mut body = Vec::with_capacity(payload.len() + 5);
    write_varint(&mut body, PACKET_ID);
    body.extend_from_slice(payload);
    body
}

/// One small below-threshold packet body: `payload_len` patterned bytes.
fn small_body(index: usize, payload_len: usize) -> Vec<u8> {
    let payload: Vec<u8> = (0..payload_len)
        .map(|j| ((index * 31 + j * 7 + (j >> 3)) % 251) as u8)
        .collect();
    body_with_id(&payload)
}

/// One chunk-like packet body: `payload_len` bytes in 512-byte blocks
/// mixing runs, short periods, low-nibble noise and sparse bytes, like
/// packed palette longs and light layers.
fn chunk_body(seed: u64, index: usize, payload_len: usize) -> Vec<u8> {
    let mut rng =
        Lcg(seed ^ 0x9E37_79B9_7F4A_7C15u64 ^ (index as u64).wrapping_mul(0x100_0000_01B3));
    let mut payload = Vec::with_capacity(payload_len);
    let mut block = 0usize;
    while payload.len() < payload_len {
        let take = 512.min(payload_len - payload.len());
        match (block + index) % 5 {
            0 => {
                let b = (rng.next() & 15) as u8;
                payload.resize(payload.len() + take, b);
            }
            1 => {
                let period = 7 + (block % 3) * 6;
                let base = (rng.next() & 31) as u8;
                payload.extend((0..take).map(|j| base.wrapping_add((j % period) as u8)));
            }
            2 => payload.extend((0..take).map(|_| (rng.next() & 15) as u8)),
            3 => payload.extend((0..take).map(|j| {
                if j % 512 < 300 {
                    (rng.next() & 3) as u8
                } else {
                    (rng.next() & 15) as u8
                }
            })),
            _ => payload.extend((0..take).map(|j| if j % 37 == 0 { rng.next() as u8 } else { 0 })),
        }
        block += 1;
    }
    body_with_id(&payload)
}

struct Workload {
    name: &'static str,
    bodies: Vec<Vec<u8>>,
    passes_per_sample: usize,
    /// Name of the unit samples are normalised by ("packet" or
    /// "chunk_equivalent"); one chunk-like body is one chunk equivalent.
    per: &'static str,
}

/// The drained wire of one `run_pass`, parsed back into frames.
struct Parsed {
    content_lengths: Vec<usize>,
    frames: usize,
    first_pass_end: usize,
}

struct Oracle {
    wire_bytes_per_pass: usize,
    wire_sha256_per_pass: String,
    wire_sha256_full: String,
    content_lengths_per_pass: Vec<usize>,
}

/// Parse VarInt21 length-prefixed frames out of the drained wire.
/// Sink-side bookkeeping only; never on the timed path.
fn parse_wire(wire: &[u8], packets_per_pass: usize) -> Result<Parsed, String> {
    let mut pos = 0usize;
    let mut content_lengths = Vec::new();
    let mut first_pass_end = None;
    while pos < wire.len() {
        let mut len = 0usize;
        let mut header = 0usize;
        loop {
            let Some(&b) = wire.get(pos + header) else {
                return Err("truncated frame length".into());
            };
            if header >= 3 {
                return Err("frame length wider than 21 bits".into());
            }
            len |= usize::from(b & 0x7F) << (7 * header);
            header += 1;
            if b & 0x80 == 0 {
                break;
            }
        }
        if len == 0 {
            return Err("zero-length frame".into());
        }
        let end = pos
            .checked_add(header)
            .and_then(|at| at.checked_add(len))
            .ok_or("frame size overflow")?;
        if end > wire.len() {
            return Err("truncated frame body".into());
        }
        content_lengths.push(len);
        pos = end;
        if content_lengths.len() == packets_per_pass {
            first_pass_end = Some(pos);
        }
    }
    let frames = content_lengths.len();
    Ok(Parsed {
        content_lengths,
        frames,
        first_pass_end: first_pass_end.ok_or("fewer frames than one pass")?,
    })
}

fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

/// Send every body `passes` times over a fresh loopback TCP connection
/// with compression on, draining the wire on a raw receiver thread.
/// Returns the send-loop elapsed time (when `timed`) and the wire bytes.
fn run_pass(bodies: &[Vec<u8>], passes: usize, timed: bool) -> (Option<Duration>, Vec<u8>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback listener");
    let addr = listener.local_addr().expect("loopback address");
    let receiver = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept loopback");
        stream
            .set_read_timeout(Some(Duration::from_secs(120)))
            .expect("receiver read timeout");
        let mut wire = Vec::new();
        let mut buf = [0u8; 64 << 10];
        loop {
            match stream.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => wire.extend_from_slice(&buf[..n]),
                Err(e) => panic!("receiver read failed: {e}"),
            }
        }
        wire
    });
    let stream = std::net::TcpStream::connect(addr).expect("connect loopback");
    let mut connection = Connection::from_stream(stream).expect("TCP connection");
    connection.set_compression(THRESHOLD);
    assert!(
        !connection.is_memory(),
        "bench must drive the TCP path, not memory framing"
    );
    let start = timed.then(Instant::now);
    for _ in 0..passes {
        for body in bodies {
            connection.send(body).expect("TCP send");
        }
    }
    let elapsed = start.map(|at| at.elapsed());
    connection.writer.shutdown();
    drop(connection);
    let wire = receiver.join().expect("receiver thread");
    black_box(&wire);
    (elapsed, wire)
}

/// Oracle-check one drained wire against the untimed pass for `workload`.
fn verify_wire(workload: &Workload, wire: &[u8], oracle: &Oracle) -> Result<(), String> {
    let parsed = parse_wire(wire, workload.bodies.len())?;
    let expected_frames = workload.bodies.len() * workload.passes_per_sample;
    if parsed.frames != expected_frames {
        return Err(format!(
            "frame count {} != {expected_frames}",
            parsed.frames
        ));
    }
    // The full-wire digest subsumes the per-pass digest (its bytes are a
    // prefix of the same wire); re-hashing the prefix per repeat would
    // only add oracle cost to a callgrind profile of the send path.
    if sha256_hex(wire) != oracle.wire_sha256_full {
        return Err("full wire digest changed between repeats".into());
    }
    if parsed.content_lengths[..workload.bodies.len()] != oracle.content_lengths_per_pass[..] {
        return Err("compressed content lengths changed between repeats".into());
    }
    Ok(())
}

fn measure(workload: &Workload, repeats: usize) -> (Vec<f64>, Oracle) {
    // Untimed oracle pass over the real TCP path.
    let (_, wire) = run_pass(&workload.bodies, workload.passes_per_sample, false);
    let parsed = parse_wire(&wire, workload.bodies.len())
        .unwrap_or_else(|e| fail(&format!("{}: oracle wire: {e}", workload.name)));
    let expected_frames = workload.bodies.len() * workload.passes_per_sample;
    if parsed.frames != expected_frames {
        fail(&format!(
            "{}: oracle frame count {} != {expected_frames}",
            workload.name, parsed.frames
        ));
    }
    let oracle = Oracle {
        wire_bytes_per_pass: parsed.first_pass_end,
        wire_sha256_per_pass: sha256_hex(&wire[..parsed.first_pass_end]),
        wire_sha256_full: sha256_hex(&wire),
        content_lengths_per_pass: parsed.content_lengths[..workload.bodies.len()].to_vec(),
    };
    let units_per_sample = (workload.bodies.len() * workload.passes_per_sample) as f64;
    let mut samples = Vec::with_capacity(repeats);
    for _ in 0..repeats {
        let (elapsed, wire) = run_pass(&workload.bodies, workload.passes_per_sample, true);
        if let Err(e) = verify_wire(workload, &wire, &oracle) {
            fail(&format!(
                "{}: wire oracle mismatch: {e}\n  oracle per-pass {} {}\n  repeat digest {}",
                workload.name,
                oracle.wire_sha256_per_pass,
                oracle.content_lengths_per_pass.len(),
                sha256_hex(&wire)
            ));
        }
        samples.push(elapsed.expect("timed pass").as_secs_f64() * 1e9 / units_per_sample);
    }
    (samples, oracle)
}

fn fail(message: &str) -> ! {
    eprintln!("FAIL: {message}");
    std::process::exit(1);
}

/// The value after the flag at `*i`, advancing past it. A following option
/// (or nothing) is not a value: `--repeats --json` must fail, not silently
/// keep the default and drop `--json`.
fn required_value(args: &[String], i: &mut usize, flag: &str) -> String {
    *i += 1;
    match args.get(*i) {
        Some(v) if !v.starts_with('-') => v.clone(),
        _ => {
            eprintln!("{flag} requires a value");
            std::process::exit(2);
        }
    }
}

fn parse_num<T: std::str::FromStr>(flag: &str, v: &str) -> T {
    v.parse().unwrap_or_else(|_| {
        eprintln!("invalid value for {flag}: {v}");
        std::process::exit(2);
    })
}

fn parse_seed(flag: &str, v: &str) -> u64 {
    if let Some(hex) = v.strip_prefix("0x") {
        u64::from_str_radix(hex, 16).unwrap_or_else(|_| {
            eprintln!("invalid value for {flag}: {v}");
            std::process::exit(2);
        })
    } else {
        parse_num(flag, v)
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut json = false;
    let mut small = false;
    let mut repeats: usize = 7;
    let mut seed: u64 = 0xC0FFEE;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--json" => json = true,
            "--small" => small = true,
            "--repeats" => {
                let v = required_value(&args, &mut i, "--repeats");
                repeats = parse_num("--repeats", &v);
            }
            "--seed" => {
                let v = required_value(&args, &mut i, "--seed");
                seed = parse_seed("--seed", &v);
            }
            "--help" | "-h" => {
                println!("{USAGE}");
                return;
            }
            other => {
                eprintln!("unknown argument: {other}\n{USAGE}");
                std::process::exit(2);
            }
        }
        i += 1;
    }
    if small {
        repeats = repeats.min(2);
    }
    if repeats == 0 {
        eprintln!("--repeats must be positive");
        std::process::exit(2);
    }

    let (small_packets, small_payload, small_passes, chunk_packets, chunk_payload, chunk_passes) =
        if small {
            (8usize, 120usize, 1usize, 2usize, 8 << 10, 1usize)
        } else {
            (64, 120, 16, 8, 64 << 10, 2)
        };
    let workloads = [
        Workload {
            name: "small_below_threshold",
            bodies: (0..small_packets)
                .map(|n| small_body(n, small_payload))
                .collect(),
            passes_per_sample: small_passes,
            per: "packet",
        },
        Workload {
            name: "chunk_like",
            bodies: (0..chunk_packets)
                .map(|n| chunk_body(seed, n, chunk_payload))
                .collect(),
            passes_per_sample: chunk_passes,
            per: "chunk_equivalent",
        },
    ];

    let mut phases = serde_json::Map::new();
    let mut workload_json = serde_json::Map::new();
    let mut hashes = serde_json::Map::new();
    for workload in &workloads {
        let (samples, oracle) = measure(workload, repeats);
        let phase_name = format!("tcp_send_{}_ns_per_{}", workload.name, workload.per);
        phases.insert(phase_name, bench_support::stats(&samples));
        let body_bytes_per_pass: usize = workload.bodies.iter().map(Vec::len).sum();
        hashes.insert(
            format!("{}_wire_sha256_per_pass", workload.name),
            Value::String(oracle.wire_sha256_per_pass.clone()),
        );
        workload_json.insert(
            workload.name.to_string(),
            json!({
                "packets_per_pass": workload.bodies.len(),
                "passes_per_sample": workload.passes_per_sample,
                "body_bytes_per_pass": body_bytes_per_pass,
                "body_lengths": workload.bodies.iter().map(Vec::len).collect::<Vec<_>>(),
                "wire_bytes_per_pass": oracle.wire_bytes_per_pass,
                "compressed_content_lengths_per_pass": oracle.content_lengths_per_pass.clone(),
                "wire_sha256_per_pass": oracle.wire_sha256_per_pass,
                "wire_sha256_full_sample": oracle.wire_sha256_full,
            }),
        );
        if !json {
            let stats = bench_support::stats(&samples);
            println!(
                "{:<28} {:>12.1} ns/{}  packets/pass={} passes/sample={} wire_bytes/pass={} wire_sha256/pass={}",
                workload.name,
                stats["median"].as_f64().expect("median"),
                workload.per,
                workload.bodies.len(),
                workload.passes_per_sample,
                oracle.wire_bytes_per_pass,
                oracle.wire_sha256_per_pass,
            );
            println!(
                "  compressed_content_lengths_per_pass={:?}",
                oracle.content_lengths_per_pass
            );
        }
    }

    if json {
        println!(
            "{}",
            json!({
                "bench": "chunk_frame_compression_bench",
                "crate": "horizon-protocol",
                "path": "Connection::from_stream (TCP) + set_compression(256) + ConnWriter::send -> frame::contents -> deflate_into",
                "seed": seed,
                "small": small,
                "repeats": repeats,
                "threshold": THRESHOLD,
                "packet_id": PACKET_ID,
                "hash_verified": true,
                "hashes": hashes,
                "workloads": workload_json,
                "phases": phases,
                "cpus": std::thread::available_parallelism().map_or(0, |c| c.get()),
            })
        );
    }
}
