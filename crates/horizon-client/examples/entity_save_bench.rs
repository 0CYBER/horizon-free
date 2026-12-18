#![forbid(unsafe_code)]
//! Deterministic entity NBT encode/decode bench for the save/load perf swarm:
//!
//!     cargo run --profile fast -p horizon-client-lib --example entity_save_bench -- [--small] [--json] [--seed N] [--entities N] [--rounds N]
//!
//! Fixtures are fixed-seed synthetic mobs (cow, pig, zombie, wolf, chicken,
//! creeper), item entities and projectiles (arrow, snowball). Encode runs the
//! production `mob_to_nbt` / `item_entity_to_nbt` / `arrow_to_nbt` /
//! `throwable_to_nbt`; decode runs the production `mob_from_nbt`
//! (`mob_from_nbt_at`), `item_entity_from_nbt`, `arrow_from_nbt` and
//! `throwable_from_nbt`. Half the mob encodes overlay a loaded raw compound,
//! as `persist` does on an autosave.
//!
//! Oracle: every fixture is encoded [`HASH_REPEATS`] times untimed and the
//! NBT bytes hashed (must be identical), then decoded and re-encoded; the
//! re-encoded bytes must equal the first encoding byte for byte ("identical
//! reloaded state"), or the bench exits non-zero. `--json` prints one JSON
//! document whose top-level `ns_per_entity` (encode + decode) is the primary
//! metric, alongside per-phase medians and the output hash. `--small` (80
//! entities, 1 round) is sized for valgrind/callgrind: set
//! `HORIZON_BENCH_WALLCLOCK=1` there so `thread_cpu` is never called (its
//! vDSO clock segfaults under valgrind 3.22); under callgrind the timed
//! phases still run, but instruction counts are the evidence. Where
//! `thread_cpu` returns `None` (Windows ARM64) the bench falls back to wall
//! time automatically instead of reporting zero.
extern crate horizon_client_lib as horizon_client;

use horizon_client::{
    entity_nbt,
    mobs::{Anim, Brain, Flags, Mob, MobType, Part, Species, StoredEffect},
    spans::thread_cpu,
};
use horizon_core::{geometry::Vec3, nbt::Tag};
use std::{collections::HashMap, hint::black_box, sync::Arc, time::Instant};

type Error = Box<dyn std::error::Error>;

const DEFAULT_SEED: u64 = 0xC0FF_EE02;
const HASH_REPEATS: usize = 3;

/// Small deterministic PRNG (splitmix64): fixtures depend only on `--seed`.
struct Lcg(u64);
impl Lcg {
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next_u64() % n
    }
    /// Uniform in [lo, hi).
    fn range(&mut self, lo: f64, hi: f64) -> f64 {
        lo + (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64 * (hi - lo)
    }
}

