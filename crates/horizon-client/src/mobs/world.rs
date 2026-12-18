//! What mobs read from the level: block solidity, ray clipping for line of
//! sight (`ClipContext.Block.COLLIDER`), sky visibility, light-dependent
//! values and the positions of other entities.
use super::{MobWorld, Seen, Species, Who, data};
use crate::{
    blocks::{BlockFacts, Fluid},
    collisions::SceneCollisions,
};
use horizon_core::{
    geometry::{
        Aabb, ShapeOp, TraversalStep, Vec3, VoxelShape, block_floor_height, traverse_blocks,
        traverse_blocks_skipping,
    },
    position::BlockPos,
};
use horizon_world::{
    block_collision::{BlockCollisionRegistry, DynamicCollisionWorld},
    registry::BlockStateId,
};

/// Where a target entity is this tick.
#[derive(Clone, Copy, Debug)]
pub struct TargetInfo {
    pub position: Vec3,
    pub eye_y: f64,
    pub bounds: Aabb,
    /// `LivingEntity.getHitbox`: `bounds` cut below the seat of a rider.
    pub hitbox: Aabb,
    pub alive: bool,
    pub can_be_seen_as_enemy: bool,
    pub is_player: bool,
    pub creative: bool,
    /// `isPassenger`.
    pub passenger: bool,
}
thread_local! {
    static NEAR_BUF_POOL: std::cell::RefCell<Vec<Vec<u32>>> = const { std::cell::RefCell::new(Vec::new()) };
    static NEARBY_BUF_POOL: std::cell::RefCell<Vec<Vec<(f64, u32)>>> = const { std::cell::RefCell::new(Vec::new()) };
}

fn take_near_buf() -> Vec<u32> {
    let mut buf = NEAR_BUF_POOL.with(|pool| {
        pool.try_borrow_mut()
            .ok()
            .and_then(|mut p| p.pop())
            .unwrap_or_default()
    });
    buf.clear();
    buf
}

fn give_near_buf(mut buf: Vec<u32>) {
    buf.clear();
    if buf.capacity() > 4096 {
        return;
    }
    NEAR_BUF_POOL.with(|pool| {
        if let Ok(mut pool) = pool.try_borrow_mut()
            && pool.len() < 8
        {
            pool.push(buf);
        }
    });
}

fn take_nearby_buf() -> Vec<(f64, u32)> {
    let mut buf = NEARBY_BUF_POOL.with(|pool| {
        pool.try_borrow_mut()
            .ok()
            .and_then(|mut p| p.pop())
            .unwrap_or_default()
    });
    buf.clear();
    buf
}

fn give_nearby_buf(mut buf: Vec<(f64, u32)>) {
    buf.clear();
    if buf.capacity() > 4096 {
        return;
    }
    NEARBY_BUF_POOL.with(|pool| {
        if let Ok(mut pool) = pool.try_borrow_mut()
            && pool.len() < 8
        {
            pool.push(buf);
        }
    });
}

pub struct NearbyIter<'a> {
    others: &'a [Seen],
    entries: Vec<(f64, u32)>,
    pos: usize,
}

impl<'a> Iterator for NearbyIter<'a> {
    type Item = &'a Seen;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        let &(_, idx) = self.entries.get(self.pos)?;
        self.pos += 1;
        Some(&self.others[idx as usize])
    }

    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        let rem = self.entries.len().saturating_sub(self.pos);
        (rem, Some(rem))
    }
}

impl Drop for NearbyIter<'_> {
    fn drop(&mut self) {
        let entries = std::mem::take(&mut self.entries);
        if entries.capacity() > 0 {
            give_nearby_buf(entries);
        }
    }
}

/// What `push_entities` pushes: who, where, whether it rides a vehicle (`Entity.isPassenger`),
/// whether it shares the pusher's root vehicle (`isPassengerOfSameVehicle`), whether it is
/// itself a vehicle, and whether it is sleeping (the snapshot's flag; the player's is re-read
/// in the loop).
pub(super) type PushTarget = (Who, Vec3, bool, bool, bool, bool);
thread_local! {
    static PUSH_TARGETS: std::cell::RefCell<Vec<PushTarget>> = const { std::cell::RefCell::new(Vec::new()) };
}
/// This thread's list for `push_entities`, empty: a crowd would otherwise allocate one for
/// every mob on every tick. Taken out, so a call that reaches it again meanwhile gets its own.
pub(super) fn take_push_targets() -> Vec<PushTarget> {
    let mut targets = PUSH_TARGETS.with(|t| std::mem::take(&mut *t.borrow_mut()));
    targets.clear();
    targets
}
/// Keep `targets` for the next [`take_push_targets`].
pub(super) fn give_push_targets(targets: Vec<PushTarget>) {
    PUSH_TARGETS.with(|t| *t.borrow_mut() = targets);
}

pub struct NearIter<'a> {
    others: &'a [Seen],
    indices: Option<Vec<u32>>,
    pos: usize,
    fallback: Option<std::slice::Iter<'a, Seen>>,
}

impl<'a> Iterator for NearIter<'a> {
    type Item = &'a Seen;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        if let Some(indices) = &self.indices
            && self.pos < indices.len()
        {
            let idx = indices[self.pos];
            self.pos += 1;
            return Some(&self.others[idx as usize]);
        }
        if let Some(all) = &mut self.fallback {
            return all.next();
        }
        None
    }

    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        if let Some(indices) = &self.indices {
            let rem = indices.len().saturating_sub(self.pos);
            (rem, Some(rem))
        } else if let Some(all) = &self.fallback {
            all.size_hint()
        } else {
            (0, Some(0))
        }
    }
}

impl Drop for NearIter<'_> {
    fn drop(&mut self) {
        if let Some(mut buf) = self.indices.take() {
            buf.clear();
            NEAR_BUF_POOL.with(|pool| {
                if let Ok(mut pool) = pool.try_borrow_mut()
                    && pool.len() < 8
                {
                    pool.push(buf);
                }
            });
        }
    }
}

/// Chunk and section cache for raycast block traversals.
/// Caches the current section to avoid section index checks and hashmap lookups
/// for consecutive voxels in the same 16x16x16 section.
#[derive(Default)]
struct RaycastBlockCache<'b> {
    chunks: [Option<((i32, i32), Option<&'b crate::chunk::Chunk>)>; 4],
    section_key: (i32, i32, i32),
    section: Option<&'b crate::chunk::Section>,
    section_uniform_air: bool,
    /// The section's palette holds no state the traversal's miss predicate
    /// rejects (see [`Self::block_clear`]): every cell in it misses.
    section_clear: bool,
}

impl<'a> MobWorld<'a> {
    /// Creates a lightweight view for creature despawn evaluation without entity collections.
    pub fn despawn_view(&self) -> MobWorld<'a> {
        MobWorld {
            others: &[],
            others_grid: None,
            others_index: None,
            others_villagers: None,
            village: None,
            species_slots: None,
            others_solid: None,
            player: None,
            teams: std::sync::Arc::clone(&self.teams),
            ..self.clone()
        }
    }
}

