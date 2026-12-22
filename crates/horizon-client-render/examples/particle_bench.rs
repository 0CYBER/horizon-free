//! Deterministic particle spawn/update benchmark over an empty world (no
//! prepared `.local/` assets needed, so it runs anywhere `cargo` does).
//!
//! Each repeat builds a fresh `ParticleEngine` with fixed seeds, spawns a
//! realistic per-tick mix (flames, lava pops, smoke and poofs, campfire smoke,
//! end rods, crits, portal glyphs, bubbles, splashes, dust and block crumbs:
//! gravity, friction/drag and lifetime expiry all exercised) and ticks it for
//! a fixed number of ticks. Phases are timed separately (spawn vs engine
//! tick); the final live state is FNV-1a hashed over every particle's fields
//! (with synthetic sprite sets, so sprite-from-age runs) and the per-type
//! made counts, and compared across repeats: a mismatch exits non-zero, so
//! the printed hash is an oracle comparing two builds bit-for-bit.
//!
//! Run with:
//! `cargo run --profile fast -p horizon-client-render --example particle_bench`
//! Flags: `--json`, `--repeats N` (measured repeats, after one warmup),
//! `--ticks N`, `--small` (short run sized for valgrind callgrind `Ir`).
use horizon_client_render::{
    blocks::BlockFacts,
    particles::{ParticleEngine, ParticleLevel, ParticleOptions, ParticleType},
    resource_source::{Resource, ResourceSource},
    world::World,
};
use horizon_core::nbt::Tag;
use horizon_world::{
    DATA_VERSION,
    block_collision::BlockCollisionRegistry,
    collision::CachedCollisionRegistry,
    registry::{BlockRegistry, BlockStateId},
};
use std::{
    collections::{HashMap, HashSet},
    time::{Duration, Instant},
};

/// A cheap, repeatable stream of numbers in [0, 1) for spawn scatter.
struct Lcg(u64);
impl Lcg {
    fn next(&mut self) -> f64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        ((self.0 >> 11) as f64) / ((1u64 << 53) as f64)
    }
    fn signed(&mut self) -> f64 {
        self.next() * 2.0 - 1.0
    }
}

/// One emitter: an options value, how many it spawns per tick, and the
/// centre/spread/speed it scatters them with.
struct Emitter {
    options: ParticleOptions,
    per_tick: u32,
    centre: [f64; 3],
    spread: [f64; 3],
    speed: f64,
}

fn emitters() -> Vec<Emitter> {
    let simple =
        |ty: ParticleType, per_tick: u32, centre: [f64; 3], spread: [f64; 3], speed: f64| Emitter {
            options: ParticleOptions::simple(ty),
            per_tick,
            centre,
            spread,
            speed,
        };
    let c = [0.5, 64.5, 0.5];
    vec![
        simple(ParticleType::Flame, 24, c, [6.0, 2.0, 6.0], 0.02),
        simple(
            ParticleType::Lava,
            3,
            [2.5, 64.5, 2.5],
            [2.0, 1.0, 2.0],
            0.05,
        ),
        simple(ParticleType::Smoke, 16, c, [5.0, 2.0, 5.0], 0.05),
        simple(ParticleType::LargeSmoke, 6, c, [5.0, 2.0, 5.0], 0.03),
        simple(
            ParticleType::Poof,
            10,
            [-3.5, 66.5, -3.5],
            [3.0, 2.0, 3.0],
            0.3,
        ),
        simple(
            ParticleType::CampfireCosySmoke,
            2,
            [4.5, 63.5, 4.5],
            [1.0, 0.5, 1.0],
            0.01,
        ),
        simple(ParticleType::EndRod, 6, c, [6.0, 2.0, 6.0], 0.02),
        simple(
            ParticleType::Crit,
            6,
            [0.5, 65.5, 0.5],
            [1.0, 1.0, 1.0],
            0.25,
        ),
        simple(
            ParticleType::Portal,
            8,
            [0.5, 65.5, 0.5],
            [2.0, 2.0, 2.0],
            0.1,
        ),
        simple(
            ParticleType::Bubble,
            6,
            [0.5, 63.5, 0.5],
            [2.0, 1.0, 2.0],
            0.05,
        ),
        simple(
            ParticleType::Splash,
            4,
            [0.5, 64.5, 0.5],
            [2.0, 1.0, 2.0],
            0.2,
        ),
        Emitter {
            options: ParticleOptions::dust([0.9, 0.3, 0.2], 1.0),
            per_tick: 6,
            centre: c,
            spread: [4.0, 2.0, 4.0],
            speed: 0.08,
        },
        Emitter {
            options: ParticleOptions::block(
                ParticleType::Block,
                "particle/stone".to_owned(),
                0x808080,
            ),
            per_tick: 8,
            centre: [0.5, 66.5, 0.5],
            spread: [3.0, 1.0, 3.0],
            speed: 0.15,
        },
        Emitter {
            options: ParticleOptions::block(
                ParticleType::FallingDust,
                "particle/sand".to_owned(),
                0xc2b280,
            ),
            per_tick: 4,
            centre: [0.5, 66.5, 0.5],
            spread: [3.0, 1.0, 3.0],
            speed: 0.05,
        },
    ]
}

