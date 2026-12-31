/// An ordinary blast first visits distinct cells in ray order. Without
/// observers, the air check and packet weight need only the set and size.
/// Keep that order intact until a consumer actually needs Java iteration.
struct ExplosionTargets {
    positions: Vec<[i32; 3]>,
    first_visits: bool,
}

impl ExplosionTargets {
    fn ordered(positions: Vec<[i32; 3]>) -> Self {
        Self {
            positions,
            first_visits: false,
        }
    }

    fn from_visits(keys: Vec<Key>, defer: bool) -> Self {
        let keys = if defer {
            keys
        } else {
            java_hash_map::put_order(keys)
        };
        Self {
            positions: keys.into_iter().map(|k| k.0).collect(),
            first_visits: defer,
        }
    }

    /// A listener may reorder, remove or duplicate cells. Once ordered
    /// the list is the listener's and must never be ordered again.
    fn order(&mut self) {
        if self.first_visits {
            let keys = std::mem::take(&mut self.positions)
                .into_iter()
                .map(Key)
                .collect();
            *self = Self::from_visits(keys, false);
        }
    }

    /// Return the length of a shuffle whose result is unobservable.
    /// Otherwise leave the list ready for the ordinary block and fire passes.
    fn prepare_block_step(
        &mut self,
        world: &World,
        can_skip: bool,
        is_air: impl Fn(BlockStateId) -> bool,
    ) -> Option<i32> {
        if can_skip
            && self.positions.len() >= 64
            && let Ok(len) = i32::try_from(self.positions.len())
            && targets_are_air(world, &self.positions, is_air)
        {
            return Some(len);
        }
        self.order();
        None
    }
}

/// Check the final target box against the current section palettes. A stale
/// palette entry or an oversized box just sends the blast through the full pass.
fn targets_are_air(
    world: &World,
    targets: &[[i32; 3]],
    is_air: impl Fn(BlockStateId) -> bool,
) -> bool {
    let Some((&first, rest)) = targets.split_first() else {
        return true;
    };
    let (mut lo, mut hi) = (first, first);
    for p in rest {
        for axis in 0..3 {
            lo[axis] = lo[axis].min(p[axis]);
            hi[axis] = hi[axis].max(p[axis]);
        }
    }
    !horizon_client::block_contact::may_hold_near(world, lo, hi, |state| !is_air(state))
}

