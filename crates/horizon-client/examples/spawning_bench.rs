//! Deterministic in-process bench for natural spawning (Phase-0 baselines
//! for spawn-loop optimisation): cap counting, position validation and
//! per-spawn creation (`Mob::new` + `finalizeSpawn`), over fixed
//! seed/world/chunk/player fixtures. No spawn logic lives here; every draw
//! is the library's, in vanilla order, so a change that alters outcomes
//! changes the end-state hash and fails the run.
//!
//!     cargo run --release -p horizon-client-lib --example spawning_bench -- \
//!         .local/horizon-client/26.3 [--json] [--small] [--ticks N] [--iters N]
//!         [--seed N] [--repeats N] [--expect-hash NAME=HASH]...
//!         [--expect-creation-checksum HASH]
//!
//! `--small` is for callgrind: one tick over a 5x5 chunk grid and a short
//! creation phase. The full run is 60 ticks over each scenario's grid.
//! Every scenario repeats five times (two under `--small`); every repeat's
//! end-state hash must match the first's, or the process exits non-zero.
//! That is a repeat-determinism check only: a change that alters outcomes
//! deterministically still passes it. To gate on outcomes matching a
//! recorded baseline (capture the hashes/checksum from a run's output),
//! pass `--expect-hash NAME=HASH` per scenario and/or
//! `--expect-creation-checksum HASH`; a mismatch then exits non-zero
//! before anything is printed. Reported phase times are the minimum
//! across repeats (validation is each repeat's own loop−creation,
//! minimum taken afterwards): contention on a shared VM only ever adds
//! time, so the minimum is the uncontended cost (compare base and branch
//! binaries back to back, as with any bench here).
//!
//! Vanilla rules the fixture relies on (`NaturalSpawner`,
//! `mobs::spawn_selection`; see tools/test_natural_spawn_parity.py):
//! - `createState`: global caps `category.max * spawnable_chunks / 289`
//!   (monster 70, creature 10, ambient 15, axolotl 5, underground water 5,
//!   water creature 5, water ambient 20) and per-player local caps, both in
//!   [`SpawnState`]; the `filtered_categories` pass drops capped categories.
//! - `spawnCategoryForChunk`: a random column, a random y in
//!   `min_y..=world_surface` (so most attempts land underground and fail
//!   validation — that rejection work is the loop being measured).
//! - `spawnCategoryForPosition`: 3 packs wandering +-5 from the start;
//!   attempts must be >24 blocks from every player and the world respawn,
//!   within the 128-block despawn distance unless the type spawns far from
//!   players (creatures), pass `checkSpawnRules` (walk target: animals on
//!   grass or in light, monsters in darkness, via the magic light value),
//!   `isSpawnPositionOk`, `noCollision` and `checkSpawnObstruction`, and
//!   the spawn-potential energy budget for costed types (the nether's).
//! - Cluster sizes cap a pack (`Mob.getMaxSpawnClusterSize`); the callback
//!   answers the vanilla default (`None`) and `TropicalFish` schooling from
//!   `finalizeSpawn`'s `lone` flag, as the game's pass does without mods.
//! - `finalizeSpawn` draws from the level random handed down (one
//!   `LegacyRandom` stream per scenario, seeded `--seed` + scenario index)
//!   and from the entity random `Mob::new` seeds from (id, position).
//!
//! Fixture simplifications, all outside the measured library code: flat
//! single-layer columns (heightmap answered from the fixture surface, as a
//! cached real heightmap would), no structures (`structures_at` empty, so
//! structure/fortress spawn overrides are not exercised), no pre-existing
//! chickens for jockeys (`free_chicken` is None; creating one still works),
//! fixed chunk walk order (the game shuffles with the level random first),
//! every category every tick (the game's creature 400-tick gate is a
//! `Game` policy, not `spawn_selection`), and each tick starts from the
//! same preset world (mobs a tick spawns are removed before the next, so
//! caps do not saturate across ticks and every tick draws the same
//! attempt distribution; within a tick spawns do count and obstruct, as
//! vanilla). Collision shapes, placement and spawn-rule predicates are
//! the real ones, over the prepared resources.
extern crate horizon_client_lib as horizon_client;

use horizon_client::{
    assets::Assets,
    biome::{BiomeSpawns, Biomes},
    blocks::BlockFacts,
    collisions::{self, LookupCollisions, no_collision_empty},
    enchant::Enchantments,
    items::Items,
    mobs::{
        Mob, MobType, MobTypes, Species,
        data::{MobData, PathComputationType},
        finalize::{self, Ctx, FinalizeLevel, Group, SpawnData, SpawnRegistries},
        spawn_rules::{Reason, SpawnLevel},
        spawn_selection::{
            self, Category, Counted, Event, Heightmap, NaturalLevel, SpawnBuffers, SpawnPlayer,
            SpawnRequest, SpawnState, Spawned, StructureAt, StructureSpawns, spawn_box,
        },
        spawning::LocalDifficulty,
    },
};
use horizon_core::{
    LevelKey,
    geometry::{Aabb, Vec3},
    random::{LegacyRandom, RandomSource},
};
use horizon_world::{
    block_collision::BlockCollisionRegistry, dimension_type::DimensionFacts, loot::PackOverlay,
    registry::BlockStateId,
};
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, HashMap, HashSet},
    path::Path,
    sync::Arc,
    time::Instant,
};

const SEED: i64 = 0x5EED_2026;

