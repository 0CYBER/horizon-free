//! `LivingEntity` movement for mobs: `aiStep` input decay and jumping,
//! `travel` in air, water and lava (friction-scaled acceleration, gravity,
//! fluid slowdown and falling adjustment), fluid immersion heights, fall
//! damage, fire and the walk animation.
use super::{Mob, MobEvent, MobWorld, Species};
use crate::block_contact::{FallBreak, FallCell};
use crate::entity_rules::EntityRules;
use crate::health::DamageLevel;
use crate::{blocks::Fluid, collisions::SceneCollisions};
use horizon_core::jmath::Floor;
use horizon_core::{
    geometry::{Aabb, Vec3, trig},
    position::BlockPos,
    random::RandomSource,
};
use horizon_world::attributes::entity::Catalog;
use horizon_world::native_load_context::{LoopContext, LoopSide};
use horizon_world::{
    block_landing::{LandingDamage, LandingEntityKind},
    entity_fluid::{CurrentAccumulator, CurrentTarget},
    entity_move::{MovementRecord, MoverType},
    fluid::{FluidKind, FluidState},
    fluid_flow::FluidFlowWorld,
    move_gate::MoveGate,
    movement_restitution::{RestitutionInput, RestitutionWorld, restitute_movement},
    registry::BlockStateId,
};
use std::sync::Arc;
#[path = "climbing.rs"]
mod climbing;

/// `DeathProtection.TOTEM_EFFECTS`: clear, then regeneration II, absorption II
/// and fire resistance.
pub(super) fn totem_death_effects() -> Vec<crate::items::ConsumeEffect> {
    use crate::items::{ConsumeEffect, ConsumeEffectSpec};
    let spec = |id: &str, duration, amplifier| ConsumeEffectSpec {
        id: id.to_owned(),
        duration,
        amplifier,
        ambient: false,
        show_particles: true,
        show_icon: true,
    };
    vec![
        ConsumeEffect::ClearAllEffects,
        ConsumeEffect::ApplyEffects {
            effects: vec![
                spec("minecraft:regeneration", 900, 1),
                spec("minecraft:absorption", 100, 1),
                spec("minecraft:fire_resistance", 800, 0),
            ],
            probability: 1.0,
        },
    ]
}

/// How many block particles a landing throws up
/// (`(int)(min(0.2F + power / 15, 2.5) * 150)`), none when the fall is within
/// `safe_fall_distance` (`power = max(floor(fall + 1.0E-6 - safe), 0)`).
fn landing_dust_count(fall_distance: f64, safe_fall_distance: f64) -> Option<i32> {
    let power = f64::from(((fall_distance + 1.0e-6 - safe_fall_distance).floor_i32()).max(0));
    (power > 0.0).then(|| (150.0 * (f64::from(0.2_f32) + power / 15.0).min(2.5)) as i32)
}
/// Where the dust starts: at the mob, or, when its own block is not the one it
/// landed on (`landing`), on that block's face toward the mob.
fn landing_dust_at(position: Vec3, landing: [i32; 3]) -> Vec3 {
    if landing[0] == position.x.floor_i32() && landing[2] == position.z.floor_i32() {
        return position;
    }
    let dx = position.x - f64::from(landing[0]) - 0.5;
    let dz = position.z - f64::from(landing[2]) - 0.5;
    let scale = dx.abs().max(dz.abs());
    Vec3::new(
        f64::from(landing[0]) + 0.5 + dx / scale * 0.5,
        position.y,
        f64::from(landing[2]) + 0.5 + dz / scale * 0.5,
    )
}

