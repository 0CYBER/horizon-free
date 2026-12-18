//! Deterministic retained-heap bench for live entity attribute sets.
//!
//! Builds `N` production `LiveAttributes` maps (the storage behind
//! `LivingAttributes` in horizon-client) at several scales over a synthetic
//! 40-attribute catalog, measures retained/live bytes with a counting
//! allocator per phase, drops the sets, and checks a FNV-1a content hash over
//! every computed value, base and modifier. `--small` shrinks the scales.
//! No game data is needed.
use horizon_world::{
    DATA_VERSION,
    attribute_map::ValueKind,
    attributes::{
        Modifier, Operation,
        entity::Catalog,
        live::{Handle, LiveAttributes},
    },
};
use std::{
    alloc::{GlobalAlloc, Layout, System},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

static LIVE: AtomicU64 = AtomicU64::new(0);
static PEAK: AtomicU64 = AtomicU64::new(0);
static ALLOCS: AtomicU64 = AtomicU64::new(0);
static ALLOC_BYTES: AtomicU64 = AtomicU64::new(0);

struct Counting;
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let size = layout.size() as u64;
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            ALLOCS.fetch_add(1, Ordering::Relaxed);
            ALLOC_BYTES.fetch_add(size, Ordering::Relaxed);
            let live = LIVE.fetch_add(size, Ordering::Relaxed) + size;
            PEAK.fetch_max(live, Ordering::Relaxed);
        }
        ptr
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) };
        LIVE.fetch_sub(layout.size() as u64, Ordering::Relaxed);
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let new_ptr = unsafe { System.realloc(ptr, layout, new_size) };
        if !new_ptr.is_null() {
            ALLOCS.fetch_add(1, Ordering::Relaxed);
            ALLOC_BYTES.fetch_add(new_size as u64, Ordering::Relaxed);
            let live = LIVE
                .load(Ordering::Relaxed)
                .wrapping_add(new_size as u64)
                .wrapping_sub(layout.size() as u64);
            LIVE.store(live, Ordering::Relaxed);
            PEAK.fetch_max(live, Ordering::Relaxed);
        }
        new_ptr
    }
}
#[global_allocator]
static GLOBAL: Counting = Counting;

fn snap() -> (u64, u64, u64, u64) {
    (
        LIVE.load(Ordering::Relaxed),
        PEAK.load(Ordering::Relaxed),
        ALLOCS.load(Ordering::Relaxed),
        ALLOC_BYTES.load(Ordering::Relaxed),
    )
}
fn reset_peak() {
    PEAK.store(LIVE.load(Ordering::Relaxed), Ordering::Relaxed);
}

