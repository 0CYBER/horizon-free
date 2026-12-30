//! Deterministic pathfinding + AI goals + brain-sensor microbenchmark.
//! No window, no sockets, no `Game`: seeded mobs tick through the real
//! per-mob tick (`mobs::ai::tick`, which runs base tick incl. suffocation,
//! goal selectors, brain sensors, `nav_tick`, move control and travel) over
//! a fixed fixture world, plus isolated probes of the real sub-paths.
//!
//! Fixture: a flat floor, a wall with a gap, a lava strip and fire patch
//! (hazard malus), a water pool, a wall with a 1-high (suffocating) and a
//! 2-high tunnel gap, a solid alcove suffocating a few mobs, and a village
//! corner with bed-head / composter / bell POIs for villager brains.
//!
//! Phases (each repeat resets the mobs from the same seeded placements, so
//! every phase must end with the same state hash; exit 2 on mismatch):
//! - `tick_total`: integrated `ai::tick` for every mob (the headline).
//! - `sensors`: `villager_brain::tick` (+ `animal_brain` for axolotls):
//!   the nine sensor scans, POI acquisition and brain behaviours.
//! - `goals`: both `GoalSelector`s of the goal-driven mobs, taken out and
//!   ticked exactly as `server_ai_step` ticks them.
//! - `navigation`: `Mob::nav_tick` for walk mobs given an east/west target
//!   (path following, recomputation when the path needs it).
//! - `move`: `Mob::nav_tick` (feeds the move control, as in
//!   `server_ai_step`) + `Mob::move_control_tick` + `Mob::travel`
//!   (physics/collision).
//! - `pathfind`: `Finder::find` probes (wall gap, lava detour, fire
//!   neighbours, 1-high vs 2-high tunnel, swim, fly-over-wall, long route).
//!
//! Setup (world, mob creation, first path) is always outside the timed
//! region. `--small` shrinks ticks/mobs/queries for callgrind.
//!
//! Build/run (declared as an example of `horizon-client-lib`, like the
//! other headless examples in this directory):
//! ```sh
//! cargo build --locked --release -p horizon-client-lib --example path_ai_bench
//! ./target/release/examples/path_ai_bench --resources .local/horizon-client/26.3 --json --repeats 7
//! ./target/release/examples/path_ai_bench --small --json --repeats 1   # callgrind-sized
//! ```
extern crate horizon_client_lib as horizon_client;

use horizon_client::{
    assets::Assets,
    biome::Biomes,
    blocks::BlockFacts,
    chunk::Chunk,
    collisions,
    health::TestLevel,
    items::Items,
    mobs::{
        Mob, MobWorld, PlayerView, Species,
        goals::Cx,
        path::{Evaluator, Finder, PATH_TYPES, PathMob},
    },
    motion::MotionResources,
    world::World,
};
use horizon_core::{
    geometry::{Aabb, Vec3},
    random::{EntityRandom, LegacyRandom},
};
use horizon_world::registry::BlockStateId;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    hash::{DefaultHasher, Hash, Hasher},
    hint::black_box,
    path::{Path, PathBuf},
    sync::Arc,
    time::Instant,
};

// ---------- fixture ----------