/// One synthetic mob type; the model is an empty root part, as in the probes.
fn kind(id: &str, species: Species, max_health: f32) -> Arc<MobType> {
    Arc::new(MobType {
        shadow: None,
        id: id.into(),
        species,
        width: 0.9,
        height: 1.4,
        eye_height: 1.3,
        category: "creature".into(),
        max_health,
        speed: 0.25,
        flying_speed: 0.4,
        attack_damage: 3.0,
        attack_knockback: 0.0,
        follow_range: 16.0,
        step_height: 0.6,
        armor: 0.0,
        armor_toughness: 0.0,
        knockback_resistance: 0.0,
        jump_strength: 0.42,
        spawn_reinforcements: 0.0,
        attributes: Arc::default(),
        item_stack_limits: Arc::default(),
        attribute_bounds: Default::default(),
        gravity: 0.08,
        safe_fall_distance: 3.0,
        fall_damage_multiplier: 1.0,
        water_efficiency: 0.0,
        water_slowdown: 0.8,
        air_speed: 0.02,
        baby_scale: 0.5,
        head_rot_speed: 10.0,
        max_head_x_rot: 40.0,
        max_head_y_rot: 75.0,
        ambient_interval: 120,
        flags: Flags::default(),
        model: Arc::new(Part {
            name: "root".into(),
            pose: [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
            polygons: Vec::new(),
            children: Vec::new(),
        }),
        layers: Default::default(),
        texture: String::new(),
        brain: Brain::Passive,
        anim: Anim::Quadruped,
        sounds: [""; 3],
        sound_overrides: Default::default(),
        food: Arc::default(),
        tempt: Arc::default(),
        passenger_attachments: Vec::new(),
    })
}

/// FNV-1a digest over lengths and bytes: deterministic across runs/processes.
struct Digest(u64);
impl Digest {
    fn new() -> Self {
        Self(0xCBF2_9CE4_8422_2325)
    }
    fn bytes(&mut self, b: &[u8]) {
        for &x in b {
            self.0 ^= u64::from(x);
            self.0 = self.0.wrapping_mul(0x0000_0100_0000_01B3);
        }
    }
    fn len_prefixed(&mut self, b: &[u8]) {
        self.bytes(&(b.len() as u64).to_le_bytes());
        self.bytes(b);
    }
    fn hex(&self) -> String {
        format!("{:016x}", self.0)
    }
}

/// The entity kinds on the timed paths, one fixture each shape.
enum Fixture {
    Mob {
        mob: Mob,
        uuid: [i32; 4],
        raw: Option<Tag>,
    },
    Item {
        item: horizon_client::entities::ItemEntity,
        uuid: [i32; 4],
        raw: Option<Tag>,
    },
    Arrow {
        projectile: horizon_client::projectiles::Projectile,
        uuid: [i32; 4],
        raw: Option<Tag>,
    },
    Throwable {
        projectile: horizon_client::projectiles::Projectile,
        uuid: [i32; 4],
        raw: Option<Tag>,
    },
}

fn encode(f: &Fixture) -> Tag {
    match f {
        Fixture::Mob { mob, uuid, raw } => {
            entity_nbt::mob_to_nbt(mob, *uuid, raw.as_ref(), None, |id| {
                Some([id as i32, 7, 8, 9])
            })
        }
        Fixture::Item { item, uuid, raw } => {
            entity_nbt::item_entity_to_nbt(item, *uuid, raw.as_ref())
        }
        Fixture::Arrow {
            projectile,
            uuid,
            raw,
        } => entity_nbt::arrow_to_nbt(projectile, *uuid, None, None, raw.as_ref())
            .expect("arrow fixture"),
        Fixture::Throwable {
            projectile,
            uuid,
            raw,
        } => entity_nbt::throwable_to_nbt(projectile, *uuid, None, raw.as_ref())
            .expect("throwable fixture"),
    }
}

/// Pure production decode of one encoded fixture (the timed decode path).
fn decode_only(f: &Fixture, tag: &Tag, types: &HashMap<String, Arc<MobType>>, id: u32) {
    match f {
        Fixture::Mob { .. } => {
            drop(entity_nbt::mob_from_nbt(tag, types, id, None).expect("mob fixture loads"))
        }
        Fixture::Item { .. } => {
            drop(entity_nbt::item_entity_from_nbt(tag, id, 0.0).expect("item fixture loads"))
        }
        Fixture::Arrow { .. } => {
            drop(entity_nbt::arrow_from_nbt(tag, None, |_| None).expect("arrow fixture loads"))
        }
        Fixture::Throwable { .. } => {
            drop(entity_nbt::throwable_from_nbt(tag, None).expect("throwable fixture loads"))
        }
    }
}

fn decode(f: &Fixture, tag: &Tag, types: &HashMap<String, Arc<MobType>>, id: u32) -> Tag {
    // Decode with the production reader, then re-encode the decoded entity
    // over the tag it was decoded from: the fixed point a reload + autosave
    // must reach. Returns the re-encoded tag for the byte comparison.
    match f {
        Fixture::Mob { uuid, .. } => {
            let mob = entity_nbt::mob_from_nbt(tag, types, id, None).expect("mob fixture loads");
            entity_nbt::mob_to_nbt(&mob, *uuid, Some(tag), None, |other| {
                Some([other as i32, 7, 8, 9])
            })
        }
        Fixture::Item { uuid, .. } => {
            let item = entity_nbt::item_entity_from_nbt(tag, id, 0.0).expect("item fixture loads");
            entity_nbt::item_entity_to_nbt(&item, *uuid, Some(tag))
        }
        Fixture::Arrow { uuid, .. } => {
            let (projectile, in_block) =
                entity_nbt::arrow_from_nbt(tag, None, |_| None).expect("arrow fixture loads");
            entity_nbt::arrow_to_nbt(&projectile, *uuid, None, in_block, Some(tag))
                .expect("arrow fixture re-encodes")
        }
        Fixture::Throwable { uuid, .. } => {
            let projectile =
                entity_nbt::throwable_from_nbt(tag, None).expect("throwable fixture loads");
            entity_nbt::throwable_to_nbt(&projectile, *uuid, None, Some(tag))
                .expect("throwable fixture re-encodes")
        }
    }
}

fn mob_fixtures(rng: &mut Lcg, count: usize) -> (Vec<Fixture>, HashMap<String, Arc<MobType>>) {
    let kinds: [Arc<MobType>; 6] = [
        kind("minecraft:cow", Species::Cow, 10.0),
        kind("minecraft:pig", Species::Pig, 10.0),
        kind("minecraft:zombie", Species::Zombie, 20.0),
        kind("minecraft:wolf", Species::Wolf, 8.0),
        kind("minecraft:chicken", Species::Chicken, 4.0),
        kind("minecraft:creeper", Species::Creeper, 20.0),
    ];
    let types: HashMap<String, Arc<MobType>> = kinds
        .iter()
        .map(|k| (k.id.clone(), Arc::clone(k)))
        .collect();
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let k = &kinds[i % kinds.len()];
        let id = (i + 1) as u32;
        let pos = Vec3::new(
            rng.range(-300.0, 300.0),
            rng.range(0.0, 120.0),
            rng.range(-300.0, 300.0),
        );
        let mut mob = Mob::new(id, Arc::clone(k), pos, rng.range(-180.0, 180.0) as f32);
        mob.velocity = Vec3::new(
            rng.range(-0.5, 0.5),
            rng.range(-0.2, 0.2),
            rng.range(-0.5, 0.5),
        );
        mob.head_pitch = rng.range(-45.0, 45.0) as f32;
        mob.on_ground = rng.below(4) == 0;
        mob.health = rng.range(1.0, f64::from(k.max_health)) as f32;
        mob.fall_distance = rng.range(0.0, 4.0);
        mob.fire_ticks = rng.below(40) as i32;
        mob.air = (rng.below(300) + 1) as i32;
        mob.silent = rng.below(8) == 0;
        mob.no_gravity = rng.below(8) == 0;
        mob.glowing = rng.below(8) == 0;
        mob.persistent = rng.below(2) == 0;
        mob.extra.age = rng.below(4000) as i32 - 2000;
        mob.extra.age_locked = rng.below(4) == 0;
        if k.species == Species::Wolf {
            mob.extra.owner = Some([11, 22, 33, 44]);
            mob.extra.sitting = rng.below(2) == 0;
            mob.extra.color = rng.below(15) as u8;
            // A neutral mob angry at the player: its save writes the
            // player's UUID through `who_uuid`.
            if rng.below(2) == 0 {
                mob.extra.angry_at = Some(horizon_client::mobs::Who::Player);
                mob.extra.anger_end = (rng.below(1_000_000) + 1) as i64;
            }
        }
        if k.species == Species::Chicken {
            mob.extra.egg_time = rng.below(6000) as i32;
        }
        if k.species == Species::Creeper {
            mob.extra.explosion_radius = rng.below(4) as i8 + 1;
            mob.extra.charged = rng.below(4) == 0;
            mob.max_swell = (rng.below(30) + 20) as i32;
        }
        if rng.below(3) == 0 {
            mob.extra.effects.push(StoredEffect::new(
                "minecraft:speed",
                (rng.below(1000) + 1) as i32,
                rng.below(2) as i32,
            ));
        }
        let uuid = [
            (id as i32).wrapping_mul(0x101),
            -7,
            rng.below(1000) as i32,
            99,
        ];
        // Half the fixtures overlay a loaded raw compound holding unmodelled
        // keys, as a reloaded entity's autosave does.
        let raw = if i % 2 == 0 {
            Some(Tag::compound([
                ("CustomData", Tag::compound([("bench", Tag::Int(i as i32))])),
                ("FallDistance", Tag::Float(2.5f32.to_bits())),
                ("attributes", Tag::List(vec![])),
            ]))
            .map(|mut t| {
                if let Tag::Compound(map) = &mut t {
                    map.insert("Variant".into(), Tag::Int(1));
                }
                t
            })
        } else {
            None
        };
        out.push(Fixture::Mob { mob, uuid, raw });
    }
    (out, types)
}

