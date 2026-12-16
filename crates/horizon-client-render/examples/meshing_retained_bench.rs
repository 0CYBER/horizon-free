//! W2-10 retained-memory bench for the production meshing sort path
//! (`SectionMesh::sort_solid`, which the meshing workers call on every
//! section mesh): deterministic seeded quads at several scales are sorted
//! through the real `mesher::sides` sort, retained as a set of output
//! meshes, and measured with a counting `GlobalAlloc` (peak live bytes
//! during the sort window, live bytes after it, alloc count/bytes).
//! The output-mesh bytes are hashed (FNV-1a over solid vertex fields,
//! sources, looks and packed records); the run exits non-zero when the
//! hash differs from that workload's expected hash (`EXPECTED_HASH` for
//! the full workload, `EXPECTED_SMALL_HASH` for `--small`), the values
//! measured on the unmodified base tree, so base and branch runs must
//! produce identical mesh data.
//!
//! The existing `meshing_bench` (PR #24297) measures the full
//! `Mesher::mesh_reusing` path's time against real game assets; it does not
//! measure retained scratch/output capacities, which is what this bench is
//! for. No game data is needed here: `sort_solid` is CPU-only.
//!
//! Usage: `meshing_retained_bench [--small] [--json]`
//! `--small` (one small phase) is for callgrind. Fixed seed; no clock,
//! randomness or environment input affects the numbers.
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

use horizon_client_render::mesher::packed;
use horizon_client_render::mesher::{
    OPAQUE_LAYER, QuadLook, SectionMesh, TerrainSource, TerrainVertex,
};

/// Hash of the full workload's output on the unmodified base tree, seeded
/// after the first base measurement. 0 disables the check (first
/// measurement only).
const EXPECTED_HASH: u64 = 0x7d5f_d6b5_8f4b_c4d5;

/// Hash of the `--small` workload's output (four 256-quad meshes) on the
/// unmodified base tree. 0 disables the check (first measurement only).
const EXPECTED_SMALL_HASH: u64 = 0x5f6b_0229_4ec9_9075;

static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);
static ALLOCS: AtomicUsize = AtomicUsize::new(0);
static ALLOC_BYTES: AtomicUsize = AtomicUsize::new(0);

struct Counting;

fn bump(live: usize) {
    PEAK.fetch_max(live, Ordering::Relaxed);
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            ALLOCS.fetch_add(1, Ordering::Relaxed);
            ALLOC_BYTES.fetch_add(layout.size(), Ordering::Relaxed);
            bump(LIVE.fetch_add(layout.size(), Ordering::Relaxed) + layout.size());
        }
        ptr
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc_zeroed(layout) };
        if !ptr.is_null() {
            ALLOCS.fetch_add(1, Ordering::Relaxed);
            ALLOC_BYTES.fetch_add(layout.size(), Ordering::Relaxed);
            bump(LIVE.fetch_add(layout.size(), Ordering::Relaxed) + layout.size());
        }
        ptr
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let next = unsafe { System.realloc(ptr, layout, new_size) };
        if !next.is_null() {
            ALLOCS.fetch_add(1, Ordering::Relaxed);
            ALLOC_BYTES.fetch_add(new_size, Ordering::Relaxed);
            let before = LIVE.load(Ordering::Relaxed);
            let live = before.saturating_sub(layout.size()) + new_size;
            LIVE.store(live, Ordering::Relaxed);
            bump(live);
        }
        next
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

/// xorshift64*, fixed seed: the same quad stream on every run and branch.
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