// ---------------------------------------------------------------- hash
fn mix(h: &mut u64, v: u64) {
    // FNV-1a over the value's bytes, then a splitmix64 finaliser step so
    // short fields (variants, counts) avalanche too.
    for b in v.to_le_bytes() {
        *h ^= u64::from(b);
        *h = h.wrapping_mul(0x100_0000_01b3);
    }
    let mut z = *h ^ 0x9e37_79b9_7f4a_7c15;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    *h = z ^ (z >> 31);
}
fn mix_str(h: &mut u64, s: &str) {
    mix(h, s.len() as u64);
    for b in s.bytes() {
        mix(h, u64::from(b));
    }
}
fn mix_mob(h: &mut u64, m: &Mob) {
    mix_str(h, &m.kind.id);
    mix(h, m.id as u64);
    mix(h, m.position.x.to_bits());
    mix(h, m.position.y.to_bits());
    mix(h, m.position.z.to_bits());
    mix(h, u64::from(m.yaw.to_bits()));
    mix(h, u64::from(m.health.to_bits()));
    mix(h, u64::from(m.extra.variant));
    mix(h, u64::from(m.extra.variant2));
    mix(h, u64::from(m.extra.variant3));
    mix(h, m.extra.sound_variant.map_or(u64::MAX, u64::from));
    mix(h, m.extra.age as u64);
    mix(h, u64::from(m.persistent));
    mix(h, u64::from(m.extra.lone));
    mix(
        h,
        m.extra
            .equipment
            .iter()
            .filter(|slot| slot.is_some())
            .count() as u64,
    );
    mix(
        h,
        m.extra.attributes.as_ref().map_or(0, |a| a.modifiers.len()) as u64,
    );
    mix(h, m.extra.effects.len() as u64);
}

// ---------------------------------------------------------------- shared
struct Shared<'a> {
    facts: &'a BlockFacts,
    data: &'a MobData,
    block_tags: &'a HashMap<String, HashSet<String>>,
    types: &'a MobTypes,
    arcs: HashMap<String, Arc<MobType>>,
    biomes: &'a Biomes,
    structures: &'a StructureSpawns,
    collision: &'a BlockCollisionRegistry<'a>,
    air: BlockStateId,
    registries: &'a SpawnRegistries,
    enchantments: &'a Enchantments,
    items: &'a Items,
    camel_husk_size: (f32, f32),
    next_id: Cell<u32>,
}

#[derive(Clone)]
struct Ent {
    entity: String,
    block: [i32; 3],
    category: Category,
    bounds: Aabb,
    persistent: bool,
}

#[derive(Default)]
struct Stats {
    hash: u64,
    create_ns: u128,
    created: u64,
}

struct World<'a> {
    s: &'a Shared<'a>,
    dimension_id: String,
    dimension: &'static DimensionFacts,
    biome_name: String,
    ground_y: i32,
    ground: BlockStateId,
    sky: i32,
    block_light_v: i32,
    darken: i32,
    sea: i32,
    seed: i64,
    border: horizon_core::geometry::border::BorderGeometry,
    positions: Vec<[f64; 3]>,
    entities: RefCell<Vec<Ent>>,
    stats: RefCell<Stats>,
    fin_group: RefCell<Option<Group>>,
}

impl World<'_> {
    fn biome_info(&self) -> Option<&horizon_client::biome::BiomeInfo> {
        let i = *self.s.biomes.index.get(&self.biome_name)?;
        Some(self.s.biomes.get(i))
    }
    fn add_preset(&self, entity: &str, block: [i32; 3]) {
        let Some(t) = self.s.types.types.get(entity) else {
            return;
        };
        let bounds = spawn_box(
            f64::from(block[0]) + 0.5,
            f64::from(block[1]),
            f64::from(block[2]) + 0.5,
            t.width as f32,
            t.height as f32,
        );
        self.entities.borrow_mut().push(Ent {
            entity: entity.to_owned(),
            block,
            category: Category::from_name(&t.category),
            bounds,
            persistent: false,
        });
    }
}

impl SpawnLevel for World<'_> {
    fn within_world_border(&self, x: i32, z: i32) -> bool {
        self.border
            .is_within_bounds(f64::from(x), f64::from(z), 0.0)
    }
    fn state(&self, _x: i32, y: i32, _z: i32) -> BlockStateId {
        if y > self.ground_y {
            self.s.air
        } else {
            self.ground
        }
    }
    fn facts(&self) -> &BlockFacts {
        self.s.facts
    }
    fn mob_data(&self) -> &MobData {
        self.s.data
    }
    fn block_tag(&self, tag: &str, block: &str) -> bool {
        self.s
            .block_tags
            .get(tag)
            .is_some_and(|set| set.contains(block))
    }
    fn biome_tag(&self, tag: &str, _x: i32, _y: i32, _z: i32) -> bool {
        self.s
            .data
            .biome_tags
            .get(tag)
            .is_some_and(|set| set.contains(self.biome_name.as_str()))
    }
    fn sky_light(&self, _x: i32, _y: i32, _z: i32) -> i32 {
        self.sky
    }
    fn block_light(&self, _x: i32, _y: i32, _z: i32) -> i32 {
        self.block_light_v
    }
    fn sky_darken(&self) -> i32 {
        self.darken
    }
    fn thundering(&self) -> bool {
        false
    }
    fn sea_level(&self) -> i32 {
        self.sea
    }
    fn world_surface(&self, _x: i32, _z: i32) -> i32 {
        self.ground_y + 1
    }
    fn peaceful(&self) -> bool {
        false
    }
    fn dimension_type(&self) -> &DimensionFacts {
        self.dimension
    }
    fn surface_slime_chance(&self, _x: i32, _y: i32, _z: i32) -> f32 {
        0.0
    }
    fn world_seed(&self) -> i64 {
        self.seed
    }
    fn player_near(&self, x: f64, y: f64, z: f64, distance: f64) -> bool {
        self.positions.iter().any(|p| {
            let d = (p[0] - x).powi(2) + (p[1] - y).powi(2) + (p[2] - z).powi(2);
            d < distance * distance
        })
    }
}

