//! Deterministic CPU baseline for fluid model building: fixed-seed fluid cells
//! (water/lava/flowing mixes at varied levels and heights) through
//! `fluid_render::fluid_box`, plus fixed-seed fluid looks/models through
//! `fluid_models` resolution (`set_world_looks`, `resolved`, `item_appearance`).
//! Every run hashes all emitted vertices and resolved fields; the hash must be
//! identical across repeats and across base/branch builds.
//! `cargo run --release -p horizon-client-render --example fluid_model_bench -- [--small] [--json] [--repeats N]`
use horizon_client_render::fluid_models::{
    FluidTint, item_appearance, register, resolved, set_world_looks,
};
use horizon_client_render::fluid_render::{NativeFluidRenderOptions, fluid_box, fluid_light};
use horizon_mod_package::content::{FluidLook, FluidModel, WorldFluid};

/// Small deterministic generator: the same workload on every run and every branch.
struct Noise(u64);
impl Noise {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
    /// A fraction in `[0, 1)` from the generator's high bits.
    fn frac(&mut self) -> f32 {
        (self.next() >> 40) as f32 / (1u64 << 24) as f32
    }
}

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

fn mix(hash: &mut u64, bytes: &[u8]) {
    for &b in bytes {
        *hash ^= u64::from(b);
        *hash = hash.wrapping_mul(FNV_PRIME);
    }
}

fn mix_u64(hash: &mut u64, v: u64) {
    mix(hash, &v.to_le_bytes());
}

struct Workload {
    cells: usize,
    fluids: usize,
    resolves: usize,
    looks: Vec<FluidLook>,
    models: Vec<FluidModel>,
}

fn build(small: bool) -> Workload {
    let (cells, fluids, resolves) = if small {
        (2_048, 512, 10)
    } else {
        (16_384, 2_048, 40)
    };
    let mut rng = Noise(0x5eed_f17d_0001);
    let mut looks = Vec::with_capacity(fluids);
    let mut models = Vec::with_capacity(fluids);
    for i in 0..fluids {
        let id = format!("bench:f{i:05}");
        let sprite = match rng.below(4) {
            0 => None,
            _ => Some(format!("bench:block/f{i:05}")),
        };
        let tint = match rng.below(3) {
            0 => None,
            _ => Some((rng.next() as u32) | 0xFF00_0000),
        };
        looks.push(FluidLook {
            id: id.clone(),
            sprite,
            tint,
            bucket_item: None,
            light_level: 0,
            world: Some(WorldFluid::default()),
        });
        models.push(FluidModel {
            fluid: id,
            still: match rng.below(3) {
                0 => None,
                _ => Some(format!("bench:block/f{i:05}_still")),
            },
            flowing: match rng.below(3) {
                0 => None,
                _ => Some(format!("bench:block/f{i:05}_flow")),
            },
            overlay: match rng.below(4) {
                0 => Some(format!("bench:block/f{i:05}_overlay")),
                _ => None,
            },
            tint: None,
        });
    }
    // Deterministic shuffle so a later look's model sits late in the list.
    for i in (1..models.len()).rev() {
        let j = rng.below(i as u64 + 1) as usize;
        models.swap(i, j);
    }
    Workload {
        cells,
        fluids,
        resolves,
        looks,
        models,
    }
}