/// `Entity.moveDist`, `flyDist`, `nextStep`, `Parrot.nextFlap` and the
/// amethyst step chime's swell.
#[derive(Clone, Copy, Debug)]
pub struct Steps {
    pub move_dist: f32,
    pub fly_dist: f32,
    pub next_step: f32,
    pub next_flap: f32,
    /// `AbstractHorse.gallopSoundCounter`.
    pub gallop: i32,
    /// `Entity.crystalSoundIntensity`: the chime swells by 0.07 a step, up to 1.
    pub crystal_sound_intensity: f32,
    /// `Entity.lastCrystalSoundPlayTick`: the tick the last chime rang on.
    pub last_crystal_sound_play_tick: i32,
}
impl Default for Steps {
    fn default() -> Self {
        Self {
            move_dist: 0.0,
            fly_dist: 0.0,
            next_step: 1.0,
            next_flap: 1.0,
            gallop: 0,
            crystal_sound_intensity: 0.0,
            last_crystal_sound_play_tick: 0,
        }
    }
}
#[derive(Clone, Copy, Debug, Default)]
pub struct Fluids {
    /// The boat whose fluid interaction box last seated this passenger.
    pub boat: Option<(u32, crate::motion::RiddenBoat)>,
    pub water: f64,
    pub lava: f64,
    pub in_water: bool,
    pub in_lava: bool,
    pub eye_in_water: bool,
    pub eye_in_lava: bool,
    /// `EntityFluidInteraction.Tracker.touchedWhileMoving` for water: a move since the last
    /// `update_fluids` passed through some, however shallow.
    pub touched_water: bool,
}
impl Fluids {
    /// No water or lava in the box, and no boat interaction: the dry state
    /// `update_fluids` leaves with no current, splash or fall reset to repeat.
    fn is_dry(&self) -> bool {
        self.boat.is_none()
            && !self.in_water
            && !self.in_lava
            && !self.eye_in_water
            && !self.eye_in_lava
            && self.water.to_bits() == 0
            && self.lava.to_bits() == 0
    }
}
/// The deflated box can change inside a cell, notably when a mod makes
/// an entity thinner than twice the deflation. Fluid surfaces are compared
/// with its exact lower bound.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FluidMeasureStamp {
    lo_bits: [u64; 3],
    hi_bits: [u64; 3],
    bottom_bits: u64,
    eye_y_bits: u64,
    world_revision: u64,
    chunks_revision: u64,
    mod_effect_ticks: u64,
}
/// `FluidFlowWorld` over the mob's scene: the neighbours a flow vector reads.
struct FlowScene<'a, 'w>(&'a MobWorld<'w>);
impl FluidFlowWorld for FlowScene<'_, '_> {
    type Error = std::convert::Infallible;
    type Block = BlockStateId;
    fn fluid(&mut self, p: BlockPos) -> Result<FluidState, Self::Error> {
        Ok(self.0.fluid_tables.fluid(self.0.world.block(p.x, p.y, p.z)))
    }
    fn block(&mut self, p: BlockPos) -> Result<BlockStateId, Self::Error> {
        Ok(self.0.world.block(p.x, p.y, p.z))
    }
    fn blocks_fluid_flow(&self, s: BlockStateId) -> bool {
        self.0.fluid_tables.blocks_flow(s)
    }
    fn is_ice_class(&self, s: BlockStateId) -> bool {
        self.0.fluid_tables.ice(s)
    }
    fn is_face_sturdy(
        &mut self,
        s: BlockStateId,
        _: BlockPos,
        d: horizon_core::geometry::Direction,
    ) -> Result<bool, Self::Error> {
        Ok(self.0.fluid_tables.sturdy(s, d))
    }
}
/// The mob's velocity, for `CurrentTarget::add_delta_movement`.
struct Pushed<'a>(&'a mut Vec3);
impl CurrentTarget for Pushed<'_> {
    type Error = std::convert::Infallible;
    fn is_player_class(&self) -> bool {
        false
    }
    fn velocity(&mut self) -> Result<Vec3, Self::Error> {
        Ok(*self.0)
    }
    fn add_delta_movement(&mut self, delta: Vec3) -> Result<(), Self::Error> {
        let sum = Vec3::new(self.0.x + delta.x, self.0.y + delta.y, self.0.z + delta.z);
        if delta.is_finite() && sum.is_finite() {
            *self.0 = sum;
        }
        Ok(())
    }
}
/// Dimensions as `EntityDimensions` holds them: the floats `Mob::dims` widened, back.
pub fn dims_array((w, h, e): (f64, f64, f64)) -> [f32; 3] {
    [w as f32, h as f32, e as f32]
}
pub fn wrap(a: f32) -> f32 {
    let mut a = a % 360.0;
    if a >= 180.0 {
        a -= 360.0;
    }
    if a < -180.0 {
        a += 360.0;
    }
    a
}
impl MobWorld<'_> {
    /// Entity.updateFluidHeightAndDoFluidPushing's currents over the deflated
    /// box: the flow of every water and lava block it touches, summed (a thin
    /// fluid layer scales its flow down), as (water, lava).
    fn fluid_currents(&self, bounds: Aabb) -> (CurrentAccumulator, CurrentAccumulator) {
        let base_y = bounds.min_position().y;
        let b = bounds.deflate(Vec3::new(0.001, 0.001, 0.001));
        let (lo, hi) = (b.min_position(), b.max_position());
        let mut scene = FlowScene(self);
        let (mut water, mut lava) = (CurrentAccumulator::default(), CurrentAccumulator::default());
        for x in lo.x.floor_i32()..=(hi.x.ceil() as i32 - 1) {
            for y in lo.y.floor_i32()..=(hi.y.ceil() as i32 - 1) {
                for z in lo.z.floor_i32()..=(hi.z.ceil() as i32 - 1) {
                    let p = BlockPos::new(x, y, z);
                    let state = self.fluid_tables.fluid(self.world.block(x, y, z));
                    let current = match state.kind() {
                        // A mod's fluid is in neither tag, so it pushes no entity.
                        FluidKind::Empty | FluidKind::Mod(_) | FluidKind::ModFlowing(_) => continue,
                        FluidKind::Water | FluidKind::FlowingWater => &mut water,
                        FluidKind::Lava | FluidKind::FlowingLava => &mut lava,
                    };
                    let surface = f64::from(y) + self.fluid_height(x, y, z).1;
                    if surface < lo.y {
                        continue;
                    }
                    current.height = current.height.max(surface - base_y);
                    let mut flow =
                        crate::motion::pushing_flow(self.loop_context, &mut scene, state, p)
                            .unwrap_or(Vec3::ZERO);
                    if current.height < 0.4 {
                        flow = flow.scale(current.height);
                    }
                    current.accumulate(flow);
                }
            }
        }
        (water, lava)
    }
    /// `Entity.updateFluidInteraction`'s pushes for an entity fluids push
    /// (`isPushedByFluid`) with the box `bounds`: its `velocity` after the
    /// water's and the lava's currents (`EntityFluidInteraction.applyCurrentTo`).
    pub fn pushed_by_currents(&self, bounds: Aabb, velocity: Vec3) -> Vec3 {
        let (water, lava) = self.fluid_currents(bounds);
        self.apply_fluid_currents(&water, &lava, velocity)
    }
    /// `EntityFluidInteraction.applyCurrentTo` for the currents a scan
    /// accumulated: the water's and the lava's pushes on `velocity`.
    fn apply_fluid_currents(
        &self,
        water: &CurrentAccumulator,
        lava: &CurrentAccumulator,
        mut velocity: Vec3,
    ) -> Vec3 {
        let lava_scale = if self.dimension_type.fast_lava {
            0.007
        } else {
            0.0023333333333333335
        };
        let mut total = water
            .impulse(false, 0.014)
            .add_vector(lava.impulse(false, lava_scale));
        let summed = (velocity.x + total.x, velocity.z + total.z);
        if summed.0 * summed.0 + summed.1 * summed.1 < 9.0e-6
            && total.length() > f64::from(1.0e-5f32)
            && total.length() < 0.0045000000000000005
        {
            total = total.normalize().scale(0.0045000000000000005);
        }
        let _ = Pushed(&mut velocity).add_delta_movement(total);
        velocity
    }
    /// `BlockState.getCollisionShape(level, pos)` (the empty collision
    /// context) as boxes in the world.
    pub fn block_collision_boxes(&self, x: i32, y: i32, z: i32) -> Vec<Aabb> {
        let offset = Vec3::new(f64::from(x), f64::from(y), f64::from(z));
        self.block_shape(x, y, z)
            .map(|shape| shape.boxes().iter().map(|b| b.move_by(offset)).collect())
            .unwrap_or_default()
    }
    /// Whether the block's collision shape (empty context) has a box meeting `area`.
    fn block_collides_with(&self, state: BlockStateId, x: i32, y: i32, z: i32, area: Aabb) -> bool {
        let offset = Vec3::new(f64::from(x), f64::from(y), f64::from(z));
        self.block_shape_at(state, x, y, z).is_some_and(|shape| {
            shape
                .boxes()
                .iter()
                .any(|b| b.move_by(offset).intersects(area))
        })
    }
    fn block_shape(&self, x: i32, y: i32, z: i32) -> Option<horizon_core::geometry::VoxelShape> {
        let state = self.world.block(x, y, z);
        self.block_shape_at(state, x, y, z)
    }
    fn block_shape_at(
        &self,
        state: BlockStateId,
        x: i32,
        y: i32,
        z: i32,
    ) -> Option<horizon_core::geometry::VoxelShape> {
        let mut scene = SceneCollisions {
            world: self.world,
            binding: self.collision,
            subject: None,
        };
        let at = horizon_core::position::BlockPos::new(x, y, z);
        let context = horizon_world::collision_context::CollisionContext::empty(false);
        self.collision
            .collision_shape_with_context(&mut scene, state, at, &context)
            .ok()
    }
    /// `Level.findSupportingBlock`: of the blocks whose collision shape
    /// meets `area`, the one whose centre is nearest `from` (ties: the
    /// greatest by `Vec3i.compareTo`, y then z then x).
    ///
    /// Like `BlockCollisions`' cursor, a block whose shape stays inside its
    /// own cell (not `hasLargeCollisionShape`, not a moving piston) is only
    /// shaped when that cell meets `area`: elsewhere it cannot. The pick is
    /// a total order, so the column-by-column visit finds the same block.
    pub fn supporting_block(&self, area: Aabb, from: Vec3) -> Option<[i32; 3]> {
        use horizon_core::geometry::Axis;
        let range = |axis| {
            (area.min(axis) - 1.0e-7).floor_i32() - 1..=(area.max(axis) + 1.0e-7).floor_i32() + 1
        };
        // Aabb.intersects of the unit cell at `c` along one axis.
        let meets = |axis, c: i32| {
            let c = f64::from(c);
            c < area.max(axis) && c + 1.0 > area.min(axis)
        };
        // On a whole block height, the two nearest centres in the mob's column are
        // tied. The upper cell can't win if its shape stays above the feet. Stay
        // clear of column boundaries (including rounded ties), and check the actual
        // area since a movement retry tests the old footprint from the new position.
        let p = BlockPos::containing(from);
        if from.y == f64::from(p.y)
            && area.max(Axis::Y) == from.y
            && (from.x - (f64::from(p.x) + 0.5)).abs() < 0.5 - 1.0e-7
            && (from.z - (f64::from(p.z) + 0.5)).abs() < 0.5 - 1.0e-7
            && meets(Axis::X, p.x)
            && meets(Axis::Z, p.z)
            && let Some(y) = p.y.checked_sub(1)
            && meets(Axis::Y, y)
            && let Some(chunk) = self.world.chunks.get_chunk(p.x >> 4, p.z >> 4)
            && self
                .collision
                .is_full_cube(chunk.block(p.x & 15, y, p.z & 15))
            && !self
                .collision
                .reaches_out(chunk.block(p.x & 15, p.y, p.z & 15))
        {
            return Some([p.x, y, p.z]);
        }
        // Where no section of the cursor holds a block reaching out of its
        // cell, only the cells meeting `area` can hold the support.
        let (rx, ry, rz) = (range(Axis::X), range(Axis::Y), range(Axis::Z));
        let outer = self.world.may_hold(
            [*rx.start(), *ry.start(), *rz.start()],
            [*rx.end(), *ry.end(), *rz.end()],
            |s| self.collision.reaches_out(s),
        );
        // Without such a block, the cursor is just the cells meeting `area`.
        let meeting = |axis, r: std::ops::RangeInclusive<i32>| {
            if outer {
                return r;
            }
            let lo = r.clone().find(|&c| meets(axis, c));
            let hi = r.rev().find(|&c| meets(axis, c));
            match (lo, hi) {
                (Some(lo), Some(hi)) => lo..=hi,
                _ => std::ops::RangeInclusive::new(1, 0),
            }
        };
        let (rx, ry, rz) = (
            meeting(Axis::X, rx),
            meeting(Axis::Y, ry),
            meeting(Axis::Z, rz),
        );
        let mut best: Option<(f64, [i32; 3])> = None;
        for x in rx {
            for z in rz.clone() {
                let column = meets(Axis::X, x) && meets(Axis::Z, z);
                let Some(chunk) = self.world.chunks.get(&(x >> 4, z >> 4)) else {
                    continue;
                };
                for y in ry.clone() {
                    let state = chunk.block(x & 15, y, z & 15);
                    let Ok(block) = self.collision.collision_block(state) else {
                        continue;
                    };
                    let inside = column && meets(Axis::Y, y);
                    if block.empty_shape
                        || !(block.large_collision_shape || block.moving_piston || inside)
                    {
                        continue;
                    }
                    // A unit cube in a cell meeting `area` meets it.
                    if !(inside && self.collision.is_full_cube(state)
                        || self.block_collides_with(state, x, y, z, area))
                    {
                        continue;
                    }
                    let d = (f64::from(x) + 0.5 - from.x).powi(2)
                        + (f64::from(y) + 0.5 - from.y).powi(2)
                        + (f64::from(z) + 0.5 - from.z).powi(2);
                    let greater = |b: [i32; 3]| (y, z, x) > (b[1], b[2], b[0]);
                    if best.is_none_or(|(bd, b)| d < bd || d == bd && greater(b)) {
                        best = Some((d, [x, y, z]));
                    }
                }
            }
        }
        best.map(|(_, p)| p)
    }
    pub fn no_collision(&self, b: Aabb) -> bool {
        let mut scene = SceneCollisions {
            world: self.world,
            binding: self.collision,
            subject: None,
        };
        scene.unobstructed(b).unwrap_or(false)
    }
    /// `LevelReader.containsAnyLiquid`: the blocks from the box's minimum
    /// corner to the block holding its maximum corner.
    pub fn contains_any_liquid(&self, b: Aabb) -> bool {
        let (lo, hi) = (b.min_position(), b.max_position());
        let (x0, y0, z0) = (lo.x.floor_i32(), lo.y.floor_i32(), lo.z.floor_i32());
        let (x1, y1, z1) = (hi.x.floor_i32(), hi.y.floor_i32(), hi.z.floor_i32());
        (x0..=x1).any(|x| {
            (y0..=y1).any(|y| {
                (z0..=z1).any(|z| self.facts.get(self.world.block(x, y, z)).fluid != Fluid::None)
            })
        })
    }
}
impl Mob {
    /// `Entity.refreshDimensions` after growing from `old_w` by `old_h`: past
    /// its first tick, a small mob whose box grew is moved to a free spot
    /// ([`fudge_position_after_size_change`](Self::fudge_position_after_size_change)).
    pub fn refresh_dimensions_after(&mut self, w: &MobWorld, old_w: f64, old_h: f64) {
        let (new_w, new_h, _) = self.dims();
        let small = new_w <= 4.0 && new_h <= 4.0;
        if self.age == 0 || self.no_physics() || !small || !(new_w > old_w || new_h > old_h) {
            return;
        }
        self.fudge_position_after_size_change(w, old_w, old_h);
    }
    /// `Entity.fudgePositionAfterSizeChange` from an `old_w` by `old_h` box:
    /// moves the mob to the free spot nearest its old centre where its box
    /// fits (`findFreePosition`), or failing that, one that fits at the old
    /// height. False when neither is found; the mob stays where it was.
    pub fn fudge_position_after_size_change(
        &mut self,
        w: &MobWorld,
        old_w: f64,
        old_h: f64,
    ) -> bool {
        let (new_w, new_h, _) = self.dims();
        let center = Vec3::new(
            self.position.x,
            self.position.y + old_h / 2.0,
            self.position.z,
        );
        let dw = (new_w - old_w).max(0.0) + 1.0e-6;
        let dh = (new_h - old_h).max(0.0) + 1.0e-6;
        let at = |allowed: Aabb, size_y: f64| free_position(w, allowed, center, new_w, size_y);
        if let Some(p) = at(Aabb::of_size(center, Vec3::new(dw, dh, dw)), new_h) {
            teleports::set_pos_with(
                self,
                Vec3::new(p.x, p.y - new_h / 2.0, p.z),
                w.section_writer.clone(),
            );
            return true;
        }
        if new_w > old_w
            && new_h > old_h
            && let Some(p) = at(Aabb::of_size(center, Vec3::new(dw, 1.0e-6, dw)), old_h)
        {
            teleports::set_pos_with(
                self,
                Vec3::new(p.x, p.y - old_h / 2.0 + 1.0e-6, p.z),
                w.section_writer.clone(),
            );
            return true;
        }
        false
    }
    fn no_physics(&self) -> bool {
        false
    }
    pub fn eye_y(&self) -> f64 {
        self.position.y + self.eye_height()
    }
    /// `LivingEntity.getScale`: the `minecraft:scale` the server sent on this
    /// living entity (`extra.model_scale`, 0 when none came), through the
    /// species' `sanitizeScale` override. Every box, eye height, seat and
    /// shadow radius takes it.
    pub fn model_scale(&self) -> f32 {
        let scale = if self.extra.model_scale > 0.0 {
            self.extra.model_scale
        } else {
            1.0
        };
        match self.species() {
            // HappyGhast.sanitizeScale: min(scale, 1), it never grows.
            super::Species::HappyGhast => scale.min(1.0),
            // Shulker.sanitizeScale: min(scale, 3).
            super::Species::Shulker => scale.min(3.0),
            _ => scale,
        }
    }
    /// Entity dimensions: the type's, a class's BABY_DIMENSIONS, or the
    /// slime size scaling, in the mob's current pose.
    /// `EntityDimensions` (float width, height and eye height) widened to double.
    /// An `entity_size` answer (`EntityEvent.Size`) replaces them while the mob is still in
    /// the pose and vanilla size it was asked for.
    pub fn dims(&self) -> (f64, f64, f64) {
        let pose = self.pose();
        let vanilla = self.dims_in_pose(pose);
        match self
            .size_answer
            .and_then(|answer| answer.holds(pose, dims_array(vanilla)))
        {
            Some([w, h, e]) => (f64::from(w), f64::from(h), f64::from(e)),
            None => vanilla,
        }
    }
    /// `dims` as vanilla computes them, without an `entity_size` answer: the `newSize`
    /// `EntityEvent.Size` starts from.
    pub fn vanilla_dims(&self) -> [f32; 3] {
        dims_array(self.dims_in_pose(self.pose()))
    }
    /// The pose this mob is in (`Entity.getPose`): for a client copy, its
    /// synched `DATA_POSE` (a player's or mannequin's `synced_pose`, any other
    /// mob's `pose`); on the server, the stance its species keeps in its own
    /// fields — a villager's bed, a camel's sit flag, an avatar's stance — else
    /// the pose id.
    pub fn pose(&self) -> mod_api::Pose {
        if self.client_copy {
            let id = if matches!(&*self.kind.id, "minecraft:player" | "minecraft:mannequin") {
                self.extra.synced_pose
            } else {
                self.extra.pose
            };
            return mod_api::Pose::from_id(i32::from(id));
        }
        if super::villager::sleeping(self) {
            return mod_api::Pose::Sleeping;
        }
        if super::camel::is_camel(self.kind.species) && super::camel::sitting(self) {
            return mod_api::Pose::Sitting;
        }
        if matches!(&*self.kind.id, "minecraft:player" | "minecraft:mannequin") {
            return self.extra.avatar_pose.into();
        }
        mod_api::Pose::from_id(i32::from(self.extra.pose))
    }
    /// `dims` without the sleeping box: a sleeping villager's
    /// `getDimensions(Pose.STANDING)`, whose eye height lays it in the bed
    /// (`LivingEntityRenderer.submit`).
    pub fn awake_dims(&self) -> (f64, f64, f64) {
        self.dims_in_pose(match self.pose() {
            mod_api::Pose::Sleeping => mod_api::Pose::Standing,
            pose => pose,
        })
    }
    /// `Entity.getDimensions(Pose)` of the pose asked for: the species' box
    /// (a player's or mannequin's follows the pose, `Avatar.POSES`; a goat
    /// long-jumping and a camel sitting read it from the pose; the sniffer
    /// digging, the warden emerging, the baby, the slime size, the puffer
    /// fish, the shulker's lid, the salmon's variant and the polar bear's
    /// rear-up read the mob's own state, as their `getDefaultDimensions`
    /// do) times its `minecraft:scale` (`getScale`), width, height and eye
    /// height alike — except fixed boxes: sleeping, dying avatars and
    /// digging/emerging wardens (`EntityDimensions.fixed`).
    pub fn dims_in_pose(&self, pose: mod_api::Pose) -> (f64, f64, f64) {
        if pose == mod_api::Pose::Sleeping {
            return (f64::from(0.2_f32), f64::from(0.2_f32), f64::from(0.2_f32));
        }
        let k = &self.kind;
        let scale = self.model_scale();
        if matches!(&*k.id, "minecraft:player" | "minecraft:mannequin") {
            let d = crate::pose::Dimensions::avatar(pose, scale);
            return (
                f64::from(d.width),
                f64::from(d.height),
                f64::from(d.eye_height),
            );
        }
        let (mut w, mut h, mut e) = (k.width as f32, k.height as f32, k.eye_height as f32);
        // Most mobs have no state-dependent box: an adult at its natural scale, standing, with
        // no slime, phantom or cube size. Their box is the type's, as vanilla's cached
        // `EntityDimensions` is; skip the state checks below on every `bounds` call.
        if pose == mod_api::Pose::Standing
            && scale == 1.0
            && !self.is_baby()
            && self.extra.size <= 0
            && !matches!(
                k.species,
                super::Species::Sniffer
                    | super::Species::Goat
                    | super::Species::Camel
                    | super::Species::Warden
                    | super::Species::Pufferfish
                    | super::Species::Phantom
                    | super::Species::Shulker
                    | super::Species::Salmon
                    | super::Species::PolarBear
            )
        {
            return (f64::from(w), f64::from(h), f64::from(e));
        }
        // Sniffer.DIGGING_DIMENSIONS: 0.4 lower, its eyes at 0.81.
        if k.species == super::Species::Sniffer && super::sniffer::digging(self) {
            (h, e) = (h - 0.4, 0.81);
        }
        if self.is_baby() {
            match super::species::def(k.species).baby {
                super::species::Baby::Abs(bw, bh, be) => {
                    (w, h, e) = (bw as f32, bh as f32, be as f32)
                }
                super::species::Baby::Scale(s, eye) => {
                    let s = s as f32;
                    (w, h, e) = (w * s, h * s, eye.map_or(e * s, |x| x as f32))
                }
                super::species::Baby::None => {}
            }
        }
        // Goat.getDefaultDimensions: a long jump scales the box by 0.7.
        if pose == mod_api::Pose::LongJumping && k.species == super::Species::Goat {
            (w, h, e) = (w * 0.7_f32, h * 0.7_f32, e * 0.7_f32);
        }
        // Camel.getDefaultDimensions: a sitting camel is lower.
        if super::camel::is_camel(k.species) && pose == mod_api::Pose::Sitting {
            (w, h, e) = super::camel::sitting_dims(self.is_baby());
        }
        // Warden.getDefaultDimensions returns fixed dimensions while digging
        // or emerging: EntityDimensions.scale leaves every component alone.
        if k.species == super::Species::Warden && super::warden::digging_or_emerging(self) {
            return (f64::from(w), 1.0, f64::from(0.85_f32));
        }
        if self.kind.species == super::Species::Pufferfish {
            let s = super::aquatic::puff_scale(self.extra.size) as f32;
            (w, h, e) = (w * s, h * s, e * s);
        } else if self.kind.species == super::Species::Phantom {
            // Phantom.getDefaultDimensions: 1 + 0.15 per size.
            let s = 1.0 + 0.15 * self.extra.size as f32;
            (w, h, e) = (w * s, h * s, e * s);
        } else if self.extra.size > 0 {
            let s = self.extra.size as f32;
            (w, h, e) = (w * s, h * s, e * s);
        }
        // Shulker.getDefaultDimensions: the last scale, over everything
        // above, is the lid opening upward on a shell attached to the floor.
        if k.species == super::Species::Shulker
            && let Some(s) = super::shulker::peek_height_scale(self)
        {
            (h, e) = (h * s, e * s);
        }
        // Salmon.getDefaultDimensions: the variant's bounding box scale (small
        // 0.5, medium 1.0, large 1.5) over the whole fish box.
        if k.species == super::Species::Salmon {
            let s = super::aquatic::salmon_scale(self.extra.variant);
            (w, h, e) = (w * s, h * s, e * s);
        }
        // PolarBear.getDefaultDimensions: the rear-up animation scales the box
        // by (1, 1 + clientSideStandAnimation / 6), so a bear at full height is
        // twice as tall, with its eyes twice as high and the same width.
        if k.species == super::Species::PolarBear {
            let f = super::polar_bear::stand_box_scale(self);
            (h, e) = (h * f, e * f);
        }
        // `EntityDimensions.scale(getScale())`: width and height by the scale,
        // the eye height by its height factor (the same one).
        (
            f64::from(w * scale),
            f64::from(h * scale),
            f64::from(e * scale),
        )
    }
    pub fn eye_height(&self) -> f64 {
        self.dims().2
    }
    /// `EntityRenderer.getPackedLightCoords` reads the block
    /// `Entity.getLightProbePosition(partialTick)` is in, and a living entity
    /// leaves that as `getEyePosition`: the eye height over
    /// `getPosition(partialTick)`, the position the frame draws, not this
    /// tick's. A mob walking across a cell boundary is drawn lit by the cell it
    /// is drawn in.
    pub fn light_probe(&self, partial: f64) -> [i32; 3] {
        self.presentation_pose()
            .eye_probe_cell(self.eye_height(), partial as f32)
    }
    /// The client copy's last tick, not the packet codec's base or the destination
    /// of its stepped interpolation. Spawn and snap already set both ends alike;
    /// borrowing them leaves no history to carry across an entity ID replacement.
    pub fn presentation_pose(&self) -> PresentationPose<'_> {
        PresentationPose {
            previous: &self.previous,
            current: &self.position,
        }
    }
    pub fn width(&self) -> f32 {
        self.dims().0 as f32
    }
    pub fn height(&self) -> f32 {
        self.dims().1 as f32
    }
    /// `EntityAttachment.NAME_TAG` of the current pose, before
    /// `SubmitNodeCollector.submitNameTag` lifts it 0.5: the box height
    /// (`EntityAttachment.Fallback.AT_HEIGHT`), unless the type attaches the
    /// tag elsewhere, scaled like the box (`EntityDimensions.scale`).
    pub fn name_tag_height(&self) -> f64 {
        if self.kind.species == super::Species::Sniffer {
            // `EntityTypes.SNIFFER`: `.nameTagOffset(2.05F)` over a 1.75 box.
            // `Sniffer.DIGGING_DIMENSIONS` is built without the attachment, so
            // a digging sniffer falls back to its 1.75 - 0.4 box.
            let height = if super::sniffer::digging(self) {
                1.75_f32 - 0.4
            } else {
                2.05_f32
            };
            // `getAgeScale()` (a baby sniffer is `Baby::Scale(0.5)`), then
            // `getScale()`; `EntityAttachments.scale` multiplies the point in
            // `Vec3`'s doubles, so these are double products.
            let age = match super::species::def(self.kind.species).baby {
                super::species::Baby::Scale(s, _) if self.is_baby() => s as f32,
                _ => 1.0,
            };
            f64::from(height) * f64::from(age) * f64::from(self.model_scale())
        } else {
            f64::from(self.height())
        }
    }
    /// `Entity.saveWithoutId`'s `CustomName`: the whole component as
    /// `ComponentSerialization.CODEC` writes it (a name tag's `custom_name`
    /// keeps its colour), else the plain text. `None` without a name.
    pub fn custom_name_tag(&self) -> Option<horizon_core::nbt::Tag> {
        let name = self.custom_name.as_ref()?;
        Some(match &self.custom_name_text {
            Some(text) => crate::scoreboard::component_tag(&text.component()),
            None => horizon_core::nbt::Tag::String(name.as_str().into()),
        })
    }
    /// Whether the save's `CustomName` is not this mob's name, style included:
    /// a rename to the same text with another colour still changes it.
    pub fn custom_name_changed(&self, saved: Option<&horizon_core::nbt::Tag>) -> bool {
        match (&self.custom_name_text, saved) {
            (Some(current), Some(saved)) => crate::entity_nbt::name_text(saved) != *current,
            (Some(_), None) => true,
            // A plain name with no component (a mod's) still compares as text.
            (None, _) => {
                saved
                    .map(crate::entity_nbt::name_text)
                    .map(|text| text.plain())
                    != self.custom_name
            }
        }
    }
    /// `AgeableMob.isBaby`: `canBeABaby() && getAge() < 0`, or a content type
    /// with `baby: true`, which is always a baby whatever its age. The age
    /// alone is not enough — a frog, a parrot, a zombie nautilus, a camel
    /// husk, a slime, a magma cube, a piglin brute, a tadpole, or anything that
    /// is not an `AgeableMob` at all is an adult whatever `Age` says, so its
    /// box, voice, breeding, growth, drops and goals stay an adult's — unless
    /// the type is always a baby.
    pub fn is_baby(&self) -> bool {
        self.kind.always_baby
            || (self.extra.age < 0 && super::species::can_be_a_baby(self.kind.species))
    }
    pub fn fluid_jump_threshold(&self) -> f64 {
        // Breeze.getFluidJumpThreshold: its eye height.
        if self.species() == super::Species::Breeze {
            return self.eye_height();
        }
        if self.eye_height() < 0.4 { 0.0 } else { 0.4 }
    }
    pub fn is_in_liquid(&self) -> bool {
        self.fluids.in_water || self.fluids.in_lava
    }
    /// `FloatGoal.canUse` and the brains' `Swim`: water deeper than the jump threshold, or lava.
    pub fn floats(&self) -> bool {
        self.fluids.water > self.fluid_jump_threshold() || self.fluids.in_lava
    }
    /// `Entity.isPushedByFluid`: water animals, turtles, axolotls, frogs and
    /// nautiluses keep their own course.
    fn pushed_by_fluid(&self) -> bool {
        use super::Species as S;
        // Drowned.isPushedByFluid: a drowned swimming after its target is not
        // pushed by the current, one walking the bottom is (`extra.flag` holds
        // the `isSwimming` that `Drowned.updateSwimming` sets).
        if self.species() == S::Drowned && self.extra.flag {
            return false;
        }
        !matches!(
            self.species(),
            S::Tadpole
                | S::Cod
                | S::Salmon
                | S::TropicalFish
                | S::Pufferfish
                | S::Squid
                | S::GlowSquid
                | S::Dolphin
                | S::Turtle
                | S::Axolotl
                | S::Frog
                | S::Nautilus
                | S::ZombieNautilus
        )
    }
    fn affected_by_fluids(&self) -> bool {
        true
    }
    /// Entity.moveRelative: input rotated by yaw and scaled to `speed`,
    /// added through `addDeltaMovement`: a nonfinite input vector, or a
    /// nonfinite sum, leaves the motion standing.
    pub fn move_relative(&mut self, speed: f32, input: Vec3) {
        let len_sq = input.x * input.x + input.y * input.y + input.z * input.z;
        if len_sq < 1.0e-7 {
            // `getInputVector` is `Vec3.ZERO`, still added to the motion: a -0.0 becomes 0.0.
            let sum = Vec3::new(
                self.velocity.x + 0.0,
                self.velocity.y + 0.0,
                self.velocity.z + 0.0,
            );
            if sum.is_finite() {
                self.velocity = sum;
            }
            return;
        }
        let v = if len_sq > 1.0 {
            // Vec3.normalize
            let l = len_sq.sqrt();
            if l < f64::from(1.0e-5_f32) {
                Vec3::ZERO
            } else {
                Vec3::new(input.x / l, input.y / l, input.z / l)
            }
        } else {
            input
        };
        let v = Vec3::new(
            v.x * f64::from(speed),
            v.y * f64::from(speed),
            v.z * f64::from(speed),
        );
        let angle = f64::from(self.yaw * trig::DEG_TO_RAD);
        let (s, c) = (f64::from(trig::sin(angle)), f64::from(trig::cos(angle)));
        // 26.4 `Entity.addDeltaMovement` drops a non-finite delta entirely.
        let rotated = Vec3::new(v.x * c - v.z * s, v.y, v.z * c + v.x * s);
        if rotated.is_finite() {
            self.velocity = Vec3::new(
                self.velocity.x + rotated.x,
                self.velocity.y + rotated.y,
                self.velocity.z + rotated.z,
            );
        }
    }
    /// Entity.move with block collisions and step-up; updates collision flags
    /// and fall distance (Entity.checkFallDamage).
    /// `EntityGetter.getEntityCollisions(this, box.expandTowards(movement))`:
    /// the boxes of the mobs whose `canBeCollidedWith(this)` holds (a living
    /// shulker, a happy ghast held still), but not this mob's vehicle or a
    /// fellow passenger (`Entity.canCollideWith`).
    fn entity_collisions(&self, w: &MobWorld, movement: Vec3) -> Vec<Aabb> {
        let area = self.bounds().expand_towards(movement);
        if area.average_size() < 1.0e-7 {
            return Vec::new();
        }
        let area = area.inflate(Vec3::new(1.0e-7, 1.0e-7, 1.0e-7));
        let mover = self.species();
        let blocks = |s: &&super::Seen| {
            s.id != self.id
                && s.blocks_mob(mover)
                && s.bounds.intersects(area)
                && !self.passenger_of_same_vehicle(s.id, s.vehicle)
        };
        let mut boxes: Vec<Aabb> = match w.others_solid {
            Some(slots) => slots
                .iter()
                .map(|&i| &w.others[i as usize])
                .filter(blocks)
                .map(|s| s.bounds)
                .collect(),
            None => w.others.iter().filter(blocks).map(|s| s.bounds).collect(),
        };
        for &(id, vehicle, bounds) in w.solid_entities {
            if id != self.id
                && bounds.intersects(area)
                && !self.passenger_of_same_vehicle(id, vehicle)
            {
                boxes.push(bounds);
            }
        }
        boxes
    }
    /// `Entity.isPassengerOfSameVehicle` toward the entity `id` riding
    /// `vehicle`: one rides the other, or both ride the same one.
    fn passenger_of_same_vehicle(&self, id: u32, vehicle: Option<u32>) -> bool {
        self.extra.mount == Some(id)
            || vehicle == Some(self.id)
            || (self.extra.mount.is_some() && vehicle == self.extra.mount)
    }
    pub fn do_move(
        &mut self,
        w: &MobWorld,
        level: &mut DamageLevel<'_>,
        events: &mut Vec<MobEvent>,
        gate: &mut MoveGate,
    ) {
        crate::move_gate::arm(
            gate,
            w.loop_context,
            self.id,
            &self.kind.id,
            MoverType::SelfMovement,
            self.velocity,
        );
        if gate.skipped() {
            return;
        }
        let mut wanted = gate.delta();
        // Entity.move: with noPhysics the delta is applied through every block,
        // and no collision flag is set.
        if self.no_physics {
            self.position = self.position.add_vector(wanted);
            self.horizontal_collision = false;
            self.vertical_collision = false;
            self.vertical_collision_below = false;
            return;
        }
        // Entity.move: a block the mob is stuck in (sweet berry bush) scales
        // this move once and stops it.
        if self.stuck_multiplier.length_squared() > 1.0e-7 {
            wanted = wanted.multiply(self.stuck_multiplier);
            self.stuck_multiplier = Vec3::ZERO;
            self.velocity = Vec3::ZERO;
        }
        let step = self.max_up_step(w.attributes);
        let from = self.position;
        let scene = SceneCollisions {
            world: w.world,
            binding: w.collision,
            subject: Some(self.collision_subject().with_walkable(
                w.loop_context,
                self.id,
                crate::motion::powder_snow_walkable,
            )),
        };
        // Entity.collide: the world border's walls stop the mob too, and so
        // do the entities it may not pass through.
        let border = w.border.map(|b| (b, [self.position.x, self.position.z]));
        let entities = self.entity_collisions(w, wanted);
        let moved = crate::move_gate::scene_resolve_in_border_with(
            gate,
            scene,
            self.bounds(),
            wanted,
            step,
            self.on_ground,
            border,
            &entities,
        )
        .unwrap_or(Vec3::ZERO);
        let length = moved.x * moved.x + moved.y * moved.y + moved.z * moved.z;
        let wanted_length = wanted.x * wanted.x + wanted.y * wanted.y + wanted.z * wanted.z;
        // Since 26.4 `Entity.move` records an `Entity.Movement(from, to)` for
        // the applied position change, and `applyEffectsFromBlocks` feeds the
        // fall update the summed `to.y - from.y` of those records — the
        // position difference, not the collide delta (they differ by rounding
        // at the position's magnitude).
        let mut fall_dy = 0.0;
        if length > 1.0e-7 || wanted_length - length < 1.0e-7 {
            self.position = Vec3::new(
                self.position.x + moved.x,
                self.position.y + moved.y,
                self.position.z + moved.z,
            );
            fall_dy = self.position.y - from.y;
            super::living::section_writes::record_with(
                self.id,
                self.join,
                from,
                self.position,
                w.section_writer.clone(),
            );
        }
        // !Mth.equal(delta, movement)
        let differs = |a: f64, b: f64| (b - a).abs() >= f64::from(1.0e-5_f32);
        let x_hit = differs(wanted.x, moved.x);
        let z_hit = differs(wanted.z, moved.z);
        self.horizontal_collision = x_hit || z_hit;
        // A server's mobs are authoritative (`isLocalInstanceAuthoritative`):
        // the vertical flags update even without vertical movement.
        let vertical = wanted.y != moved.y;
        self.vertical_collision = vertical;
        self.vertical_collision_below = vertical && wanted.y < 0.0;
        self.on_ground = self.vertical_collision_below;
        // Entity.setOnGroundWithMovement's checkSupportingBlock, before
        // checkFallDamage reads the landing block (getOnPosLegacy).
        self.check_supporting_block(w, Some(moved));
        // `Entity.updateFallDistanceAndCheckFallDamage` then the species'
        // `checkFallDamage`: Strider's lava breaks the fall, and Bat and
        // Bee's do nothing (the accumulation still happened). The fall sees
        // this move's recorded position difference (`fall_dy` above), as
        // `applyEffectsFromBlocks` sums the tick's `Movement` records.
        let fall_moved = Vec3::new(moved.x, fall_dy, moved.z);
        if self.fall_distance > 0.0 || fall_dy < 0.0 {
            self.break_fall(
                w,
                MovementRecord {
                    from,
                    to: self.position,
                    original: Some(wanted),
                },
            );
        }
        self.check_fall_damage(w, level, fall_moved, events);
        self.restitute_movement(w, level, wanted, moved);
        self.movement_emission(w, moved, events);
        // Entity.move's last step: soul sand, honey and the like slow the
        // horizontal speed of whatever the mob stands in or on.
        let factor = self.block_speed_factor(w);
        self.velocity = horizon_world::entity_move::scale_by_block_speed(self.velocity, factor);
    }
    /// `Entity.restituteMovementAfterCollisions`, shared by travel and piston pushes.
    pub fn restitute_movement(
        &mut self,
        w: &MobWorld,
        level: &mut DamageLevel<'_>,
        wanted: Vec3,
        moved: Vec3,
    ) {
        let differs = |a: f64, b: f64| (b - a).abs() >= f64::from(1.0e-5_f32);
        let x_hit = differs(wanted.x, moved.x);
        let z_hit = differs(wanted.z, moved.z);
        let vertical = wanted.y != moved.y;
        // Entity.restituteMovementAfterCollisions: the colliding components
        // bounce back by the entity's bounciness or the block's (a slime
        // block, a bed), whichever is larger. A mob never sneaks, so nothing
        // suppresses its bounce there.
        if wanted.y.abs() > 0.0 && vertical || x_hit || z_hit {
            let collision_below = vertical && wanted.y < 0.0;
            // The block under the mob is only read by the restitution when a
            // bounce can come from it: with no bounciness of its own, a mob
            // whose fall speed this move does not exceed its gravity (the
            // grounded standstill: gravity is reapplied after the move)
            // bounces by zero come what may, and no bounce event fires. Then
            // the block is never asked, so it is not read here either.
            let below_faster_than_gravity = collision_below
                && matches!(
                    (-self.velocity.y).partial_cmp(&self.effective_gravity_in(w)),
                    Some(std::cmp::Ordering::Greater) | None
                );
            let needs_block = self.entity_bounciness() != 0.0 || below_faster_than_gravity;
            // Entity.getOnPos(0.2F): the block whose bounce this move sees, the supporting
            // block's column where one holds the mob (a fence or wall's own position).
            let (block, on) = if needs_block {
                let [x, y, z] = self.block_on_legacy(w);
                (w.world.block(x, y, z), BlockPos::new(x, y, z))
            } else {
                (BlockStateId(0), BlockPos::new(0, 0, 0))
            };
            let input = RestitutionInput {
                block,
                collided_x: x_hit,
                collided_z: z_hit,
                vertical_collision: vertical,
                collision_below,
                living: true,
                resolved_movement: moved,
                fall_distance: self.fall_distance,
            };
            // The port's phases cannot fail for a mob: a block outside the
            // registry reads as one with no bounce, never as an error.
            let _ = restitute_movement(
                &mut MobRestitution {
                    mob: self,
                    world: w,
                    level,
                    on,
                },
                input,
            );
        }
    }
    /// `LivingEntity.getBlockSpeedFactor`: `Entity.getBlockSpeedFactor` at the mob's
    /// feet, lerped toward 1 by its `movement_efficiency` (Soul Speed's modifier).
    pub(crate) fn block_speed_factor(&self, w: &MobWorld) -> f32 {
        let factor = crate::motion::block_speed_factor_at(
            w.world,
            w.movement,
            w.loop_context,
            self.position,
            self.supporting.map(|[x, y, z]| BlockPos::new(x, y, z)),
        );
        let efficiency = self
            .extra
            .location_effects
            .as_ref()
            .map_or(0.0, |l| l.efficiency.clamp(0.0, 1.0) as f32);
        // Mth.lerp(efficiency, factor, 1.0F)
        factor + efficiency * (1.0 - factor)
    }
    /// `Entity.getBlockPosBelowThatAffectsMyMovement`: `getOnPos(0.500001F)`, the block a
    /// `movement_affected_by` predicate reads (Soul Speed's soul sand).
    pub fn movement_affecting_pos(&self, w: &MobWorld) -> [i32; 3] {
        self.supported_on_pos(
            w,
            self.supporting,
            horizon_world::movement_support::MOVEMENT_SUPPORT_OFFSET,
        )
    }
    /// `Entity.applyEffectsFromBlocks` as `LivingEntity.aiStep` runs it, after
    /// `travel` has moved the mob and applied the drag of its fluid (not inside
    /// `Entity.move`): bubble columns push the mob, so the push is not slowed
    /// by that tick's drag, and the server shows the surface of one it is at the
    /// top of.
    pub fn apply_effects_from_blocks(&mut self, w: &MobWorld, events: &mut Vec<MobEvent>) {
        self.apply_bubbles_on_path(w, events, self.previous, self.position);
    }
    /// A step can teleport the mob. Its inside effects still use the recorded move.
    pub(super) fn apply_bubbles_on_path(
        &mut self,
        w: &MobWorld,
        events: &mut Vec<MobEvent>,
        from: Vec3,
        to: Vec3,
    ) {
        let client_moves = self.extra.client_moves.take();
        // Entity.isAffectedByBlocks: a mob with noPhysics (a mod's setter) takes none.
        if self.no_physics {
            return;
        }
        // handleMoveVehicle has already counted the packet's drop. A mount
        // steered by a client still walks its blocks here, without adding the
        // drop again. A final absSnapTo can extend the recorded path.
        if let Some(moves) = client_moves {
            for movement in moves.ending_at(self.position) {
                self.break_fall(w, movement);
            }
        }
        let mut tops = Vec::new();
        // Entity.applyEffectsFromBlocks walks the recorded move, so a mob
        // leaving a column sideways this tick still gets its last lift. The
        // final box alone misses columns the start of the move touched.
        let swept = self.bounds_at(from).union_bounds(self.bounds_at(to));
        if crate::motion::bubble_column_push_over(
            w.world,
            w.registry,
            w.facts,
            w.collision,
            swept,
            &mut self.velocity,
            |pos| tops.push(pos),
        ) {
            self.fall_distance = 0.0;
        }
        for pos in tops {
            events.push(MobEvent::BubbleColumnParticles {
                pos: [pos.x, pos.y, pos.z],
            });
        }
    }
    /// `checkFallDamage` as the species has it: Strider's lava breaks any fall
    /// (the fluid state waits for the next baseTick); Bat's and Bee's do nothing.
    fn species_check_fall_damage(
        &mut self,
        w: &MobWorld,
        level: &mut DamageLevel<'_>,
        moved: Vec3,
        events: &mut Vec<MobEvent>,
    ) {
        self.check_fall_damage(w, level, moved, events);
    }
    /// `handleMoveVehicle` for a mount its rider's client moves, after the move:
    /// `setOnGroundWithMovement` with the client's ground (`checkSupportingBlock`),
    /// then the fall check with the client's move `delta`. The server's
    /// `Entity.move` counted no fall: it isn't the mount's authority.
    pub fn client_moved_fall(
        &mut self,
        w: &MobWorld,
        level: &mut DamageLevel<'_>,
        delta: Vec3,
        on_ground: bool,
        events: &mut Vec<MobEvent>,
    ) {
        self.on_ground = on_ground;
        self.check_supporting_block(w, Some(delta));
        self.species_check_fall_damage(w, level, delta, events);
    }
    /// `Entity.move(PLAYER, delta)` in `handleMoveVehicle` for a mount its
    /// rider's client moves, from `from` to where the server's own collisions
    /// let it go (`movement`): `setOnGroundWithMovement` only when the move
    /// went up or down (the server isn't the mount's authority), then
    /// `applyMovementEmissionAndPlaySound`, since the server is not the
    /// client (`!level().isClientSide()`). So the server plays the hoof
    /// steps, gallops and swim strokes and sends the step game event to
    /// every player, the rider too. The move's position is left to the
    /// caller's `absSnapTo`, and the steps walked stay even when the move is
    /// put back.
    pub fn client_moved_emission(
        &mut self,
        w: &MobWorld,
        from: Vec3,
        delta: Vec3,
        movement: Vec3,
        events: &mut Vec<MobEvent>,
    ) {
        let before = self.position;
        self.position = from.add_vector(movement);
        if self.no_physics {
            self.horizontal_collision = false;
            self.vertical_collision = false;
            self.vertical_collision_below = false;
        } else {
            let differs = |a: f64, b: f64| (b - a).abs() >= f64::from(1.0e-5_f32);
            self.horizontal_collision =
                differs(delta.x, movement.x) || differs(delta.z, movement.z);
            if delta.y.abs() > 0.0 {
                let vertical = delta.y != movement.y;
                self.vertical_collision = vertical;
                self.vertical_collision_below = vertical && delta.y < 0.0;
                // verticalCollisionBelow, then checkSupportingBlock.
                self.on_ground = self.vertical_collision_below;
                self.check_supporting_block(w, Some(movement));
            }
        }
        self.movement_emission(w, movement, events);
        self.position = before;
    }
    /// `LivingEntity.setIgnoreFallDamageFromCurrentImpulse`: waive fall
    /// damage from the current impulse (a mace smash), credited only below
    /// `impact` for the grace the context keeps (40 ticks, counted down in
    /// the tick beside `base_tick`).
    pub(super) fn set_ignore_fall_damage(&mut self, ignore: bool, impact: Option<Vec3>) {
        if ignore {
            self.impulse_grace_time = self.impulse_grace_time.max(40);
            self.impulse_impact_pos = impact;
        } else {
            self.impulse_grace_time = 0;
        }
    }
    /// `LivingEntity.resetCurrentImpulseContext`.
    pub(super) fn reset_impulse(&mut self) {
        self.impulse_grace_time = 0;
        self.impulse_impact_pos = None;
    }
    /// `LivingEntity.tryResetCurrentImpulseContext`: the context ends once
    /// its grace has run out.
    pub(super) fn try_reset_impulse(&mut self) {
        if self.impulse_grace_time == 0 {
            self.reset_impulse();
        }
    }
    /// Whether a fall waiver is in force (`isIgnoringFallDamageFromCurrentImpulse`).
    pub(super) fn is_ignoring_fall_damage(&self) -> bool {
        self.impulse_impact_pos.is_some()
    }
    /// Take back an impulse context recorded for a blow that turned out not
    /// to land (`MaceItem.hurtEnemy` runs only inside `wasHurt`, which the
    /// tick cannot know), restoring the context that stood before the blow:
    /// only if the recorded one still stands, so a landing that already
    /// ended it keeps it ended.
    pub fn restore_impulse(&mut self, recorded: Vec3, prev: Option<Vec3>, prev_grace: i32) {
        if self.impulse_impact_pos == Some(recorded) {
            self.impulse_impact_pos = prev;
            self.impulse_grace_time = prev_grace;
        }
    }
    /// `PistonMovingBlockEntity.moveEntityByPiston` immediately applies the
    /// blocks along the straight segment from the old position to the new one.
    /// Use the push's own ground and support for a landing, even on an AI mob.
    pub fn piston_moved_fall(
        &mut self,
        w: &MobWorld,
        level: &mut DamageLevel<'_>,
        from: Vec3,
        on_ground: bool,
        events: &mut Vec<MobEvent>,
    ) {
        let moved = self.position.subtract(from);
        if self.fall_distance == 0.0 && moved.y >= 0.0 {
            return;
        }
        self.on_ground = on_ground;
        self.check_supporting_block(w, Some(moved));
        self.break_fall(
            w,
            MovementRecord {
                from,
                to: self.position,
                original: None,
            },
        );
        self.check_fall_damage(w, level, moved, events);
    }
    /// The part of `Entity.checkInsideBlocks` the fall check waits for: a resetting block the
    /// move's centre passes through (`Entity.onInsideBlock`) and water its box touches
    /// (`visitedFluidDuringMovement`). The rest of the walk is `effects_from_blocks`.
    fn break_fall(&mut self, w: &MobWorld, movement: MovementRecord) {
        let resetting = w.block_tags.get("minecraft:fall_damage_resetting");
        let resets = |state| resetting.is_some_and(|tag| tag.contains(&*w.facts.get(state).name));
        let (lo, hi) = crate::block_contact::swept_cells(
            self.bounds_at(movement.from),
            self.bounds_at(movement.to),
        );
        if !crate::block_contact::may_hold_near(w.world, lo, hi, |state| {
            w.facts.get(state).fluid == Fluid::Water || resets(state)
        }) {
            return;
        }
        let broken = FallBreak::along(
            movement,
            |at| self.bounds_at(at),
            |at| {
                let (fluid, height) = w.fluid_height(at.x, at.y, at.z);
                FallCell {
                    resets: resets(w.world.block(at.x, at.y, at.z)),
                    water: (fluid == Fluid::Water).then(|| FallCell::fluid_box(at, height as f32)),
                }
            },
        );
        if broken.reset {
            self.fall_distance = 0.0;
        }
        self.fluids.touched_water |= broken.water;
    }
    /// `Entity.updateFallDistanceAndCheckFallDamage(moved.y, onGround, …)`
    /// dispatching to the species' `checkFallDamage`: the drop accumulates
    /// in double and scales by the fluids multiplier (water 0, lava 0.5)
    /// before any species' landing logic reads the fall.
    fn check_fall_damage(
        &mut self,
        w: &MobWorld,
        level: &mut DamageLevel<'_>,
        moved: Vec3,
        events: &mut Vec<MobEvent>,
    ) {
        // 26.4 `Entity.updateFallDistanceAndCheckFallDamage` reads the
        // tick-start fluid interaction state and the water the move itself
        // touched (`break_fall`); fluids are not recomputed after the move
        // (that recomputation, and its splash, moved to the tick's
        // `updateFluidInteraction`).
        if moved.y < 0.0 {
            self.fall_distance -= moved.y;
        }
        self.fall_distance *= if self.fluids.in_water || self.fluids.touched_water {
            0.0
        } else if self.fluids.in_lava {
            0.5
        } else {
            1.0
        };
        // Bat.checkFallDamage and Bee.checkFallDamage do nothing: the fall
        // they accumulated above is left standing.
        if matches!(self.species(), super::Species::Bat | super::Species::Bee) {
            return;
        }
        // The stamp records the tick-start sample only; 26.4 does not
        // remeasure after moving, which would splash and reset the fall early.
        self.clear_fluid_measure();
        // Strider.checkFallDamage: in lava the fall is reset and the base never
        // runs, so a strider that drops into a lava sea lands with no damage and
        // no dust, and walks out of it owing nothing.
        if self.species() == super::Species::Strider && self.fluids.in_lava {
            self.fall_distance = 0.0;
            return;
        }
        if self.on_ground {
            // LivingEntity.checkFallDamage: landing runs the worn enchantments'
            // location effects (`onChangedBlock`), which the game does for the mob.
            if self.fall_distance > 0.0
                && let Some(location) = self.extra.location_effects.as_mut()
            {
                location.landed = true;
            }
            if self.fall_distance > 0.0 {
                self.landing_dust(w, events);
                self.fall_on_block(w, level, events);
            }
            self.fall_distance = 0.0;
        }
    }
    /// `LivingEntity.getAttributeValue(Attributes.SAFE_FALL_DISTANCE)`: the
    /// mob's attribute store with Jump Boost's `+1` per level `ADD_VALUE`
    /// modifier applied.
    pub fn safe_fall_distance(&self) -> f64 {
        super::armor::safe_fall_distance(self)
    }
    /// The block particles `LivingEntity.checkFallDamage` sends up from the
    /// block a mob lands on, by the power of the fall.
    fn landing_dust(&self, w: &MobWorld, events: &mut Vec<MobEvent>) {
        let pos = self.block_on_legacy(w);
        let state = w.world.block(pos[0], pos[1], pos[2]);
        let Some(count) = landing_dust_count(self.fall_distance, self.safe_fall_distance()) else {
            return;
        };
        if w.facts.is_air(state) {
            return;
        }
        let at = landing_dust_at(self.position, pos);
        events.push(MobEvent::LandingDust {
            state,
            at: [at.x, at.y, at.z],
            count,
            // `sendParticles(..., 0.15)`: the crumbs fly up a little.
            speed: f64::from(0.15_f32),
        });
    }
    /// `Entity.getFluidInteractionBox` and the fluids in it: the box less 0.001,
    /// then the ridden boat's say (`AbstractBoat.modifyPassengerFluidInteractionBox`).
    /// A boat that isn't underwater keeps only what lies above its top, and
    /// all of a passenger it reaches the head of, so a mob sitting in a boat
    /// on a lake is neither in the water (it burns in daylight, isn't pushed
    /// by the flow) nor splashes.
    fn fluid_interaction(
        &self,
        w: &MobWorld,
        boat: Option<crate::motion::RiddenBoat>,
    ) -> (
        Fluids,
        bool,
        Option<(CurrentAccumulator, CurrentAccumulator)>,
    ) {
        let b = self.bounds();
        let Some(boat) = boat.filter(|boat| !boat.under_water) else {
            // The unmodified box: its currents come from the same scan,
            // unless this mob is not pushed by fluid and never reads them.
            return if self.pushed_by_fluid() {
                let (fluids, currents) = w.fluids_and_currents(b, self.eye_y());
                (fluids, true, Some(currents))
            } else {
                (w.fluids(b, self.eye_y()), true, None)
            };
        };
        // `fluids` deflates the box by 0.001 itself: the deflated top against
        // the boat's, and the deflated bottom raised to it, as vanilla does.
        let (lo, hi) = (b.min_position(), b.max_position());
        if boat.max_y >= hi.y - 0.001 {
            return (Fluids::default(), false, None);
        }
        let lo = Vec3::new(lo.x, lo.y.max(boat.max_y - 0.001), lo.z);
        (
            w.fluids_from(Aabb::new(lo, hi), b.min_position().y, self.eye_y()),
            false,
            None,
        )
    }
    /// The inputs `MobWorld::fluids_from` reads for the mob's own box, in the
    /// same arithmetic order, for comparing against a later measure.
    fn fluid_measure_stamp(&self, w: &MobWorld) -> FluidMeasureStamp {
        let bounds = self.bounds();
        let b = bounds.deflate(Vec3::new(0.001, 0.001, 0.001));
        let (lo, hi) = (b.min_position(), b.max_position());
        FluidMeasureStamp {
            lo_bits: [lo.x.to_bits(), lo.y.to_bits(), lo.z.to_bits()],
            hi_bits: [hi.x.to_bits(), hi.y.to_bits(), hi.z.to_bits()],
            bottom_bits: bounds.min_position().y.to_bits(),
            eye_y_bits: self.eye_y().to_bits(),
            world_revision: w.world.revision,
            chunks_revision: w.world.chunks.membership_revision(),
            mod_effect_ticks: self.mod_effect_ticks,
        }
    }
    /// Clears the cached dry own-box fluid measure: a remote fluid state is
    /// not a local measurement of this world.
    pub fn clear_fluid_measure(&mut self) {
        self.fluid_measure = None;
    }
    /// Entity.updateFluidInteraction: the fluid state, then touching water
    /// resets the fall and entering it (after the first tick) splashes.
    pub(super) fn update_fluids(&mut self, w: &MobWorld, events: &mut Vec<MobEvent>) {
        let was_touching_water = self.fluids.in_water;
        let boat = self
            .fluids
            .boat
            .filter(|(id, _)| self.extra.mount == Some(*id));
        let (fluids, own_box, currents) = self.fluid_interaction(w, boat.map(|(_, b)| b));
        self.fluids = fluids;
        self.fluids.boat = boat;
        let stamp = (own_box && self.extra.mount.is_none() && self.fluids.is_dry())
            .then(|| self.fluid_measure_stamp(w));
        self.fluid_measure = stamp;
        // EntityFluidInteraction.applyCurrentTo: the flow pushes the mob.
        // A boat passenger's currents are read over its whole box, as
        // `pushed_by_currents` reads them; the scan's own box is the mob's.
        if (self.fluids.in_water || self.fluids.in_lava) && self.pushed_by_fluid() {
            self.velocity = match currents {
                Some((water, lava)) => w.apply_fluid_currents(&water, &lava, self.velocity),
                None => w.pushed_by_currents(self.bounds(), self.velocity),
            };
        }
        if self.fluids.in_water {
            self.fall_distance = 0.0;
            if !was_touching_water && !self.first_tick {
                // The splash is the mob's own: Horizon's mobs carry no
                // controlling passenger here.
                let _ = horizon_world::water_splash::water_splash(
                    &mut Splash { mob: self, events },
                    1_000_000,
                    None,
                );
            }
        }
    }
    /// Entity.applyMovementEmissionAndPlaySound: walked distance, footsteps
    /// and swimming sounds.
    pub(super) fn movement_emission(
        &mut self,
        w: &MobWorld,
        moved: Vec3,
        events: &mut Vec<MobEvent>,
    ) {
        if !super::ai::emits_movement(self) || self.extra.mount.is_some() {
            return;
        }
        // A move that resolved to nothing adds no walking distance, and with
        // no step due it reaches none of the sounds below: the block under
        // the mob is not read for it. Bees flap and chickens and parrots
        // flap at a standstill in the air, so they keep the full walk; on
        // the ground (a supporting block found by this move, never air) the
        // flap branches below are not reached either.
        if moved.x == 0.0
            && moved.y == 0.0
            && moved.z == 0.0
            && (!matches!(
                self.species(),
                super::Species::Bee | super::Species::Chicken | super::Species::Parrot
            ) || (self.on_ground && self.supporting.is_some()))
        {
            self.ai.steps.move_dist += 0.0;
            self.ai.steps.fly_dist += 0.0;
            if self.ai.steps.move_dist <= self.ai.steps.next_step {
                return;
            }
        }
        let full = (moved.length() * f64::from(0.6_f32)) as f32;
        let horizontal =
            ((moved.x * moved.x + moved.z * moved.z).sqrt() * f64::from(0.6_f32)) as f32;
        let supporting = self.supporting;
        let on = self.supported_on_pos(w, supporting, 1.0e-5);
        let state = w.world.block(on[0], on[1], on[2]);
        let climbable = w
            .climbing
            .get(state)
            .is_some_and(horizon_world::climbing::ClimbingState::is_climbable)
            || w.movement.get(state).is_ok_and(|b| b.powder_snow);
        let steps = &mut self.ai.steps;
        steps.move_dist += if climbable { full } else { horizontal };
        steps.fly_dist += full;
        if steps.move_dist > steps.next_step && !w.facts.is_air(state) {
            let legacy = self.supported_on_pos(w, supporting, 0.2);
            let legacy_state = w.world.block(legacy[0], legacy[1], legacy[2]);
            let produced = !w.facts.is_air(legacy_state)
                && (self.on_ground || climbable)
                && !self.fluids_swimming();
            if produced {
                // `getMovementEmission().emitsSounds()`: the footfall is played
                // only for a type whose emission is `ALL`, while the step game
                // event below is sent by `EVENTS` types too.
                let heard = super::ai::movement_sounds(self);
                if super::equine::hoof_steps(self.species()) {
                    if heard && !self.silent {
                        super::equine::play_step(self, w, legacy, legacy_state, events);
                    }
                } else if let Some((sound, volume, pitch)) =
                    super::entity_sounds::step(self, w, legacy, legacy_state)
                    && heard
                    && !self.silent
                {
                    // Entity.playStepSound goes through playSound: the block's
                    // step sound on the mob's source, not Blocks.
                    events.push(self.played_sound_id(sound, volume, pitch));
                }
                // Entity.walkingStepSound: the amethyst chime after the
                // footfall, by the effect block's state.
                if heard {
                    self.amethyst_step_chime(w, legacy_state, events);
                }
                // Entity.vibrationAndSoundEffectsFromBlock: the step's game
                // event, with the supporting block's state when the effect
                // block is another.
                events.push(MobEvent::GameEvent {
                    event: "minecraft:step",
                    at: [self.position.x, self.position.y, self.position.z],
                    source: self.id,
                    state: if legacy == on { legacy_state } else { state },
                });
                self.ai.steps.next_step = self.next_step();
            } else if self.fluids.in_water {
                self.ai.steps.next_step = self.next_step();
                // Entity.waterSwimSound, and SkeletonHorse.playSwimSound's
                // mapping of the volume it works out.
                let v = self.velocity;
                let speed =
                    (v.x * v.x * f64::from(0.2_f32) + v.y * v.y + v.z * v.z * f64::from(0.2_f32))
                        .sqrt() as f32;
                let volume = super::equine::swim_volume(self, 1.0_f32.min(speed * 0.35));
                if !super::ai::movement_sounds(self) {
                    return;
                }
                let pitch = 1.0 + (self.random.next_float() - self.random.next_float()) * 0.4;
                // Entity.playSwimSound asks getSwimSound for its sound even
                // when the mob is silent, and a skeleton horse counts there.
                let sound = super::ai::swim_sound(self);
                if !self.silent {
                    events.push(self.played_sound(sound, volume, pitch));
                }
            }
        } else if w.facts.is_air(state)
            && self.species() == super::Species::Bee
            && !self.on_ground
            && self.age.is_multiple_of(2)
        {
            // Entity.processFlappingMovement: a flying bee beats its wings on
            // every other tick (Bee.isFlapping, TICKS_PER_FLAP is 2).
            events.push(MobEvent::GameEvent {
                event: "minecraft:flap",
                at: [self.position.x, self.position.y, self.position.z],
                source: self.id,
                state: horizon_world::registry::BlockStateId(0),
            });
        } else if w.facts.is_air(state) {
            // Entity.processFlappingMovement: onFlap runs before the game
            // event. Silent birds still emit it, independently of sound.
            let flapped = match self.species() {
                super::Species::Chicken => super::farm::chicken_process_flapping(self),
                super::Species::Parrot => super::parrot::process_flapping(self, events),
                _ => false,
            };
            if flapped {
                events.push(MobEvent::GameEvent {
                    event: "minecraft:flap",
                    at: [self.position.x, self.position.y, self.position.z],
                    source: self.id,
                    state: horizon_world::registry::BlockStateId(0),
                });
            }
        }
    }
    /// `Entity.playAmethystStepSound`: a step on
    /// `#minecraft:crystal_sound_blocks` rings the chime at most once every 20
    /// ticks, swelling by 0.07 a step and pitched by the mob's own random. A
    /// silent mob rings nothing but still swells and draws.
    fn amethyst_step_chime(
        &mut self,
        w: &MobWorld,
        state: BlockStateId,
        events: &mut Vec<MobEvent>,
    ) {
        let tick = self.age as i32;
        let last = self.ai.steps.last_crystal_sound_play_tick;
        if tick < last + 20
            || !w.has_tag("minecraft:crystal_sound_blocks", &w.facts.get(state).name)
        {
            return;
        }
        let decayed = self.ai.steps.crystal_sound_intensity
            * horizon_core::jmath::pow(0.997, f64::from(tick - last)) as f32;
        let intensity = 1.0_f32.min(decayed + 0.07);
        self.ai.steps.crystal_sound_intensity = intensity;
        let pitch = 0.5 + intensity * self.random.next_float() * 1.2;
        let volume = 0.1 + intensity * 1.2;
        if !self.silent {
            let at = [self.position.x, self.position.y, self.position.z];
            events.push(MobEvent::SourcedSound(
                "block.amethyst_block.chime",
                self.sound_source(),
                at,
                volume,
                pitch,
            ));
        }
        self.ai.steps.last_crystal_sound_play_tick = tick;
    }
    /// `Entity.nextStep`: the next whole metre walked; a warden's steps come
    /// every 0.55, a strider's every 0.6, a turtle's every 0.15.
    fn next_step(&self) -> f32 {
        let walked = self.ai.steps.move_dist;
        if self.kind.species == super::Species::Warden {
            walked + 0.55
        } else if self.kind.species == super::Species::Strider {
            walked + 0.6
        } else if self.kind.species == super::Species::Turtle {
            walked + 0.15
        } else {
            (walked as i32).wrapping_add(1) as f32
        }
    }
    /// Entity.isSwimming (mobs never swim in the player sense).
    fn fluids_swimming(&self) -> bool {
        false
    }
    /// `Entity.checkSupportingBlock`'s foot test area and reference point
    /// (`mainSupportingBlockPos`'s search), while on the ground.
    pub fn supporting_query(&self) -> Option<(Aabb, Vec3)> {
        if !self.on_ground {
            return None;
        }
        let b = self.bounds();
        use horizon_core::geometry::Axis;
        let area = Aabb::new(
            Vec3::new(b.min(Axis::X), b.min(Axis::Y) - 1.0e-6, b.min(Axis::Z)),
            Vec3::new(b.max(Axis::X), b.min(Axis::Y), b.max(Axis::Z)),
        );
        Some((area, self.position))
    }
    /// `Entity.checkSupportingBlock`: on the ground, the block under the
    /// feet (`mainSupportingBlockPos`) becomes the found one when one is
    /// found or `onGroundNoBlocks` was already set, else it is looked for
    /// again where the mob came from (the movement retry, skipped for
    /// `setOnGround`'s null argument, which keeps the old block on a miss).
    /// Off the ground both fields clear.
    fn check_supporting_block(&mut self, w: &MobWorld, movement: Option<Vec3>) {
        let Some((area, from)) = self.supporting_query() else {
            self.on_ground_no_blocks = false;
            self.supporting = None;
            return;
        };
        let mut found = w.supporting_block(area, from);
        if found.is_some() || self.on_ground_no_blocks {
            self.supporting = found;
        } else if let Some(movement) = movement {
            let back = Vec3::new(-movement.x, 0.0, -movement.z);
            found = w.supporting_block(area.move_by(back), from);
            self.supporting = found;
        }
        self.on_ground_no_blocks = found.is_none();
    }
    /// `Entity.getBlockStateOnLegacy`'s position: 0.2 below the feet, or the
    /// supporting block.
    pub(super) fn block_on_legacy(&self, w: &MobWorld) -> [i32; 3] {
        self.supported_on_pos(w, self.supporting, 0.2)
    }
    /// `Entity.getOnPos(offset)` with a supporting block: its column, or the
    /// supporting block itself for a wall or a fence gate at any offset and
    /// for a fence up to half a block down.
    fn supported_on_pos(
        &self,
        w: &MobWorld,
        supporting: Option<[i32; 3]>,
        offset: f32,
    ) -> [i32; 3] {
        let Some(p) = supporting else {
            return self.on_pos(offset);
        };
        if offset <= 1.0e-5 {
            return p;
        }
        let state = w.world.block(p[0], p[1], p[2]);
        // (!(offset <= 0.5) || !FENCES) && !WALLS && !(FenceGateBlock)
        let keeps_column = w.movement.get(state).is_ok_and(|b| {
            b.wall || b.coefficients.fence_gate || (f64::from(offset) <= 0.5 && b.fence)
        });
        if keeps_column {
            p
        } else {
            [
                p[0],
                (self.position.y - f64::from(offset)).floor_i32(),
                p[2],
            ]
        }
    }
    /// Entity.getOnPos(offset) without a supporting block record.
    pub fn on_pos(&self, offset: f32) -> [i32; 3] {
        [
            self.position.x.floor_i32(),
            (self.position.y - f64::from(offset)).floor_i32(),
            self.position.z.floor_i32(),
        ]
    }
    /// `Block.fallOn` of the block under the mob (`Entity.checkFallDamage`):
    /// the block's own rule (hay, honey, slime, powder snow, a bed, a
    /// stalagmite, farmland, a turtle egg) decides how much of the fall hurts.
    fn fall_on_block(
        &mut self,
        w: &MobWorld,
        level: &mut DamageLevel<'_>,
        events: &mut Vec<MobEvent>,
    ) {
        let pos = self.block_on_legacy(w);
        let state = w.world.block(pos[0], pos[1], pos[2]);
        let species = self.species();
        let entity = if super::doors::is_zombie(species) {
            LandingEntityKind::Zombie
        } else if species == super::Species::Turtle {
            LandingEntityKind::Turtle
        } else if species == super::Species::Bat {
            LandingEntityKind::Bat
        } else {
            LandingEntityKind::Living
        };
        let distance = self.fall_distance;
        let result = w.landing.fall_on(
            &mut super::landing::MobLanding {
                mob: self,
                w,
                level,
                events,
                pos,
            },
            state,
            BlockPos::new(pos[0], pos[1], pos[2]),
            entity,
            distance,
        );
        // A block outside the landing registry falls back to the plain fall.
        if result.is_err() {
            self.cause_fall_damage_at(
                w.loop_context,
                level,
                distance,
                1.0,
                events,
                Some((w, pos)),
                LandingDamage::Fall,
            );
        }
    }
    fn mod_block_fall(
        &self,
        level: &mut DamageLevel<'_>,
        contact: Option<(&MobWorld, [i32; 3])>,
        distance: f64,
        damage: f32,
    ) -> f32 {
        contact.map_or(damage, |(w, p)| {
            crate::block_contact::fall(
                level,
                crate::block_contact::Contact {
                    entity: self.id as i32,
                    kind: &self.kind.id,
                    state: w.world.block(p[0], p[1], p[2]),
                    position: horizon_core::position::BlockPos::new(p[0], p[1], p[2]),
                },
                distance,
                damage,
            )
        })
    }
    /// `LivingEntity.causeFallDamage`: a fall of `distance` blocks at `modifier`
    /// (its own landing, or a vehicle's passed on by `propagateFallToPassengers`)
    /// brings the species' sounds and reactions, the damage, and the fall
    /// handed to whoever rides it. `AbstractHorse.causeFallDamage` hurts the
    /// horse first and passes the fall on only when it was hurt.
    pub fn cause_fall_damage_from(
        &mut self,
        context: &LoopContext,
        level: &mut DamageLevel<'_>,
        distance: f64,
        modifier: f32,
        source: LandingDamage,
        events: &mut Vec<MobEvent>,
    ) {
        self.cause_fall_damage_at(context, level, distance, modifier, events, None, source);
    }
    /// True when the fall hurt (`causeFallDamage`'s result).
    pub(super) fn cause_fall_damage_at(
        &mut self,
        context: &LoopContext,
        level: &mut DamageLevel<'_>,
        distance: f64,
        modifier: f32,
        events: &mut Vec<MobEvent>,
        contact: Option<(&MobWorld, [i32; 3])>,
        source: LandingDamage,
    ) -> bool {
        // Breeze.causeFallDamage: a landing from higher than three blocks.
        if self.species() == super::Species::Breeze && distance > 3.0 {
            events.extend(self.play_sound("entity.breeze.land", 1.0, 1.0));
        }
        // Creeper.causeFallDamage: the fall swells the fuse, up to five ticks
        // short of exploding.
        if self.species() == super::Species::Creeper {
            self.swell = (self.swell + (distance * 1.5) as i32).min(self.max_swell - 5);
        }
        // AbstractHorse.causeFallDamage (llamas override it): a landing of more
        // than a block thuds, and the horse's fall makes no generic fall sound.
        // A client's copy of a mount it drives lands too, but `ClientLevel`
        // plays a mob's `playSound` nowhere (its excluded entity is the local
        // player, not the mob): the server's broadcast is what the rider hears.
        let thud =
            super::equine::is_equine(self.species()) && !super::llama::is_llama(self.species());
        if thud && distance > 1.0 && !self.silent && !self.extra.client_side {
            let at = [self.position.x, self.position.y, self.position.z];
            let sound = if self.is_baby() {
                "entity.baby_horse.land"
            } else {
                "entity.horse.land"
            };
            events.push(MobEvent::Sound(sound, at, 0.4, 1.0));
        }
        // AbstractHorse.causeFallDamage hurts the horse first and passes the fall
        // on to its riders only when it was hurt.
        let horse = super::equine::is_equine(self.species());
        // The impulse context caps the fall: only the part below the impact
        // point counts, a landing at or below it ends the context at once,
        // and past the grace the context is dropped before the fall counts
        // whole (`LivingEntity.causeFallDamage`).
        let mut distance = distance;
        if let Some(impact) = self.impulse_impact_pos {
            let below = impact.y - self.position.y;
            if distance > below {
                distance = below;
            }
            if distance <= 0.0 {
                self.reset_impulse();
            } else {
                self.try_reset_impulse();
            }
        }
        // `Block.fallOn` is told the fall as it was before the mods' changes.
        let landed = distance;
        let mut modifier = modifier;
        if !horse {
            let mut cancel = false;
            crate::landing::native_living_fall(
                context,
                self.id,
                &self.kind.id,
                &mut distance,
                &mut modifier,
                &mut cancel,
            );
            if cancel {
                self.mod_block_fall(level, contact, landed, 0.0);
                return false;
            }
        }
        // Entity.causeFallDamage: nothing happens to a fall immune entity, nor
        // to those on it.
        if self.kind.flags.fall_immune {
            self.mod_block_fall(level, contact, landed, 0.0);
            return false;
        }
        let power = distance + 1.0e-6 - self.safe_fall_distance();
        let mut damage = (power * f64::from(modifier) * self.kind.fall_damage_multiplier).floor();
        // Frog.calculateFallDamage: five points less than the base damage;
        // Goat.calculateFallDamage: ten, so a long jump down a ledge is safe.
        match self.species() {
            super::Species::Frog => damage -= 5.0,
            super::Species::Goat => damage -= 10.0,
            _ => {}
        }
        let damage = f64::from(self.mod_block_fall(level, contact, landed, damage as f32));
        // LivingEntity.causeFallDamage lets the riders fall first.
        if !horse {
            self.fall_to_passengers(distance, modifier, source, events);
        }
        if damage > 0.0 {
            // A fall that hurt ends the impulse context, as a landing at or
            // below the impact point does above.
            self.reset_impulse();
            // Llama.causeFallDamage: shorter damaging falls play the block
            // sound but do not hurt the llama or its riders.
            if super::llama::is_llama(self.species()) && distance < 6.0 {
                self.block_fall_sound(contact, events);
                return true;
            }
            // Monster.getFallSounds: the hostile pair.
            let monster = super::ai::is_monster(self.species());
            let sound = match (monster, damage > 4.0) {
                (true, true) => "entity.hostile.big_fall",
                (true, false) => "entity.hostile.small_fall",
                (false, true) => "entity.generic.big_fall",
                (false, false) => "entity.generic.small_fall",
            };
            // Horses thud and llamas make no generic fall sound; a client's
            // copy leaves every fall sound to the server's broadcast.
            if !horse && !self.extra.client_side && !self.silent {
                // LivingEntity.causeFallDamage's playSound: a hoglin's
                // generic fall on Hostile.
                events.push(self.played_sound(sound, 1.0, 1.0));
                self.block_fall_sound(contact, events);
            }
            let kind = match source {
                LandingDamage::Fall => super::DamageKind::Fall,
                LandingDamage::Stalagmite => super::DamageKind::Stalagmite,
            };
            self.damage(level, damage as f32, super::Damage::of(kind));
            if horse {
                self.fall_to_passengers(distance, modifier, source, events);
                self.block_fall_sound(contact, events);
            }
            return true;
        }
        false
    }
    /// `LivingEntity.playBlockFallSound`: the block 0.2 below the feet plays
    /// its fall sound at half its volume and three quarters of its pitch,
    /// unless the mob is silent or the block is air. A client's copy of a
    /// mount it drives leaves it to the server, as `ClientLevel` does.
    fn block_fall_sound(&self, contact: Option<(&MobWorld, [i32; 3])>, events: &mut Vec<MobEvent>) {
        if self.silent || self.extra.client_side {
            return;
        }
        if let Some((w, _)) = contact {
            let pos = self.on_pos(0.2);
            let state = w.world.block(pos[0], pos[1], pos[2]);
            if !w.facts.is_air(state) {
                let sounds = w.block_sound_type(self, pos, state, mod_api::BlockSoundCause::Fall);
                // Through Entity.playSound: on the mob's source, not Blocks.
                events.push(self.played_sound_id(
                    std::borrow::Cow::Owned(sounds.fall.to_string()),
                    sounds.volume * 0.5,
                    sounds.pitch * 0.75,
                ));
            }
        }
    }
    /// `Entity.propagateFallToPassengers`: the game gives the fall to each
    /// passenger (`causeFallDamage`), a mob or a player, for this mob is
    /// borrowed here.
    fn fall_to_passengers(
        &self,
        distance: f64,
        modifier: f32,
        source: LandingDamage,
        events: &mut Vec<MobEvent>,
    ) {
        if self.rider.is_some() || self.extra.rider.is_some() {
            events.push(MobEvent::FallToPassengers {
                mob: self.id,
                distance,
                modifier,
                source,
            });
        }
    }
    /// LivingEntity.getFrictionInfluencedSpeed.
    fn friction_speed(&self, w: &MobWorld, friction: f32) -> f32 {
        if self.on_ground {
            let speed = self.speed(w);
            if friction > 0.6 {
                speed * (0.216_000_02 / (friction * friction * friction))
            } else {
                speed
            }
        } else {
            self.flying_speed(w.loop_context)
        }
    }
    /// `LivingEntity.getSpeed`, through the `living_speed` hook.
    fn speed(&self, w: &MobWorld) -> f32 {
        let mut speed = self.ai.speed;
        let view = crate::health::LiveEntityView::mob(self, Some(w.attributes));
        crate::motion::native_living_speed(
            w.loop_context,
            self.id,
            &self.kind.id,
            &view,
            &mut speed,
        );
        speed
    }
    /// `LivingEntity.getFlyingSpeed`, through the `living_flying_speed` hook.
    fn flying_speed(&self, context: &horizon_world::native_load_context::LoopContext) -> f32 {
        let mut speed = if super::equine::controlled(self) {
            self.ai.speed * 0.1
        } else {
            0.02
        };
        let view = crate::health::LiveEntityView::mob(self, context.attributes());
        crate::motion::native_living_flying_speed(
            context,
            self.id,
            &self.kind.id,
            &view,
            &mut speed,
        );
        speed
    }
    /// `LivingEntity.getEffectiveGravity`: the gravity, floored to 0.01 while a
    /// Slow Falling mob is on its way down.
    pub fn effective_gravity(&self) -> f64 {
        self.with_slow_falling(self.gravity())
    }
    pub(super) fn effective_gravity_in(&self, w: &MobWorld) -> f64 {
        self.with_slow_falling(self.gravity_in(w.attributes))
    }
    fn with_slow_falling(&self, gravity: f64) -> f64 {
        if self.velocity.y <= 0.0 && self.has_effect("minecraft:slow_falling") && !gravity.is_nan()
        {
            gravity.min(0.01)
        } else {
            gravity
        }
    }
    /// `Entity.getGravity` with the attributes already in memory.
    pub fn gravity(&self) -> f64 {
        self.get_gravity()
    }
    /// The world's attribute catalog also lets the first move after loading
    /// or rebuilding the map pick up a saved base and the mob's modifiers.
    pub fn gravity_in(&self, catalog: &Arc<Catalog>) -> f64 {
        if !self.no_gravity && self.extra.live.built().is_none() {
            // live_attribute builds nothing when gravity has its type default.
            let _ = self.live_attribute(catalog, "minecraft:gravity", self.kind.gravity);
        }
        self.gravity()
    }
    /// LivingEntity.travel.
    pub fn travel(
        &mut self,
        w: &MobWorld,
        level: &mut DamageLevel<'_>,
        mut input: Vec3,
        events: &mut Vec<MobEvent>,
    ) {
        // Camel.travel: on the ground, a camel that sits or changes pose keeps
        // the vertical part of its motion and drops the horizontal input.
        if super::camel::is_camel(self.species())
            && self.on_ground
            && super::camel::refuse_to_move(self)
        {
            let vertical = Vec3::new(0.0, 1.0, 0.0);
            self.velocity = self.velocity.multiply(vertical);
            input = input.multiply(vertical);
        }
        if super::ai::custom_travel(self, w, level, input, events) {
            return;
        }
        if self.kind.flags.flying {
            return self.travel_flying(w, level, input, events);
        }
        // shouldTravelInFluid: not where the fluid at its feet holds it up.
        let (x, y, z) = (
            self.position.x.floor_i32(),
            self.position.y.floor_i32(),
            self.position.z.floor_i32(),
        );
        let stands_on_fluid = self.kind.flags.lava_walker && w.fluid(x, y, z) == Fluid::Lava;
        if self.is_in_liquid() && self.affected_by_fluids() && !stands_on_fluid {
            self.travel_in_fluid(w, level, input, events);
        } else if self.extra.fall_flying {
            self.travel_fall_flying(w, level, input, events);
        } else {
            self.travel_in_air(w, level, input, events);
        }
    }
    /// `LivingEntity.travelFallFlying`: use the mob's existing authoritative move
    /// and damage routes, with the shared `updateFallFlyingMovement` arithmetic.
    fn travel_fall_flying(
        &mut self,
        w: &MobWorld,
        level: &mut DamageLevel<'_>,
        input: Vec3,
        events: &mut Vec<MobEvent>,
    ) {
        if self.on_climbable(w) {
            self.travel_in_air(w, level, input, events);
            self.extra.fall_flying = false;
            return;
        }
        let before = (self.velocity.x * self.velocity.x + self.velocity.z * self.velocity.z).sqrt();
        self.velocity = crate::motion::fall_flying_movement(
            self.velocity,
            self.head_pitch,
            self.yaw,
            self.effective_gravity_in(w),
        );
        self.do_move(w, level, events, &mut MoveGate::new());
        if self.horizontal_collision {
            let damage = ((before
                - (self.velocity.x * self.velocity.x + self.velocity.z * self.velocity.z).sqrt())
                * 10.0
                - 3.0) as f32;
            if damage > 0.0 {
                let monster = super::ai::is_monster(self.species());
                let sound = match (monster, damage as i32 > 4) {
                    (true, true) => "entity.hostile.big_fall",
                    (true, false) => "entity.hostile.small_fall",
                    (false, true) => "entity.generic.big_fall",
                    (false, false) => "entity.generic.small_fall",
                };
                if !self.silent {
                    events.push(self.played_sound(sound, 1.0, 1.0));
                }
                self.damage(
                    level,
                    damage,
                    super::Damage::of(super::DamageKind::FlyIntoWall),
                );
            }
        }
    }
    /// LivingEntity.travelFlying: no gravity, `0.91F` drag in the air,
    /// `0.8F` in water and 0.5 in lava. A happy ghast swims as fast as it
    /// flies (`HappyGhast.travel`, at its `flying_speed` attribute); the others
    /// at 0.02.
    fn travel_flying(
        &mut self,
        w: &MobWorld,
        level: &mut DamageLevel<'_>,
        input: Vec3,
        events: &mut Vec<MobEvent>,
    ) {
        let (fluid_speed, air_speed) = if self.species() == super::Species::HappyGhast {
            let speed = super::happy_ghast::travel_speed(self);
            (speed, speed)
        } else {
            (0.02, self.kind.air_speed)
        };
        self.travel_flying_speeds(w, level, input, events, fluid_speed, fluid_speed, air_speed);
    }
    /// `LivingEntity.travelFlying(input, waterSpeed, lavaSpeed, airSpeed)`:
    /// the speeds vary per mob (an allay flies at the speed its move control
    /// set, `Allay.travel`).
    pub fn travel_flying_speeds(
        &mut self,
        w: &MobWorld,
        level: &mut DamageLevel<'_>,
        input: Vec3,
        events: &mut Vec<MobEvent>,
        water_speed: f32,
        lava_speed: f32,
        air_speed: f32,
    ) {
        let (speed, drag) = if self.fluids.in_water {
            (water_speed, f64::from(0.8_f32))
        } else if self.fluids.in_lava {
            (lava_speed, 0.5)
        } else {
            (air_speed, f64::from(0.91_f32))
        };
        self.move_relative(speed, input);
        self.do_move(w, level, events, &mut MoveGate::new());
        self.velocity = Vec3::new(
            self.velocity.x * drag,
            self.velocity.y * drag,
            self.velocity.z * drag,
        );
    }
    fn block_friction(&self, w: &MobWorld) -> f32 {
        // Entity.getBlockPosBelowThatAffectsMyMovement: `Entity.getOnPos(0.500001F)`,
        // which is the supporting block's column, not the mob's own.
        self.friction_at(w, self.movement_affecting_pos(w))
    }
    /// The friction of the block at `[x, y, z]` under the mob, as the block's parts answer
    /// (`IBlockExtension.getFriction`).
    pub(super) fn friction_at(&self, w: &MobWorld, [x, y, z]: [i32; 3]) -> f32 {
        crate::motion::block_friction(
            w.loop_context,
            self.id,
            &self.kind.id,
            w.world,
            w.facts,
            BlockPos::new(x, y, z),
        )
    }
    /// `getAttributeValue(Attributes.FRICTION_MODIFIER)`: the mob's own
    /// attribute map (`/attribute`, and the body archetype modifiers a sulfur
    /// cube carries there), else the body archetype's factor, else the
    /// type's 1. The map sanitizes to the attribute's 0..2048 range.
    fn friction_modifier(&self) -> f32 {
        let archetype = super::sulfur_cube::physics(self).map(|a| a.friction_modifier);
        let Some(map) = self.extra.armor_attributes.as_deref() else {
            return archetype.unwrap_or(1.0);
        };
        let Some(instance) = map
            .catalog()
            .id("minecraft:friction_modifier")
            .and_then(|key| map.instance(key))
        else {
            return archetype.unwrap_or(1.0);
        };
        let instance = instance.clone();
        instance.value() as f32
    }
    /// `LivingEntity.maxUpStep`: `(float)getAttributeValue(STEP_HEIGHT)`, at
    /// least 1 while a player controls the mob (`getControllingPassenger()
    /// instanceof Player`); `SulfurCube.maxUpStep`: 0 while it holds a body.
    /// The attribute is the live map's (`/attribute`, the save, a mod's and the
    /// worn items' modifiers); a mob whose map is not built and holds nothing of
    /// it has its type's default, read without building the map.
    pub fn max_up_step(
        &self,
        catalog: &std::sync::Arc<horizon_world::attributes::entity::Catalog>,
    ) -> f32 {
        const STEP_HEIGHT: &str = "minecraft:step_height";
        if self.species() == super::Species::SulfurCube && super::sulfur_cube::has_body(self) {
            return 0.0;
        }
        let live = &self.extra.live;
        let value = if live.built().is_some() || live.holds(STEP_HEIGHT) {
            live.read(
                catalog,
                &self.kind.id,
                STEP_HEIGHT,
                horizon_world::attribute_map::ValueKind::Computed,
                || {
                    crate::entity_nbt::attribute_entries(self)
                        .into_iter()
                        .map(|(_, entry)| entry)
                        .collect()
                },
            )
            .unwrap_or(self.kind.step_height)
        } else {
            self.kind.step_height
        };
        let step = value as f32;
        // `Math.max(float, float)`: the attribute is sanitized, never NaN.
        if super::equine::controlled(self) {
            step.max(1.0)
        } else {
            step
        }
    }
    /// `getAttributeValue(BOUNCINESS)`.
    fn entity_bounciness(&self) -> f64 {
        super::sulfur_cube::physics(self).map_or(0.0, |a| f64::from(a.bounciness.clamp(0.0, 1.0)))
    }
    /// `LivingEntity.computeModifiedFriction`.
    fn modified_friction(friction: f32, modifier: f32) -> f32 {
        (1.0 - (1.0 - friction) * modifier).clamp(0.0, 1.0)
    }
    /// `LivingEntity.getAirDrag`: what vertical air drag a bounce applies.
    fn air_drag(&self) -> f32 {
        let base = if self.kind.flags.omnidirectional {
            0.91
        } else {
            0.98
        };
        Self::modified_friction(base, self.air_drag_modifier())
    }
    /// `getAttributeValue(AIR_DRAG_MODIFIER)`.
    fn air_drag_modifier(&self) -> f32 {
        super::sulfur_cube::physics(self).map_or(1.0, |a| a.air_drag_modifier.clamp(0.0, 2048.0))
    }
    /// `LivingEntity.handleOnClimbable` for a mob, which is never a `Player`
    /// that holds still on a ladder: the move across clamped to 0.15 either
    /// way and the fall to 0.15, both the float 0.15F (`Mth.clamp`,
    /// `Math.max`, which keep a NaN).
    fn climbable_velocity(v: Vec3) -> Vec3 {
        let limit = f64::from(0.15f32);
        let y = if v.y.is_nan() { v.y } else { v.y.max(-limit) };
        Vec3::new(v.x.clamp(-limit, limit), y, v.z.clamp(-limit, limit))
    }
    fn travel_in_air(
        &mut self,
        w: &MobWorld,
        level: &mut DamageLevel<'_>,
        input: Vec3,
        events: &mut Vec<MobEvent>,
    ) {
        let friction = if self.on_ground {
            // FRICTION_MODIFIER scales the block's slipperiness.
            let modifier = self.friction_modifier();
            Self::modified_friction(self.block_friction(w), modifier)
        } else {
            1.0
        };
        let speed = self.friction_speed(w, friction);
        self.move_relative(speed, input);
        // LivingEntity.handleRelativeFrictionAndCalculateMovement:
        // handleOnClimbable, the move, then the climb up a wall.
        // When the velocity is already inside the climb limits (bit for bit)
        // and no fall is accumulated, `handleOnClimbable` would only rewrite
        // the same values, so the block at the feet is not read at all.
        let clamped = Self::climbable_velocity(self.velocity);
        if (self.fall_distance.to_bits() != 0
            || clamped.components().map(f64::to_bits)
                != self.velocity.components().map(f64::to_bits))
            && self.on_climbable(w)
        {
            self.fall_distance = 0.0;
            self.velocity = clamped;
        }
        self.do_move(w, level, events, &mut MoveGate::new());
        let mut movement = self.velocity;
        if (self.horizontal_collision || self.ai.jumping) && self.on_climbable(w) {
            movement.y = 0.2;
        }
        // LivingEntity.travelInAir: levitation lifts by its amplifier.
        if let Some(&super::StoredEffect { amplifier: amp, .. }) = self
            .extra
            .effects
            .iter()
            .find(|e| e.id == "minecraft:levitation")
        {
            movement.y += (0.05 * f64::from(amp + 1) - movement.y) * 0.2;
        } else {
            movement = crate::entity_rules::velocity_with_gravity(
                w.loop_context,
                self.id,
                &self.kind.id,
                self.position,
                movement,
                self.effective_gravity_in(w),
            );
        }
        // LivingEntity.shouldDiscardFriction (a breeze's, a frog's or a goat's
        // long jump).
        if super::breeze::discards_friction(self)
            || self.extra.frog.discard_friction
            || self.extra.goat.discard_friction
        {
            self.velocity = movement;
            return;
        }
        let air_drag_modifier = self.air_drag_modifier();
        let drag = Self::modified_friction(0.91, air_drag_modifier);
        let f = friction * drag;
        let vertical = if self.kind.flags.omnidirectional {
            drag
        } else {
            Self::modified_friction(0.98, air_drag_modifier)
        };
        self.velocity = Vec3::new(
            movement.x * f64::from(f),
            movement.y * f64::from(vertical),
            movement.z * f64::from(f),
        );
    }
    fn travel_in_fluid(
        &mut self,
        w: &MobWorld,
        level: &mut DamageLevel<'_>,
        input: Vec3,
        events: &mut Vec<MobEvent>,
    ) {
        let falling = self.velocity.y <= 0.0;
        let old_y = self.position.y;
        let gravity = self.effective_gravity_in(w);
        if self.fluids.in_water {
            let mut slow = if self.extra.sprinting {
                0.9
            } else {
                self.kind.water_slowdown
            };
            let mut speed = 0.02f32;
            // `getAttributeValue(WATER_MOVEMENT_EFFICIENCY)`: Depth Strider
            // boots add theirs (horizon-rust/horizon#20780).
            let mut efficiency = self.live_attribute(
                w.attributes,
                "minecraft:water_movement_efficiency",
                self.kind.water_efficiency,
            ) as f32;
            if !self.on_ground {
                efficiency *= 0.5;
            }
            if efficiency > 0.0 {
                slow += (0.546_000_06 - slow) * efficiency;
                speed += (self.speed(w) - speed) * efficiency;
            }
            self.move_relative(speed, input);
            self.do_move(w, level, events, &mut MoveGate::new());
            let mut m = self.velocity;
            // LivingEntity.travelInWater: `horizontalCollision && onClimbable()`,
            // a ladder or scaffolding under water as well as a climbing spider.
            if self.horizontal_collision && self.on_climbable(w) {
                m.y = 0.2;
            }
            m = Vec3::new(
                m.x * f64::from(slow),
                m.y * f64::from(0.8_f32),
                m.z * f64::from(slow),
            );
            self.velocity = fluid_falling(gravity, falling, self.extra.sprinting, m);
        } else {
            self.move_relative(0.02, input);
            self.do_move(w, level, events, &mut MoveGate::new());
            // `isFluidDeepEnoughToSwim`: shallow unless lava exceeds the threshold.
            // NaN lava height counts as shallow, so this is not `<=`.
            #[allow(clippy::neg_cmp_op_on_partial_ord)]
            let shallow = !(self.fluids.lava > self.fluid_jump_threshold());
            if shallow {
                self.velocity = Vec3::new(
                    self.velocity.x * 0.5,
                    self.velocity.y * f64::from(0.8_f32),
                    self.velocity.z * 0.5,
                );
                self.velocity =
                    fluid_falling(gravity, falling, self.extra.sprinting, self.velocity);
            } else {
                self.velocity = Vec3::new(
                    self.velocity.x * 0.5,
                    self.velocity.y * 0.5,
                    self.velocity.z * 0.5,
                );
            }
            // `addDeltaMovement(0, -gravity / 4, 0)`: dropped when non-finite (26.4).
            if gravity != 0.0 && (gravity / 4.0).is_finite() {
                self.velocity.y -= gravity / 4.0;
            }
        }
        // jumpOutOfFluid (26.4 gates it on jumping, swimming or a controlling
        // passenger): Entity.isFree wants the box dry and clear of the
        // entities a mob collides with (canBeCollidedWith: living shulkers).
        let m = self.velocity;
        let ahead = self.bounds().move_by(Vec3::new(
            m.x,
            m.y + f64::from(0.6_f32) - self.position.y + old_y,
            m.z,
        ));
        let wide = ahead.inflate(Vec3::new(1.0e-7, 1.0e-7, 1.0e-7));
        if (self.ai.jumping
            || self.fluids_swimming()
            || self.rider.is_some()
            || self.extra.rider.is_some())
            && self.horizontal_collision
            && w.no_collision(ahead)
            && !w.contains_any_liquid(ahead)
            && !w.others_near(wide).any(|s| {
                s.id != self.id
                    && s.alive
                    && s.species == super::Species::Shulker
                    && s.bounds.intersects(wide)
            })
        {
            self.velocity.y = f64::from(0.3_f32);
        }
        // `LivingEntity.travelInFluid` ends with
        // `floatInLiquidWhileRidden(FluidTags.ENTITY_FLOATABLE)`: a mount with
        // a passenger that is in `minecraft:can_float_while_ridden` and deeper
        // in the water than its jump threshold rises 0.04 a tick, which is
        // what keeps a ridden horse and its rider afloat.
        if (self.rider.is_some() || self.extra.rider.is_some())
            && w.entity_type_is("minecraft:can_float_while_ridden", &self.kind.id)
            && self.fluids.water > self.fluid_jump_threshold()
        {
            self.velocity.y += f64::from(0.04_f32);
        }
    }
    /// The jump part of LivingEntity.aiStep.
    pub fn handle_jumping(&mut self, w: &MobWorld) {
        if self.ai.jumping && self.affected_by_fluids() {
            let (fluid_height, in_water_with_height) = if self.fluids.in_lava {
                (self.fluids.lava, false)
            } else {
                (
                    self.fluids.water,
                    self.fluids.in_water && self.fluids.water > 0.0,
                )
            };
            let threshold = self.fluid_jump_threshold();
            if !in_water_with_height || self.on_ground && fluid_height <= threshold {
                if !self.fluids.in_lava || self.on_ground && self.fluids.lava <= threshold {
                    if (self.on_ground || in_water_with_height && fluid_height <= threshold)
                        && self.ai.no_jump_delay == 0
                    {
                        self.jump_from_ground(w);
                        self.ai.no_jump_delay = 10;
                    }
                } else {
                    self.jump_in_liquid(true);
                }
            } else {
                self.jump_in_liquid(false);
            }
        } else {
            self.ai.no_jump_delay = 0;
        }
    }
    /// Mob.jumpInLiquid: floaters rise 0.04 per tick, others 0.3; bees 0.01.
    /// A magma cube in lava rises to `0.22 + size * 0.05` instead
    /// (`MagmaCube.jumpInLiquid`).
    fn jump_in_liquid(&mut self, lava: bool) {
        if lava && self.species() == super::Species::MagmaCube {
            self.velocity.y = f64::from(0.22_f32 + self.extra.size as f32 * 0.05);
            self.needs_sync = true;
            return;
        }
        self.velocity.y += if self.species() == super::Species::Bee {
            0.01
        } else if self.ai.nav.can_float {
            // LivingEntity.jumpInLiquid adds 0.04F.
            f64::from(0.04_f32)
        } else {
            0.3
        };
    }
    pub fn jump_from_ground(&mut self, w: &MobWorld) {
        // LivingEntity.jumpFromGround (and the rabbit's and cubes' own,
        // which call it or do the same): needsSync.
        self.needs_sync = true;
        if self.species() == super::Species::Rabbit {
            super::rabbit::jump(self, w);
            crate::motion::fire_living_jump(w.loop_context, self.id, &self.kind.id, self.velocity);
            return;
        }
        if matches!(
            self.species(),
            super::Species::Slime | super::Species::MagmaCube | super::Species::SulfurCube
        ) {
            super::cube::jump(self, w);
            crate::motion::fire_living_jump(w.loop_context, self.id, &self.kind.id, self.velocity);
            return;
        }
        let power = self.jump_power(w);
        if power > 1.0e-5 {
            self.velocity.y = f64::from(power).max(self.velocity.y);
            // A sprint jump (a dashing cat or ocelot) adds 0.2 along its yaw.
            if self.extra.sprinting {
                let angle = f64::from(self.yaw * trig::DEG_TO_RAD);
                self.velocity.x += f64::from(-trig::sin(angle)) * 0.2;
                self.velocity.z += f64::from(trig::cos(angle)) * 0.2;
            }
        }
        // Sniffer.jumpFromGround: a hop the move control asked for, taken from
        // nearly standing still, carries a tenth of a block forward.
        if self.species() == super::Species::Sniffer
            && self.ai.mov.speed_modifier > 0.0
            && self.velocity.horizontal_distance_squared() < 0.01
        {
            self.move_relative(0.1, Vec3::new(0.0, 0.0, 1.0));
        }
        crate::motion::fire_living_jump(w.loop_context, self.id, &self.kind.id, self.velocity);
    }
    /// `LivingEntity.getJumpPower`: the jump power with a multiplier of 1.0.
    pub fn jump_power(&self, w: &MobWorld) -> f32 {
        self.jump_power_with(w, 1.0)
    }
    /// `LivingEntity.getJumpPower(float multiplier)`
    pub fn jump_power_with(&self, w: &MobWorld, multiplier: f32) -> f32 {
        let mut power = self.jump_power_with_factor(multiplier, self.block_jump_factor(w));
        let view = crate::health::LiveEntityView::mob(self, Some(w.attributes));
        crate::motion::native_living_jump_power(
            w.loop_context,
            self.id,
            &self.kind.id,
            &view,
            &mut power,
        );
        power
    }
    /// `getJumpPower(multiplier)` with `Entity.getBlockJumpFactor` already read:
    /// a caller that has no world around the mob reads 1.0, the factor of air.
    pub fn jump_power_with_factor(&self, multiplier: f32, block_jump_factor: f32) -> f32 {
        self.attrs.jump_strength as f32 * multiplier * block_jump_factor + self.jump_boost_power()
    }
    /// `LivingEntity.getJumpBoostPower`: amplifier + 1 times 0.1, or 0.0 without the effect.
    pub fn jump_boost_power(&self) -> f32 {
        self.extra
            .effects
            .iter()
            .find(|e| e.id == "minecraft:jump_boost")
            .map_or(0.0, |e| 0.1 * (e.amplifier + 1) as f32)
    }
    /// `Entity.getBlockJumpFactor`: the block the mob stands in, or the one
    /// below that affects movement when the current block has a neutral jump factor of 1.0.
    pub fn block_jump_factor(&self, w: &MobWorld) -> f32 {
        let supporting = self.supporting.map(|[x, y, z]| BlockPos::new(x, y, z));
        crate::motion::block_jump_factor_at(
            w.world,
            w.movement,
            w.loop_context,
            self.position,
            supporting,
        )
    }
    /// LivingEntity.updateWalkAnimation (client calculateEntityAnimation).
    pub fn update_walk_animation(&mut self) {
        let dy = if self.kind.flags.omnidirectional {
            self.position.y - self.previous.y
        } else {
            0.0
        };
        let dx = self.position.x - self.previous.x;
        let dz = self.position.z - self.previous.z;
        let distance = (dx * dx + dy * dy + dz * dz).sqrt() as f32;
        self.previous_limb_speed = self.limb_speed;
        if self.alive() {
            let (target, factor) = match self.species() {
                // Creaking.updateWalkAnimation walks the model faster.
                super::Species::Creaking => ((distance * 25.0).min(3.0), 0.4),
                super::Species::Frog => (super::frog::walk_target(self, distance), 0.4),
                s if super::camel::is_camel(s) => super::camel::walk_target(self, distance),
                _ => ((distance * 4.0).min(1.0), 0.4),
            };
            self.limb_speed += (target - self.limb_speed) * factor;
            self.limb_position += self.limb_speed;
        } else {
            self.limb_speed = 0.0;
        }
    }
}
impl EntityRules for Mob {
    fn is_no_gravity(&self) -> bool {
        self.no_gravity
    }
    /// `LivingEntity.getDefaultGravity` reads `Attributes.GRAVITY`.
    /// `Squid.getDefaultGravity` overrides it, including for glow squid.
    fn get_default_gravity(&self) -> f64 {
        if matches!(self.species(), Species::Squid | Species::GlowSquid) {
            return 0.08;
        }
        if let Some(gravity) = self
            .extra
            .attributes
            .as_ref()
            .and_then(|a| a.remote_gravity)
        {
            return gravity;
        }
        self.extra
            .live
            .built()
            .and_then(|map| {
                map.value_of(
                    "minecraft:gravity",
                    horizon_world::attribute_map::ValueKind::Computed,
                )
                .ok()
            })
            .unwrap_or(self.kind.gravity)
    }
}
/// LivingEntity.getFluidFallingAdjustedMovement.
fn fluid_falling(gravity: f64, falling: bool, sprinting: bool, m: Vec3) -> Vec3 {
    if gravity != 0.0 && !sprinting {
        let y = if falling && (m.y - 0.005).abs() >= 0.003 && (m.y - gravity / 16.0).abs() < 0.003 {
            -0.003
        } else {
            m.y - gravity / 16.0
        };
        Vec3::new(m.x, y, m.z)
    } else {
        m
    }
}

