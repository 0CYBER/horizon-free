//! Boats and rafts (`AbstractBoat`): water/land/air status, floating,
//! paddling controls, collisions, riding (`positionRider`, `clampRotation`,
//! dismounting), `BoatItem` placement, `VehicleEntity.hurtServer` breaking,
//! saving and `AbstractBoatRenderer` with animated paddles.
mod below_world;
#[cfg(test)]
mod dismount_tests;
#[cfg(test)]
mod friction_tests;
#[cfg(test)]
mod lifetime_tests;
#[cfg(test)]
mod paddle_sound_tests;
mod placement;
#[cfg(test)]
mod rider_fall_tests;
pub(super) use placement::OutlineFluidRay;

pub(super) use horizon_client_gameplay::boat_models::BoatModels;
pub(super) use horizon_gameplay::boats::*;

use super::{
    Game, InteractTarget, entity::Entity, entity_culling::at, leads::LeashInteraction,
    pick_view_vector,
};
use horizon_client::actions::Action;
use horizon_client::entities::body_blocks::BounceRules;
use horizon_client::entity_rules::EntityRules;
use horizon_client::{
    blocks::Fluid,
    collisions::{EntityCollisions, PowderSnowSubject, SceneCollisions},
    falling_block,
    items::ItemStack,
    mesher::Vertex,
    mobs::{anim::Poses, leash::knot_state},
    motion::{BubbleColumn, RiddenBoat, bubble_column_at},
};
use horizon_core::{
    geometry::{Aabb, ShapeOp, Vec3, VoxelShape},
    position::BlockPos,
    random::RandomSource,
};
use horizon_world::collision_context::CollisionContext;
use horizon_world::entity_move::MovementRecord;
use horizon_world::registry::BlockStateId;
use horizon_world::view_direction::MovementTrig;
use std::{f32::consts::PI, sync::Arc};

/// The push the paddles give along the boat's yaw (`tick_boat`'s
/// controlBoat): the sine and cosine of the yaw in float radians from `Mth`'s
/// sine table, times the acceleration as floats, widened to double.
fn paddle_push(rotation: MovementTrig, yaw: f32, acceleration: f32) -> (f64, f64) {
    (
        f64::from(rotation.sin_cos(-yaw).0 * acceleration),
        f64::from(rotation.sin_cos(yaw).1 * acceleration),
    )
}
/// What `PowderSnowBlock.entityInside` passes to `makeStuckInBlock`.
fn powder_snow_stuck() -> Vec3 {
    falling_block::powder_snow_multiplier()
}
/// The inclusive cell ranges touched by `Entity.checkInsideBlocks`.
fn cell_ranges(bounds: Aabb) -> [std::ops::RangeInclusive<i32>; 3] {
    let e = f64::from(1.0e-5_f32);
    let bounds = bounds.deflate(Vec3::new(e, e, e));
    let lo = bounds.min_position().components();
    let hi = bounds.max_position().components();
    std::array::from_fn(|i| lo[i].floor() as i32..=hi[i].floor() as i32)
}

/// The two endpoint boxes overlap. Excluding the first box by coordinate
/// keeps the second scan linear even for a listener's 32-block-wide boat.
fn outside_cells(bounds: Aabb) -> impl Fn([i32; 3]) -> bool {
    let [xs, ys, zs] = cell_ranges(bounds);
    move |[x, y, z]| !xs.contains(&x) || !ys.contains(&y) || !zs.contains(&z)
}