/// One whole-block face quad (unit square on a block-grid plane), facing
/// `dir` of block (`bx`, `by`, `bz`), corners in mesh order.
fn face_quad(bx: f32, by: f32, bz: f32, dir: usize, layer: u16, seed: u32) -> [TerrainVertex; 4] {
    let corners: [[f32; 3]; 4] = match dir % 6 {
        0 => [
            [bx, by, bz],
            [bx, by, bz + 1.0],
            [bx + 1.0, by, bz + 1.0],
            [bx + 1.0, by, bz],
        ],
        1 => [
            [bx, by + 1.0, bz],
            [bx + 1.0, by + 1.0, bz],
            [bx + 1.0, by + 1.0, bz + 1.0],
            [bx, by + 1.0, bz + 1.0],
        ],
        2 => [
            [bx, by, bz],
            [bx + 1.0, by, bz],
            [bx + 1.0, by + 1.0, bz],
            [bx, by + 1.0, bz],
        ],
        3 => [
            [bx, by, bz + 1.0],
            [bx, by, bz],
            [bx, by + 1.0, bz],
            [bx, by + 1.0, bz + 1.0],
        ],
        4 => [
            [bx + 1.0, by, bz],
            [bx + 1.0, by, bz + 1.0],
            [bx + 1.0, by + 1.0, bz + 1.0],
            [bx + 1.0, by + 1.0, bz],
        ],
        _ => [
            [bx + 1.0, by, bz + 1.0],
            [bx, by, bz + 1.0],
            [bx, by + 1.0, bz + 1.0],
            [bx + 1.0, by + 1.0, bz + 1.0],
        ],
    };
    let gray = 128 + (seed % 128);
    let color = (gray << 16) | (gray << 8) | gray | 0xFF00_0000;
    corners.map(|pos| TerrainVertex::new(pos, [0.25, 0.75], layer, color, 0xF0F0))
}

fn template(quads: usize, seed: u64) -> SectionMesh {
    let mut rng = Rng(seed);
    let mut mesh = SectionMesh::default();
    mesh.solid.reserve(quads * 4);
    mesh.solid_sources.reserve(quads);
    mesh.solid_looks.reserve(quads);
    for i in 0..quads {
        let r = rng.next();
        let bx = (r % 16) as f32;
        let by = ((r >> 8) % 16) as f32;
        let bz = ((r >> 16) % 16) as f32;
        let dir = (r >> 24) as usize;
        let layer = if i % 5 == 0 { 3 } else { OPAQUE_LAYER | 3 };
        mesh.solid
            .extend(face_quad(bx, by, bz, dir, layer, i as u32));
        mesh.solid_sources.push(TerrainSource::default());
        mesh.solid_looks.push(QuadLook([
            (i as u32).wrapping_mul(2654435761),
            (i as u32) * 97,
        ]));
    }
    mesh
}

