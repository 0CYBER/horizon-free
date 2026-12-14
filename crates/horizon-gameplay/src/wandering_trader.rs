//! `WanderingTraderSpawner`'s clock and the `WanderingTraderData` saved with the world.
use crate::custom_spawner::CustomSpawnerLevel;
use horizon_client::{
    blocks::BlockFacts,
    collisions::SceneCollisions,
    mobs::{Species, leash::Holder, spawn_rules, trader},
    world::World,
};
use horizon_core::{geometry::Vec3, nbt::Tag, position::BlockPos, random::RandomSource};
use horizon_world::{block_collision::BlockCollisionRegistry, collision_context::CollisionContext};

const TICK_DELAY: i32 = 1200;
const SPAWN_DELAY: i32 = 24000;
const MIN_CHANCE: i32 = 25;
const MAX_CHANCE: i32 = 75;
const ATTEMPTS: i32 = 10;

/// What the spawner calls on its level beyond [`CustomSpawnerLevel`]: the game's own trader
/// methods, which mods target. Each runs the function of this module of the same name.
pub trait TraderLevel: CustomSpawnerLevel {
    /// `WanderingTraderSpawner.spawn` ([`spawn`]).
    fn spawn_trader(&mut self) -> bool;
    /// `tryToSpawnLlamaFor` ([`spawn_llama`]).
    fn spawn_trader_llama(&mut self, trader: u32, radius: i32);
    /// `findSpawnPositionNear` ([`find_spawn_near`]).
    fn find_trader_spawn_near(&mut self, reference: [i32; 3], radius: i32) -> Option<[i32; 3]>;
    /// `hasEnoughSpace` ([`has_space`]).
    fn trader_has_space(&self, pos: [i32; 3]) -> bool;
    /// `PoiManager.find` of a bell within `range` blocks ([`nearest_bell`]).
    fn nearest_bell(&self, from: [i32; 3], range: i32) -> Option<[i32; 3]>;
}

/// The spawner's clock and the `WanderingTraderData` saved with the world.
pub struct Spawner {
    tick_delay: i32,
    spawn_delay: i32,
    chance: i32,
    loaded: bool,
    dirty: bool,
}
impl Default for Spawner {
    fn default() -> Self {
        Self {
            tick_delay: TICK_DELAY,
            spawn_delay: SPAWN_DELAY,
            chance: MIN_CHANCE,
            loaded: false,
            dirty: false,
        }
    }
}
impl Spawner {
    pub fn is_loaded(&self) -> bool {
        self.loaded
    }
    /// Reads the file's `data` compound (`None` when there is no file).
    pub fn load(&mut self, data: Option<&Tag>) {
        let get = |k: &str, d: i32| match data.and_then(|d| d.get(k)) {
            Some(Tag::Int(v)) => *v,
            _ => d,
        };
        self.spawn_delay = get("spawn_delay", SPAWN_DELAY);
        self.chance = get("spawn_chance", MIN_CHANCE);
        self.loaded = true;
    }
    /// The file to write, `None` unless loaded and changed.
    pub fn to_save(&self) -> Option<Tag> {
        if !self.loaded || !self.dirty {
            return None;
        }
        Some(Tag::compound([
            (
                "data",
                Tag::compound([
                    ("spawn_delay", Tag::Int(self.spawn_delay)),
                    ("spawn_chance", Tag::Int(self.chance)),
                ]),
            ),
            ("DataVersion", Tag::Int(horizon_core::version::DATA_VERSION)),
        ]))
    }
    /// The file was written.
    pub fn saved(&mut self) {
        self.dirty = false;
    }
    /// One tick of the countdowns: the chance to roll against once the spawn delay runs out.
    pub fn due(&mut self) -> Option<i32> {
        self.tick_delay -= 1;
        if self.tick_delay > 0 {
            return None;
        }
        self.tick_delay = TICK_DELAY;
        self.spawn_delay -= TICK_DELAY;
        self.dirty = true;
        if self.spawn_delay > 0 {
            return None;
        }
        self.spawn_delay = SPAWN_DELAY;
        let chance = self.chance;
        self.chance = (chance + 25).clamp(MIN_CHANCE, MAX_CHANCE);
        Some(chance)
    }
    /// A trader appeared: the chance starts over.
    pub fn spawned(&mut self) {
        self.chance = MIN_CHANCE;
    }
    /// The level-wide half of `WanderingTraderSpawner.tick`: the clock and the roll against the
    /// chance. True when a spawn attempt is due; the attempt is [`spawn`] on a level that holds
    /// players, and [`Spawner::spawned`] follows when it succeeded.
    pub fn attempt_due(&mut self, random: &mut impl RandomSource) -> bool {
        let Some(chance) = self.due() else {
            return false;
        };
        random.next_int_bound(100).unwrap_or(100) <= chance
    }
    /// `WanderingTraderSpawner.tick` once its data is loaded: the clock,
    /// the chance, then the spawn.
    pub fn tick(&mut self, l: &mut impl TraderLevel) {
        if self.attempt_due(&mut l.parts().world.random) && l.spawn_trader() {
            self.spawned();
        }
    }
}

