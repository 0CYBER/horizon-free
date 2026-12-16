//! Deterministic in-process memory bench for the protocol surface: NBT
//! trees, item stacks + components, identifier/string tables, packet
//! encode->decode roundtrips and compression through the production
//! `frame::contents`/`frame::body` path (thread-local level-2 deflater,
//! per-connection reused `Inflater`), measured through public APIs only.
//! One clearly-labelled fresh-state zlib phase remains as a contrast; it
//! is bench-local and not the shipped path. No game data, no network,
//! fixed seed.
//!
//! ```text
//! cargo run --release -p horizon-protocol --example memory_protocol_bench -- [--json] [--small]
//! ```
//!
//! A counting `GlobalAlloc` records, per phase, allocation calls, requested
//! bytes and live/peak requested bytes while counting is enabled. Fixtures
//! are built outside the counted region and dropped outside it, so the
//! balance inside a phase reflects the phase alone. RSS comes from
//! `/proc/self/status` (`VmRSS`/`VmHWM`; 0 where unavailable).
//!
//! The oracle hash covers only deterministic content (phase name and
//! content hash), never allocation counts, retained/capacity bytes, RSS
//! or time, so two runs of the same build print the same `oracle_hash`.
//! Lengths and `aux` stay in the per-phase report as diagnostics only;
//! they are not oracle inputs.
//! Every phase also re-encodes what it decoded and compares bytes; a
//! mismatch, or a phase whose repeats disagree, makes the process exit
//! nonzero. `--small` cuts iterations and the largest fixtures (the
//! callgrind-ready mode).
use flate2::{Compress, Compression, Decompress, FlushCompress, FlushDecompress, Status};
use horizon_core::{
    identifier::Identifier,
    nbt::{JavaString, Tag, clone_tag},
};
use horizon_protocol::{
    buf::{Codec, Reader, Writer, varint_size},
    frame::{self, Body, Inflater},
    item::{Component, Slot, Stack, WrittenBook, component},
    retained::OwnedHeap,
};
use serde_json::{Value, json};
use std::{
    alloc::{GlobalAlloc, Layout, System},
    collections::BTreeMap,
    hint::black_box,
    process::ExitCode,
    sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed},
    time::Instant,
};

// --- Counting allocator ---------------------------------------------------

struct CountingAllocator;
#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;
static ENABLED: AtomicBool = AtomicBool::new(false);
static ALLOC_COUNT: AtomicUsize = AtomicUsize::new(0);
static ALLOC_BYTES: AtomicUsize = AtomicUsize::new(0);
static FREE_COUNT: AtomicUsize = AtomicUsize::new(0);
static LIVE_BYTES: AtomicUsize = AtomicUsize::new(0);
static PEAK_BYTES: AtomicUsize = AtomicUsize::new(0);

fn note_peak(live: usize) {
    let mut peak = PEAK_BYTES.load(Relaxed);
    while live > peak {
        match PEAK_BYTES.compare_exchange_weak(peak, live, Relaxed, Relaxed) {
            Ok(_) => break,
            Err(cur) => peak = cur,
        }
    }
}
fn note_alloc(size: usize) {
    if ENABLED.load(Relaxed) {
        ALLOC_COUNT.fetch_add(1, Relaxed);
        ALLOC_BYTES.fetch_add(size, Relaxed);
        let live = LIVE_BYTES.fetch_add(size, Relaxed) + size;
        note_peak(live);
    }
}
fn note_free(size: usize) {
    if ENABLED.load(Relaxed) {
        FREE_COUNT.fetch_add(1, Relaxed);
        LIVE_BYTES.fetch_sub(size, Relaxed);
    }
}

// SAFETY: every operation forwards its arguments to `System` unchanged and
// returns its result unchanged; the hooks only touch atomic counters.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        note_alloc(layout.size());
        // SAFETY: the caller guarantees `layout` per the `GlobalAlloc` contract.
        unsafe { System.alloc(layout) }
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        note_alloc(layout.size());
        // SAFETY: the caller guarantees `layout` per the `GlobalAlloc` contract.
        unsafe { System.alloc_zeroed(layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if ENABLED.load(Relaxed) {
            ALLOC_COUNT.fetch_add(1, Relaxed);
            ALLOC_BYTES.fetch_add(new_size, Relaxed);
            LIVE_BYTES.fetch_sub(layout.size(), Relaxed);
            let live = LIVE_BYTES.fetch_add(new_size, Relaxed) + new_size;
            note_peak(live);
        }
        // SAFETY: `ptr`/`layout` come from `System` and the caller guarantees the new size.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        note_free(layout.size());
        // SAFETY: `ptr`/`layout` come from `System` per the contract.
        unsafe { System.dealloc(ptr, layout) }
    }
}

// --- Deterministic helpers --------------------------------------------------

const SEED: u64 = 0x9e37_79b9_7f4a_7c15;

