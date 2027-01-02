//! `Entity`: what every kind in the game's entity lists answers to, so a system
//! can treat them alike and only write down where vanilla's kinds differ.
//!
//! Default methods follow vanilla's `Entity`; a kind overrides one only where
//! its vanilla class does. [`EntityHandle`] names one entity by list and index,
//! so a system can walk handles and reach each entity after other borrows of
//! `Game` end. The walk allocates nothing and dispatch is static: hot paths pay
//! no vtable. A new kind is one line in `entity_lists!` and one `impl Entity`.

use super::commands::Target;
use super::persist::ChunkKey;
use super::{FallingBlock, Game, general::GeneralRow};
use super::{
    boats::Boat, fireworks::Rocket, minecarts::Minecart, tnt::PrimedTnt, trident::ThrownTrident,
};
use horizon_client::entities::{
    ArmorStand, Cushion, ExperienceOrb, ItemEntity, ItemFrame, Painting,
};
use horizon_client::entity_rules::EntityRules;
use horizon_client::join_seq::Joined as _;
use horizon_client::join_seq::{JoinSeq, ListStamp};
use horizon_client::mobs::{Mob, Species};
use horizon_client::projectiles::{Projectile, ProjectileKind};
use horizon_core::geometry::{Aabb, Direction, Vec3};
use horizon_core::nbt::Tag;
use horizon_core::position::BlockPos;
use horizon_world::{level::data::PushReaction, move_gate::MoveGate, piston_push};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

/// Assign a stored owner's delayed id at its existing allocation point.
/// Kinds without a lifetime slot pass None; a bound owner must keep its id.
pub(super) fn assign_stored_id(
    next: &mut u32,
    id: &mut u32,
    lifetime: Option<&horizon_mod_runtime::attachments::AttachmentLifetime>,
) -> u32 {
    debug_assert!(*id != 0 || lifetime.is_none_or(|slot| !slot.is_bound()));
    super::lan_entities::assign_entity_id(next, id)
}

/// What `Entity.thunderHit` does to a kind: it sets the entity on fire and
/// calls `hurtServer(lightning_bolt, 5)`, so a kind whose `hurtServer` does
/// nothing (projectiles, rockets, TNT, falling blocks, armor stands here) stays
/// untouched. A strike runs the stages in this order.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ThunderHit {
    Untouched,
    /// Burns, takes 5 damage, and the kinds with their own `thunderHit` change.
    Mob,
    /// `ShulkerBullet.hurtServer`: the bullet is destroyed with hurt effects.
    Projectile,
    /// `VehicleEntity.hurtServer`: 5 x 10 is over the 40 that destroys it.
    Vehicle,
    /// `ExperienceOrb.hurtServer`: 5 damage off 5 health.
    Orb,
    /// `ItemEntity.hurtServer`: burns up unless fire resistant.
    Item,
}

/// A blast push added to a velocity, guarded against non-finite results:
/// a push with any non-finite component, or a sum with any non-finite
/// component (finite + finite overflowing to infinity included), is
/// rejected whole and the existing velocity stands. `None` for a rejected
/// push, so callers apply (and report) only a push that was accepted.
pub(in crate::game) fn finite_velocity_add(current: Vec3, push: Vec3) -> Option<Vec3> {
    if !push.is_finite() {
        return None;
    }
    let summed = current.add_vector(push);
    summed.is_finite().then_some(summed)
}

/// What a blast knows about itself, for the entities in its reach to answer.
#[derive(Clone, Copy)]
pub(super) struct Blast {
    /// `VehicleEntity.ignoreExplosion`: a mob's blast, with mob griefing off.
    pub(super) vehicles_ignore: bool,
    /// `ItemEntity.ignoreExplosion` (`shouldAffectBlocklikeEntities`).
    pub(super) items_ignore: bool,
    /// The exploding mob, which `getEntities(source, box)` leaves out.
    pub(super) spared: Option<u32>,
}

pub(super) trait Entity: EntityRules {
    /// The kind's serializer overlays its object-owned attachments itself (for
    /// recursive object trees); the common save walk must not encode them twice.
    const SERIALIZES_ATTACHMENTS: bool = false;