/// The empty level the particle unit tests use: one air state, no chunks, so
/// every step is collision-free flight and expiry.
fn with_empty_level<R>(f: impl FnOnce(&ParticleLevel) -> R) -> R {
    let states = || Tag::List(vec![Tag::String("minecraft:air".into())]);
    let registry = BlockRegistry::from_nbt(&Tag::compound([
        ("DataVersion", Tag::Int(DATA_VERSION)),
        ("states", states()),
        ("defaults", Tag::compound([("minecraft:air", Tag::Int(0))])),
    ]))
    .unwrap();
    let cached = CachedCollisionRegistry::from_nbt(
        &Tag::compound([
            ("DataVersion", Tag::Int(DATA_VERSION)),
            ("states", states()),
            ("shapes", Tag::List(vec![])),
            ("cached_shapes", Tag::IntArray(vec![-1])),
        ]),
        &registry,
    )
    .unwrap();
    let collision = BlockCollisionRegistry::new(std::sync::Arc::new(cached)).unwrap();
    let facts = BlockFacts {
        states: Default::default(),
        air: BlockStateId(0),
        woods: HashMap::new(),
        sign_texts: HashMap::new(),
        experience: Default::default(),
        contacts: Default::default(),
    };
    let world = World::new(BlockStateId(0), 0);
    f(&ParticleLevel {
        world: &world,
        facts: &facts,
        collision: &collision,
        player: None,
        cached_chunk: std::cell::Cell::new(None),
    })
}

struct Run {
    spawn: Duration,
    tick: Duration,
    hash: u64,
    alive: usize,
    peak_alive: usize,
    made_total: u64,
    spawned: u64,
}

/// A synthetic resource source with an eight-frame sprite set for every
/// particle type, so animated particles carry a set in this bench (an empty
/// source leaves `Particle.set` unset, `sprite_from_age` never runs and every
/// such particle snapshots as sprite "-") and the hashed sprite varies with
/// the frame index `sprite_from_age` picks. No real assets are needed.
fn synthetic_sprite_source() -> ResourceSource {
    let mut files = std::collections::BTreeMap::new();
    for ty in ParticleType::ALL {
        let textures = (0..8)
            .map(|i| format!("\"minecraft:{}_frame{i}\"", ty.name()))
            .collect::<Vec<_>>()
            .join(",");
        files.insert(
            format!("assets/minecraft/particles/{}.json", ty.name()),
            Resource::bytes(format!("{{\"textures\":[{textures}]}}").into_bytes()),
        );
    }
    ResourceSource::indexed(files)
}

