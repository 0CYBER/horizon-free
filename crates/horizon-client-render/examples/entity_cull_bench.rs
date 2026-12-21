//! Deterministic frustum entity-cull benchmark over a fixed-seed mixed set of boxes, spheres,
//! and points (no prepared `.local/` assets or GPU needed).
//!
//! Run with:
//! `cargo run --profile fast -p horizon-client-render --example entity_cull_bench`
//! Flags: `--json`, `--repeats N` (measured repeats after one warmup), `--small` (short run
//! sized for valgrind callgrind `Ir`).

use glam::{Mat4, Vec3};
use horizon_client_render::gfx::Frustum;
use std::{hint::black_box, time::Instant};

struct Lcg(u64);

impl Lcg {
    fn next_f32(&mut self) -> f32 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        ((self.0 >> 11) as f64 / ((1u64 << 53) as f64)) as f32
    }

    fn signed(&mut self) -> f32 {
        self.next_f32() * 2.0 - 1.0
    }
}

enum Query {
    Box { min: Vec3, max: Vec3 },
    Sphere { center: Vec3, radius: f32 },
    Point(Vec3),
}

fn fnv1a_byte(mut hash: u64, byte: u8) -> u64 {
    hash ^= u64::from(byte);
    hash.wrapping_mul(1_099_511_628_211)
}

fn build_queries(count: usize) -> Vec<Query> {
    let mut rng = Lcg(0x2418_0000_C0DE_5EED);
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        // Scatter mostly outside the forward frustum to mirror culled-heavy entity sets, while
        // keeping visible and grazing entities across every query kind.
        let center = Vec3::new(
            rng.signed() * 160.0,
            rng.signed() * 64.0,
            rng.signed() * 220.0 - 32.0,
        );
        let query = match i % 10 {
            0..=4 => {
                let half = Vec3::new(
                    0.3 + rng.next_f32() * 1.5,
                    0.5 + rng.next_f32() * 2.0,
                    0.3 + rng.next_f32() * 1.5,
                );
                Query::Box {
                    min: center - half,
                    max: center + half,
                }
            }
            5..=7 => Query::Sphere {
                center,
                radius: 0.25 + rng.next_f32() * 2.5,
            },
            _ => Query::Point(center),
        };
        out.push(query);
    }
    out
}

// Each query is a call of its own, as `Game::sight` makes one per entity. Inlined into one loop
// over one frustum, what depends only on the frustum moves out of the loop, and the benchmark no
// longer measures it.
#[inline(never)]
fn sees_box(frustum: &Frustum, min: Vec3, max: Vec3) -> bool {
    frustum.intersects(min, max)
}

#[inline(never)]
fn sees_sphere(frustum: &Frustum, center: Vec3, radius: f32) -> bool {
    frustum.intersects_sphere(center, radius)
}

#[inline(never)]
fn sees_point(frustum: &Frustum, point: Vec3) -> bool {
    frustum.contains_point(point)
}

fn run_pass(frustum: &Frustum, queries: &[Query]) -> (u64, usize) {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    let mut visible = 0usize;
    for query in queries {
        let hit = match *query {
            Query::Box { min, max } => sees_box(frustum, min, max),
            Query::Sphere { center, radius } => sees_sphere(frustum, center, radius),
            Query::Point(point) => sees_point(frustum, point),
        };
        let hit = black_box(hit);
        visible += usize::from(hit);
        hash = fnv1a_byte(hash, u8::from(hit));
    }
    (hash, visible)
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let json = args.iter().any(|a| a == "--json");
    let small = args.iter().any(|a| a == "--small");
    let repeats = args
        .windows(2)
        .find(|w| w[0] == "--repeats")
        .and_then(|w| w[1].parse::<usize>().ok())
        .filter(|&n| n > 0)
        .unwrap_or(if small { 1 } else { 11 });
    let count = if small { 2_048 } else { 16_384 };
    let warmups = if small { 0 } else { 1 };

    let pose = Mat4::from_rotation_x(-0.18) * Mat4::from_rotation_y(0.42);
    let view_proj = Mat4::perspective_rh(70.0_f32.to_radians(), 16.0 / 9.0, 0.05, 512.0) * pose;
    let frustum = Frustum::from_view_projection(view_proj);
    let queries = build_queries(count);

    for _ in 0..warmups {
        black_box(run_pass(black_box(&frustum), black_box(&queries)));
    }

    let mut durations = Vec::with_capacity(repeats);
    let mut expected: Option<(u64, usize)> = None;
    for _ in 0..repeats {
        let start = Instant::now();
        let result = run_pass(black_box(&frustum), black_box(&queries));
        durations.push(start.elapsed());
        if let Some(prev) = expected {
            if prev != result {
                eprintln!("visible-set hash mismatch: {prev:?} != {result:?}");
                std::process::exit(1);
            }
        } else {
            expected = Some(result);
        }
    }

    let (hash, visible) = expected.unwrap_or((0, 0));
    durations.sort_unstable();
    let median = durations[durations.len() / 2];
    let min = durations[0];
    let ns_per_query = median.as_secs_f64() * 1.0e9 / count as f64;
    if json {
        println!(
            "{{\"queries\":{count},\"visible\":{visible},\"hash\":\"{hash:016x}\",\"repeats\":{repeats},\"median_ns\":{},\"min_ns\":{},\"ns_per_query\":{ns_per_query:.3}}}",
            median.as_nanos(),
            min.as_nanos()
        );
    } else {
        println!(
            "entity_cull_bench: queries={count} visible={visible} hash={hash:016x} repeats={repeats} median={median:?} min={min:?} ns/query={ns_per_query:.3}",
        );
    }
}