struct Lcg(u64);
impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0 >> 33
    }
    fn place(&mut self, lo: i32, span: u64) -> f64 {
        f64::from(lo) + (self.next() % span) as f64 + 0.5
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Zone {
    West,
    Village,
    East,
    Pool,
    Suffocate,
}

struct Placement {
    id: &'static str,
    zone: Zone,
    position: Vec3,
    yaw: f32,
}

/// (kind, share of 180, zone). Villagers cluster on the POIs, axolotls in
/// the pool, four chickens under a stone head-cell (suffocation).
const MIX: [(&str, usize, Zone); 11] = [
    ("minecraft:zombie", 30, Zone::West),
    ("minecraft:skeleton", 18, Zone::West),
    ("minecraft:spider", 14, Zone::West),
    ("minecraft:cow", 20, Zone::West),
    ("minecraft:sheep", 18, Zone::West),
    ("minecraft:pig", 18, Zone::West),
    ("minecraft:chicken", 16, Zone::West),
    ("minecraft:zombie", 12, Zone::East),
    ("minecraft:villager", 26, Zone::Village),
    ("minecraft:axolotl", 8, Zone::Pool),
    ("minecraft:chicken", 4, Zone::Suffocate),
];
const MIX_TOTAL: usize = 184;
/// Below this the scaling cannot honor both one mob per group and the
/// four suffocating chickens, so the requested total would not be the
/// fixture size (see the exact-total check in `main`).
const MIN_MOBS: usize = 14;

fn placements(seed: i64, mobs: usize) -> Vec<Placement> {
    let mut rng = Lcg((seed as u64) ^ 0x7061_7468_4169_4242);
    let mut out = Vec::with_capacity(mobs);
    // The first kind takes the scaling remainder, so the total is exact
    // (the suffocating four are never scaled away).
    let scaled: usize = MIX
        .iter()
        .map(|&(_, share, zone)| {
            (share * mobs / MIX_TOTAL).max(if zone == Zone::Suffocate { 4 } else { 1 })
        })
        .sum();
    for (index, (kind, share, zone)) in MIX.iter().enumerate() {
        let base = (share * mobs / MIX_TOTAL).max(if *zone == Zone::Suffocate { 4 } else { 1 });
        let count = if index == 0 {
            base.saturating_add(mobs.saturating_sub(scaled))
                .saturating_sub(scaled.saturating_sub(mobs))
        } else {
            base
        };
        let (kind, zone) = (*kind, *zone);
        for i in 0..count {
            let yaw = ((rng.next() % 360) as f32).to_radians();
            let position = match zone {
                Zone::West => Vec3::new(rng.place(-34, 37), 64.0, rng.place(-20, 41)),
                Zone::East => Vec3::new(rng.place(12, 7), 64.0, rng.place(-18, 37)),
                Zone::Village => Vec3::new(rng.place(-20, 15), 64.5, rng.place(-10, 21)),
                Zone::Pool => Vec3::new(rng.place(31, 7), 64.0, rng.place(-17, 11)),
                Zone::Suffocate => Vec3::new(44.5 + (i % 4) as f64, 64.0, 18.5),
            };
            out.push(Placement {
                id: kind,
                zone,
                position,
                yaw,
            });
        }
    }
    out
}

fn state(registry: &horizon_world::registry::BlockRegistry, name: &str) -> BlockStateId {
    registry
        .default_state(name)
        .unwrap_or_else(|| panic!("no block state {name}"))
}

/// A state of `name` with property `key=value` (a bed's `part=head` is its
/// POI), else the default state.
fn state_with(
    registry: &horizon_world::registry::BlockRegistry,
    name: &str,
    key: &str,
    value: &str,
) -> BlockStateId {
    for i in 0..registry.len() {
        let id = BlockStateId(i as u32);
        if let Some(s) = registry.state(id)
            && s.name == name
            && s.properties.get(key).is_some_and(|v| v == value)
        {
            return id;
        }
    }
    state(registry, name)
}

fn build_world(registry: &horizon_world::registry::BlockRegistry, seed_i64: i64) -> World {
    let air = registry.default_state("minecraft:air").unwrap();
    let mut world = World::new(air, seed_i64);
    for cx in -4..=6 {
        for cz in -3..=3 {
            let mut chunk = Chunk::empty(cx, cz);
            chunk.lit = true;
            world.chunks.insert((cx, cz), Arc::new(chunk));
        }
    }
    let stone = state(registry, "minecraft:stone");
    let grass = state(registry, "minecraft:grass_block");
    let dirt = state(registry, "minecraft:dirt");
    let set = |world: &mut World, x: i32, y: i32, z: i32, s: BlockStateId| {
        world
            .set(x, y, z, s)
            .unwrap_or_else(|e| panic!("set {x} {y} {z}: {e:?}"))
    };
    // Floor y=63 (standing surface y=64), grass west, dirt elsewhere.
    for x in -40..=56 {
        for z in -24..=24 {
            let s = if x < 2 {
                grass
            } else if (30..=38).contains(&x) && (-18..=-6).contains(&z) {
                stone
            } else {
                dirt
            };
            set(&mut world, x, 63, z, s);
        }
    }
    // Wall x=8, z=-20..=20, y=64..=66, gap at z=-1..=1 (two high + feet).
    for z in -20..=20 {
        if (-1..=1).contains(&z) {
            continue;
        }
        for y in 64..=66 {
            set(&mut world, 8, y, z, stone);
        }
    }
    // Lava strip on the floor between the walls (hazard the walk finder
    // must detour around) and a fire row on the east path.
    let lava = state(registry, "minecraft:lava");
    for x in 20..=22 {
        for z in -10..=10 {
            set(&mut world, x, 64, z, lava);
        }
    }
    let fire = state(registry, "minecraft:fire");
    for z in 12..=18 {
        set(&mut world, 24, 64, z, fire);
    }
    // Pool: two deep water over the stone floor.
    let water = state(registry, "minecraft:water");
    for x in 30..=38 {
        for z in -18..=-6 {
            set(&mut world, x, 64, z, water);
            set(&mut world, x, 65, z, water);
        }
    }
    // Tunnel wall x=42 across the whole floor: 1-high gap z=10..=11 (stone
    // at y=65, so a standing mob suffocates/rejects it), 2-high z=13..=14.
    for z in -24..=24 {
        for y in 64..=66 {
            set(&mut world, 42, y, z, stone);
        }
    }
    set(&mut world, 42, 64, 13, air);
    set(&mut world, 42, 65, 13, air);
    set(&mut world, 42, 64, 14, air);
    set(&mut world, 42, 65, 14, air);
    set(&mut world, 42, 64, 10, air);
    set(&mut world, 42, 64, 11, air);
    // Suffocation alcove: a stone head-cell over each suffocating chicken.
    for i in 0..4 {
        set(&mut world, 44 + i, 65, 18, stone);
    }
    // Village POIs: bed heads in a row, one composter (farmer site, many
    // unemployed villagers compete for it), a bell (meeting point), plus a
    // few other workstations.
    let bed_head = state_with(registry, "minecraft:white_bed", "part", "head");
    for i in 0..4 {
        let x = -14 + i * 2;
        set(&mut world, x, 64, -6, bed_head);
    }
    set(
        &mut world,
        -10,
        64,
        2,
        state(registry, "minecraft:composter"),
    );
    set(&mut world, -8, 64, 2, state(registry, "minecraft:bell"));
    set(&mut world, -12, 64, 4, state(registry, "minecraft:lectern"));
    set(&mut world, -6, 64, 4, state(registry, "minecraft:barrel"));
    set(
        &mut world,
        -16,
        64,
        4,
        state(registry, "minecraft:blast_furnace"),
    );
    world
}

// ---------- loaded resources (setup, untimed) ----------

struct Resources {
    registry: &'static horizon_world::registry::BlockRegistry,
    facts: BlockFacts,
    motion: MotionResources,
    data: horizon_client::mobs::MobData,
    types: horizon_client::mobs::MobTypes,
    biomes: Biomes,
    items: Items,
    collision: Arc<horizon_world::block_collision::BlockCollisionRegistry<'static>>,
    suffocation: horizon_world::suffocation::SuffocationRegistry<'static>,
    loop_context: &'static horizon_world::native_load_context::LoopContext,
    lid_openers: HashMap<(i32, i32, i32), i32>,
    empty_stands: [(u32, horizon_client::mobs::TargetInfo); 0],
}

fn load_resources(root: &Path) -> Result<Resources, String> {
    let assets = Assets::load(root).map_err(|e| format!("assets: {e:?}"))?;
    let registry = assets.registry;
    let facts = BlockFacts::load(root, registry).map_err(|e| format!("facts: {e:?}"))?;
    let motion = MotionResources::load(root, &assets).map_err(|e| format!("motion: {e:?}"))?;
    let source = horizon_assets::resource_source::ResourceRoot::directory(root.to_path_buf());
    let data = horizon_client::mobs::MobData::load(&source, &facts);
    let types =
        horizon_client::mobs::MobTypes::load(root).map_err(|e| format!("mob types: {e:?}"))?;
    let biomes = Biomes::load(&source).map_err(|e| format!("biomes: {e:?}"))?;
    let defaults =
        horizon_world::item_defaults::read(root).map_err(|e| format!("item defaults: {e:?}"))?;
    let items = Items::load(
        root,
        registry,
        &facts,
        &horizon_world::loot::PackOverlay::NONE,
        &defaults,
    )
    .map_err(|e| format!("items: {e:?}"))?;
    let collision =
        Arc::new(collisions::load(root, registry).map_err(|e| format!("collisions: {e:?}"))?);
    // `load` borrows the registry for 'static (it is leaked by Assets).
    let collision: Arc<horizon_world::block_collision::BlockCollisionRegistry<'static>> = collision;
    let suffocation =
        horizon_client::mobs::suffocation::bind(collision.clone(), &motion.causes_suffocation)
            .map_err(|e| format!("suffocation bind: {e}"))?;
    let load_ctx = horizon_world::native_load_context::LoadContext::new(
        horizon_world::native_load_context::DataLoadOrigin::ServerDataLoad,
        Arc::new(horizon_world::native_load_context::LoadInputs::new(
            BTreeMap::new(),
            PathBuf::new(),
        )),
        [],
    );
    let loop_context: &'static _ = Box::leak(Box::new(
        load_ctx.loop_context(horizon_world::native_load_context::LoopSide::Server, []),
    ));
    Ok(Resources {
        registry,
        facts,
        motion,
        data,
        types,
        biomes,
        items,
        collision,
        suffocation,
        loop_context,
        lid_openers: HashMap::new(),
        empty_stands: [],
    })
}