struct Rng(u64);
impl Rng {
    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }
    fn bytes(&mut self, n: usize) -> Vec<u8> {
        (0..n).map(|_| (self.next_u64() >> 56) as u8).collect()
    }
}

fn fnv(seed: u64, bytes: &[u8]) -> u64 {
    let mut h = seed ^ 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}
fn fnv_u64(seed: u64, v: u64) -> u64 {
    fnv(seed, &v.to_le_bytes())
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct PhaseOut {
    bytes: usize,
    hash: u64,
    aux: u64,
    ok: bool,
}
impl PhaseOut {
    fn new(bytes: usize, hash: u64, aux: u64) -> Self {
        Self {
            bytes,
            hash,
            aux,
            ok: true,
        }
    }
    fn bad() -> Self {
        Self {
            bytes: 0,
            hash: 0,
            aux: 0,
            ok: false,
        }
    }
}

fn rss_kb() -> (usize, usize) {
    // (VmRSS, VmHWM) in KiB; (0, 0) where /proc is unavailable. Callers keep
    // counting disabled around this: the read allocates.
    let Ok(status) = std::fs::read_to_string("/proc/self/status") else {
        return (0, 0);
    };
    let (mut rss, mut hwm) = (0usize, 0usize);
    for line in status.lines() {
        let mut parts = line.split_whitespace();
        match (parts.next(), parts.next()) {
            (Some("VmRSS:"), Some(v)) => rss = v.parse().unwrap_or(0),
            (Some("VmHWM:"), Some(v)) => hwm = v.parse().unwrap_or(0),
            _ => {}
        }
    }
    (rss, hwm)
}

fn measure<F: FnMut() -> PhaseOut>(
    name: &str,
    iterations: usize,
    small: bool,
    mut work: F,
) -> (Value, bool) {
    let iterations = if small {
        iterations.clamp(1, 3)
    } else {
        iterations.max(1)
    };
    let warmup = if small { 1 } else { 5 };
    for _ in 0..warmup {
        black_box(work());
    }
    ENABLED.store(false, Relaxed);
    for counter in [
        &ALLOC_COUNT,
        &ALLOC_BYTES,
        &FREE_COUNT,
        &LIVE_BYTES,
        &PEAK_BYTES,
    ] {
        counter.store(0, Relaxed);
    }
    let (rss_before_kb, _) = rss_kb();
    ENABLED.store(true, Relaxed);
    let start = Instant::now();
    let mut first: Option<PhaseOut> = None;
    let mut consistent = true;
    let mut ok = true;
    for _ in 0..iterations {
        let out = work();
        ok &= out.ok;
        black_box(out.hash ^ (out.bytes as u64) ^ out.aux);
        match first {
            None => first = Some(out),
            Some(prev) => consistent &= prev == out,
        }
    }
    let elapsed = start.elapsed();
    ENABLED.store(false, Relaxed);
    let (rss_after_kb, hwm_kb) = rss_kb();
    let out = first.unwrap_or(PhaseOut::bad());
    let allocs = ALLOC_COUNT.load(Relaxed);
    let alloc_bytes = ALLOC_BYTES.load(Relaxed);
    let json = json!({
        "name": name,
        "iterations": iterations,
        "encoded_bytes": out.bytes,
        "content_hash": format!("{:016x}", out.hash),
        "aux": out.aux,
        "ok": ok && consistent,
        "ns_per_op": elapsed.as_secs_f64() * 1e9 / iterations as f64,
        "alloc_count": allocs,
        "alloc_bytes": alloc_bytes,
        "alloc_count_per_op": allocs as f64 / iterations as f64,
        "alloc_bytes_per_op": alloc_bytes as f64 / iterations as f64,
        "free_count": FREE_COUNT.load(Relaxed),
        "live_bytes_end": LIVE_BYTES.load(Relaxed),
        "peak_live_bytes": PEAK_BYTES.load(Relaxed),
        "rss_before_kb": rss_before_kb,
        "rss_after_kb": rss_after_kb,
        "rss_hwm_kb": hwm_kb,
    });
    (json, ok && consistent)
}

// --- Fixtures -----------------------------------------------------------------

fn text_tag(s: &str) -> Tag {
    Tag::String(JavaString::from(s))
}
fn colored_text(s: &str, color: &str) -> Tag {
    Tag::compound([
        (JavaString::from("text"), text_tag(s)),
        (JavaString::from("color"), text_tag(color)),
    ])
}

fn make_deep(depth: usize) -> Tag {
    let mut tag = text_tag("leaf-seed-42");
    for i in (0..depth).rev() {
        let payload = format!("payload-{i}-{}", "x".repeat(i % 13));
        tag = Tag::compound([
            (JavaString::from("v"), Tag::Int(i as i32)),
            (
                JavaString::from("s"),
                Tag::String(JavaString::from(payload.as_str())),
            ),
            (JavaString::from("n"), tag),
        ]);
    }
    tag
}

fn make_wide(entries: usize) -> Tag {
    let mut out: Vec<(JavaString, Tag)> = Vec::with_capacity(entries);
    for i in 0..entries {
        let key = format!("k{i}");
        let value = match i % 5 {
            0 => Tag::Int(i as i32),
            1 => Tag::String(JavaString::from(
                format!("value-{i}-{}", "y".repeat(i % 29)).as_str(),
            )),
            2 => Tag::List((0..8).map(|j| Tag::Long((i * 8 + j) as i64)).collect()),
            3 => Tag::ByteArray(
                (0..(i % 251 + 1))
                    .map(|b| (i as u8).wrapping_add(b as u8))
                    .collect(),
            ),
            _ => Tag::compound([
                (JavaString::from("id"), Tag::Int(i as i32)),
                (JavaString::from("on"), Tag::Byte(1)),
            ]),
        };
        out.push((JavaString::from(key.as_str()), value));
    }
    Tag::Compound(out.into_iter().collect())
}

fn make_item_list(count: usize) -> Tag {
    Tag::List(
        (0..count)
            .map(|i| {
                Tag::compound([
                    (JavaString::from("id"), Tag::Int(1000 + i as i32)),
                    (JavaString::from("name"), text_tag(&format!("entry-{i}"))),
                    (JavaString::from("damage"), Tag::Int((i * 7 % 300) as i32)),
                    (
                        JavaString::from("ench"),
                        Tag::List(vec![Tag::Int(i as i32), Tag::Int(3)]),
                    ),
                ])
            })
            .collect(),
    )
}

fn plain_stack(item: i32, count: i32) -> Stack {
    Stack::new(item, count)
}

fn enchanted_renamed_stack() -> Stack {
    let mut stack = Stack::new(261, 1);
    stack.added.push((
        component::CUSTOM_NAME,
        Component::Text(colored_text("Trailblazer's Compass", "gold")),
    ));
    stack.added.push((
        component::ITEM_NAME,
        Component::Text(text_tag("Surveyor's Kit")),
    ));
    stack.added.push((
        component::ENCHANTMENTS,
        Component::Enchantments(vec![(0, 5), (1, 3), (7, 2), (12, 1)]),
    ));
    stack.added.push((component::DAMAGE, Component::Int(123)));
    stack
        .added
        .push((component::MAX_DAMAGE, Component::Int(1561)));
    stack.added.push((
        component::LORE,
        Component::Lore(vec![
            text_tag("Issue only to expedition members."),
            colored_text("Routes marked in blue", "blue"),
            text_tag("Distance to camp: 420 blocks"),
        ]),
    ));
    stack.added.push((component::UNBREAKABLE, Component::Unit));
    stack
        .added
        .push((component::ENCHANTMENT_GLINT_OVERRIDE, Component::Bool(true)));
    stack
}

fn stored_book_stack() -> Stack {
    let mut stack = Stack::new(386, 1);
    stack.added.push((
        component::STORED_ENCHANTMENTS,
        Component::Enchantments(vec![(3, 4), (9, 2)]),
    ));
    stack.added.push((
        component::WRITTEN_BOOK_CONTENT,
        Component::WrittenBook(WrittenBook {
            title: "Notes from the Ridge".into(),
            title_filtered: None,
            author: "Mira".into(),
            generation: 0,
            pages: vec![
                colored_text("Day 1: Cross the river at dawn.", "dark_blue"),
                text_tag("Day 2: The trail splits below the lookout."),
                text_tag("Day 3: Leave a lantern in the shelter."),
            ],
            pages_filtered: vec![None, Some(text_tag("Day 2: Take the east fork.")), None],
            resolved: true,
        }),
    ));
    stack
}

fn bundle_stack() -> Stack {
    let mut inner_bundle = Stack::new(300, 1);
    inner_bundle.added.push((
        component::BUNDLE_CONTENTS,
        Component::Stacks(vec![plain_stack(1, 64), plain_stack(2, 17)]),
    ));
    let mut outer = Stack::new(301, 1);
    outer.added.push((
        component::BUNDLE_CONTENTS,
        Component::Stacks(vec![
            plain_stack(10, 3),
            enchanted_renamed_stack(),
            inner_bundle,
        ]),
    ));
    outer
}

fn charged_stack() -> Stack {
    // `Component::Stacks` is the `ItemStackTemplate` list codec, which the
    // pinned reader decodes for `charged_projectiles`/`bundle_contents`.
    // `container` is not one of those kinds in 26.3 (it reads as raw bytes
    // holding `Slot`s), so a `Stacks` value under `CONTAINER` does not
    // roundtrip and is deliberately not used here.
    let mut stack = Stack::new(302, 1);
    stack.added.push((
        component::CHARGED_PROJECTILES,
        Component::Stacks(vec![
            plain_stack(20, 5),
            plain_stack(21, 9),
            stored_book_stack(),
        ]),
    ));
    stack
}

fn make_compression_data(sizes: &[usize]) -> Vec<Vec<u8>> {
    let mut rng = Rng(SEED);
    sizes
        .iter()
        .map(|&n| {
            // Mix of RNG bytes, zero runs and repeated text so both the
            // stored and the compressed paths do real work.
            let mut data = Vec::with_capacity(n);
            // A separate chunk counter, not `data.len()`: branch 0 adds 64
            // bytes, so a length-based selection would stay on branch 0.
            let mut chunk = 0usize;
            while data.len() < n {
                match chunk % 4 {
                    0 => data.extend_from_slice(&rng.bytes(64)),
                    1 => data.extend(std::iter::repeat_n(0u8, 64)),
                    2 => data.extend_from_slice(b"the quick brown fox jumps over the lazy dog. "),
                    _ => data.extend_from_slice(&rng.bytes(7)),
                }
                chunk += 1;
            }
            data.truncate(n);
            data
        })
        .collect()
}

/// Bench-local fresh-state zlib (new `Compress` per call, level 6). Used
/// ONLY by the labelled contrast phase; the production path is
/// `frame::contents`/`frame::body` below.
fn compress(data: &[u8]) -> Option<Vec<u8>> {
    let mut z = Compress::new(Compression::new(6), true);
    let mut out = Vec::with_capacity(data.len() / 2 + 64);
    let mut flush = FlushCompress::None;
    for _ in 0..10_000 {
        let at = z.total_in() as usize;
        if at == data.len() {
            flush = FlushCompress::Finish;
        }
        if out.capacity() - out.len() < 4096 {
            out.reserve(4096);
        }
        match z.compress_vec(&data[at..], &mut out, flush) {
            Ok(Status::StreamEnd) => return Some(out),
            Ok(_) => {}
            Err(_) => return None,
        }
    }
    None
}

fn decompress(data: &[u8]) -> Option<Vec<u8>> {
    let mut z = Decompress::new(true);
    let mut out = Vec::with_capacity(data.len().saturating_mul(4).max(64));
    for _ in 0..10_000 {
        let at = z.total_in() as usize;
        if out.capacity() - out.len() < 4096 {
            out.reserve(4096);
        }
        match z.decompress_vec(&data[at..], &mut out, FlushDecompress::Finish) {
            Ok(Status::StreamEnd) => return Some(out),
            Ok(_) => {}
            Err(_) => return None,
        }
    }
    None
}

fn tag_fingerprint(tag: &Tag, seed: u64) -> u64 {
    // Bounded recursion: only used on item-component text tags (shallow).
    match tag {
        Tag::End => fnv_u64(seed, 0),
        Tag::Byte(v) => fnv_u64(seed, *v as u64),
        Tag::Short(v) => fnv_u64(seed, *v as u64),
        Tag::Int(v) => fnv_u64(seed, *v as u32 as u64),
        Tag::Long(v) => fnv_u64(seed, *v as u64),
        Tag::Float(v) => fnv_u64(seed, u64::from(*v)),
        Tag::Double(v) => fnv_u64(seed, *v),
        Tag::ByteArray(v) => fnv(seed, v),
        Tag::String(s) => s.0.iter().fold(seed, |h, &u| fnv_u64(h, u64::from(u))),
        Tag::List(values) => values.iter().fold(seed, |h, v| tag_fingerprint(v, h)),
        Tag::Compound(map) => map.iter().fold(seed, |h, (k, v)| {
            tag_fingerprint(v, fnv_u64(h, k.0.len() as u64))
        }),
        Tag::IntArray(v) => v.iter().fold(seed, |h, &x| fnv_u64(h, x as u32 as u64)),
        Tag::LongArray(v) => v.iter().fold(seed, |h, &x| fnv_u64(h, x as u64)),
    }
}

fn stack_fingerprint(stack: &Stack) -> u64 {
    let mut h = fnv_u64(
        fnv_u64(SEED, stack.item as u32 as u64),
        stack.count as u32 as u64,
    );
    for (kind, value) in &stack.added {
        h = fnv_u64(h, *kind as u32 as u64);
        h = match value {
            Component::Int(v) => fnv_u64(h, *v as u32 as u64),
            Component::Bool(v) => fnv_u64(h, u64::from(*v)),
            Component::Text(t) | Component::Nbt(t) => tag_fingerprint(t, h),
            Component::Ident(s) => fnv(h, s.as_bytes()),
            Component::Lore(lines) => lines.iter().fold(h, |acc, t| tag_fingerprint(t, acc)),
            Component::Enchantments(list) | Component::StewEffects(list) => {
                list.iter().fold(h, |acc, &(id, lvl)| {
                    fnv_u64(fnv_u64(acc, id as u32 as u64), lvl as u32 as u64)
                })
            }
            Component::Stacks(inner) => inner
                .iter()
                .fold(h, |acc, s| fnv_u64(acc, stack_fingerprint(s))),
            Component::WrittenBook(book) => {
                let mut acc = fnv(h, book.title.as_bytes());
                acc = fnv(acc, book.author.as_bytes());
                acc = book.pages.iter().fold(acc, |a, t| tag_fingerprint(t, a));
                acc
            }
            _ => fnv_u64(h, 0x5eed),
        };
    }
    h
}

/// Modified-UTF-8 length of a Java string's units (1/2/3 bytes per unit).
fn modified_utf8_len(s: &JavaString) -> usize {
    s.0.iter()
        .map(|&u| {
            if u < 0x80 {
                1
            } else if u < 0x800 {
                2
            } else {
                3
            }
        })
        .sum()
}

/// Network-NBT payload length (no leading type byte), mirroring the writer.
fn tag_payload_len(tag: &Tag) -> usize {
    match tag {
        Tag::End => 0,
        Tag::Byte(_) => 1,
        Tag::Short(_) => 2,
        Tag::Int(_) | Tag::Float(_) => 4,
        Tag::Long(_) | Tag::Double(_) => 8,
        Tag::ByteArray(v) => varint_size(v.len() as i32) + v.len(),
        Tag::String(s) => 2 + modified_utf8_len(s),
        Tag::List(values) => {
            1 + varint_size(values.len() as i32) + values.iter().map(tag_payload_len).sum::<usize>()
        }
        Tag::Compound(map) => {
            1 + map
                .iter()
                .map(|(k, v)| 1 + 2 + modified_utf8_len(k) + tag_payload_len(v))
                .sum::<usize>()
        }
        Tag::IntArray(v) => varint_size(v.len() as i32) + v.len() * 4,
        Tag::LongArray(v) => varint_size(v.len() as i32) + v.len() * 8,
    }
}

/// Logical content length of a tag on the wire (type byte + payload). Used
/// as a report figure only; never an oracle input.
fn tag_content_len(tag: &Tag) -> usize {
    match tag {
        Tag::End => 1,
        _ => 1 + tag_payload_len(tag),
    }
}

/// Logical content length of a stack's slot encoding for the component
/// kinds this bench builds (other kinds contribute their header only).
/// Report figure only; never an oracle input.
fn stack_content_len(stack: &Stack) -> usize {
    let value_len = |value: &Component| -> usize {
        match value {
            Component::Int(v) => varint_size(*v),
            Component::Bool(_) => 1,
            Component::Unit => 0,
            Component::Text(t) | Component::Nbt(t) => tag_content_len(t),
            Component::Ident(s) => varint_size(s.len() as i32) + s.len(),
            Component::Lore(lines) => {
                varint_size(lines.len() as i32) + lines.iter().map(tag_content_len).sum::<usize>()
            }
            Component::Enchantments(list) | Component::StewEffects(list) => {
                varint_size(list.len() as i32)
                    + list
                        .iter()
                        .map(|(id, lvl)| varint_size(*id) + varint_size(*lvl))
                        .sum::<usize>()
            }
            Component::Stacks(inner) => {
                varint_size(inner.len() as i32) + inner.iter().map(stack_content_len).sum::<usize>()
            }
            Component::WrittenBook(book) => {
                varint_size(book.title.len() as i32)
                    + book.title.len()
                    + varint_size(book.author.len() as i32)
                    + book.author.len()
                    + varint_size(book.generation)
                    + varint_size(book.pages.len() as i32)
                    + book.pages.iter().map(tag_content_len).sum::<usize>()
                    + 2
            }
            _ => 0,
        }
    };
    varint_size(stack.count)
        + varint_size(stack.item)
        + varint_size(stack.added.len() as i32)
        + varint_size(stack.removed.len() as i32)
        + stack
            .added
            .iter()
            .map(|(kind, value)| {
                let len = value_len(value);
                varint_size(*kind) + varint_size(len as i32) + len
            })
            .sum::<usize>()
        + stack
            .removed
            .iter()
            .map(|kind| varint_size(*kind))
            .sum::<usize>()
}

// --- Phase bodies -------------------------------------------------------------

fn nbt_roundtrip(tag: &Tag) -> PhaseOut {
    let mut w = Writer::new();
    w.nbt(tag);
    let encoded = &w.data;
    let Ok(decoded) = Reader::new(encoded).nbt() else {
        return PhaseOut::bad();
    };
    let mut w2 = Writer::new();
    w2.nbt(&decoded);
    if w2.data != *encoded {
        return PhaseOut::bad();
    }
    PhaseOut::new(encoded.len(), fnv(SEED, encoded), decoded.id() as u64)
}

fn slot_roundtrip(slot: &Option<Stack>) -> PhaseOut {
    let mut w = Writer::new();
    Slot::write(slot, &mut w);
    let Ok(decoded) = Slot::read(&mut Reader::new(&w.data)) else {
        return PhaseOut::bad();
    };
    let mut w2 = Writer::new();
    Slot::write(&decoded, &mut w2);
    if w2.data != w.data {
        return PhaseOut::bad();
    }
    let aux = slot.as_ref().map_or(0, |s| s.added.len() as u64);
    PhaseOut::new(w.data.len(), fnv(SEED, &w.data), aux)
}

fn main() -> ExitCode {
    let mut json_out = false;
    let mut small = false;
    let args = std::env::args().skip(1);
    for arg in args {
        match arg.as_str() {
            "--json" => json_out = true,
            "--small" => small = true,
            "--help" | "-h" => {
                println!("usage: memory_protocol_bench [--json] [--small]");
                return ExitCode::SUCCESS;
            }
            other => {
                eprintln!("unknown argument: {other}");
                eprintln!("usage: memory_protocol_bench [--json] [--small]");
                return ExitCode::FAILURE;
            }
        }
    }

    // Fixtures (built uncounted).
    let deep16 = make_deep(16);
    let deep64 = make_deep(64);
    let deep256 = make_deep(256);
    let wide = make_wide(if small { 256 } else { 4096 });
    let item_list = make_item_list(if small { 64 } else { 1024 });
    let plain = plain_stack(1, 64);
    let enchanted = enchanted_renamed_stack();
    let book = stored_book_stack();
    let bundle = bundle_stack();
    let charged = charged_stack();
    let slot_set: Vec<Option<Stack>> = vec![
        Some(plain.clone()),
        Some(enchanted.clone()),
        Some(book.clone()),
        Some(bundle.clone()),
        None,
    ];
    let id_count = if small { 512 } else { 4096 };
    let identifiers: Vec<Identifier> = (0..id_count)
        .map(|i| {
            Identifier::from_parts("minecraft", &format!("item_{i}"))
                .expect("generated identifier is valid")
        })
        .collect();
    let strings: Vec<String> = (0..id_count)
        .map(|i| format!("minecraft:item_{i}"))
        .collect();
    let comp_sizes: &[usize] = if small {
        &[256, 4096, 16384]
    } else {
        &[256, 4096, 65536, 1_048_576]
    };
    let comp_data = make_compression_data(comp_sizes);
    let packet_bytes: Vec<u8> = (0..1024).map(|i| ((i * 31) % 251) as u8).collect();

    let mut phases: Vec<Value> = Vec::new();
    let mut all_ok = true;
    let mut run = |name: &str, _iterations: usize, value: Value, ok: bool| {
        if !json_out {
            println!(
                "{:<38} bytes={:<8} allocs/op={:<10.1} alloc_bytes/op={:<12.1} peak_live={:<10} rss_after_kb={}",
                name,
                value["encoded_bytes"],
                value["alloc_count_per_op"].as_f64().unwrap_or(f64::NAN),
                value["alloc_bytes_per_op"].as_f64().unwrap_or(f64::NAN),
                value["peak_live_bytes"],
                value["rss_after_kb"]
            );
        }
        all_ok &= ok;
        phases.push(value);
    };

    // NBT trees.
    for (name, tag, iters) in [
        ("nbt_deep_16_roundtrip", &deep16, 200usize),
        ("nbt_deep_64_roundtrip", &deep64, 200),
        ("nbt_deep_256_roundtrip", &deep256, 100),
        ("nbt_wide_roundtrip", &wide, 50),
        ("nbt_item_list_roundtrip", &item_list, 100),
    ] {
        let (value, ok) = measure(name, iters, small, || nbt_roundtrip(tag));
        run(name, iters, value, ok);
    }
    {
        let (value, ok) = measure("nbt_clone_wide", 50, small, || {
            let cloned = clone_tag(&wide);
            PhaseOut::new(
                tag_content_len(&cloned),
                tag_fingerprint(&cloned, SEED),
                wide.owned_heap_bytes() as u64,
            )
        });
        run("nbt_clone_wide", 50, value, ok);
    }
    {
        let (value, ok) = measure("nbt_clone_deep_64", 200, small, || {
            let cloned = clone_tag(&deep64);
            // Hash the clone through its encoding (bounded depth here).
            // Preserve `out.ok`: rebuilding via `PhaseOut::new` would flip
            // a failed roundtrip back to success on every repeat.
            let mut out = nbt_roundtrip(&cloned);
            out.aux = cloned.id() as u64;
            out
        });
        run("nbt_clone_deep_64", 200, value, ok);
    }

    // Item stacks + components. Held as `Option<Stack>` slots so the phase
    // measures encode/decode, not a clone of the input.
    let plain_slot = Some(plain.clone());
    let enchanted_slot = Some(enchanted.clone());
    let book_slot = Some(book.clone());
    let bundle_slot = Some(bundle.clone());
    let charged_slot = Some(charged.clone());
    for (name, slot, iters) in [
        ("stack_plain_roundtrip", &plain_slot, 2_000usize),
        ("stack_enchanted_renamed_roundtrip", &enchanted_slot, 500),
        ("stack_stored_book_roundtrip", &book_slot, 500),
        ("stack_bundle_contents_roundtrip", &bundle_slot, 200),
        ("stack_charged_projectiles_roundtrip", &charged_slot, 200),
    ] {
        let (value, ok) = measure(name, iters, small, || slot_roundtrip(black_box(slot)));
        run(name, iters, value, ok);
    }
    {
        let (value, ok) = measure("stack_clone_enchanted", 2_000, small, || {
            let cloned = enchanted.clone();
            // `bytes` is the logical content length and `aux` the retained
            // heap: both are report figures only, never oracle inputs.
            PhaseOut::new(
                stack_content_len(&cloned),
                stack_fingerprint(&cloned),
                cloned.owned_heap_bytes() as u64,
            )
        });
        run("stack_clone_enchanted", 2_000, value, ok);
    }

    // Identifier / string tables.
    {
        let (value, ok) = measure("identifier_table_build", 20, small, || {
            let mut table: Vec<Identifier> = Vec::with_capacity(id_count);
            let mut h = SEED;
            for i in 0..id_count {
                let path = format!("item_{i}");
                let Ok(id) = Identifier::from_parts("minecraft", path.as_str()) else {
                    return PhaseOut::bad();
                };
                h = fnv_u64(h, id.hash_code() as u32 as u64);
                table.push(id);
            }
            PhaseOut::new(table.len(), h, table.capacity() as u64)
        });
        run("identifier_table_build", 20, value, ok);
    }
    {
        let (value, ok) = measure("identifier_table_clone_lookup", 200, small, || {
            let cloned = identifiers.clone();
            let mut map: BTreeMap<Identifier, i32> = BTreeMap::new();
            for (i, id) in cloned.iter().enumerate() {
                map.insert(id.clone(), i as i32);
            }
            let mut h = SEED;
            for id in &cloned {
                h = fnv_u64(h, map.get(id).copied().unwrap_or(-1) as u32 as u64);
            }
            PhaseOut::new(cloned.len(), h, map.len() as u64)
        });
        run("identifier_table_clone_lookup", 200, value, ok);
    }
    {
        let (value, ok) = measure("string_table_clone", 200, small, || {
            let cloned = strings.clone();
            let mut h = SEED;
            let mut total = 0usize;
            for s in &cloned {
                h = fnv(h, s.as_bytes());
                total += s.len();
            }
            PhaseOut::new(total, h, cloned.capacity() as u64)
        });
        run("string_table_clone", 200, value, ok);
    }

    // Packet encode -> decode roundtrip through public buf + Slot codecs.
    {
        let (value, ok) = measure("packet_roundtrip", 200, small, || {
            let mut w = Writer::new();
            w.varint(0x1234);
            w.string("minecraft:custom_channel");
            w.uuid(0x0123_4567_89ab_cdef_0123_4567_89ab_cdef);
            w.nbt(&item_list);
            w.varint(slot_set.len() as i32);
            for slot in &slot_set {
                Slot::write(slot, &mut w);
            }
            w.long_array(&[1, -2, 3, 4_000_000]);
            w.byte_array(&packet_bytes);
            let encoded = w.data.clone();
            let mut r = Reader::new(&encoded);
            let (Ok(packet_id), Ok(channel), Ok(uuid), Ok(tag), Ok(count)) = (
                r.varint(),
                r.string(32767),
                r.uuid(),
                r.nbt(),
                r.count(1024),
            ) else {
                return PhaseOut::bad();
            };
            if packet_id != 0x1234
                || channel != "minecraft:custom_channel"
                || uuid != 0x0123_4567_89ab_cdef_0123_4567_89ab_cdef
            {
                return PhaseOut::bad();
            }
            let mut decoded_slots: Vec<Option<Stack>> = Vec::new();
            for _ in 0..count {
                match Slot::read(&mut r) {
                    Ok(slot) => decoded_slots.push(slot),
                    Err(_) => return PhaseOut::bad(),
                }
            }
            let (Ok(longs), Ok(bytes)) = (r.long_array(), r.byte_array(1 << 20)) else {
                return PhaseOut::bad();
            };
            if r.remaining() != 0 {
                return PhaseOut::bad();
            }
            // Validate the decoded content, not just parsing and full
            // consumption: every field must equal its fixture, so a reader
            // returning zero-filled arrays cannot pass on the encoded hash.
            if tag != item_list
                || decoded_slots != slot_set
                || longs.as_slice() != [1_i64, -2, 3, 4_000_000].as_slice()
                || bytes != packet_bytes
            {
                return PhaseOut::bad();
            }
            PhaseOut::new(
                encoded.len(),
                fnv(SEED, &encoded),
                decoded_slots.len() as u64,
            )
        });
        run("packet_roundtrip", 200, value, ok);
    }

    // Compression through the production frame path at several sizes:
    // `frame::contents` (thread-local deflater, level 2, reused per
    // packet) and `frame::body` with one reused `Inflater` per phase,
    // mirroring a connection's writer/reader. The inflater is created
    // outside the counted region (per-connection setup); `measure`'s
    // warmup primes the thread-local deflater, so counted iterations
    // allocate only the per-packet output buffers, not zlib state.
    // Threshold 256 is the vanilla default (`set_compression`).
    const FRAME_THRESHOLD: usize = 256;
    for data in comp_data.iter() {
        let name = format!("frame_zlib_{}_roundtrip", data.len());
        let iters = if data.len() >= 1_048_576 { 10 } else { 50 };
        let mut inflater = Inflater::default();
        let (value, ok) = measure(&name, iters, small, || {
            let Ok(contents) = frame::contents(black_box(data), Some(FRAME_THRESHOLD)) else {
                return PhaseOut::bad();
            };
            let Ok(decoded) = frame::body(&contents, Some(FRAME_THRESHOLD), &mut inflater) else {
                return PhaseOut::bad();
            };
            let valid = match &decoded {
                Body::Inflated(bytes) => bytes.as_slice() == *data,
                Body::Plain(offset) => contents[*offset..] == *data,
            };
            if !valid {
                return PhaseOut::bad();
            }
            PhaseOut::new(contents.len(), fnv(SEED, &contents), data.len() as u64)
        });
        run(&name, iters, value, ok);
    }
    // Contrast only (NOT production): one fresh-state zlib roundtrip with
    // a new level-6 `Compress`/`Decompress` per op, showing what the
    // reused-state frame path avoids. Kept deliberately labelled.
    if let Some(data) = comp_data.iter().find(|d| d.len() == 4096) {
        let name = "zlib_fresh_state_4096_contrast_not_production";
        let (value, ok) = measure(name, 50, small, || {
            let Some(compressed) = compress(black_box(data)) else {
                return PhaseOut::bad();
            };
            let Some(restored) = decompress(&compressed) else {
                return PhaseOut::bad();
            };
            if restored != *data {
                return PhaseOut::bad();
            }
            PhaseOut::new(compressed.len(), fnv(SEED, &compressed), data.len() as u64)
        });
        run(name, 50, value, ok);
    }

    // Oracle hash: content only (phase name + content hash), in phase
    // order. `encoded_bytes` and `aux` in the report carry logical lengths
    // and memory measurements (retained heap, capacities); neither is an
    // oracle input, so a storage-layout change cannot move the hash.
    let mut oracle: u64 = SEED;
    for phase in &phases {
        oracle = fnv(
            oracle,
            phase["name"].as_str().unwrap_or_default().as_bytes(),
        );
        oracle = fnv_u64(
            oracle,
            u64::from_str_radix(phase["content_hash"].as_str().unwrap_or("0"), 16).unwrap_or(0),
        );
    }
    let oracle_hash = format!("{oracle:016x}");
    let (rss_kb_now, hwm_kb) = rss_kb();

    let identifier_string_bytes: usize = identifiers
        .iter()
        .map(|id| id.namespace().len() + id.path().len())
        .sum();
    let report = json!({
        "bench": "memory_protocol_bench",
        "seed": format!("{SEED:#x}"),
        "small": small,
        "ok": all_ok,
        "oracle_hash": oracle_hash,
        "rss_kb": rss_kb_now,
        "rss_hwm_kb": hwm_kb,
        "sizes": {
            "size_of_tag": std::mem::size_of::<Tag>(),
            "size_of_stack": std::mem::size_of::<Stack>(),
            "size_of_component": std::mem::size_of::<Component>(),
            "size_of_identifier": std::mem::size_of::<Identifier>(),
            "size_of_java_string": std::mem::size_of::<JavaString>(),
            "size_of_written_book": std::mem::size_of::<WrittenBook>(),
            "size_of_writer": std::mem::size_of::<Writer>(),
            "deep64_retained_heap_bytes": deep64.owned_heap_bytes(),
            "wide_retained_heap_bytes": wide.owned_heap_bytes(),
            "item_list_retained_heap_bytes": item_list.owned_heap_bytes(),
            "enchanted_stack_retained_heap_bytes": enchanted.owned_heap_bytes(),
            "book_stack_retained_heap_bytes": book.owned_heap_bytes(),
            "bundle_stack_retained_heap_bytes": bundle.owned_heap_bytes(),
            "identifier_count": identifiers.len(),
            "identifier_table_string_bytes": identifier_string_bytes,
            "identifier_table_vec_bytes": identifiers.capacity() * std::mem::size_of::<Identifier>(),
            "string_table_bytes": strings.iter().map(|s| s.capacity()).sum::<usize>(),
        },
        "phases": phases,
    });

    if json_out {
        println!("{report}");
    } else {
        println!("oracle_hash={oracle_hash} ok={all_ok} rss_kb={rss_kb_now} rss_hwm_kb={hwm_kb}");
        println!("sizes: {sizes}", sizes = report["sizes"]);
    }
    if all_ok {
        ExitCode::SUCCESS
    } else {
        eprintln!("memory_protocol_bench: roundtrip or repeat mismatch");
        ExitCode::FAILURE
    }
}
