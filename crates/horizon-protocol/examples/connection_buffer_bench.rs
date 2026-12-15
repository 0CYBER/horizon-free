//! Deterministic retained-buffer bench for the production `ConnReader` (the detached
//! `read_from`/`buffered` path the server's network pool drives), Wave 2 W2-14.
//!
//! Counting-allocator phases: readers that each took one 1 MiB frame and drained it are
//! retained at several scales (`burst_retained`); one reader cycling small and big frames
//! reports alloc count/bytes and end-of-phase live bytes (`steady_small`, `steady_big`).
//! Every received payload is FNV-1a hashed and compared with the hash of the generated
//! input pattern (never with code under test); a mismatch exits nonzero. The reported
//! `hash` is identical for any correct implementation. Fixed seeds, no game data.

use horizon_protocol::{
    buf::write_varint,
    connection::{ConnReader, Connection, Pipe},
};
use serde_json::json;
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};

static LIVE: AtomicI64 = AtomicI64::new(0);
static BASE: AtomicI64 = AtomicI64::new(0);
static PEAK: AtomicI64 = AtomicI64::new(0);
static ALLOCS: AtomicU64 = AtomicU64::new(0);
static ALLOC_BYTES: AtomicU64 = AtomicU64::new(0);

struct Counting;

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            ALLOCS.fetch_add(1, Ordering::Relaxed);
            ALLOC_BYTES.fetch_add(layout.size() as u64, Ordering::Relaxed);
            let live = LIVE.fetch_add(layout.size() as i64, Ordering::Relaxed)
                + layout.size() as i64
                - BASE.load(Ordering::Relaxed);
            PEAK.fetch_max(live, Ordering::Relaxed);
        }
        ptr
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size() as i64, Ordering::Relaxed);
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

fn reset() {
    BASE.store(LIVE.load(Ordering::Relaxed), Ordering::Relaxed);
    PEAK.store(0, Ordering::Relaxed);
    ALLOCS.store(0, Ordering::Relaxed);
    ALLOC_BYTES.store(0, Ordering::Relaxed);
}

/// rel live, peak rel, allocs, alloc bytes since `reset`
fn snap() -> (i64, i64, u64, u64) {
    (
        LIVE.load(Ordering::Relaxed) - BASE.load(Ordering::Relaxed),
        PEAK.load(Ordering::Relaxed),
        ALLOCS.load(Ordering::Relaxed),
        ALLOC_BYTES.load(Ordering::Relaxed),
    )
}

fn vm_rss_kb() -> u64 {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            s.lines()
                .find(|l| l.starts_with("VmRSS:"))
                .and_then(|l| l.split_whitespace().nth(1))
                .and_then(|v| v.parse().ok())
        })
        .unwrap_or(0)
}