/// Single non-spectator player position helper for creature ticking despawn checks.
pub fn single_player_pos(players: impl IntoIterator<Item = (Vec3, bool)>) -> Option<Option<Vec3>> {
    let mut non_spec = players.into_iter().filter(|(_, spec)| !*spec);
    match (non_spec.next(), non_spec.next()) {
        (Some((pos, _)), None) => Some(Some(pos)),
        (None, _) => Some(None),
        _ => None,
    }
}

impl<'b> RaycastBlockCache<'b> {
    #[inline]
    fn new() -> Self {
        Self {
            chunks: [None, None, None, None],
            section_key: (i32::MIN, i32::MIN, i32::MIN),
            section: None,
            section_uniform_air: false,
            section_clear: false,
        }
    }

    /// Whether every cell of the current section misses the traversal that
    /// loaded it with a miss predicate (uniform air, or a palette with no
    /// state the predicate rejects).
    #[inline]
    fn section_skips(&self) -> bool {
        self.section_uniform_air || self.section_clear
    }

    #[inline]
    fn block(&mut self, world: &'b crate::world::World, x: i32, y: i32, z: i32) -> BlockStateId {
        self.block_inner(world, x, y, z, None)
    }

    /// [`Self::block`] for a traversal whose visitor misses exactly on
    /// states satisfying `miss`: a section whose palette holds no other
    /// state is reported clear ([`Self::section_skips`]) and reads as air,
    /// so the visitor can step over the whole section.
    #[inline]
    fn block_clear(
        &mut self,
        world: &'b crate::world::World,
        x: i32,
        y: i32,
        z: i32,
        miss: &impl Fn(BlockStateId) -> bool,
    ) -> BlockStateId {
        self.block_inner(world, x, y, z, Some(miss))
    }

    fn block_inner(
        &mut self,
        world: &'b crate::world::World,
        x: i32,
        y: i32,
        z: i32,
        miss: Option<&dyn Fn(BlockStateId) -> bool>,
    ) -> BlockStateId {
        let (cx, cy, cz) = (x >> 4, y >> 4, z >> 4);
        if (cx, cy, cz) == self.section_key {
            if self.section_skips() {
                return world.air;
            }
            if let Some(sec) = self.section {
                return BlockStateId(sec.get(crate::chunk::index(x & 15, y, z & 15)));
            }
            return world.air;
        }

        self.section_key = (cx, cy, cz);
        self.section_clear = false;
        let slot = ((cx as usize).wrapping_mul(5) ^ (cz as usize)) & 3;
        let chunk = match self.chunks[slot] {
            Some(((ccx, ccz), c)) if ccx == cx && ccz == cz => c,
            _ => {
                let c = world.chunks.get(&(cx, cz)).map(|c| c.as_ref());
                self.chunks[slot] = Some(((cx, cz), c));
                c
            }
        };

        match chunk {
            Some(c) => match c.section_index(y) {
                Some(s) => {
                    let sec = c.sections[s].as_ref();
                    self.section = Some(sec);
                    self.section_uniform_air = sec.is_uniform(world.air.0);
                    // A global palette has no short list to scan; stay
                    // conservative there (the cells still read normally).
                    self.section_clear = match miss {
                        Some(miss) if !sec.blocks.is_global() => {
                            !sec.blocks.maybe_has(|v| !miss(BlockStateId(v)))
                        }
                        _ => false,
                    };
                    if self.section_skips() {
                        world.air
                    } else {
                        BlockStateId(sec.get(crate::chunk::index(x & 15, y, z & 15)))
                    }
                }
                None => {
                    self.section = None;
                    self.section_uniform_air = true;
                    world.air
                }
            },
            None => {
                self.section = None;
                self.section_uniform_air = true;
                world.air
            }
        }
    }
}

mod nearby;