impl NaturalLevel for World<'_> {
    fn min_y(&self) -> i32 {
        if self.dimension_id == "minecraft:overworld" {
            -64
        } else {
            0
        }
    }
    fn max_y(&self) -> i32 {
        if self.dimension_id == "minecraft:overworld" {
            319
        } else {
            255
        }
    }
    fn ambient_light(&self) -> f32 {
        self.dimension.ambient_light
    }
    fn has_ceiling(&self) -> bool {
        self.dimension_id == "minecraft:the_nether"
    }
    fn mob_type(&self, entity: &str) -> Option<(Species, f32, f32, Category)> {
        let t = self.s.types.types.get(entity)?;
        Some((
            t.species,
            t.width as f32,
            t.height as f32,
            Category::from_name(&t.category),
        ))
    }
    fn biome_spawns(&self, _x: i32, _y: i32, _z: i32) -> Option<&BiomeSpawns> {
        self.biome_info().map(|b| &b.spawns)
    }
    fn spawn_cost(
        &self,
        entity: &str,
        _x: i32,
        _y: i32,
        _z: i32,
    ) -> Option<spawn_selection::SpawnCost> {
        self.biome_info()?.spawn_costs.get(entity).copied()
    }
    fn creature_probability(&self, _x: i32, _y: i32, _z: i32) -> f32 {
        self.biome_info().map_or(0.1, |b| b.creature_probability)
    }
    fn chunk_has_structures(&self, _x: i32, _z: i32) -> bool {
        false
    }
    fn structures_at(
        &self,
        _x: i32,
        _y: i32,
        _z: i32,
        _wanted: &dyn Fn(&str) -> bool,
    ) -> Vec<StructureAt> {
        Vec::new()
    }
    fn structure_spawns(&self) -> &StructureSpawns {
        self.s.structures
    }
    fn nearest_player_positions(&self) -> &[[f64; 3]] {
        &self.positions
    }
    fn respawn(&self) -> Option<[i32; 3]> {
        None
    }
    fn can_spawn_in_chunk(&self, cx: i32, cz: i32) -> bool {
        self.within_world_border(cx << 4, cz << 4)
            && self.within_world_border((cx << 4).wrapping_add(15), (cz << 4).wrapping_add(15))
    }
    fn no_collision(&self, bounds: Aabb) -> bool {
        let lookup = |x: i32, y: i32, z: i32| self.state(x, y, z);
        let mut scene = LookupCollisions {
            block: &lookup,
            binding: self.s.collision,
        };
        let grown = bounds.inflate(Vec3::new(1e-7, 1e-7, 1e-7));
        no_collision_empty(&mut scene, bounds)
            && !self
                .entities
                .borrow()
                .iter()
                .any(|e| e.entity == "minecraft:shulker" && e.bounds.intersects(grown))
    }
    fn unobstructed(&self, bounds: Aabb) -> bool {
        !self
            .entities
            .borrow()
            .iter()
            .any(|e| e.bounds.intersects(bounds))
    }
    fn spawn_mobs(&self) -> bool {
        true
    }
    fn heightmap(&self, _kind: Heightmap, _x: i32, _z: i32) -> i32 {
        self.ground_y + 1
    }
    fn pathfindable_land(&self, x: i32, y: i32, z: i32) -> bool {
        self.s
            .data
            .pathfindable(self.state(x, y, z), PathComputationType::Land)
    }
}

/// The finalizeSpawn level over a fixture world: the game's `PassLevel`
/// shape minus mods (no spawn event, no listeners).
struct Fin<'a, 'w> {
    w: &'w World<'a>,
}
impl FinalizeLevel for Fin<'_, '_> {
    fn biome(&self, _pos: [i32; 3]) -> String {
        self.w.biome_name.clone()
    }
    fn biome_tag(&self, tag: &str, _pos: [i32; 3]) -> bool {
        self.w.s.data.biome_has(tag, &self.w.biome_name)
    }
    fn structures_with_piece_at(&self, _pos: [i32; 3]) -> Vec<String> {
        Vec::new()
    }
    fn moon_phase(&self, _pos: [i32; 3]) -> usize {
        0
    }
    fn spawning_monsters(&self) -> bool {
        true
    }
    fn no_collision(&self, bounds: Aabb) -> bool {
        <World<'_> as NaturalLevel>::no_collision(self.w, bounds)
    }
    fn free_chicken(&self, _bounds: Aabb) -> Option<u32> {
        None
    }
    fn ride_chicken(&mut self, _chicken: u32, _rider: u32) {}
    fn game_time(&self) -> i64 {
        0
    }
    fn halloween(&self) -> bool {
        false
    }
    fn create(&mut self, kind: &str, _reason: Reason) -> Option<Mob> {
        let arc = self.w.s.arcs.get(kind)?.clone();
        let id = self.w.s.next_id.get();
        self.w.s.next_id.set(id.wrapping_add(1));
        Some(Mob::new(id, arc, Vec3::ZERO, 0.0))
    }
    fn spawn_data(&self) -> SpawnData<'_> {
        SpawnData {
            registries: self.w.s.registries,
            enchantments: self.w.s.enchantments,
            items: self.w.s.items,
            camel_husk_size: self.w.s.camel_husk_size,
        }
    }
}

fn difficulty() -> LocalDifficulty {
    LocalDifficulty::new(
        2,
        100_000,
        3_600,
        horizon_client::mobs::spawning::MOON_BRIGHTNESS[0],
    )
}