/// One deterministic pattern byte at `i` for `seed` (xorshift scramble).
fn byte_at(seed: u64, i: usize) -> u8 {
    let mut x = seed ^ (i as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    x ^= x >> 33;
    x = x.wrapping_mul(0xff51_afd7_ed55_8ccd);
    x ^= x >> 33;
    (x >> 56) as u8
}

fn payload(seed: u64, len: usize) -> Vec<u8> {
    (0..len).map(|i| byte_at(seed, i)).collect()
}

fn fnv(mut h: u64, bytes: &[u8]) -> u64 {
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}
const FNV_SEED: u64 = 0xcbf2_9ce4_8422_2325;

/// A memory-transport frame (u64 LE length, then id VarInt + payload) as `Pipe` carries.
fn frame(id: i32, payload: &[u8]) -> Vec<u8> {
    let mut body = Vec::with_capacity(payload.len() + 5);
    write_varint(&mut body, id);
    body.extend_from_slice(payload);
    let mut out = Vec::with_capacity(body.len() + 8);
    out.extend_from_slice(&(body.len() as u64).to_le_bytes());
    out.extend_from_slice(&body);
    out
}

/// A detached production reader, as the server pool holds one per connection.
fn reader() -> ConnReader {
    let (a, _b) = Pipe::pair();
    let (_socket, r, _writer) = Connection::local(a).detach();
    r
}

/// Feed `source` until one whole packet is buffered; return it.
fn drive(r: &mut ConnReader, source: &mut &[u8]) -> (i32, Vec<u8>) {
    loop {
        if let Some(p) = r.buffered().expect("buffered") {
            return p;
        }
        let n = r.read_from(source).expect("read_from");
        assert!(n > 0, "source exhausted before a whole packet");
    }
}

fn drain_attempt(r: &mut ConnReader) {
    let mut empty: &[u8] = &[];
    let _ = r.read_from(&mut empty).expect("drain read_from");
}

fn check_hash(got: u64, want: u64, what: &str) {
    if got != want {
        eprintln!("HASH MISMATCH {what}: got {got:016x} want {want:016x}");
        std::process::exit(3);
    }
}

fn main() {
    let small = std::env::args().any(|a| a == "--small");
    let json_out = std::env::args().any(|a| a == "--json");
    let scales: &[usize] = if small { &[4, 16, 64] } else { &[8, 64, 256] };
    let big_len = (1usize << 20) + (64 << 10);
    let big_payload = payload(0x5714_0001, big_len);
    let big_hash = fnv(FNV_SEED, &big_payload);
    let big_frame = frame(0x2a, &big_payload);

    let mut phases = Vec::new();
    let mut overall = FNV_SEED;

    // burst_retained: N readers take one 1MiB frame, drain, one more read attempt;
    // all readers stay alive while live bytes are measured.
    for &scale in scales {
        reset();
        let mut readers = Vec::with_capacity(scale);
        for _ in 0..scale {
            let mut r = reader();
            let mut src = &big_frame[..];
            let (id, got) = drive(&mut r, &mut src);
            assert_eq!(id, 0x2a);
            check_hash(fnv(FNV_SEED, &got), big_hash, "burst payload");
            drop(got);
            drain_attempt(&mut r);
            readers.push(r);
        }
        let (live, peak, allocs, bytes) = snap();
        let rss = vm_rss_kb();
        overall = fnv(overall, &big_hash.to_le_bytes());
        if !json_out {
            println!(
                "burst_retained scale={scale} live_per_reader={} peak={peak} allocs={allocs} alloc_bytes={bytes} vmrss_kb={rss}",
                live / scale as i64
            );
        }
        phases.push(json!({
            "phase": "burst_retained", "scale": scale,
            "live_bytes": live, "live_per_reader": live / scale as i64,
            "peak_live_bytes": peak, "allocs": allocs, "alloc_bytes": bytes,
            "vmrss_kb": rss,
        }));
        drop(readers);
    }

    // steady_small: one reader, many small packets from one prebuilt stream.
    {
        let packets = if small { 400 } else { 2000 };
        let mut stream = Vec::new();
        let mut want = FNV_SEED;
        for i in 0..packets {
            let p = payload(0x5714_0002 + i as u64, 100);
            want = fnv(want, &p);
            stream.extend_from_slice(&frame(i, &p));
        }
        reset();
        let mut r = reader();
        let mut src = &stream[..];
        let mut got_hash = FNV_SEED;
        for i in 0..packets {
            let (id, got) = drive(&mut r, &mut src);
            assert_eq!(id, i);
            got_hash = fnv(got_hash, &got);
            drop(got);
        }
        check_hash(got_hash, want, "steady_small payloads");
        overall = fnv(overall, &got_hash.to_le_bytes());
        let (live, peak, allocs, bytes) = snap();
        if !json_out {
            println!(
                "steady_small packets={packets} live={live} peak={peak} allocs={allocs} alloc_bytes={bytes}"
            );
        }
        phases.push(json!({
            "phase": "steady_small", "packets": packets,
            "live_bytes": live, "peak_live_bytes": peak,
            "allocs": allocs, "alloc_bytes": bytes,
        }));
        drop(r);
    }

    // steady_big: one reader cycling 320KiB frames, then 1.2MiB frames, draining between.
    {
        let lens: Vec<usize> = if small {
            vec![320 << 10; 4]
        } else {
            let mut v = vec![320 << 10; 12];
            v.extend(vec![(1 << 20) + (256 << 10); 6]);
            v
        };
        let mut frames = Vec::with_capacity(lens.len());
        let mut want = FNV_SEED;
        for (i, &len) in lens.iter().enumerate() {
            let p = payload(0x5714_0003 + i as u64, len);
            want = fnv(want, &p);
            frames.push(frame(100 + i as i32, &p));
        }
        reset();
        let mut r = reader();
        let mut got_hash = FNV_SEED;
        for (i, f) in frames.iter().enumerate() {
            let mut src = &f[..];
            let (id, got) = drive(&mut r, &mut src);
            assert_eq!(id, 100 + i as i32);
            got_hash = fnv(got_hash, &got);
            drop(got);
            drain_attempt(&mut r);
        }
        check_hash(got_hash, want, "steady_big payloads");
        overall = fnv(overall, &got_hash.to_le_bytes());
        let (live, peak, allocs, bytes) = snap();
        if !json_out {
            println!(
                "steady_big frames={} live={live} peak={peak} allocs={allocs} alloc_bytes={bytes}",
                lens.len()
            );
        }
        phases.push(json!({
            "phase": "steady_big", "frames": lens.len(),
            "live_bytes": live, "peak_live_bytes": peak,
            "allocs": allocs, "alloc_bytes": bytes,
        }));
        drop(r);
    }

    let hash = format!("{overall:016x}");
    if json_out {
        println!(
            "{}",
            json!({ "bench": "connection_buffer", "small": small, "hash": hash, "phases": phases })
        );
    } else {
        println!("hash={hash}");
    }
}