/// `CollisionGetter.findFreePosition`: within `allowed`, the point nearest
/// `preferred` at which a box of the size, centred there, meets no block.
fn free_position(
    w: &MobWorld,
    allowed: Aabb,
    preferred: Vec3,
    size_x: f64,
    size_y: f64,
) -> Option<Vec3> {
    use horizon_core::geometry::{ShapeOp, VoxelShape};
    let allowed_shape = VoxelShape::from_box(allowed).ok()?;
    if allowed_shape.is_empty() {
        return None;
    }
    let half = Vec3::new(size_x / 2.0, size_y / 2.0, size_x / 2.0);
    let area = allowed.inflate(half);
    let (lo, hi) = (area.min_position(), area.max_position());
    let mut collisions = VoxelShape::empty();
    // getBlockCollisions: the block shapes that reach into the area.
    for x in (lo.x - 1.0e-7).floor_i32() - 1..=(hi.x + 1.0e-7).floor_i32() + 1 {
        for y in (lo.y - 1.0e-7).floor_i32() - 1..=(hi.y + 1.0e-7).floor_i32() + 1 {
            for z in (lo.z - 1.0e-7).floor_i32() - 1..=(hi.z + 1.0e-7).floor_i32() + 1 {
                let boxes = w.block_collision_boxes(x, y, z);
                let touches = boxes.iter().any(|b| {
                    let (a, c) = (b.min_position(), b.max_position());
                    a.x < hi.x && c.x > lo.x && a.y < hi.y && c.y > lo.y && a.z < hi.z && c.z > lo.z
                });
                // CollisionGetter.findFreePosition: a block shape whose bounds
                // lie outside the world border is dropped before it is
                // inflated, so it cannot push the mob to another spot.
                let shape_bounds = boxes.iter().fold(None::<(Vec3, Vec3)>, |acc, b| {
                    let (a, c) = (b.min_position(), b.max_position());
                    Some(match acc {
                        None => (a, c),
                        Some((lo, hi)) => (
                            Vec3::new(lo.x.min(a.x), lo.y.min(a.y), lo.z.min(a.z)),
                            Vec3::new(hi.x.max(c.x), hi.y.max(c.y), hi.z.max(c.z)),
                        ),
                    })
                });
                let within_border = match (w.border, shape_bounds) {
                    (None, _) => true,
                    (Some(_), None) => true,
                    (Some(border), Some((lo, hi))) => {
                        let inset = f64::from(1.0e-5_f32);
                        border.is_within_bounds(lo.x, lo.z, 0.0)
                            && border.is_within_bounds(hi.x - inset, hi.z - inset, 0.0)
                    }
                };
                if !touches || !within_border {
                    continue;
                }
                for b in boxes {
                    let grown = VoxelShape::from_box(b.inflate(half)).ok()?;
                    collisions = collisions.join(&grown, ShapeOp::OR).ok()?;
                }
            }
        }
    }
    let free = allowed_shape.join(&collisions, ShapeOp::ONLY_FIRST).ok()?;
    free.closest_point(preferred)
}

