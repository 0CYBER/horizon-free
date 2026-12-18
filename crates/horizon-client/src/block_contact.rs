//! Synchronous mod-block contacts from the server's simulation code.
use crate::health::DamageLevel;
use horizon_core::position::BlockPos;
use horizon_world::{
    level::{InsideWrite, LandingWrite},
    registry::BlockStateId,
};
use std::{
    cell::{Cell, RefCell},
    sync::OnceLock,
};

/// Whether `state` is a block of a code mod that is installed and switched off now, so its
/// template's own behaviour must wait (`LevelAccess::template_suppressed`). The registry's
/// `code_block_owners` table names each state's owning mod (`u16::MAX`: none); a vanilla block
/// costs one table read. Ask it only on the authoritative side: a client replays its server.
#[inline]
pub fn template_suppressed(
    registry: &horizon_world::registry::BlockRegistry,
    state: BlockStateId,
) -> bool {
    match registry
        .code_block_owners
        .get()
        .and_then(|owners| owners.get(state.0 as usize))
    {
        Some(&owner) if owner != u16::MAX => !mod_api::__private::mod_index_on(usize::from(owner)),
        _ => false,
    }
}

/// The most sections [`contacts_near`] folds: a longer box (a teleport's sweep)
/// may hold anything, and is scanned without asking.
const GATED_SECTIONS: i64 = 64;

/// One section's contact bits, kept by its block container's stamp and the id
/// of the contact table they were read from.
#[derive(Clone, Copy, Default)]
struct SectionContacts {
    uid: u64,
    edits: u32,
    table: u64,
    bits: u16,
}

thread_local! {
    /// The contact bits of the sections this thread asked about lately, by
    /// container uid. Uids start at 1, so an empty slot matches none.
    static SECTION_CONTACTS: RefCell<Box<[SectionContacts; 1024]>> =
        RefCell::new(Box::new([SectionContacts::default(); 1024]));
}

/// The OR of the contact bits of every palette entry of `blocks` (every bit for
/// the global palette, which may hold any state), kept until the container is
/// written: a section's palette is read once, not once per entity a tick.
fn section_contacts(
    blocks: &horizon_core::paletted::PalettedContainer,
    contact: &horizon_items::blocks::contact::Table,
) -> u16 {
    let table = &contact.bits;
    if blocks.is_global() {
        return u16::MAX;
    }
    let read = || {
        let mut bits = 0;
        blocks.maybe_has(|v| {
            bits |= table.get(v as usize).copied().unwrap_or(0);
            false
        });
        bits
    };
    let (uid, edits) = blocks.stamp();
    let key = contact.id;
    SECTION_CONTACTS.with(|cache| {
        let Ok(mut cache) = cache.try_borrow_mut() else {
            return read();
        };
        let slot = &mut cache[uid as usize % 1024];
        if slot.uid != uid || slot.edits != edits || slot.table != key {
            *slot = SectionContacts {
                uid,
                edits,
                table: key,
                bits: read(),
            };
        }
        slot.bits
    })
}

/// The [`horizon_items::blocks::contact`] bits the cells `lo..=hi` (block
/// coordinates, inclusive) may hold, from the palettes of the sections they
/// reach: a bit it lacks is in none of those cells, so a scan for it finds
/// nothing and can be left out. Every bit for a box over more than
/// [`GATED_SECTIONS`] sections.
pub fn contacts_near(
    world: &crate::world::World,
    facts: &crate::blocks::BlockFacts,
    lo: [i32; 3],
    hi: [i32; 3],
) -> u16 {
    if section_count(lo, hi) > GATED_SECTIONS {
        return u16::MAX;
    }
    let table = facts.contact_table();
    let state = |state: BlockStateId| table.bits.get(state.0 as usize).copied().unwrap_or(0);
    world.palette_bits(lo, hi, |blocks| section_contacts(blocks, table), state)
}

/// [`contacts_near`] for the cells of `bounds` itself (`floor(min)..=floor(max)`),
/// so one answer serves every scan of the box: they include the cells of
/// `bounds` deflated by any inset up to [`MAX_INSET`] ([`around_cells`]).
pub fn contacts_around(
    world: &crate::world::World,
    facts: &crate::blocks::BlockFacts,
    bounds: horizon_core::geometry::Aabb,
) -> u16 {
    let (lo, hi) = around_cells(bounds);
    contacts_near(world, facts, lo, hi)
}

/// The largest inset a scan gated by [`contacts_around`] deflates its box by
/// (`LivingEntity`'s 0.001; the others use 1.0E-5 or 1.0E-7).
pub const MAX_INSET: f64 = 0.001;

/// The cells [`contacts_around`] asks about: those of `bounds`, one wider on
/// both sides of an axis where the box is thinner than twice [`MAX_INSET`].
/// Deflating such a box turns it inside out, and `AABB.deflate` (like
/// [`horizon_core::geometry::Aabb::new`]) sorts the corners, so a scan of a
/// marker's point box on a whole coordinate reads the cell before
/// `floor(min)` too.
fn around_cells(bounds: horizon_core::geometry::Aabb) -> ([i32; 3], [i32; 3]) {
    let (mut lo, mut hi) = cells(bounds, 0.0);
    let (min, max) = (bounds.min_position(), bounds.max_position());
    let extents = [max.x - min.x, max.y - min.y, max.z - min.z];
    for (axis, extent) in extents.into_iter().enumerate() {
        if extent < 2.0 * MAX_INSET {
            lo[axis] = lo[axis].saturating_sub(1);
            hi[axis] = hi[axis].saturating_add(1);
        }
    }
    (lo, hi)
}

/// Whether the cells `lo..=hi` may hold a block whose contact bits meet `mask`
/// ([`contacts_near`]).
pub fn may_touch(
    world: &crate::world::World,
    facts: &crate::blocks::BlockFacts,
    lo: [i32; 3],
    hi: [i32; 3],
    mask: u16,
) -> bool {
    contacts_near(world, facts, lo, hi) & mask != 0
}

/// [`crate::world::World::may_hold`] for a box of at most [`GATED_SECTIONS`]
/// sections; `true` for a longer one.
pub fn may_hold_near(
    world: &crate::world::World,
    lo: [i32; 3],
    hi: [i32; 3],
    matches: impl FnMut(BlockStateId) -> bool,
) -> bool {
    section_count(lo, hi) > GATED_SECTIONS || world.may_hold(lo, hi, matches)
}

/// The sections (and missing columns) the box `lo..=hi` reaches, at most.
fn section_count(lo: [i32; 3], hi: [i32; 3]) -> i64 {
    let span = |axis: usize| (i64::from(hi[axis] >> 4) - i64::from(lo[axis] >> 4) + 1).max(0);
    span(0).saturating_mul(span(1)).saturating_mul(span(2))
}

/// The cells of `bounds` deflated by `inset` on every side, as
/// `Entity.checkInsideBlocks` and the contact scans after it enumerate them:
/// `floor(min)..=floor(max)` on each axis.
pub fn cells(bounds: horizon_core::geometry::Aabb, inset: f64) -> ([i32; 3], [i32; 3]) {
    use horizon_core::jmath::Floor;
    let b = bounds.deflate(horizon_core::geometry::Vec3::new(inset, inset, inset));
    let (lo, hi) = (b.min_position(), b.max_position());
    (
        [lo.x.floor_i32(), lo.y.floor_i32(), lo.z.floor_i32()],
        [hi.x.floor_i32(), hi.y.floor_i32(), hi.z.floor_i32()],
    )
}

/// The cells a sweep of the box `from_box` to `to_box` can reach, one cell wider
/// than their union on every side (`horizon_core::geometry::sweep_intersected_blocks`
/// clamps its points inside the cells it crosses, and the walk's last step looks
/// at the target box alone).
pub fn swept_cells(
    from_box: horizon_core::geometry::Aabb,
    to_box: horizon_core::geometry::Aabb,
) -> ([i32; 3], [i32; 3]) {
    let (lo, hi) = cells(from_box.union_bounds(to_box), 0.0);
    (
        lo.map(|v| v.saturating_sub(1)),
        hi.map(|v| v.saturating_add(1)),
    )
}

