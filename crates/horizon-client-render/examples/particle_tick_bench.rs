//! Deterministic particle collision/tick benchmark over synthetic terrain
//! (no prepared `.local/` assets needed, so it runs anywhere `cargo` does).
//!
//! Each repeat builds a fresh `ParticleEngine` with fixed seeds, spawns a
//! per-tick mix that keeps colliding with terrain in a stone world (block
//! crumbs raining onto a floor and stairs, slowly falling dust settling on
//! the floor, smoke rising to a ceiling, crits and poofs flying into walls,
//! splashes and dust skittering across the floor) and ticks it for a fixed
//! number of ticks. Spawn and tick are timed separately; the final live
//! state is FNV-1a hashed over every particle's fields (including the roll
//! its snapshot quad reports) and compared across repeats: a mismatch exits
//! non-zero, so the printed hash is an oracle comparing two builds
//! bit-for-bit.
//!
//! Run with:
//! `cargo run --profile fast -p horizon-client-render --example particle_tick_bench`
//! Flags: `--json`, `--repeats N` (measured repeats, after one warmup),
//! `--ticks N`, `--small` (short run sized for valgrind callgrind `Ir`).
use horizon_client_render::{
    blocks::{BlockFacts, Fluid, RenderShape, Sounds, StateFacts},
    chunk::Chunk,
    particles::{ParticleEngine, ParticleLevel, ParticleOptions, ParticleType},
    resource_source::ResourceSource,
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
    sync::Arc,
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

fn state_facts(name: &str, full_collision: bool) -> StateFacts {
    StateFacts {
        name: Arc::from(name),
        emission: 0,
        dynamic_light: false,
        dampening: 0,
        skylight_down: true,
        shape_occlusion: false,
        can_occlude: false,
        solid_render: false,
        hardness: 0.3,
        requires_tool: false,
        replaceable: false,
        random_ticks: false,
        block_entity: false,
        render_shape: RenderShape::Model,
        destroy_overlay: true,
        full_collision,
        friction: 0.6,
        explosion_resistance: 0.3,
        item: Arc::from(name),
        pick_item: Arc::from(name),
        sounds: Sounds {
            volume: 1.0,
            pitch: 1.0,
            break_sound: Arc::from(""),
            step: Arc::from(""),
            place: Arc::from(""),
            hit: Arc::from(""),
            fall: Arc::from(""),
        },
        fluid: Fluid::None,
        fluid_level: 0,
        fluid_falling: false,
        waterlogged: false,
        random_offset: false,
        outline_offset: false,
        spawn_terrain_particles: true,
        legacy_solid: false,
        sturdy_full: 0,
        classes: [Arc::from("Block")].into_iter().collect(),
        outline: Arc::from([]),
        outline_edges: Arc::from([]),
        map_color: 0,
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
    vec![
        // Block crumbs rain onto the floor and the stair steps.
        Emitter {
            options: ParticleOptions::block(
                ParticleType::Block,
                "particle/stone".to_owned(),
                0x808080,
            ),
            per_tick: 40,
            centre: [0.5, 72.5, 0.5],
            spread: [10.0, 1.5, 10.0],
            speed: 0.2,
        },
        // Slowly falling dust, much of it settling onto the floor.
        Emitter {
            options: ParticleOptions::block(
                ParticleType::FallingDust,
                "particle/sand".to_owned(),
                0xc2b280,
            ),
            per_tick: 24,
            centre: [-4.5, 70.5, -4.5],
            spread: [6.0, 2.0, 6.0],
            speed: 0.05,
        },
        // Smoke rises from the floor toward the ceiling slab.
        simple(
            ParticleType::Smoke,
            16,
            [-6.5, 65.5, 6.5],
            [4.0, 0.5, 4.0],
            0.05,
        ),
        // Crits fly sideways into the east wall.
        simple(
            ParticleType::Crit,
            12,
            [4.5, 66.5, 0.5],
            [1.0, 2.0, 6.0],
            0.35,
        ),
        // Poofs burst toward the north wall.
        simple(
            ParticleType::Poof,
            12,
            [0.5, 66.5, -4.5],
            [6.0, 2.0, 1.0],
            0.35,
        ),
        // Splashes arc and land on the floor.
        simple(
            ParticleType::Splash,
            8,
            [6.5, 67.5, 6.5],
            [3.0, 1.0, 3.0],
            0.2,
        ),
        // Dust skitters low over the floor.
        Emitter {
            options: ParticleOptions::dust([0.9, 0.3, 0.2], 1.0),
            per_tick: 8,
            centre: [0.5, 64.5, 0.5],
            spread: [8.0, 0.5, 8.0],
            speed: 0.15,
        },
    ]
}

/// The synthetic stone terrain: a floor at y=63 (top at 64), an east wall at
/// x=10 and a north wall at z=-10 rising from it, stair steps climbing west
/// of origin, and a ceiling slab at y=75 over the south-west. Runs `f` over
/// its level.
fn with_terrain_level<R>(f: impl FnOnce(&ParticleLevel) -> R) -> R {
    let states = || {
        Tag::List(vec![
            Tag::String("minecraft:air".into()),
            Tag::String("minecraft:stone".into()),
        ])
    };
    let registry = BlockRegistry::from_nbt(&Tag::compound([
        ("DataVersion", Tag::Int(DATA_VERSION)),
        ("states", states()),
        (
            "defaults",
            Tag::compound([
                ("minecraft:air", Tag::Int(0)),
                ("minecraft:stone", Tag::Int(1)),
            ]),
        ),
    ]))
    .unwrap();
    // The canonical full-block shape (canonical identity 2: the unit cube).
    let unit = Tag::LongArray(vec![0i64, 1.0f64.to_bits() as i64]);
    let block_shape = Tag::compound([
        ("canonical", Tag::Byte(2)),
        ("x", unit.clone()),
        ("y", unit.clone()),
        ("z", unit),
        ("occupied", Tag::ByteArray(vec![1u8])),
        ("cube_axes", Tag::Byte(7)),
        ("discrete_min", Tag::IntArray(vec![0, 0, 0])),
        ("discrete_max", Tag::IntArray(vec![1, 1, 1])),
        ("cube", Tag::Byte(1)),
    ]);
    let cached = CachedCollisionRegistry::from_nbt(
        &Tag::compound([
            ("DataVersion", Tag::Int(DATA_VERSION)),
            ("states", states()),
            ("shapes", Tag::List(vec![block_shape])),
            ("cached_shapes", Tag::IntArray(vec![-1, 0])),
        ]),
        &registry,
    )
    .unwrap();
    let collision = BlockCollisionRegistry::new(Arc::new(cached)).unwrap();
    let facts = BlockFacts {
        states: vec![
            state_facts("minecraft:air", false),
            state_facts("minecraft:stone", true),
        ]
        .into(),
        air: BlockStateId(0),
        woods: HashMap::new(),
        sign_texts: HashMap::new(),
        experience: Default::default(),
        contacts: Default::default(),
    };
    let stone = BlockStateId(1);
    let mut world = World::new(BlockStateId(0), 0);
    for cz in -1..=1 {
        for cx in -1..=1 {
            world
                .chunks
                .insert((cx, cz), Arc::new(Chunk::empty(cx, cz)));
        }
    }
    // Floor.
    for z in -16..16 {
        for x in -16..16 {
            world.set(x, 63, z, stone).unwrap();
        }
    }
    // East and north walls.
    for y in 64..74 {
        for z in -16..16 {
            world.set(10, y, z, stone).unwrap();
        }
        for x in -16..16 {
            world.set(x, y, -10, stone).unwrap();
        }
    }
    // Stair steps climbing to the west.
    for (i, x) in (-13..-9).enumerate() {
        for z in -4..4 {
            for y in 64..64 + i as i32 + 1 {
                world.set(x, y, z, stone).unwrap();
            }
        }
    }
    // Ceiling slab over the south-west (smoke rises into it).
    for z in 0..16 {
        for x in -16..0 {
            world.set(x, 75, z, stone).unwrap();
        }
    }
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
    spawned: u64,
}

fn run_once(level: &ParticleLevel, emitters: &[Emitter], ticks: u32) -> Run {
    let mut engine = ParticleEngine::new(
        &ResourceSource::indexed(Default::default()),
        &HashMap::new(),
        &HashSet::new(),
    );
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
    Run {
        spawn,
        tick,
        hash,
        alive: engine.len(),
        peak_alive,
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
    let (warmup, runs): (Run, Vec<Run>) = with_terrain_level(|level| {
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
                "{{\"spawn_ms\":{:.3},\"tick_ms\":{:.3},\"alive\":{},\"peak_alive\":{},\"spawned\":{}}}",
                ms(r.spawn),
                ms(r.tick),
                r.alive,
                r.peak_alive,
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
            "particle_tick_bench ticks={ticks} per_tick_spawn={} hash={:#018x}",
            emitters.iter().map(|e| e.per_tick).sum::<u32>(),
            warmup.hash
        );
        for (i, r) in runs.iter().enumerate() {
            println!(
                "repeat {i}: spawn {:8.3} ms, tick {:8.3} ms, alive {}, peak {}",
                ms(r.spawn),
                ms(r.tick),
                r.alive,
                r.peak_alive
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