    /// `Entity.getId`.
    fn id(&self) -> u32;
    fn position(&self) -> Vec3;
    fn position_mut(&mut self) -> &mut Vec3;
    fn set_position(&mut self, position: Vec3) {
        *self.position_mut() = position;
    }
    /// Where it stood when the last tick began (`Entity.lastKnownPosition`'s
    /// reading): `position - previous_position` is `computeSpeed`.
    fn previous_position(&self) -> Vec3;
    /// `Entity.getDeltaMovement`.
    fn velocity(&self) -> Vec3;
    fn velocity_mut(&mut self) -> &mut Vec3;
    fn current_fall_distance(&self) -> f64;
    /// `Entity.stuckSpeedMultiplier`, absent on bodies with no stuck state.
    fn stuck_multiplier(&self) -> Vec3 {
        Vec3::ZERO
    }
    fn stuck_multiplier_mut(&mut self) -> Option<&mut Vec3> {
        None
    }
    /// `Entity.resetFallDistance`: how far it has fallen is forgotten, so its next landing
    /// hurts it as a step does. Required, so a new kind states whether it keeps a fall distance.
    fn reset_fall_distance(&mut self);
    /// `Entity.getYRot` and `getXRot`: yaw, pitch.
    fn rotation(&self) -> [f32; 2];
    /// The rotation part of `Entity.teleportSetPosition`: `setYRot`, `setXRot`
    /// (clamped to -90..90), then `setOldRot`.
    fn set_rotation(&mut self, rotation: [f32; 2]);
    fn bounds(&self) -> Aabb;
    /// What a selector finds this entity as (`@e`), or `None` for one it cannot
    /// name yet. Required, so a new kind states which.
    fn selector_target(&self) -> Option<Target>;
    /// The entity type id a native mod's join hook names (`minecraft:oak_boat`).
    fn native_type(&self) -> Cow<'static, str>;
    /// Whether this live entity is eligible to be serialized into its chunk's entity file.
    fn saves_in_chunk(&self) -> bool {
        !self.is_removed()
    }
    /// Saves entity `index` of this kind into its chunk's entity list: the
    /// chunk and the NBT when it lies in `keys` and is saved with its chunk.
    /// Required, so a new kind states how it saves.
    fn save_nbt(
        game: &mut Game<'_>,
        index: usize,
        keys: &HashSet<ChunkKey>,
    ) -> Option<(ChunkKey, Tag)>;
    /// Loads a saved entity whose type id is `kind` as this kind and joins it to
    /// the world, or hands `tag` back when `kind` is not one this kind loads.
    /// Required, so a new kind states how it loads: it cannot be saved and then
    /// dropped silently on the way back in.
    fn load_nbt(
        game: &mut Game<'_>,
        kind: &str,
        uuid: Option<[i32; 4]>,
        player_uuid: Option<[i32; 4]>,
        tag: Tag,
        transferred: &mut Option<super::entity_initialization::TransferredEntityState>,
    ) -> Result<(), Tag>;