/// One timed run. The hash covers every emitted vertex and resolved field, so
/// base and branch outputs must match bit for bit.
fn run_once(w: &Workload) -> (u64, u64) {
    let mut hash = FNV_OFFSET;
    let mut vertices: u64 = 0;
    // Fluid cells: flowing/water/lava mixes at varied levels and heights.
    let mut rng = Noise(0x5eed_f17d_0002);
    for _ in 0..w.cells {
        let kind = rng.below(3); // 0 water, 1 flowing, 2 lava
        let level = rng.below(16) as f32;
        let height = (16.0 - level) / 16.0 * (0.5 + rng.frac() * 0.5);
        let x0 = rng.frac() * 0.5;
        let y0 = rng.frac() * 0.25;
        let z0 = rng.frac() * 0.5;
        let bounds = [
            x0,
            y0,
            z0,
            x0 + 0.75 + rng.frac() * 0.5,
            y0 + height,
            z0 + 0.75 + rng.frac() * 0.5,
        ];
        let luminosity = match kind {
            2 => 15,
            _ => 0,
        };
        mix_u64(&mut hash, u64::from(fluid_light(0x30a5, luminosity)));
        let ok = fluid_box(
            bounds,
            NativeFluidRenderOptions {
                argb: Some(0xFF3F_76E4 - (kind as u32) * 0x100),
                render_bottom: rng.below(2) == 0,
                uv_shrink_ratio: 4.0 / 2048.0,
            },
            |v| {
                vertices += 1;
                for p in v.pos {
                    mix_u64(&mut hash, u64::from(p.to_bits()));
                }
                for u in v.uv {
                    mix_u64(&mut hash, u64::from(u.to_bits()));
                }
                mix(&mut hash, &v.normal.map(|n| n as u8));
            },
        );
        mix(&mut hash, &[u8::from(ok)]);
    }
    // Fluid model building: reload the looks (reindexing item appearances),
    // then resolve the world models and look each fluid up as an item.
    set_world_looks(&w.looks);
    for _ in 0..w.resolves {
        for model in resolved() {
            mix(&mut hash, model.fluid.as_bytes());
            mix(&mut hash, model.still.as_bytes());
            mix(&mut hash, model.flowing.as_bytes());
            match &model.overlay {
                Some(s) => mix(&mut hash, s.as_bytes()),
                None => mix(&mut hash, &[0xFF]),
            }
            match model.tint {
                FluidTint::Biome => mix(&mut hash, &[0]),
                FluidTint::Fixed(rgb) => {
                    mix(&mut hash, &[1]);
                    mix_u64(&mut hash, u64::from(rgb));
                }
            }
        }
    }
    for look in &w.looks {
        let flowing = look.flowing_id();
        for id in [look.id.as_str(), flowing.as_str()] {
            match item_appearance(id) {
                Some(a) => {
                    mix(&mut hash, a.still.as_bytes());
                    mix_u64(&mut hash, a.tint as i64 as u64);
                }
                None => mix(&mut hash, &[0xEE]),
            }
        }
    }
    (hash, vertices)
}

fn main() {
    let mut json = false;
    let mut small = false;
    let mut repeats = 5usize;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--json" => json = true,
            "--small" => small = true,
            "--repeats" => {
                repeats = args
                    .next()
                    .and_then(|a| a.parse().ok())
                    .filter(|&n| n > 0)
                    .expect("--repeats requires a positive integer");
            }
            _ => panic!("unknown argument {arg}"),
        }
    }
    let w = build(small);
    register(w.models.clone());
    let mut samples = Vec::with_capacity(repeats);
    let mut expected: Option<(u64, u64)> = None;
    for _ in 0..repeats {
        let start = std::time::Instant::now();
        let out = run_once(&w);
        samples.push(start.elapsed().as_secs_f64() * 1000.0);
        match expected {
            None => expected = Some(out),
            Some(e) => assert_eq!(e, out, "fluid bench hash differs across repeats"),
        }
    }
    let (hash, vertices) = expected.unwrap();
    let mut sorted = samples.clone();
    sorted.sort_unstable_by(f64::total_cmp);
    let median = sorted[sorted.len() / 2];
    if json {
        println!(
            "{{\"samples_ms\":{:?},\"median_ms\":{},\"hash\":\"{:016x}\",\"vertices\":{},\"cells\":{},\"fluids\":{},\"resolves\":{}}}",
            samples, median, hash, vertices, w.cells, w.fluids, w.resolves
        );
    } else {
        println!(
            "fluid_model_bench repeats={} median_ms={:.3} samples_ms={:?} hash={:016x} vertices={} cells={} fluids={} resolves={}",
            repeats, median, samples, hash, vertices, w.cells, w.fluids, w.resolves
        );
    }
}