impl MobWorld<'_> {
    /// `Level.getEntity(uuid)`: the entity a UUID a mob stored names, while it
    /// is in the level. Nothing when this world keeps no entity UUIDs, or when
    /// nothing loaded answers to it.
    pub fn who_by_uuid(&self, uuid: [i32; 4]) -> Option<Who> {
        self.who_lookup?.who_by_uuid(uuid)
    }
    /// `LivingEntity.setPosToBed` / `AbstractBedBlock.getSleepHeight`: the
    /// same part selection and outline-height math as Game's bed route.
    pub(super) fn sleeping_position(&self, head: [i32; 3]) -> Option<Vec3> {
        use crate::bed_geometry::{SleepOn, pos_to_bed, shape_top, slept_on};
        let state = self.world.block(head[0], head[1], head[2]);
        let facts = self.facts.get(state);
        if !facts.has_class("AbstractBedBlock") {
            return None;
        }
        let part = self.prop(head[0], head[1], head[2], "part")?;
        if !matches!(part, "head" | "foot") {
            return None;
        }
        let facing = self.prop(head[0], head[1], head[2], "facing")?;
        if !matches!(facing, "north" | "south" | "east" | "west") {
            return None;
        }
        let forward = crate::stand_up::bed_forward(Some(facing));
        let foot = [head[0] - forward[0], head[1], head[2] - forward[2]];
        let on = slept_on(
            &facts.name,
            Some(part),
            Some((
                self.block_name(foot[0], foot[1], foot[2]),
                self.prop(foot[0], foot[1], foot[2], "part"),
            )),
        )?;
        let at = match on {
            SleepOn::Head => head,
            SleepOn::Foot => foot,
        };
        let outline = self.facts.get(self.world.block(at[0], at[1], at[2]));
        // Bed outlines are static. Without an offset context, do not invent
        // a position for a custom outline that requires one.
        if outline.outline_offset {
            return None;
        }
        let boxes: Vec<[f64; 6]> = outline
            .outline
            .iter()
            .map(|b| std::array::from_fn(|i| f64::from(at[i % 3]) + b[i]))
            .collect();
        shape_top(boxes, f64::from(at[1])).map(|height| pos_to_bed(head, height))
    }
    /// The biome's base temperature at a position.
    pub fn temperature(&self, x: i32, y: i32, z: i32) -> f32 {
        self.world
            .chunks
            .get(&(x >> 4, z >> 4))
            .map_or(0.8, |c| self.biomes.get(c.biome(x, y, z)).temperature)
    }
    /// `Heightmap.Types.MOTION_BLOCKING`: above the highest blocking block.
    pub fn motion_blocking_height(&self, x: i32, z: i32) -> i32 {
        let top = self.world.top_y();
        (self.world.bottom_y()..top)
            .rev()
            .find(|&y| {
                let f = self.facts.get(self.world.block(x, y, z));
                f.full_collision || f.fluid != crate::blocks::Fluid::None
            })
            .map_or(self.world.bottom_y(), |y| y + 1)
    }
    /// BlockState.isSolid (the legacy solid flag).
    pub fn solid(&self, x: i32, y: i32, z: i32) -> bool {
        self.data.state(self.world.block(x, y, z)).flags & data::SOLID != 0
    }
    /// `BlockGetter.getBlockFloorHeight(pos)`: how high the block's collision
    /// shape stands, or how far into it the block below reaches up, minus one
    /// (negative infinity with neither).
    pub fn block_floor_height(&self, x: i32, y: i32, z: i32) -> f64 {
        let mut scene = SceneCollisions {
            world: self.world,
            binding: self.collision,
            subject: None,
        };
        let mut shape = |y: i32| {
            self.collision
                .collision_shape(&mut scene, self.world.block(x, y, z), [x, y, z])
                .unwrap_or_else(|_| VoxelShape::empty())
        };
        let here = shape(y);
        let below = shape(y - 1);
        block_floor_height(&here, || &below)
    }
    pub fn fluid(&self, x: i32, y: i32, z: i32) -> Fluid {
        self.facts.get(self.world.block(x, y, z)).fluid
    }
    pub fn block_name(&self, x: i32, y: i32, z: i32) -> &str {
        &self.facts.get(self.world.block(x, y, z)).name
    }
    /// A block state property's value.
    pub fn prop(&self, x: i32, y: i32, z: i32, key: &str) -> Option<&str> {
        self.registry
            .state(self.world.block(x, y, z))
            .and_then(|s| s.properties.get(key))
            .map(String::as_str)
    }
    pub fn has_tag(&self, tag: &str, block: &str) -> bool {
        self.block_tags.get(tag).is_some_and(|s| s.contains(block))
    }
    /// `findBlocksInBoxByManhattanDistance(at, range_xz, range_y).filterState(..).findFirst()`:
    /// the first block `matches` accepts (given its position and name), going
    /// out from `at` by Manhattan distance as `BlockPos.withinBoxByManhattanDistance` does.
    pub fn nearest_block(
        &self,
        at: [i32; 3],
        range_xz: i32,
        range_y: i32,
        matches: impl Fn([i32; 3], &str) -> bool,
    ) -> Option<[i32; 3]> {
        // Visiting order: distance, then x, then y, then +z before -z.
        let mut best: Option<((i32, i32, i32, bool), [i32; 3])> = None;
        for dx in -range_xz..=range_xz {
            for dy in -range_y..=range_y {
                for dz in -range_xz..=range_xz {
                    let key = (dx.abs() + dy.abs() + dz.abs(), dx, dy, dz < 0);
                    if best.is_some_and(|(k, _)| k <= key) {
                        continue;
                    }
                    let p = [at[0] + dx, at[1] + dy, at[2] + dz];
                    let state = self.world.block(p[0], p[1], p[2]);
                    if !self.facts.is_air(state) && matches(p, &self.facts.get(state).name) {
                        best = Some((key, p));
                    }
                }
            }
        }
        best.map(|(_, p)| p)
    }
    /// Level.clip with COLLIDER shapes (optionally stopping at any fluid): true on a miss.
    pub fn clear_between(&self, from: Vec3, to: Vec3, fluids_block: bool) -> bool {
        self.clear_between_for(None, from, to, fluids_block)
    }
    /// The same for an entity whose `getY()` is `feet_y`: `ClipContext` hands
    /// its `CollisionContext.of(entity)` to every block, so scaffolding is
    /// solid for a viewer above it and open for one below.
    fn clear_between_for(
        &self,
        feet_y: Option<f64>,
        from: Vec3,
        to: Vec3,
        fluids_block: bool,
    ) -> bool {
        let context = feet_y.map(horizon_world::collision_context::CollisionContext::position);
        let mut scene = SceneCollisions {
            world: self.world,
            binding: self.collision,
            subject: None,
        };
        let mut cache = RaycastBlockCache::new();
        // A state misses this clip exactly when it neither stops fluids nor
        // may collide (the visitor's first two gates); a section whose
        // palette holds only such states is stepped over whole.
        let miss = |state: BlockStateId| {
            !self.collision.may_collide(state)
                && !(fluids_block && self.facts.get(state).fluid != Fluid::None)
        };
        let result = traverse_blocks_skipping(from, to, 512, |p: BlockPos| {
            let state = cache.block_clear(self.world, p.x, p.y, p.z, &miss);
            if cache.section_skips() {
                return TraversalStep::SkipSection;
            }
            if fluids_block && self.facts.get(state).fluid != Fluid::None {
                return TraversalStep::Hit(());
            }
            if self.facts.is_air(state) {
                return TraversalStep::Miss;
            }
            if !self.collision.may_collide(state) {
                return TraversalStep::Miss;
            }
            // Scaffolding, liquids (a strider stands on lava) and powder snow
            // take the entity's context; every other state has its cached shape.
            let is_contextual = context.is_some() && self.collision.has_context_rule(state);
            if !is_contextual
                && let Ok(Some(shape)) = self.collision.cached_shapes().cached_shape(state)
            {
                return shape
                    .clip(from, to, p)
                    .map_or(TraversalStep::Miss, |_| TraversalStep::Hit(()));
            }
            let shape = match &context {
                Some(context) => self
                    .collision
                    .collision_shape_with_context(&mut scene, state, p, context),
                None => self
                    .collision
                    .collision_shape(&mut scene, state, [p.x, p.y, p.z]),
            };
            match shape {
                Ok(shape) => shape
                    .clip(from, to, p)
                    .map_or(TraversalStep::Miss, |_| TraversalStep::Hit(())),
                Err(_) => TraversalStep::Miss,
            }
        });
        matches!(result, Ok(None))
    }
    /// Level.clip with OUTLINE shapes and no fluids for a mob (`getShape`
    /// with its random offset, `CollisionContext.of(mob)`): the block the
    /// segment first hits, if it does.
    pub fn outline_hit(&self, from: Vec3, to: Vec3) -> Option<[i32; 3]> {
        use horizon_world::collision_context::EntityContextKind;
        let mut cache = RaycastBlockCache::new();
        let result = traverse_blocks(from, to, 512, |p: BlockPos| {
            let state = cache.block(self.world, p.x, p.y, p.z);
            if cache.section_uniform_air || self.facts.is_air(state) {
                return None;
            }
            let f = self.facts.get(state);
            let o = if f.outline_offset {
                f.offset_at(p.x, p.z)
            } else {
                [0.0; 3]
            };
            let o = Vec3::new(o[0], o[1], o[2]);
            let declared = self
                .collision
                .cached_shapes()
                .context_outline_shape(state, EntityContextKind::Living);
            let hit = match declared {
                Some(shape) => {
                    VoxelShape::clip_boxes(shape.boxes().iter().map(|b| b.move_by(o)), from, to, p)
                }
                None => VoxelShape::clip_boxes(
                    f.outline.iter().map(|b| {
                        Aabb::new(Vec3::new(b[0], b[1], b[2]), Vec3::new(b[3], b[4], b[5]))
                            .move_by(o)
                    }),
                    from,
                    to,
                    p,
                ),
            };
            hit.map(|_| [p.x, p.y, p.z])
        });
        result.ok().flatten()
    }
    /// Level.clip with VISUAL shapes and no fluids: true on a miss.
    pub fn visual_clear_between(&self, from: Vec3, to: Vec3) -> bool {
        self.visual_clip(from, to) == Some(None)
    }
    /// Level.clip with VISUAL shapes and no fluids: the block the segment
    /// first hits, if it does.
    pub fn visual_hit(&self, from: Vec3, to: Vec3) -> Option<[i32; 3]> {
        self.visual_clip(from, to).flatten()
    }
    fn visual_clip(&self, from: Vec3, to: Vec3) -> Option<Option<[i32; 3]>> {
        let mut scene = SceneCollisions {
            world: self.world,
            binding: self.collision,
            subject: None,
        };
        let cache = std::cell::RefCell::new(RaycastBlockCache::new());
        let state = |x, y, z| cache.borrow_mut().block(self.world, x, y, z);
        visual_clip(self.facts, self.collision, &mut scene, &state, from, to)
    }
    /// Level.clip with COLLIDER shapes and no fluids: where the segment
    /// first hits a block, if it does.
    pub fn clip_block(&self, from: Vec3, to: Vec3) -> Option<Vec3> {
        let mut scene = SceneCollisions {
            world: self.world,
            binding: self.collision,
            subject: None,
        };
        let mut cache = RaycastBlockCache::new();
        let result = traverse_blocks(from, to, 512, |p: BlockPos| {
            let state = cache.block(self.world, p.x, p.y, p.z);
            if cache.section_uniform_air || self.facts.is_air(state) {
                return None;
            }
            if !self.collision.may_collide(state) {
                return None;
            }
            if let Ok(Some(shape)) = self.collision.cached_shapes().cached_shape(state) {
                return shape.clip(from, to, p).map(|hit| hit.location);
            }
            let shape = self
                .collision
                .collision_shape(&mut scene, state, [p.x, p.y, p.z])
                .ok()?;
            shape.clip(from, to, p).map(|hit| hit.location)
        });
        result.ok().flatten()
    }
    /// Level.clip with COLLIDER shapes and no fluids: the block the segment
    /// first hits, if it does.
    pub fn clip_block_at(&self, from: Vec3, to: Vec3) -> Option<[i32; 3]> {
        let mut scene = SceneCollisions {
            world: self.world,
            binding: self.collision,
            subject: None,
        };
        let mut cache = RaycastBlockCache::new();
        let result = traverse_blocks(from, to, 512, |p: BlockPos| {
            let state = cache.block(self.world, p.x, p.y, p.z);
            if cache.section_uniform_air || self.facts.is_air(state) {
                return None;
            }
            if !self.collision.may_collide(state) {
                return None;
            }
            if let Ok(Some(shape)) = self.collision.cached_shapes().cached_shape(state) {
                return shape.clip(from, to, p).map(|_| [p.x, p.y, p.z]);
            }
            let shape = self
                .collision
                .collision_shape(&mut scene, state, [p.x, p.y, p.z])
                .ok()?;
            shape.clip(from, to, p).map(|_| [p.x, p.y, p.z])
        });
        result.ok().flatten()
    }
    /// The bounds of the block's collision shape, relative to the block.
    pub fn collision_bounds(&self, p: [i32; 3]) -> Option<horizon_core::geometry::Aabb> {
        self.collision_bounds_of(self.world.block(p[0], p[1], p[2]), p)
    }
    /// The collision shape of `state` standing at `p`, relative to the block:
    /// `BlockState.getCollisionShape(level, pos)`. `None` when the shape
    /// cannot be resolved.
    pub fn collision_shape_of(
        &self,
        state: horizon_world::registry::BlockStateId,
        p: [i32; 3],
    ) -> Option<VoxelShape> {
        let mut scene = SceneCollisions {
            world: self.world,
            binding: self.collision,
            subject: None,
        };
        self.collision.collision_shape(&mut scene, state, p).ok()
    }
    /// The same for `state` standing at `p` (a block that was there).
    pub fn collision_bounds_of(
        &self,
        state: horizon_world::registry::BlockStateId,
        p: [i32; 3],
    ) -> Option<horizon_core::geometry::Aabb> {
        self.collision_shape_of(state, p)?.bounds()
    }
    /// `Block.isFaceFull(state.getCollisionShape(level, pos), Direction.UP)`:
    /// the state at `p` covers its whole top face, as a full block does, as a
    /// top slab and upside-down stairs do, and as a 14/16 snow layer does not.
    pub fn top_face_full(&self, p: [i32; 3]) -> bool {
        let state = self.world.block(p[0], p[1], p[2]);
        if self.facts.get(state).full_collision {
            return true;
        }
        let mut scene = SceneCollisions {
            world: self.world,
            binding: self.collision,
            subject: None,
        };
        let Ok(shape) = self.collision.collision_shape(&mut scene, state, p) else {
            return false;
        };
        shape
            .face_shape(horizon_core::geometry::Direction::Up)
            .is_ok_and(|face| {
                VoxelShape::block()
                    .join_is_not_empty(&face, ShapeOp::XOR)
                    .is_ok_and(|differs| !differs)
            })
    }
    /// LivingEntity.hasLineOfSight: eye to eye within 128 blocks.
    pub fn line_of_sight(&self, from_eye: Vec3, to: Vec3) -> bool {
        self.line_of_sight_for(None, from_eye, to)
    }
    /// The same for a viewer standing at `feet_y` (its collision context).
    pub fn line_of_sight_for(&self, feet_y: Option<f64>, from_eye: Vec3, to: Vec3) -> bool {
        let d =
            (to.x - from_eye.x).powi(2) + (to.y - from_eye.y).powi(2) + (to.z - from_eye.z).powi(2);
        if d > 128.0 * 128.0 {
            return false;
        }
        self.clear_between_for(feet_y, from_eye, to, false)
    }
    /// Level.canSeeSky: sky light 15 at the position (no roof above).
    pub fn can_see_sky(&self, x: i32, y: i32, z: i32) -> bool {
        if !self.dimension_type.height.has_skylight {
            return false;
        }
        self.world.light(x, y, z) >> 4 == 15
    }
    /// Level.precipitationAt: raining, open to the sky, nothing motion
    /// blocking above, then the biome's precipitation at the position:
    /// `Some(true)` rain, `Some(false)` snow, `None` nothing.
    pub fn precipitation_at(&self, x: i32, y: i32, z: i32) -> Option<bool> {
        if !self.raining || !self.can_see_sky(x, y, z) || self.motion_blocking_height(x, z) > y {
            return None;
        }
        let chunk = self.world.chunks.get(&(x >> 4, z >> 4))?;
        let biome = self.biomes.get(chunk.biome(x, y, z));
        if !biome.precipitation {
            return None;
        }
        Some(biome.temperature_at(BlockPos::new(x, y, z), self.sea_level) >= 0.15)
    }
    /// `Entity.isInClouds`: a dimension whose `visual/cloud_color` is
    /// transparent has no clouds, else the cloud band is the four blocks from
    /// `visual/cloud_height` up, and a box that reaches it is in the clouds.
    pub fn in_clouds(&self, y: f64, height: f64) -> bool {
        let dimension = self.dimension_type;
        if dimension.cloud_color_alpha == 0.0 {
            return false;
        }
        let bottom = dimension.cloud_height;
        if y + height < f64::from(bottom) {
            return false;
        }
        // `cloudBottom + 4.0F`, added in f32 as vanilla does.
        y <= f64::from(bottom + 4.0)
    }
    /// Level.isRainingAt: the precipitation at the position is rain, not snow
    /// or none.
    pub fn raining_at(&self, x: i32, y: i32, z: i32) -> bool {
        self.precipitation_at(x, y, z) == Some(true)
    }
    /// Level.getLightLevelDependentMagicValue: the dimension's brightness curve
    /// at the raw (sky darkened) light level.
    pub fn brightness(&self, x: i32, y: i32, z: i32) -> f32 {
        self.brightness_of(self.world.light(x, y, z))
    }
    fn brightness_of(&self, light: u8) -> f32 {
        let sky = i32::from(light >> 4) - self.sky_darken();
        let level = sky.max(i32::from(light & 15)).clamp(0, 15) as u8;
        // `LevelReader.getLightLevelDependentMagicValue`: the curved level
        // lerped with the dimension's ambient light (0 overworld, 0.1 nether,
        // 0.25 end).
        crate::screen_effects::lightmap_brightness(self.dimension_type.ambient_light, level)
    }
    /// [`Self::brightness`] and [`Self::can_see_sky`] at one position from a
    /// single light read: the same pair the two calls return, for callers
    /// (the sun-burn tick) that need both every tick.
    pub fn brightness_and_can_see_sky(&self, x: i32, y: i32, z: i32) -> (f32, bool) {
        let light = self.world.light(x, y, z);
        let sees_sky = self.dimension_type.height.has_skylight && light >> 4 == 15;
        (self.brightness_of(light), sees_sky)
    }
    pub fn sky_darken(&self) -> i32 {
        if self.daylight { 0 } else { 11 }
    }
    pub fn target_info(&self, who: Who) -> Option<TargetInfo> {
        if let Some((id, target)) = self.dragon
            && who == Who::Mob(id)
        {
            return Some(target);
        }
        match who {
            Who::Player => self.selected_player().map(|p| TargetInfo {
                position: p.position,
                eye_y: p.eye[1],
                bounds: p.bounds,
                // A riding player's seat is `Avatar.DEFAULT_VEHICLE_ATTACHMENT`
                // (0.6) above its feet.
                hitbox: if p.passenger {
                    let (lo, hi) = (p.bounds.min_position(), p.bounds.max_position());
                    let y = (p.position.y + f64::from(0.6_f32)).max(lo.y);
                    Aabb::new(Vec3::new(lo.x, y, lo.z), hi)
                } else {
                    p.bounds
                },
                alive: p.alive,
                can_be_seen_as_enemy: !p.hidden,
                is_player: true,
                creative: p.creative,
                passenger: p.passenger,
            }),
            Who::Mob(id) => self.seen(id).map(|s| TargetInfo {
                position: s.position,
                eye_y: s.eye_y,
                bounds: s.bounds,
                hitbox: s.hitbox,
                alive: s.alive,
                can_be_seen_as_enemy: !s.playing_dead,
                is_player: false,
                creative: false,
                passenger: s.passenger,
            }),
        }
    }
    /// The other mobs whose boxes may meet `area` (callers test the boxes),
    /// in snapshot order: through the grid when there is one, else all.
    pub fn others_near(&self, area: Aabb) -> NearIter<'_> {
        let mut buf = NEAR_BUF_POOL.with(|pool| {
            pool.try_borrow_mut()
                .ok()
                .and_then(|mut p| p.pop())
                .unwrap_or_default()
        });
        let indexed = self
            .others_grid
            .is_some_and(|grid| grid.candidates(area, &mut buf));
        if indexed {
            NearIter {
                others: self.others,
                indices: Some(buf),
                pos: 0,
                fallback: None,
            }
        } else {
            buf.clear();
            NEAR_BUF_POOL.with(|pool| {
                if let Ok(mut pool) = pool.try_borrow_mut()
                    && pool.len() < 8
                {
                    pool.push(buf);
                }
            });
            NearIter {
                others: self.others,
                indices: None,
                pos: 0,
                fallback: Some(self.others.iter()),
            }
        }
    }
    /// A passenger edge can name an object refused level residency.
    /// Keep this separate from combat and spatial lookup through `seen`.
    pub fn passenger_object(&self, id: u32) -> Option<&Seen> {
        self.seen(id)
            .or_else(|| self.passenger_objects.iter().find(|s| s.id == id))
    }
    pub fn seen(&self, id: u32) -> Option<&Seen> {
        let own = match self.others_index {
            Some(index) => index
                .get(&id)
                .and_then(|&i| self.others.get(i as usize))
                .filter(|s| s.id == id),
            None => self.others.iter().find(|s| s.id == id),
        };
        own.or_else(|| self.foreign?.seen(id))
    }
    fn visit_nearby_indices(&self, area: Aabb, mut visit: impl FnMut(u32) -> bool) -> bool {
        let mut buf = take_near_buf();
        let indexed = self
            .others_grid
            .is_some_and(|grid| grid.candidates(area, &mut buf));
        let found = if indexed {
            buf.iter().copied().any(&mut visit)
        } else {
            (0..self.others.len() as u32).any(&mut visit)
        };
        give_near_buf(buf);
        found
    }
    /// [`Self::nearby`] for a `pred` that only accepts the mobs of `species`: the same mobs in the
    /// same order, read from the species' slots when the loop keeps them and they are few,
    /// instead of every entry the grid finds near `from`.
    pub fn nearby_species<'s>(
        &'s self,
        from: Vec3,
        range: f64,
        species: &[Species],
        pred: impl Fn(&Seen) -> bool + 's,
    ) -> impl Iterator<Item = &'s Seen> + 's {
        /// More slots than this and the grid's few cells are the cheaper read.
        const MOST_SLOTS: usize = 512;
        let Some(index) = self.species_slots else {
            return self.nearby_iter(from, range, pred);
        };
        let total: usize = species.iter().map(|&s| index.of(s).len()).sum();
        if total > MOST_SLOTS {
            return self.nearby_iter(from, range, pred);
        }
        let r = range + 1.0;
        let area = Aabb::new(
            Vec3::new(from.x - r, from.y - r, from.z - r),
            Vec3::new(from.x + r, from.y + r, from.z + r),
        );
        // `others_near`: the grid's candidates, or every entry when it has none for this area.
        let columns = self
            .others_grid
            .and_then(|grid| grid.admission(area).map(|c| (grid, c)));
        let mut v = take_nearby_buf();
        let mut push_slot = |i: u32| {
            if !columns.is_none_or(|(grid, c)| grid.in_columns(i, c)) {
                return;
            }
            let s = &self.others[i as usize];
            if s.alive
                && (s.position.x - from.x).abs() <= range
                && (s.position.y - from.y).abs() <= range
                && (s.position.z - from.z).abs() <= range
                && pred(s)
            {
                let d = (s.position.x - from.x).powi(2)
                    + (s.position.y - from.y).powi(2)
                    + (s.position.z - from.z).powi(2);
                v.push((d, i));
            }
        };
        if species.len() == 1 {
            // `index.of(species[0])` is already sorted and deduplicated: zero copy or allocation.
            for &i in index.of(species[0]) {
                push_slot(i);
            }
        } else if !species.is_empty() {
            let mut slots = take_near_buf();
            for &s in species {
                slots.extend_from_slice(index.of(s));
            }
            slots.sort_unstable();
            slots.dedup();
            for &i in &slots {
                push_slot(i);
            }
            give_near_buf(slots);
        }
        if v.len() > 1 {
            v.sort_by(|a, b| a.0.total_cmp(&b.0));
        }
        NearbyIter {
            others: self.others,
            entries: v,
            pos: 0,
        }
    }
    /// Living mobs of the given species within `range` of `from`, nearest first.
    pub fn nearby<'s>(
        &'s self,
        from: Vec3,
        range: f64,
        pred: impl Fn(&Seen) -> bool + 's,
    ) -> impl Iterator<Item = &'s Seen> + 's {
        self.nearby_iter(from, range, pred)
    }
    fn nearby_iter<'s>(
        &'s self,
        from: Vec3,
        range: f64,
        pred: impl Fn(&Seen) -> bool + 's,
    ) -> NearbyIter<'s> {
        // A position within `range` puts the box's bottom face in this area
        // (one block wider, as the box test is strict).
        let r = range + 1.0;
        let area = Aabb::new(
            Vec3::new(from.x - r, from.y - r, from.z - r),
            Vec3::new(from.x + r, from.y + r, from.z + r),
        );
        let mut v = take_nearby_buf();
        let mut push_slot = |i: u32| {
            let s = &self.others[i as usize];
            if s.alive
                && (s.position.x - from.x).abs() <= range
                && (s.position.y - from.y).abs() <= range
                && (s.position.z - from.z).abs() <= range
                && pred(s)
            {
                let d = (s.position.x - from.x).powi(2)
                    + (s.position.y - from.y).powi(2)
                    + (s.position.z - from.z).powi(2);
                v.push((d, i));
            }
        };
        let mut buf = take_near_buf();
        let indexed = self
            .others_grid
            .is_some_and(|grid| grid.candidates(area, &mut buf));
        if indexed {
            for &i in &buf {
                push_slot(i);
            }
        } else {
            for i in 0..self.others.len() as u32 {
                push_slot(i);
            }
        }
        give_near_buf(buf);
        if v.len() > 1 {
            v.sort_by(|a, b| a.0.total_cmp(&b.0));
        }
        NearbyIter {
            others: self.others,
            entries: v,
            pos: 0,
        }
    }
}