/// `Entity.doWaterSplashEffect` for a mob: its own random, its splash sound
/// (`getSwimSplashSound`), particles for the client and the SPLASH game event.
struct Splash<'a> {
    mob: &'a mut Mob,
    events: &'a mut Vec<MobEvent>,
}
impl horizon_world::water_splash::WaterSplashWorld for Splash<'_> {
    type Error = std::convert::Infallible;
    type Entity = ();
    type Sound = &'static str;
    fn this_entity(&self) {}
    fn controlling_passenger(&mut self) -> Result<Option<()>, Self::Error> {
        Ok(None)
    }
    fn velocity(&mut self, _: ()) -> Result<Vec3, Self::Error> {
        Ok(self.mob.velocity)
    }
    fn splash_sound(&mut self, high_speed: bool) -> Result<&'static str, Self::Error> {
        use super::Species;
        // Entity.getSwimSplashSound and getSwimHighSpeedSplashSound: the only
        // high-speed override is Player's, which never reaches here, so every
        // mob splashes generically when it enters fast. The slow overrides are
        // Monster's, the hoglin's, the dolphin's and the axolotl's.
        if high_speed {
            return Ok("entity.generic.splash");
        }
        let species = self.mob.species();
        Ok(match species {
            Species::Dolphin => "entity.dolphin.splash",
            Species::Axolotl => "entity.axolotl.splash",
            _ if species == Species::Hoglin || super::ai::is_monster(species) => {
                "entity.hostile.splash"
            }
            _ => "entity.generic.splash",
        })
    }
    fn random_float(&mut self) -> Result<f32, Self::Error> {
        Ok(self.mob.random.next_float())
    }
    fn random_double(&mut self) -> Result<f64, Self::Error> {
        Ok(self.mob.random.next_double())
    }
    fn play_sound(
        &mut self,
        sound: &'static str,
        volume: f32,
        pitch: f32,
    ) -> Result<(), Self::Error> {
        if !self.mob.silent {
            // A hostile mob's fast-entry `entity.generic.splash` is Hostile.
            self.events
                .push(self.mob.played_sound(sound, volume, pitch));
        }
        Ok(())
    }
    fn position(&self) -> Vec3 {
        self.mob.position
    }
    fn width(&self) -> f32 {
        self.mob.width()
    }
    fn particle(
        &mut self,
        kind: horizon_world::water_splash::SplashParticle,
        position: Vec3,
        velocity: Vec3,
    ) -> Result<(), Self::Error> {
        self.events.push(MobEvent::ParticleAt {
            kind: match kind {
                horizon_world::water_splash::SplashParticle::Bubble => "bubble",
                horizon_world::water_splash::SplashParticle::Splash => "splash",
            },
            at: [position.x, position.y, position.z],
            velocity: [velocity.x, velocity.y, velocity.z],
        });
        Ok(())
    }
    fn splash_event(&mut self) -> Result<(), Self::Error> {
        self.events.push(MobEvent::GameEvent {
            event: "minecraft:splash",
            at: [
                self.mob.position.x,
                self.mob.position.y,
                self.mob.position.z,
            ],
            source: self.mob.id,
            state: horizon_world::registry::BlockStateId(0),
        });
        Ok(())
    }
}