/// `Mob::new` + `finalizeSpawn` for one accepted spawn, timed into the
/// world's stats, hashed, and recorded as an entity for later ticks'
/// counting and obstruction. Mirrors the game's serial pass
/// (`finalize_spawned`): group data threaded through the pack, created
/// jockeys added beside it.
fn create_and_finalize(
    w: &World<'_>,
    request: &SpawnRequest<'_>,
    random: &mut LegacyRandom,
    by_kind: &mut BTreeMap<String, u64>,
) -> Option<Spawned> {
    let entity = request.entity;
    let position = request.position;
    let t0 = Instant::now();
    let arc = w.s.arcs.get(entity)?.clone();
    let id = w.s.next_id.get();
    w.s.next_id.set(id.wrapping_add(1));
    let mut mob = Mob::new(
        id,
        arc,
        Vec3::new(position[0], position[1], position[2]),
        request.yaw,
    );
    let group = if request.group_index == 0 {
        None
    } else {
        w.fin_group.borrow_mut().take()
    };
    let mut fin = Fin { w };
    let mut cx = Ctx {
        level: &mut fin,
        random,
        difficulty: difficulty(),
        created: Vec::new(),
        jockey_rider: None,
    };
    let out_group = finalize::finalize(&mut cx, &mut mob, Reason::Natural, group);
    *w.fin_group.borrow_mut() = out_group;
    let created = std::mem::take(&mut cx.created);
    let bounds = mob.bounds();
    // Stop the creation clock before any bench bookkeeping (hashing, the
    // per-kind tally, recording entities): the timed region is Mob::new +
    // finalizeSpawn only, so the phases stay comparable across changes
    // that touch the bookkeeping.
    let elapsed_ns = t0.elapsed().as_nanos();
    let category = w.mob_type(entity).map_or(Category::Misc, |(_, _, _, c)| c);
    {
        let mut stats = w.stats.borrow_mut();
        mix_mob(&mut stats.hash, &mob);
        for c in &created {
            mix_mob(&mut stats.hash, c);
        }
        stats.created += 1;
        stats.create_ns += elapsed_ns;
    }
    *by_kind.entry(entity.to_owned()).or_insert(0) += 1;
    for c in &created {
        let cc = w
            .mob_type(&c.kind.id)
            .map_or(Category::Misc, |(_, _, _, cat)| cat);
        w.entities.borrow_mut().push(Ent {
            entity: c.kind.id.clone(),
            block: block_of(c.position),
            category: cc,
            bounds: c.bounds(),
            persistent: c.persistent,
        });
    }
    w.entities.borrow_mut().push(Ent {
        entity: entity.to_owned(),
        block: [
            position[0].floor() as i32,
            position[1].floor() as i32,
            position[2].floor() as i32,
        ],
        category,
        bounds,
        persistent: mob.persistent,
    });
    Some(Spawned {
        bounds,
        school: !mob.extra.lone,
        cluster_size: None,
    })
}

fn block_of(p: Vec3) -> [i32; 3] {
    [p.x.floor() as i32, p.y.floor() as i32, p.z.floor() as i32]
}

// ---------------------------------------------------------------- scenarios
struct ScenarioDef {
    name: &'static str,
    dimension: &'static str,
    biome: &'static str,
    ground_block: &'static str,
    ground_y: i32,
    sky: i32,
    block_light_v: i32,
    darken: i32,
    sea: i32,
    centre: (i32, i32),
    radius: i32,
    player: [f64; 3],
    preset: &'static [(&'static str, u32)],
}

const SCENARIOS: &[ScenarioDef] = &[
    ScenarioDef {
        name: "overworld-plains-day",
        dimension: "minecraft:overworld",
        biome: "minecraft:plains",
        ground_block: "minecraft:grass_block",
        ground_y: 63,
        sky: 15,
        block_light_v: 0,
        darken: 0,
        sea: 63,
        centre: (0, 0),
        radius: 8,
        player: [8.5, 64.0, 8.5],
        preset: &[("minecraft:zombie", 40), ("minecraft:pig", 6)],
    },
    ScenarioDef {
        name: "overworld-plains-night",
        dimension: "minecraft:overworld",
        biome: "minecraft:plains",
        ground_block: "minecraft:grass_block",
        ground_y: 63,
        sky: 0,
        block_light_v: 0,
        darken: 0,
        sea: 63,
        centre: (0, 0),
        radius: 8,
        player: [8.5, 64.0, 8.5],
        preset: &[("minecraft:zombie", 40), ("minecraft:pig", 6)],
    },
    ScenarioDef {
        name: "overworld-desert-day",
        dimension: "minecraft:overworld",
        biome: "minecraft:desert",
        ground_block: "minecraft:sand",
        ground_y: 63,
        sky: 15,
        block_light_v: 0,
        darken: 0,
        sea: 63,
        centre: (0, 0),
        radius: 8,
        player: [8.5, 64.0, 8.5],
        preset: &[("minecraft:husk", 30), ("minecraft:rabbit", 6)],
    },
    ScenarioDef {
        name: "nether-wastes",
        dimension: "minecraft:the_nether",
        biome: "minecraft:nether_wastes",
        ground_block: "minecraft:netherrack",
        ground_y: 31,
        sky: 0,
        block_light_v: 0,
        darken: 0,
        sea: 31,
        centre: (0, 0),
        radius: 8,
        player: [8.5, 32.0, 8.5],
        preset: &[("minecraft:zombified_piglin", 40)],
    },
    ScenarioDef {
        name: "the-end",
        dimension: "minecraft:the_end",
        biome: "minecraft:the_end",
        ground_block: "minecraft:end_stone",
        ground_y: 31,
        sky: 0,
        block_light_v: 0,
        darken: 0,
        sea: 31,
        centre: (0, 0),
        radius: 8,
        player: [8.5, 32.0, 8.5],
        preset: &[("minecraft:enderman", 30)],
    },
    // Chunks at the edge of the 128-block neighbourhood: local caps still
    // see the player, but monster attempts are past the despawn distance
    // while creatures (which spawn far from players) are not.
    ScenarioDef {
        name: "overworld-plains-far-edge",
        dimension: "minecraft:overworld",
        biome: "minecraft:plains",
        ground_block: "minecraft:grass_block",
        ground_y: 63,
        sky: 15,
        block_light_v: 0,
        darken: 0,
        sea: 63,
        centre: (7, 0),
        radius: 4,
        player: [8.5, 64.0, 8.5],
        // No preset: at 81 spawnable chunks the creature cap is 2, so even
        // a handful of preset pigs would filter creatures out entirely.
        preset: &[],
    },
    // Preset counts at/over the global caps (289 chunks: 70 monsters, 10
    // creatures, 15 ambient): those categories must filter out entirely.
    ScenarioDef {
        name: "overworld-plains-caps-saturated",
        dimension: "minecraft:overworld",
        biome: "minecraft:plains",
        ground_block: "minecraft:grass_block",
        ground_y: 63,
        sky: 0,
        block_light_v: 0,
        darken: 0,
        sea: 63,
        centre: (0, 0),
        radius: 8,
        player: [8.5, 64.0, 8.5],
        preset: &[
            ("minecraft:zombie", 75),
            ("minecraft:pig", 10),
            ("minecraft:bat", 16),
        ],
    },
];