/// `WanderingTraderSpawner.spawn`.
pub fn spawn(l: &mut impl TraderLevel) -> bool {
    // ServerLevel.getRandomPlayer: one of the living players, drawn
    // from the level random.
    let alive: Vec<Vec3> = l
        .players()
        .into_iter()
        .filter(|p| p.alive)
        .map(|p| p.position)
        .collect();
    if alive.is_empty() {
        return true;
    }
    let random = &mut l.parts().world.random;
    let pick = random.next_int_bound(alive.len() as i32).unwrap_or(0);
    let p = alive[pick as usize];
    if random.next_int_bound(10).unwrap_or(1) != 0 {
        return false;
    }
    let player_pos = [p.x.floor() as i32, p.y.floor() as i32, p.z.floor() as i32];
    let reference = l.nearest_bell(player_pos, 48).unwrap_or(player_pos);
    let Some(pos) = l.find_trader_spawn_near(reference, 48) else {
        return false;
    };
    if !l.trader_has_space(pos) {
        return false;
    }
    if l.chunk_biome_has("minecraft:without_wandering_trader_spawns", pos) {
        return false;
    }
    let at = [
        f64::from(pos[0]) + 0.5,
        f64::from(pos[1]),
        f64::from(pos[2]) + 0.5,
    ];
    // `EntityType.spawn(level, pos, EVENT)` leaves the trader without
    // `PersistenceRequired`: it counts toward the creature cap, stays through
    // `removeWhenFarAway` (false) and leaves through its despawn delay.
    let Some(id) = l.spawn_mob(
        "minecraft:wandering_trader",
        at,
        false,
        spawn_rules::Reason::Event,
    ) else {
        return false;
    };
    for _ in 0..2 {
        l.spawn_trader_llama(id, 4);
    }
    if let Some(m) = l.parts().mobs.iter_mut().find(|m| m.id == id) {
        trader::start_visit(m, reference);
    }
    true
}

/// `tryToSpawnLlamaFor`: a trader llama near the trader, on its lead.
pub fn spawn_llama(l: &mut impl TraderLevel, trader: u32, radius: i32) {
    let Some(at) = l.parts().mobs.iter().find(|m| m.id == trader).map(|m| {
        [
            m.position.x.floor() as i32,
            m.position.y.floor() as i32,
            m.position.z.floor() as i32,
        ]
    }) else {
        return;
    };
    let Some(pos) = l.find_trader_spawn_near(at, radius) else {
        return;
    };
    let spot = [
        f64::from(pos[0]) + 0.5,
        f64::from(pos[1]),
        f64::from(pos[2]) + 0.5,
    ];
    if let Some(id) = l.spawn_mob(
        "minecraft:trader_llama",
        spot,
        false,
        spawn_rules::Reason::Event,
    ) && let Some(m) = l.parts().mobs.iter_mut().find(|m| m.id == id)
    {
        // EntitySpawnReason.EVENT: grown up.
        m.extra.age = 0;
        m.extra.leash = Some(Holder::Mob(trader));
    }
}