/// A mob's feet, sampled either by a frame or by a tick consumer.
#[derive(Clone, Copy)]
pub struct PresentationPose<'a> {
    previous: &'a Vec3,
    current: &'a Vec3,
}

impl PresentationPose<'_> {
    /// `ProjectileUtil.getEntityHitResult` and `LivingEntity.tickEffects` use
    /// the current box. Read the endpoint exactly, without even a lerp at 1.
    #[inline]
    pub fn current(self) -> Vec3 {
        *self.current
    }

    /// `Entity.getPosition`: the partial tick is a float, the coordinates doubles.
    #[inline]
    pub fn position(self, partial: f32) -> Vec3 {
        self.previous.lerp(self.current(), f64::from(partial))
    }

    /// `EntityRenderer.extractRenderState`: world space, before renderer offsets.
    #[inline]
    pub fn feet(self, partial: f32) -> glam::DVec3 {
        glam::DVec3::from_array(self.position(partial).components())
    }

    /// `Entity.getEyePosition(partialTick)` as the cell the renderer lights an
    /// entity from (`EntityRenderer.getPackedLightCoords`).
    fn eye_probe_cell(self, eye_height: f64, partial: f32) -> [i32; 3] {
        let at = self.position(partial);
        [
            at.x.floor_i32(),
            (at.y + eye_height).floor_i32(),
            at.z.floor_i32(),
        ]
    }
}