/// `ClipContext.Block.VISUAL`'s shape: `BlockBehaviour.getVisualShape`, the
/// collision shape unless the block overrides it.
pub enum VisualShape<'a> {
    /// The default: the collision shape.
    Collision,
    /// `TransparentBlock` (glass, stained and tinted glass, copper grates),
    /// `IronBarsBlock` (bars and panes) and `PowderSnowBlock`.
    Empty,
    /// `SoulSandBlock` and `MudBlock`.
    Block,
    /// `FenceBlock` and `SnowLayerBlock`: `getShape`, the outline.
    Outline(&'a [[f64; 6]]),
}

/// The visual shape of `state`, by the block class that overrides
/// `getVisualShape`: the class chain is most specific first, so the first
/// overriding class in it decides, as in vanilla dispatch. Selecting by
/// class (not registry name) keeps template-expanded blocks on their
/// template's behaviour under their new name.
pub fn visual_shape(facts: &BlockFacts, state: BlockStateId) -> VisualShape<'_> {
    let f = facts.get(state);
    for class in f.classes.iter() {
        match &**class {
            "TransparentBlock" | "IronBarsBlock" | "PowderSnowBlock" => {
                return VisualShape::Empty;
            }
            "SoulSandBlock" | "MudBlock" => return VisualShape::Block,
            "FenceBlock" | "SnowLayerBlock" => return VisualShape::Outline(&f.outline),
            _ => {}
        }
    }
    VisualShape::Collision
}