fn run_once(level: &ParticleLevel, emitters: &[Emitter], ticks: u32) -> Run {
    let mut engine =
        ParticleEngine::new(&synthetic_sprite_source(), &HashMap::new(), &HashSet::new());
    engine.camera = [0.5, 66.0, 0.5];
    engine.seed_randoms(0x7061_7274, 0x6c65_7665, 0x7370_656c);
    engine.seed_particle_randoms(0x7365_6564);
    let mut rng = Lcg(0x5eed_1234_5678_9abc);
    let (mut spawn, mut tick) = (Duration::ZERO, Duration::ZERO);
    let (mut spawned, mut peak_alive) = (0u64, 0usize);
    for _ in 0..ticks {
        let t = Instant::now();
        for e in emitters {
            for _ in 0..e.per_tick {
                let p = [
                    e.centre[0] + rng.signed() * e.spread[0],
                    e.centre[1] + rng.signed() * e.spread[1],
                    e.centre[2] + rng.signed() * e.spread[2],
                ];
                let v = [
                    rng.signed() * e.speed,
                    rng.signed() * e.speed,
                    rng.signed() * e.speed,
                ];
                engine.add(&e.options, p, v);
                spawned += 1;
            }
        }
        spawn += t.elapsed();
        let t = Instant::now();
        engine.tick(level);
        tick += t.elapsed();
        peak_alive = peak_alive.max(engine.len());
    }
    // FNV-1a over every live particle's observable fields, in engine order.
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    let mut feed = |bytes: &[u8]| {
        for &b in bytes {
            hash ^= u64::from(b);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    };
    for p in engine.live() {
        feed(p.ty.name().as_bytes());
        for v in [&p.position, &p.previous, &p.velocity] {
            for c in v {
                feed(&c.to_bits().to_le_bytes());
            }
        }
        feed(&p.age.to_le_bytes());
        feed(&p.lifetime.to_le_bytes());
        feed(&p.size.to_bits().to_le_bytes());
        feed(&p.gravity.to_bits().to_le_bytes());
        for c in [&p.rgba, &p.uv] {
            for x in c {
                feed(&x.to_bits().to_le_bytes());
            }
        }
        feed(&[u8::from(p.on_ground)]);
        // Roll is private on Particle; the snapshot reports it (and o_roll) for
        // rendered quads, so a roll-only divergence (FallingDust) still hashes.
        // The quad's computed size, sprite and light are fed too, so a
        // divergence limited to those fields cannot slip through.
        match engine.snapshot(p).quad {
            Some(quad) => {
                feed(&[1]);
                for c in quad.roll {
                    feed(&c.to_bits().to_le_bytes());
                }
                for c in quad.size {
                    feed(&c.to_bits().to_le_bytes());
                }
                feed(quad.sprite.as_bytes());
                feed(&quad.light.to_le_bytes());
            }
            None => feed(&[0]),
        }
    }
    // Feed the per-type made counts (in `made()` name order) too: their sum
    // alone is permutation-invariant, so a name/count mis-pairing in the
    // per-type storage would otherwise hash identically to the correct run.
    let made = engine.made();
    for (name, count) in &made {
        feed(name.as_bytes());
        feed(&(*count).to_le_bytes());
    }
    let made_total: u64 = made.values().sum();
    Run {
        spawn,
        tick,
        hash,
        alive: engine.len(),
        peak_alive,
        made_total,
        spawned,
    }
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

fn median_ms(runs: &[Run], pick: impl Fn(&Run) -> Duration) -> f64 {
    let mut values: Vec<f64> = runs.iter().map(|r| ms(pick(r))).collect();
    values.sort_by(|a, b| a.partial_cmp(b).unwrap());
    values[values.len() / 2]
}

fn main() {
    let mut json = false;
    let mut repeats = 5usize;
    let mut ticks = 240u32;
    let mut args = std::env::args().skip(1).peekable();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--json" => json = true,
            "--small" => ticks = 48,
            "--repeats" | "--ticks" => {
                let Some(value) = args.next() else {
                    eprintln!("{arg} needs a value");
                    std::process::exit(2);
                };
                let Ok(n) = value.parse::<u32>() else {
                    eprintln!("bad value for {arg}: {value}");
                    std::process::exit(2);
                };
                if arg == "--repeats" {
                    repeats = n.max(1) as usize;
                } else {
                    ticks = n;
                }
            }
            other => {
                eprintln!(
                    "unknown argument: {other} (usage: [--json] [--repeats N] [--ticks N] [--small])"
                );
                std::process::exit(2);
            }
        }
    }

    let emitters = emitters();

    // One warmup repeat (its hash must match too), then the measured repeats.
    let (warmup, runs): (Run, Vec<Run>) = with_empty_level(|level| {
        let warmup = run_once(level, &emitters, ticks);
        let runs = (0..repeats)
            .map(|_| run_once(level, &emitters, ticks))
            .collect();
        (warmup, runs)
    });
    if runs.iter().any(|r| r.hash != warmup.hash) {
        eprintln!(
            "hash mismatch: warmup {:#018x}, repeats {:?}",
            warmup.hash,
            runs.iter().map(|r| r.hash).collect::<Vec<_>>()
        );
        std::process::exit(1);
    }

    if json {
        let mut out = format!(
            "{{\"ticks\":{ticks},\"per_tick_spawn\":{},\"hash\":\"{:#018x}\",\"repeats\":[",
            emitters.iter().map(|e| e.per_tick).sum::<u32>(),
            warmup.hash
        );
        for (i, r) in runs.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out += &format!(
                "{{\"spawn_ms\":{:.3},\"tick_ms\":{:.3},\"alive\":{},\"peak_alive\":{},\"made\":{},\"spawned\":{}}}",
                ms(r.spawn),
                ms(r.tick),
                r.alive,
                r.peak_alive,
                r.made_total,
                r.spawned
            );
        }
        out += &format!(
            "],\"median_spawn_ms\":{:.3},\"median_tick_ms\":{:.3}}}",
            median_ms(&runs, |r| r.spawn),
            median_ms(&runs, |r| r.tick)
        );
        println!("{out}");
    } else {
        println!(
            "particle_bench ticks={ticks} per_tick_spawn={} hash={:#018x}",
            emitters.iter().map(|e| e.per_tick).sum::<u32>(),
            warmup.hash
        );
        for (i, r) in runs.iter().enumerate() {
            println!(
                "repeat {i}: spawn {:8.3} ms, tick {:8.3} ms, alive {}, peak {}, made {}",
                ms(r.spawn),
                ms(r.tick),
                r.alive,
                r.peak_alive,
                r.made_total
            );
        }
        println!(
            "median: spawn {:.3} ms, tick {:.3} ms ({} ticks, {:.1} spawned/tick)",
            median_ms(&runs, |r| r.spawn),
            median_ms(&runs, |r| r.tick),
            ticks,
            warmup.spawned as f64 / ticks.max(1) as f64
        );
    }
}