    fn on_ground(&self) -> bool {
        false
    }
    /// `Entity.maxUpStep`.
    fn get_step_height(&self) -> f32 {
        0.0
    }
    fn is_alive(&self) -> bool {
        true
    }
    /// `Entity.isRemoved`.
    fn is_removed(&self) -> bool {
        false
    }
    /// `Entity.isSpectator` (a player in spectator mode).
    fn is_spectator(&self) -> bool {
        false
    }
    /// `instanceof LivingEntity`.
    fn is_living(&self) -> bool {
        false
    }
    /// `Entity.isIgnoringBlockTriggers`.
    fn is_ignoring_block_triggers(&self) -> bool {
        false
    }
    /// Whether it presses plates and tripwires: `getEntitiesOfClass` skips
    /// removed entities, and the block's predicate skips the ones above.
    fn triggers_blocks(&self) -> bool {
        !self.is_removed() && !self.is_ignoring_block_triggers()
    }
    /// Whether `tick_contacts` sends the blocks in its box to `entityInside`
    /// (`applyEffectsFromBlocks`). A kind that function sweeps another way, or
    /// whose tick skips that step, says no.
    fn sweeps_blocks_inside(&self) -> bool {
        true
    }
    /// Whether its tick goes straight to its new place with `setPos`, not
    /// along each axis in turn with `Entity.move`.
    fn moves_by_set_pos(&self) -> bool {
        false
    }
    /// `Entity.thunderHit` for this kind.
    fn thunder_hit(&self) -> ThunderHit {
        ThunderHit::Untouched
    }
    /// The box a lightning strike tests against.
    fn thunder_bounds(&self) -> Aabb {
        self.bounds()
    }
    /// `Entity.ignoreExplosion`: the blast neither hurts nor pushes it. Also
    /// answers for what `getEntities(source, box)` never lists: the exploding
    /// mob, and the dead.
    fn ignores_explosion(&self, _blast: &Blast) -> bool {
        false
    }
    /// Whether a burst of wind moves it: what `Entity.push` moves, unless the
    /// kind says otherwise.
    fn pushed_by_wind(&self) -> bool {
        self.pushed_by_explosion()
    }
    /// Whether `Entity.push` moves it. An arrow in the ground, a wind charge and
    /// an armour stand (`explosion_breaks_decorations` takes those) stay put.
    fn pushed_by_explosion(&self) -> bool {
        true
    }
    /// `ServerExplosion.hurtEntities`: the share of the push a `LivingEntity`
    /// resists (`EXPLOSION_KNOCKBACK_RESISTANCE`); nothing for the rest.
    fn explosion_knockback_resistance(
        &self,
        _cx: &super::living_attributes::AttributeReads<'_>,
    ) -> f64 {
        0.0
    }
    /// The box the blast casts its rays at: `getSeenPercent`.
    fn explosion_box(&self) -> Aabb {
        self.bounds()
    }
    /// How far above its feet `pushFromExplosion` aims: `getEyeHeight`, which
    /// defaults to 0.85 of the box.
    fn explosion_eye_height(&self) -> f64 {
        let b = self.explosion_box();
        f64::from((b.max_position().y - b.min_position().y) as f32 * 0.85f32)
    }
    /// Whether this kind can still be waiting for its tick when a projectile
    /// ticks, though it joined before it (items, orbs, falling blocks and
    /// primed TNT tick between batches in `game/world/ordered_tick.rs`).
    fn ticks_after_projectiles(&self) -> bool {
        false
    }
    /// Whether one that joined since the last spawn packets ticks in the late
    /// ordered pass, after them (primed TNT and falling blocks; orbs do not).
    fn waits_for_spawn_packet(&self) -> bool {
        false
    }
    /// `Entity.push` with the explosion's knockback.
    fn push_from_explosion(&mut self, push: Vec3) {
        let v = self.velocity_mut();
        if let Some(summed) = finite_velocity_add(*v, push) {
            *v = summed;
        }
    }
    /// `Entity.isSupportedBy`.
    fn is_supported_by(&self, pos: BlockPos) -> bool {
        self.move_support() == Some(pos)
    }
    /// `Entity.mainSupportingBlockPos` for bodies with nonliving movement.
    fn move_support(&self) -> Option<BlockPos> {
        None
    }
    fn refresh_move_support(
        &mut self,
        _scene: &mut horizon_client::collisions::SceneCollisions,
        _movement: Option<Vec3>,
    ) {
    }
    /// `Entity.getEyeY`, where `updateFluidHeightAndDoFluidPushing` reads the
    /// eye's fluid; the top of the box unless a kind sets it.
    fn fluid_eye_y(&self) -> f64 {
        self.bounds().max_position().y
    }
    /// `Entity.updateFluidInteraction`: its water and lava heights
    /// (`(0, 0)` for a kind that is not pushed by fluid), and the current of
    /// each fluid added to its velocity. One body for every kind.
    fn push_by_fluid(
        &mut self,
        world: &horizon_client::world::World,
        fluids: &horizon_client::motion::FluidResources,
        context: &horizon_world::native_load_context::LoopContext,
    ) -> (f64, f64) {
        if !self.is_pushed_by_fluid() {
            return (0.0, 0.0);
        }
        let (bounds, at, eye) = (self.bounds(), self.position(), self.fluid_eye_y());
        let (water, lava, _) = horizon_client::entities::update_entity_fluids(
            bounds,
            at,
            eye,
            self.velocity_mut(),
            world,
            fluids,
            context,
        );
        (water, lava)
    }
    /// `BubbleColumnBlock.entityInside` through `applyEffectsFromBlocks`: a
    /// column lifts or drags every kind alike.
    fn push_by_bubble_column(
        &mut self,
        world: &horizon_client::world::World,
        registry: &horizon_world::registry::BlockRegistry,
        facts: &horizon_client::blocks::BlockFacts,
        collision: &horizon_world::block_collision::BlockCollisionRegistry,
    ) -> bool {
        self.push_by_bubble_column_over(world, registry, facts, collision, |_| {})
    }
    /// [`Entity::push_by_bubble_column`], telling `surface` the position of
    /// each column block it lies in (for the bubbles at the top).
    fn push_by_bubble_column_over(
        &mut self,
        world: &horizon_client::world::World,
        registry: &horizon_world::registry::BlockRegistry,
        facts: &horizon_client::blocks::BlockFacts,
        collision: &horizon_world::block_collision::BlockCollisionRegistry,
        surface: impl FnMut(BlockPos),
    ) -> bool {
        let bounds = self.bounds();
        horizon_client::motion::bubble_column_push_over(
            world,
            registry,
            facts,
            collision,
            bounds,
            self.velocity_mut(),
            surface,
        )
    }
    /// `Entity.getPistonPushReaction`.
    fn get_piston_push_reaction(&self) -> PushReaction {
        PushReaction::PushPull
    }
    /// Width and height of the box a portal sweep follows, or None for a kind
    /// the game does not carry through portals (so far falling blocks; fishing
    /// hooks are off the walk, and `FishingHook.canUsePortal` is false in
    /// vanilla).
    fn portal_size(&self) -> Option<(f32, f32)> {
        None
    }
    /// The box a portal sweep follows at `position` (`Entity.getBoundingBox`).
    /// The default is the box [`Self::portal_size`] describes; a kind whose
    /// real box differs from its dimensions (an open shulker) overrides it.
    fn portal_bounds(&self, position: Vec3) -> Option<Aabb> {
        let (width, height) = self.portal_size()?;
        let half = f64::from(width) / 2.0;
        Some(Aabb::new(
            Vec3::new(position.x - half, position.y, position.z - half),
            Vec3::new(
                position.x + half,
                position.y + f64::from(height),
                position.z + half,
            ),
        ))
    }
    /// Whether [`Self::portal_size`] is Some, without working the size out (a
    /// mob's depends on its age, scale and pose).
    fn sweeps_portals(&self) -> bool {
        self.portal_size().is_some()
    }
    /// `Entity.canUsePortal(false)` for a kind in `portal_size`. A kind that
    /// cannot stays tracked, so its cooldown and process run out.
    fn can_use_portal(&self, _game: &Game<'_>) -> bool {
        true
    }
    /// A boat or minecart.
    fn is_vehicle(&self) -> bool {
        false
    }
    /// The kinds that move before the others' portal pass, so theirs opens the
    /// tick: `Entity.baseTick` handles the portal before the entity moves.
    fn portal_opens_tick(&self) -> bool {
        self.is_vehicle()
    }
    /// Whether movement applies portal block effects before Entity's base tick.
    fn portal_after_move(&self) -> bool {
        false
    }
    /// Whether it also handles a portal it entered right after its move, on top
    /// of its base tick's before it (`ShulkerBullet.tick`).
    fn portal_again_after_move(&self) -> bool {
        false
    }
    /// Where it stood at the start of its tick, for the kinds that store it
    /// (None: `portals.before` has it).
    fn portal_from(&self) -> Option<Vec3> {
        None
    }
    /// Whether this tick's movement can have entered a portal block: a stuck
    /// arrow or a trident in the ground that did not move enters none.
    fn portal_sweeps(&self) -> bool {
        true
    }
    /// Whether it enters the portals on its way, not only the ones where its
    /// move ended.
    fn portal_on_the_way(&self, _game: &Game<'_>) -> bool {
        true
    }
    /// `Entity.noPhysics` between ticks: its moves pass through the blocks,
    /// and a shulker's lid leaves it be. `stored` is the value a mod wrote for
    /// a kind that keeps no field of its own (`EntityMemory.no_physics`); None
    /// when none was written, so the kind answers its own default.
    fn no_physics(&self, stored: Option<bool>) -> bool {
        stored.unwrap_or(false)
    }
    /// Apply this kind's resolved movement after the invocation's gate is armed.
    /// Every entity kind states how it moves; family ticks resolve through
    /// the same gate in their own movement path.
    fn move_entity(&mut self, gate: &mut MoveGate, movement: Vec3);
    /// Bounds for `AbstractArrow.shouldFall` after a non-SELF piston move.
    fn piston_release_bounds(&self) -> Option<Aabb> {
        None
    }
    fn release_after_piston(&mut self, _no_block_collision: bool) {}
    /// `setOnGroundWithMovement` at the end of a piston's or shulker lid's
    /// `Entity.move`, for the kinds that keep the flag: on a server it runs
    /// for every push, sideways ones and those the collision turned away included.
    fn set_piston_on_ground(&mut self, _on_ground: bool) {}
    /// `Entity.setOnGround` from outside the entity's own move (`/tp`'s
    /// `TeleportCommand.performTeleport`); kinds that keep no ground flag ignore it.
    fn set_on_ground(&mut self, _on_ground: bool) {}
    /// `Entity.setOnGround` does not supply a movement for a horizontal retry.
    fn set_ground_with_support(
        &mut self,
        scene: &mut horizon_client::collisions::SceneCollisions,
        on_ground: bool,
    ) {
        self.set_on_ground(on_ground);
        self.refresh_move_support(scene, None);
    }
    /// `PistonMovingBlockEntity.causeBounce`: a slime block sets the velocity
    /// along the movement axis.
    fn piston_slime_bounce(&mut self, movement: Direction) {
        let velocity = self.velocity_mut();
        *velocity = piston_push::bounce_velocity(movement, *velocity);
    }
}