/// `findSpawnPositionNear`: ten tries at a column near the reference
/// where the trader could stand.
pub fn find_spawn_near(
    l: &mut impl CustomSpawnerLevel,
    reference: [i32; 3],
    radius: i32,
) -> Option<[i32; 3]> {
    for _ in 0..ATTEMPTS {
        let world = l.parts().world;
        let x = reference[0] + world.random.next_int_bound(radius * 2).unwrap_or(0) - radius;
        let z = reference[2] + world.random.next_int_bound(radius * 2).unwrap_or(0) - radius;
        if !world.loaded(x, z) {
            continue;
        }
        let y = l.motion_top(x, z);
        if l.is_spawn_position_ok(
            "minecraft:wandering_trader",
            Species::WanderingTrader,
            [x, y, z],
        ) {
            return Some([x, y, z]);
        }
    }
    None
}

/// `WanderingTraderSpawner.hasEnoughSpace`: every block of the 2 by 3 by 2 box from `pos` has an
/// empty collision shape (`BlockState.getCollisionShape(level, pos)`, the empty context), so a
/// slab, fence, carpet or bed in it refuses the spot as a full block does.
pub fn has_space(world: &World, collision: &BlockCollisionRegistry<'_>, pos: [i32; 3]) -> bool {
    let mut scene = SceneCollisions {
        world,
        binding: collision,
        subject: None,
    };
    (0..=1).all(|dx| {
        (0..=2).all(|dy| {
            (0..=1).all(|dz| {
                let p = BlockPos::new(pos[0] + dx, pos[1] + dy, pos[2] + dz);
                collision
                    .collision_shape_with_context(
                        &mut scene,
                        world.block(p.x, p.y, p.z),
                        p,
                        &CollisionContext::empty(false),
                    )
                    .is_ok_and(|shape| shape.is_empty())
            })
        })
    })
}

/// `PoiManager.find(MEETING, any, from, range, ANY)`, as `WanderingTraderSpawner.spawn` asks it:
/// the first bell [`find_first_poi`] meets within the sphere of `range` blocks, not the closest.
pub fn nearest_bell(
    world: &World,
    facts: &BlockFacts,
    from: [i32; 3],
    range: i32,
) -> Option<[i32; 3]> {
    find_first_poi(from, range, |qx, qz| {
        world.chunks.get(&(qx, qz)).map_or_else(Vec::new, |chunk| {
            chunk
                .blocks_where(|state| &*facts.get(state).name == "minecraft:bell")
                .into_iter()
                .map(|p| [p.x, p.y, p.z])
                .collect()
        })
    })
}

/// `PoiManager.find` over `getInRange`: the chunks of `getInSquare`
/// (`ChunkPos.rangeClosed`, from the north-west, x fastest), each chunk's sections from the bottom
/// up (`getInChunk`), each section's records in its `HashSet`'s order ([`hash_set_order`]); the
/// first with `distSqr(center) <= radius²`. `chunk_pois` lists a chunk's POIs section by section
/// from the bottom.
pub fn find_first_poi(
    center: [i32; 3],
    radius: i32,
    mut chunk_pois: impl FnMut(i32, i32) -> Vec<[i32; 3]>,
) -> Option<[i32; 3]> {
    let r2 = i64::from(radius) * i64::from(radius);
    let dist_sqr = |p: [i32; 3]| {
        (0..3)
            .map(|i| (i64::from(p[i]) - i64::from(center[i])).pow(2))
            .sum::<i64>()
    };
    let chunks = radius.div_euclid(16) + 1;
    let (cx, cz) = (center[0] >> 4, center[2] >> 4);
    for qz in cz - chunks..=cz + chunks {
        for qx in cx - chunks..=cx + chunks {
            let pois = chunk_pois(qx, qz);
            for section in pois.chunk_by(|a, b| a[1] >> 4 == b[1] >> 4) {
                if let Some(p) = hash_set_order(section)
                    .into_iter()
                    .find(|&p| dist_sqr(p) <= r2)
                {
                    return Some(p);
                }
            }
        }
    }
    None
}