struct Outcome {
    hash: u64,
    spawns: u64,
    tries: u64,
    tests: u64,
    starts: u64,
    local_ok: u64,
    local_no: u64,
    cap_ns: u128,
    loop_ns: u128,
    create_ns: u128,
    /// This repeat's own `loop_ns - create_ns`, taken before any
    /// cross-repeat aggregation (see the reporting in `main`).
    validation_ns: u128,
    chunk_ticks: u64,
    ticks: u32,
    chunks: usize,
    by_kind: BTreeMap<String, u64>,
}

fn run_scenario(
    shared: &Shared<'_>,
    registry: &horizon_world::registry::BlockRegistry,
    def: &ScenarioDef,
    seed: i64,
    ticks: u32,
    radius: i32,
) -> Outcome {
    shared.next_id.set(1);
    let ground = registry
        .default_state(def.ground_block)
        .expect("ground block");
    let dimension = DimensionFacts::of_builtin_level(LevelKey::builtin_or_overworld(def.dimension));
    let world = World {
        s: shared,
        dimension_id: def.dimension.to_owned(),
        dimension,
        biome_name: def.biome.to_owned(),
        ground_y: def.ground_y,
        ground,
        sky: def.sky,
        block_light_v: def.block_light_v,
        darken: def.darken,
        sea: def.sea,
        seed,
        border: horizon_core::geometry::border::BorderGeometry::new(
            [0.0, 0.0],
            59_999_968.0,
            29_999_984,
        )
        .expect("border"),
        positions: vec![def.player],
        entities: RefCell::new(Vec::new()),
        stats: RefCell::new(Stats {
            hash: 0xcbf2_9ce4_8422_2325,
            create_ns: 0,
            created: 0,
        }),
        fin_group: RefCell::new(None),
    };
    let (cx0, cz0) = def.centre;
    let width = (2 * radius + 1) as u32;
    let grid_len = (width * width) as usize;
    // Preset counted mobs, spread deterministically over the grid.
    for &(entity, count) in def.preset {
        for i in 0..count {
            let idx = ((i as usize).wrapping_mul(37).wrapping_add(11)) % grid_len;
            let cx = cx0 - radius + (idx as i32) / (2 * radius + 1);
            let cz = cz0 - radius + (idx as i32) % (2 * radius + 1);
            world.add_preset(
                entity,
                [
                    cx * 16 + ((i as i32 * 7) % 16),
                    def.ground_y + 1,
                    cz * 16 + ((i as i32 * 13) % 16),
                ],
            );
        }
    }
    let mut chunks: Vec<(i32, i32)> = Vec::with_capacity(grid_len);
    for dx in -radius..=radius {
        for dz in -radius..=radius {
            chunks.push((cx0 + dx, cz0 + dz));
        }
    }
    // Each tick starts from this preset world (see the module docs).
    let initial_entities: Vec<Ent> = world.entities.borrow().clone();
    let players = vec![SpawnPlayer {
        position: def.player,
        spectator: false,
    }];
    // Full mode: this grid's chunk count. Small mode walks a 5x5 subset
    // but passes 289 (one player's full natural-spawn square), so the
    // global caps stay representative — at 25 chunks the monster cap
    // would collapse to 70*25/289 = 6 and a preset crowd would saturate
    // it before the first tick.
    let spawnable = if radius == def.radius {
        chunks.len() as i32
    } else {
        289
    };
    let mut random = LegacyRandom::new(seed);
    let mut buffers = SpawnBuffers::default();
    let mut cap_ns: u128 = 0;
    let mut loop_ns: u128 = 0;
    let (mut tries, mut tests, mut starts, mut local_ok, mut local_no) =
        (0u64, 0u64, 0u64, 0u64, 0u64);
    let mut by_kind: BTreeMap<String, u64> = BTreeMap::new();
    for _tick in 0..ticks {
        *world.entities.borrow_mut() = initial_entities.clone();
        *world.fin_group.borrow_mut() = None;
        let snapshot: Vec<Ent> = world.entities.borrow().clone();
        let counted: Vec<Counted<'_>> = snapshot
            .iter()
            .map(|e| Counted {
                entity: &e.entity,
                category: e.category,
                block: e.block,
                is_mob: true,
                persistent: e.persistent,
            })
            .collect();
        let t0 = Instant::now();
        let mut state = SpawnState::new_in(
            &world,
            spawnable,
            players.clone(),
            buffers,
            &counted,
            |cx, cz| {
                cx >= cx0 - radius && cx <= cx0 + radius && cz >= cz0 - radius && cz <= cz0 + radius
            },
        );
        cap_ns += t0.elapsed().as_nanos();
        let categories = state.filtered_categories(true, true);
        let mut spawn_cb = |l: &World, r: &SpawnRequest, rng: &mut LegacyRandom| {
            create_and_finalize(l, r, rng, &mut by_kind)
        };
        let mut trace_cb = |e: Event<'_>| match e {
            Event::Try(..) => tries += 1,
            Event::Test(..) => tests += 1,
            Event::Start(..) => starts += 1,
            Event::Local(_, ok) => {
                if ok {
                    local_ok += 1;
                } else {
                    local_no += 1;
                }
            }
            Event::Categories(_) | Event::Spawn(..) => {}
        };
        let t1 = Instant::now();
        for &chunk in &chunks {
            spawn_selection::spawn_for_chunk(
                &world,
                &mut random,
                &mut state,
                &categories,
                chunk,
                &mut spawn_cb,
                &mut trace_cb,
            );
        }
        loop_ns += t1.elapsed().as_nanos();
        let (_players, buf) = state.into_parts();
        buffers = buf;
    }
    let mut stats = world.stats.borrow_mut();
    mix(&mut stats.hash, random.next_long() as u64);
    mix(&mut stats.hash, world.entities.borrow().len() as u64);
    let hash = stats.hash;
    let create_ns = stats.create_ns;
    let spawns = stats.created;
    drop(stats);
    Outcome {
        hash,
        spawns,
        tries,
        tests,
        starts,
        local_ok,
        local_no,
        cap_ns,
        loop_ns,
        create_ns,
        validation_ns: loop_ns.saturating_sub(create_ns),
        chunk_ticks: chunks.len() as u64 * u64::from(ticks),
        ticks,
        chunks: chunks.len(),
        by_kind,
    }
}