fn player_view() -> PlayerView {
    let position = Vec3::new(16.5, 64.0, 0.5);
    PlayerView {
        position,
        bounds: Aabb::new(
            Vec3::new(position.x - 0.3, position.y, position.z - 0.3),
            Vec3::new(position.x + 0.3, position.y + 1.8, position.z + 0.3),
        ),
        eye: [position.x, position.y + 1.62, position.z],
        alive: true,
        health: 20.0,
        invulnerable: false,
        entity_invulnerable: false,
        creative: false,
        sneaking: false,
        swimming: false,
        look: [0.0; 3],
        main_hand: None,
        off_hand: None,
        head: None,
        chest: None,
        legs: None,
        feet: None,
        armor_cover: 0.0,
        mob_visibility: Vec::new(),
        invisible: false,
        spectator: false,
        hidden: false,
        on_climbable: false,
        gold_armor: false,
        hurt_by: None,
        last_hurt: None,
        team: None,
        velocity: Vec3::ZERO,
        yaw: 0.0,
        sprinting: false,
        riding: false,
        hero: false,
        knockback_resistance: 0.0,
        effects: Vec::new(),
        uuid: [7, 8, 9, 10],
        allies: Default::default(),
        remote: false,
        sleeping: false,
        sleep_timer: 0,
        passenger: false,
        riding_vehicle: None,
        vehicle: None,
    }
}

// ---------- fixture mobs / world view ----------

struct Fixture {
    mobs: Vec<Mob>,
    // Kept alive while `world_view` borrows it; rebuilt on every reset.
    others: Vec<horizon_client::mobs::Seen>,
}

fn reset_mobs(res: &Resources, placements: &[Placement], seed: i64) -> Fixture {
    let mut mobs = Vec::with_capacity(placements.len());
    for (i, p) in placements.iter().enumerate() {
        let id = (i + 1) as u32;
        let kind = Arc::new(
            res.types
                .types
                .get(p.id)
                .unwrap_or_else(|| panic!("no mob type {}", p.id))
                .clone(),
        );
        let random = EntityRandom::own(LegacyRandom::new(
            seed ^ (i64::from(id).wrapping_mul(0x9E37_79B9_7F4A_7C15u64 as i64)),
        ));
        let mut mob = Mob::with_random(id, kind, p.position, p.yaw, random);
        mob.persistent = true;
        mob.on_ground = p.zone != Zone::Pool;
        // Brain construction is setup, not sensor work: build it now so the
        // timed sensor ticks measure scans/behaviours, not allocation.
        match mob.species() {
            Species::Villager => {
                horizon_client::mobs::villager_brain::init(&mut mob, 6000, 6000, i64::from(id))
            }
            Species::Axolotl => horizon_client::mobs::animal_brain::init(&mut mob, i64::from(id)),
            _ => {}
        }
        mobs.push(mob);
    }
    let others = mobs.iter().map(|m| m.seen(None, &res.items)).collect();
    Fixture { mobs, others }
}