fn fnv(hash: &mut u64, bytes: &[u8]) {
    for &b in bytes {
        *hash ^= u64::from(b);
        *hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
}
fn fnv_f64(hash: &mut u64, v: f64) {
    fnv(hash, &v.to_bits().to_le_bytes());
}

const NAMES: [&str; 4] = [
    "minecraft:max_health",
    "minecraft:movement_speed",
    "minecraft:armor",
    "minecraft:attack_damage",
];
const CATALOG_ATTRS: usize = 40;

fn catalog() -> Arc<Catalog> {
    let bits = |n: f64| format!("{:016x}", n.to_bits());
    let mut attrs = Vec::new();
    for i in 0..CATALOG_ATTRS {
        let name = if i < NAMES.len() {
            NAMES[i].to_owned()
        } else {
            format!("minecraft:synthetic_{i}")
        };
        attrs.push(serde_json::json!({
            "id": name,
            "default": bits(1.0),
            "min": bits(-1024.0),
            "max": bits(1024.0),
            "syncable": i % 2 == 0,
        }));
    }
    let mut row = serde_json::Map::new();
    for i in 0..CATALOG_ATTRS {
        let name = if i < NAMES.len() {
            NAMES[i].to_owned()
        } else {
            format!("minecraft:synthetic_{i}")
        };
        row.insert(
            name,
            serde_json::Value::String(bits(2.0 + (i as f64) * 0.25)),
        );
    }
    Arc::new(
        Catalog::from_json(&serde_json::json!({
            "data_version": DATA_VERSION,
            "attributes": attrs,
            "entities": { "minecraft:player": row },
        }))
        .unwrap(),
    )
}

type Live = LiveAttributes<Box<dyn horizon_world::attributes::live::Identities>>;

fn make_live(catalog: &Arc<Catalog>, hashes: &[i32], active: bool, hash: &mut u64) -> Live {
    let mut attrs = LiveAttributes::new(catalog.clone(), "minecraft:player", hashes, {
        let mut next = 0i32;
        let boxed: Box<dyn horizon_world::attributes::live::Identities> = Box::new(move || {
            next = next.wrapping_add(1);
            next
        });
        boxed
    })
    .unwrap();
    if active {
        for (slot, name) in NAMES.iter().enumerate() {
            let key = attrs.key(name).unwrap();
            let handle: Handle = attrs.get_instance(Some(key)).unwrap().unwrap();
            let modifier = Modifier::new(
                &format!("test:bonus_{slot}"),
                0.5 * (slot as f64 + 1.0),
                Operation::AddValue,
            )
            .unwrap();
            attrs
                .edit(&handle, |inst, observer| {
                    inst.add_permanent(modifier, observer)
                })
                .unwrap();
            fnv_f64(hash, attrs.value_of(name, ValueKind::Computed).unwrap());
            fnv_f64(hash, attrs.value_of(name, ValueKind::Base).unwrap());
        }
        let mut count = 0u64;
        for (_, key, inst) in attrs.instances() {
            count += 1;
            fnv(hash, key.name().as_bytes());
            fnv_f64(hash, inst.cached_value());
            for m in inst.permanent_modifiers() {
                fnv(hash, m.id().as_bytes());
                fnv_f64(hash, m.amount());
            }
        }
        fnv(hash, &count.to_le_bytes());
    } else {
        for name in NAMES {
            fnv_f64(hash, attrs.value_of(name, ValueKind::Computed).unwrap());
        }
    }
    attrs
}

fn phase(
    catalog: &Arc<Catalog>,
    hashes: &[i32],
    n: usize,
    active: bool,
    hash: &mut u64,
) -> serde_json::Value {
    reset_peak();
    let (live0, _, allocs0, bytes0) = snap();
    let mut sets: Vec<Live> = Vec::with_capacity(n);
    for _ in 0..n {
        sets.push(make_live(catalog, hashes, active, hash));
    }
    std::hint::black_box(&sets);
    let (live1, peak1, allocs1, bytes1) = snap();
    let retained = live1.wrapping_sub(live0);
    let peak = peak1.wrapping_sub(live0);
    let alloc_count = allocs1.wrapping_sub(allocs0);
    let alloc_bytes = bytes1.wrapping_sub(bytes0);
    drop(sets);
    let (live2, _, _, _) = snap();
    serde_json::json!({
        "n": n,
        "active": active,
        "retained_bytes": retained,
        "retained_per_entity": retained / (n.max(1) as u64),
        "peak_bytes": peak,
        "alloc_count": alloc_count,
        "alloc_bytes": alloc_bytes,
        "live_after_drop_delta": live2.wrapping_sub(live0),
    })
}

/// The content hashes of the canonical runs, from the base (pre-change)
/// measurement; a mismatch exits nonzero.
const EXPECTED_HASH_DEFAULT: u64 = 0xea28_d6e0_8c25_54a5;
const EXPECTED_HASH_SMALL: u64 = 0xe53e_ddce_22f7_fee5;

fn main() {
    let small = std::env::args().any(|a| a == "--small");
    let scales: &[usize] = if small {
        &[100, 1_000, 5_000]
    } else {
        &[1_000, 10_000, 50_000]
    };
    let cat = catalog();
    let hashes: Vec<i32> = (0..CATALOG_ATTRS as i32)
        .map(|i| i.wrapping_mul(31).wrapping_add(7))
        .collect();
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mut phases = Vec::new();
    for &n in scales {
        phases.push(phase(&cat, &hashes, n, false, &mut hash));
        phases.push(phase(&cat, &hashes, n, true, &mut hash));
    }
    println!(
        "{}",
        serde_json::json!({
            "bench": "attribute_retained_bench",
            "small": small,
            "catalog_attributes": CATALOG_ATTRS,
            "phases": phases,
            "hash": format!("{hash:016x}"),
        })
    );
    let expected = if small {
        EXPECTED_HASH_SMALL
    } else {
        EXPECTED_HASH_DEFAULT
    };
    if hash != expected {
        eprintln!("hash mismatch: got {hash:016x} want {expected:016x}");
        std::process::exit(1);
    }
}