/// `getEntityInsideCollisionShape` as the shared walk sees it: the whole block, boxes
/// to sweep the move against, or nothing. This is the one point arismoko/horizon#1011 adds the Part's
/// own shape at.
#[derive(Clone, Debug, PartialEq)]
pub enum InsideShape {
    /// `Shapes.block()`: every move through the block is inside it.
    Full,
    /// The shape's boxes, block-local, swept along the move.
    Boxes(Vec<horizon_core::geometry::Aabb>),
    /// An empty shape: nothing is inside it.
    Empty,
}

/// `BlockBehaviour.getEntityInsideCollisionShape` for the blocks that override
/// it, the whole block (`Shapes.block()`) for every other: powder snow's own
/// collision shape (empty, so the whole block, unless the entity falls faster
/// than 2.5 blocks, when it is the 0.9-high falling shape), the cauldrons'
/// filled shape (their wall `SHAPE` with the content column on top), and the
/// tripwire and end portal shapes. `fall_distance` is the walking entity's,
/// read as vanilla reads `entity.fallDistance`.
pub fn entity_inside_shape(
    name: &str,
    properties: &horizon_world::block_state_properties::BlockProperties,
    fall_distance: f64,
    at: BlockPos,
) -> InsideShape {
    use horizon_core::geometry::{Aabb, Vec3};
    let off = Vec3::new(f64::from(at.x), f64::from(at.y), f64::from(at.z));
    // A block-local box in pixels, moved to `at`.
    let px = |x0: f64, y0: f64, z0: f64, x1: f64, y1: f64, z1: f64| {
        Aabb::new(
            Vec3::new(x0 / 16.0, y0 / 16.0, z0 / 16.0).add_vector(off),
            Vec3::new(x1 / 16.0, y1 / 16.0, z1 / 16.0).add_vector(off),
        )
    };
    match name {
        "minecraft:powder_snow" if fall_distance > 2.5 => InsideShape::Boxes(vec![Aabb::new(
            Vec3::new(0.0, 0.0, 0.0).add_vector(off),
            Vec3::new(1.0, f64::from(0.9_f32), 1.0).add_vector(off),
        )]),
        "minecraft:lava_cauldron" => InsideShape::Boxes(cauldron_filled_shape(15.0, &px)),
        "minecraft:water_cauldron" | "minecraft:powder_snow_cauldron" => {
            let level = properties
                .get("level")
                .and_then(|level| level.parse::<f64>().ok())
                .unwrap_or(1.0);
            InsideShape::Boxes(cauldron_filled_shape(6.0 + 3.0 * level, &px))
        }
        "minecraft:tripwire" => {
            let attached = properties.get("attached").is_some_and(|v| v == "true");
            if attached {
                InsideShape::Boxes(vec![px(0.0, 1.0, 0.0, 16.0, 2.5, 16.0)])
            } else {
                InsideShape::Boxes(vec![px(0.0, 0.0, 0.0, 16.0, 8.0, 16.0)])
            }
        }
        "minecraft:end_portal" => InsideShape::Boxes(vec![px(0.0, 6.0, 0.0, 16.0, 12.0, 16.0)]),
        _ => InsideShape::Full,
    }
}

/// `AbstractCauldronBlock.SHAPE` (the block minus its legs, bottom panel and
/// inside column) with the content column `Block.column(12, 4, top)` on top,
/// `top` in pixels.
fn cauldron_filled_shape(
    top: f64,
    px: &dyn Fn(f64, f64, f64, f64, f64, f64) -> horizon_core::geometry::Aabb,
) -> Vec<horizon_core::geometry::Aabb> {
    vec![
        // The slab the walls and legs stand on, and the four walls.
        px(0.0, 3.0, 0.0, 16.0, 4.0, 16.0),
        px(0.0, 4.0, 0.0, 2.0, 16.0, 16.0),
        px(14.0, 4.0, 0.0, 16.0, 16.0, 16.0),
        px(2.0, 4.0, 0.0, 14.0, 16.0, 2.0),
        px(2.0, 4.0, 14.0, 14.0, 16.0, 16.0),
        // The legs the bottom cut leaves at the corners.
        px(0.0, 0.0, 0.0, 4.0, 3.0, 2.0),
        px(12.0, 0.0, 0.0, 16.0, 3.0, 2.0),
        px(0.0, 0.0, 14.0, 4.0, 3.0, 16.0),
        px(12.0, 0.0, 14.0, 16.0, 3.0, 16.0),
        px(0.0, 0.0, 2.0, 2.0, 3.0, 4.0),
        px(0.0, 0.0, 12.0, 2.0, 3.0, 14.0),
        px(14.0, 0.0, 2.0, 16.0, 3.0, 4.0),
        px(14.0, 0.0, 12.0, 16.0, 3.0, 14.0),
        // The content.
        px(2.0, 4.0, 2.0, 14.0, top, 14.0),
    ]
}

/// One entity kind's view of `Entity.checkInsideBlocks`: what the walk needs from the
/// kind, and the kind's own `entityInside` moments, engine blocks and fluid, which run
/// mid-walk where vanilla runs them and queue into the shared collector.
pub trait InsideWalk {
    type Error;
    /// `makeBoundingBox(at)`: the entity's box at a position.
    fn bounds_at(&self, at: horizon_core::geometry::Vec3) -> horizon_core::geometry::Aabb;
    /// `isAlive`: the walk stops the moment the entity dies.
    fn is_alive(&self) -> bool;
    /// `level.getBlockState(pos)`.
    fn block(&self, at: BlockPos) -> BlockStateId;
    /// `state.isAir()`, read as the sweep visits.
    fn is_air(&self, state: BlockStateId) -> bool;
    /// `state.getEntityInsideCollisionShape(level, pos, this)` for the walk.
    fn inside_shape(&mut self, state: BlockStateId, at: BlockPos) -> InsideShape;
    /// `collidedWithFluid(state.getFluidState(), pos, from, to)`.
    fn collided_with_fluid(
        &self,
        _at: BlockPos,
        _from: horizon_core::geometry::Vec3,
        _to: horizon_core::geometry::Vec3,
    ) -> bool {
        false
    }
    /// `advanceStep` → `state.entityInside`, then `onInsideBlock`: the kind's own
    /// per-block effects and the Part's contact, queueing into `effects`.
    fn entity_inside(
        &mut self,
        at: BlockPos,
        state: BlockStateId,
        step: i32,
        precise: bool,
        effects: &mut mod_api::InsideEffects,
    ) -> Result<(), Self::Error>;
    /// `advanceStep` → `fluidState.entityInside`.
    fn fluid_inside(
        &mut self,
        _at: BlockPos,
        _step: i32,
        _effects: &mut mod_api::InsideEffects,
    ) -> Result<(), Self::Error> {
        Ok(())
    }
    /// What the blocks this walk reads (`block`, `is_air`) are made of right now: the
    /// identity of the block table and the chunk map's `touch_cursor` (no column handed out mutably, inserted or
    /// removed while it is the same). Two looks with the same stamp read the same blocks. None: the walk keeps and
    /// shares nothing (the default).
    fn world_stamp(&self) -> Option<(usize, (u64, u64))> {
        None
    }
}

/// The cells one [`sweep_inside_blocks`] call found: the non-air blocks the box swept
/// through, each with the iteration it was reached at, and the iterations used. Working them out reads the blocks
/// and whether the entity is alive and nothing else, and changes nothing.
#[derive(Clone, Debug, PartialEq)]
pub struct Collected {
    pub iterations: i32,
    pub hits: Vec<(i32, BlockPos, BlockStateId)>,
}