fn world_view<'a>(
    res: &'a Resources,
    world: &'a World,
    registry: &'a horizon_world::registry::BlockRegistry,
    player: &'a PlayerView,
    others: &'a [horizon_client::mobs::Seen],
    game_time: i64,
) -> MobWorld<'a> {
    MobWorld {
        mob_maps: horizon_client::neoforge_mob_maps::NeoForgeMobMaps::vanilla(),
        goal_host: None,
        teams: Default::default(),
        professions: horizon_client::mobs::villager::profession_table(),
        loop_context: res.loop_context,
        world,
        registry,
        facts: &res.facts,
        fluid_tables: &res.motion.fluids,
        attributes: &res.motion.attributes,
        movement: &res.motion.blocks,
        climbing: &res.motion.climbing,
        collision: &res.collision,
        suffocation: &res.suffocation,
        data: &res.data,
        player: Some(player.clone()),
        player_identity: Some(([7, 8, 9, 10], 9999)),
        player_selection: None,
        controlling_player_movement: None,
        nearest_player: Some(player.position),
        fake_despawn_distance_sqr: None,
        others,
        live_mobs: None,
        dragons: Vec::new(),
        armor_stands: &res.empty_stands,
        leash_boats: &[],
        who_lookup: None,
        foreign: None,
        others_grid: None,
        others_index: None,
        passenger_objects: &[],
        others_villagers: None,
        village: None,
        species_slots: None,
        others_solid: None,
        solid_entities: &[],
        vehicles: None,
        daylight: true,
        monsters_burn: false,
        entity_tags: None,
        game_time,
        day_time: 6000,
        raining: false,
        thundering: false,
        level: horizon_core::LevelKey::OVERWORLD,
        block_tags: &res.items.block_tags,
        landing: &res.motion.landing,
        biomes: &res.biomes,
        behaviours: None,
        block_registries: None,
        enabled_features: None,
        api_level: None,
        mob_griefing: true,
        universal_anger: false,
        pvp: false,
        mob_drops: true,
        max_entity_cramming: 24,
        difficulty: horizon_client::mobs::spawning::LocalDifficulty::new(2, 6000, 0, 0.0),
        dimension_type: horizon_world::dimension_type::DimensionFacts::overworld(),
        world_seed: 0,
        sea_level: 63,
        items: Some(&res.items),
        lid_openers: &res.lid_openers,
        mod_effects: None,
        mob_hooks: None,
        asks_animal_tame: false,
        asks_living_destroy_block: false,
        asks_baby_spawn: false,
        asks_is_ladder: false,
        border: None,
        compact_tickets: None,
        section_writer: None,
    }
}

fn is_walk_mob(m: &Mob, placements: &[Placement]) -> bool {
    !matches!(
        placements[(m.id - 1) as usize].zone,
        Zone::Village | Zone::Pool
    )
}

fn digest(mobs: &[Mob], events_len: usize) -> String {
    let mut hasher = DefaultHasher::new();
    events_len.hash(&mut hasher);
    for m in mobs {
        m.id.hash(&mut hasher);
        ((m.position.x * 1000.0).round() as i64).hash(&mut hasher);
        ((m.position.y * 1000.0).round() as i64).hash(&mut hasher);
        ((m.position.z * 1000.0).round() as i64).hash(&mut hasher);
        ((f64::from(m.yaw) * 1000.0).round() as i64).hash(&mut hasher);
        m.health.to_bits().hash(&mut hasher);
        m.age.hash(&mut hasher);
        m.fire_ticks.hash(&mut hasher);
        m.on_ground.hash(&mut hasher);
        format!("{:?}", m.ai.target).hash(&mut hasher);
        // Navigation output: the isolated navigation phase never moves the
        // mob, so positions alone would not cover the paths it computes
        // and follows. Hash the live path and the move-control target.
        m.ai.nav.target_pos.hash(&mut hasher);
        m.ai.nav.stuck.hash(&mut hasher);
        match &m.ai.nav.path {
            None => 0u8.hash(&mut hasher),
            Some(path) => {
                1u8.hash(&mut hasher);
                path.next.hash(&mut hasher);
                path.reached.hash(&mut hasher);
                path.target.hash(&mut hasher);
                for node in &path.nodes {
                    node.x.hash(&mut hasher);
                    node.y.hash(&mut hasher);
                    node.z.hash(&mut hasher);
                    format!("{:?}", node.kind).hash(&mut hasher);
                }
            }
        }
        for wanted in m.ai.mov.wanted {
            ((wanted * 1000.0).round() as i64).hash(&mut hasher);
        }
        format!("{:?}", m.ai.mov.operation).hash(&mut hasher);
        m.ai.mov.speed_modifier.to_bits().hash(&mut hasher);
        if m.species() == Species::Villager {
            horizon_client::mobs::villager_brain::describe(m).hash(&mut hasher);
            horizon_client::mobs::villager_brain::potential_job_site(m).hash(&mut hasher);
        }
    }
    format!("{:016x}", hasher.finish())
}

// ---------- finder probes ----------

struct Query {
    name: &'static str,
    mob: PathMob,
    eval: Evaluator,
    target: [i32; 3],
}

fn probe_mob(position: Vec3, width: f32, height: f32, in_water: bool) -> PathMob {
    PathMob {
        position,
        width,
        height,
        on_ground: !in_water,
        in_water,
        max_up_step: 0.6,
        max_fall_distance: 3,
        malus: [None; PATH_TYPES],
        can_float: true,
        can_open_doors: false,
        can_pass_doors: true,
        can_walk_over_fences: false,
        stands_on_lava: false,
        home: None,
    }
}