fn parse_snbt(s: &str) -> Tag {
    horizon_core::nbt::parse_snbt(s)
        .expect("fixture SNBT parses")
        .0
}

fn item_projectile_fixtures(rng: &mut Lcg, items: usize, projectiles: usize) -> Vec<Fixture> {
    let mut out = Vec::with_capacity(items + projectiles);
    for i in 0..items {
        let x = rng.range(-100.0, 100.0);
        let y = rng.range(0.0, 80.0);
        let z = rng.range(-100.0, 100.0);
        let count = rng.below(64) + 1;
        let raw = parse_snbt(&format!(
            "{{id:\"minecraft:item\",Pos:[{x}d,{y}d,{z}d],Motion:[0.1d,0.2d,-0.3d],Rotation:[{x}f,0f],OnGround:1b,Age:{}s,PickupDelay:{}s,Item:{{id:\"minecraft:diamond\",count:{count}}}}}",
            rng.below(5000),
            rng.below(20)
        ));
        let item = entity_nbt::item_entity_from_nbt(&raw, (i + 1) as u32, 0.0)
            .expect("item fixture loads");
        out.push(Fixture::Item {
            item,
            uuid: [1000 + i as i32, 2, 3, 4],
            raw: None,
        });
    }
    for i in 0..projectiles {
        let x = rng.range(-100.0, 100.0);
        let y = rng.range(10.0, 80.0);
        let z = rng.range(-100.0, 100.0);
        if i % 2 == 0 {
            let raw = parse_snbt(&format!(
                "{{id:\"minecraft:arrow\",Pos:[{x}d,{y}d,{z}d],Motion:[0.5d,0.1d,-0.2d],Rotation:[10f,-20f],life:{}s,pickup:1b,damage:2.0d,item:{{id:\"minecraft:arrow\",count:1}}}}",
                rng.below(100)
            ));
            let (projectile, _) =
                entity_nbt::arrow_from_nbt(&raw, None, |_| None).expect("arrow fixture loads");
            out.push(Fixture::Arrow {
                projectile,
                uuid: [2000 + i as i32, 2, 3, 4],
                raw: None,
            });
        } else {
            let raw = parse_snbt(&format!(
                "{{id:\"minecraft:snowball\",Pos:[{x}d,{y}d,{z}d],Motion:[0.3d,-0.1d,0.4d],Rotation:[0f,90f],Item:{{id:\"minecraft:snowball\",count:1}}}}"
            ));
            let projectile =
                entity_nbt::throwable_from_nbt(&raw, None).expect("throwable fixture loads");
            out.push(Fixture::Throwable {
                projectile,
                uuid: [3000 + i as i32, 2, 3, 4],
                raw: None,
            });
        }
    }
    out
}