/// `Level.clip` with `ClipContext.Block.COLLIDER`, no fluids and the
/// collision context of the entity whose exposure is measured.
pub(super) struct ClipData<'a, 'r> {
    pub facts: &'a horizon_client::blocks::BlockFacts,
    pub behaviours: &'a horizon_world::level::Behaviours,
    pub tables: &'a horizon_client::mesher::MeshTables,
    pub registry: &'r horizon_world::registry::BlockRegistry,
}
pub(super) struct ColliderRays<'a, 'r> {
    pub scene: SceneCollisions<'a, 'r>,
    pub context: CollisionContext<'static>,
    pub clip_data: Option<ClipData<'a, 'r>>,
}
impl RayWorld for ColliderRays<'_, '_> {
    type Error = io::Error;
    type Block = BlockStateId;
    type Fluid = ();
    fn block_state(&mut self, p: BlockPos) -> io::Result<BlockStateId> {
        let world = self.scene.world;
        if self.clip_data.is_some()
            && (!(world.bottom_y()..world.top_y()).contains(&p.y)
                || !world.chunks.contains_key(&(p.x >> 4, p.z >> 4)))
        {
            return Err(io::Error::other("ray entered an unloaded block"));
        }
        Ok(world.block(p.x, p.y, p.z))
    }
    fn fluid_state(&mut self, _: BlockPos) -> io::Result<()> {
        Ok(())
    }
    fn block_shape(
        &mut self,
        state: BlockStateId,
        p: BlockPos,
        mode: RayBlockMode,
    ) -> io::Result<VoxelShape> {
        if let Some(data) = &self.clip_data {
            if data.behaviours.data(state).dynamic_shape {
                return Err(io::Error::other("dynamic ray shape unsupported"));
            }
            if mode == RayBlockMode::Outline {
                let facts = data.facts.get(state);
                let shape = super::perspective::ray_shape_from_boxes(&facts.outline)?;
                let offset = super::perspective::outline_offset(
                    data.tables,
                    state,
                    p.x,
                    p.z,
                    facts.outline_offset,
                );
                return Ok(shape.moved(Vec3::new(offset[0], offset[1], offset[2])));
            }
            if mode == RayBlockMode::Visual {
                match horizon_client::mobs::visual_shape(data.facts, state) {
                    horizon_client::mobs::VisualShape::Empty => return Ok(VoxelShape::empty()),
                    horizon_client::mobs::VisualShape::Block => return Ok(VoxelShape::block()),
                    horizon_client::mobs::VisualShape::Outline(boxes) => {
                        let facts = data.facts.get(state);
                        let shape = super::perspective::ray_shape_from_boxes(boxes)?;
                        let offset = super::perspective::outline_offset(
                            data.tables,
                            state,
                            p.x,
                            p.z,
                            facts.outline_offset,
                        );
                        return Ok(shape.moved(Vec3::new(offset[0], offset[1], offset[2])));
                    }
                    horizon_client::mobs::VisualShape::Collision => {}
                }
            }
        }
        // Ordinary air has no collision shape in any context: the registry lookup and the shape copy are
        // spared. A mod's contextual shape for air (`collision_context_shapes`) still goes to the registry.
        if self.clip_data.is_none()
            && state == self.scene.world.air
            && !self.scene.binding.has_context_rule(state)
        {
            return Ok(VoxelShape::empty());
        }
        let binding = self.scene.binding;
        binding
            .collision_shape_with_context(&mut self.scene, state, p, &self.context)
            .map_err(|e| io::Error::other(format!("{e:?}")))
    }
    fn interaction_shape(&mut self, state: BlockStateId, _: BlockPos) -> io::Result<VoxelShape> {
        match &self.clip_data {
            Some(data) => super::perspective::ray_interaction_shape(data.registry, state),
            None => Ok(VoxelShape::empty()),
        }
    }
    fn fluid_is_source(&mut self, _: ()) -> io::Result<bool> {
        Ok(false)
    }
    fn fluid_is_empty(&mut self, _: ()) -> io::Result<bool> {
        Ok(true)
    }
    fn fluid_is_water(&mut self, _: ()) -> io::Result<bool> {
        Ok(false)
    }
    fn fluid_shape(&mut self, _: (), _: BlockPos) -> io::Result<VoxelShape> {
        Ok(VoxelShape::empty())
    }
}

/// `BlockPos` with Java `Vec3i.hashCode` / `compareTo`.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Key([i32; 3]);
impl JavaKey for Key {
    fn java_hash(&self) -> i32 {
        let [x, y, z] = self.0;
        y.wrapping_add(z.wrapping_mul(31))
            .wrapping_mul(31)
            .wrapping_add(x)
    }
    fn comparable_compare(&self, other: &Self) -> Option<Ordering> {
        let ([x, y, z], [ox, oy, oz]) = (self.0, other.0);
        Some(y.cmp(&oy).then(z.cmp(&oz)).then(x.cmp(&ox)))
    }
    fn tie_break(&self, _other: &Self) -> Ordering {
        Ordering::Less
    }
}

/// The steps of `calculateExplodedPositions`' 1,352 rays, in its loop order: the same for
/// every blast.
static RAY_STEPS: LazyLock<Vec<[f64; 3]>> = LazyLock::new(|| {
    let mut steps = Vec::with_capacity(1352);
    for xx in 0..16 {
        for yy in 0..16 {
            for zz in 0..16 {
                if !(xx == 0 || xx == 15 || yy == 0 || yy == 15 || zz == 0 || zz == 15) {
                    continue;
                }
                let d = [xx, yy, zz].map(|i: i32| f64::from(i as f32 / 15.0 * 2.0 - 1.0));
                let length = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
                steps.push(d.map(|v| v / length * f64::from(0.3f32)));
            }
        }
    }
    steps
});

/// What a blast's rays learnt of the cells around its centre, which thousands of their steps
/// share. A cell outside the grid (a blast far larger than TNT's) is asked and put each time.
struct RayGrid {
    lo: [i32; 3],
    side: usize,
    cells: Vec<RayCell>,
}

#[derive(Clone, Copy, Default)]
struct RayCell {
    /// What a step takes here, when `KNOWN`.
    taken: f32,
    flags: u8,
}

impl RayCell {
    const KNOWN: u8 = 1;
    const SPARED: u8 = 2;
    const IN_SET: u8 = 4;
}