fn queries() -> Vec<Query> {
    vec![
        Query {
            name: "walk_wall_gap",
            mob: probe_mob(Vec3::new(-6.5, 64.0, 0.5), 0.6, 1.8, false),
            eval: Evaluator::Walk,
            target: [16, 64, 0],
        },
        Query {
            // West-to-east across the lava strip (x=20..=22, z=-10..=10):
            // the direct line crosses lava, so the finder must detour
            // around a strip end.
            name: "walk_lava_detour",
            mob: probe_mob(Vec3::new(12.5, 64.0, 0.5), 0.6, 1.8, false),
            eval: Evaluator::Walk,
            target: [28, 64, 0],
        },
        Query {
            name: "walk_fire_neighbours",
            mob: probe_mob(Vec3::new(16.5, 64.0, 14.5), 0.6, 1.8, false),
            eval: Evaluator::Walk,
            target: [28, 64, 14],
        },
        Query {
            name: "walk_tunnel_1high",
            mob: probe_mob(Vec3::new(36.5, 64.0, 10.5), 0.6, 1.8, false),
            eval: Evaluator::Walk,
            target: [48, 64, 10],
        },
        Query {
            name: "walk_tunnel_2high",
            mob: probe_mob(Vec3::new(36.5, 64.0, 13.5), 0.6, 1.8, false),
            eval: Evaluator::Walk,
            target: [48, 64, 13],
        },
        Query {
            name: "walk_into_1high",
            mob: probe_mob(Vec3::new(36.5, 64.0, 10.5), 0.6, 1.8, false),
            eval: Evaluator::Walk,
            target: [42, 64, 10],
        },
        Query {
            name: "swim_pool",
            mob: probe_mob(Vec3::new(32.5, 64.0, -12.5), 0.7, 0.7, true),
            eval: Evaluator::Swim { breach: false },
            target: [37, 64, -12],
        },
        Query {
            name: "fly_over_wall",
            mob: probe_mob(Vec3::new(-6.5, 68.0, 5.5), 0.9, 0.9, false),
            eval: Evaluator::Fly,
            target: [16, 68, 5],
        },
        Query {
            name: "walk_long",
            mob: probe_mob(Vec3::new(-30.5, 64.0, -18.5), 0.6, 1.8, false),
            eval: Evaluator::Walk,
            target: [50, 64, 18],
        },
    ]
}

fn run_query(w: &MobWorld, q: &Query) -> u64 {
    let path = Finder::new(w, &q.mob, q.eval).find(&[q.target], 128.0, 0, 2048);
    black_box(&path);
    let mut acc = 0u64;
    match &path {
        Some(p) => {
            acc ^= p.reached as u64;
            for n in &p.nodes {
                acc = acc.wrapping_add(
                    (((n.x as i64) << 32) ^ ((n.y as i64) << 16) ^ (n.z as i64)) as u64,
                );
            }
        }
        None => acc = u64::MAX,
    }
    acc
}

// ---------- stats (palette_bench shape) ----------

fn median(values: &mut [f64]) -> f64 {
    values.sort_unstable_by(f64::total_cmp);
    let high = values.len() / 2;
    if values.len().is_multiple_of(2) {
        values[high - 1].midpoint(values[high])
    } else {
        values[high]
    }
}

fn stats(samples: &[f64], unit: &str, subjects: usize) -> Value {
    let mut scratch = samples.to_vec();
    let middle = median(&mut scratch);
    for (deviation, &sample) in scratch.iter_mut().zip(samples) {
        *deviation = (sample - middle).abs();
    }
    let mad = median(&mut scratch);
    let ratio = if middle != 0.0 {
        Some(mad / middle.abs())
    } else if mad == 0.0 {
        Some(0.0)
    } else {
        None
    };
    json!({
        "samples": samples,
        "median": middle,
        "mad": mad,
        "mad_over_median": ratio,
        "unit": unit,
        "subjects": subjects,
    })
}

// ---------- config / main ----------

struct Config {
    resources: PathBuf,
    seed: i64,
    mobs: usize,
    ticks: usize,
    repeats: usize,
    warmup_ticks: usize,
    finder_iters: usize,
    small: bool,
}

const USAGE: &str = "usage: path_ai_bench [--resources DIR] [DIR] [--seed N] [--mobs N] [--ticks N] [--repeats N] [--warmup N] [--finder-iters N] [--small] [--json [PATH]]";

/// The value after `--name`, distinguishing "option absent" (`Ok(None)`)
/// from "option present but its value is missing" (an error, never a
/// silent default or fallback).
fn flag_value(args: &[String], name: &str) -> Result<Option<String>, String> {
    match args.iter().position(|a| a == name) {
        None => Ok(None),
        Some(i) => match args.get(i + 1) {
            Some(value) if !value.starts_with("--") => Ok(Some(value.clone())),
            _ => Err(format!("{name} needs a value")),
        },
    }
}

fn parse_num<T: std::str::FromStr>(args: &[String], name: &str, default: T) -> Result<T, String> {
    match flag_value(args, name)? {
        Some(v) => v
            .parse()
            .map_err(|_| format!("{name} needs a number, got {v:?}")),
        None => Ok(default),
    }
}

fn main() -> std::process::ExitCode {
    match real_main() {
        Ok(code) => code,
        Err(e) => {
            eprintln!("path_ai_bench: {e}\n{USAGE}");
            std::process::ExitCode::FAILURE
        }
    }
}