fn fnv(hash: &mut u64, bytes: &[u8]) {
    for &b in bytes {
        *hash ^= u64::from(b);
        *hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
}

fn fnv_u32(hash: &mut u64, v: u32) {
    fnv(hash, &v.to_le_bytes());
}

fn hash_mesh(hash: &mut u64, mesh: &SectionMesh) {
    fnv_u32(hash, mesh.solid.len() as u32);
    for v in &mesh.solid {
        for c in v.pos {
            fnv_u32(hash, c.to_bits());
        }
        fnv_u32(hash, u32::from(v.layer));
        fnv_u32(hash, u32::from(v.light));
        fnv_u32(hash, v.color);
    }
    fnv_u32(hash, mesh.translucent.len() as u32);
    fnv_u32(hash, mesh.solid_sources.len() as u32);
    fnv_u32(hash, mesh.solid_looks.len() as u32);
    for look in &mesh.solid_looks {
        for w in look.0 {
            fnv_u32(hash, w);
        }
    }
    fnv_u32(hash, mesh.packed.len() as u32);
    for rec in &mesh.packed {
        for w in rec {
            fnv_u32(hash, *w);
        }
    }
    fnv_u32(hash, mesh.sides.quads());
    for n in 0..14 {
        fnv_u32(hash, mesh.sides.part_end(n));
    }
}

fn retained_capacity(meshes: &[SectionMesh]) -> usize {
    meshes
        .iter()
        .map(|m| {
            m.solid.capacity() * size_of::<TerrainVertex>()
                + m.translucent.capacity() * size_of::<TerrainVertex>()
                + m.solid_sources.capacity() * size_of::<TerrainSource>()
                + m.solid_looks.capacity() * size_of::<QuadLook>()
                + m.packed.capacity() * size_of::<[u32; 6]>()
        })
        .sum()
}

struct Phase {
    quads_per_mesh: usize,
    meshes: usize,
    peak_live_delta: usize,
    live_after_delta: usize,
    live_after_drop_delta: usize,
    allocs: usize,
    alloc_bytes: usize,
    retained_capacity: usize,
}

fn run_phase(quads_per_mesh: usize, mesh_count: usize, seed: u64, hash: &mut u64) -> Phase {
    // Live bytes before this phase's meshes exist (includes any scratch
    // earlier phases retained): the reference for the after-drop delta.
    let pre_build = LIVE.load(Ordering::Relaxed);
    // Build every output mesh before the counting window opens, so the
    // window measures only the production sort (and the scratch it grows).
    let mut meshes: Vec<SectionMesh> = (0..mesh_count)
        .map(|_| template(quads_per_mesh, seed))
        .collect();

    let base = LIVE.load(Ordering::Relaxed);
    PEAK.store(base, Ordering::Relaxed);
    ALLOCS.store(0, Ordering::Relaxed);
    ALLOC_BYTES.store(0, Ordering::Relaxed);

    for mesh in &mut meshes {
        mesh.sort_solid();
    }
    for mesh in &meshes {
        hash_mesh(hash, mesh);
    }

    let live_after = LIVE.load(Ordering::Relaxed).saturating_sub(base);
    let peak = PEAK.load(Ordering::Relaxed).saturating_sub(base);
    let allocs = ALLOCS.load(Ordering::Relaxed);
    let alloc_bytes = ALLOC_BYTES.load(Ordering::Relaxed);
    let retained = retained_capacity(&meshes);

    drop(meshes);
    // Thread-local sort scratch stays allocated after the outputs drop;
    // that retained growth over the pre-build baseline is part of what is
    // being measured.
    let live_after_drop = LIVE.load(Ordering::Relaxed).saturating_sub(pre_build);

    Phase {
        quads_per_mesh,
        meshes: mesh_count,
        peak_live_delta: peak,
        live_after_delta: live_after,
        live_after_drop_delta: live_after_drop,
        allocs,
        alloc_bytes,
        retained_capacity: retained,
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let small = args.iter().any(|a| a == "--small");
    let json = args.iter().any(|a| a == "--json");

    packed::pack_quads(true);

    let phases: &[(usize, usize)] = if small {
        &[(256, 4)]
    } else {
        &[(512, 16), (2048, 8), (8192, 4)]
    };

    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mut results = Vec::new();
    for &(quads, count) in phases {
        results.push(run_phase(
            quads,
            count,
            0x9E37_79B9_7F4A_7C15 ^ quads as u64,
            &mut hash,
        ));
    }

    let total_peak: usize = results.iter().map(|p| p.peak_live_delta).sum();
    let total_allocs: usize = results.iter().map(|p| p.allocs).sum();
    let total_alloc_bytes: usize = results.iter().map(|p| p.alloc_bytes).sum();

    if json {
        let strs: Vec<String> = results
            .iter()
            .map(|p| {
                format!(
                    "{{\"quads_per_mesh\":{},\"meshes\":{},\"peak_live_delta\":{},\"live_after_delta\":{},\"live_after_drop_delta\":{},\"allocs\":{},\"alloc_bytes\":{},\"retained_capacity\":{}}}",
                    p.quads_per_mesh,
                    p.meshes,
                    p.peak_live_delta,
                    p.live_after_delta,
                    p.live_after_drop_delta,
                    p.allocs,
                    p.alloc_bytes,
                    p.retained_capacity
                )
            })
            .collect();
        println!(
            "{{\"bench\":\"meshing_retained\",\"small\":{},\"hash\":\"{:016x}\",\"total_peak_live_delta\":{},\"total_allocs\":{},\"total_alloc_bytes\":{},\"phases\":[{}]}}",
            small,
            hash,
            total_peak,
            total_allocs,
            total_alloc_bytes,
            strs.join(",")
        );
    } else {
        for p in &results {
            println!(
                "quads={} meshes={} peak_live_delta={} live_after_delta={} live_after_drop_delta={} allocs={} alloc_bytes={} retained_capacity={}",
                p.quads_per_mesh,
                p.meshes,
                p.peak_live_delta,
                p.live_after_delta,
                p.live_after_drop_delta,
                p.allocs,
                p.alloc_bytes,
                p.retained_capacity
            );
        }
        println!(
            "hash={hash:016x} total_peak_live_delta={total_peak} total_allocs={total_allocs} total_alloc_bytes={total_alloc_bytes}"
        );
    }

    let expected_hash = if small {
        EXPECTED_SMALL_HASH
    } else {
        EXPECTED_HASH
    };
    if expected_hash != 0 && hash != expected_hash {
        eprintln!("hash mismatch: got {hash:016x}, expected {expected_hash:016x}");
        std::process::exit(1);
    }
}
