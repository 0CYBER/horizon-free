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
    geometry::{Aabb, Vec3},
    position::BlockPos,
    random::RandomSource,
};
use horizon_world::attributes::entity::Catalog;
use horizon_world::native_load_context::{LoopContext, LoopSide};
use horizon_world::{
    block_landing::{LandingDamage, LandingEntityKind},
    entity_fluid::{CurrentAccumulator, CurrentTarget, ModFluidImmersion},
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
mod dimensions;
mod fall;
#[path = "living/fluid_heights.rs"]
mod fluid_heights;
mod fluids;
mod motion;
pub mod section_writes;
pub mod teleports;
mod travel;

pub use dimensions::PresentationPose;
#[cfg(test)]
use fall::{landing_dust_at, landing_dust_count};
pub use fluids::client_water_splash;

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
    /// The mod fluid the mob is deepest in, of those that act on entities: no water to the game,
    /// but the mob moves in it as in water.
    pub modded: Option<ModFluidImmersion>,
    /// The eyes are in a mod fluid that acts on entities.
    pub eye_in_modded: bool,
    /// The eyes are in a mod fluid that drowns.
    pub eye_in_drowning: bool,
}
/// The flows a mob's box touches, summed by fluid.
#[derive(Default)]
pub struct Currents {
    water: CurrentAccumulator,
    lava: CurrentAccumulator,
    /// Each mod fluid that pushes entities.
    modded: Vec<(FluidKind, CurrentAccumulator)>,
}
impl Currents {
    /// Where the flow of a `kind` block goes, if it pushes entities.
    fn of(&mut self, kind: FluidKind) -> Option<&mut CurrentAccumulator> {
        match kind {
            FluidKind::Empty => None,
            FluidKind::Water | FluidKind::FlowingWater => Some(&mut self.water),
            FluidKind::Lava | FluidKind::FlowingLava => Some(&mut self.lava),
            FluidKind::Mod(_) | FluidKind::ModFlowing(_) => {
                if kind.mod_flow_scale() == 0.0 {
                    return None;
                }
                let at = self.modded.iter().position(|(k, _)| k.same_family(kind));
                let at = at.unwrap_or_else(|| {
                    self.modded.push((kind, CurrentAccumulator::default()));
                    self.modded.len() - 1
                });
                Some(&mut self.modded[at].1)
            }
        }
    }
}
impl Fluids {
    /// No water, lava or mod fluid that acts on entities in the box, and no boat interaction: the
    /// dry state `update_fluids` leaves with no current, splash or fall reset to repeat.
    fn is_dry(&self) -> bool {
        self.boat.is_none()
            && !self.in_water
            && !self.in_lava
            && self.modded.is_none()
            && !self.eye_in_modded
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
    /// box: the flow of every fluid block it touches, summed (a thin fluid
    /// layer scales its flow down).
    fn fluid_currents(&self, bounds: Aabb) -> Currents {
        let base_y = bounds.min_position().y;
        let b = bounds.deflate(Vec3::new(0.001, 0.001, 0.001));
        let (lo, hi) = (b.min_position(), b.max_position());
        let mut scene = FlowScene(self);
        let mut currents = Currents::default();
        for x in lo.x.floor_i32()..=(hi.x.ceil() as i32 - 1) {
            for y in lo.y.floor_i32()..=(hi.y.ceil() as i32 - 1) {
                for z in lo.z.floor_i32()..=(hi.z.ceil() as i32 - 1) {
                    let p = BlockPos::new(x, y, z);
                    let state = self.fluid_tables.fluid(self.world.block(x, y, z));
                    let Some(current) = currents.of(state.kind()) else {
                        continue;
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
        currents
    }
    /// `Entity.updateFluidInteraction`'s pushes for an entity fluids push
    /// (`isPushedByFluid`) with the box `bounds`: its `velocity` after the
    /// fluids' currents (`EntityFluidInteraction.applyCurrentTo`).
    pub fn pushed_by_currents(&self, bounds: Aabb, velocity: Vec3) -> Vec3 {
        self.apply_fluid_currents(&self.fluid_currents(bounds), velocity)
    }
    /// `EntityFluidInteraction.applyCurrentTo` for the currents a scan
    /// accumulated: each fluid's push on `velocity`.
    fn apply_fluid_currents(&self, currents: &Currents, mut velocity: Vec3) -> Vec3 {
        let lava_scale = if self.dimension_type.fast_lava {
            0.007
        } else {
            0.0023333333333333335
        };
        let mut total = currents
            .water
            .impulse(false, 0.014)
            .add_vector(currents.lava.impulse(false, lava_scale));
        for (kind, current) in &currents.modded {
            total = total.add_vector(current.impulse(false, kind.mod_flow_scale()));
        }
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
mod fall_break_tests;
#[cfg(test)]
mod farmland_event_tests;
#[cfg(test)]
#[path = "living_tests.rs"]
mod fluid_interaction_tests;
#[cfg(test)]
mod fluid_measure_tests;
#[cfg(test)]
#[path = "living/size_answer_tests.rs"]
mod size_answer_tests;
#[cfg(test)]
mod tests;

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