fn real_main() -> Result<std::process::ExitCode, String> {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    if raw.iter().any(|a| a == "--help" || a == "-h") {
        println!("{USAGE}");
        return Ok(std::process::ExitCode::SUCCESS);
    }
    // Fold --name=value into --name value.
    let mut args: Vec<String> = Vec::new();
    for a in &raw {
        match a.split_once('=') {
            Some((name, value)) if name.starts_with("--name") || name.starts_with("--") => {
                args.push(name.to_owned());
                args.push(value.to_owned());
            }
            _ => args.push(a.clone()),
        }
    }
    let known = [
        "--resources",
        "--seed",
        "--mobs",
        "--ticks",
        "--repeats",
        "--warmup",
        "--finder-iters",
        "--small",
        "--json",
    ];
    for a in &args {
        if a.starts_with("--") && !known.contains(&a.as_str()) {
            return Err(format!("unknown argument: {a}"));
        }
    }
    let small = args.iter().any(|a| a == "--small");
    // An explicit `--resources` with no value is an error (above), never a
    // silent fall-through to a positional/env/default root.
    let resources = match flag_value(&args, "--resources")? {
        Some(value) => value,
        None => args
            .iter()
            .find(|a| !a.starts_with("--") && PathBuf::from(a.as_str()).is_dir())
            .cloned()
            .or_else(|| {
                std::env::var_os("HORIZON_TEST_RESOURCES").map(|v| v.to_string_lossy().into_owned())
            })
            .unwrap_or_else(|| ".local/horizon-client/26.3".to_owned()),
    };
    let repeats_explicit = args.iter().any(|a| a == "--repeats");
    let default_repeats = if small && !repeats_explicit { 1 } else { 7 };
    let config = Config {
        resources: PathBuf::from(&resources),
        seed: parse_num(&args, "--seed", 1234)?,
        mobs: parse_num(&args, "--mobs", if small { 36 } else { 180 })?,
        ticks: parse_num(&args, "--ticks", if small { 20 } else { 150 })?,
        repeats: parse_num(&args, "--repeats", default_repeats)?,
        warmup_ticks: parse_num(&args, "--warmup", if small { 5 } else { 20 })?,
        finder_iters: parse_num(&args, "--finder-iters", if small { 3 } else { 30 })?,
        small,
    };
    if config.mobs == 0 || config.ticks == 0 || config.repeats == 0 || config.finder_iters == 0 {
        return Err("--mobs, --ticks, --repeats and --finder-iters must be positive".into());
    }
    if config.mobs < MIN_MOBS {
        return Err(format!(
            "--mobs must be at least {MIN_MOBS} (one mob per fixture group plus the 4 suffocating chickens), got {}",
            config.mobs
        ));
    }
    let json_path: Option<Option<String>> = args
        .iter()
        .position(|a| a == "--json")
        .map(|i| args.get(i + 1).filter(|n| !n.starts_with("--")).cloned());

    // ---- setup (untimed) ----
    let res = load_resources(&config.resources)?;
    let registry = res.registry;
    let world = build_world(registry, config.seed);
    let placements = placements(config.seed, config.mobs);
    if placements.len() != config.mobs {
        return Err(format!(
            "fixture cannot honor --mobs {}: placements produced {} mobs",
            config.mobs,
            placements.len()
        ));
    }
    let player = player_view();
    let queries = queries();

    // Untimed scenario probes: POI count and finder outcomes per query.
    let probe_fixture = reset_mobs(&res, &placements, config.seed);
    let probe_world = world_view(&res, &world, registry, &player, &probe_fixture.others, 6000);
    let poi_count = horizon_client::mobs::villager_brain::pois_in_block_box(
        &probe_world,
        [-40, 63, -24],
        [56, 66, 24],
    )
    .len();
    let mut finder_outcomes = serde_json::Map::new();
    for q in &queries {
        let path = Finder::new(&probe_world, &q.mob, q.eval).find(&[q.target], 128.0, 0, 2048);
        finder_outcomes.insert(
            q.name.to_owned(),
            json!({
                "reached": path.as_ref().is_some_and(|p| p.reached),
                "found": path.is_some(),
                "nodes": path.as_ref().map_or(0, |p| p.nodes.len()),
            }),
        );
    }
    drop(probe_world);
    drop(probe_fixture);

    // Warmup: one integrated run, untimed.
    {
        let mut fixture = reset_mobs(&res, &placements, config.seed);
        let mut test_level = TestLevel::new(config.seed);
        let mut events = Vec::new();
        let mut w = world_view(&res, &world, registry, &player, &fixture.others, 6000);
        let mut level = test_level.level();
        for tick in 0..config.warmup_ticks {
            w.game_time = 6000 + tick as i64;
            for m in &mut fixture.mobs {
                horizon_client::mobs::ai::tick(m, &w, &mut level, &mut events);
            }
        }
        black_box(&events);
    }

    // ---- measured repeats ----
    let phase_names = [
        "tick_total",
        "sensors",
        "goals",
        "navigation",
        "move",
        "pathfind",
    ];
    let mut per_phase: BTreeMap<&'static str, Vec<f64>> = BTreeMap::new();
    for name in phase_names {
        per_phase.insert(name, Vec::with_capacity(config.repeats));
    }
    let mut repeat_rows = Vec::with_capacity(config.repeats);
    let mut expected_hash: Option<String> = None;
    let mut deterministic = true;

    for repeat in 0..config.repeats {
        let mut phase_digests: Vec<String> = Vec::new();
        let mut subjects: BTreeMap<&'static str, usize> = BTreeMap::new();

        // tick_total: integrated ai::tick over every mob.
        {
            let mut fixture = reset_mobs(&res, &placements, config.seed);
            subjects.insert("tick_total", fixture.mobs.len());
            let mut test_level = TestLevel::new(config.seed ^ 0x11);
            let mut events = Vec::new();
            let mut w = world_view(&res, &world, registry, &player, &fixture.others, 6000);
            let mut level = test_level.level();
            let started = Instant::now();
            for tick in 0..config.ticks {
                w.game_time = 6000 + tick as i64;
                for m in &mut fixture.mobs {
                    horizon_client::mobs::ai::tick(m, &w, &mut level, &mut events);
                }
            }
            let ns = started.elapsed().as_secs_f64() * 1e9 / config.ticks as f64;
            per_phase.get_mut("tick_total").unwrap().push(black_box(ns));
            phase_digests.push(digest(&fixture.mobs, events.len()));
        }

        // sensors: villager_brain (9 sensors + POI) and animal_brain ticks.
        {
            let mut fixture = reset_mobs(&res, &placements, config.seed);
            let count = fixture
                .mobs
                .iter()
                .filter(|m| matches!(m.species(), Species::Villager | Species::Axolotl))
                .count();
            subjects.insert("sensors", count);
            let mut test_level = TestLevel::new(config.seed ^ 0x22);
            let mut events = Vec::new();
            let mut w = world_view(&res, &world, registry, &player, &fixture.others, 6000);
            let mut level = test_level.level();
            let started = Instant::now();
            for tick in 0..config.ticks {
                w.game_time = 6000 + tick as i64;
                for m in &mut fixture.mobs {
                    match m.species() {
                        Species::Villager => horizon_client::mobs::villager_brain::tick(
                            m,
                            &w,
                            &mut level,
                            &mut events,
                        ),
                        Species::Axolotl => {
                            horizon_client::mobs::animal_brain::tick(m, &w, &mut level, &mut events)
                        }
                        _ => {}
                    }
                }
            }
            let ns = started.elapsed().as_secs_f64() * 1e9 / config.ticks as f64;
            per_phase.get_mut("sensors").unwrap().push(black_box(ns));
            phase_digests.push(digest(&fixture.mobs, events.len()));
        }

        // goals: both selectors of goal-driven mobs, as server_ai_step does.
        {
            let mut fixture = reset_mobs(&res, &placements, config.seed);
            let count = fixture
                .mobs
                .iter()
                .filter(|m| is_walk_mob(m, &placements))
                .count();
            subjects.insert("goals", count);
            let mut test_level = TestLevel::new(config.seed ^ 0x33);
            let mut events = Vec::new();
            let mut w = world_view(&res, &world, registry, &player, &fixture.others, 6000);
            let mut level = test_level.level();
            let started = Instant::now();
            for tick in 0..config.ticks {
                w.game_time = 6000 + tick as i64;
                for m in &mut fixture.mobs {
                    if !is_walk_mob(m, &placements) {
                        continue;
                    }
                    // The live tick clears the line-of-sight cache every
                    // tick before the selectors run (ai.rs); do the same
                    // here or a stale `sees` result would be reused.
                    m.ai.seen_cache.clear();
                    let mut targets = std::mem::take(&mut m.ai.targets);
                    let mut goals = std::mem::take(&mut m.ai.goals);
                    {
                        let mut cx = Cx {
                            w: &w,
                            level: &mut level,
                            events: &mut events,
                        };
                        // Same stagger as server_ai_step: full tick or running-only.
                        if (tick as i64 + i64::from(m.id)) % 2 == 0 && tick > 1 {
                            targets.tick_running(m, &mut cx, false);
                            goals.tick_running(m, &mut cx, false);
                        } else {
                            targets.tick(m, &mut cx);
                            goals.tick(m, &mut cx);
                        }
                    }
                    m.ai.targets = targets;
                    m.ai.goals = goals;
                }
            }
            let ns = started.elapsed().as_secs_f64() * 1e9 / config.ticks as f64;
            per_phase.get_mut("goals").unwrap().push(black_box(ns));
            phase_digests.push(digest(&fixture.mobs, events.len()));
        }

        // navigation: nav_tick for walk mobs with a target path (setup).
        {
            let mut fixture = reset_mobs(&res, &placements, config.seed);
            let count = fixture
                .mobs
                .iter()
                .filter(|m| is_walk_mob(m, &placements))
                .count();
            subjects.insert("navigation", count);
            let mut w = world_view(&res, &world, registry, &player, &fixture.others, 6000);
            for m in &mut fixture.mobs {
                if !is_walk_mob(m, &placements) {
                    continue;
                }
                let east = m.position.x < 10.0;
                let target = if east {
                    [16.5, 64.0, m.position.z]
                } else {
                    [-16.5, 64.0, m.position.z]
                };
                m.nav_move_to(&w, target, 1.0);
            }
            let started = Instant::now();
            for tick in 0..config.ticks {
                w.game_time = 6000 + tick as i64;
                for m in &mut fixture.mobs {
                    if is_walk_mob(m, &placements) {
                        // As a block update near the path would (`sendBlockUpdated`):
                        // re-path on a staggered 20-tick cadence, so this phase
                        // carries the recompute cost, not just path following.
                        if (tick + m.id as usize).is_multiple_of(20) {
                            m.recompute_path(&w);
                        }
                        m.nav_tick(&w);
                    }
                }
            }
            let ns = started.elapsed().as_secs_f64() * 1e9 / config.ticks as f64;
            per_phase.get_mut("navigation").unwrap().push(black_box(ns));
            phase_digests.push(digest(&fixture.mobs, 0));
        }

        // move: nav_tick + move_control_tick + travel for walk mobs.
        {
            let mut fixture = reset_mobs(&res, &placements, config.seed);
            let count = fixture
                .mobs
                .iter()
                .filter(|m| is_walk_mob(m, &placements))
                .count();
            subjects.insert("move", count);
            let mut w = world_view(&res, &world, registry, &player, &fixture.others, 6000);
            for m in &mut fixture.mobs {
                if !is_walk_mob(m, &placements) {
                    continue;
                }
                let east = m.position.x < 10.0;
                let target = if east {
                    [16.5, 64.0, m.position.z]
                } else {
                    [-16.5, 64.0, m.position.z]
                };
                m.nav_move_to(&w, target, 1.0);
            }
            let mut test_level = TestLevel::new(config.seed ^ 0x44);
            let mut events = Vec::new();
            let mut level = test_level.level();
            let started = Instant::now();
            for tick in 0..config.ticks {
                w.game_time = 6000 + tick as i64;
                for m in &mut fixture.mobs {
                    if !is_walk_mob(m, &placements) {
                        continue;
                    }
                    m.nav_tick(&w);
                    m.move_control_tick(&w, &mut events);
                    let input = Vec3::new(
                        f64::from(m.ai.xxa),
                        f64::from(m.ai.yya),
                        f64::from(m.ai.zza),
                    );
                    m.travel(&w, &mut level, input, &mut events);
                }
            }
            let ns = started.elapsed().as_secs_f64() * 1e9 / config.ticks as f64;
            per_phase.get_mut("move").unwrap().push(black_box(ns));
            phase_digests.push(digest(&fixture.mobs, events.len()));
        }

        // pathfind: Finder probes, over a fixture world view.
        {
            subjects.insert("pathfind", queries.len());
            let fixture = reset_mobs(&res, &placements, config.seed);
            let w = world_view(&res, &world, registry, &player, &fixture.others, 6000);
            let started = Instant::now();
            let mut acc: u64 = 0;
            // Iteration-sensitive accumulation: a bare XOR of the same
            // per-query values every iteration cancels in pairs and
            // leaves 0 for any even iteration count.
            for iteration in 0..config.finder_iters {
                for q in &queries {
                    let value = run_query(&w, q).wrapping_add(iteration as u64);
                    acc = acc.rotate_left(7) ^ value;
                }
            }
            let ns = started.elapsed().as_secs_f64() * 1e9
                / (config.finder_iters * queries.len()) as f64;
            per_phase.get_mut("pathfind").unwrap().push(black_box(ns));
            let mut hasher = DefaultHasher::new();
            acc.hash(&mut hasher);
            phase_digests.push(format!("{:016x}", hasher.finish()));
        }

        let mut hasher = DefaultHasher::new();
        phase_digests.hash(&mut hasher);
        let hash = format!("{:016x}", hasher.finish());
        match &expected_hash {
            None => expected_hash = Some(hash.clone()),
            Some(want) if *want == hash => {}
            Some(_) => deterministic = false,
        }
        repeat_rows.push(json!({
            "repeat": repeat,
            "hash": hash,
            "phase_hashes": phase_digests,
            "entities": placements.len(),
            "subjects": subjects,
        }));
    }

    let units: BTreeMap<&'static str, (&'static str, usize)> = [
        ("tick_total", ("ns_per_tick", config.mobs)),
        ("sensors", ("ns_per_tick", 0)),
        ("goals", ("ns_per_tick", 0)),
        ("navigation", ("ns_per_tick", 0)),
        ("move", ("ns_per_tick", 0)),
        ("pathfind", ("ns_per_query", queries.len())),
    ]
    .into_iter()
    .collect();
    // Subjects per phase are fixture-derived; recompute cheaply from placements.
    let sensor_subjects = placements
        .iter()
        .filter(|p| matches!(p.id, "minecraft:villager" | "minecraft:axolotl"))
        .count();
    let walk_subjects = placements
        .iter()
        .filter(|p| !matches!(p.zone, Zone::Village | Zone::Pool))
        .count();
    let mut phases = serde_json::Map::new();
    for name in phase_names {
        let (unit, fallback_subjects) = units[name];
        let subjects = match name {
            "tick_total" => placements.len(),
            "sensors" => sensor_subjects,
            "goals" | "navigation" | "move" => walk_subjects,
            _ => fallback_subjects,
        };
        phases.insert(name.to_owned(), stats(&per_phase[name], unit, subjects));
    }

    let report = json!({
        "benchmark": "path_ai_bench",
        "seed": config.seed,
        "small": config.small,
        "mobs": placements.len(),
        "ticks_per_repeat": config.ticks,
        "warmup_ticks": config.warmup_ticks,
        "repeats": config.repeats,
        "finder_iters_per_repeat": config.finder_iters,
        "finder_queries": queries.len(),
        "deterministic": deterministic,
        "repeat_hash": expected_hash,
        "poi_blocks_found": poi_count,
        "finder_outcomes": finder_outcomes,
        "repeats_detail": repeat_rows,
        "phases": phases,
    });

    match &json_path {
        Some(Some(path)) => {
            let text = serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?;
            std::fs::write(path, text).map_err(|e| format!("{path}: {e}"))?;
            print_table(&report);
            println!("json written to {path}");
        }
        Some(None) => {
            println!(
                "{}",
                serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
            );
        }
        None => print_table(&report),
    }
    Ok(if deterministic {
        std::process::ExitCode::SUCCESS
    } else {
        eprintln!("path_ai_bench: repeats diverged (hash mismatch)");
        std::process::ExitCode::from(2)
    })
}

