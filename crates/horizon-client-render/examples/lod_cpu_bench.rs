//! Deterministic CPU cost of LOD far-terrain column reduction
//! (`lod::Column::reduced`, the sweep in `reduce_spans_into` behind it):
//! fixed-seed 16x16 tiles of terrain-like columns are reduced at every cell
//! width a far tile asks for (2, 4, 8 and 16 blocks), and every output span
//! is folded into a hash that must be identical on every run and branch.
//! `cargo run --release -p horizon-client-render --example lod_cpu_bench [-- --small] [-- --json]`
use horizon_client_render::lod::{Column, Span};
use horizon_world::registry::BlockStateId;
use std::time::Instant;

/// xorshift64*: the same tiles on every run, every machine, every branch.
struct Noise(u64);
impl Noise {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

fn span(min: i16, max: i16, state: u32, biome: u16, light: u16) -> Span {
    Span {
        min,
        max,
        state: BlockStateId(state),
        biome,
        light,
    }
}

/// One tile of 256 terrain-like columns: stone/dirt/grass strata with
/// per-column heights, occasional water, a cave split and a tree, so the
/// reduction sweep sees varied boundaries, materials and light.
fn tile(rng: &mut Noise) -> [Column; 256] {
    std::array::from_fn(|index| {
        let x = (index % 16) as i64;
        let z = (index / 16) as i64;
        let height = 64 + ((x * 3 + z * 5) % 11) + rng.below(9) as i64 - 4;
        let biome = (rng.below(3) + (index as u64 % 2)) as u16;
        let sky = 12 + rng.below(4) as u16;
        let block = rng.below(3) as u16;
        let light = (sky << 4) | (block << 12);
        let top_state = if height < 66 && rng.below(3) == 0 {
            12
        } else {
            3
        };
        let mut spans = Vec::with_capacity(5);
        if rng.below(9) == 0 {
            // A cave mouth splits the stone run.
            spans.push(span(-64, (height - 20) as i16, 1, biome, 0));
            spans.push(span(
                (height - 9) as i16,
                (height - 5) as i16,
                4,
                biome,
                light,
            ));
        } else {
            spans.push(span(-64, (height - 5) as i16, 1, biome, 0));
        }
        spans.push(span(
            (height - 5) as i16,
            (height - 1) as i16,
            2,
            biome,
            light,
        ));
        spans.push(span(
            (height - 1) as i16,
            height as i16,
            top_state,
            biome,
            light,
        ));
        let mut top = height;
        if top_state == 12 {
            spans.push(span(height as i16, (height + 2) as i16, 9, biome, light));
            top = height + 2;
        }
        if rng.below(23) == 0 {
            spans.push(span(top as i16, (top + 4) as i16, 17, biome, light));
            spans.push(span((top + 4) as i16, (top + 7) as i16, 18, biome, light));
        }
        Column {
            surface: None,
            spans: spans.into(),
        }
    })
}

fn mix(hash: u64, value: u64) -> u64 {
    let mut z = hash ^ value.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z ^ (z >> 27)
}

/// Reduces every cell of every tile at widths 16, 8, 4 and 2 (the widths
/// `ReducedColumns` levels and server far sampling ask for), hashing every
/// output span. Returns `(hash, output spans, reduced calls)`.
fn workload(tiles: &[[Column; 256]]) -> (u64, u64, u64) {
    let mut hash = 0xCBF2_9CE4_8422_2325u64;
    let mut spans = 0u64;
    let mut calls = 0u64;
    for tile in tiles {
        for width in [16usize, 8, 4, 2] {
            let side = 16 / width;
            for cz in 0..side {
                for cx in 0..side {
                    let column = Column::reduced(tile, cx * width, cz * width, width);
                    calls += 1;
                    for span in &column.spans {
                        spans += 1;
                        hash = mix(hash, u64::from(span.min as u16));
                        hash = mix(hash, u64::from(span.max as u16));
                        hash = mix(hash, u64::from(span.state.0));
                        hash = mix(hash, u64::from(span.biome));
                        hash = mix(hash, u64::from(span.light));
                    }
                }
            }
        }
    }
    (hash, spans, calls)
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let small = args.iter().any(|a| a == "--small");
    let json = args.iter().any(|a| a == "--json");
    let arg = |name: &str| {
        args.iter()
            .position(|a| a == name)
            .and_then(|i| args.get(i + 1))
            .and_then(|v| v.parse().ok())
    };
    let tiles: usize = arg("--tiles").unwrap_or(if small { 16 } else { 256 });
    let reps: usize = arg("--reps").unwrap_or(if small { 3 } else { 5 });
    if reps == 0 {
        eprintln!("--reps must be at least 1");
        std::process::exit(2);
    }

    let mut rng = Noise(0xC0FF_EE12_3456_789A);
    let tiles: Vec<[Column; 256]> = (0..tiles).map(|_| tile(&mut rng)).collect();

    let (hash, spans, calls) = workload(&tiles);
    std::hint::black_box(hash);
    let mut times = Vec::with_capacity(reps);
    for _ in 0..reps {
        let started = Instant::now();
        let (again, again_spans, again_calls) = workload(&tiles);
        times.push(started.elapsed().as_secs_f64() * 1000.0);
        assert_eq!(
            (again, again_spans, again_calls),
            (hash, spans, calls),
            "reduction output changed between repeats"
        );
    }
    times.sort_by(f64::total_cmp);
    let median_ms = times[times.len() / 2];
    if json {
        println!(
            "{{\"mode\":\"{}\",\"tiles\":{},\"reps\":{reps},\"calls_per_rep\":{calls},\"output_spans_per_rep\":{spans},\"hash\":\"{hash:016x}\",\"median_ms\":{median_ms:.3}}}",
            if small { "small" } else { "full" },
            tiles.len(),
        );
    } else {
        println!(
            "lod_cpu_bench tiles={} reps={reps} calls/rep={calls} spans/rep={spans} hash={hash:016x} median_ms={median_ms:.3}",
            tiles.len(),
        );
    }
}