#[path = "entity/list_borrows.rs"]
mod list_borrows;
pub(super) use list_borrows::entity_lists_of;
pub(crate) use list_borrows::{borrow_level_list, borrow_lists};

include!("entity/render_bounds.rs");
include!("entity/inside_walk.rs");
include!("entity/lists.rs");
include!("entity/save_load.rs");
include!("entity/impls.rs");

#[cfg(test)]
#[path = "entity/render_bounds_tests.rs"]
mod render_bounds_tests;

#[cfg(test)]
#[path = "entity/dropped_item_eye_height_tests.rs"]
mod dropped_item_eye_height_tests;

#[cfg(test)]
#[path = "entity/no_gravity_stand_tests.rs"]
mod no_gravity_stand_tests;

#[cfg(test)]
#[path = "entity/portal_bounds_tests.rs"]
mod portal_bounds_tests;

#[cfg(test)]
#[path = "entity/load_claim_tests.rs"]
mod load_claim_tests;

#[cfg(test)]
#[path = "entity/trident_selector_tests.rs"]
mod trident_selector_tests;

#[cfg(test)]
#[path = "entity/restore_tests.rs"]
mod restore_tests;

#[cfg(test)]
#[path = "entity/passing_walk_tests.rs"]
mod passing_walk_tests;

#[cfg(test)]
#[path = "entity/join_order_tests.rs"]
mod join_order_tests;

#[cfg(test)]
#[path = "entity/set_rotation_tests.rs"]
mod set_rotation_tests;

#[cfg(test)]
#[path = "entity/scoped_edit_tests.rs"]
mod scoped_edit_tests;

#[cfg(test)]
#[path = "entity/taken_pass_tests.rs"]
pub(in crate::game) mod taken_pass_tests;