// ---------------------------------------------------------------- creation phase
/// The per-spawn creation cost PR #23885 optimises, isolated: `Mob::new`
/// plus `finalizeSpawn`, dropped each iteration, rotating the same eight
/// common species. Checksum-compared across repeats.
fn run_creation(shared: &Shared<'_>, world: &World<'_>, seed: i64, iters: u32) -> (u128, u64) {
    // Jockeys a finalize creates take ids from the shared counter; reset
    // it so the two determinism repeats create identical mobs.
    shared.next_id.set(1);
    let species = [
        "minecraft:pig",
        "minecraft:cow",
        "minecraft:sheep",
        "minecraft:chicken",
        "minecraft:zombie",
        "minecraft:skeleton",
        "minecraft:spider",
        "minecraft:rabbit",
    ];
    let kinds: Vec<Arc<MobType>> = species
        .iter()
        .map(|name| shared.arcs[*name].clone())
        .collect();
    let mut checksum: u64 = 0xcbf2_9ce4_8422_2325;
    let hard = LocalDifficulty::new(
        3,
        1_512_000,
        3_600_000,
        horizon_client::mobs::spawning::MOON_BRIGHTNESS[0],
    );
    // Timed per iteration, stopped before the checksum mixing: the
    // reported time is Mob::new + finalizeSpawn only (plus one
    // Instant::now pair per spawn, the same on both sides of any
    // comparison), never the bookkeeping that keeps the work alive.
    let mut total_ns: u128 = 0;
    for i in 0..iters {
        let t0 = Instant::now();
        let kind = &kinds[(i as usize) % kinds.len()];
        let mut mob = Mob::new(
            i.wrapping_add(1),
            kind.clone(),
            Vec3::new(0.5, 64.0, 0.5),
            0.0,
        );
        let mut random = LegacyRandom::new(seed.wrapping_add(i64::from(i)));
        let mut fin = Fin { w: world };
        let mut cx = Ctx {
            level: &mut fin,
            random: &mut random,
            difficulty: hard,
            created: Vec::new(),
            jockey_rider: None,
        };
        finalize::finalize(&mut cx, &mut mob, Reason::Natural, None);
        total_ns += t0.elapsed().as_nanos();
        mix_mob(&mut checksum, &mob);
        for c in &cx.created {
            mix_mob(&mut checksum, c);
        }
    }
    (total_ns, checksum)
}

/// The next argument as an option's value. Missing, or another option
/// (`--ticks --json`), is a usage error, never a silent default.
fn next_value(args: &mut std::env::Args, flag: &str) -> String {
    match args.next() {
        Some(v) if !v.starts_with("--") => v,
        other => {
            eprintln!(
                "spawning_bench: {flag} requires a value, got {}",
                other.as_deref().unwrap_or("<missing>")
            );
            std::process::exit(2);
        }
    }
}

fn parse_numeric<T>(args: &mut std::env::Args, flag: &str) -> T
where
    T: std::str::FromStr,
{
    let v = next_value(args, flag);
    v.parse::<T>().unwrap_or_else(|_| {
        eprintln!("spawning_bench: invalid value for {flag}: {v}");
        std::process::exit(2);
    })
}

fn parse_hash(s: &str, flag: &str) -> u64 {
    let hex = s.strip_prefix("0x").unwrap_or(s);
    u64::from_str_radix(hex, 16).unwrap_or_else(|_| {
        eprintln!("spawning_bench: invalid hash for {flag}: {s}");
        std::process::exit(2);
    })
}