/// This thread's CPU (or wall, under `HORIZON_BENCH_WALLCLOCK=1`, or where
/// `thread_cpu` is unavailable — Windows ARM64, where it always returns
/// `None`) ns per item.
fn cpu_ns_per<T, U>(items: &[T], mut f: impl FnMut(&T) -> U) -> f64 {
    static WALLCLOCK: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let wallclock =
        *WALLCLOCK.get_or_init(|| std::env::var_os("HORIZON_BENCH_WALLCLOCK").is_some());
    let wall_start = Instant::now();
    let start = if wallclock { None } else { thread_cpu() };
    items.iter().for_each(|i| drop(black_box(f(i))));
    let elapsed = if wallclock {
        wall_start.elapsed()
    } else {
        match (start, thread_cpu()) {
            (Some(a), Some(b)) => b.saturating_sub(a),
            _ => wall_start.elapsed(),
        }
    };
    elapsed.as_secs_f64() * 1e9 / items.len().max(1) as f64
}

fn stats(samples: &[f64]) -> (f64, f64, f64) {
    let mut sorted = samples.to_vec();
    sorted.sort_by(f64::total_cmp);
    let mid = sorted.len() / 2;
    (sorted[mid], sorted[0], sorted[sorted.len() - 1])
}

fn flag<T: std::str::FromStr>(args: &[String], name: &str) -> Result<Option<T>, Error> {
    let Some(i) = args.iter().position(|a| a == name) else {
        return Ok(None);
    };
    match args
        .get(i + 1)
        .filter(|v| !v.starts_with("--"))
        .map(|v| v.parse())
    {
        Some(Ok(value)) => Ok(Some(value)),
        _ => Err(format!("{name} needs a valid value").into()),
    }
}