#[cfg(test)]
thread_local! {
    /// The sweep calls of this thread that took cells an earlier sweep kept.
    pub static REPLAYED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// One [`Collected`] kept with everything it was worked out from: the call's own
/// arguments, the box swept, whether the entity was alive, and what the world was made of ([`InsideWalk::world_stamp`]).
#[derive(Clone, Debug)]
pub struct KeptWalk {
    from: horizon_core::geometry::Vec3,
    to: horizon_core::geometry::Vec3,
    max_iterations: i32,
    deflated: horizon_core::geometry::Aabb,
    stamp: (usize, (u64, u64)),
    alive: bool,
    found: Collected,
}

/// What a sweep does with the cells it finds: nothing special (`Off`, the walk as it
/// was), keeps each call's cells (`Record`), or takes them from the calls an earlier sweep of the same moves kept
/// (`Replay`) while what they were worked out from is the same. The server's player sweeps the same moves twice in
/// a tick (`server_stuck_in_blocks`, `server_block_damage`).
pub enum Share<'a> {
    Off,
    Record(&'a mut Vec<KeptWalk>),
    Replay {
        kept: &'a mut Vec<KeptWalk>,
        next: usize,
    },
}

impl KeptWalk {
    /// The call found no block to be inside of, with its entity alive: every cell it
    /// visited was air.
    pub fn found_nothing(&self) -> bool {
        self.alive && self.found.hits.is_empty()
    }
}

/// Whether sweeping `movements` finds no block to be inside of (what
/// [`sweep_movements`] would visit, without visiting): the check a debug build runs on every sweep left out.
pub fn finds_nothing<W: InsideWalk>(
    walk: &W,
    movements: &[horizon_world::entity_move::MovementRecord],
) -> bool {
    movements.iter().all(|movement| {
        let mut nothing = true;
        let _ = sweep_movement_segments::<()>(*movement, |from, to, budget| {
            let deflated = walk
                .bounds_at(to)
                .deflate(horizon_core::geometry::Vec3::new(1.0e-5, 1.0e-5, 1.0e-5));
            let found = collect_inside_blocks(walk, from, to, deflated, budget);
            nothing &= found.hits.is_empty();
            Ok(found.iterations + 1)
        });
        nothing
    })
}

/// The bits of a box's corners, for [`QuietBox`].
pub fn bounds_bits(b: horizon_core::geometry::Aabb) -> [u64; 6] {
    let (lo, hi) = (b.min_position(), b.max_position());
    [lo.x, lo.y, lo.z, hi.x, hi.y, hi.z].map(f64::to_bits)
}

/// "Nothing to be inside of around this box": a body that stands where it stood, in
/// a box whose blocks were not written, sweeps the same cells of air the tick before. Kept for the box `bounds` of
/// a body that did not move, after a sweep of its standstill found no block at all (every cell it read was air),
/// with the sections of the cells one block around the box (`BoxMemo`: as the chunk map and their write counts
/// say). While the box is the same and no block of those cells may have changed, [`sweep_movements`] of its still
/// move would read the same cells (the cells the deflated box reaches lie in them) and find air again, so it is left
/// out.
#[derive(Clone, Debug)]
pub struct QuietBox {
    bounds: [u64; 6],
    memo: crate::lan::box_memo::BoxMemo,
}

impl QuietBox {
    /// What a sweep of a body whose box is `bounds`, standing at `key` (its position's bits), found: nothing but
    /// air in the cells around the box now. None when the box is not finite or reaches too many sections.
    pub fn learn(
        world: &crate::world::World,
        bounds: horizon_core::geometry::Aabb,
        key: [u64; 3],
        facts: (usize, usize),
    ) -> Option<Self> {
        let (lo, hi) = (bounds.min_position(), bounds.max_position());
        let near = |v: f64| v.is_finite() && v.abs() < 1.0e9;
        if ![lo.x, lo.y, lo.z, hi.x, hi.y, hi.z].into_iter().all(near) {
            return None;
        }
        let cell = |v: f64, margin: i32| v.floor() as i32 + margin;
        let memo = crate::lan::box_memo::BoxMemo::keep(
            world,
            key,
            facts,
            [cell(lo.x, -1), cell(lo.y, -1), cell(lo.z, -1)],
            [cell(hi.x, 1), cell(hi.y, 1), cell(hi.z, 1)],
        )?;
        Some(Self {
            bounds: bounds_bits(bounds),
            memo,
        })
    }

    /// Whether the answer holds for a body whose box is `bounds` at `key`: the same box, the same block table, and
    /// no block of the cells written since.
    pub fn holds(
        &mut self,
        world: &crate::world::World,
        bounds: horizon_core::geometry::Aabb,
        key: [u64; 3],
        facts: (usize, usize),
    ) -> bool {
        self.bounds == bounds_bits(bounds) && self.memo.holds(world, key, facts)
    }
}

thread_local! {
    static INSIDE_HITS_POOL: std::cell::RefCell<Vec<Vec<(i32, BlockPos, BlockStateId)>>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

struct PooledHits(Vec<(i32, BlockPos, BlockStateId)>);

impl PooledHits {
    fn take() -> Self {
        let mut hits = INSIDE_HITS_POOL.with(|pool| {
            pool.try_borrow_mut()
                .ok()
                .and_then(|mut p| p.pop())
                .unwrap_or_default()
        });
        hits.clear();
        Self(hits)
    }
}

impl Drop for PooledHits {
    fn drop(&mut self) {
        let mut hits = std::mem::take(&mut self.0);
        hits.clear();
        if hits.capacity() > 0 && hits.capacity() <= 1024 {
            INSIDE_HITS_POOL.with(|pool| {
                if let Ok(mut p) = pool.try_borrow_mut()
                    && p.len() < 4
                {
                    p.push(hits);
                }
            });
        }
    }
}

/// The cells of the box `deflated` swept from `from` to `to` (the collecting half of `Entity.checkInsideBlocks`).
fn collect_inside_blocks_into<W: InsideWalk>(
    walk: &W,
    from: horizon_core::geometry::Vec3,
    to: horizon_core::geometry::Vec3,
    deflated: horizon_core::geometry::Aabb,
    max_iterations: i32,
    hits: &mut Vec<(i32, BlockPos, BlockStateId)>,
) -> i32 {
    hits.clear();
    let mut iterations = 0;
    let _ = horizon_core::geometry::sweep_intersected_blocks(
        from,
        to,
        deflated,
        1_000_000,
        |p, iteration| {
            if !walk.is_alive() || iteration >= max_iterations {
                return false;
            }
            iterations = iteration;
            let state = walk.block(p);
            if !walk.is_air(state) {
                hits.push((iteration, p, state));
            }
            true
        },
    );
    iterations
}

fn collect_inside_blocks<W: InsideWalk>(
    walk: &W,
    from: horizon_core::geometry::Vec3,
    to: horizon_core::geometry::Vec3,
    deflated: horizon_core::geometry::Aabb,
    max_iterations: i32,
) -> Collected {
    let mut hits = Vec::new();
    let iterations =
        collect_inside_blocks_into(walk, from, to, deflated, max_iterations, &mut hits);
    Collected { iterations, hits }
}

/// `Entity.checkInsideBlocks(from, to, …)`: the blocks the box at `to` sweeps through
/// from `from`, in the walk's order, each visited once, stopping when the entity dies
/// or the iteration budget runs out. Returns the iterations used plus one. Air is
/// passed over; a block is inside when its shape is the whole block, the move sweeps
/// its boxes, or its fluid collides, and the step advances before the block's
/// `entityInside` and again before the fluid's, as vanilla does.
pub fn sweep_inside_blocks<W: InsideWalk>(
    walk: &mut W,
    from: horizon_core::geometry::Vec3,
    to: horizon_core::geometry::Vec3,
    visited: &mut crate::fast_hash::FxHashSet<i64>,
    effects: &mut mod_api::InsideEffects,
    max_iterations: i32,
) -> Result<i32, W::Error> {
    sweep_inside_blocks_shared(
        walk,
        from,
        to,
        visited,
        effects,
        max_iterations,
        &mut Share::Off,
    )
}

/// [`sweep_inside_blocks`] with its cells kept or taken from an earlier sweep (`share`).
pub fn sweep_inside_blocks_shared<W: InsideWalk>(
    walk: &mut W,
    from: horizon_core::geometry::Vec3,
    to: horizon_core::geometry::Vec3,
    visited: &mut crate::fast_hash::FxHashSet<i64>,
    effects: &mut mod_api::InsideEffects,
    max_iterations: i32,
    share: &mut Share<'_>,
) -> Result<i32, W::Error> {
    let deflated = walk
        .bounds_at(to)
        .deflate(horizon_core::geometry::Vec3::new(1.0e-5, 1.0e-5, 1.0e-5));
    // Mth.square(0.9999900000002526): a long move counts every block it crosses as
    // precise.
    let far = 0.999_990_000_000_252_6_f64;
    let moved_far = from.distance_squared(to) > far * far;
    let mut pooled = PooledHits::take();
    let iterations = match share {
        Share::Off => {
            collect_inside_blocks_into(&*walk, from, to, deflated, max_iterations, &mut pooled.0)
        }
        Share::Record(kept) => {
            let found = collect_inside_blocks(&*walk, from, to, deflated, max_iterations);
            if let Some(stamp) = walk.world_stamp() {
                kept.push(KeptWalk {
                    from,
                    to,
                    max_iterations,
                    deflated,
                    stamp,
                    alive: walk.is_alive(),
                    found: found.clone(),
                });
            }
            pooled.0 = found.hits;
            found.iterations
        }
        Share::Replay { kept, next } => {
            let at = *next;
            *next += 1;
            let alive = walk.is_alive();
            // Only a call kept with the same arguments, box and world is taken: a walk that was alive then and
            // is dead now finds nothing (the first cell stops it), one that was dead then is worked out again.
            let stamp = walk.world_stamp();
            let same = match stamp {
                Some(stamp) => kept.get_mut(at).filter(|k| {
                    k.stamp == stamp
                        && k.max_iterations == max_iterations
                        && k.from == from
                        && k.to == to
                        && k.deflated == deflated
                        && k.alive
                }),
                None => None,
            };
            match same {
                Some(k) => {
                    #[cfg(test)]
                    REPLAYED.set(REPLAYED.get() + 1);
                    let found = if alive {
                        Collected {
                            iterations: k.found.iterations,
                            hits: std::mem::take(&mut k.found.hits),
                        }
                    } else {
                        Collected {
                            iterations: 0,
                            hits: Vec::new(),
                        }
                    };
                    // The old way works the same cells out again: a debug build checks both agree.
                    #[cfg(debug_assertions)]
                    debug_assert_eq!(
                        found,
                        collect_inside_blocks(&*walk, from, to, deflated, max_iterations),
                        "the shared inside walk disagrees with a new one"
                    );
                    pooled.0 = found.hits;
                    found.iterations
                }
                None => collect_inside_blocks_into(
                    &*walk,
                    from,
                    to,
                    deflated,
                    max_iterations,
                    &mut pooled.0,
                ),
            }
        }
    };
    for &(step, p, state) in &pooled.0 {
        let shape = walk.inside_shape(state, p);
        let inside_block = match shape {
            InsideShape::Full => true,
            InsideShape::Empty => false,
            InsideShape::Boxes(boxes) => walk
                .bounds_at(from)
                .collided_along_vector(to.subtract(from), &boxes),
        };
        let inside_fluid = walk.collided_with_fluid(p, from, to);
        if !(inside_block || inside_fluid) || !visited.insert(p.pack()) {
            continue;
        }
        if inside_block {
            // `isPrecise` and the step advance, then the block's own moment.
            let precise = moved_far || deflated.intersects(horizon_core::geometry::Aabb::block(p));
            effects.advance_step(step);
            walk.entity_inside(p, state, step, precise, effects)?;
        }
        if inside_fluid {
            effects.advance_step(step);
            walk.fluid_inside(p, step, effects)?;
        }
    }
    Ok(iterations + 1)
}

/// `Entity.checkInsideBlocks(movements, collector)`: every movement of a tick, each
/// axis of a recorded original in `axisStepOrder` within its own 16-iteration budget,
/// then the target alone when the budget ran out, over one visited set, ending with
/// `applyAndClear`'s flush left to the kind's own tick.
pub fn sweep_movements<W: InsideWalk>(
    walk: &mut W,
    movements: &[horizon_world::entity_move::MovementRecord],
    visited: &mut crate::fast_hash::FxHashSet<i64>,
    effects: &mut mod_api::InsideEffects,
) -> Result<(), W::Error> {
    sweep_movements_shared(walk, movements, visited, effects, &mut Share::Off)
}

/// [`sweep_movements`] with each call's cells kept or taken from an earlier sweep
/// (`share`; `Share::Off` is the plain sweep).
pub fn sweep_movements_shared<W: InsideWalk>(
    walk: &mut W,
    movements: &[horizon_world::entity_move::MovementRecord],
    visited: &mut crate::fast_hash::FxHashSet<i64>,
    effects: &mut mod_api::InsideEffects,
    share: &mut Share<'_>,
) -> Result<(), W::Error> {
    for movement in movements {
        sweep_movement_segments(*movement, |from, to, budget| {
            sweep_inside_blocks_shared(walk, from, to, visited, effects, budget, share)
        })?;
    }
    Ok(())
}

/// Split a recorded move in vanilla's axis order, sharing the step budget across segments.
/// The visitor reports how many steps it used, or stops the walk with an error.
pub fn sweep_movement_segments<E>(
    movement: horizon_world::entity_move::MovementRecord,
    mut sweep: impl FnMut(
        horizon_core::geometry::Vec3,
        horizon_core::geometry::Vec3,
        i32,
    ) -> Result<i32, E>,
) -> Result<(), E> {
    use horizon_core::geometry::{Axis, Direction};
    let mut from = movement.from;
    let delta = movement.to.subtract(from);
    let mut budget = 16;
    match movement.original {
        Some(original) if delta.length_squared() > 0.0 => {
            for axis in original.step_order() {
                let step = delta.component(axis);
                if step != 0.0 {
                    let to = from.relative(
                        match axis {
                            Axis::X => Direction::East,
                            Axis::Y => Direction::Up,
                            Axis::Z => Direction::South,
                        },
                        step,
                    );
                    budget -= sweep(from, to, budget)?;
                    from = to;
                }
            }
        }
        _ => {
            budget -= sweep(movement.from, movement.to, budget)?;
        }
    }
    if budget <= 0 {
        sweep(movement.to, movement.to, 1)?;
    }
    Ok(())
}

#[derive(Clone, Copy, Debug)]
pub struct Contact<'a> {
    pub entity: i32,
    pub kind: &'a str,
    pub state: BlockStateId,
    pub position: BlockPos,
}

/// Where the contacts are answered: the game binds these to the hooks of the block
/// parts, and says which block states have a part for each.
pub struct Hooks {
    /// `Block.stepOn` for a mod block, in the dimension.
    pub step_on: fn(&str, Contact<'_>),
    pub any_inside: fn() -> bool,
    pub inside_listens: fn(BlockStateId) -> bool,
    pub pass_listens: fn(BlockStateId) -> bool,
    pub fall_listens: fn(BlockStateId) -> bool,
    pub bounce_listens: fn(BlockStateId) -> bool,
    /// `Block.fallOn`: change `damage`, the fall damage `causeFallDamage` calculated, and
    /// push the writes the part asks for.
    pub fall_on: fn(&str, &mut DamageLevel<'_>, Contact<'_>, f64, &mut f32, &mut Vec<LandingWrite>),
    /// `Block.bounceOn`: change `movement`, the movement the bounce leaves the entity.
    pub bounce_on:
        fn(&str, &mut DamageLevel<'_>, Contact<'_>, f64, &mut horizon_core::geometry::Vec3),
    /// `Block.entityInside` told mid-walk: the part's own contact on the level
    /// host, its whole callback staged into the fresh collector and write list,
    /// so only an answering callback's writes reach the walk.
    pub inside_fire: fn(
        &mut DamageLevel<'_>,
        &'static str,
        Contact<'_>,
        bool,
        &mod_api::SweptEntity,
        &mut mod_api::InsideEffects,
        &mut Vec<InsideWrite>,
    ),
}

pub static HOOKS: OnceLock<Hooks> = OnceLock::new();

/// Where `IBlockExtension.getBounceRestitution` is answered, on both sides: the game says
/// which block states have a part for it and binds the part's answer.
pub struct RestitutionHooks {
    pub listens: fn(BlockStateId) -> bool,
    /// Change `factor`, the restitution of `Contact`'s block, for the entity landing on it.
    pub restitution: fn(&mut DamageLevel<'_>, Contact<'_>, &mut f32),
}

pub static RESTITUTION_HOOKS: OnceLock<RestitutionHooks> = OnceLock::new();

/// What a contact asked to keep until the entity's batch ends, delivered in
/// the order it happened: the parts' `entity_inside` contacts themselves fire
/// mid-walk now, on the shared inside sweep, so what stays here is the level
/// writes they and the landings asked for, and the minecart passes.
#[derive(Clone, Debug, PartialEq)]
pub enum Pending {
    Landed(Landed),
    MinecartPass(MinecartPass),
    /// Level writes a mid-walk `entity_inside` part asked for, at the block it
    /// touched: applied at the batch end, guarded on the touched state.
    InsideWritten(InsideWritten),
}

/// The level writes an `entity_inside` part asked for at one block.
#[derive(Clone, Debug, PartialEq)]
pub struct InsideWritten {
    pub state: BlockStateId,
    pub position: BlockPos,
    pub writes: Vec<InsideWrite>,
}

/// An entity that landed on a block whose Part asked for writes (`Block.fallOn`).
#[derive(Clone, Debug, PartialEq)]
pub struct Landed {
    pub state: BlockStateId,
    pub position: BlockPos,
    pub writes: Vec<LandingWrite>,
}

/// A minecart on a rail whose Part listens to `minecart_pass`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MinecartPass {
    pub entity: i32,
    pub state: BlockStateId,
    pub position: BlockPos,
}

#[derive(Clone, Copy)]
enum LevelScope {
    Server(&'static str),
    Client(&'static str),
}

thread_local! {
    static LEVEL: Cell<Option<LevelScope>> = const { Cell::new(None) };
    static PENDING: RefCell<Vec<Pending>> = const { RefCell::new(Vec::new()) };
}

/// Scope authority to this thread and restore it even on an error or panic.
/// Nested guest actions may temporarily enter a different dimension.
pub fn in_level<R>(dimension: Option<&'static str>, f: impl FnOnce() -> R) -> R {
    in_scope(dimension.map(LevelScope::Server), f)
}

/// Scope the local player's inside walk without authorizing server contacts.
pub fn in_client_level<R>(dimension: &'static str, f: impl FnOnce() -> R) -> R {
    in_scope(Some(LevelScope::Client(dimension)), f)
}

fn in_scope<R>(level: Option<LevelScope>, f: impl FnOnce() -> R) -> R {
    struct Restore(Option<LevelScope>);
    impl Drop for Restore {
        fn drop(&mut self) {
            LEVEL.set(self.0);
        }
    }
    let _restore = Restore(LEVEL.replace(level));
    f()
}

/// `Block.stepOn` for a mod block: the entity stands on `contact`'s block.
pub fn step_on(block: &str, contact: Contact<'_>) {
    if block.starts_with("minecraft:") {
        return;
    }
    if let Some(dimension) = current_level()
        && let Some(hooks) = HOOKS.get()
    {
        (hooks.step_on)(dimension, contact);
    }
}

/// The authoritative dimension of the current thread's server contacts.
pub fn current_level() -> Option<&'static str> {
    match LEVEL.get() {
        Some(LevelScope::Server(dimension)) => Some(dimension),
        _ => None,
    }
}

/// The player's inside walk runs on both sides, unlike other contact hooks.
pub(crate) fn inside_level() -> Option<(&'static str, bool)> {
    match LEVEL.get()? {
        LevelScope::Server(dimension) => Some((dimension, false)),
        LevelScope::Client(dimension) => Some((dimension, true)),
    }
}

/// Whether a part of the block `state` answers `fall_on`.
pub fn fall_listens(state: BlockStateId) -> bool {
    HOOKS.get().is_some_and(|hooks| (hooks.fall_listens)(state))
}

/// `Block.fallOn`: the fall damage `damage` calculated for the entity that landed on
/// `contact`'s block, after any part of that block changed it. A non-finite answer is
/// ignored and a negative one is zero. The writes the part asked for are kept until the
/// entity's batch ends. Nothing runs off the server or without a part.
pub fn fall(level: &mut DamageLevel<'_>, contact: Contact<'_>, distance: f64, damage: f32) -> f32 {
    let (Some(dimension), Some(hooks)) = (current_level(), HOOKS.get()) else {
        return damage;
    };
    if !(hooks.fall_listens)(contact.state) {
        return damage;
    }
    let mut answer = damage;
    let mut writes = Vec::new();
    (hooks.fall_on)(
        dimension,
        level,
        contact,
        distance,
        &mut answer,
        &mut writes,
    );
    landed(contact.state, contact.position, writes);
    accepted_damage(answer, damage)
}

/// A part's fall damage answer: negative is zero, and a non-finite one is ignored.
fn accepted_damage(answer: f32, kept: f32) -> f32 {
    if answer.is_finite() {
        answer.max(0.0)
    } else {
        kept
    }
}

/// A part's bounce answer, ignored unless every component is finite.
fn accepted_movement(
    answer: horizon_core::geometry::Vec3,
    kept: horizon_core::geometry::Vec3,
) -> horizon_core::geometry::Vec3 {
    if answer.x.is_finite() && answer.y.is_finite() && answer.z.is_finite() {
        answer
    } else {
        kept
    }
}

/// `Block.bounceOn`: the movement a bounce off `contact`'s block leaves, after any part of
/// that block changed it. A non-finite answer is ignored.
pub fn bounce(
    level: &mut DamageLevel<'_>,
    contact: Contact<'_>,
    fall_distance: f64,
    movement: horizon_core::geometry::Vec3,
) -> horizon_core::geometry::Vec3 {
    let (Some(dimension), Some(hooks)) = (current_level(), HOOKS.get()) else {
        return movement;
    };
    if !(hooks.bounce_listens)(contact.state) {
        return movement;
    }
    let mut answer = movement;
    (hooks.bounce_on)(dimension, level, contact, fall_distance, &mut answer);
    accepted_movement(answer, movement)
}

/// Whether a part of the block `state` answers `bounce_restitution`.
pub fn restitution_listens(state: BlockStateId) -> bool {
    RESTITUTION_HOOKS
        .get()
        .is_some_and(|hooks| (hooks.listens)(state))
}

/// `Entity.getBlockBounciness`' `Block.getBounceRestitution` for the entity landing on
/// `contact`'s block, whose own restitution is `own`, after any part of that block changed it
/// (`IBlockExtension.getBounceRestitution`) in `level`, on either side. A non-finite answer is
/// ignored: it would make the entity's velocity not a number.
pub fn bounce_restitution(level: &mut DamageLevel<'_>, contact: Contact<'_>, own: f32) -> f32 {
    let Some(hooks) = RESTITUTION_HOOKS.get() else {
        return own;
    };
    if !(hooks.listens)(contact.state) {
        return own;
    }
    let mut answer = own;
    (hooks.restitution)(level, contact, &mut answer);
    if answer.is_finite() { answer } else { own }
}

/// Keep the writes a landing on the block `state` at `position` asked for until the
/// entity's batch ends; nothing is kept when none were asked.
pub fn landed(state: BlockStateId, position: BlockPos, writes: Vec<LandingWrite>) {
    if !writes.is_empty() {
        PENDING.with_borrow_mut(|pending| {
            pending.push(Pending::Landed(Landed {
                state,
                position,
                writes,
            }));
        });
    }
}

/// Keep the level writes a mid-walk `entity_inside` contact asked for until the
/// entity's batch ends; nothing is kept when none were asked.
pub fn inside_written(state: BlockStateId, position: BlockPos, writes: Vec<InsideWrite>) {
    if !writes.is_empty() {
        PENDING.with_borrow_mut(|pending| {
            pending.push(Pending::InsideWritten(InsideWritten {
                state,
                position,
                writes,
            }));
        });
    }
}

/// Note a minecart on the rail `state` at `position`, if a part there listens; a world
/// without such a part pays one test per rail step.
pub fn minecart_pass(entity: i32, state: BlockStateId, position: BlockPos) {
    if current_level().is_some() && HOOKS.get().is_some_and(|hooks| (hooks.pass_listens)(state)) {
        PENDING.with_borrow_mut(|pending| {
            pending.push(Pending::MinecartPass(MinecartPass {
                entity,
                state,
                position,
            }));
        });
    }
}

/// Whether any contact is noted and not taken yet.
pub fn has_pending() -> bool {
    PENDING.with_borrow(|pending| !pending.is_empty())
}

/// Number of contacts currently queued.
pub fn pending_len() -> usize {
    PENDING.with_borrow(Vec::len)
}

/// Discard contacts queued after `len`, preserving earlier entries.
pub fn truncate_pending(len: usize) {
    PENDING.with_borrow_mut(|pending| pending.truncate(len));
}

/// The contacts noted since the last call, in the order they happened.
pub fn take_pending() -> Vec<Pending> {
    PENDING.with_borrow_mut(std::mem::take)
}

/// `Entity.checkInsideBlocks`' `isPrecise` for the block at `position`: the
/// move from `from` to `to` was long, or the box at `to` touches the block.
pub fn is_precise(
    from: horizon_core::geometry::Vec3,
    to: horizon_core::geometry::Vec3,
    at_target: horizon_core::geometry::Aabb,
    position: BlockPos,
) -> bool {
    let far = 0.999_990_000_000_252_6_f64;
    from.distance_squared(to) > far * far
        || at_target.intersects(horizon_core::geometry::Aabb::block(position))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn truncate_pending_discards_only_later_writes() {
        let _ = take_pending();
        let earlier = BlockPos::new(1, 64, 2);
        let later = BlockPos::new(3, 64, 4);
        landed(
            BlockStateId(10),
            earlier,
            vec![LandingWrite::DestroyBlock { drop: true }],
        );
        let mark = pending_len();
        landed(
            BlockStateId(20),
            later,
            vec![LandingWrite::DestroyBlock { drop: false }],
        );
        truncate_pending(mark);
        let kept = take_pending();
        assert_eq!(
            kept,
            vec![Pending::Landed(Landed {
                state: BlockStateId(10),
                position: earlier,
                writes: vec![LandingWrite::DestroyBlock { drop: true }],
            })]
        );
    }

    /// `checkInsideBlocks`' `isPrecise`: a long move, or the box at the target
    /// touching the block.
    #[test]
    fn precision_follows_the_move_length_and_the_box() {
        use horizon_core::geometry::{Aabb, Vec3};
        let at = Aabb::new(Vec3::new(2.25, 2.0, 3.25), Vec3::new(2.75, 2.5, 3.75));
        let block = BlockPos::new(2, 2, 3);
        let from = Vec3::new(2.5, 2.0, 3.5);
        assert!(is_precise(from, from, at, block));
        assert!(!is_precise(from, from, at, BlockPos::new(1, 2, 3)));
        assert!(is_precise(
            Vec3::new(0.5, 2.0, 3.5),
            from,
            at,
            BlockPos::new(1, 2, 3)
        ));
    }

    /// `getEntityInsideCollisionShape`: powder snow is the whole block until
    /// the entity falls faster than 2.5, then the 0.9-high falling shape; the
    /// cauldrons' content top follows their level; tripwire and end portal
    /// keep their thin shapes; everything else is the whole block.
    #[test]
    fn inside_shapes_follow_the_block_overrides() {
        use horizon_world::block_state_properties::BlockProperties;
        let at = BlockPos::new(3, 64, -2);
        let empty = BlockProperties::default();
        assert_eq!(
            entity_inside_shape("minecraft:powder_snow", &empty, 2.5, at),
            InsideShape::Full
        );
        let falling = entity_inside_shape("minecraft:powder_snow", &empty, 2.6, at);
        let InsideShape::Boxes(boxes) = &falling else {
            panic!("falling powder snow keeps its shape");
        };
        assert_eq!(boxes.len(), 1);
        assert_eq!(boxes[0].min_position().y, 64.0);
        assert_eq!(boxes[0].max_position().y, 64.0 + f64::from(0.9_f32));
        assert_eq!(boxes[0].min_position().x, 3.0);
        assert_eq!(boxes[0].max_position().z, -1.0);

        let mut level3 = BlockProperties::new();
        level3.insert("level".into(), "3".into());
        let InsideShape::Boxes(water) =
            entity_inside_shape("minecraft:water_cauldron", &level3, 0.0, at)
        else {
            panic!("a layered cauldron keeps its shape");
        };
        // Content top at level 3: (6 + 3*3) / 16 above the block's base.
        assert!(
            water
                .iter()
                .any(|b| b.max_position().y == 64.0 + 15.0 / 16.0
                    && b.min_position().x == 3.0 + 2.0 / 16.0)
        );

        let mut attached = BlockProperties::new();
        attached.insert("attached".into(), "true".into());
        let InsideShape::Boxes(wire) =
            entity_inside_shape("minecraft:tripwire", &attached, 0.0, at)
        else {
            panic!("a tripwire keeps its shape");
        };
        assert_eq!(
            wire[0].max_position().y - wire[0].min_position().y,
            1.5 / 16.0
        );
        let InsideShape::Boxes(loose) = entity_inside_shape("minecraft:tripwire", &empty, 0.0, at)
        else {
            panic!("a loose tripwire keeps its shape");
        };
        assert_eq!(
            loose[0].max_position().y - loose[0].min_position().y,
            8.0 / 16.0
        );

        assert_eq!(
            entity_inside_shape("minecraft:stone", &empty, 9.0, at),
            InsideShape::Full
        );
    }

    /// A fall answer is clamped at zero and a non-finite one ignored; a bounce answer is
    /// used unless one component is non-finite.
    #[test]
    fn landing_answers_are_checked() {
        use horizon_core::geometry::Vec3;
        assert_eq!(accepted_damage(-2.0, 3.0), 0.0);
        assert_eq!(accepted_damage(5.0, 3.0), 5.0);
        assert_eq!(accepted_damage(f32::NAN, 3.0), 3.0);
        let kept = Vec3::new(0.0, 0.8, 0.0);
        assert_eq!(
            accepted_movement(Vec3::new(0.0, 0.4, 0.0), kept),
            Vec3::new(0.0, 0.4, 0.0)
        );
        assert_eq!(
            accepted_movement(Vec3::new(0.0, f64::INFINITY, 0.0), kept),
            kept
        );
    }

    /// A walk over a named grid: what it visited, in the walk's order, block moments
    /// and fluid moments apart.
    #[derive(Default)]
    struct Grid {
        blocks: std::collections::HashMap<[i32; 3], (BlockStateId, InsideShape, bool)>,
        fluid: std::collections::HashSet<[i32; 3]>,
        alive: bool,
        visits: Vec<(i32, [i32; 3], &'static str)>,
        /// How many blocks were written: the grid's `world_stamp`.
        writes: u64,
    }
    const STONE: BlockStateId = BlockStateId(1);
    impl Grid {
        fn cell(&mut self, at: [i32; 3], shape: InsideShape, fluid: bool) -> &mut Self {
            self.writes += 1;
            self.blocks.insert(at, (STONE, shape, fluid));
            if fluid {
                self.fluid.insert(at);
            }
            self
        }
    }
    impl super::InsideWalk for Grid {
        type Error = ();
        fn bounds_at(&self, at: horizon_core::geometry::Vec3) -> horizon_core::geometry::Aabb {
            horizon_core::geometry::Aabb::new(
                at.subtract(horizon_core::geometry::Vec3::new(0.3, 0.0, 0.3)),
                at.add_vector(horizon_core::geometry::Vec3::new(0.3, 1.8, 0.3)),
            )
        }
        fn is_alive(&self) -> bool {
            self.alive
        }
        fn world_stamp(&self) -> Option<(usize, (u64, u64))> {
            Some((1, (7, self.writes)))
        }
        fn block(&self, at: BlockPos) -> BlockStateId {
            self.blocks
                .get(&[at.x, at.y, at.z])
                .map_or(BlockStateId(0), |(state, _, _)| *state)
        }
        fn is_air(&self, state: BlockStateId) -> bool {
            state == BlockStateId(0)
        }
        fn inside_shape(&mut self, state: BlockStateId, at: BlockPos) -> InsideShape {
            match self.blocks.get(&[at.x, at.y, at.z]) {
                Some((block, shape, _)) if *block == state => shape.clone(),
                _ => InsideShape::Full,
            }
        }
        fn collided_with_fluid(
            &self,
            at: BlockPos,
            _: horizon_core::geometry::Vec3,
            _: horizon_core::geometry::Vec3,
        ) -> bool {
            self.fluid.contains(&[at.x, at.y, at.z])
        }
        fn entity_inside(
            &mut self,
            at: BlockPos,
            _: BlockStateId,
            step: i32,
            precise: bool,
            _: &mut mod_api::InsideEffects,
        ) -> Result<(), ()> {
            self.visits.push((
                step,
                [at.x, at.y, at.z],
                if precise { "precise" } else { "rough" },
            ));
            Ok(())
        }
        fn fluid_inside(
            &mut self,
            at: BlockPos,
            step: i32,
            _: &mut mod_api::InsideEffects,
        ) -> Result<(), ()> {
            self.visits.push((step, [at.x, at.y, at.z], "fluid"));
            Ok(())
        }
    }

    fn records(
        from_to: [([f64; 3], [f64; 3]); 2],
    ) -> [horizon_world::entity_move::MovementRecord; 2] {
        from_to.map(|(from, to)| horizon_world::entity_move::MovementRecord {
            from: horizon_core::geometry::Vec3::new(from[0], from[1], from[2]),
            to: horizon_core::geometry::Vec3::new(to[0], to[1], to[2]),
            original: None,
        })
    }

    fn walk(grid: &mut Grid, movements: &[horizon_world::entity_move::MovementRecord]) {
        let mut visited = crate::fast_hash::FxHashSet::default();
        super::sweep_movements(grid, movements, &mut visited, &mut Default::default()).unwrap();
    }

    /// The walk visits a straight move's blocks in move order, one step each, `precise`
    /// when the box at the target touches the block.
    #[test]
    fn a_straight_move_visits_in_order() {
        let mut grid = Grid {
            alive: true,
            ..Grid::default()
        };
        for x in 1..=3 {
            grid.cell([x, 64, 1], InsideShape::Full, false);
        }
        walk(
            &mut grid,
            &records([
                ([0.5, 64.0, 1.5], [3.5, 64.0, 1.5]),
                ([0.5, 64.0, 1.5], [3.5, 64.0, 1.5]),
            ]),
        );
        // The move crosses three blocks, so it is `movedFar`: every block is precise.
        assert_eq!(
            grid.visits,
            vec![
                (1, [1, 64, 1], "precise"),
                (2, [2, 64, 1], "precise"),
                (3, [3, 64, 1], "precise"),
            ]
        );
    }

    /// A recorded original walks its axes in `axisStepOrder`: y first, then the longer
    /// horizontal axis, with a fresh step per axis.
    #[test]
    fn an_axis_original_walks_y_first_then_the_longer_axis() {
        let mut grid = Grid {
            alive: true,
            ..Grid::default()
        };
        grid.cell([1, 64, 1], InsideShape::Full, false);
        grid.cell([1, 65, 1], InsideShape::Full, false);
        grid.cell([1, 66, 2], InsideShape::Full, false);
        let record = horizon_world::entity_move::MovementRecord {
            from: horizon_core::geometry::Vec3::new(1.5, 64.5, 1.5),
            to: horizon_core::geometry::Vec3::new(1.5, 66.5, 2.5),
            original: Some(horizon_core::geometry::Vec3::new(0.0, 2.0, 1.0)),
        };
        let mut visited = crate::fast_hash::FxHashSet::default();
        super::sweep_movements(&mut grid, &[record], &mut visited, &mut Default::default())
            .unwrap();
        assert_eq!(
            grid.visits,
            vec![
                (0, [1, 64, 1], "precise"),
                (0, [1, 65, 1], "precise"),
                (1, [1, 66, 2], "precise")
            ]
        );
    }

    /// Air is passed over, an empty shape is never inside, boxes sweep the move, and
    /// one visited set covers every movement of the tick.
    #[test]
    fn shapes_decide_inside_and_visited_is_shared() {
        let mut grid = Grid {
            alive: true,
            ..Grid::default()
        };
        grid.cell([1, 64, 1], InsideShape::Empty, false);
        // A one-high top slab shape the standing box only reaches at the end.
        grid.cell(
            [2, 64, 1],
            InsideShape::Boxes(vec![horizon_core::geometry::Aabb::new(
                horizon_core::geometry::Vec3::new(2.0, 64.9, 1.0),
                horizon_core::geometry::Vec3::new(3.0, 65.0, 2.0),
            )]),
            false,
        );
        grid.cell([3, 64, 1], InsideShape::Full, false);
        // The way back crosses both again over the same visited set: nothing new.
        walk(
            &mut grid,
            &records([
                ([0.5, 64.0, 1.5], [3.5, 64.0, 1.5]),
                ([3.5, 64.0, 1.5], [0.5, 64.0, 1.5]),
            ]),
        );
        assert_eq!(
            grid.visits,
            vec![(2, [2, 64, 1], "precise"), (3, [3, 64, 1], "precise")]
        );
    }

    /// The block's moment and the fluid's each get their own step advance, block first,
    /// and a dead entity stops the walk.
    #[test]
    fn fluid_advances_after_the_block_and_death_stops_the_walk() {
        let mut grid = Grid {
            alive: true,
            ..Grid::default()
        };
        grid.cell([1, 64, 1], InsideShape::Full, true);
        grid.cell([2, 64, 1], InsideShape::Full, false);
        walk(
            &mut grid,
            &records([
                ([0.5, 64.0, 1.5], [2.5, 64.0, 1.5]),
                ([0.5, 64.0, 1.5], [2.5, 64.0, 1.5]),
            ]),
        );
        assert_eq!(
            grid.visits,
            vec![
                (1, [1, 64, 1], "precise"),
                (1, [1, 64, 1], "fluid"),
                (2, [2, 64, 1], "precise"),
            ]
        );
        grid.alive = false;
        grid.visits.clear();
        walk(
            &mut grid,
            &records([
                ([0.5, 64.0, 1.5], [2.5, 64.0, 1.5]),
                ([0.5, 64.0, 1.5], [2.5, 64.0, 1.5]),
            ]),
        );
        assert!(grid.visits.is_empty(), "a dead entity is not walked");
    }

    /// A move over the 16-iteration budget ends with the target checked alone.
    #[test]
    fn an_exhausted_budget_checks_the_target_alone() {
        let mut grid = Grid {
            alive: true,
            ..Grid::default()
        };
        for x in 1..=20 {
            grid.cell([x, 64, 1], InsideShape::Full, false);
        }
        walk(
            &mut grid,
            &records([
                ([0.5, 64.0, 1.5], [20.5, 64.0, 1.5]),
                ([0.5, 64.0, 1.5], [20.5, 64.0, 1.5]),
            ]),
        );
        // The budget ran out mid-move: fifteen cells on the way, then the target
        // alone, and nothing between them.
        assert_eq!(grid.visits.len(), 16);
        assert_eq!(grid.visits[0], (1, [1, 64, 1], "precise"));
        assert_eq!(grid.visits[14], (15, [15, 64, 1], "precise"));
        assert_eq!(grid.visits[15], (0, [20, 64, 1], "precise"));
        assert!(
            !grid
                .visits
                .iter()
                .any(|&(_, p, _)| (16..20).contains(&p[0])),
            "nothing between the budget and the target is visited"
        );
    }

    fn walk_shared(
        grid: &mut Grid,
        movements: &[horizon_world::entity_move::MovementRecord],
        share: &mut super::Share<'_>,
    ) {
        let mut visited = crate::fast_hash::FxHashSet::default();
        super::sweep_movements_shared(
            grid,
            movements,
            &mut visited,
            &mut Default::default(),
            share,
        )
        .unwrap();
    }

    /// A grid with stone, a slab-like shape, a fluid and a column of blocks the walk crosses on a straight move, and
    /// the moves over it: an axis original and a plain one.
    fn shared_fixture() -> (Grid, Vec<horizon_world::entity_move::MovementRecord>) {
        let mut grid = Grid {
            alive: true,
            ..Grid::default()
        };
        for x in 1..=3 {
            grid.cell([x, 64, 1], InsideShape::Full, false);
        }
        grid.cell([2, 65, 1], InsideShape::Full, true);
        grid.cell([1, 66, 2], InsideShape::Empty, false);
        let moves = vec![
            horizon_world::entity_move::MovementRecord {
                from: horizon_core::geometry::Vec3::new(1.5, 64.5, 1.5),
                to: horizon_core::geometry::Vec3::new(1.5, 66.5, 2.5),
                original: Some(horizon_core::geometry::Vec3::new(0.0, 2.0, 1.0)),
            },
            horizon_world::entity_move::MovementRecord {
                from: horizon_core::geometry::Vec3::new(0.5, 64.0, 1.5),
                to: horizon_core::geometry::Vec3::new(3.5, 64.0, 1.5),
                original: None,
            },
        ];
        (grid, moves)
    }

    /// A sweep that takes the cells an earlier sweep of the same moves kept visits
    /// exactly what a new sweep visits, in the same order with the same steps.
    #[test]
    fn a_replayed_sweep_visits_what_a_new_one_visits() {
        let (mut plain, moves) = shared_fixture();
        walk(&mut plain, &moves);
        assert!(!plain.visits.is_empty());
        let (mut shared, moves) = shared_fixture();
        let mut kept = Vec::new();
        walk_shared(&mut shared, &moves, &mut super::Share::Record(&mut kept));
        assert_eq!(shared.visits, plain.visits, "recording changes nothing");
        assert_eq!(
            kept.len(),
            3,
            "one kept call for each of the two axis steps and for the plain move"
        );
        shared.visits.clear();
        walk_shared(
            &mut shared,
            &moves,
            &mut super::Share::Replay {
                kept: &mut kept,
                next: 0,
            },
        );
        assert_eq!(shared.visits, plain.visits, "replaying visits the same");
    }

    /// Whatever the replayed cells were worked out from changing means they are not
    /// taken: a block written between the sweeps, moves that are not the kept ones, an entity that died.
    #[test]
    fn a_replay_works_the_cells_out_again_when_what_they_came_from_changed() {
        // A block written (the grid's stamp moved): the new block is visited.
        let (mut grid, moves) = shared_fixture();
        let mut kept = Vec::new();
        walk_shared(&mut grid, &moves, &mut super::Share::Record(&mut kept));
        grid.cell([3, 65, 1], InsideShape::Full, false);
        grid.visits.clear();
        walk_shared(
            &mut grid,
            &moves,
            &mut super::Share::Replay {
                kept: &mut kept,
                next: 0,
            },
        );
        let (mut reference, _) = shared_fixture();
        reference.cell([3, 65, 1], InsideShape::Full, false);
        walk(&mut reference, &moves);
        assert_eq!(grid.visits, reference.visits, "a write is seen");
        // Other moves than the kept ones.
        let (mut grid, moves) = shared_fixture();
        let mut kept = Vec::new();
        walk_shared(&mut grid, &moves, &mut super::Share::Record(&mut kept));
        let other = &moves[1..];
        grid.visits.clear();
        walk_shared(
            &mut grid,
            other,
            &mut super::Share::Replay {
                kept: &mut kept,
                next: 0,
            },
        );
        let (mut reference, _) = shared_fixture();
        walk(&mut reference, other);
        assert_eq!(grid.visits, reference.visits, "other moves are swept anew");
        // Alive when kept, dead at the replay: nothing is visited, as a new sweep finds.
        let (mut grid, moves) = shared_fixture();
        let mut kept = Vec::new();
        walk_shared(&mut grid, &moves, &mut super::Share::Record(&mut kept));
        grid.alive = false;
        grid.visits.clear();
        walk_shared(
            &mut grid,
            &moves,
            &mut super::Share::Replay {
                kept: &mut kept,
                next: 0,
            },
        );
        assert!(grid.visits.is_empty(), "a dead entity is not walked");
        // Dead when kept, alive at the replay: the cells are worked out (nothing was kept as found).
        let (mut grid, moves) = shared_fixture();
        grid.alive = false;
        let mut kept = Vec::new();
        walk_shared(&mut grid, &moves, &mut super::Share::Record(&mut kept));
        grid.alive = true;
        walk_shared(
            &mut grid,
            &moves,
            &mut super::Share::Replay {
                kept: &mut kept,
                next: 0,
            },
        );
        let (mut reference, moves) = shared_fixture();
        walk(&mut reference, &moves);
        assert_eq!(grid.visits, reference.visits);
    }

    /// `finds_nothing` says "nothing" exactly where a sweep visits nothing: an empty
    /// grid, a dead entity, and not where the fixture's blocks are.
    #[test]
    fn finds_nothing_agrees_with_a_sweep_that_visits() {
        let (mut grid, moves) = shared_fixture();
        assert!(!super::finds_nothing(&grid, &moves));
        walk(&mut grid, &moves);
        assert!(!grid.visits.is_empty());
        let empty = Grid {
            alive: true,
            ..Grid::default()
        };
        assert!(super::finds_nothing(&empty, &moves));
        let (mut dead, moves) = shared_fixture();
        dead.alive = false;
        assert!(super::finds_nothing(&dead, &moves));
        dead.visits.clear();
        walk(&mut dead, &moves);
        assert!(dead.visits.is_empty());
    }

    /// A quiet box holds for its own box and key while no block of the cells around it
    /// may have changed (a write elsewhere, in another section of its column, leaves it), and not after a write in
    /// them, for another box, key or block table.
    #[test]
    fn a_quiet_box_holds_until_a_block_around_it_is_written() {
        use crate::world::World;
        use horizon_core::geometry::{Aabb, Vec3};
        use std::sync::Arc;
        let mut w = World::new(BlockStateId(0), 0);
        for (x, z) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
            w.chunks
                .insert((x, z), Arc::new(crate::chunk::Chunk::empty(x, z)));
        }
        let bounds = Aabb::new(Vec3::new(5.7, 64.0, 5.7), Vec3::new(6.3, 65.8, 6.3));
        let (key, facts) = ([1, 2, 3], (9, 0));
        let mut quiet = super::QuietBox::learn(&w, bounds, key, facts).unwrap();
        assert!(quiet.holds(&w, bounds, key, facts));
        w.set(20, 64, 20, BlockStateId(1)).unwrap();
        assert!(
            quiet.holds(&w, bounds, key, facts),
            "a write in another chunk"
        );
        w.set(15, 120, 15, BlockStateId(1)).unwrap();
        assert!(
            quiet.holds(&w, bounds, key, facts),
            "a write in another section of its column"
        );
        let other = Aabb::new(Vec3::new(5.7, 64.0, 5.7), Vec3::new(6.3, 65.6, 6.3));
        assert!(!quiet.holds(&w, other, key, facts), "another box");
        assert!(
            !quiet.holds(&w, bounds, [1, 2, 4], facts),
            "another position"
        );
        assert!(
            !quiet.holds(&w, bounds, key, (10, 0)),
            "another block table"
        );
        // A block one cell beside the box, in the cells kept: the answer is gone.
        w.set(7, 65, 6, BlockStateId(1)).unwrap();
        assert!(
            !quiet.holds(&w, bounds, key, facts),
            "a write around the box"
        );
        // A box that is not a number is never kept.
        let nan = Aabb::new(Vec3::new(f64::NAN, 64.0, 5.7), Vec3::new(6.3, 65.8, 6.3));
        assert!(super::QuietBox::learn(&w, nan, key, facts).is_none());
    }
}

#[cfg(test)]
mod around_cells_tests {
    use super::{MAX_INSET, around_cells, cells};
    use horizon_core::geometry::{Aabb, Vec3};

    /// The gate's cells hold every cell a scan of the box deflated by an inset
    /// up to `MAX_INSET` reads, for a marker's point box and thin boxes on and
    /// off whole coordinates, at section and chunk edges.
    #[test]
    fn the_gate_covers_every_inset_scan_of_a_thin_box() {
        let corners = [0.0, 16.0, -16.0, 15.9995, 0.5, -0.0004];
        let sizes = [0.0, 1.0e-6, 0.0015, 0.6];
        for &at in &corners {
            for &size in &sizes {
                let bounds = Aabb::new(
                    Vec3::new(at, at + 64.0, at),
                    Vec3::new(at + size, at + 64.0 + size, at + size),
                );
                let (lo, hi) = around_cells(bounds);
                for inset in [0.0, 1.0e-7, 1.0e-5, MAX_INSET] {
                    let (scan_lo, scan_hi) = cells(bounds, inset);
                    for axis in 0..3 {
                        assert!(
                            lo[axis] <= scan_lo[axis] && scan_hi[axis] <= hi[axis],
                            "box at {at} size {size} inset {inset}: gate {lo:?}..={hi:?} misses scan {scan_lo:?}..={scan_hi:?}"
                        );
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod section_contacts_tests {
    use super::section_contacts;
    use horizon_core::paletted::{PalettedContainer, Strategy};
    use horizon_items::blocks::contact::Table;

    /// A section's kept bits follow a block written into it after a scan, and a
    /// new contact table (a reload) is asked again instead of reusing them.
    #[test]
    fn a_kept_answer_follows_a_write_and_a_new_table() {
        let fire = Table {
            id: u64::MAX - 1,
            bits: vec![0, 0b10, 0].into_boxed_slice(),
        };
        let mut blocks = PalettedContainer::new(Strategy::blocks(15), 0);
        assert_eq!(section_contacts(&blocks, &fire), 0);
        blocks.set(5, 1);
        assert_eq!(section_contacts(&blocks, &fire), 0b10);
        let reloaded = Table {
            id: u64::MAX,
            bits: vec![0, 0b100, 0].into_boxed_slice(),
        };
        assert_eq!(section_contacts(&blocks, &reloaded), 0b100);
    }
}