/// Reached cells in x, y, z order.
fn reached_cells(bounds: Aabb, is: impl Fn([i32; 3]) -> bool) -> Vec<[i32; 3]> {
    let [xs, ys, zs] = cell_ranges(bounds);
    let mut cells = Vec::new();
    for x in xs {
        for y in ys.clone() {
            for z in zs.clone() {
                if is([x, y, z]) {
                    cells.push([x, y, z]);
                }
            }
        }
    }
    cells
}
/// The snowflake `PowderSnowBlock.entityInside` sends for an entity whose known movement is
/// `known`: none unless it moved horizontally and a coin falls so, then `Mth.randomBetween(-1, 1)`
/// over 12 sideways and 0.05 up.
fn snowflake_velocity(known: Vec3, random: &mut impl RandomSource) -> Option<[f64; 3]> {
    if (known.x == 0.0 && known.z == 0.0) || !random.next_boolean() {
        return None;
    }
    let xa = (random.next_float() * 2.0 - 1.0) * 0.083_333_336_f32;
    let za = (random.next_float() * 2.0 - 1.0) * 0.083_333_336_f32;
    Some([f64::from(xa), f64::from(0.05_f32), f64::from(za)])
}
impl Game<'_> {
    fn fluid_height(&self, x: i32, y: i32, z: i32) -> Option<(f32, bool)> {
        self.fluid_height_of(x, y, z, Some(Fluid::Water))
    }
    /// The horizontal water plane around the camera for the water mirror: the median
    /// standing-water surface of a grid of columns 48 blocks around, each scanned down from
    /// the camera to its ground. A lake or the sea has one plane; the mirror shows only the
    /// water on it. With no water in reach the last plane found stays, so the mirror never
    /// switches off as the camera moves.
    pub(super) fn water_plane(&self, camera: glam::DVec3) -> Option<f32> {
        const RADIUS: i32 = 48;
        const STEP: usize = 4;
        const DEPTH: i32 = 96;
        let (cx, cz) = (camera.x.floor() as i32, camera.z.floor() as i32);
        let top = camera.y.floor() as i32 + 2;
        // Scanned again once the camera moves 8 blocks, or every 5 seconds: a scan reads up
        // to 60 000 blocks on the game thread, and the plane rarely changes.
        let scan = (
            [cx >> 3, top >> 3, cz >> 3],
            self.world.game_time.div_euclid(100),
        );
        if self.water_plane_scan.replace(Some(scan)) == Some(scan) {
            return self.water_plane_memo.get();
        }
        let mut heights = Vec::with_capacity(625);
        for x in (cx - RADIUS..=cx + RADIUS).step_by(STEP) {
            for z in (cz - RADIUS..=cz + RADIUS).step_by(STEP) {
                // The top of the column's water: the highest standing water under the
                // camera (a full block's water continues above it).
                for y in (top - DEPTH..=top).rev() {
                    if let Some((h, source)) = self.fluid_height(x, y, z) {
                        if source && h < 1.0 {
                            heights.push(y as f32 + h);
                        }
                        break;
                    }
                    if self.res.facts().get(self.world.block(x, y, z)).solid_render {
                        break;
                    }
                }
            }
        }
        if heights.is_empty() {
            return self.water_plane_memo.get();
        }
        heights.sort_by(f32::total_cmp);
        let found = heights[heights.len() / 2];
        // The plane in use stays while a quarter of the columns are still on it, so two
        // lakes at different heights do not make the mirror flicker between them.
        let plane = match self.water_plane_memo.get() {
            Some(last)
                if 4 * heights.iter().filter(|h| (*h - last).abs() < 0.05).count()
                    >= heights.len() =>
            {
                last
            }
            _ => found,
        };
        self.water_plane_memo.set(Some(plane));
        Some(plane)
    }
    /// `FluidState.getHeight` and whether it is a source, for `fluid` or,
    /// with `None`, any fluid (`ClipContext.Fluid.ANY`).
    pub(super) fn fluid_height_of(
        &self,
        x: i32,
        y: i32,
        z: i32,
        fluid: Option<Fluid>,
    ) -> Option<(f32, bool)> {
        self.fluid_height_in([x, y, z], fluid, |[x, y, z]| self.world.block(x, y, z))
    }
    /// [`Self::fluid_height_of`] over the blocks `block` reads.
    pub(super) fn fluid_height_in(
        &self,
        [x, y, z]: [i32; 3],
        fluid: Option<Fluid>,
        block: impl Fn([i32; 3]) -> BlockStateId,
    ) -> Option<(f32, bool)> {
        let f = self.res.facts().get(block([x, y, z]));
        if f.fluid == Fluid::None || fluid.is_some_and(|want| f.fluid != want) {
            return None;
        }
        let above = self.res.facts().get(block([x, y.wrapping_add(1), z]));
        // FluidState.getHeight: 1 under the same fluid, else amount / 9.
        let height = if above.fluid == f.fluid {
            1.0
        } else {
            f32::from(f.fluid_level) / 9.0
        };
        Some((height, f.fluid_level == 8 && !f.fluid_falling))
    }
    /// `getWaterLevelAbove`: the top of the water column the hull is in.
    /// A float, as vanilla's: the block's y plus its water height in float.
    fn water_level_above(&self, b: &Boat) -> f32 {
        let bb = b.bounds();
        let (lo, hi) = (bb.min_position(), bb.max_position());
        // AbstractBoat.getWaterLevelAbove: ceil(maxY - lastYd), so a boat
        // falling into water scans up to the real surface instead of stopping
        // one row short.
        let (y0, y1) = (hi.y.floor() as i32, (hi.y - b.last_yd).ceil() as i32);
        'rows: for y in y0..y1 {
            let mut height = 0.0f32;
            for x in lo.x.floor() as i32..hi.x.ceil() as i32 {
                for z in lo.z.floor() as i32..hi.z.ceil() as i32 {
                    if let Some((h, _)) = self.fluid_height(x, y, z) {
                        height = height.max(h);
                    }
                    if height >= 1.0 {
                        continue 'rows;
                    }
                }
            }
            if height < 1.0 {
                return y as f32 + height;
            }
        }
        (i64::from(y1) + 1) as f32
    }
    /// Return the status, water level and land friction. A boat driven by
    /// another client only needs the status, without creating a probe entity.
    fn boat_status(&self, b: &Boat) -> (Status, f64, f32) {
        let bb = b.bounds();
        let (lo, hi) = (bb.min_position(), bb.max_position());
        // isUnderwater
        let max_y = hi.y + 0.001;
        let mut under = false;
        for x in lo.x.floor() as i32..hi.x.ceil() as i32 {
            for y in hi.y.floor() as i32..max_y.ceil() as i32 {
                for z in lo.z.floor() as i32..hi.z.ceil() as i32 {
                    if let Some((h, source)) = self.fluid_height(x, y, z)
                        && max_y < f64::from(y as f32 + h)
                    {
                        if !source {
                            return (Status::UnderFlowingWater, hi.y, b.land_friction);
                        }
                        under = true;
                    }
                }
            }
        }
        if under {
            return (Status::UnderWater, hi.y, b.land_friction);
        }
        // checkInWater
        let mut in_water = false;
        let mut water_level = -f64::MAX;
        for x in lo.x.floor() as i32..hi.x.ceil() as i32 {
            for y in lo.y.floor() as i32..(lo.y + 0.001).ceil() as i32 {
                for z in lo.z.floor() as i32..hi.z.ceil() as i32 {
                    if let Some((h, _)) = self.fluid_height(x, y, z) {
                        // `float height = y + getHeight`: summed in float.
                        let level = f64::from(y as f32 + h);
                        water_level = water_level.max(level);
                        in_water |= lo.y < level;
                    }
                }
            }
        }
        if in_water {
            return (Status::InWater, water_level, b.land_friction);
        }

        let friction = self.boat_ground_friction(b, bb);
        if friction > 0.0 {
            (Status::OnLand, water_level, friction)
        } else {
            (Status::InAir, water_level, b.land_friction)
        }
    }
    /// `AbstractBoat.getGroundFriction`: average friction of the blocks whose
    /// collision shape meets a thin slab just under the hull (lily pads skipped).
    fn boat_ground_friction(&self, b: &Boat, bb: Aabb) -> f32 {
        let (lo, hi) = (bb.min_position(), bb.max_position());
        let ground = Aabb::new(
            Vec3::new(lo.x, lo.y - 0.001, lo.z),
            Vec3::new(hi.x, lo.y, hi.z),
        );
        let (g_lo, g_hi) = (ground.min_position(), ground.max_position());
        let (x0, x1, y0, y1, z0, z1) = (
            (g_lo.x.floor() - 1.0) as i32,
            (g_hi.x.ceil() + 1.0) as i32,
            (g_lo.y.floor() - 1.0) as i32,
            (g_hi.y.ceil() + 1.0) as i32,
            (g_lo.z.floor() - 1.0) as i32,
            (g_hi.z.ceil() + 1.0) as i32,
        );
        let slab = VoxelShape::from_box(ground).unwrap_or_else(|_| VoxelShape::empty());
        let mut scene = SceneCollisions {
            world: &self.world,
            binding: self.collision,
            subject: None,
        };
        let (mut friction, mut count) = (0.0f32, 0);
        for x in x0..x1 {
            for z in z0..z1 {
                let edges = i32::from(x == x0 || x == x1 - 1) + i32::from(z == z0 || z == z1 - 1);
                if edges == 2 {
                    continue;
                }
                for y in y0..y1 {
                    if edges == 1 && (y == y0 || y == y1 - 1) {
                        continue;
                    }
                    let state = self.world.block(x, y, z);
                    let f = self.res.facts().get(state);
                    if f.name.as_ref() == "minecraft:air" || f.has_class("LilyPadBlock") {
                        continue;
                    }
                    let Ok(shape) = self.collision.collision_shape_with_context(
                        &mut scene,
                        state,
                        BlockPos::new(x, y, z),
                        &CollisionContext::empty(false),
                    ) else {
                        continue;
                    };
                    let world_shape =
                        shape.moved(Vec3::new(f64::from(x), f64::from(y), f64::from(z)));
                    if world_shape
                        .join_is_not_empty(&slab, ShapeOp::AND)
                        .unwrap_or(false)
                    {
                        friction +=
                            self.boat_friction(b, BlockPos::new(x, y, z), state, f.friction);
                        count += 1;
                    }
                }
            }
        }
        if count > 0 {
            friction / count as f32
        } else {
            0.0
        }
    }
    /// `Entity.updateFluidInteraction` samples both fluids before a boat
    /// moves. A later block pass can also mark water for the next check.
    fn sample_boat_fluids(&self, b: &mut Boat) {
        let (water, lava) =
            b.push_by_fluid(&self.world, &self.res.motion().fluids, &self.loop_context);
        b.fall_multiplier = if water > 0.0 {
            0.0
        } else if lava > 0.0 {
            0.5
        } else {
            1.0
        };
    }
    /// `Entity.updateFallDistanceAndCheckFallDamage` scales the whole fall
    /// before `AbstractBoat.checkFallDamage` resets it on landing.
    pub(super) fn boat_fall(&self, b: &Boat, moved_y: f64) -> f64 {
        if b.on_ground && !self.vehicle_rides(b.id) {
            return 0.0;
        }
        (b.fall_distance + (-moved_y).max(0.0)) * b.fall_multiplier
    }
    /// `AbstractBoat.tick` for one boat (`controlled` when the player rides it).
    pub(super) fn tick_boat(&mut self, mut b: Boat, controlled: bool) -> Boat {
        b.last_tick = Some(self.ticks);
        b.previous = b.position;
        b.previous_yaw = b.yaw;
        b.previous_pitch = b.pitch;
        // Entity.baseTick ends with Leashable.tickLeash, on a server only
        // (a ridden boat's lead ticks in `tick_boats`).
        if !controlled && self.remote.is_none() {
            self.tick_boat_leash(&mut b);
        }
        let had_status = std::mem::replace(&mut b.status_known, true);
        b.old_status = b.status;
        (b.status, b.water_level, b.land_friction) = self.boat_status(&b);
        b.tick_submersion();
        // `tick_boats_now` wears it off for the boats it ticks, before they burn.
        if controlled {
            b.wear_off_hurt();
        }
        // A remote client gets the controller from the passenger packet, even when
        // this window occupies the second seat. Local worlds derive it here.
        if self.remote.is_none() {
            b.paddle_controller = controlled;
        }
        if !controlled {
            b.paddling = [false; 2];
            b.input = [false; 4];
        }
        // `Entity.baseTick`: the boat is immersed and pushed by the current it
        // sits in (`isPushedByFluid`), before `floatBoat` scales the velocity.
        self.sample_boat_fluids(&mut b);
        // floatBoat
        // `-getGravity()`: none with NoGravity.
        let mut vspeed = 0.0 - b.get_gravity();
        let mut buoyancy = 0.0;
        let inv_friction: f32;
        let obstacles = self.boat_move_obstacles(&b);
        let subject = PowderSnowSubject::falling(b.fall_distance).with_walkable(
            &self.loop_context,
            b.id,
            horizon_client::motion::powder_snow_walkable,
        );
        let mut scene = SceneCollisions {
            world: &self.world,
            binding: self.collision,
            subject: Some(subject),
        };
        if had_status
            && b.old_status == Status::InAir
            && b.status != Status::InAir
            && b.status != Status::OnLand
        {
            // getY(1.0): the top of its box.
            let height = b.height();
            b.water_level = b.position.y + f64::from(height);
            // getWaterLevelAbove() - getBbHeight(): a float subtraction.
            let target = f64::from(self.water_level_above(&b) - height) + 0.101;
            let moved = b.bounds_for(Vec3::new(b.position.x, target, b.position.z));
            if scene.unobstructed(moved).unwrap_or(false) {
                b.position.y = target;
                b.velocity.y = 0.0;
            }
            b.status = Status::InWater;
        } else {
            match b.status {
                Status::InWater => {
                    buoyancy = (b.water_level - b.position.y) / f64::from(b.height());
                    inv_friction = 0.9;
                }
                Status::UnderFlowingWater => {
                    vspeed = -7.0e-4;
                    inv_friction = 0.9;
                }
                Status::UnderWater => {
                    buoyancy = f64::from(0.01_f32);
                    inv_friction = 0.45;
                }
                Status::InAir => inv_friction = 0.9,
                Status::OnLand => {
                    inv_friction = b.land_friction;
                    if controlled {
                        b.land_friction /= 2.0;
                    }
                }
            }
            let f = f64::from(inv_friction);
            b.velocity = Vec3::new(b.velocity.x * f, b.velocity.y + vspeed, b.velocity.z * f);
            b.delta_rotation *= inv_friction;
            if buoyancy > 0.0 {
                b.velocity.y = (b.velocity.y + buoyancy * (0.04 / 0.65)) * 0.75;
            }
        }
        // controlBoat
        if controlled {
            let [left, right, up, down] = b.input;
            let mut acceleration = 0.0f32;
            if left {
                b.delta_rotation -= 1.0;
            }
            if right {
                b.delta_rotation += 1.0;
            }
            if right != left && !up && !down {
                acceleration += 0.005;
            }
            b.yaw += b.delta_rotation;
            if up {
                acceleration += 0.04;
            }
            if down {
                acceleration -= 0.005;
            }
            let (x, z) = paddle_push(self.movement_trig(), b.yaw, acceleration);
            b.velocity.x += x;
            b.velocity.z += z;
            b.paddling = [right && !left || up, left && !right || up];
        }
        // Entity.move: collisions zero the blocked components, the world border's
        // among them (`CollisionGetter.borderCollision`). The boat's own move
        // is a self move (arismoko/horizon#2414: vanilla's `AbstractBoat.tick` passes SELF);
        // PR 1a records the movement unchanged.
        let mut scene = EntityCollisions {
            blocks: scene,
            entities: &obstacles,
            border: Some((self.border.geometry(), [b.position.x, b.position.z])),
        };
        let movement = b.take_movement();
        let mut gate = horizon_client::move_gate::armed_with(
            &self.loop_context,
            b.id,
            || std::borrow::Cow::Owned(b.entity_type()),
            horizon_world::entity_move::MoverType::SelfMovement,
            movement,
        );
        let movement = gate.delta();
        if !gate.skipped()
            && let Ok(moved) = horizon_client::move_gate::entities_resolve_with_context(
                &mut gate,
                &mut scene,
                self.client_boat_bounds(&b),
                movement,
                0.0,
                b.on_ground,
                SceneCollisions::subject_context(Some(subject), b.position.y),
            )
        {
            let from = b.position;
            // A step the collisions cut to under sqrt(1e-7) is dropped; the rest of the
            // move's effects still run.
            if horizon_client::entities::move_applies(movement, moved) {
                b.position = b.position.add_vector(moved);
            }
            let vertical_collision = moved.y != movement.y;
            b.on_ground = movement.y < 0.0 && vertical_collision;
            horizon_client::entities::check_body_support(
                &mut scene.blocks,
                b.position,
                self.client_boat_bounds(&b),
                b.on_ground,
                Some(moved),
                None,
                &mut b.support,
            );
            // Only the first block pass counts the drop.
            let record = MovementRecord {
                from,
                to: b.position,
                original: Some(movement),
            };
            self.boat_block_effects(&mut b, record);
            b.fall_distance = self.boat_fall(&b, b.position.y - from.y);
            let rules = BounceRules {
                gravity: b.get_gravity(),
                // AbstractBoat.getAirDrag
                air_drag: 1.0,
                bounciness: 0.0,
                living: false,
            };
            b.velocity = self
                .on_blocks(b.position, b.support.supporting_block)
                .restitute(rules, b.velocity, movement, moved);
            // checkFallDamage saves lastYd from applyEffectsFromBlocks, after the whole move.
            b.last_yd = b.velocity.y;
        }
        self.boat_stuck_in_blocks(&mut b);
        // Entity.move's last step: soul sand and honey slow the boat too.
        let factor = crate::motion::block_speed_factor_at(
            &self.world,
            self.world_movement(),
            &self.loop_context,
            b.position,
            b.support.supporting_block,
        );
        b.velocity = horizon_world::entity_move::scale_by_block_speed(b.velocity, factor);
        // AbstractBoat.tick runs applyEffectsFromBlocks twice, and each steps on the block.
        let on = self.on_blocks(b.position, b.support.supporting_block);
        for _ in 0..2 {
            b.velocity = on.slime_step(b.on_ground, b.velocity);
        }
        Self::tick_boat_paddles(&mut b, &mut self.audio, self.remote.is_none());
        b
    }
    /// `AbstractBoat.tick`'s paddle loop: it advances the oars on both sides,
    /// even when this side does not move the hull. Its sound is
    /// `level.playSound(null, …)`: a server (`server`) sends it to every player
    /// in range, the driver too; on a client `ClientLevel.playSeededSound` plays
    /// only a sound whose `except` is the local player, so the client draws the
    /// pitch and the level's seed and plays nothing (it hears the server's packet).
    pub(super) fn tick_boat_paddles(b: &mut Boat, audio: &mut super::Audio, server: bool) {
        // Paddle sounds at the top of each stroke.
        for i in 0..2 {
            if b.paddle_state(i) {
                let p = b.paddles[i] % (2.0 * PI);
                if p <= PI / 4.0 && (b.paddles[i] + PI / 8.0) % (2.0 * PI) >= PI / 4.0 {
                    let sound = match b.status {
                        Status::InWater | Status::UnderWater | Status::UnderFlowingWater => {
                            Some("minecraft:entity.boat.paddle_water")
                        }
                        Status::OnLand => Some("minecraft:entity.boat.paddle_land"),
                        Status::InAir => None,
                    };
                    if let Some(sound) = sound {
                        let v = pick_view_vector(b.yaw, 0.0);
                        let (dx, dz) = if i == 1 { (-v[2], v[0]) } else { (v[2], -v[0]) };
                        let pitch = 0.8 + 0.4 * b.random.next_float();
                        if server {
                            audio.play(
                                sound,
                                Some([b.position.x + dx, b.position.y, b.position.z + dz]),
                                1.0,
                                pitch,
                            );
                        } else {
                            // `Level.playSound` draws `soundSeedGenerator.nextLong()`.
                            audio.next_sound_seed();
                        }
                    }
                }
                b.paddles[i] += PI / 8.0;
            } else {
                b.paddles[i] = 0.0;
            }
        }
    }
    /// Refuse a removed tick target before carrying its slot into the clone.
    pub(super) fn store_boat_back(&mut self, index: usize, boat: Boat) -> bool {
        if self
            .persist
            .removals
            .contains(&super::commands::Target::Boat(boat.id))
        {
            return false;
        }
        self.boats.store_back(index, boat)
    }
    /// Standalone pass for native callers and fixtures. World ticks use the
    /// fallible entry point to propagate errors from intervening level events.
    #[cfg_attr(
        not(test),
        allow(dead_code, reason = "native mods may tick this vehicle type directly")
    )]
    pub(super) fn tick_boats(&mut self) {
        self.tick_ordered_boats().unwrap();
    }

    /// Every boat but the ridden one (which ticks with its rider).
    pub(super) fn tick_ordered_boats(&mut self) -> horizon_client::Result<()> {
        self.native_boat_sizes();
        self.vehicles_ticking(true);
        let result = self.tick_boats_now();
        self.vehicles_ticking(false);
        result
    }
    /// `Entity.rideTick`: a boat that rides something ticks from rest, then its vehicle seats it.
    fn rest_riding_boat(&mut self, i: usize) {
        if self.boats[i].velocity != Vec3::ZERO && self.vehicle_rides(self.boats[i].id) {
            self.boats.update(i, |b| b.velocity = Vec3::ZERO);
        }
    }
    fn tick_boats_now(&mut self) -> horizon_client::Result<()> {
        // ServerLevel.tick: only entities in entity-ticking chunks tick.
        let ticking = self.entity_ticking_area();
        let mut round = self.native_tick_round();
        // A server player's boat is driven by its client (lan_vehicles.rs).
        let mut driven = self.guest_vehicles();
        // EntityTickEvent.Post comes once AbstractBoat.tick is over, after the
        // passes of `boat_server_passes` (lava, ejection, bubbles, contacts),
        // and before the next boat ticks, as `ServerLevel.tickNonPassenger`.
        // A pass (lava breaks a boat) or a mod's hook may remove boats: the next one is found

        // after this one by its id, so none is skipped or ticked twice.
        let mut i = 0;
        while i < self.boats.len() {
            let (id, join) = (self.boats[i].id, self.boats[i].join);
            if self.advance_items_before_vehicle(super::ordered_tick::Batch::Carts, id, join)? {
                let Some(slot) = self.boats.locate(join) else {
                    // If several earlier boats also disappeared, resume at
                    // the first surviving boat after this one.
                    i = self
                        .boats
                        .iter()
                        .position(|boat| boat.join > join)
                        .unwrap_or(self.boats.len());
                    continue;
                };
                i = slot;
            }

            'boat: {
                let p = self.boats[i].position;
                if !(Some(id) == self.riding
                    || driven.contains(&id)
                    || !ticking(p.x.floor() as i32, p.z.floor() as i32))
                    && !self.boats[i].under_water()
                    && self.seat_counts(id).0 < self.boats[i].max_passengers()
                    && self.pre_tick_mobs_before_vehicle(
                        id,
                        join,
                        self.boats[i]
                            .bounds()
                            .expand_towards(self.boats[i].velocity)
                            .inflate(Vec3::new(3.0, 2.0, 3.0)),
                        super::creatures::PickupVehicle::Boat {
                            width: self.boats[i].width(),
                        },
                    )?
                {
                    driven = self.guest_vehicles();
                    let Some(slot) = self.boats.locate(join) else {
                        i = self
                            .boats
                            .iter()
                            .position(|boat| boat.join > join)
                            .unwrap_or(self.boats.len());
                        break 'boat;
                    };
                    i = slot;
                }
                let p = self.boats[i].position;
                if Some(id) == self.riding
                    || driven.contains(&id)
                    || !ticking(p.x.floor() as i32, p.z.floor() as i32)
                {
                    if !ticking(p.x.floor() as i32, p.z.floor() as i32)
                        && self.remote.is_none()
                        && self.boats[i].previous != p
                    {
                        self.boats.update(i, |b| b.previous = p);
                    }
                    // Its rider's client moves it, but the server still wears
                    // off its damage and then burns it.
                    if ticking(p.x.floor() as i32, p.z.floor() as i32) {
                        #[cfg(feature = "state-digest")]
                        self.trace_dispatch(&self.boats[i], false);
                        if driven.contains(&id) {
                            self.boats.update(i, |b| b.wear_off_hurt());
                        }
                        if self.boat_fire_tick(i) || self.boat_below_world(i) {
                            break 'boat;
                        }
                    }
                    // The lead still ticks too.
                    if ticking(p.x.floor() as i32, p.z.floor() as i32) && self.remote.is_none() {
                        self.with_entity_held_out(id, |game| {
                            let mut b = game.boats[i].clone();
                            game.tick_boat_leash(&mut b);
                            game.store_boat_back(i, b);
                        });
                    }
                    // `AbstractBoat.tick`'s non-authoritative branch: a boat
                    // its guest drives keeps no motion on the server, so
                    // nothing the lead tick added is broadcast as motion
                    // (`guest_move_vehicle` likewise accepts client moves
                    // into a motionless boat, before the passes below can
                    // push it again). The window player's own boat is
                    // excluded: its client copy is this boat, and its
                    // `tick_boat` owns the motion.
                    if driven.contains(&id)
                        && let Some(i) = self.boats.iter().position(|b| b.id == id)
                    {
                        self.boats.update(i, |b| {
                            b.velocity = Vec3::ZERO;
                            b.delta_rotation = 0.0;
                        });
                    }
                    self.boat_server_passes(id, &driven, &ticking, &round);
                    break 'boat;
                }
                // Before the mods hear of the tick: a velocity they set or a
                // move they make in it counts.
                self.rest_riding_boat(i);
                let kind = if round.listening() {
                    self.boats.update(i, |b| b.previous = b.position);
                    self.boats[i].entity_type()
                } else {
                    String::new()
                };
                if !self.native_tick_pre_one(&mut round, id, &kind) {
                    self.boat_server_passes(id, &driven, &ticking, &round);
                    break 'boat;
                }
                // The hook may have removed boats.
                let Some(i) = Some(i)
                    .filter(|&i| self.boats.get(i).is_some_and(|b| b.id == id))
                    .or_else(|| self.boats.iter().position(|b| b.id == id))
                else {
                    break 'boat;
                };
                #[cfg(feature = "state-digest")]
                self.trace_dispatch(&self.boats[i], false);
                self.boats.update(i, |b| b.wear_off_hurt());
                // Entity.baseTick burns it before it moves; the fire may break it.
                if !self.boat_fire_tick(i) && !self.boat_below_world(i) {
                    let section_step = self.with_entity_held_out(id, |game| {
                        let b = game.boats[i].clone();
                        let from = b.position;
                        let b = game.tick_boat(b, false);
                        let to = b.position;
                        game.store_boat_back(i, b).then_some((from, to))
                    });
                    if let Some((from, to)) = section_step {
                        self.entity_section_step(id, [from.x, from.y, from.z], [to.x, to.y, to.z]);
                    }
                    self.boat_server_passes(id, &driven, &ticking, &round);
                }
                self.native_tick_post_one(&round, id, &kind);
            }
            i = match self.boats.get(i) {
                Some(b) if b.id == id => i + 1,
                _ => self
                    .boats
                    .iter()
                    .position(|b| b.id == id)
                    .map_or(i, |k| k + 1),
            };
        }
        Ok(())
    }
    /// The rest of `AbstractBoat.tick` on the server, for every boat, the
    /// client-driven ones too: `applyEffectsFromBlocks` (lava breaks a boat
    /// at once), the passengers of one under water too long get out, and it
    /// picks up or pushes what it touches.
    fn boat_server_passes(
        &mut self,
        id: u32,
        driven: &[u32],
        ticking: &impl Fn(i32, i32) -> bool,
        round: &super::native_ticks::TickRound,
    ) {
        let Some(i) = self.boats.iter().position(|b| b.id == id) else {
            return;
        };
        // A guest may stop riding between the packet and this tick without
        // going through dismount. A later driver must not replay that path.
        if self.boats[i].client_moves.is_some() && !driven.contains(&id) {
            self.boats.update(i, |boat| boat.client_moves = None);
        }
        let p = self.boats[i].position;
        if !ticking(p.x.floor() as i32, p.z.floor() as i32) || round.canceled(id) {
            return;
        }
        // The step comes first: the lava below can break the boat.
        let (on_ground, support) = {
            let b = &self.boats[i];
            (b.on_ground, b.support.supporting_block)
        };
        if on_ground {
            self.body_steps_on_ore(p, support);
        }
        // A mod's hook on the ore's change may have removed the boat.
        let Some(i) = self.boats.iter().position(|b| b.id == id) else {
            return;
        };
        if Some(id) != self.riding && self.boat_lava_tick(i) {
            return;
        }
        if self.remote.is_none() {
            if self.boat_fire_passes(i) {
                return;
            }
            self.boat_powder_snow_snowflakes(i);
        }
        // `AbstractBoat.tick` counts submersion on the server even when
        // its controlling client owns the boat's movement. Its
        // `applyEffectsFromBlocks` still runs here: a cobweb or powder snow
        // resets the fall of the boat the guest drives.
        if driven.contains(&id) {
            let mut b = self.boats[i].clone();
            self.sample_boat_fluids(&mut b);
            // Entity.commonTick sets the old position after the packet.
            // Only the recorded moves can reach blocks along the way.
            b.previous = b.position;
            if let Some(moves) = b.client_moves.take() {
                for movement in moves.ending_at(b.position) {
                    self.boat_block_effects(&mut b, movement);
                }
            }
            self.boat_stuck_in_blocks(&mut b);
            let ticks = self.ticks;
            self.boats.update(i, |boat| {
                // Without a new packet the last one's move is over.
                if boat.client_moves.take().is_none() {
                    boat.previous = boat.position;
                }
                // The guest supplies movement, but this is still the boat's
                // server tick for `ServerLevel.tickPassenger`.
                boat.last_tick = Some(ticks);
                boat.stuck = b.stuck;
                boat.fall_distance = b.fall_distance;
                boat.fall_multiplier = b.fall_multiplier;
            });
            self.refresh_boat_status(i);
        }
        if self.boats[i].out_of_control >= 60.0 {
            self.eject_boat_riders(i);
        }
        self.boat_bubble_tick(i);
        // `AbstractBoat.tick`'s paddle loop, after `tickBubbleColumn`, on the
        // server too for the boat its player drives: the strokes the guest's
        // `ServerboundPaddleBoatPacket` set sound for every player in range.
        if driven.contains(&id) {
            let server = self.remote.is_none();
            let audio = &mut self.audio;
            self.boats
                .update(i, |b| Self::tick_boat_paddles(b, audio, server));
        }
        self.boat_contacts(i);
    }
    /// `Entity.canSimulateMovement`: for a boat (`AUTHORITATIVE_SIDE`) a
    /// server leaves the boat its player drives to that player's client, and a
    /// client moves only the boat its player drives.
    pub(super) fn boat_can_simulate_movement(&self, id: u32) -> bool {
        if self.remote.is_some() {
            self.controls_boat(id)
        } else {
            !self.guest_rides(id)
        }
    }
    /// `AbstractBoat.tick`: `status = getStatus()` for a boat this window
    /// does not tick (`tick_boat` sets it for the others): a client's boats
    /// other than the one it drives, and a server's boats its players drive.
    pub(super) fn refresh_boat_status(&mut self, i: usize) {
        let (status, _, _) = self.boat_status(&self.boats[i]);
        self.boats.update(i, |b| b.status = status);
        // `oldStatus = status` runs on every boat, so the next tick has one.
        self.boats.update(i, |b| b.status_known = true);
        self.boats.update(i, Boat::tick_submersion);
    }
    /// `BubbleColumnBlock.entityInside`: the bubble columns boat `i` touches
    /// (its box deflated by 1e-5 as `Entity.checkInsideBlocks` does), in x, y,
    /// z order.
    pub(super) fn boat_bubble_columns(&self, i: usize) -> Vec<BubbleColumn> {
        let b = self.boats[i].bounds().deflate(Vec3::new(
            f64::from(1.0e-5f32),
            f64::from(1.0e-5f32),
            f64::from(1.0e-5f32),
        ));
        let (lo, hi) = (b.min_position(), b.max_position());
        let mut columns = Vec::new();
        // Entity.checkInsideBlocks floors both ends of the deflated box.
        // Narrowing ceil(max) before subtracting one wraps at i32::MIN,
        // turning a tiny box into a scan of the entire integer Y domain.
        for x in lo.x.floor() as i32..=hi.x.floor() as i32 {
            for y in lo.y.floor() as i32..=hi.y.floor() as i32 {
                for z in lo.z.floor() as i32..=hi.z.floor() as i32 {
                    if let Some(column) = bubble_column_at(
                        &self.world,
                        &self.pack.assets.registry,
                        self.res.facts(),
                        self.collision,
                        BlockPos::new(x, y, z),
                    ) {
                        columns.push(column);
                    }
                }
            }
        }
        columns
    }
    /// `Entity.handleOnInsideBubbleColumn`: a column under more water lifts
    /// boat `i` up to 0.7 or drags it down to -0.3 (`AbstractBoat` does not
    /// override `onInsideBubbleColumn`), applied by the column's own push below
    /// the surface.
    pub(super) fn boat_inside_bubble_column(&mut self, i: usize, column: BubbleColumn) {
        if !self.boat_can_simulate_movement(self.boats[i].id) {
            return;
        }
        self.boats.update(i, |b| column.push(&mut b.velocity));
    }
    /// `AbstractBoat.onAboveBubbleColumn`: whether the splash comes up, one
    /// time in a hundred for a boat that is not under water.
    pub(super) fn boat_splash_roll(&mut self, i: usize) -> bool {
        !self.boats[i].under_water() && self.world.random.next_int_bound(100).unwrap_or(1) == 0
    }
    /// `AbstractBoat.onAboveBubbleColumn`: the client's half after the roll,
    /// the splash sound and particle at the boat.
    pub(super) fn boat_bubble_splash(&mut self, i: usize) {
        use horizon_client::particles::{ParticleOptions, ParticleType};
        let p = self.boats[i].position;
        let pitch = 0.8 + 0.4 * self.world.random.next_float();
        self.audio.play(
            "minecraft:entity.generic.splash",
            Some([p.x, p.y, p.z]),
            1.0,
            pitch,
        );
        let x = p.x + f64::from(self.world.random.next_float());
        let z = p.z + f64::from(self.world.random.next_float());
        self.particles.add(
            &ParticleOptions::simple(ParticleType::Splash),
            [x, p.y + 0.7, z],
            [0.0; 3],
        );
    }
    /// `AbstractBoat.onAboveBubbleColumn`: on the server (this window
    /// simulates the boat) the column is remembered, the countdown starts and
    /// the splash's game event goes to the listeners (its sound and particle
    /// are the client's).
    fn boat_above_bubble_column(&mut self, i: usize, drag_down: bool) {
        self.boats.update(i, |b| {
            b.above_bubble_column = true;
            b.bubble_down = drag_down;
            if b.bubble_time == 0 {
                b.bubble_time = BUBBLE_TIME;
            }
        });
        if !self.boat_splash_roll(i) {
            return;
        }
        // A window that is its own client hears and sees the splash too.
        if self.options.execution_role.is_client() {
            self.boat_bubble_splash(i);
        }
        let (id, p) = (self.boats[i].id, self.boats[i].position);
        // Entity.gameEvent(SPLASH, getControllingPassenger()): whoever drives
        // the boat, the window's own player or a guest (its first player
        // passenger); a mob or an empty boat has no controlling passenger.
        let ctx = if self.riding == Some(id) && self.player.is_some() {
            self.player_context(None)
        } else if let Some(ctx) = self.boat_guest_driver_context(id) {
            ctx
        } else {
            self.who_context(None, None)
        };
        self.post_game_event("minecraft:splash", [p.x, p.y, p.z], ctx);
    }
    /// `AbstractBoat.handleBubbleColumnEffect`: an up column throws the boat
    /// up at 0.6, a down column pulls it down by 0.7.
    pub(super) fn handle_bubble_column_effect(&mut self, i: usize, drag_down: bool) {
        if !self.boat_can_simulate_movement(self.boats[i].id) {
            return;
        }
        self.boats.update(i, |b| {
            if drag_down {
                // movement.add(0.0, -0.7, 0.0)
                b.velocity.y += -0.7;
            } else {
                b.velocity.y = 0.6;
            }
        });
    }
    /// `Entity.ejectPassengers`: the mobs get out here, this window's player
    /// gets out, and a server's player is asked to
    /// (`guest_vehicle_tick` lets it out through its client).
    fn eject_boat_riders(&mut self, i: usize) {
        self.eject_boat_mobs(i, false);
        let id = self.boats[i].id;
        if self.riding == Some(id) && self.player.is_some() {
            self.dismount(i);
        } else if self.guest_rides(id) {
            self.boats.update(i, |b| b.eject_riders = true);
        }
    }
    /// `AbstractBoat.tickBubbleColumn`: on the server, a boat that stays over
    /// a column for `BUBBLE_TIME` ticks is thrown up or pulled down (a down
    /// column lets the riders out first), and every client is told.
    fn tick_boat_bubble_column(&mut self, i: usize) {
        if let Some(down) = self.boats.update(i, Boat::tick_bubble_countdown) {
            let (id, p) = (self.boats[i].id, self.boats[i].position);
            let event = if down {
                BUBBLE_DOWN_EVENT
            } else {
                BUBBLE_UP_EVENT
            };
            if down {
                self.eject_boat_riders(i);
            }
            self.lan_entity_event(id as i32, event, [p.x, p.y, p.z]);
            self.handle_bubble_column_effect(i, down);
        }
    }
    /// `AbstractBoat.tick`: the end of it on the server for boat `i`, the two
    /// `applyEffectsFromBlocks` that reach bubble columns (the lava is
    /// `boat_lava_tick`'s), then `tickBubbleColumn`; and the wobble when this
    /// window is its own client.
    fn boat_bubble_tick(&mut self, i: usize) {
        let id = self.boats[i].id;
        // An ejection nobody took (its player left the boat first) is void.
        if !self.guest_rides(id) {
            self.boats.update(i, |b| b.eject_riders = false);
        }
        let touches = self.boat_bubble_columns(i);
        // AbstractBoat.tick calls applyEffectsFromBlocks twice.
        for _ in 0..2 {
            for &column in &touches {
                if column.surface {
                    self.boat_above_bubble_column(i, column.drag);
                } else {
                    self.boat_inside_bubble_column(i, column);
                }
            }
        }
        self.tick_boat_bubble_column(i);
        if self.options.execution_role.is_client() {
            self.boats.update(i, Boat::tick_bubble_wobble);
        }
    }
    /// `PowderSnowBlock.entityInside` for a boat: the powder snow cells its box, and the box it
    /// had before its move, reach into (`Entity.checkInsideBlocks` along the move).
    fn boat_powder_snow_cells(&self, b: &Boat) -> Vec<[i32; 3]> {
        self.boat_reached_cells(b, |p| self.is_powder_snow(p))
    }
    /// The cells a boat's box, and the box it had before its move, reach into
    /// (`Entity.checkInsideBlocks` along the move), in x, y, z order.
    fn boat_reached_cells(&self, b: &Boat, is: impl Fn([i32; 3]) -> bool) -> Vec<[i32; 3]> {
        let mut cells = reached_cells(b.bounds(), &is);
        if b.previous != b.position {
            let outside = outside_cells(b.bounds());
            cells.extend(reached_cells(b.bounds_for(b.previous), |p| {
                outside(p) && is(p)
            }));
        }
        cells
    }
    /// `AbstractBoat.tick` makes a direct second pass. A cobweb or powder
    /// snow can still stop the boat's fall, but the drop is already counted.
    fn boat_stuck_in_blocks(&self, b: &mut Boat) {
        let direct = MovementRecord {
            from: b.previous,
            to: b.position,
            original: None,
        };
        self.boat_block_effects(b, direct);
    }
    /// `Entity.checkInsideBlocks` visits the whole path. A cobweb or powder
    /// snow resets the fall on contact and slows the next move. Water sets
    /// the multiplier for the next fall check without resetting it itself.
    fn boat_block_effects(&self, b: &mut Boat, movement: MovementRecord) {
        let mut sticky = false;
        let broken = self.fall_break_with(
            movement,
            |at| b.bounds_for(at),
            |name| sticky |= matches!(name, "minecraft:powder_snow" | "minecraft:cobweb"),
        );
        if sticky {
            let (mut stuck, mut fall_distance) = (b.stuck, b.fall_distance);
            falling_block::inside_blocks(
                |at| b.bounds_for(at),
                movement.from,
                movement.to,
                movement.original,
                |p, _, start, end| {
                    let held = match &*self.res.facts().get(self.world.block(p.x, p.y, p.z)).name {
                        "minecraft:powder_snow" => {
                            let step = end.subtract(start);
                            if !falling_block::enters_powder_snow(
                                p,
                                fall_distance,
                                b.bounds_for(start),
                                step,
                            ) {
                                return false;
                            }
                            powder_snow_stuck()
                        }
                        "minecraft:cobweb" => falling_block::web_multiplier(),
                        _ => return true,
                    };
                    (stuck, fall_distance) = (held, 0.0);
                    true
                },
            );
            (b.stuck, b.fall_distance) = (stuck, fall_distance);
        }
        if broken.reset {
            b.fall_distance = 0.0;
        }
        if broken.water {
            b.fall_multiplier = 0.0;
        }
    }
    /// `BaseFireBlock.fireDamage` of a fire block at `p`.
    pub(super) fn fire_damage_at(&self, p: [i32; 3]) -> Option<f32> {
        match &*self
            .res
            .facts()
            .get(self.world.block(p[0], p[1], p[2]))
            .name
        {
            "minecraft:fire" => Some(1.0),
            "minecraft:soul_fire" => Some(2.0),
            _ => None,
        }
    }
    /// `Entity.baseTick` on the server: a burning boat takes 1 fire damage
    /// every 20 ticks (none in lava) and burns a tick down. True when the fire
    /// broke it.
    fn boat_fire_tick(&mut self, i: usize) -> bool {
        if self.remote.is_some() || self.boats[i].fire_ticks <= 0 {
            return false;
        }
        let burn = self.boats[i].fire_ticks % 20 == 0 && !self.in_lava(self.boats[i].bounds());
        self.boats.update(i, |b| b.fire_ticks -= 1);
        burn && self.burn_boat(i, 1.0, "minecraft:on_fire")
    }
    /// The fire of the two `applyEffectsFromBlocks` in `AbstractBoat.tick`.
    /// `Entity.checkInsideBlocks` meets the blocks of the box the boat started
    /// its move in first, then the ones it reached, each block once; in each
    /// step fire blocks light it (`BaseFireBlock.fireIgnite`, a cooldown tick
    /// at a time) and each burns it, then a burning boat melts the powder snow
    /// (with `mob_griefing`) and water and powder snow put it out. Rain puts
    /// it out too, and a boat neither burning nor lit has its cooldown
    /// cleared. True when the fire broke it.
    fn boat_fire_passes(&mut self, i: usize) -> bool {
        let b = &self.boats[i];
        let mut steps = vec![b.bounds_for(b.previous)];
        if b.previous != b.position {
            steps.push(b.bounds());
        }
        // `Entity.collidedWithFluid` sweeps the box along the whole move:
        // water reaches it down to the lower of its two bottoms.
        let low = b.previous.y.min(b.position.y);
        let (at, top) = (b.position, b.bounds().max_position().y);
        let from = b.previous;
        let rain = self.in_rain(at, top);
        for original in [Some(at.subtract(from)), None] {
            if self.boat_cactus_pass(i, &steps) {
                return true;
            }
            let before = self.boats[i].fire_ticks;
            // `AbstractBoat.tick` applies the recorded move, then the
            // old-to-current segment, even for a player-driven boat.
            let cauldrons = horizon_client::entities::swept_lava_cauldrons(
                &self.world,
                self.res.facts(),
                Boat::bounds_at,
                from,
                at,
                original,
            );
            let mut in_snow = false;
            let outside = outside_cells(steps[0]);
            let mut seen = Vec::new();
            for (step, &bounds) in steps.iter().enumerate() {
                let cells =
                    reached_cells(bounds, |p| !seen.contains(&p) && (step == 0 || outside(p)));
                seen.extend_from_slice(&cells);
                let fires: Vec<f32> = cells
                    .iter()
                    .filter_map(|&p| self.fire_damage_at(p))
                    .collect();
                if !fires.is_empty() {
                    self.boats.update(i, |b| {
                        if b.fire_ticks < 0 {
                            b.fire_ticks += 1;
                        }
                        if b.fire_ticks >= 0 {
                            // igniteForSeconds(8)
                            b.fire_ticks = b.fire_ticks.max(160);
                        }
                    });
                    for &damage in &fires {
                        if self.burn_boat(i, damage, "minecraft:in_fire") {
                            return true;
                        }
                    }
                }
                if step == 0 && cauldrons != 0 {
                    self.boats.update(i, |b| {
                        b.ticks_frozen = 0;
                        b.fire_ticks = b.fire_ticks.max(300);
                    });
                    if self.boat_lava_hits(i, cauldrons) {
                        return true;
                    }
                }
                let water = cells.iter().any(|&p| self.water_reaches(p, low));
                let snow: Vec<[i32; 3]> = cells
                    .iter()
                    .copied()
                    .filter(|&p| self.is_powder_snow(p))
                    .collect();
                in_snow |= !snow.is_empty();
                if self.boats[i].fire_ticks > 0
                    && self
                        .ui
                        .rules
                        .bool_at(horizon_client::gamerules::vanilla::MOB_GRIEFING)
                {
                    for &cell in &snow {
                        self.powder_snow_melt_nonplayer(BlockPos::new(cell[0], cell[1], cell[2]));
                    }
                }
                if water || !snow.is_empty() {
                    // clearFire
                    self.boats.update(i, |b| b.fire_ticks = b.fire_ticks.min(0));
                }
            }
            let now = self.boats.update(i, |b| {
                if in_snow && cauldrons == 0 {
                    b.ticks_frozen = (b.ticks_frozen + 1)
                        .min(horizon_client::motion::PlayerMotion::TICKS_REQUIRED_TO_FREEZE);
                }
                if rain {
                    b.fire_ticks = b.fire_ticks.min(0);
                }
                let now = b.fire_ticks;
                if now <= 0 && now <= before {
                    b.fire_ticks = 0;
                }
                now
            });
            if before > 0 && now <= 0 {
                self.extinguish_sound([at.x, at.y, at.z]);
            }
        }
        false
    }
    /// Whether the water at cell `p` reaches a box whose bottom is `low`
    /// (`Entity.collidedWithFluid`).
    fn water_reaches(&self, p: [i32; 3], low: f64) -> bool {
        self.fluid_height_of(p[0], p[1], p[2], Some(Fluid::Water))
            .is_some_and(|(height, _)| low + 1.0e-5 < f64::from(p[1]) + f64::from(height))
    }
    /// `VehicleEntity.hurtServer` for fire (`inFire`, `onFire`) or a cactus,
    /// which an `Invulnerable` boat ignores. True when the boat broke.
    pub(super) fn burn_boat(&mut self, i: usize, damage: f32, damage_type: &str) -> bool {
        let id = self.boats[i].id;
        let invulnerable = self.saved_refuses_damage(id, damage_type, false);
        let kind = self.boats[i].entity_type();
        let source = horizon_client::health::HurtSource {
            damage_type,
            causing: 0,
            direct: 0,
            position: None,
        };
        !self.native_nonliving_invulnerable(id, &kind, source, invulnerable)
            && self.hurt_boat(i, damage, false)
    }
    /// `PowderSnowBlock.entityInside`'s `ServerLevel.sendParticles`: a boat that moved
    /// horizontally in powder snow throws snowflakes the players around see. `AbstractBoat.tick`
    /// calls `applyEffectsFromBlocks` twice.
    fn boat_powder_snow_snowflakes(&mut self, i: usize) {
        let b = &self.boats[i];
        let cells = self.boat_powder_snow_cells(b);
        if cells.is_empty() {
            return;
        }
        let known = b.position.subtract(b.previous);
        let (x, z) = (b.position.x, b.position.z);
        for _ in 0..2 {
            for cell in &cells {
                if let Some(velocity) = snowflake_velocity(known, &mut self.world.random) {
                    self.lan_snowflake([x, f64::from(cell[1] + 1), z], velocity);
                }
            }
        }
    }
    /// `LavaFluid.entityInside` (`lavaHurt`) from the two
    /// `applyEffectsFromBlocks` calls in `AbstractBoat.tick`: twice 40
    /// damage, so lava breaks a boat on its first tick inside, and the fire
    /// `lavaIgnite` lights never gets to burn it. True when the boat broke.
    fn boat_lava_tick(&mut self, i: usize) -> bool {
        self.in_lava(self.boats[i].bounds()) && self.boat_lava_hits(i, 2)
    }
    /// `Entity.lavaHurt`: one attempt per contact, with sound only on
    /// accepted hits (including the one that breaks the boat).
    fn boat_lava_hits(&mut self, i: usize, hits: usize) -> bool {
        for _ in 0..hits {
            let p = self.boats[i].position;
            let id = self.boats[i].id;
            let kind = self.boats[i].entity_type();
            let source = horizon_client::health::HurtSource {
                damage_type: "minecraft:lava",
                causing: 0,
                direct: 0,
                position: None,
            };
            let vanilla = self.saved_refuses_damage(id, "minecraft:lava", false);
            if self.native_nonliving_invulnerable(id, &kind, source, vanilla) {
                continue;
            }
            let silent = self.entity_silent(id);
            let Some(broke) = self.hurt_boat_result(i, 4.0, false, None) else {
                continue;
            };
            if !silent {
                self.lava_hurt_sound([p.x, p.y, p.z]);
            }
            if broke {
                return true;
            }
        }
        false
    }
    /// `Entity.lavaHurt`'s sound once the hurt went through.
    pub(super) fn lava_hurt_sound(&mut self, at: [f64; 3]) {
        let pitch = 2.0 + self.world.random.next_float() * 0.4;
        self.audio
            .play("minecraft:entity.generic.burn", Some(at), 0.4, pitch);
    }
    /// Whether a vehicle's box, deflated by 1e-5, reaches into lava below its
    /// surface (`Entity.collidedWithFluid`).
    pub(super) fn in_lava(&self, bb: Aabb) -> bool {
        let (lo, hi) = (bb.min_position(), bb.max_position());
        let e = 1.0e-5;
        for x in (lo.x + e).floor() as i32..=(hi.x - e).floor() as i32 {
            for y in (lo.y + e).floor() as i32..=(hi.y - e).floor() as i32 {
                for z in (lo.z + e).floor() as i32..=(hi.z - e).floor() as i32 {
                    if let Some((height, _)) = self.fluid_height_of(x, y, z, Some(Fluid::Lava))
                        && lo.y + e < f64::from(y) + f64::from(height)
                    {
                        return true;
                    }
                }
            }
        }
        false
    }
    /// `AbstractBoat.modifyPassengerFluidInteractionBox`: the ridden boat's box
    /// and whether it is underwater, for `Entity.getFluidInteractionBox`. A boat
    /// keeps only the part of the passenger's box above its own top, so a boat
    /// bobbing on water never sinks the passenger's eyes or body.
    pub(super) fn riding_boat_fluid_box(&self) -> Option<RiddenBoat> {
        self.boats
            .iter()
            .find(|b| Some(b.id) == self.riding)
            .map(|b| RiddenBoat {
                under_water: b.under_water(),
                max_y: b.bounds().max_position().y,
            })
    }
    /// `getDismountLocationForPassenger` (`Game::boat_player_dismount`): ahead
    /// of the player where they fit, else on top of the boat.
    pub(super) fn dismount(&mut self, i: usize) {
        let id = self.boats[i].id;
        if self.riding == Some(id) && !self.native_may_leave(id) {
            return;
        }
        self.riding = None;
        // `AbstractBoat.tick`'s non-authoritative branch: the copy of a boat
        // that no player of this side drives drops its cached motion
        // (`setDeltaMovement(Vec3.ZERO)`, `deltaRotation = 0`) and is not
        // moved, so a boat is at a standstill when its rider gets out instead
        // of coasting on the velocity of the ride that just ended.
        self.boats.update(i, |b| b.velocity = Vec3::ZERO);
        self.boats.update(i, |b| b.delta_rotation = 0.0);
        if self.dismount_in_portal(self.boats[i].position) {
            return;
        }
        let Some(p) = self.player.as_ref() else {
            return;
        };
        let (target, pose) = self.boat_player_dismount(&self.boats[i], self.yaw, p);
        if let Some(p) = self.player.as_mut() {
            p.position = target;
            p.velocity = Vec3::ZERO;
            // LivingEntity.setPose: the dismount pose that fit.
            if let Some(pose) = pose
                && let Err(e) = p.set_pose(pose)
            {
                log::warn!("boat dismount pose: {e}");
            }
        }
    }
    /// `Entity.setYRot` on a boat just made (its old rotation moves with it).
    pub(super) fn set_boat_yaw(&mut self, id: u32, yaw: f32) {
        if let Some(i) = self.boats.iter().position(|b| b.id == id) {
            self.boats.update(i, |b| {
                b.yaw = yaw;
                b.previous_yaw = yaw;
                b.previous_pitch = b.pitch;
            });
        }
    }
    /// Player and dispenser placements both register the constructor UUID
    /// before the stack's entity data is applied to the live boat.
    pub(super) fn add_placed_boat(&mut self, mut boat: Boat) {
        let uuid = horizon_client::save::insecure_uuid(&mut boat.random);
        self.persist.uuids.insert(boat.id, uuid);
        self.boats.push(boat);
    }

    /// `BoatItem.use`: aim at a block or the water surface.
    pub(super) fn place_boat(&mut self, stack: &ItemStack) -> bool {
        let Some(boat) = self.boat_to_place(stack) else {
            return false;
        };
        self.next_entity += 1;
        let key = (
            boat.position.x.floor() as i32 >> 4,
            boat.position.z.floor() as i32 >> 4,
        );
        self.world.mark_dirty(key);
        let (id, kind, yaw) = (boat.id, boat.entity_type(), boat.yaw);
        self.add_placed_boat(boat);
        self.apply_item_stack_config(super::commands::Target::Boat(id), &kind, stack, true);
        // BoatItem.use: setYRot(player.getYRot()) after the stack's config.
        self.set_boat_yaw(id, yaw);
        if self.serving.is_some() || self.options.dedicated.is_some() {
            self.native_vehicle_create(
                self.boats.last().unwrap().entity_type().as_str(),
                [
                    self.boats.last().unwrap().position.x,
                    self.boats.last().unwrap().position.y,
                    self.boats.last().unwrap().position.z,
                ],
            );
        }
        // BoatItem.use: ENTITY_PLACE at the hit (the boat's position), by the player.
        let at = self
            .boats
            .last()
            .map(|b| [b.position.x, b.position.y, b.position.z]);
        if let Some(at) = at {
            let ctx = self.player_context(None);
            self.post_game_event("minecraft:entity_place", at, ctx);
        }
        if !self.creative {
            self.consume_held_for_transfer();
        }
        self.award_stat("used", &stack.item, 1);
        self.swing_arm();
        true
    }
    /// `BoatItem.use` after its raycast: PASS when the player's eye is
    /// inside a pickable entity's box grown by its pick radius (0 for most
    /// entities, 1 for a pickable projectile), so no boat is placed or used
    /// up. The acting player themself is never a candidate (vanilla queries
    /// the entities other than the player).
    fn eye_inside_pickable(&self) -> bool {
        let Some([x, y, z]) = self.eye_position() else {
            return false;
        };
        let eye = Vec3::new(x, y, z);
        // `EntitySelector.CAN_BE_PICKED` is `isPickable`: a living entity is
        // pickable while `!isRemoved`, dead or dying included (the crosshair
        // pick's rule in `mob_hit_within`), and a player in spectator mode is
        // skipped (`NO_SPECTATORS`).
        if self
            .mobs
            .iter()
            .filter(|m| !m.removed && !m.extra.spectator)
            .any(|m| m.bounds().contains(eye))
        {
            return true;
        }
        if self
            .pickable_object_targets()
            .iter()
            .any(|(_, b)| b.contains(eye))
        {
            return true;
        }
        if self.special_targets().iter().any(|(_, b)| b.contains(eye)) {
            return true;
        }
        // `EnderDragonPart.isPickable` is unconditional while the parent is
        // present, dying included; `special_targets` keeps Horizon's
        // alive-gated crosshair model, so a dying dragon's parts join the
        // guard here.
        if self
            .dragon
            .iter()
            .any(|d| d.part_boxes().iter().any(|b| b.contains(eye)))
        {
            return true;
        }
        // Paintings and cushions are `BlockAttachedEntity`s (pickable), their
        // boxes as ([f64; 3], [f64; 3]) pairs.
        let tuple_box = |(lo, hi): ([f64; 3], [f64; 3])| {
            Aabb::new(
                Vec3::new(lo[0], lo[1], lo[2]),
                Vec3::new(hi[0], hi[1], hi[2]),
            )
            .contains(eye)
        };
        if self.paintings.iter().any(|p| tuple_box(p.bounds()))
            || self.cushions.iter().any(|c| tuple_box(c.bounds()))
        {
            return true;
        }
        // `FallingBlockEntity.isPickable` and `Interaction.isPickable`: the
        // resident ones in `others`, a remote server's in `interactions`
        // (`spawn_remote_object`).
        if self.falling.iter().any(|f| f.bounds().contains(eye)) {
            return true;
        }
        if self
            .others
            .iter()
            .filter_map(|o| o.interaction.as_ref().map(|s| s.bounds(o.position)))
            .any(|b| b.contains(eye))
            || self.interactions.values().any(|i| i.bounds().contains(eye))
        {
            return true;
        }
        // Leash knots are pickable `BlockAttachedEntity`s too: 0.375 by 0.5
        // at the knot position (`mobs::leash::knot_state`). They live in
        // `others` (a remote guest's knot), in `resident_entities.knots`
        // (natural fence knots) and in `remote_knots` (a remote world's).
        let knot_box = |p: Vec3| {
            Aabb::new(
                Vec3::new(p.x - 0.1875, p.y, p.z - 0.1875),
                Vec3::new(p.x + 0.1875, p.y + 0.5, p.z + 0.1875),
            )
        };
        if self
            .others
            .iter()
            .filter(|o| o.kind == "minecraft:leash_knot")
            .any(|o| knot_box(o.position).contains(eye))
            || self
                .resident_entities
                .knots
                .iter()
                .any(|k| knot_box(knot_state(k.fence).position).contains(eye))
            || self
                .remote_knots
                .values()
                .any(|f| knot_box(knot_state(*f).position).contains(eye))
        {
            return true;
        }
        if let Some(host) = self.lan.as_ref()
            && host
                .hub
                .guests
                .iter()
                .filter(|g| {
                    Some(g.conn) != self.lan_acting
                        && host.hub.here(g)
                        && g.loaded
                        && g.body_present()
                        && !g.spectator()
                })
                .any(|g| g.bounds().contains(eye))
        {
            return true;
        }
        // During a guest turn the outer bodies (the host's saved body, guest
        // ancestors) are not in the hub list above: they live in
        // `lan_building_boxes`, which already omits the actor and players in
        // other dimensions.
        if self.lan_acting.is_some()
            && self
                .lan_building_boxes
                .boxes(self.dim, self.lan.as_ref())
                .iter()
                .any(|(lo, hi)| tuple_box((*lo, *hi)))
        {
            return true;
        }
        // `Projectile.isPickable`: the `#minecraft:redirectable_projectile`
        // types (a data pack can edit the tag) and the shulker bullet, each
        // with a pick radius of 1.
        self.creatures
            .projectiles
            .iter()
            .filter(|p| self.attackable_projectile(p))
            .any(|p| crate::game::deflect::pick_box(p).contains(eye))
    }
    /// The boat type `BoatItem.getBoat` and `PlaceBoatDispenseBehavior` make from a boat
    /// item, its wood and whether it has a chest: the one its entity data names
    /// (`TypedEntityData.getType`), None for no type or one that is no `AbstractBoat`.
    pub(super) fn boat_item_wood(&self, stack: &ItemStack) -> Option<(Arc<str>, bool)> {
        any_boat_wood(&stack.item)?;
        self.dispensed_boat_wood(stack)
    }

    /// `PlaceBoatDispenseBehavior` reads the entity type even on a non-boat item.
    pub(super) fn dispensed_boat_wood(&self, stack: &ItemStack) -> Option<(Arc<str>, bool)> {
        let kind = self.vehicle_item_type(stack)?;
        let (wood, chest) = any_boat_wood(&kind)?;
        self.boat_models
            .has(wood, chest)
            .then(|| (Arc::from(wood), chest))
    }
    /// The boat `BoatItem.use` would place for `stack` (its SUCCESS), or None when it
    /// aims at nothing (PASS), or the spot is taken or the item makes no boat (FAIL).
    pub(super) fn boat_to_place(&self, stack: &ItemStack) -> Option<Boat> {
        let (wood, chest) = self.boat_item_wood(stack)?;
        let hit = self.boat_item_hit()?;
        if self.eye_inside_pickable() {
            return None;
        }
        let mut boat = Boat::new(
            self.next_entity + 1,
            wood,
            Vec3::new(hit[0], hit[1], hit[2]),
            self.yaw,
        );
        if chest {
            boat = boat.with_chest();
        }
        let bb = boat.bounds();
        let (lo, hi) = (bb.min_position(), bb.max_position());
        let e = 1.0e-7;
        let inner = Aabb::new(
            Vec3::new(lo.x + e, lo.y + e, lo.z + e),
            Vec3::new(hi.x - e, hi.y - e, hi.z - e),
        );
        let mut scene = SceneCollisions {
            world: &self.world,
            binding: self.collision,
            subject: None,
        };
        if !scene.unobstructed(inner).unwrap_or(false) || self.boat_entity_collision(bb) {
            return None;
        }
        Some(boat)
    }
    pub(super) fn boat_hit(&self) -> Option<(usize, f64)> {
        let (eye, dir) = self.aim()?;
        let reach: f64 = self.entity_interaction_range();
        let mut best: Option<(usize, f64)> = None;
        let in_chain = self.camera_chain();
        for (i, b) in self.boats.iter().enumerate() {
            if in_chain(b.id) {
                continue;
            }
            let bb = self.client_boat_bounds(b);
            let (lo, hi) = (bb.min_position(), bb.max_position());
            let (lo, hi) = ([lo.x, lo.y, lo.z], [hi.x, hi.y, hi.z]);
            let (mut t0, mut t1) = (0.0f64, reach);
            let mut hit = true;
            for a in 0..3 {
                if dir[a].abs() < 1e-9 {
                    hit &= eye[a] >= lo[a] && eye[a] <= hi[a];
                    continue;
                }
                let (mut ta, mut tb) = ((lo[a] - eye[a]) / dir[a], (hi[a] - eye[a]) / dir[a]);
                if ta > tb {
                    std::mem::swap(&mut ta, &mut tb);
                }
                t0 = t0.max(ta);
                t1 = t1.min(tb);
            }
            if hit && t0 <= t1 && best.is_none_or(|b| t0 < b.1) {
                best = Some((i, t0));
            }
        }
        best
    }
    /// `AbstractBoat.interact`: board the boat under the crosshair, or the one
    /// a guest's interact packet named.
    pub(super) fn interact_boat(&mut self, target: Option<InteractTarget>) -> bool {
        let Some((i, d)) = (match target {
            Some(t) => Self::named_entity(&self.boats, t.id, |b| b.id).map(|i| (i, 0.0)),
            None => self.boat_hit(),
        }) else {
            return false;
        };
        let sneaking = self.keys.held(Action::Sneak);
        // Only a client's own pick is stopped by a block: the range check passed.
        if target.is_none() && !self.before_block(d) {
            return false;
        }
        let id = self.boats[i].id;
        let boat = super::commands::Target::Boat(id);
        let held = self.held().cloned();
        // AbstractBoat.interact starts with Entity.interact: the lead.
        if let Some(leash) = self.interact_boat_leash(i) {
            let used = held.filter(|_| leash == LeashInteraction::WithItem);
            self.entity_took_click(boat, used.as_ref());
            self.swing_arm();
            return true;
        }
        // ChestBoat.interact: sneaking (or a full seat) opens the chest. A
        // player in another vehicle boards instead (`Entity.startRiding`
        // leaves the old one first).
        if self.boats[i].chest && (sneaking || !self.boat_has_room(i)) {
            self.open_chest_boat_container(i);
            self.entity_took_click(boat, held.as_ref());
            self.swing_arm();
            return true;
        }
        if sneaking || self.boats[i].out_of_control >= 60.0 || !self.boat_has_room(i) {
            return false;
        }
        if self.start_riding_target(super::commands::Target::Player, boat, false) {
            self.entity_took_click(boat, held.as_ref());
        }
        true
    }
    /// Secondary use and the inventory key while riding request the same chest menu.
    pub(super) fn open_chest_boat_container(&mut self, i: usize) {
        self.open_vehicle_container(self.boats[i].id);
    }
    /// `AbstractChestBoat.openCustomInventoryScreen`: route the rider's inventory
    /// key to vehicle admission. The key is handled even if the menu is refused.
    pub(super) fn open_ridden_chest_boat(&mut self) -> bool {
        let Some(id) = self.riding else {
            return false;
        };
        let Some(i) = self.boats.iter().position(|b| b.id == id) else {
            return false;
        };
        if !self.boats[i].chest {
            return false;
        }
        self.open_chest_boat_container(i);
        true
    }
    /// Whether the player rides a chest boat: `HasCustomInventoryScreen`, so
    /// the inventory key sends `ServerboundPlayerCommandPacket.Action.OPEN_INVENTORY`
    /// (`ServerGamePacketListenerImpl.handlePlayerCommand` opens its screen).
    pub(super) fn riding_chest_boat(&self) -> bool {
        self.riding
            .and_then(|id| self.boats.iter().find(|b| b.id == id))
            .is_some_and(|b| b.chest)
    }
    /// `VehicleEntity.hurtServer` from the player's attack.
    pub(super) fn attack_boat(&mut self) -> bool {
        let Some((i, d)) = self.boat_hit() else {
            return false;
        };
        if !self.before_block(d) || self.mob_hit().is_some_and(|m| m.1 < d) {
            return false;
        }
        self.strike_boat(i);
        self.swing_arm();
        true
    }
    /// The accepted boat target, shared by aimed attacks and headless parity.
    pub(super) fn strike_boat(&mut self, i: usize) {
        let area = self.boats[i].bounds();
        // Player.attack's full damage against the boat's entity type.
        let (kind, id) = (self.boats[i].entity_type(), self.boats[i].id as i32);
        let ((damage, scale, _, magic), admitted) =
            self.melee_damage_with_admission(&kind, false, Some(id as u32));
        if !admitted {
            // Player.attack: no base or enchantment damage, so no hurt, no
            // sounds and no sweep; `onAttack` still resets the charge.
            self.attack_ticks = 0;
            return;
        }
        let sweep = self.sweep_before_hit(&kind, false);
        let chest = self.boats[i].chest;
        let victim = self.boats[i].position;
        let attacker = self.own_entity_id();
        let source = horizon_client::health::HurtSource {
            damage_type: "minecraft:player_attack",
            causing: attacker,
            direct: attacker,
            position: None,
        };
        let vanilla =
            self.saved_refuses_damage(id as u32, "minecraft:player_attack", self.creative);
        let invulnerable = crate::game::entity::damage_level_of!(self, scoped)
            .invulnerability_check(
                horizon_client::health::Hurting::Entity(id, &kind, source),
                vanilla,
            );
        let hurt = if invulnerable {
            None
        } else {
            self.hurt_boat_result(
                i,
                damage,
                self.creative,
                Some(crate::game::commands::Target::Player),
            )
        };
        // AbstractChestBoat.destroy -> ContainerEntity.chestVehicleDestroyed:
        // with entity_drops on, a player whose hit breaks a chest boat (not a
        // creative discard) angers the piglins that see it.
        if chest
            && hurt == Some(true)
            && !self.creative
            && self
                .ui
                .rules
                .bool_at(horizon_client::gamerules::vanilla::ENTITY_DROPS)
        {
            self.anger_piglins(true);
        }
        self.vehicle_attack_sounds(area, sweep, magic.then_some(id));
        if damage > 0.0
            && let Some(destroyed) = hurt
        {
            self.set_player_hurt_target(None);
            let (knockback, _) =
                self.extra_knockback(&kind, Some([victim.x, victim.y, victim.z]), scale);
            if knockback > 0.0 {
                // Player.causeExtraKnockback uses Entity.push for a boat,
                // not LivingEntity.knockback (no resistance or velocity halving).
                if !destroyed {
                    let (x, z) = self.extra_knockback_direction();
                    self.boats
                        .update(i, |b| b.velocity.x += f64::from(-(x as f32) * knockback));
                    self.boats.update(i, |b| b.velocity.y += 0.1);
                    self.boats
                        .update(i, |b| b.velocity.z += f64::from(-(z as f32) * knockback));
                }
                self.special_attack_slowdown(knockback);
            }
            self.special_attack_exhaustion();
        }
        // Player.onAttack: the hit starts the attack strength again.
        self.attack_ticks = 0;
    }
    /// `VehicleEntity.hurtServer`: wobble, post the damage event, add the
    /// damage and break past 40 (`creative`: a creative player's hit discards
    /// it straight away).
    /// `AbstractChestBoat.remove` drops the chest contents for every removal
    /// reason that destroys the boat (DISCARDED included), while the boat item
    /// itself only drops on the death path (`VehicleEntity.destroy`), not when
    /// a creative hit discards it. True when the boat was removed.
    pub(super) fn hurt_boat(&mut self, i: usize, damage: f32, creative: bool) -> bool {
        self.hurt_boat_by(i, damage, creative, None)
    }
    /// Whether a spectator must be refused this boat's menu.
    pub(super) fn boat_loot_pending(&self, id: u32) -> bool {
        (self.persist.raw.get(&id))
            .is_some_and(|tag| horizon_client::save::PendingContainerLoot::from_tag(tag).is_some())
    }

    /// `AbstractChestBoat.unpackLootTable`: forward the boat and optional opener
    /// to the shared loot roll.
    pub(super) fn unpack_boat_loot(&mut self, i: usize, player: bool) {
        let player = player.then(|| self.breaking_player()).flatten();
        self.unpack_loot(
            super::container_loot::LootTarget::Boat(self.boats[i].id),
            player,
        );
    }

    /// Edits the slots of chest boat `id` (the open menu's copy while one shows
    /// it), as `edit_cart_slots` does a cart's: `ContainerEntity`'s slot access
    /// unpacks the loot table first.
    pub(super) fn edit_chest_boat_slots<R>(
        &mut self,
        id: u32,
        edit: impl FnOnce(&mut [Option<ItemStack>]) -> R,
    ) -> Option<R> {
        let i = self.boats.iter().position(|b| b.id == id && b.chest)?;
        self.unpack_boat_loot(i, false);
        self.edit_entity_slots(id, |slots, _| edit(slots))
    }

    /// `VehicleEntity.destroy(level, dropItem)`: the boat's item, carrying
    /// the vehicle's `CustomName` as `DataComponents.CUSTOM_NAME`, like
    /// the minecart's `cart_drop`.
    fn boat_drop(&self, id: u32, item: &str) -> ItemStack {
        let mut stack = ItemStack::new(item, 1);
        if let Some(name) = self.persist_raw(id).and_then(|raw| raw.get("CustomName")) {
            let text = horizon_client::entity_nbt::name_text(name);
            stack.data_mut().custom_name =
                Some(horizon_client::scoreboard::component_tag(&text.component()));
        }
        stack
    }

    pub(super) fn hurt_boat_result(
        &mut self,
        i: usize,
        mut damage: f32,
        creative: bool,
        by: Option<super::commands::Target>,
    ) -> Option<bool> {
        let id = self.boats[i].id;
        if self
            .persist
            .destroying_vehicles
            .contains(&super::commands::Target::Boat(id))
        {
            return Some(true);
        }
        let mut cancel = false;
        self.native_vehicle_damage("boat", &mut damage, &mut cancel);
        if cancel {
            return None;
        }
        let Some(i) = self.boats.iter().position(|b| {
            b.id == id
                && !self
                    .persist
                    .removals
                    .contains(&crate::game::commands::Target::Boat(id))
        }) else {
            return Some(true);
        };
        let (destroyed, at) = self.boats.update(i, |b| {
            b.hurt_dir = -b.hurt_dir;
            b.hurt_time = 10;
            b.damage += damage * 10.0;
            (
                creative || b.damage > 40.0,
                [b.position.x, b.position.y, b.position.z],
            )
        });
        self.vehicle_damage_event(at, by);
        if destroyed {
            self.native_vehicle_destroy("boat", at);
            if !self.boats.iter().any(|b| {
                b.id == id
                    && !self
                        .persist
                        .removals
                        .contains(&crate::game::commands::Target::Boat(id))
            }) {
                return Some(true);
            }
            if self
                .with_destroying_vehicle(super::commands::Target::Boat(id), |game| {
                    if let Some(i) = game.boats.iter().position(|boat| boat.id == id) {
                        game.eject_boat_mobs(i, true);
                    }
                })
                .is_none()
            {
                return Some(true);
            }
            let Some(i) = self.boats.iter().position(|b| {
                b.id == id
                    && !self
                        .persist
                        .removals
                        .contains(&crate::game::commands::Target::Boat(id))
            }) else {
                return Some(true);
            };
            self.release_vehicle_container(id);
            self.unpack_boat_loot(i, false);
            let b = self.boats.remove(i);
            // `AbstractChestBoat.remove` spills the chest through
            // `Containers.dropContents` for every destroying removal reason
            // (the kill below, and a creative hit's discard); 26.4 gates that
            // spill on the entity_drops gamerule (inside
            // drop_vehicle_contents). A plain boat has no slots.
            self.drop_vehicle_contents(at, &b.items);
            // AbstractBoat.remove, after that: a destroyed boat drops its lead.
            self.boat_removed(&b);
            // `VehicleEntity.destroy(level, dropItem)`: `kill` (the boat's own
            // ENTITY_DIE after that removal), then the boat item on the death
            // path only, and only with `entity_drops` on, by `spawnAtLocation`
            // (an ItemEntity's own random motion).
            if !creative {
                self.entity_killed_event(at, false);
            }
            // `VehicleEntity.destroy(level, dropItem)` drops the boat item on
            // the death path only, and only with `entity_drops` on.
            if !creative
                && self
                    .ui
                    .rules
                    .bool_at(horizon_client::gamerules::vanilla::ENTITY_DROPS)
            {
                let item = b.entity_type();
                self.spawn_item_own(self.boat_drop(id, item.as_str()), at, 10);
                // AbstractChestBoat.destroy: `chestVehicleDestroyed` drops the
                // emptied chest again, which only draws each slot's spot.
                if b.chest {
                    let empty = vec![None; b.items.len()];
                    self.drop_vehicle_contents(at, &empty);
                }
            }
            self.retain_removed_vehicle(id, super::persist::RemovedVehicle::Boat(b));
        }
        Some(destroyed)
    }
    /// AbstractBoatRenderer.
    pub(super) fn boat_geometry<'a>(
        &'a self,
        camera: glam::DVec3,
        alpha: f64,
        sprite: &'a mut String,
    ) -> impl FnMut(&Boat, &mut Vec<Vertex>) + 'a {
        let a = alpha as f32;
        let range = super::entity_culling::default_range(
            glam::DVec3::new(WIDTH, HEIGHT, WIDTH),
            self.view_scale(),
        );
        let mut poses = Poses::pooled();
        let mut patch_poses = Option::<horizon_client::mobs::anim::PooledPoses>::None;
        move |b, out| {
            // LevelExtractor: the camera entity is not drawn from its own eyes.
            if self.hides_as_camera(b.id) {
                return;
            }
            // EntityRenderer.shouldRender.
            let (previous, position) = (at(b.previous), at(b.position));
            let Some(sight) = self.standing_entity_sight(
                camera, previous, position, alpha, WIDTH, HEIGHT, range, 0.0,
            ) else {
                return;
            };
            let culling = self.sighted_decision(sight, || self.entity_cull_decision(b, alpha));
            if culling.hides_entity() {
                return;
            }
            let l = self.world.light(
                b.position.x.floor() as i32,
                (b.position.y + 0.3).floor() as i32,
                b.position.z.floor() as i32,
            );
            let packed = (u32::from(l >> 4) * 16) | ((u32::from(l & 15) * 16) << 8);
            self.mark_motion(out.len(), Self::MOTION_OBJECT | u64::from(b.id));
            let outline = self.drawn_outline(b.id, false, || b.entity_type());
            if !self.mod_entity_pre(camera, out, || {
                sprite.clear();
                b.write_entity_type(sprite);
                super::native_thing_draw::Thing::new(b.id, sprite, a, previous, position)
                    .turned(Some([b.previous_yaw, b.previous_pitch]), [b.yaw, b.pitch])
                    .aged(b.tick_count as f32)
                    .lit(packed)
                    .culled(culling)
                    .outlined(outline)
            }) {
                return;
            }
            let entity_start = out.len();
            let models = if b.chest {
                &self.boat_models.chest_models
            } else {
                &self.boat_models.models
            };
            let Some(model) = models.get(&*b.wood) else {
                return;
            };
            sprite.clear();
            sprite.push_str(if b.chest {
                "entity/chest_boat/"
            } else {
                "entity/boat/"
            });
            sprite.push_str(&b.wood);
            let Some(uv) = self
                .gui
                .atlas
                .sprites
                .get(sprite.as_str())
                .map(|r| [r.u0, r.v0, r.u1, r.v1])
            else {
                return;
            };
            sprite.clear();
            b.write_entity_type(sprite);
            self.mark_entity(entity_start, sprite);
            let p = glam::DVec3::new(
                b.previous.x + (b.position.x - b.previous.x) * alpha,
                b.previous.y + (b.position.y - b.previous.y) * alpha,
                b.previous.z + (b.position.z - b.previous.z) * alpha,
            ) - camera;
            let yaw = b.previous_yaw + (b.yaw - b.previous_yaw) * a;
            let hurt = b.hurt_time as f32 - a;
            let damage = (b.damage - a).max(0.0);
            let mut base =
                glam::Mat4::from_translation(p.as_vec3() + glam::Vec3::new(0.0, 0.375, 0.0))
                    * glam::Mat4::from_rotation_y((180.0 - yaw).to_radians());
            if hurt > 0.0 {
                base *= glam::Mat4::from_rotation_x(
                    (hurt.sin() * hurt * damage / 10.0 * b.hurt_dir as f32).to_radians(),
                );
            }
            // AbstractBoatRenderer.extractRenderState: bubbleAngle.
            let wobble = b.bubble_angle(a);
            // AbstractBoatRenderer.submit: a boat above water wobbles in a
            // bubble column, about the axis (1, 0, 1).
            if !b.under_water() && wobble.abs() >= 1.0e-5 {
                base *= glam::Mat4::from_axis_angle(
                    glam::Vec3::new(1.0, 0.0, 1.0).normalize(),
                    wobble * (std::f64::consts::PI / 180.0) as f32,
                );
            }
            base *= glam::Mat4::from_scale(glam::Vec3::new(-1.0, -1.0, 1.0))
                * glam::Mat4::from_rotation_y(90f32.to_radians());
            poses.reset(model);
            // AbstractBoatModel.animatePaddle
            for (side, name) in [(0usize, "left_paddle"), (1, "right_paddle")] {
                if !poses.has(name) {
                    continue;
                }
                let t = b.rowing_time(side, a);
                let lerp = |f: f32, lo: f32, hi: f32| lo + f.clamp(0.0, 1.0) * (hi - lo);
                let pose = poses.get(name);
                pose[3] = lerp(((-t).sin() + 1.0) / 2.0, -PI / 3.0, -PI / 12.0);
                pose[4] = lerp(((-t + 1.0).sin() + 1.0) / 2.0, -PI / 4.0, PI / 4.0);
                if side == 1 {
                    pose[4] = PI - pose[4];
                }
            }
            horizon_client::mobs::render::draw(
                model,
                base,
                &poses,
                uv,
                0xFFFF_FFFF,
                packed,
                0,
                out,
            );
            // Only the hull and paddles: the water mask after them has no outline.
            if let Some(rgb) = outline
                && !culling.rays_only()
            {
                self.mark_outline(&out[entity_start..], rgb);
            }
            // BoatRenderer.submitTypeAdditions: the water patch hides the water
            // inside the hull unless the boat is under water (RaftRenderer has none).
            if let Some(patch) = self.boat_models.water_patch.as_ref()
                && &*b.wood != "bamboo"
                && !matches!(b.status, Status::UnderWater | Status::UnderFlowingWater)
            {
                // Depth only, so its texture is never seen; one texel of the white sprite, the
                // same at every corner (no derivatives, so the base level at any distance), keeps
                // a shader pack's alpha test from throwing the patch away.
                let white = (self.gui.atlas.sprites.get("horizon/white")).map_or(uv, |r| {
                    let (u, v) = ((r.u0 + r.u1) / 2.0, (r.v0 + r.v1) / 2.0);
                    [u, v, u, v]
                });
                let pp = patch_poses.get_or_insert_with(|| {
                    let mut p = Poses::pooled();
                    p.reset(patch);
                    p
                });
                horizon_client::mobs::render::draw(
                    patch,
                    base,
                    pp,
                    white,
                    0xFFFF_FFFF,
                    packed,
                    horizon_client::gfx::WATER_MASK_OVERLAY,
                    out,
                );
            }
            self.finish_lit_entity(culling, b, out, entity_start);
            self.lit_entity(entity_start..out.len());
        }
    }
}

#[cfg(test)]
mod cobweb_tests;
#[cfg(test)]
mod drop_tests;
#[cfg(test)]
mod slime_tests;
#[cfg(test)]
mod small_move_tests;
#[cfg(test)]
mod tests;