fn main() -> Result<(), Error> {
    let args: Vec<String> = std::env::args().collect();
    let small = args.iter().any(|a| a == "--small");
    let json = args.iter().any(|a| a == "--json");
    let seed: u64 = flag(&args, "--seed")?.unwrap_or(DEFAULT_SEED);
    let entities: usize = flag(&args, "--entities")?.unwrap_or(if small { 64 } else { 8192 });
    let rounds: usize = flag(&args, "--rounds")?.unwrap_or(if small { 1 } else { 5 });
    if rounds == 0 || entities == 0 {
        return Err("--entities and --rounds must be at least 1".into());
    }
    let items = (entities / 8).max(1);
    let projectiles = (entities / 8).max(1);

    let mut rng = Lcg(seed);
    let (mut fixtures, types) = mob_fixtures(&mut rng, entities);
    fixtures.extend(item_projectile_fixtures(&mut rng, items, projectiles));
    let total = fixtures.len();

    // Untimed oracle: encoded bytes are stable across repeats, and a
    // decode + re-encode reproduces them byte for byte.
    let limits = horizon_core::nbt::Limits::default();
    let bytes_of = |tag: &Tag| {
        let mut out = Vec::new();
        horizon_core::nbt::write_network_into(tag, limits, &mut out).unwrap();
        out
    };
    let mut digest = Digest::new();
    let mut encoded_tags: Vec<Tag> = Vec::with_capacity(total);
    for (i, f) in fixtures.iter().enumerate() {
        let first = encode(f);
        let first_bytes = bytes_of(&first);
        for _ in 1..HASH_REPEATS {
            let again = encode(f);
            if bytes_of(&again) != first_bytes {
                return Err(format!("fixture {i}: encode is not deterministic").into());
            }
        }
        let reencoded = decode(f, &first, &types, (i + 1) as u32);
        if bytes_of(&reencoded) != first_bytes {
            return Err(format!("fixture {i}: decode + re-encode is not byte-identical").into());
        }
        digest.len_prefixed(&first_bytes);
        encoded_tags.push(first);
    }
    let output_hash = digest.hex();

    // Paired index lists: encode takes the fixture, decode takes (fixture, tag).
    let pairs: Vec<(usize, Tag)> = encoded_tags.into_iter().enumerate().collect();
    let mut encode_samples = Vec::with_capacity(rounds);
    let mut decode_samples = Vec::with_capacity(rounds);
    for _ in 0..rounds {
        encode_samples.push(cpu_ns_per(&fixtures, encode));
        decode_samples.push(cpu_ns_per(&pairs, |(i, tag)| {
            decode_only(&fixtures[*i], tag, &types, (*i + 1) as u32)
        }));
    }
    let (enc_med, enc_min, enc_max) = stats(&encode_samples);
    let (dec_med, dec_min, dec_max) = stats(&decode_samples);
    let total_med = enc_med + dec_med;

    if json {
        println!(
            "{{\"bench\":\"entity_save_bench\",\"seed\":{seed},\"small\":{small},\"entities\":{total},\"rounds\":{rounds},\"hash_repeats\":{HASH_REPEATS},\"output_hash\":\"{output_hash}\",\"ns_per_entity\":{total_med:.1},\"encode_ns_per_entity\":{{\"median\":{enc_med:.1},\"min\":{enc_min:.1},\"max\":{enc_max:.1}}},\"decode_ns_per_entity\":{{\"median\":{dec_med:.1},\"min\":{dec_min:.1},\"max\":{dec_max:.1}}}}}"
        );
    } else {
        println!(
            "{total} entities ({entities} mobs, {items} items, {projectiles} projectiles), {rounds} rounds, seed {seed:#x}"
        );
        println!("encode  {enc_med:.0} ns/entity [{enc_min:.0}–{enc_max:.0}]");
        println!("decode  {dec_med:.0} ns/entity [{dec_min:.0}–{dec_max:.0}]");
        println!("total   {total_med:.0} ns/entity");
        println!(
            "output_hash {output_hash} ({HASH_REPEATS} repeats identical, decode+re-encode byte-identical)"
        );
    }
    Ok(())
}