impl RayGrid {
    fn new(center: [f64; 3], radius: f32) -> Self {
        // A ray starts with at most 1.3 * radius and loses 0.225 or more per 0.3 it travels.
        let half = ((radius * 1.74) as i32).saturating_add(2).clamp(0, 24);
        let side = 2 * half as usize + 1;
        Self {
            lo: center.map(|c| floor_i32(c).wrapping_sub(half)),
            side,
            cells: vec![RayCell::default(); side * side * side],
        }
    }
    fn index(&self, pos: [i32; 3]) -> Option<usize> {
        let [x, y, z] = std::array::from_fn(|k| pos[k].wrapping_sub(self.lo[k]) as u32 as usize);
        // TNT's grid is 17 wide. Check its first 16 cells on all three axes
        // together and use constant strides. The last plane still goes through
        // the general check, as do other grid sizes.
        if self.side == 17 && (x | y | z) < 16 {
            return Some((y * 17 + z) * 17 + x);
        }
        (x < self.side && y < self.side && z < self.side)
            .then(|| (y * self.side + z) * self.side + x)
    }
}

/// More than a ray reaches past its ends (`traverse_blocks` stretches it by 1e-7 of its length, at most 48 a
/// side), so the floors of the ends moved out by this bound the cells it visits.
const RAY_SLACK: f64 = 1.0e-3;
/// The first and last cell of an axis that rays with ends from `a` to `b` can visit.
fn ray_cells(a: f64, b: f64) -> (i32, i32) {
    (
        floor_i32(a.min(b) - RAY_SLACK),
        floor_i32(a.max(b) + RAY_SLACK),
    )
}

/// Whether the block box `lo..=hi` holds no block that may collide, by the blast's collider table
/// ([`Game::collider_memo`]), reading the columns not read yet; None when the box is not inside the table.
fn collider_memo_clear(
    memo: &mut super::combat::AirMemo,
    world: &World,
    collision: &BlockCollisionRegistry,
    lo: [i32; 3],
    hi: [i32; 3],
) -> Option<bool> {
    if (0..3).any(|k| lo[k] < memo.lo[k] || lo[k] > hi[k]) {
        return None;
    }
    let a: [usize; 3] = std::array::from_fn(|k| (lo[k] - memo.lo[k]) as usize);
    let b: [usize; 3] = std::array::from_fn(|k| (hi[k] - memo.lo[k]) as usize + 1);
    let (at, height) = (memo.lo, memo.table.dims()[1] as i32);
    let held = memo.table.any(a, b, |x, z| {
        collider_column(
            world,
            |state| collision.may_collide(state),
            at,
            height,
            x,
            z,
        )
    })?;
    Some(!held)
}

/// The marks of column `x`, `z` of the blast's collider table whose box starts at `lo`: bit y for a block that
/// may collide at height y.
fn collider_column(
    world: &World,
    may_collide: impl Fn(BlockStateId) -> bool,
    lo: [i32; 3],
    height: i32,
    x: usize,
    z: usize,
) -> u32 {
    let (wx, wz) = (lo[0] + x as i32, lo[2] + z as i32);
    let fill = |state: BlockStateId, n: i32| {
        if may_collide(state) {
            ((1u64 << n) - 1) as u32
        } else {
            0
        }
    };
    let Some(chunk) = world.chunks.get_chunk(wx >> 4, wz >> 4) else {
        return fill(world.air, height);
    };
    let (x, z) = (wx & 15, wz & 15);
    let mut marks = 0;
    let mut at = 0;
    while at < height {
        let y = lo[1] + at;
        // Split at the column's section boundary, not the world origin.
        let n = (16 - (y.wrapping_sub(chunk.min_y()) & 15)).min(height - at);
        match chunk.section_blocks(y) {
            // Outside a loaded column, use Chunk::block's fallback, which can differ from world.air.
            None => marks |= fill(chunk.block(x, y, z), n) << at,
            Some((_, blocks)) => {
                if let Some(state) = blocks.single_value() {
                    marks |= fill(BlockStateId(state), n) << at;
                } else {
                    // Read top down so the bottom of the run ends up in bit zero.
                    let mut col = 0u32;
                    for i in (0..n).rev() {
                        let state = blocks.get(horizon_client::chunk::index(x, y + i, z));
                        col = (col << 1) | u32::from(may_collide(BlockStateId(state)));
                    }
                    marks |= col << at;
                }
            }
        }
        at += n;
    }
    marks
}