/// Level.clip with VISUAL shapes and no fluids: the block the segment first
/// hits, None inside when it hits nothing and outside when the segment is
/// too long to walk.
pub fn visual_clip<W: DynamicCollisionWorld>(
    facts: &BlockFacts,
    collision: &BlockCollisionRegistry,
    scene: &mut W,
    state: &dyn Fn(i32, i32, i32) -> BlockStateId,
    from: Vec3,
    to: Vec3,
) -> Option<Option<[i32; 3]>> {
    let full = Aabb::new(Vec3::ZERO, Vec3::new(1.0, 1.0, 1.0));
    let result = traverse_blocks(from, to, 512, |p: BlockPos| {
        let id = state(p.x, p.y, p.z);
        if facts.is_air(id) {
            return None;
        }
        match visual_shape(facts, id) {
            VisualShape::Empty => return None,
            VisualShape::Block => {
                return full
                    .move_by(Vec3::new(f64::from(p.x), f64::from(p.y), f64::from(p.z)))
                    .clip(from, to)
                    .map(|_| [p.x, p.y, p.z]);
            }
            VisualShape::Outline(boxes) => {
                return VoxelShape::clip_boxes(
                    boxes.iter().map(|b| {
                        Aabb::new(Vec3::new(b[0], b[1], b[2]), Vec3::new(b[3], b[4], b[5]))
                    }),
                    from,
                    to,
                    p,
                )
                .map(|_| [p.x, p.y, p.z]);
            }
            VisualShape::Collision => {}
        }
        if let Ok(Some(shape)) = collision.cached_shapes().cached_shape(id) {
            return shape.clip(from, to, p).map(|_| [p.x, p.y, p.z]);
        }
        let shape = collision.collision_shape(scene, id, [p.x, p.y, p.z]).ok()?;
        shape.clip(from, to, p).map(|_| [p.x, p.y, p.z])
    });
    result.ok()
}