fn print_table(report: &Value) {
    println!(
        "path_ai_bench seed={} mobs={} ticks/repeat={} repeats={} deterministic={}",
        report["seed"],
        report["mobs"],
        report["ticks_per_repeat"],
        report["repeats"],
        report["deterministic"]
    );
    println!("repeat hash={}", report["repeat_hash"]);
    println!(
        "poi_blocks_found={} finder_queries={}",
        report["poi_blocks_found"], report["finder_queries"]
    );
    if let Some(outcomes) = report["finder_outcomes"].as_object() {
        for (name, o) in outcomes {
            println!(
                "finder {name}: reached={} found={} nodes={}",
                o["reached"], o["found"], o["nodes"]
            );
        }
    }
    if let Some(phases) = report["phases"].as_object() {
        println!("phase median mad mad_over_median unit subjects");
        let mut rows: Vec<_> = phases.iter().collect();
        rows.sort_by(|a, b| {
            b.1["median"]
                .as_f64()
                .unwrap_or(0.0)
                .total_cmp(&a.1["median"].as_f64().unwrap_or(0.0))
        });
        for (name, s) in rows {
            println!(
                "{name} {:.0} {:.0} {:?} {} {}",
                s["median"].as_f64().unwrap_or(0.0),
                s["mad"].as_f64().unwrap_or(0.0),
                s["mad_over_median"],
                s["unit"],
                s["subjects"],
            );
        }
    }
}