/// The order a `java.util.HashSet` of one section's `PoiRecord`s iterates them in (`PoiSection`'s
/// `byType` sets, hashed by `BlockPos.hashCode`): by bucket, at the table size the set grew to for
/// that many records, then in the order given (vanilla's insertion order, which this can't know).
fn hash_set_order(records: &[[i32; 3]]) -> Vec<[i32; 3]> {
    let mut capacity = 16usize;
    while records.len() * 4 > capacity * 3 {
        capacity *= 2;
    }
    let bucket = |p: &[i32; 3]| {
        // Vec3i.hashCode, then HashMap.hash's spread.
        let h = p[1]
            .wrapping_add(p[2].wrapping_mul(31))
            .wrapping_mul(31)
            .wrapping_add(p[0]);
        let h = h ^ ((h as u32) >> 16) as i32;
        h as u32 as usize & (capacity - 1)
    };
    let mut out = records.to_vec();
    out.sort_by_key(bucket);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ticks_until_due(s: &mut Spawner, n: u32) -> Vec<(u32, i32)> {
        (1..=n).filter_map(|t| s.due().map(|c| (t, c))).collect()
    }

    /// A table of three states: air (no shape), stone (a full block) and a bottom slab.
    fn collision_fixture() -> BlockCollisionRegistry<'static> {
        use horizon_core::geometry::{Aabb, Axis, VoxelShape};
        use horizon_world::{collision::CachedCollisionRegistry, registry::BlockRegistry};
        fn shape_tag(shape: &VoxelShape) -> Tag {
            let sizes = shape.sizes();
            let mut bits = Vec::new();
            for z in 0..sizes[2] {
                for y in 0..sizes[1] {
                    for x in 0..sizes[0] {
                        bits.push(u8::from(shape.is_full(x as i32, y as i32, z as i32)));
                    }
                }
            }
            let (min, max) = shape.discrete_bounds();
            let axes = shape.cube_coordinate_axes();
            let mut fields = vec![
                ("occupied", Tag::ByteArray(bits)),
                ("cube", Tag::Byte(i8::from(shape.is_cube()))),
                (
                    "cube_axes",
                    Tag::Byte((0..3).fold(0, |m, i| m | (i8::from(axes[i]) << i))),
                ),
                ("discrete_min", Tag::IntArray(min.to_vec())),
                ("discrete_max", Tag::IntArray(max.to_vec())),
            ];
            for (axis, name) in [(Axis::X, "x"), (Axis::Y, "y"), (Axis::Z, "z")] {
                let coords = shape.coordinates(axis).iter();
                fields.push((
                    name,
                    Tag::LongArray(coords.map(|v| v.to_bits() as i64).collect()),
                ));
            }
            Tag::compound(fields)
        }
        let names = ["minecraft:air", "minecraft:stone", "minecraft:oak_slab"];
        let states = || Tag::List(names.iter().map(|n| Tag::String((*n).into())).collect());
        // The collision table borrows the registry for the test's life.
        let registry: &'static BlockRegistry = Box::leak(Box::new(
            BlockRegistry::from_nbt(&Tag::compound([
                ("DataVersion", Tag::Int(horizon_world::DATA_VERSION)),
                ("states", states()),
                (
                    "defaults",
                    Tag::Compound(
                        names
                            .iter()
                            .enumerate()
                            .map(|(i, n)| ((*n).into(), Tag::Int(i as i32)))
                            .collect(),
                    ),
                ),
            ]))
            .unwrap(),
        ));
        let slab = VoxelShape::from_box(Aabb::new(Vec3::ZERO, Vec3::new(1.0, 0.5, 1.0))).unwrap();
        let table = Tag::compound([
            ("DataVersion", Tag::Int(horizon_world::DATA_VERSION)),
            ("states", states()),
            (
                "shapes",
                Tag::List(
                    [VoxelShape::empty(), VoxelShape::block(), slab]
                        .iter()
                        .map(shape_tag)
                        .collect(),
                ),
            ),
            ("cached_shapes", Tag::IntArray(vec![0, 1, 2])),
        ]);
        let cached = CachedCollisionRegistry::from_nbt(&table, registry).unwrap();
        BlockCollisionRegistry::new(std::sync::Arc::new(cached)).unwrap()
    }

    #[test]
    fn a_slab_in_the_box_refuses_the_spot_as_a_full_block_does() {
        use horizon_client::chunk::Chunk;
        use horizon_world::registry::BlockStateId;
        let collision = collision_fixture();
        let with = |cell: Option<([i32; 3], u32)>| {
            let mut world = World::new(BlockStateId(0), 0);
            world
                .chunks
                .insert((0, 0), std::sync::Arc::new(Chunk::empty(0, 0)));
            if let Some((p, state)) = cell {
                world.set(p[0], p[1], p[2], BlockStateId(state)).unwrap();
            }
            has_space(&world, &collision, [4, 64, 4])
        };
        assert!(with(None));
        // The top layer of the box, two blocks up, and the far corner of it.
        assert!(!with(Some(([5, 66, 5], 2))), "slab");
        assert!(!with(Some(([4, 64, 4], 1))), "stone");
        // Outside the box.
        assert!(with(Some(([6, 64, 4], 1))));
    }

    #[test]
    fn the_chance_grows_by_25_each_delay_up_to_75_and_a_spawn_resets_it() {
        let mut s = Spawner::default();
        s.load(Some(&Tag::compound([
            ("spawn_delay", Tag::Int(1200)),
            ("spawn_chance", Tag::Int(75)),
        ])));
        assert_eq!(ticks_until_due(&mut s, 1200), vec![(1200, 75)]);
        assert_eq!(s.chance, 75);
        s.spawned();
        assert_eq!(s.chance, 25);
        // 24000 ticks to the next roll, 25 then 50.
        assert_eq!(ticks_until_due(&mut s, 24000), vec![(24000, 25)]);
        assert_eq!(s.chance, 50);
    }

    #[test]
    fn only_a_loaded_and_changed_spawner_saves() {
        let mut s = Spawner::default();
        assert!(s.to_save().is_none());
        s.load(None);
        assert!(s.to_save().is_none());
        ticks_until_due(&mut s, 1200);
        let saved = s.to_save().expect("changed");
        let data = saved.get("data").expect("data");
        assert_eq!(data.get("spawn_delay"), Some(&Tag::Int(22800)));
        assert_eq!(data.get("spawn_chance"), Some(&Tag::Int(25)));
        s.saved();
        assert!(s.to_save().is_none());
    }

    /// The POIs of the chunk at `(qx, qz)` among `bells`, sections from the bottom.
    fn bells_in(bells: &[[i32; 3]], qx: i32, qz: i32) -> Vec<[i32; 3]> {
        let mut found: Vec<_> = bells
            .iter()
            .copied()
            .filter(|p| (p[0] >> 4, p[2] >> 4) == (qx, qz))
            .collect();
        found.sort_by_key(|p| p[1] >> 4);
        found
    }

    #[test]
    fn the_first_bell_in_chunk_order_wins_over_a_nearer_one() {
        let player = [8, 64, 8];
        // 10 blocks south, and about 40 north-west in a chunk further north.
        let bells = [[8, 64, 18], [-20, 64, -20]];
        assert_eq!(
            find_first_poi(player, 48, |x, z| bells_in(&bells, x, z)),
            Some([-20, 64, -20])
        );
    }

    #[test]
    fn a_bell_in_the_cube_but_outside_the_sphere_is_skipped() {
        let player = [8, 64, 8];
        // 40 east and 40 up: √3200 ≈ 56.6 blocks, though within 48 on each axis.
        let far = [[48, 104, 8]];
        assert_eq!(
            find_first_poi(player, 48, |x, z| bells_in(&far, x, z)),
            None
        );
        // It doesn't hide a bell inside the sphere in a later chunk.
        let both = [[48, 104, 8], [8, 64, 40]];
        assert_eq!(
            find_first_poi(player, 48, |x, z| bells_in(&both, x, z)),
            Some([8, 64, 40])
        );
    }

    #[test]
    fn bells_of_one_section_come_in_java_hash_set_order() {
        // Expected orders from java.util.HashSet over records hashed like BlockPos (jshell, JDK 25).
        let pair = [[5, 64, 0], [0, 64, 1]];
        assert_eq!(
            find_first_poi([5, 64, 5], 48, |x, z| bells_in(&pair, x, z)),
            Some([0, 64, 1])
        );
        let section: Vec<[i32; 3]> = (0..14).map(|i| [i * 3 % 16, 64 + i / 5, i % 4]).collect();
        assert_eq!(
            hash_set_order(&section),
            vec![
                [0, 64, 0],
                [1, 66, 3],
                [4, 66, 0],
                [2, 65, 2],
                [3, 64, 1],
                [7, 66, 1],
                [5, 65, 3],
                [8, 65, 0],
                [6, 64, 2],
                [11, 65, 1],
                [9, 64, 3],
                [12, 64, 0],
                [14, 66, 2],
                [15, 65, 1],
            ]
        );
    }
}