/// Whether the block at `p` may collide, by the blast's collider table; None when `p` is outside it.
fn collider_memo_marked(
    memo: &mut super::combat::AirMemo,
    world: &World,
    collision: &BlockCollisionRegistry,
    p: BlockPos,
) -> Option<bool> {
    let lo = memo.lo;
    // A cell below the table wraps to a huge index, which the table refuses.
    let cell = [
        p.x.wrapping_sub(lo[0]) as u32 as usize,
        p.y.wrapping_sub(lo[1]) as u32 as usize,
        p.z.wrapping_sub(lo[2]) as u32 as usize,
    ];
    let height = memo.table.dims()[1] as i32;
    memo.table.marked(cell, || {
        collider_column(
            world,
            |state| collision.may_collide(state),
            lo,
            height,
            cell[0],
            cell[2],
        )
    })
}

impl Game<'_> {
    /// `ServerExplosion.getSeenPercent` for an entity box. A ray can only stop
    /// at a block with a collision shape: when the hull of the box and the blast centre holds none, the answer is
    /// 1.0 without casting a ray, and from the third box asked about the same centre each ray whose own cells
    /// hold none is a miss without being cast (the blast's collider table, [`Self::collider_memo`]). The rest are
    /// cast as before.
    pub(in crate::game) fn seen_percent(
        &self,
        center: [f64; 3],
        min: [f64; 3],
        max: [f64; 3],
    ) -> f32 {
        let mut memo = self.collider_memo(center);
        let mut memo = memo.as_deref_mut();
        if self.rays_clear(center, min, max, memo.as_deref_mut()) {
            return 1.0;
        }
        self.seen_percent_rays(center, min, max, memo, true)
    }
    /// Whether every ray of `seen_percent` is certain to miss: the box is finite and not flat-negative, the centre
    /// is outside it (no ray of length zero), the rays are short, and no block the rays can reach ([`ray_cells`]
    /// of the box and the centre; x and z start up to half a ray step beyond the box) can collide
    /// (`BlockCollisionRegistry::may_collide`: false only for a shape that is empty in every context). The block
    /// read is the one the rays make (`ColliderRays::block_state`).
    fn rays_clear(
        &self,
        center: [f64; 3],
        min: [f64; 3],
        max: [f64; 3],
        memo: Option<&mut super::combat::AirMemo>,
    ) -> bool {
        const MAX_CELLS: i64 = 1024;
        for k in 0..3 {
            if !(center[k].is_finite() && min[k].is_finite() && max[k].is_finite())
                || max[k] < min[k]
                || (center[k] - min[k]).abs() > 48.0
                || (center[k] - max[k]).abs() > 48.0
            {
                return false;
            }
        }
        // The centre inside the box grown by half a block: a ray could be of length zero.
        if (0..3).all(|k| center[k] >= min[k] - 0.5 && center[k] <= max[k] + 0.5) {
            return false;
        }
        let cells: [(i32, i32); 3] = std::array::from_fn(|k| {
            let reach = if k == 1 { max[k] } else { max[k] + 0.5 };
            ray_cells(min[k].min(center[k]), reach.max(center[k]))
        });
        let (lo, hi) = (cells.map(|c| c.0), cells.map(|c| c.1));
        if let Some(clear) =
            memo.and_then(|m| collider_memo_clear(m, &self.world, self.collision, lo, hi))
        {
            return clear;
        }
        let cells: i64 = (0..3).map(|k| i64::from(hi[k] - lo[k] + 1)).product();
        if cells > MAX_CELLS {
            return false;
        }
        for y in lo[1]..=hi[1] {
            for z in lo[2]..=hi[2] {
                for x in lo[0]..=hi[0] {
                    if self.collision.may_collide(self.world.block(x, y, z)) {
                        return false;
                    }
                }
            }
        }
        true
    }
    /// The blast's collider table for `center`: which blocks within `AIR_MEMO_REACH` of the centre may collide
    /// (`BlockCollisionRegistry::may_collide`), a word per column, each read when first asked about
    /// ([`collider_memo_clear`]). None for the first two boxes asked about a centre (a blast that meets one or two
    /// entities does not pay for the table). Its columns are forgotten when the box moves or a section it covers
    /// was written since (`World::section_stamps`, compared in place): a hurt entity may change blocks.
    fn collider_memo(
        &self,
        center: [f64; 3],
    ) -> Option<std::cell::RefMut<'_, super::combat::AirMemo>> {
        const AIR_MEMO_REACH: i32 = 12;
        if !center.iter().all(|v| v.is_finite() && v.abs() < 3.0e7) {
            return None;
        }
        let mut memo = self.combat.air_memo.try_borrow_mut().ok()?;
        if memo.center != center {
            memo.center = center;
            memo.asked = 0;
        }
        memo.asked = memo.asked.saturating_add(1);
        if memo.asked < 3 {
            return None;
        }
        let side = 2 * AIR_MEMO_REACH + 1;
        let lo = center.map(|v| floor_i32(v) - AIR_MEMO_REACH);
        let hi = lo.map(|v| v + side - 1);
        let (stamps, mut at) = (&memo.stamps, 0);
        let same = memo.lo == lo
            && self.world.section_stamps(lo, hi, |stamp| {
                at += 1;
                stamps.get(at - 1) == Some(&stamp)
            });
        if !same || at != stamps.len() {
            let mut stamps = std::mem::take(&mut memo.stamps);
            stamps.clear();
            self.world.section_stamps(lo, hi, |stamp| {
                stamps.push(stamp);
                true
            });
            memo.stamps = stamps;
            memo.lo = lo;
            memo.table.reset([side as usize; 3]);
        }
        Some(memo)
    }
    /// `ServerExplosion.getSeenPercent` for an entity box, by its rays.
    /// With the blast's collider table (`memo`), a ray whose cells hold no block that may collide is a miss
    /// without being cast: `traverse_blocks` visits only the cells [`ray_cells`] gives for its two ends, and a
    /// block with an empty shape never stops it.
    ///
    /// With `fast`, a ray that is cast walks its cells here instead of through `clip_world`: the same cells in
    /// the same order (`traverse_blocks`), a block that cannot collide passed over (by the table without reading
    /// it, where the table reaches), and a block without a
    /// contextual rule clipped against its cached shape where it lies (`clip_world` copies the shape for every
    /// cell). Any other block, and every error, goes the way `clip_world` takes it. Without it every ray goes
    /// through `clip_world`, the reference the tests compare against.
    fn seen_percent_rays(
        &self,
        center: [f64; 3],
        min: [f64; 3],
        max: [f64; 3],
        mut memo: Option<&mut super::combat::AirMemo>,
        fast: bool,
    ) -> f32 {
        let xs = 1.0 / ((max[0] - min[0]) * 2.0 + 1.0);
        let ys = 1.0 / ((max[1] - min[1]) * 2.0 + 1.0);
        let zs = 1.0 / ((max[2] - min[2]) * 2.0 + 1.0);
        let x_offset = (1.0 - (1.0 / xs).floor() * xs) / 2.0;
        let z_offset = (1.0 - (1.0 / zs).floor() * zs) / 2.0;
        if xs < 0.0 || ys < 0.0 || zs < 0.0 {
            return 0.0;
        }
        // ClipContext(..., entity): the entity standing at the box's bottom.
        let mut rays = ColliderRays {
            clip_data: None,
            scene: SceneCollisions {
                world: &self.world,
                binding: self.collision,
                subject: None,
            },
            context: CollisionContext::for_entity(
                CollisionEntity {
                    identity: EntityIdentity(0),
                    kind: horizon_world::collision_context::EntityContextKind::None,
                    y: min[1],
                    descending: false,
                    main_hand: Some(CollisionItem::EMPTY),
                },
                false,
            ),
        };
        let (world, binding) = (&self.world, self.collision);
        // The chunk column of the last cell read: a ray stays in one column for most of its cells.
        let mut column: Option<(i32, i32, Option<&horizon_client::chunk::Chunk>)> = None;
        let mut walk = |rays: &mut ColliderRays<'_, '_>,
                        mut memo: Option<&mut super::combat::AirMemo>,
                        from: Vec3,
                        to: Vec3| {
            let stopped = horizon_core::geometry::traverse_blocks(from, to, 4096, |p| {
                if memo
                    .as_deref_mut()
                    .is_some_and(|m| collider_memo_marked(m, world, binding, p) == Some(false))
                {
                    return None;
                }
                let chunk = match column {
                    Some((cx, cz, chunk)) if (cx, cz) == (p.x >> 4, p.z >> 4) => chunk,
                    _ => {
                        let chunk = world.chunks.get_chunk(p.x >> 4, p.z >> 4);
                        column = Some((p.x >> 4, p.z >> 4, chunk));
                        chunk
                    }
                };
                let state = chunk.map_or(world.air, |chunk| chunk.block(p.x & 15, p.y, p.z & 15));
                if !binding.may_collide(state) {
                    return None;
                }
                let hit = if !binding.has_context_rule(state)
                    && let Ok(Some(shape)) = binding.cached_shapes().cached_shape(state)
                {
                    shape.clip(from, to, p).is_some()
                } else {
                    // A contextual or dynamic shape, or bad data: `clip_world`'s own lookup, an error stopping the ray.
                    rays.block_shape(state, p, RayBlockMode::Collider)
                        .map_or(true, |shape| shape.clip(from, to, p).is_some())
                };
                hit.then_some(())
            });
            matches!(stopped, Ok(None))
        };
        let (mut hits, mut count) = (0, 0);
        let mut xx = 0.0;
        while xx <= 1.0 {
            let mut yy = 0.0;
            while yy <= 1.0 {
                let mut zz = 0.0;
                while zz <= 1.0 {
                    let x = min[0] + (max[0] - min[0]) * xx;
                    let y = min[1] + (max[1] - min[1]) * yy;
                    let z = min[2] + (max[2] - min[2]) * zz;
                    let from = Vec3::new(x + x_offset, y, z + z_offset);
                    let to = Vec3::new(center[0], center[1], center[2]);
                    let clear = memo.as_deref_mut().is_some_and(|m| {
                        let ends = [[from.x, from.y, from.z], center];
                        if !ends.iter().flatten().all(|v| v.is_finite()) {
                            return false;
                        }
                        let cells: [(i32, i32); 3] =
                            std::array::from_fn(|k| ray_cells(ends[0][k], ends[1][k]));
                        let (lo, hi) = (cells.map(|c| c.0), cells.map(|c| c.1));
                        collider_memo_clear(m, world, binding, lo, hi) == Some(true)
                    });
                    let missed = clear
                        || if fast {
                            walk(&mut rays, memo.as_deref_mut(), from, to)
                        } else {
                            clip_world(
                                &mut rays,
                                from,
                                to,
                                RayBlockMode::Collider,
                                RayFluidMode::None,
                                4096,
                            )
                            .is_ok_and(|r| r.miss)
                        };
                    if missed {
                        hits += 1;
                    }
                    count += 1;
                    zz += zs;
                }
                yy += ys;
            }
            xx += xs;
        }
        hits as f32 / count as f32
    }
    /// What the cell at `pos` resists the blast `explosion` with
    /// (`ExplosionDamageCalculator.getBlockExplosionResistance` and the
    /// calculator overrides `rules` holds): None for no
    /// resistance at all, which costs a ray only its step. Also whether the
    /// block is spared. With `answers`, a state whose parts declare their
    /// answer pure is asked once and answered from there after. The level is
    /// not changed.
    pub(super) fn cell_explosion_resistance(
        &mut self,
        pos: [i32; 3],
        rules: &BlastRules,
        explosion: &ExplosionStart<'_>,
        answers: Option<&mut PartAnswers>,
    ) -> (Option<f32>, bool) {
        let state = self.world.block(pos[0], pos[1], pos[2]);
        let f = self.res.facts().get(state);
        if let Some(step) = self.blast_calculator_step(&f.name) {
            return step;
        }
        // USED_PORTAL_DAMAGE_CALCULATOR returns no resistance and never explodes a portal.
        if rules.portal_proof && &*f.name == "minecraft:nether_portal" {
            return (None, true);
        }
        let fluid = if f.fluid != Fluid::None {
            100.0f32
        } else {
            0.0
        };
        // A primed TNT minecart's rails and the blocks they
        // stand on: no resistance, and never blown up.
        let spared = rules.rail_proof
            && (self.rail(None, pos[0], pos[1], pos[2]).is_some()
                || self.rail(None, pos[0], pos[1] + 1, pos[2]).is_some());
        let resistance = match rules.resists {
            Some((at, resistance)) if at == pos => Some(resistance),
            // Air, most of what a blast reads, is told by its id before any name compare.
            _ if f.fluid != Fluid::None
                || (state != self.res.facts().air && !self.res.facts().is_air(state)) =>
            {
                let immune = rules
                    .wither_immune
                    .as_ref()
                    .is_some_and(|t| t.contains(&*f.name));
                let own = f.explosion_resistance;
                // WitherBoss.canDestroy for the skull's cap, or what the
                // block's parts answer for the skull.
                let kept = match (rules.cap, rules.direct) {
                    (Some(_), Some(skull)) => !self.entity_may_destroy(skull, pos, !immune),
                    _ => immune,
                };
                // Block.getExplosionResistance, or what the block's parts answer.
                let base = if spared {
                    0.0
                } else {
                    let asked = match answers {
                        Some(answers)
                            if crate::game::api_values::block_state::explosion_resistance_pure(
                                state,
                            ) =>
                        {
                            *answers.entry(state).or_insert_with(|| {
                                self.part_explosion_resistance(pos, state, explosion)
                            })
                        }
                        _ => self.part_explosion_resistance(pos, state, explosion),
                    };
                    asked.unwrap_or(own).max(fluid)
                };
                Some(blast_resistance(base, rules.cap, kept))
            }
            _ => None,
        };
        (resistance, spared)
    }
    /// Whether the block at `pos` has no `explosion_resistance` part, or only pure ones.
    fn resistance_repeats(&self, pos: [i32; 3]) -> bool {
        use crate::game::api_values::block_state;
        let state = self.world.block(pos[0], pos[1], pos[2]);
        !block_state::block_listens(mod_api::HookId::ExplosionResistance, state)
            || block_state::explosion_resistance_pure(state)
    }
    /// The rules of the blast going off now, `resists` overriding one block's
    /// resistance and `portal_proof` as its source has it.
    pub(super) fn blast_rules(
        &self,
        resists: Option<([i32; 3], f32)>,
        portal_proof: bool,
    ) -> BlastRules {
        let cap = self.combat.blast_resistance_cap;
        BlastRules {
            resists,
            cap,
            direct: self.combat.explosion_direct,
            // WitherSkull.getBlockExplosionResistance: a dangerous skull's blast
            // caps a block the wither may destroy at 0.8.
            wither_immune: cap.and_then(|_| self.block_tag_blocks("minecraft:wither_immune")),
            rail_proof: self.combat.rail_proof_blast,
            portal_proof,
        }
    }
    /// The blocks of tag `tag`, if the game has it.
    fn block_tag_blocks(&self, tag: &str) -> Option<HashSet<String>> {
        self.res.items().block_tags.get(tag).cloned()
    }
    /// `ServerExplosion.calculateExplodedPositions`; `resists` overrides one
    /// block's resistance (`ExplosionDamageCalculator.getBlockExplosionResistance`).
    fn exploded_positions(
        &mut self,
        center: [f64; 3],
        radius: f32,
        resists: Option<([i32; 3], f32)>,
        portal_proof: bool,
        explosion: &ExplosionStart<'_>,
    ) -> ExplosionTargets {
        let (min_y, max_y) = self.with_level(|_, level, _| {
            use horizon_world::level::LevelAccess;
            (level.min_y(), level.max_y())
        });
        // A listener may supply the positions instead of the rays below
        // (Carpet-style optimized explosions). It starts empty and, when the
        // listener takes over, keeps only positions a ray could have found, once.
        let mut given = Vec::new();
        let mut handled = false;
        self.native_explosion_positions(explosion, &mut given, &mut handled);
        if handled {
            let mut seen = HashSet::new();
            given.retain(|pos| {
                pos[1] >= min_y
                    && pos[1] < max_y
                    && (-30_000_000..30_000_000).contains(&pos[0])
                    && (-30_000_000..30_000_000).contains(&pos[2])
                    && seen.insert(*pos)
            });
            return ExplosionTargets::ordered(given);
        }
        let rules = self.blast_rules(resists, portal_proof);
        // A cell's answer may serve later rays only if asking it again would run no mod
        // code and no calculator: a rail or `can_entity_destroy` part, or a resistance
        // part that does not declare its answer pure, is asked as often as rays enter.
        let settings = &self.combat.blast_settings;
        let repeats = !rules.rail_proof
            && (rules.cap.is_none() || rules.direct.is_none())
            && settings.calculator.is_none()
            && matches!(settings.source_calculator, SourceCalculator::Default);
        let hooked = mod_api::__private::has_scoped_hook(mod_api::HookId::ExplosionResistance);
        // With no calculator or resistance overrides every cost is
        // nonnegative, so a power-four walk has a strict spatial bound.
        if radius == 4.0
            && repeats
            && !hooked
            && rules.cap.is_none()
            && resists.is_none()
            && !portal_proof
            && center.iter().all(|c| c.abs() < 1.0e9)
        {
            let base = center.map(floor_i32_in_range);
            let lo = base.map(|v| v - 7);
            let hi = base.map(|v| v + 7);
            let facts = self.res.facts();
            if lo[1] >= min_y
                && hi[1] < max_y
                && lo[0] >= -30_000_000
                && hi[0] < 30_000_000
                && lo[2] >= -30_000_000
                && hi[2] < 30_000_000
            {
                // Each blast consults the current palettes. In mixed sections
                // ask the original calculator once per cell, as RayGrid does.
                let air = facts.get(facts.air).fluid == Fluid::None
                    && !self.world.may_hold(lo, hi, |s| s != facts.air);
                let added = if air {
                    power_four::walk::<true, _>(
                        &mut self.world.random,
                        center,
                        lo,
                        |r| r.next_float(),
                        |_, _| 0.0,
                    )
                } else {
                    power_four::walk::<false, _>(
                        self,
                        center,
                        lo,
                        |g| g.world.random.next_float(),
                        |g, pos| {
                            let (resistance, spared) =
                                g.cell_explosion_resistance(pos, &rules, explosion, None);
                            debug_assert!(!spared);
                            resistance.map_or(0.0, |r| (r + 0.3) * 0.3)
                        },
                    )
                };
                let defer = air && added.len() >= 64;
                return ExplosionTargets::from_visits(added, defer);
            }
        }
        let mut grid = RayGrid::new(center, radius);
        // A ray stops at its first position outside the level, so each one it floors is the
        // centre or a step from inside the level: in `floor_i32_in_range`'s range if the
        // centre is. Any other centre (a `NaN` one too) takes the general floor.
        let near = center.iter().all(|c| c.abs() < 1.0e9);
        // `toBlow` in the order the rays add to it, each position once: the grid marks the
        // cells that are in, `outside` holds those it does not keep.
        let mut added: Vec<Key> = Vec::with_capacity(512);
        let mut outside = HashSet::new();
        for step in RAY_STEPS.iter() {
            let mut power = radius * (0.7 + self.world.random.next_float() * 0.6);
            let mut at = center;
            // The last block this ray asked about, for the cells the grid does not keep.
            // A ray's steps are 0.3 long, about three to a block: a step in the block
            // the last one was in takes what that one took (the level does not change
            // while rays cast), and that block is in `set` already if it is to be.
            // A ray never returns to a block it left.
            let mut last: Option<([i32; 3], f32)> = None;
            while power > 0.0 {
                let pos = if near {
                    at.map(floor_i32_in_range)
                } else {
                    at.map(floor_i32)
                };
                let i = grid.index(pos);
                let cell = i.map_or_else(RayCell::default, |i| grid.cells[i]);
                // Most steps revisit a cell with a reusable cost already in
                // the set. Keep both subtractions in their original order.
                if cell.flags == (RayCell::KNOWN | RayCell::IN_SET) {
                    power -= cell.taken;
                    at = [at[0] + step[0], at[1] + step[1], at[2] + step[2]];
                    power -= 0.225_000_01;
                    continue;
                }
                // Most steps are in a kept cell, which was inside the level's bounds.
                let (taken, flags) = if cell.flags & RayCell::KNOWN != 0 {
                    (cell.taken, cell.flags)
                } else {
                    if pos[1] < min_y
                        || pos[1] >= max_y
                        || !(-30_000_000..30_000_000).contains(&pos[0])
                        || !(-30_000_000..30_000_000).contains(&pos[2])
                    {
                        break;
                    }
                    match last {
                        Some((seen, taken)) if seen == pos => (taken, RayCell::IN_SET),
                        _ => {
                            let (resistance, spared) =
                                self.cell_explosion_resistance(pos, &rules, explosion, None);
                            let taken = resistance.map_or(0.0, |r| (r + 0.3) * 0.3);
                            let spared = if spared { RayCell::SPARED } else { 0 };
                            last = Some((pos, taken));
                            if let Some(i) = i
                                && repeats
                                && (!hooked || self.resistance_repeats(pos))
                            {
                                let cell = &mut grid.cells[i];
                                cell.taken = taken;
                                cell.flags |= RayCell::KNOWN | spared;
                            }
                            (taken, cell.flags | spared)
                        }
                    }
                };
                power -= taken;
                if power > 0.0 && flags & (RayCell::SPARED | RayCell::IN_SET) == 0 {
                    if let Some(i) = i {
                        grid.cells[i].flags |= RayCell::IN_SET;
                        added.push(Key(pos));
                    } else if outside.insert(pos) {
                        added.push(Key(pos));
                    }
                }
                at = [at[0] + step[0], at[1] + step[1], at[2] + step[2]];
                power -= 0.225_000_01;
            }
        }
        // Java iterates its `HashSet`, whose order the shuffle then starts from.
        ExplosionTargets::from_visits(added, false)
    }
}