#[cfg(test)]
#[path = "end_ambient_light_tests.rs"]
mod end_ambient_light_tests;

/// Runs `f` with an empty overworld (`others` its mobs) and the mob types,
/// both from the extracted vanilla data; false, without running it, when
/// that data is missing.
#[cfg(test)]
pub(crate) fn with_test_world(
    others: &[Seen],
    f: impl FnOnce(&MobWorld<'_>, &super::MobTypes),
) -> bool {
    with_built_test_world(others, |_, _| {}, f)
}
/// A test's level random (`Level.random`), seeded.
#[cfg(test)]
pub(crate) fn level_random(seed: i64) -> horizon_core::random::LevelRandom {
    horizon_core::random::LevelRandom::for_level(horizon_core::random::LegacyRandom::new(seed))
}
/// `with_test_world` with `build` placing blocks first.
#[cfg(test)]
pub(crate) fn with_built_test_world(
    others: &[Seen],
    build: impl FnOnce(&mut crate::world::World, &horizon_world::registry::BlockRegistry),
    f: impl FnOnce(&MobWorld<'_>, &super::MobTypes),
) -> bool {
    with_built_test_world_rules(others, true, true, build, f)
}
/// `with_built_test_world` with the `mob_griefing` game rule the world reports.
#[cfg(test)]
pub(crate) fn with_built_test_world_rules(
    others: &[Seen],
    mob_griefing: bool,
    mob_drops: bool,
    build: impl FnOnce(&mut crate::world::World, &horizon_world::registry::BlockRegistry),
    f: impl FnOnce(&MobWorld<'_>, &super::MobTypes),
) -> bool {
    let Some(resources) = TestResources::vanilla() else {
        crate::test_fixtures::report_missing();
        return false;
    };
    run_test_world(resources, others, mob_griefing, mob_drops, build, f)
}
/// The same mob world loaded from a content mod's resource root.
#[cfg(test)]
pub(crate) fn with_resource_test_world(
    root: &std::path::Path,
    others: &[Seen],
    mob_griefing: bool,
    mob_drops: bool,
    build: impl FnOnce(&mut crate::world::World, &horizon_world::registry::BlockRegistry),
    f: impl FnOnce(&MobWorld<'_>, &super::MobTypes),
) -> bool {
    // A mod's root is a scratch folder the test wrote: read it as it is now.
    let Some(resources) = TestResources::load(root) else {
        crate::test_fixtures::report_missing();
        return false;
    };
    run_test_world(&resources, others, mob_griefing, mob_drops, build, f)
}
/// What every mob test world reads from its resource root. Tests only read
/// it (each builds its own `World` over it), so the vanilla root's copy is
/// loaded once per test process: the load took most of a mob test's time.
#[cfg(test)]
struct TestResources {
    assets: crate::assets::Assets,
    facts: BlockFacts,
    motion: crate::motion::MotionResources,
    data: super::MobData,
    types: super::MobTypes,
    biomes: crate::biome::Biomes,
    items: crate::items::Items,
    collision: std::sync::Arc<BlockCollisionRegistry<'static>>,
    suffocation: horizon_world::suffocation::SuffocationRegistry<'static>,
}
#[cfg(test)]
impl TestResources {
    /// `None` when `root` has no prepared vanilla data.
    fn load(root: &std::path::Path) -> Option<Self> {
        if !root.join("entity-types.json").exists()
            || !root.join("movement-properties.nbt").exists()
        {
            return None;
        }
        let assets = crate::assets::Assets::load(root).unwrap();
        let registry = assets.registry;
        let facts = BlockFacts::load(root, registry).unwrap();
        let motion = crate::motion::MotionResources::load(root, &assets).unwrap();
        let source = horizon_assets::resource_source::ResourceRoot::directory(root.to_path_buf());
        let data = super::MobData::load(&source, &facts);
        let types = super::MobTypes::load(root).unwrap();
        let biomes = crate::biome::Biomes::load(&source).unwrap();
        let defaults = horizon_world::item_defaults::read(root).unwrap();
        let items = crate::items::Items::load(
            root,
            registry,
            &facts,
            &horizon_world::loot::PackOverlay::NONE,
            &defaults,
        )
        .unwrap();
        let collision = std::sync::Arc::new(crate::collisions::load(root, registry).unwrap());
        let suffocation =
            super::suffocation::bind(collision.clone(), &motion.causes_suffocation).unwrap();
        Some(Self {
            assets,
            facts,
            motion,
            data,
            types,
            biomes,
            items,
            collision,
            suffocation,
        })
    }
    /// The checkout's prepared vanilla data, loaded on first use; `None`
    /// when it is missing.
    fn vanilla() -> Option<&'static Self> {
        static VANILLA: std::sync::OnceLock<Option<TestResources>> = std::sync::OnceLock::new();
        VANILLA
            .get_or_init(|| {
                let root = std::env::var_os("HORIZON_TEST_RESOURCES")
                    .map(std::path::PathBuf::from)
                    .unwrap_or_else(|| {
                        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                            .join("../../.local/horizon-client")
                            .join(horizon_core::VANILLA_VERSION)
                    });
                Self::load(&root)
            })
            .as_ref()
    }
}
/// Runs `f` over a fresh `World` (`build` places its blocks) on `resources`.
#[cfg(test)]
fn run_test_world(
    resources: &TestResources,
    others: &[Seen],
    mob_griefing: bool,
    mob_drops: bool,
    build: impl FnOnce(&mut crate::world::World, &horizon_world::registry::BlockRegistry),
    f: impl FnOnce(&MobWorld<'_>, &super::MobTypes),
) -> bool {
    let TestResources {
        assets,
        facts,
        motion,
        data,
        types,
        biomes,
        items,
        collision,
        suffocation,
    } = resources;
    let registry = assets.registry;
    let air = registry.default_state("minecraft:air").unwrap();
    let mut world = crate::world::World::new(air, 0);
    build(&mut world, registry);
    let lid_openers = std::collections::HashMap::new();
    let w = MobWorld {
        mob_maps: horizon_client::neoforge_mob_maps::NeoForgeMobMaps::vanilla(),
        goal_host: None,
        teams: Default::default(),
        professions: crate::mobs::villager::profession_table(),
        loop_context: crate::test_resources::server_loop_context(),
        behaviours: None,
        block_registries: None,
        enabled_features: None,
        api_level: None,
        world: &world,
        registry,
        facts,
        fluid_tables: &motion.fluids,
        attributes: &motion.attributes,
        movement: &motion.blocks,
        climbing: &motion.climbing,
        collision,
        suffocation,
        data,
        player: None,
        player_identity: None,
        player_selection: None,
        controlling_player_movement: None,
        nearest_player: None,
        others,
        live_mobs: None,
        dragon: None,
        armor_stands: &[],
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
        daylight: true,
        monsters_burn: false,
        entity_tags: None,
        game_time: 1000,
        day_time: 18000,
        raining: false,
        thundering: false,
        level: horizon_core::LevelKey::OVERWORLD,
        block_tags: &items.block_tags,
        landing: &motion.landing,
        biomes,
        mob_griefing,
        universal_anger: false,
        pvp: false,
        mob_drops,
        max_entity_cramming: 24,
        difficulty: super::spawning::LocalDifficulty::new(2, 18000, 0, 0.0),
        dimension_type: horizon_world::dimension_type::DimensionFacts::overworld(),
        world_seed: 0,
        sea_level: 63,
        items: Some(items),
        lid_openers: &lid_openers,
        mod_effects: None,
        mob_hooks: None,
        asks_animal_tame: false,
        asks_living_destroy_block: false,
        asks_baby_spawn: false,
        asks_is_ladder: false,
        border: None,
        section_writer: None,
    };
    f(&w, types);
    true
}
/// A player standing at `position` in survival, as mobs see one.
#[cfg(test)]
pub(crate) fn test_player(position: Vec3) -> super::PlayerView {
    super::PlayerView {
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
        uuid: [0; 4],
        allies: Default::default(),
        remote: false,
        sleeping: false,
        sleep_timer: 0,
        passenger: false,
        riding_vehicle: None,
        vehicle: None,
    }
}

#[cfg(test)]
mod scaffolding_sight_tests {
    use super::*;

    /// ScaffoldingBlock.getCollisionShape: a viewer below the block sees
    /// through it, one above does not (issue 9607).
    #[test]
    #[ignore = "daily"]
    fn scaffolding_blocks_sight_only_from_above() {
        let ran = super::with_built_test_world(
            &[],
            |world, registry| {
                world.chunks.insert(
                    (0, 0),
                    std::sync::Arc::new(crate::chunk::Chunk::empty(0, 0)),
                );
                let scaffolding = registry.default_state("minecraft:scaffolding").unwrap();
                world.set(0, 65, 0, scaffolding).unwrap();
            },
            |w, _| {
                let below = Vec3::new(0.5, 64.0 + 1.62, 0.5);
                let above = Vec3::new(0.5, 66.0 + 1.62, 0.5);
                assert!(w.line_of_sight_for(Some(64.0), below, above));
                assert!(!w.line_of_sight_for(Some(66.0), above, below));
            },
        );
        assert!(ran, "vanilla data is missing");
    }

    /// A section whose palette holds no collider (torches here, plus water
    /// beside them) is stepped over whole by the sight clip: sight passes
    /// it, a fluid-stopping clip still stops at the water, and a stone in
    /// the row blocks both.
    #[test]
    #[ignore = "daily"]
    fn sight_skips_sections_without_colliders() {
        fn row(
            world: &mut crate::world::World,
            registry: &horizon_world::registry::BlockRegistry,
            mid: &str,
        ) {
            world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(crate::chunk::Chunk::empty(0, 0)),
            );
            let torch = registry.default_state("minecraft:torch").unwrap();
            for x in 0..16 {
                world.set(x, 65, 0, torch).unwrap();
            }
            world
                .set(4, 65, 0, registry.default_state(mid).unwrap())
                .unwrap();
        }
        let from = Vec3::new(0.5, 65.5, 0.5);
        let to = Vec3::new(15.5, 65.5, 0.5);
        let ran = super::with_built_test_world(
            &[],
            |w, r| row(w, r, "minecraft:water"),
            |w, _| {
                assert!(w.clear_between(from, to, false), "sight passes the row");
                assert!(!w.clear_between(from, to, true), "water stops fluids");
            },
        );
        assert!(ran, "vanilla data is missing");
        let ran = super::with_built_test_world(
            &[],
            |w, r| row(w, r, "minecraft:stone"),
            |w, _| {
                assert!(!w.clear_between(from, to, false), "stone blocks sight");
                assert!(!w.clear_between(from, to, true), "stone blocks fluids too");
            },
        );
        assert!(ran, "vanilla data is missing");
    }
}

#[cfg(test)]
mod missing_data_report_tests {
    #[test]
    #[ignore = "daily"]
    fn missing_mob_data_reports_one_counted_skip_per_test() {
        const CHILD: &str = "HORIZON_MISSING_MOB_DATA_REPORT_CHILD";
        if std::env::var_os(CHILD).is_some() {
            let root = std::env::temp_dir().join(format!(
                "horizon-missing-mob-data-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            std::fs::create_dir(&root).unwrap();
            for _ in 0..2 {
                assert!(!super::with_resource_test_world(
                    &root,
                    &[],
                    true,
                    true,
                    |_, _| panic!("missing data must not build the world"),
                    |_, _| panic!("missing data must not run the case"),
                ));
            }
            std::fs::remove_dir(root).unwrap();
            return;
        }
        let test = concat!(
            module_path!(),
            "::missing_mob_data_reports_one_counted_skip_per_test"
        )
        .split_once("::")
        .unwrap()
        .1;
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--include-ignored", "--exact", test]) // Deliberately keep libtest's default capture.
            .env(CHILD, "1")
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{stderr}");
        assert_eq!(
            stderr.matches("skipped: no vanilla data").count(),
            1,
            "{stderr}"
        );
        assert!(stderr.contains("skipped tests=1"), "{stderr}");
        assert!(stderr.contains(test), "{stderr}");
    }
}

#[cfg(test)]
#[path = "visual_sight_tests.rs"]
mod visual_sight_tests;