/// `Entity.doWaterSplashEffect` for a mob this window is drawing.
/// `Level.addParticle` runs on the client. `ClientLevel.playSeededSound`
/// ignores `Entity.playSound` (`except` is null), and the SPLASH game event
/// stays on the server, so only the bubble and splash particles are kept.
pub fn client_water_splash(mob: &mut Mob, out: &mut Vec<MobEvent>) {
    let mut events = Vec::new();
    let _ = horizon_world::water_splash::water_splash(
        &mut Splash {
            mob,
            events: &mut events,
        },
        1_000_000,
        None,
    );
    out.extend(
        events
            .into_iter()
            .filter(|event| matches!(event, MobEvent::ParticleAt { .. })),
    );
}

/// `Entity.restituteMovementAfterCollisions`' native inputs, bound for a mob:
/// its own bounciness attribute, the block's coefficients and the pose of a
/// mob that never sneaks. The phases themselves are
/// `movement_restitution::restitute_movement`, the same port the player and
/// dropped items use.
struct MobRestitution<'a, 'w, 'l> {
    mob: &'a mut Mob,
    world: &'a MobWorld<'w>,
    level: &'a mut DamageLevel<'l>,
    /// `Entity.getOnPosLegacy`: the block whose bounce this move sees.
    on: BlockPos,
}
impl<'a, 'w, 'l> MobRestitution<'a, 'w, 'l> {
    /// The block's movement data: its coefficients and its bounce tag.
    fn movement(
        &self,
        state: BlockStateId,
    ) -> Result<horizon_world::movement_properties::MovementBlock, ()> {
        self.world.movement.get(state).map_err(|_| ())
    }
}
impl RestitutionWorld for MobRestitution<'_, '_, '_> {
    // The block data cannot fail here: a state the registry does not know
    // reads as a block with no bounce, never as an error.
    type Error = ();
    /// The entity's own suppression is its sneak pose, and a mob never
    /// sneaks; the block's tag is `block_suppresses_bounce` below.
    fn suppressing_bounce(&mut self) -> Result<bool, ()> {
        Ok(false)
    }
    /// `getAttributeValue(BOUNCINESS)`: a sulfur cube's.
    fn entity_bounciness(&mut self) -> Result<f64, ()> {
        Ok(self.mob.entity_bounciness())
    }
    fn velocity(&mut self) -> Result<Vec3, ()> {
        Ok(self.mob.velocity)
    }
    /// `living_motion::effective_gravity`: the gravity attribute, floored to
    /// 0.01 while a Slow Falling mob is on its way down.
    fn effective_gravity(&mut self) -> Result<f64, ()> {
        Ok(self.mob.effective_gravity_in(self.world))
    }
    fn block_suppresses_bounce(&mut self, state: BlockStateId) -> Result<bool, ()> {
        Ok(self.movement(state)?.suppresses_bounce)
    }
    /// `Entity.getBlockBounciness`: the restitution of the block under the
    /// entity, so a mob landing on a slime block or a bed bounces too, after
    /// the block's parts, on the side that ticks the mob.
    fn block_bounce_restitution(&mut self, state: BlockStateId) -> Result<f32, ()> {
        let own = self.movement(state)?.coefficients.bounce_restitution;
        let client_side = self.world.loop_context.side() == LoopSide::Client;
        let contact = crate::block_contact::Contact {
            entity: self.mob.id as i32,
            kind: &self.mob.kind.id,
            state,
            position: self.on,
        };
        Ok(crate::block_contact::bounce_restitution(
            &mut self.level.reborrow().on_client(client_side),
            contact,
            own,
        ))
    }
    /// `LivingEntity.getAirDrag`.
    fn air_drag(&mut self) -> Result<f32, ()> {
        Ok(self.mob.air_drag())
    }
    /// `Entity.getBlockPosBelowThatAffectsMyMovement`: `Entity.getOnPos(0.500001F)`,
    /// which keeps the supporting fence gate's or wall's column. The offset is
    /// over 0.5, so the fence case never applies.
    fn movement_support_position(&mut self) -> Result<BlockPos, ()> {
        let position = self.mob.position;
        let offset = f64::from(horizon_world::movement_support::MOVEMENT_SUPPORT_OFFSET);
        let Some(support) = self.mob.supporting else {
            return Ok(BlockPos::new(
                position.x.floor_i32(),
                (position.y - offset).floor_i32(),
                position.z.floor_i32(),
            ));
        };
        let state = self.world.world.block(support[0], support[1], support[2]);
        let keeps_column = self
            .movement(state)
            .is_ok_and(|b| b.wall || b.coefficients.fence_gate);
        Ok(if keeps_column {
            BlockPos::new(support[0], support[1], support[2])
        } else {
            BlockPos::new(support[0], (position.y - offset).floor_i32(), support[2])
        })
    }
    /// `BlockLandingRegistry.bounce_on`'s only case is the shelf mushroom's
    /// bounce sound, which no path plays yet (`landing.rs` binds it for the
    /// player too and the game's sound code resolves neither).
    fn bounce_on(
        &mut self,
        state: BlockStateId,
        position: BlockPos,
        fall_distance: f64,
        movement: Vec3,
    ) -> Result<Vec3, ()> {
        Ok(crate::block_contact::bounce(
            self.level,
            crate::block_contact::Contact {
                entity: self.mob.id as i32,
                kind: &self.mob.kind.id,
                state,
                position,
            },
            fall_distance,
            movement,
        ))
    }
    fn bounce_event(&mut self) -> Result<(), ()> {
        Ok(())
    }
    /// `Entity.syncPosition`: the tracker keeps where the mob bounced as a
    /// step of its next move (`SteppedInterpolationTracker.updateTracking`).
    fn mark_position_for_sync(&mut self) {
        self.mob.sync_position = true;
    }
    fn set_velocity(&mut self, velocity: Vec3) -> Result<(), ()> {
        self.mob.velocity = velocity;
        Ok(())
    }
}