fn json_escape(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

fn main() -> horizon_client::Result<()> {
    let mut resources: Option<String> = None;
    let mut json = false;
    let mut small = false;
    let mut ticks: u32 = 60;
    let mut repeats: u32 = 5;
    let mut iters: u32 = 50_000;
    let mut seed: i64 = SEED;
    let mut expected_hashes: Vec<(String, u64)> = Vec::new();
    let mut expected_creation: Option<u64> = None;
    let mut args = std::env::args();
    let _ = args.next();
    while let Some(a) = args.next() {
        match a.as_str() {
            "--json" => json = true,
            "--small" => small = true,
            "--ticks" => ticks = parse_numeric(&mut args, "--ticks"),
            "--repeats" => repeats = parse_numeric(&mut args, "--repeats"),
            "--iters" => iters = parse_numeric(&mut args, "--iters"),
            "--seed" => seed = parse_numeric(&mut args, "--seed"),
            "--expect-hash" => {
                let v = next_value(&mut args, "--expect-hash");
                let (name, hash) = v.split_once('=').unwrap_or_else(|| {
                    eprintln!("spawning_bench: --expect-hash wants NAME=HASH, got {v}");
                    std::process::exit(2);
                });
                if !SCENARIOS.iter().any(|d| d.name == name) {
                    eprintln!("spawning_bench: --expect-hash for unknown scenario {name}");
                    std::process::exit(2);
                }
                expected_hashes.push((name.to_owned(), parse_hash(hash, "--expect-hash")));
            }
            "--expect-creation-checksum" => {
                let v = next_value(&mut args, "--expect-creation-checksum");
                expected_creation = Some(parse_hash(&v, "--expect-creation-checksum"));
            }
            other if !other.starts_with("--") && resources.is_none() => {
                resources = Some(other.to_owned())
            }
            other => {
                eprintln!("unknown argument: {other}");
                std::process::exit(2);
            }
        }
    }
    if small {
        ticks = 1;
        iters = 2_000;
        repeats = 2;
    }
    if ticks == 0 || iters == 0 || repeats == 0 {
        eprintln!("spawning_bench: --ticks, --iters and --repeats must be at least 1");
        std::process::exit(2);
    }
    let root = Path::new(resources.as_deref().ok_or(
        "usage: spawning_bench RESOURCES [--json] [--small] [--ticks N] [--iters N] [--seed N] [--repeats N] [--expect-hash NAME=HASH]... [--expect-creation-checksum HASH]",
    )?);
    let assets = Assets::load(root)?;
    let registry = assets.registry;
    let facts = BlockFacts::load(root, registry)?;
    let resource_root =
        horizon_assets::resource_source::ResourceRoot::directory(root.to_path_buf());
    let data = MobData::load(&resource_root, &facts);
    let defaults = horizon_world::item_defaults::read(root)?;
    let items = Items::tags_only(root, &PackOverlay::NONE, &defaults)?;
    let enchantments = Enchantments::load(root, &defaults)?;
    let types = MobTypes::load(root)?;
    let biomes = Biomes::load(&resource_root)?;
    let structures = StructureSpawns::load(root);
    let collision = collisions::load(root, registry)?;
    let registries = SpawnRegistries::load(root);
    let camel_husk_size = types
        .types
        .get("minecraft:camel_husk")
        .map_or((1.7, 2.375), |t| (t.width as f32, t.height as f32));
    let arcs: HashMap<String, Arc<MobType>> = types
        .types
        .iter()
        .map(|(id, t)| (id.clone(), Arc::new(t.clone())))
        .collect();
    let shared = Shared {
        facts: &facts,
        data: &data,
        block_tags: &items.block_tags,
        types: &types,
        arcs,
        biomes: &biomes,
        structures: &structures,
        collision: &collision,
        air: facts.air,
        registries: &registries,
        enchantments: &enchantments,
        items: &items,
        camel_husk_size,
        next_id: Cell::new(1),
    };

    let best_ns = |vals: &[u128]| *vals.iter().min().expect("at least one repeat");
    let mut results: Vec<(&ScenarioDef, Outcome)> = Vec::new();
    for (idx, def) in SCENARIOS.iter().enumerate() {
        let radius = if small { def.radius.min(2) } else { def.radius };
        let scenario_seed = seed.wrapping_add(1_000_003 * idx as i64);
        let mut runs: Vec<Outcome> = (0..repeats)
            .map(|_| run_scenario(&shared, registry, def, scenario_seed, ticks, radius))
            .collect();
        let first = &runs[0];
        for other in &runs[1..] {
            if first.hash != other.hash
                || first.spawns != other.spawns
                || first.tries != other.tries
                || first.by_kind != other.by_kind
            {
                eprintln!(
                    "spawning_bench: scenario {} is not deterministic: hash {:016x} != {:016x}, spawns {} != {}, tries {} != {}",
                    def.name,
                    first.hash,
                    other.hash,
                    first.spawns,
                    other.spawns,
                    first.tries,
                    other.tries
                );
                std::process::exit(1);
            }
        }
        let caps: Vec<u128> = runs.iter().map(|o| o.cap_ns).collect();
        let loops: Vec<u128> = runs.iter().map(|o| o.loop_ns).collect();
        let creates: Vec<u128> = runs.iter().map(|o| o.create_ns).collect();
        let validations: Vec<u128> = runs.iter().map(|o| o.validation_ns).collect();
        let mut reported = runs.pop().expect("at least one repeat");
        reported.cap_ns = best_ns(&caps);
        reported.loop_ns = best_ns(&loops);
        reported.create_ns = best_ns(&creates);
        // Each reported phase is the minimum of that phase's per-repeat
        // values, validation included: never a difference of two other
        // repeats' minima, which need not come from any timed repeat.
        reported.validation_ns = best_ns(&validations);
        results.push((def, reported));
    }

    // Creation phase over a plains fixture world (as in PR #23885's probe:
    // hard difficulty, fixed position, plausible inhabited time).
    let plains = &SCENARIOS[0];
    let creation_world = World {
        s: &shared,
        dimension_id: plains.dimension.to_owned(),
        dimension: DimensionFacts::of_builtin_level(LevelKey::builtin_or_overworld(
            plains.dimension,
        )),
        biome_name: plains.biome.to_owned(),
        ground_y: plains.ground_y,
        ground: registry
            .default_state(plains.ground_block)
            .expect("ground block"),
        sky: plains.sky,
        block_light_v: plains.block_light_v,
        darken: plains.darken,
        sea: plains.sea,
        seed,
        border: horizon_core::geometry::border::BorderGeometry::new(
            [0.0, 0.0],
            59_999_968.0,
            29_999_984,
        )?,
        positions: vec![plains.player],
        entities: RefCell::new(Vec::new()),
        stats: RefCell::new(Stats::default()),
        fin_group: RefCell::new(None),
    };
    let create_runs: Vec<(u128, u64)> = (0..repeats)
        .map(|_| run_creation(&shared, &creation_world, seed, iters))
        .collect();
    let create_sum = create_runs[0].1;
    if create_runs.iter().any(|&(_, s)| s != create_sum) {
        eprintln!("spawning_bench: creation phase is not deterministic across repeats");
        std::process::exit(1);
    }
    let create_ns = best_ns(&create_runs.iter().map(|&(ns, _)| ns).collect::<Vec<_>>());

    // Baseline gate, only when the caller supplied one: repeat
    // determinism (checked above) cannot tell a behaviour change from a
    // refactor, a supplied baseline can. Mismatch fails before output.
    for (name, want) in &expected_hashes {
        let got = results
            .iter()
            .find(|(d, _)| d.name == name.as_str())
            .map(|(_, o)| o.hash)
            .expect("scenario validated at parse time");
        if got != *want {
            eprintln!(
                "spawning_bench: hash mismatch for {name}: expected {want:016x}, got {got:016x}"
            );
            std::process::exit(1);
        }
    }
    if let Some(want) = expected_creation
        && want != create_sum
    {
        eprintln!(
            "spawning_bench: creation checksum mismatch: expected {want:016x}, got {create_sum:016x}"
        );
        std::process::exit(1);
    }

    let f64_ = |v: u128| v as f64;
    if json {
        let mut out = String::from("{\"bench\":\"spawning\",\"seed\":");
        out.push_str(&seed.to_string());
        out.push_str(&format!(",\"small\":{small},\"creation\":{{\"iters\":{iters},\"ns\":{create_ns},\"ns_per_spawn\":{:.1},\"checksum\":\"{create_sum:016x}\"}},\"scenarios\":[", f64_(create_ns) / f64::from(iters.max(1))));
        for (i, (def, o)) in results.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            let validation_ns = o.validation_ns;
            out.push_str(&format!(
                "{{\"name\":\"{}\",\"dimension\":\"{}\",\"biome\":\"{}\",\"sky\":{},\"ticks\":{},\"chunks\":{},\"chunk_ticks\":{},\"tries\":{},\"tests\":{},\"starts\":{},\"local_ok\":{},\"local_no\":{},\"spawns\":{},\"cap_counting_ns\":{},\"spawn_loop_ns\":{},\"validation_ns\":{},\"creation_finalize_ns\":{},\"creation_ns_per_spawn\":{:.1},\"hash\":\"{:016x}\",\"by_kind\":{{",
                json_escape(def.name),
                json_escape(def.dimension),
                json_escape(def.biome),
                def.sky,
                o.ticks,
                o.chunks,
                o.chunk_ticks,
                o.tries,
                o.tests,
                o.starts,
                o.local_ok,
                o.local_no,
                o.spawns,
                o.cap_ns,
                o.loop_ns,
                validation_ns,
                o.create_ns,
                if o.spawns > 0 { f64_(o.create_ns) / o.spawns as f64 } else { 0.0 },
                o.hash,
            ));
            for (j, (kind, n)) in o.by_kind.iter().enumerate() {
                if j > 0 {
                    out.push(',');
                }
                out.push_str(&format!("\"{}\":{}", json_escape(kind), n));
            }
            out.push_str("}}");
        }
        out.push_str("]}\n");
        print!("{out}");
        return Ok(());
    }

    for (def, o) in &results {
        let validation_ns = o.validation_ns;
        let per_chunk_tick = |ns: u128| f64_(ns) / o.chunk_ticks.max(1) as f64;
        println!(
            "{} hash={:016x} spawns={} tries={} tests={} starts={} local_ok={} local_no={} \
             cap_ns_per_tick={:.0} loop_ns_per_chunk_tick={:.0} validation_ns_per_chunk_tick={:.0} \
             creation_ns={} creation_ns_per_spawn={:.0} kinds={:?}",
            def.name,
            o.hash,
            o.spawns,
            o.tries,
            o.tests,
            o.starts,
            o.local_ok,
            o.local_no,
            f64_(o.cap_ns) / f64::from(o.ticks.max(1)),
            per_chunk_tick(o.loop_ns),
            per_chunk_tick(validation_ns),
            o.create_ns,
            if o.spawns > 0 {
                f64_(o.create_ns) / o.spawns as f64
            } else {
                0.0
            },
            o.by_kind,
        );
    }
    println!(
        "creation iters={} ns_per_spawn={:.1} checksum={:016x}",
        iters,
        f64_(create_ns) / f64::from(iters.max(1)),
        create_sum,
    );
    Ok(())
}
