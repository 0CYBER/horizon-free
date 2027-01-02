use super::*;

/// The blocks `Entity.checkInsideBlocks` visits for a move from `from` to `to`
/// (`BlockGetter.forEachBlockIntersectedBetween`): the cells the deflated
/// final box `deflated` swept through, each once, in the sweep's order. A
/// sweep that used all 16 steps checks the end position once more.
pub fn swept_cells(from: Vec3, to: Vec3, deflated: Aabb) -> Vec<BlockPos> {
    let mut cells: Vec<BlockPos> = Vec::new();
    let mut seen = crate::fast_hash::FxHashSet::default();
    let mut used = 0;
    let _ = horizon_core::geometry::sweep_intersected_blocks(
        from,
        to,
        deflated,
        1_000_000,
        |p, step| {
            if step >= 16 {
                return false;
            }
            used = step;
            if !cells.contains(&p) {
                cells.push(p);
            }
            true
        },
    );
    if used + 1 >= 16 {
        let _ = horizon_core::geometry::sweep_intersected_blocks(
            to,
            to,
            deflated,
            1_000_000,
            |p, step| {
                if step >= 1 {
                    return false;
                }
                if seen.insert(p) {
                    cells.push(p);
                }
                true
            },
        );
    }
    cells
}

/// The world a projectile flies through: block ray clipping, water, and
/// the boxes of entities it could hit.
/// The speed multiplier `makeStuckInBlock` gives an entity in block `name`
/// (`WebBlock.entityInside`, `PowderSnowBlock.entityInside`), if any.
pub fn stuck_speed_of(name: &str) -> Option<Vec3> {
    match name {
        "minecraft:cobweb" => Some(crate::falling_block::web_multiplier()),
        "minecraft:powder_snow" => Some(crate::falling_block::powder_snow_multiplier()),
        _ => None,
    }
}
pub trait ProjectileWorld {
    fn clip(&self, from: Vec3, to: Vec3) -> Option<(Vec3, [i32; 3], [i32; 3])>;
    /// [`Self::clip`], and whether its hit is the world border's
    /// (`BlockHitResult.isWorldBorderHit`); a world with no border never says so.
    fn clip_with_border_flag(
        &self,
        from: Vec3,
        to: Vec3,
    ) -> (Option<(Vec3, [i32; 3], [i32; 3])>, bool) {
        (self.clip(from, to), false)
    }
    /// [`Self::clip_with_border_flag`] for a projectile that has fallen `fall_distance`, which
    /// powder snow stops after a fall over 2.5.
    fn clip_falling(
        &self,
        from: Vec3,
        to: Vec3,
        _fall_distance: f64,
    ) -> (Option<(Vec3, [i32; 3], [i32; 3])>, bool) {
        self.clip_with_border_flag(from, to)
    }
    /// `Entity.isInWater` as `updateFluidInteraction` sets it: some water
    /// block's surface reaches the bottom of the box (deflated by 0.001).
    fn in_water(&self, bounds: Aabb) -> bool;
    /// Whether the projectile's movement touched a water shape, including water it crossed.
    fn crossed_water(&self, _from: Vec3, _to: Vec3, bounds_at_end: Aabb) -> bool {
        self.in_water(bounds_at_end)
    }
    /// `Entity.isInLava` as `updateFluidInteraction` sets it, for the box:
    /// `Entity.baseTick` holds its on-fire damage in lava, and lava ignites
    /// (and hurts) what `applyEffectsFromBlocks` reaches.
    fn in_lava(&self, _bounds: Aabb) -> bool {
        false
    }
    /// `velocity` after the currents of the water and the lava the box
    /// touches (`EntityFluidInteraction.applyCurrentsTo`): a projectile is
    /// pushed by fluids like any entity (`Entity.isPushedByFluid`).
    fn pushed_by_currents(&self, _bounds: Aabb, velocity: Vec3) -> Vec3 {
        velocity
    }
    fn targets(&self) -> &[(Who, Aabb)];
    /// `Level.getMinY() - 64` (`Entity.checkBelowWorld`); the Overworld's
    /// unless the world says otherwise.
    fn below_world_y(&self) -> f64 {
        -128.0
    }
    /// `AbstractHurtingProjectile.killIfTooHigh`: the block Y is above the
    /// level's maximum plus 30. The default keeps standalone projectile worlds
    /// usable without a level height.
    fn above_world_top(&self, _y: f64) -> bool {
        false
    }
    /// `Level.isEmptyBlock`.
    fn empty(&self, _p: [i32; 3]) -> bool {
        true
    }
    /// The check that opens `AbstractArrow.tick`: `at` lies inside one of the
    /// collision boxes of the block it is in.
    fn inside_collision(&self, _at: Vec3) -> bool {
        false
    }
    /// `Level.loadedAndEntityCanStandOn(p, projectile)` with the projectile's
    /// feet at `entity_y`: the top face of the block's collision shape is
    /// full (`Block.isFaceFull`), as on a top slab, not only a full cube.
    fn can_stand_on(&self, _p: [i32; 3], _entity_y: f64) -> bool {
        false
    }
    /// The block at `p` is a `BaseFireBlock` (fire, soul fire) whose
    /// `entityInside` ignites an entity in it for 160 ticks
    /// (`BaseFireBlock.fireIgnite`).
    fn ignites(&self, _p: [i32; 3]) -> bool {
        false
    }
    /// `BubbleColumnBlock.entityInside`'s view of the block at `p`: a bubble
    /// column's `drag`, and whether nothing is above it (its surface, where
    /// it throws harder); None for any other block.
    fn bubble_column(&self, _p: [i32; 3]) -> Option<(bool, bool)> {
        None
    }
    /// `entityInside`'s `makeStuckInBlock` for the block at `p`: a cobweb's
    /// or powder snow's speed multiplier, None for any other block.
    fn stuck_speed(&self, _p: [i32; 3]) -> Option<Vec3> {
        None
    }
    /// Whether a move by the box `start` enters a block at `p` that holds it
    /// (`makeStuckInBlock`), which forgets its fall.
    fn stuck_in(&self, _p: BlockPos, _fall_distance: f64, _start: Aabb, _movement: Vec3) -> bool {
        false
    }
    /// [`put_out_by`](crate::block_contact::put_out_by) in this world.
    fn put_out_by(
        &self,
        _from: Vec3,
        _to: Vec3,
        _bounds: Aabb,
        _fall_distance: f64,
        _reset_at: Option<BlockPos>,
    ) -> Vec<BlockPos> {
        Vec::new()
    }
    /// The block at `p` is a honey block (`HoneyBlock.entityInside`).
    fn honey(&self, _p: [i32; 3]) -> bool {
        false
    }
    /// `Level.hasChunkAt` at a block position: the hurting-projectile
    /// discard's chunk condition (`AbstractHurtingProjectile.tick`).
    fn has_chunk_at(&self, _p: [i32; 3]) -> bool {
        true
    }
}
/// `HoneyBlock.isSlidingDown` then `doSlideMovement` for the honey block at
/// `pos` and an entity `width` wide (a float in vanilla) moving at `velocity`:
/// off the ground, below the block's top, falling faster than -0.08 by
/// `getOldDeltaY` (the motion as before an `Entity` gravity step, whatever the
/// entity's own gravity) and outside its inset shape, it slides at
/// `getNewDeltaY(-0.05)`, its horizontal scaled by `-0.05 / getOldDeltaY`
/// below -0.13. The new motion, or None; the caller resets the fall. The
/// slide's sound and entity event 53 are not a projectile's
/// (`doesEntityDoHoneyBlockSlideEffects`).
pub fn honey_slide(
    velocity: Vec3,
    position: Vec3,
    on_ground: bool,
    width: f64,
    pos: [i32; 3],
) -> Option<Vec3> {
    let old_delta_y = |dy: f64| dy / f64::from(0.98_f32) + 0.08;
    let new_delta_y = |dy: f64| (dy - 0.08) * f64::from(0.98_f32);
    let [x, y, z] = pos.map(f64::from);
    if on_ground || position.y > y + 0.9375 - 1.0e-7 || old_delta_y(velocity.y) >= -0.08 {
        return None;
    }
    let dx = (x + 0.5 - position.x).abs();
    let dz = (z + 0.5 - position.z).abs();
    let overlap = 0.4375 + f64::from(width as f32 / 2.0);
    if dx + 1.0e-7 <= overlap && dz + 1.0e-7 <= overlap {
        return None;
    }
    let old = old_delta_y(velocity.y);
    Some(if old < -0.13 {
        let factor = -0.05 / old;
        Vec3::new(velocity.x * factor, new_delta_y(-0.05), velocity.z * factor)
    } else {
        Vec3::new(velocity.x, new_delta_y(-0.05), velocity.z)
    })
}
/// `CollisionGetter.clipIncludingBorder` over a block clip's result: a ray
/// from inside the world border whose hit (or end, on a miss) lies outside it
/// stops on the border instead, at `WorldBorder.clampVec3ToBound` of that
/// point, facing `Direction.getApproximateNearest` of the travel. `bounds` is
/// the border's [minX, minZ, maxX, maxZ].
pub fn clip_including_border(
    hit: Option<(Vec3, [i32; 3], [i32; 3])>,
    from: Vec3,
    to: Vec3,
    bounds: [f64; 4],
) -> Option<(Vec3, [i32; 3], [i32; 3])> {
    let end = hit.map_or(to, |h| h.0);
    match border_stop(from, end, bounds) {
        Some(stop) => Some(stop.hit()),
        None => hit,
    }
}
impl BorderStop {
    /// The stop as a block clip's (location, block, face normal).
    pub fn hit(self) -> (Vec3, [i32; 3], [i32; 3]) {
        (
            self.at,
            [self.block.x, self.block.y, self.block.z],
            self.face.normal(),
        )
    }
}
/// `CollisionGetter.clipIncludingBorder`'s border test on a block clip that
/// ran from `from` to `end` (its hit location, or its end on a miss): a ray
/// from inside the border whose end lies outside stops on the border. None
/// when the border does not stop it. `bounds` is [minX, minZ, maxX, maxZ].
pub fn border_stop(from: Vec3, end: Vec3, bounds: [f64; 4]) -> Option<BorderStop> {
    let [min_x, min_z, max_x, max_z] = bounds;
    // WorldBorder.isWithinBounds(x, z): the far edges are outside.
    let within = |p: Vec3| p.x >= min_x && p.x < max_x && p.z >= min_z && p.z < max_z;
    if !within(from) || within(end) {
        return None;
    }
    // Mth.clamp, up to 1.0E-5F inside the far edges.
    let clamp = |v: f64, low: f64, high: f64| if v < low { low } else { v.min(high) };
    let inset = f64::from(1.0e-5_f32);
    let at = Vec3::new(
        clamp(end.x, min_x, max_x - inset),
        end.y,
        clamp(end.z, min_z, max_z - inset),
    );
    let face =
        Direction::approximate_nearest(Vec3::new(end.x - from.x, end.y - from.y, end.z - from.z));
    Some(BorderStop {
        at,
        block: BlockPos::containing(at),
        face,
    })
}
/// The world border's branch of `Projectile.hitTargetOrDeflectSelf`, for a
/// projectile whose `shouldBounceOnWorldBorder` is true (`AbstractArrow`,
/// `FishingHook`): `deflect(REVERSE, null, owner, false, 0.2)`. The yaw turns `170 +
/// nextFloat * 20` (one draw from the projectile's random) and the movement
/// goes back at a tenth (`-0.2 * 0.5` per axis). `onHit` never runs: no hit
/// sound, no sticking. Returns the new movement and the degrees of the turn.
pub fn border_bounce(velocity: Vec3, random: &mut impl RandomSource) -> (Vec3, f32) {
    match Turn::Reverse.apply(velocity, [0.2; 3], random) {
        Some(turned) => turned,
        None => (velocity, 0.0),
    }
}