/// `LivingEntity.randomTeleport(x, y, z, show_particles, avoid)` for a mob
/// (arismoko/horizon#944), the path an enderman's own teleport takes: the
/// target is clamped into the world border, then drops to the first block in
/// `minecraft:entities_can_teleport_to` below it, losing a block of height per
/// step down. The mob lands there (`checkPositionAndTeleport`) unless that
/// ground or a block in its new box is in the `avoid` tag, the box collides or
/// holds a liquid, or the species refuses the spot (`canRandomlyTeleportTo`:
/// an enderman never lands on ground holding water). On landing the old
/// position moves along (`snapTo`), the motion stays, the navigation stops
/// (`PathfinderMob`), and entity event 46 draws the portal particles when
/// `show_particles` (a cat's morning-gift hop passes false).
pub fn random_teleport(
    m: &mut Mob,
    w: &MobWorld,
    target: Vec3,
    avoid: Option<&str>,
    show_particles: bool,
    events: &mut Vec<MobEvent>,
) -> bool {
    // WorldBorder.clampVec3ToBound keeps the target inside the border
    // (Mth.clamp, 1.0E-5F inside the far edges).
    let (x, z) = match w.border {
        Some(border) => {
            let [min_x, min_z, max_x, max_z] = border.bounds(0.0);
            let clamp = |v: f64, low: f64, high: f64| if v < low { low } else { v.min(high) };
            (
                clamp(target.x, min_x, max_x - f64::from(1.0e-5_f32)),
                clamp(target.z, min_z, max_z - f64::from(1.0e-5_f32)),
            )
        }
        None => (target.x, target.z),
    };
    let (bx, bz) = (x.floor_i32(), z.floor_i32());
    if !w.world.loaded(bx, bz) {
        return false;
    }
    let refused = |name: &str| avoid.is_some_and(|tag| w.has_tag(tag, name));
    let mut by = target.y.floor_i32();
    let mut ny = target.y;
    let ground = loop {
        if by <= w.world.bottom_y() {
            return false;
        }
        by -= 1;
        let name = w.block_name(bx, by, bz);
        if w.has_tag("minecraft:entities_can_teleport_to", name) {
            break name;
        }
        ny -= 1.0;
    };
    if refused(ground) {
        return false;
    }
    let half = f64::from(m.width()) / 2.0;
    let b = Aabb::new(
        Vec3::new(x - half, ny, z - half),
        Vec3::new(x + half, ny + f64::from(m.height()), z + half),
    );
    if !w.no_collision(b) {
        return false;
    }
    // LevelReader.containsAnyLiquid and findBlocksIn: the same closed range of
    // cells, from BlockPos.containing(min) to BlockPos.containing(max).
    let (lo, hi) = (b.min_position(), b.max_position());
    for cx in lo.x.floor_i32()..=hi.x.floor_i32() {
        for cy in lo.y.floor_i32()..=hi.y.floor_i32() {
            for cz in lo.z.floor_i32()..=hi.z.floor_i32() {
                if w.fluid(cx, cy, cz) != Fluid::None || refused(w.block_name(cx, cy, cz)) {
                    return false;
                }
            }
        }
    }
    // Enderman.canRandomlyTeleportTo: not onto ground that holds water
    // (a waterlogged slab, leaves or roots).
    if m.species() == super::Species::Enderman && w.fluid(bx, by, bz) == Fluid::Water {
        return false;
    }
    // Entity.teleportTo -> snapTo: the old position moves too, the motion stays.
    teleports::snap_to_with(m, Vec3::new(x, ny, z), w.section_writer.clone());
    m.ai.nav.stop();
    // `randomTeleport(..., showParticles, ...)` broadcasts entity event 46.
    if show_particles {
        events.push(MobEvent::EntityEvent {
            mob: m.id,
            event: 46,
            at: [m.position.x, m.position.y, m.position.z],
        });
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mobs::world::TestResources;
    /// `AgeableMob.isBaby` is `canBeABaby() && getAge() < 0`, and `Age` alone
    /// says nothing: the six ageable classes that override `canBeABaby` to
    /// false — `Frog`, `Parrot`, `ZombieNautilus`, `CamelHusk`, `Slime` and
    /// `MagmaCube` — stay adults, and so do the `PiglinBrute` (no `isBaby` of
    /// its own), the `Creeper` (outside the ageable tree) and the `Tadpole`,
    /// whose own age runs up from -24000 without it ever being a baby.
    ///
    /// Every one of them keeps its type's box, the plain 1.0 ± 0.2 voice and
    /// `getAgeScale`'s 1.0, where a cow with the same age takes
    /// `Cow.BABY_DIMENSIONS` (0.45 by 0.7, eyes at 0.69) and the 1.5 ± 0.2
    /// that `LivingEntity.getVoicePitch` gives a baby.
    #[test]
    fn a_negative_age_is_a_baby_only_where_can_be_a_baby_allows_it() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../.local/horizon-client")
            .join(horizon_core::VANILLA_VERSION);
        if !root.join("entity-types.json").exists() {
            return;
        }
        let types = super::super::MobTypes::load(&root).unwrap();
        // dims() narrows the type's box to f32 and widens it back.
        let adult = |id: &str| {
            let t = types.types.get(id).unwrap();
            (
                f64::from(t.width as f32),
                f64::from(t.height as f32),
                f64::from(t.eye_height as f32),
            )
        };
        for id in [
            "minecraft:parrot",
            "minecraft:tadpole",
            "minecraft:frog",
            "minecraft:zombie_nautilus",
            "minecraft:camel_husk",
            "minecraft:slime",
            "minecraft:magma_cube",
            "minecraft:piglin_brute",
            "minecraft:creeper",
        ] {
            let mut m = Mob::new(
                1,
                std::sync::Arc::new(types.types.get(id).unwrap().clone()),
                Vec3::ZERO,
                0.0,
            );
            m.extra.age = -24_000;
            assert!(!m.is_baby(), "{id}");
            assert_eq!(m.dims(), adult(id), "{id} keeps its type's box");
            let pitches: Vec<f32> = (0..64).map(|_| m.voice_pitch()).collect();
            assert!(
                pitches.iter().all(|p| (0.8..=1.2).contains(p)),
                "{id}: {pitches:?}"
            );
        }
        // The control: a cow at the same age is a baby in vanilla's box and
        // voice, and an adult again at age 0.
        let mut cow = Mob::new(
            1,
            std::sync::Arc::new(types.types.get("minecraft:cow").unwrap().clone()),
            Vec3::ZERO,
            0.0,
        );
        cow.extra.age = -24_000;
        assert!(cow.is_baby());
        assert_eq!(
            cow.dims(),
            (f64::from(0.45_f32), f64::from(0.7_f32), f64::from(0.69_f32))
        );
        let pitches: Vec<f32> = (0..64).map(|_| cow.voice_pitch()).collect();
        assert!(
            pitches.iter().all(|p| (1.3..=1.7).contains(p)),
            "{pitches:?}"
        );
        cow.extra.age = 0;
        assert!(!cow.is_baby());
        assert_eq!(cow.dims(), adult("minecraft:cow"));
        let pitches: Vec<f32> = (0..64).map(|_| cow.voice_pitch()).collect();
        assert!(
            pitches.iter().all(|p| (0.8..=1.2).contains(p)),
            "{pitches:?}"
        );
    }

    /// `LivingEntity.getJumpPower` multiplies the jump strength by the block jump factor of the
    /// block the mob stands on: honey halves a pig's jump, stone leaves it exactly its strength.
    #[test]
    #[ignore = "daily"]
    fn a_mob_jumps_by_the_jump_factor_of_the_block_under_it() {
        let build = |world: &mut crate::world::World,
                     registry: &horizon_world::registry::BlockRegistry| {
            world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(crate::chunk::Chunk::empty(0, 0)),
            );
            for (x, ground) in [(0, "minecraft:stone"), (2, "minecraft:honey_block")] {
                world
                    .set(x, 0, 0, registry.default_state(ground).unwrap())
                    .unwrap();
            }
        };
        crate::mobs::world::with_built_test_world(&[], build, |w, types| {
            let kind = std::sync::Arc::new(types.types["minecraft:pig"].clone());
            let strength = kind.jump_strength as f32;
            let mut m = Mob::new(1, kind, Vec3::new(0.5, 1.0, 0.5), 0.0);
            assert_eq!(m.jump_power(w).to_bits(), strength.to_bits());
            m.position.x = 2.5;
            assert_eq!(m.jump_power(w), strength * 0.5);
        });
    }

    /// `Entity.getLightProbePosition(partialTick)` for a living entity is
    /// `getEyePosition`: `getEyeHeight()` over `Mth.lerp(partialTick, xo, x)`.
    /// Horizon probed this tick's own position, so a mob walking into the next
    /// cell was drawn lit by that cell for the whole frame before it got there,
    /// and a falling one for a frame after it left.
    #[test]
    fn a_mob_probe_follows_the_frame() {
        let eye = 1.62;
        // Walking from x = 0.9 to 1.1: the eye is in the cell at 0 until the
        // frame reaches the boundary, and in the cell at 1 from there on.
        let walking = PresentationPose {
            previous: &Vec3::new(0.9, 64.0, 0.5),
            current: &Vec3::new(1.1, 64.0, 0.5),
        };
        assert_eq!(walking.eye_probe_cell(eye, 0.0), [0, 65, 0]);
        assert_eq!(walking.eye_probe_cell(eye, 0.5), [1, 65, 0]);
        assert_eq!(walking.eye_probe_cell(eye, 1.0), [1, 65, 0]);
        // Falling a block: the eye is at 71.62 at the start of the frame and
        // 70.62 at its end.
        let falling = PresentationPose {
            previous: &Vec3::new(0.5, 70.0, 0.5),
            current: &Vec3::new(0.5, 69.0, 0.5),
        };
        assert_eq!(falling.eye_probe_cell(eye, 0.0), [0, 71, 0]);
        assert_eq!(falling.eye_probe_cell(eye, 0.5), [0, 71, 0]);
        assert_eq!(falling.eye_probe_cell(eye, 1.0), [0, 70, 0]);
    }
    /// A pig dropped hard onto a block bounces by that block's restitution
    /// (`Entity.getBlockBounciness`): landing on a slime block sends it back
    /// up, landing on stone stops it dead. The same 8-block fall then costs the
    /// pig what the block's own `fallOn` allows (`Block.fallOn`): all 5 on
    /// stone, 1 on hay or honey, 0 on slime, 1 on a bed, and a stalagmite kills.
    #[test]
    fn a_mob_bounces_off_a_bouncy_block_and_not_off_stone() {
        let mut test_level = crate::health::TestLevel::new(0);
        let level = &mut test_level.level();
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../.local/horizon-client")
            .join(horizon_core::VANILLA_VERSION);
        let Some(resources) = TestResources::load(&root) else {
            return;
        };
        let registry = &resources.assets.registry;
        let types = &resources.types;
        let lid_openers = std::collections::HashMap::new();
        for (ground, bounces, health) in [
            ("minecraft:slime_block", true, 10.0),
            ("minecraft:stone", false, 5.0),
            ("minecraft:hay_block", false, 9.0),
            ("minecraft:honey_block", false, 9.0),
            ("minecraft:red_bed", true, 9.0),
            ("minecraft:pointed_dripstone", false, 0.0),
        ] {
            let air = registry.default_state("minecraft:air").unwrap();
            let mut world = crate::world::World::new(air, 0);
            world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(crate::chunk::Chunk::empty(0, 0)),
            );
            let floor = registry.default_state(ground).unwrap();
            for x in 0..=1 {
                for z in 0..=1 {
                    world.set(x, 0, z, floor).unwrap();
                }
            }
            let w = resources.world(&world, &[], &lid_openers);
            let kind = std::sync::Arc::new(types.types["minecraft:pig"].clone());
            let mut m = Mob::new(1, kind, Vec3::new(0.5, 1.0, 0.5), 0.0);
            // Falling faster than gravity, so the landing is hard enough.
            m.velocity = Vec3::new(0.0, -1.0, 0.0);
            m.fall_distance = 8.0;
            m.do_move(&w, level, &mut Vec::new(), &mut MoveGate::new());
            assert_eq!(m.health, health, "{ground}: health after an 8 block fall");
            assert!(
                m.vertical_collision_below,
                "{ground}: the pig lands on the block"
            );
            if bounces {
                assert!(
                    m.velocity.y > 0.0,
                    "{ground}: restitution sends the pig back up, got {}",
                    m.velocity.y
                );
            } else {
                assert!(
                    m.velocity.y <= 0.0,
                    "{ground}: no bounce, got {}",
                    m.velocity.y
                );
            }
        }
    }

    #[test]
    #[ignore = "daily"]
    fn mob_edge_bounce_uses_supporting_column() {
        let mut test_level = crate::health::TestLevel::new(0);
        let level = &mut test_level.level();
        let root = std::path::PathBuf::from(
            std::env::var_os("HORIZON_TEST_RESOURCES").expect("prepared resources"),
        );
        let resources = TestResources::load(&root).expect("prepared resources");
        let registry = &resources.assets.registry;
        let types = &resources.types;
        let lid_openers = std::collections::HashMap::new();
        for (ground, expected) in [("minecraft:slime_block", 1.0), ("minecraft:stone", 0.0)] {
            let air = registry.default_state("minecraft:air").unwrap();
            let mut world = crate::world::World::new(air, 0);
            world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(crate::chunk::Chunk::empty(0, 0)),
            );
            let floor = registry.default_state(ground).unwrap();
            world.set(0, 0, 0, floor).unwrap();
            world
                .set(1, 0, 0, registry.default_state("minecraft:stone").unwrap())
                .unwrap();
            let w = resources.world(&world, &[], &lid_openers);
            let kind = std::sync::Arc::new(types.types["minecraft:pig"].clone());
            let mut m = Mob::new(1, kind, Vec3::new(0.5, 1.0, 0.5), 0.0);
            m.position = Vec3::new(1.1, 1.0, 0.5);
            m.supporting = Some([0, 0, 0]);
            m.velocity = Vec3::new(0.0, -1.0, 0.0);
            assert_eq!(m.on_pos(0.2), [1, 0, 0]);
            assert_eq!(m.block_on_legacy(&w), [0, 0, 0]);
            m.restitute_movement(&w, level, Vec3::new(0.0, -1.0, 0.0), Vec3::ZERO);
            assert!(
                (m.velocity.y - expected).abs() < 1.0e-6,
                "{ground}: {}",
                m.velocity.y
            );
        }
    }

    /// `LivingEntity.travelInFluid` ends with
    /// `floatInLiquidWhileRidden(FluidTags.ENTITY_FLOATABLE)`: a mount that
    /// carries a passenger, is in `minecraft:can_float_while_ridden` and sits
    /// deeper in the water than its jump threshold gains 0.04 a tick upwards.
    /// That is what keeps a ridden horse and its rider afloat; an empty horse
    /// gets nothing and goes on sinking.
    #[test]
    fn a_ridden_horse_floats_in_deep_water() {
        let mut test_level = crate::health::TestLevel::new(0);
        let level = &mut test_level.level();
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../.local/horizon-client")
            .join(horizon_core::VANILLA_VERSION);
        let Some(resources) = TestResources::load(&root) else {
            return;
        };
        let registry = &resources.assets.registry;
        let types = &resources.types;
        let lid_openers = std::collections::HashMap::new();
        let air = registry.default_state("minecraft:air").unwrap();
        let water = registry.default_state("minecraft:water").unwrap();
        let mut world = crate::world::World::new(air, 0);
        world.chunks.insert(
            (0, 0),
            std::sync::Arc::new(crate::chunk::Chunk::empty(0, 0)),
        );
        for x in 4..=12 {
            for z in 4..=12 {
                for y in 63..=66 {
                    world.set(x, y, z, water).unwrap();
                }
            }
        }
        let w = resources.world(&world, &[], &lid_openers);
        let kind = std::sync::Arc::new(types.types["minecraft:horse"].clone());
        let mut sank = 0.0;
        let mut floated = 0.0;
        for ridden in [false, true] {
            let mut m = Mob::new(1, kind.clone(), Vec3::new(8.5, 64.0, 8.5), 0.0);
            if ridden {
                m.rider = Some(super::super::equine::Rider::default());
            }
            m.fluids.in_water = true;
            m.fluids.water = 1.0;
            m.travel(&w, level, Vec3::ZERO, &mut Vec::new());
            if ridden {
                floated = m.velocity.y;
            } else {
                sank = m.velocity.y;
            }
        }
        assert!(sank < 0.0, "an empty horse sinks, got {sank}");
        let lift = floated - sank;
        assert!(
            (lift - f64::from(0.04_f32)).abs() < 1.0e-9,
            "a ridden horse gains 0.04 a tick, got {lift}"
        );
        let packed_tags = std::collections::HashMap::from([(
            "minecraft:can_float_while_ridden".to_owned(),
            std::collections::HashSet::from(["minecraft:pig".to_owned()]),
        )]);
        let packed = MobWorld {
            entity_tags: Some(&packed_tags),
            ..w.clone()
        };
        let pig_kind = std::sync::Arc::new(types.types["minecraft:pig"].clone());
        let mut pig_float = |w: &MobWorld| {
            let mut pig = Mob::new(2, pig_kind.clone(), Vec3::new(8.5, 64.0, 8.5), 0.0);
            pig.rider = Some(super::super::equine::Rider::default());
            pig.fluids.in_water = true;
            pig.fluids.water = 1.0;
            pig.travel(w, level, Vec3::ZERO, &mut Vec::new());
            pig.velocity.y
        };
        let pig_sank = pig_float(&w);
        let pig_floated = pig_float(&packed);
        assert!(
            pig_sank < 0.0,
            "a ridden pig sinks with the game's own tag, got {pig_sank}"
        );
        assert!(
            (pig_floated - pig_sank - f64::from(0.04_f32)).abs() < 1.0e-9,
            "the pack's can_float_while_ridden lifts a ridden pig by 0.04"
        );
    }

    /// `Entity.collide` takes `getEntityCollisions` too: a zombie dropping
    /// onto a living shulker or a happy ghast held still (a player on its
    /// back) lands on it; a dead shulker, a happy ghast that is not held, or
    /// a ghastling lets it through (`canBeCollidedWith`).
    #[test]
    fn a_falling_mob_lands_on_a_shulker_or_a_held_happy_ghast() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../.local/horizon-client")
            .join(horizon_core::VANILLA_VERSION);
        let Some(resources) = TestResources::load(&root) else {
            return;
        };
        let registry = &resources.assets.registry;
        let types = &resources.types;
        let lid_openers = std::collections::HashMap::new();
        let air = registry.default_state("minecraft:air").unwrap();
        let mut world = crate::world::World::new(air, 0);
        world.chunks.insert(
            (0, 0),
            std::sync::Arc::new(crate::chunk::Chunk::empty(0, 0)),
        );
        let mut lent = crate::health::LentLevel::take(&mut world);
        let mob = |id: u32, kind: &str, at: Vec3| {
            Mob::new(id, std::sync::Arc::new(types.types[kind].clone()), at, 0.0)
        };
        // Where a zombie starting 3 blocks above `below`'s top ends after 20
        // falling moves, with `below` in the mobs it sees.
        let mut landing = |below: &Mob| -> f64 {
            let others = [below.seen(None, &crate::items::Items::empty())];
            let w = MobWorld {
                day_time: 6000,
                difficulty: super::super::spawning::LocalDifficulty::new(2, 6000, 0, 0.0),
                ..resources.world(&world, &others, &lid_openers)
            };
            let top = below.bounds().max_position().y;
            let mut zombie = mob(1, "minecraft:zombie", Vec3::new(8.5, top + 3.0, 8.5));
            for _ in 0..20 {
                zombie.velocity = Vec3::new(0.0, -0.5, 0.0);
                zombie.do_move(
                    &w,
                    &mut DamageLevel::lent(
                        &world,
                        registry,
                        &mut lent,
                        w.items,
                        None,
                        &crate::health::DamageHooks::NONE,
                    ),
                    &mut Vec::new(),
                    &mut MoveGate::new(),
                );
            }
            zombie.position.y - top
        };
        let mut shulker = mob(2, "minecraft:shulker", Vec3::new(8.5, 64.0, 8.5));
        assert_eq!(landing(&shulker), 0.0, "a living shulker holds it up");
        shulker.health = 0.0;
        assert!(landing(&shulker) < -5.0, "a dead shulker does not");
        let mut ghast = mob(3, "minecraft:happy_ghast", Vec3::new(8.5, 64.0, 8.5));
        assert!(
            landing(&ghast) < -5.0,
            "a happy ghast left alone is not solid"
        );
        ghast.extra.counter = 10;
        assert_eq!(
            landing(&ghast),
            0.0,
            "held still, its back holds the zombie"
        );
        let mut ghastling = mob(4, "minecraft:happy_ghast", Vec3::new(8.5, 64.0, 8.5));
        super::super::finalize::set_baby(&mut ghastling, true);
        ghastling.extra.counter = 10;
        assert!(landing(&ghastling) < -5.0, "a ghastling never is");
    }

    /// `LivingEntity.aiStep` calls `travel` and only then
    /// `applyEffectsFromBlocks`, so the lift of a bubble column is added after
    /// the water's drag and is not scaled by it. A pig 1.0 high in a column of
    /// two blocks of water takes the plain water velocity from `travel`, and
    /// the lift (0.06 for each column block its box touches) on top of it.
    #[test]
    #[ignore = "daily"]
    fn a_bubble_column_lifts_a_mob_after_travel_not_inside_it() {
        let mut test_level = crate::health::TestLevel::new(0);
        let level = &mut test_level.level();
        let mut run = |column: bool| {
            let mut out = None;
            let build =
                |world: &mut crate::world::World,
                 registry: &horizon_world::registry::BlockRegistry| {
                    world.chunks.insert(
                        (0, 0),
                        std::sync::Arc::new(crate::chunk::Chunk::empty(0, 0)),
                    );
                    let stone = registry.default_state("minecraft:stone").unwrap();
                    let water = registry.default_state("minecraft:water").unwrap();
                    let mut lift = registry
                        .state(registry.default_state("minecraft:bubble_column").unwrap())
                        .unwrap()
                        .clone();
                    lift.properties.insert("drag".into(), "false".into());
                    let lift = registry.resolve(&lift).unwrap();
                    for x in 0..=2 {
                        for z in 0..=2 {
                            world.set(x, 0, z, stone).unwrap();
                            for y in 1..=6 {
                                world.set(x, y, z, water).unwrap();
                            }
                        }
                    }
                    if column {
                        for y in 1..=6 {
                            world.set(1, y, 1, lift).unwrap();
                        }
                    }
                };
            crate::mobs::world::with_built_test_world(&[], build, |w, types| {
                let kind = std::sync::Arc::new(types.types["minecraft:iron_golem"].clone());
                let mut m = Mob::new(1, kind, Vec3::new(1.5, 2.0, 1.5), 0.0);
                m.fluids.in_water = true;
                m.fluids.water = 1.0;
                m.travel(w, level, Vec3::ZERO, &mut Vec::new());
                let after_travel = m.velocity.y;
                m.apply_effects_from_blocks(w, &mut Vec::new());
                out = Some((after_travel, m.velocity.y));
            });
            out
        };
        let (Some((plain, _)), Some((travelled, lifted))) = (run(false), run(true)) else {
            return;
        };
        assert_eq!(
            travelled, plain,
            "travel alone does not take the column's lift"
        );
        // The golem's 2.7 high box touches three column blocks (y 2, 3, 4).
        assert!(
            (lifted - plain - 3.0 * 0.06).abs() < 1.0e-9,
            "three column blocks lift it by 0.18 after the drag, got {}",
            lifted - plain
        );
    }

    /// `Entity.move`'s last step, `getBlockSpeedFactor`: a mob sliding on soul
    /// sand (0.4) or honey (0.4) keeps 40% of its horizontal speed each move,
    /// on stone it keeps all of it, and its vertical speed is untouched.
    #[test]
    #[ignore = "daily"]
    fn a_mob_on_soul_sand_or_honey_is_slowed_by_the_move() {
        let mut test_level = crate::health::TestLevel::new(0);
        let level = &mut test_level.level();
        for (block, factor) in [
            ("minecraft:stone", 1.0),
            ("minecraft:soul_sand", 0.4),
            ("minecraft:honey_block", 0.4),
        ] {
            let build =
                |world: &mut crate::world::World,
                 registry: &horizon_world::registry::BlockRegistry| {
                    world.chunks.insert(
                        (0, 0),
                        std::sync::Arc::new(crate::chunk::Chunk::empty(0, 0)),
                    );
                    let id = registry.default_state(block).unwrap();
                    for x in 0..=4 {
                        for z in 0..=2 {
                            world.set(x, 0, z, id).unwrap();
                        }
                    }
                };
            crate::mobs::world::with_built_test_world(&[], build, |w, types| {
                let kind = std::sync::Arc::new(types.types["minecraft:zombie"].clone());
                let mut m = Mob::new(1, kind, Vec3::new(0.5, 1.0, 1.5), 0.0);
                m.on_ground = true;
                m.velocity = Vec3::new(0.2, 0.0, 0.0);
                m.do_move(w, level, &mut Vec::new(), &mut MoveGate::new());
                let expected = f64::from(factor as f32) * 0.2;
                assert!(
                    (m.velocity.x - expected).abs() < 1.0e-9,
                    "{block}: velocity.x {} expected {expected}",
                    m.velocity.x
                );
            });
        }
    }

    /// `Entity.collectColliders`: the world border's wall stops a mob's move
    /// as it stops the player's (#7080). A border of size 10 around (8, 8)
    /// has its east wall at x = 13.
    #[test]
    #[ignore = "daily"]
    fn the_world_border_stops_a_mob() {
        let mut test_level = crate::health::TestLevel::new(0);
        let level = &mut test_level.level();
        let border =
            horizon_core::geometry::border::BorderGeometry::new([8.0, 8.0], 10.0, 29_999_984)
                .unwrap();
        let build = |world: &mut crate::world::World,
                     _: &horizon_world::registry::BlockRegistry| {
            world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(crate::chunk::Chunk::empty(0, 0)),
            );
        };
        crate::mobs::world::with_built_test_world(&[], build, |w, types| {
            let kind = std::sync::Arc::new(types.types["minecraft:pig"].clone());
            let mut east_edge = [0.0; 2];
            for (i, bordered) in [false, true].into_iter().enumerate() {
                let w = MobWorld {
                    goal_host: None,
                    live_mobs: None,
                    border: bordered.then_some(&border),
                    ..w.clone()
                };
                // 1.5 blocks east from x = 11.5: past the wall at 13 if nothing stops it.
                let mut m = Mob::new(1, kind.clone(), Vec3::new(11.5, 64.0, 8.5), 0.0);
                m.velocity = Vec3::new(1.5, 0.0, 0.0);
                m.do_move(&w, level, &mut Vec::new(), &mut MoveGate::new());
                east_edge[i] = m.bounds().max_position().x;
                assert_eq!(m.horizontal_collision, bordered);
            }
            assert!(
                east_edge[0] > 13.0,
                "no border: the pig walks on, {east_edge:?}"
            );
            assert!(
                (east_edge[1] - 13.0).abs() < 1.0e-7,
                "the pig's east side stops on the wall at x = 13, {east_edge:?}"
            );
        });
    }

    /// `LivingEntity.checkFallDamage`'s dust: nothing within the safe distance,
    /// `150 * min(0.2 + power / 15, 2.5)` block particles beyond it.
    #[test]
    fn a_landing_throws_up_dust_by_the_power_of_the_fall() {
        // Within the safe distance of 3, or by a hair over it: power 0.
        assert_eq!(landing_dust_count(2.5, 3.0), None);
        assert_eq!(landing_dust_count(3.0, 3.0), None);
        // A fall of 7: power 4, 150 * (0.2 + 4 / 15) = 70.
        assert_eq!(landing_dust_count(7.0, 3.0), Some(70));
        // A long fall is capped at 150 * 2.5.
        assert_eq!(landing_dust_count(60.0, 3.0), Some(375));
        // A mob that takes no fall damage still has a safe distance of its own.
        assert_eq!(landing_dust_count(7.0, 10.0), None);
    }
    /// Over the block it lands on the dust starts at the mob; straddling
    /// into another column it is pulled to that block's near edge.
    #[test]
    fn landing_dust_is_pulled_to_the_block_it_landed_on() {
        let on = Vec3::new(4.3, 65.0, 7.6);
        assert_eq!(landing_dust_at(on, [4, 64, 7]), on);
        // The mob stands over block (4, 7) but its feet block is (5, 7).
        let straddling = landing_dust_at(Vec3::new(5.1, 65.0, 7.5), [4, 64, 7]);
        assert_eq!(straddling, Vec3::new(5.0, 65.0, 7.5));
    }
    /// `LivingEntity.getDimensions` is `getDefaultDimensions(pose).scale(
    /// getScale())` on every living entity, not only on a player or mannequin
    /// whose pose sets the box (`Avatar.POSES`): a cow's `EntityType.COW` box
    /// (0.9 x 1.4, its eyes at 1.3) at `minecraft:scale` 2 is 1.8 x 2.8 with
    /// the eyes at 2.6, and the box `Mob.bounds` hands the hitbox raycast, the
    /// attack range and the leash pins grows with it.
    #[test]
    fn a_scale_attribute_grows_every_living_entitys_box() {
        let close = |a: f64, b: f64| (a - b).abs() < 1e-6;
        let mut cow = Mob::new(1, crate::mobs::sensor_scan_tests::kind(), Vec3::ZERO, 0.0);
        let (w, h, e) = cow.dims();
        assert!(
            close(w, 0.9) && close(h, 1.4) && close(e, 1.3),
            "no scale: {w}x{h}x{e}"
        );
        cow.extra.model_scale = 2.0;
        let (w, h, e) = cow.dims();
        assert!(
            close(w, 1.8) && close(h, 2.8) && close(e, 2.6),
            "scale 2: {w}x{h}x{e}"
        );
        let b = cow.bounds();
        assert!(
            close(b.min_position().x, -0.9)
                && close(b.max_position().x, 0.9)
                && close(b.max_position().y, 2.8),
            "scale 2 box: {b:?}"
        );
        // `RangedAttribute("attribute.name.scale", 1.0, 0.0625, 16.0)`: its
        // floor shrinks the cow to 0.05625 x 0.0875, eyes at 0.08125.
        cow.extra.model_scale = 0.0625;
        let (w, h, e) = cow.dims();
        assert!(
            close(w, 0.05625) && close(h, 0.0875) && close(e, 0.08125),
            "scale 0.0625: {w}x{h}x{e}"
        );
    }
    /// `LivingEntity.getDimensions` answers a sleeping entity with
    /// `SLEEPING_DIMENSIONS` before it ever reaches `getScale`: a sleeper's
    /// 0.2 box and eye height stay 0.2 whatever its `minecraft:scale`.
    #[test]
    fn a_sleeping_mob_keeps_its_bed_box_unscaled() {
        use crate::mobs::Species;
        let mut kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
        kind.id = "minecraft:villager".into();
        kind.species = Species::Villager;
        let mut villager = Mob::new(1, std::sync::Arc::new(kind), Vec3::ZERO, 0.0);
        // Villager.sleeping: the bed's facing code, not 0.
        villager.extra.ints[1] = 1;
        villager.extra.model_scale = 4.0;
        let (w, h, e) = villager.dims();
        let close = |a: f64, b: f64| (a - b).abs() < 1e-6;
        assert!(
            close(w, 0.2) && close(h, 0.2) && close(e, 0.2),
            "asleep: {w}x{h}x{e}"
        );
    }
    /// `LivingEntity.sanitizeScale`: a shulker takes at most 3 and a happy
    /// ghast at most 1, and the box takes the capped value (`EntityType.SHULKER`
    /// is 1 x 1 with its eyes at 0.5).
    #[test]
    fn a_species_caps_the_scale_it_takes() {
        use crate::mobs::Species;
        let mob = |id: &str, species: Species| {
            let mut kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
            kind.id = id.into();
            kind.species = species;
            (kind.width, kind.height, kind.eye_height) = (1.0, 1.0, 0.5);
            Mob::new(1, std::sync::Arc::new(kind), Vec3::ZERO, 0.0)
        };
        let mut shulker = mob("minecraft:shulker", Species::Shulker);
        shulker.extra.model_scale = 4.0;
        assert_eq!(shulker.model_scale(), 3.0);
        let (w, h, e) = shulker.dims();
        let close = |a: f64, b: f64| (a - b).abs() < 1e-6;
        assert!(
            close(w, 3.0) && close(h, 3.0) && close(e, 1.5),
            "shulker: {w}x{h}x{e}"
        );
        let mut ghast = mob("minecraft:happy_ghast", Species::HappyGhast);
        ghast.extra.model_scale = 2.0;
        assert_eq!(ghast.model_scale(), 1.0);
        // Every other species takes the attribute as it came.
        let mut cow = mob("minecraft:cow", Species::Cow);
        cow.extra.model_scale = 4.0;
        assert_eq!(cow.model_scale(), 4.0);
    }
    /// `Sniffer.jumpFromGround`: a hop the move control asked for, taken from
    /// nearly standing still, carries the sniffer a tenth of a block along its
    /// yaw (`moveRelative(0.1F, (0, 0, 1))`). A sniffer that already moves, one
    /// the move control did not ask to move, and every other species keep the
    /// hop they had.
    #[test]
    #[ignore = "daily"]
    fn a_sniffers_hop_from_a_standstill_carries_it_forward() {
        use crate::mobs::Species;
        let sniffer = |speed: f64, sideways: f64| {
            let mut kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
            kind.id = "minecraft:sniffer".into();
            kind.species = Species::Sniffer;
            kind.jump_strength = 0.42;
            let mut m = Mob::new(1, std::sync::Arc::new(kind), Vec3::new(0.5, 64.0, 0.5), 0.0);
            // `MoveControl.getSpeedModifier` and the speed it moves at.
            m.ai.mov.speed_modifier = speed;
            m.velocity = Vec3::new(0.0, 0.0, sideways);
            m
        };
        // Yaw 0 faces south (+z), so the nudge lands on z.
        let hop = |m: &mut Mob| {
            let mut jumped = false;
            if crate::mobs::world::with_test_world(&[], |w, _| m.jump_from_ground(w)) {
                jumped = true;
            }
            jumped
        };
        let mut m = sniffer(1.0, 0.0);
        if !hop(&mut m) {
            return;
        }
        assert!(
            (m.velocity.z - 0.1).abs() < 1.0e-6 && m.velocity.x.abs() < 1.0e-6,
            "the hop goes forward: {:?}",
            m.velocity
        );
        assert!(m.velocity.y > 0.0, "and it is still a hop");
        // Already moving sideways: `horizontalDistanceSqr` is over the 0.01.
        let mut moving = sniffer(1.0, 0.2);
        assert!(hop(&mut moving));
        assert!(
            (moving.velocity.z - 0.2).abs() < 1.0e-6,
            "{:?}",
            moving.velocity
        );
        // The move control wanted nothing this tick.
        let mut still = sniffer(0.0, 0.0);
        assert!(hop(&mut still));
        assert_eq!(still.velocity.z, 0.0);
        // No other species gets the nudge.
        let mut kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
        kind.jump_strength = 0.42;
        let mut cow = Mob::new(1, std::sync::Arc::new(kind), Vec3::new(0.5, 64.0, 0.5), 0.0);
        cow.ai.mov.speed_modifier = 1.0;
        assert!(hop(&mut cow));
        assert_eq!(cow.velocity.z, 0.0);
    }

    /// #8140: `LivingEntity.handleOnClimbable` slows any mob in vines, not
    /// only a spider on a wall. A cow let go at rest moves before gravity
    /// pulls it: 0, then 0.0784, then 0.155232 in open air ((v - 0.08) *
    /// 0.98); in vines each move down from the third on is held to 0.15F,
    /// and the fall distance, reset before each move, is that one move.
    #[test]
    #[ignore = "daily"]
    fn a_mob_in_vines_slides_down_slowly() {
        let mut test_level = crate::health::TestLevel::new(0);
        let level = &mut test_level.level();
        let mut run = |vines: bool| {
            let mut out = None;
            let build =
                |world: &mut crate::world::World,
                 registry: &horizon_world::registry::BlockRegistry| {
                    let stone = registry.default_state("minecraft:stone").unwrap();
                    let mut vine = registry
                        .state(registry.default_state("minecraft:vine").unwrap())
                        .unwrap()
                        .clone();
                    vine.properties.insert("south".into(), "true".into());
                    let vine = registry.resolve(&vine).unwrap();
                    world.chunks.insert(
                        (0, 0),
                        std::sync::Arc::new(crate::chunk::Chunk::empty(0, 0)),
                    );
                    world.set(1, 0, 1, stone).unwrap();
                    for y in 1..=12 {
                        world.set(1, y, 2, stone).unwrap();
                        if vines {
                            world.set(1, y, 1, vine).unwrap();
                        }
                    }
                };
            crate::mobs::world::with_built_test_world(&[], build, |w, types| {
                let kind = std::sync::Arc::new(types.types["minecraft:cow"].clone());
                let mut m = Mob::new(1, kind, Vec3::new(1.5, 10.0, 1.5), 0.0);
                m.on_ground = false;
                let mut drops = Vec::new();
                for _ in 0..12 {
                    let before = m.position.y;
                    m.travel(w, level, Vec3::ZERO, &mut Vec::new());
                    drops.push(before - m.position.y);
                }
                out = Some((drops, m.fall_distance));
            });
            out
        };
        let (Some((open, open_fall)), Some((vines, vine_fall))) = (run(false), run(true)) else {
            return;
        };
        assert!(
            (open[2] - 0.155232).abs() < 1.0e-6,
            "open air, tick 3: {open:?}"
        );
        assert!(
            open[11] > 0.5 && open_fall > 3.0,
            "open air keeps speeding up: {open:?}"
        );
        let limit = f64::from(0.15f32);
        for (tick, drop) in vines.iter().enumerate().skip(2) {
            assert!(
                (drop - limit).abs() < 1.0e-9,
                "vines, tick {}: {vines:?}",
                tick + 1
            );
        }
        // Reset before the move, then the move's own drop: never more.
        assert!(
            (vine_fall - limit).abs() < 1.0e-9,
            "the vines reset the fall each tick, got {vine_fall}"
        );
    }

    /// `LivingEntity.onClimbable`: `isFallFlying` in a block of
    /// `#minecraft:can_glide_through` (vines) answers false before the
    /// climbable test; a ladder is not in that tag, so a glider still holds
    /// on to it.
    #[test]
    #[ignore = "daily"]
    fn a_gliding_mob_passes_through_vines_but_not_a_ladder() {
        let build = |world: &mut crate::world::World,
                     registry: &horizon_world::registry::BlockRegistry| {
            world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(crate::chunk::Chunk::empty(0, 0)),
            );
            let vine = registry.default_state("minecraft:vine").unwrap();
            let ladder = registry.default_state("minecraft:ladder").unwrap();
            world.set(1, 5, 1, vine).unwrap();
            world.set(3, 5, 1, ladder).unwrap();
        };
        crate::mobs::world::with_built_test_world(&[], build, |w, types| {
            let kind = std::sync::Arc::new(types.types["minecraft:zombie"].clone());
            for (x, block, gliding_holds) in [(1.5, "vine", false), (3.5, "ladder", true)] {
                let mut m = Mob::new(1, kind.clone(), Vec3::new(x, 5.0, 1.5), 0.0);
                assert!(m.on_climbable(w), "{block}: climbable when not gliding");
                m.extra.fall_flying = true;
                assert_eq!(m.on_climbable(w), gliding_holds, "{block}: while gliding");
            }
        });
    }
    #[test]
    #[ignore = "daily"]
    fn damaging_mob_fall_plays_block_fall_sound() {
        let ran = crate::mobs::world::with_built_test_world(
            &[],
            |world, registry| {
                world.chunks.insert(
                    (0, 0),
                    std::sync::Arc::new(crate::chunk::Chunk::empty(0, 0)),
                );
                for (x, block) in [(0, "minecraft:stone"), (1, "minecraft:oak_planks")] {
                    world
                        .set(x, 0, 0, registry.default_state(block).unwrap())
                        .unwrap();
                }
            },
            |w, types| {
                for (x, block_sound) in [
                    (0.5, "minecraft:block.stone.fall"),
                    (1.5, "minecraft:block.wood.fall"),
                ] {
                    let kind = std::sync::Arc::new(types.types["minecraft:zombie"].clone());
                    let mut mob = Mob::new(1, kind, Vec3::new(x, 1.0, 0.5), 0.0);
                    mob.fall_distance = 5.0;
                    let mut events = Vec::new();
                    mob.fall_on_block(
                        w,
                        &mut crate::health::TestLevel::new(0).level(),
                        &mut events,
                    );
                    assert!(
                        matches!(events.as_slice(), [MobEvent::Sound("entity.hostile.small_fall", _, 1.0, 1.0), MobEvent::SourcedSoundId(id, mod_api::SoundSource::Hostile, _, 0.5, 0.75), ..] if id == block_sound),
                        "{events:?}"
                    );
                }
            },
        );
        // Without the vanilla data under .local/horizon-client the world
        // cannot be built: the test has nothing to check.
        assert!(ran, "vanilla data is missing");
    }

    /// `Entity.applyMovementEmissionAndPlaySound` asks `getMovementEmission`:
    /// a squid, a glow squid and a bat answer `EVENTS`, so a beached squid
    /// flopping across stone sends the `minecraft:step` game event and no
    /// sound, where a sheep walking the same block is heard at the block's
    /// step volume times 0.15. A silverfish's own `playStepSound` names
    /// `entity.silverfish.step` and is never heard either, and a shulker, whose
    /// emission is `NONE`, sends nothing at all.
    #[test]
    #[ignore = "daily"]
    fn a_squid_and_a_bat_step_without_a_sound() {
        let build = |world: &mut crate::world::World,
                     registry: &horizon_world::registry::BlockRegistry| {
            world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(crate::chunk::Chunk::empty(0, 0)),
            );
            let id = registry.default_state("minecraft:stone").unwrap();
            for x in 0..=8 {
                for z in 0..=8 {
                    world.set(x, 0, z, id).unwrap();
                }
            }
        };
        crate::mobs::world::with_built_test_world(&[], build, |w, types| {
            // One step's worth of walking: 2 blocks times the 0.6 factor, over
            // the 1.0 the first step waits for.
            let walk = |id: &str| {
                let kind = std::sync::Arc::new(types.types[id].clone());
                let mut m = Mob::new(1, kind, Vec3::new(0.5, 1.0, 0.5), 0.0);
                m.on_ground = true;
                m.supporting = Some([0, 0, 0]);
                let mut events = Vec::new();
                m.movement_emission(w, Vec3::new(2.0, 0.0, 0.0), &mut events);
                events
            };
            let heard = |events: &[MobEvent]| {
                events.iter().find_map(|e| match e {
                    MobEvent::Sound(sound, _, volume, pitch) => Some((*sound, *volume, *pitch)),
                    _ => None,
                })
            };
            let stepped = |events: &[MobEvent]| {
                events
                    .iter()
                    .any(|e| matches!(e, MobEvent::GameEvent { event, .. } if *event == "minecraft:step"))
            };
            for quiet in ["minecraft:squid", "minecraft:glow_squid", "minecraft:bat"] {
                let events = walk(quiet);
                assert_eq!(heard(&events), None, "{quiet} is silent");
                assert!(stepped(&events), "{quiet} still sends the step event");
            }
            // A silverfish asks for its own step sound and its type's emission
            // never plays it.
            let events = walk("minecraft:silverfish");
            assert_eq!(heard(&events), None);
            assert!(stepped(&events));
            // The same walk from a type whose emission is ALL is heard.
            let events = walk("minecraft:sheep");
            assert_eq!(heard(&events), Some(("entity.sheep.step", 0.15, 1.0)));
            // Shulker.getMovementEmission is NONE: not even the event.
            let events = walk("minecraft:shulker");
            assert_eq!(heard(&events), None);
            assert!(!stepped(&events), "a shulker emits nothing");
        });
    }

    /// #9058: `LivingEntity.getJumpPower` calculates
    /// `jump_strength * multiplier * getBlockJumpFactor() + getJumpBoostPower()`.
    /// On honey blocks the jump factor is 0.5, halving the jump impulse.
    /// Jump Boost effects add 0.1 * (amplifier + 1.0).
    #[test]
    #[ignore = "daily"]
    fn living_jump_power_respects_honey_block_and_jump_boost() {
        let build = |world: &mut crate::world::World,
                     registry: &horizon_world::registry::BlockRegistry| {
            let stone = registry.default_state("minecraft:stone").unwrap();
            let honey = registry.default_state("minecraft:honey_block").unwrap();
            world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(crate::chunk::Chunk::empty(0, 0)),
            );
            // Stone column at (0, 0, 0)
            world.set(0, 0, 0, stone).unwrap();
            // Honey column at (2, 0, 0)
            world.set(2, 0, 0, honey).unwrap();
        };
        let ran = crate::mobs::world::with_built_test_world(&[], build, |w, types| {
            let cow_kind = std::sync::Arc::new(types.types["minecraft:cow"].clone());

            // 1. Baseline: On normal block (stone, factor 1.0) with no effects, jump power matches m.attrs.jump_strength.
            let mut on_stone = Mob::new(1, cow_kind.clone(), Vec3::new(0.5, 1.0, 0.5), 0.0);
            on_stone.jump_from_ground(w);
            assert!(
                (on_stone.velocity.y - 0.42).abs() < 1.0e-5,
                "stone baseline velocity.y"
            );

            // 2. Blocked negative / Reduction on honey: On honey block (jump factor 0.5), jump power is halved.
            let mut on_honey = Mob::new(2, cow_kind.clone(), Vec3::new(2.5, 1.0, 0.5), 0.0);
            on_honey.jump_from_ground(w);
            assert!(
                (on_honey.velocity.y - 0.21).abs() < 1.0e-5,
                "honey reduced velocity.y"
            );

            let mut boosted_0 = Mob::new(3, cow_kind.clone(), Vec3::new(0.5, 1.0, 0.5), 0.0);
            boosted_0.extra.effects.push(crate::mobs::StoredEffect::new(
                "minecraft:jump_boost",
                200,
                0,
            ));
            boosted_0.jump_from_ground(w);
            assert!((boosted_0.velocity.y - 0.52).abs() < 1.0e-5);

            // 3. Edge / Special case: Combined honey block + jump boost.
            let mut combined = Mob::new(5, cow_kind.clone(), Vec3::new(2.5, 1.0, 0.5), 0.0);
            combined.extra.effects.push(crate::mobs::StoredEffect::new(
                "minecraft:jump_boost",
                200,
                1,
            ));
            combined.jump_from_ground(w);
            assert!((combined.velocity.y - 0.41).abs() < 1.0e-5);

            // Custom modified attribute (e.g. 0.80) on honey with jump boost 0 (0.1)
            let mut custom_attr = Mob::new(6, cow_kind, Vec3::new(2.5, 1.0, 0.5), 0.0);
            custom_attr.attrs.jump_strength = 0.80;
            custom_attr
                .extra
                .effects
                .push(crate::mobs::StoredEffect::new(
                    "minecraft:jump_boost",
                    200,
                    0,
                ));
            custom_attr.jump_from_ground(w);
            assert!((custom_attr.velocity.y - 0.50).abs() < 1.0e-5);

            let slime_kind = std::sync::Arc::new(types.types["minecraft:slime"].clone());

            let mut slime_honey = Mob::new(8, slime_kind, Vec3::new(2.5, 1.0, 0.5), 0.0);
            slime_honey.jump_from_ground(w);
            assert!(
                (slime_honey.velocity.y - 0.21).abs() < 1.0e-5,
                "slime jump on honey"
            );

            let magma_kind = std::sync::Arc::new(types.types["minecraft:magma_cube"].clone());
            let mut magma_honey = Mob::new(9, magma_kind, Vec3::new(2.5, 1.0, 0.5), 0.0);
            magma_honey.extra.size = 2; // boost = 2 * 0.1 = 0.2
            magma_honey.jump_from_ground(w);
            // 0.42 * 0.5 + 0.2 = 0.41
            assert!(
                (magma_honey.velocity.y - 0.41).abs() < 1.0e-5,
                "magma cube jump on honey"
            );
        });
        assert!(ran, "built test world ran");
    }

    /// `LivingEntity.getFlyingSpeed`: a horse its player steers (saddled, ridden) moves
    /// through the air at a tenth of its speed; riderless or unsaddled at 0.02.
    #[test]
    fn a_steered_mount_moves_through_the_air_at_a_tenth_of_its_speed() {
        let mut kind = crate::mobs::sensor_scan_tests::kind();
        std::sync::Arc::make_mut(&mut kind).species = super::super::Species::Horse;
        let mut m = Mob::new(1, kind, Vec3::ZERO, 0.0);
        // Flying speed needs only the hook context, not prepared vanilla resources.
        let context = crate::test_resources::server_loop_context();
        m.ai.speed = 0.3;
        assert_eq!(m.flying_speed(context), 0.02, "no rider");
        m.rider = Some(super::super::equine::Rider::default());
        assert_eq!(m.flying_speed(context), 0.02, "unsaddled");
        m.extra.set_saddled(true);
        assert_eq!(m.flying_speed(context), 0.3_f32 * 0.1);
    }

    #[test]
    fn jump_boost_and_attribute_store_control_mob_safe_fall_distance() {
        use horizon_world::attributes::{Modifier, Operation, entity::Catalog};
        use std::sync::Arc;

        let mut kind = crate::mobs::sensor_scan_tests::kind();
        let ty = Arc::make_mut(&mut kind);
        ty.id = "minecraft:pig".into();
        ty.safe_fall_distance = 3.0;

        // Without Jump Boost, a 4-block fall hurts by 1 and throws landing dust.
        let mut plain = Mob::new(1, kind.clone(), Vec3::ZERO, 0.0);
        plain.attrs.max_health = 10.0;
        plain.health = 10.0;
        let context = crate::test_resources::server_loop_context();
        let mut test_level = crate::health::TestLevel::new(0);
        let level = &mut test_level.level();
        let mut events = Vec::new();
        assert_eq!(plain.safe_fall_distance(), 3.0);
        assert!(landing_dust_count(4.0, plain.safe_fall_distance()).is_some());
        assert!(plain.cause_fall_damage_at(
            context,
            level,
            4.0,
            1.0,
            &mut events,
            None,
            horizon_world::block_landing::LandingDamage::Fall,
        ));
        assert_eq!(plain.health, 9.0);

        // With Jump Boost I (amp 0, +1 safe_fall_distance), a 4-block fall is safe
        // (no damage and no landing dust), while a 5-block fall hurts by 1.
        let mut boosted = Mob::new(2, kind.clone(), Vec3::ZERO, 0.0);
        boosted.attrs.max_health = 10.0;
        boosted.health = 10.0;
        boosted.add_effect("minecraft:jump_boost", 200, 0);
        assert_eq!(boosted.safe_fall_distance(), 4.0);
        assert!(landing_dust_count(4.0, boosted.safe_fall_distance()).is_none());
        assert!(!boosted.cause_fall_damage_at(
            context,
            level,
            4.0,
            1.0,
            &mut events,
            None,
            horizon_world::block_landing::LandingDamage::Fall,
        ));
        assert_eq!(boosted.health, 10.0);
        assert!(boosted.cause_fall_damage_at(
            context,
            level,
            5.0,
            1.0,
            &mut events,
            None,
            horizon_world::block_landing::LandingDamage::Fall,
        ));
        assert_eq!(boosted.health, 9.0);

        // Attribute store base + multiplicative modifier combines with Jump Boost's
        // ADD_VALUE bonus before multiplication: (5.0 + 2.0) * (1.0 + 0.5) = 10.5.
        let bits = |v: f64| format!("{:016x}", v.to_bits());
        let catalog = Arc::new(
            Catalog::from_json(&serde_json::json!({
                "data_version": horizon_world::DATA_VERSION,
                "attributes": [{
                    "id": "minecraft:safe_fall_distance",
                    "default": bits(3.0),
                    "min": bits(-1024.0),
                    "max": bits(1024.0),
                    "syncable": true
                }],
                "entities": {"minecraft:pig": {"minecraft:safe_fall_distance": bits(3.0)}}
            }))
            .unwrap(),
        );
        let mut map = catalog.create("minecraft:pig").unwrap();
        let key = catalog.id("minecraft:safe_fall_distance").unwrap();
        map.edit(key, |value, observer| {
            value.set_base_value(5.0, observer).unwrap();
            value
                .add_permanent(
                    Modifier::new("test:mul", 0.5, Operation::AddMultipliedTotal).unwrap(),
                    observer,
                )
                .unwrap();
        });
        let mut custom = Mob::new(3, kind, Vec3::ZERO, 0.0);
        custom.attrs.max_health = 10.0;
        custom.health = 10.0;
        custom.extra.armor_attributes = Some(Box::new(map));
        custom.add_effect("minecraft:jump_boost", 200, 1);
        assert_eq!(custom.safe_fall_distance(), 10.5);
        assert!(!custom.cause_fall_damage_at(
            context,
            level,
            10.0,
            1.0,
            &mut events,
            None,
            horizon_world::block_landing::LandingDamage::Fall,
        ));
        assert_eq!(custom.health, 10.0);
    }
    /// The impulse waiver (`setIgnoreFallDamageFromCurrentImpulse`): a fall
    /// counts only below the impact point while the grace runs, the whole
    /// fall counts again once the grace has run out, and a landing at or
    /// below the impact point ends the context. Safe fall distance 3.
    #[test]
    fn an_impulse_waiver_credits_only_the_fall_below_its_impact() {
        use std::sync::Arc;
        let mut kind = crate::mobs::sensor_scan_tests::kind();
        Arc::make_mut(&mut kind).id = "minecraft:pig".into();
        let context = crate::test_resources::server_loop_context();
        let mut test_level = crate::health::TestLevel::new(0);
        let level = &mut test_level.level();
        let mut events = Vec::new();
        let mut fall = |m: &mut Mob, distance: f64, health: f32, events: &mut Vec<MobEvent>| {
            m.health = health;
            // Each fall is a fresh landing, not a hit inside the last one's
            // hurt cooldown (which would eat the overlapping damage).
            m.invulnerable = 0;
            m.last_hurt = 0.0;
            assert!(m.cause_fall_damage_at(
                context,
                level,
                distance,
                1.0,
                events,
                None,
                horizon_world::block_landing::LandingDamage::Fall,
            ));
        };
        // Within grace: a 15-block fall struck at y=10 credits 10 below it:
        // floor(10 - 3) = 7 damage, and the hurt ends the context.
        let mut waived = Mob::new(1, kind.clone(), Vec3::ZERO, 0.0);
        waived.attrs.max_health = 30.0;
        waived.set_ignore_fall_damage(true, Some(Vec3::new(0.0, 10.0, 0.0)));
        assert_eq!(waived.impulse_grace_time, 40);
        fall(&mut waived, 15.0, 30.0, &mut events);
        assert_eq!(
            waived.health, 23.0,
            "only the credited 10 below the impact hurt"
        );
        assert_eq!(waived.impulse_impact_pos, None, "a hurting landing ends it");
        // Past grace (the tick counted it down): vanilla still caps this
        // fall at the impact point and drops the context in the same call,
        // so the next fall counts whole: floor(15 - 3) = 12.
        let mut expired = Mob::new(2, kind.clone(), Vec3::ZERO, 0.0);
        expired.attrs.max_health = 30.0;
        expired.set_ignore_fall_damage(true, Some(Vec3::new(0.0, 10.0, 0.0)));
        expired.impulse_grace_time = 0;
        fall(&mut expired, 15.0, 30.0, &mut events);
        assert_eq!(
            expired.health, 23.0,
            "this fall is still capped at the impact"
        );
        assert_eq!(
            expired.impulse_impact_pos, None,
            "the expired context is dropped"
        );
        fall(&mut expired, 15.0, 23.0, &mut events);
        assert_eq!(
            expired.health, 11.0,
            "the next fall counts whole past the grace"
        );
        // Landing at the impact point: nothing below it to credit, no hurt,
        // and the context ends.
        let mut landed = Mob::new(3, kind, Vec3::ZERO, 0.0);
        landed.attrs.max_health = 30.0;
        landed.health = 30.0;
        landed.set_ignore_fall_damage(true, Some(Vec3::new(0.0, 0.0, 0.0)));
        assert!(!landed.cause_fall_damage_at(
            context,
            level,
            15.0,
            1.0,
            &mut events,
            None,
            horizon_world::block_landing::LandingDamage::Fall,
        ));
        assert_eq!(landed.health, 30.0);
        assert_eq!(
            landed.impulse_impact_pos, None,
            "landing clears the context"
        );
        assert_eq!(landed.impulse_grace_time, 0);
    }
}

#[path = "living/fluid_heights.rs"]
mod fluid_heights;
pub mod section_writes;
#[cfg(test)]
#[path = "living/size_answer_tests.rs"]
mod size_answer_tests;
pub mod teleports;

#[cfg(test)]
mod fall_break_tests;
#[cfg(test)]
mod farmland_event_tests;
#[cfg(test)]
#[path = "living_tests.rs"]
mod fluid_interaction_tests;
#[cfg(test)]
mod fluid_measure_tests;

#[cfg(test)]
#[path = "living_amethyst_tests.rs"]
mod amethyst_tests;
#[cfg(test)]
#[path = "climbable_player_push_tests.rs"]
mod climbable_player_push_tests;
#[cfg(test)]
#[path = "living_climbable_tests.rs"]
mod climbable_tests;
#[cfg(test)]
#[path = "egg_chick_fudge_tests.rs"]
mod egg_chick_fudge_tests;
#[cfg(test)]
#[path = "horse_fall_sound_tests.rs"]
mod horse_fall_sound_tests;
#[cfg(test)]
#[path = "ice_friction_tests.rs"]
mod ice_friction_tests;
#[cfg(test)]
#[path = "movement_scan_tests.rs"]
mod movement_scan_tests;
#[cfg(test)]
#[path = "name_tag_nbt_tests.rs"]
mod name_tag_nbt_tests;
#[cfg(test)]
#[path = "splash_sound_tests.rs"]
mod splash_sound_tests;

#[cfg(test)]
mod solid_entity_tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn mob_collides_with_solid_general_entity_and_skips_own_nested_passenger() {
        let mut ran = false;
        let mut blocked_x = 0.0;
        let mut free_x = 0.0;
        let mut carrier_x = 0.0;
        crate::mobs::world::with_built_test_world(
            &[],
            |world, registry| {
                let stone = registry.default_state("minecraft:stone").unwrap();
                for cx in -1..1 {
                    for cz in -1..1 {
                        world
                            .chunks
                            .insert((cx, cz), Arc::new(crate::chunk::Chunk::empty(cx, cz)));
                    }
                }
                for x in -4..4 {
                    for z in -4..4 {
                        world.set(x, 1, z, stone).unwrap();
                    }
                }
            },
            |w, types| {
                ran = true;
                let kind = Arc::new(types.types["minecraft:pig"].clone());
                let box_ahead =
                    Aabb::new(Vec3::new(1.375, 2.0, 0.375), Vec3::new(1.625, 2.375, 0.625));
                let solid = [(42u32, None, box_ahead)];
                let mut blocked_world = w.clone();
                blocked_world.solid_entities = &solid;

                let mut mob = Mob::new(1, Arc::clone(&kind), Vec3::new(0.5, 2.0, 0.5), 0.0);
                mob.velocity = Vec3::new(1.5, 0.0, 0.0);
                let mut events = Vec::new();
                let mut test_level = crate::health::TestLevel::new(0);
                let mut level = test_level.level();
                let mut gate = MoveGate::default();
                mob.do_move(&blocked_world, &mut level, &mut events, &mut gate);
                blocked_x = mob.position.x;

                let mut free_mob = Mob::new(2, Arc::clone(&kind), Vec3::new(0.5, 2.0, 0.5), 0.0);
                free_mob.velocity = Vec3::new(1.5, 0.0, 0.0);
                let mut gate = MoveGate::default();
                free_mob.do_move(w, &mut level, &mut events, &mut gate);
                free_x = free_mob.position.x;

                // A collidable general entity riding this mob (directly or via an
                // intermediate passenger, so its root vehicle is this mob's id)
                // must not stop its own vehicle.
                let nested_passenger = [(43u32, Some(3u32), box_ahead)];
                let mut carrier_world = w.clone();
                carrier_world.solid_entities = &nested_passenger;
                let mut carrier = Mob::new(3, kind, Vec3::new(0.5, 2.0, 0.5), 0.0);
                carrier.velocity = Vec3::new(1.5, 0.0, 0.0);
                let mut gate = MoveGate::default();
                carrier.do_move(&carrier_world, &mut level, &mut events, &mut gate);
                carrier_x = carrier.position.x;
            },
        );
        if !ran {
            return;
        }
        assert!(
            blocked_x < free_x - 0.5,
            "collidable general entity should stop a moving mob (blocked_x={blocked_x}, free_x={free_x})"
        );
        assert!(
            (carrier_x - free_x).abs() < 1.0e-6,
            "a mob must not collide with its own indirect collidable passenger (carrier_x={carrier_x}, free_x={free_x})"
        );
    }
}
