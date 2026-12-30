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
    /// Whether `tick_blocks` sends the blocks in its box to `entityInside`
    /// (`applyEffectsFromBlocks`). A kind that function sweeps another way, or
    /// whose tick skips that step, says no.
    fn sweeps_blocks_inside(&self) -> bool {
        true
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
        collision: &horizon_world::block_collision::BlockCollisionRegistry<'_>,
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
        collision: &horizon_world::block_collision::BlockCollisionRegistry<'_>,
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

/// Bounds and identity needed by the render occlusion culler. Moving renderers
/// use interpolated entity bounds; attached entities use their own world bounds.
pub(super) trait RenderEntityBounds {
    fn render_id(&self) -> u32;
    fn render_bounds(&self, alpha: f64) -> Aabb;
    fn render_glowing(&self, game: &Game<'_>) -> bool {
        game.tracked_entity_glowing(self.render_id())
    }
}

impl RenderEntityBounds for Mob {
    fn render_id(&self) -> u32 {
        self.id
    }

    fn render_bounds(&self, alpha: f64) -> Aabb {
        // Keep models with large independent appendages on the old envelope:
        // their tentacles and wings can extend several blocks past the entity
        // dimensions. Equipment and custom rendering bypass this pre-check at
        // the call site.
        let (width, height, _) = self.awake_dims();
        let at = self.presentation_pose().position(alpha as f32);
        if matches!(
            self.species(),
            Species::Guardian | Species::ElderGuardian | Species::Phantom
        ) {
            // The model's root scales its appendages too (the elder guardian
            // uses 2.35), so the margin must grow along with the model.
            let root_scale = self.kind.model.pose[6..]
                .iter()
                .copied()
                .map(f32::abs)
                .fold(1.0, f32::max);
            let radius = width.max(height) * 2.5 + 3.0 * f64::from(root_scale * self.model_scale());
            return Aabb::of_size(at, Vec3::new(radius * 2.0, radius * 2.0, radius * 2.0));
        }

        // Vanilla's ordinary models can rotate their head, limbs and death
        // pose beyond the collision box. This envelope covers those poses while
        // remaining close to the rendered mesh for the common upright mobs.
        // A few quadruped death and riding poses reach several blocks past
        // their standing width. Keep a bounded fallback radius for ordinary
        // models while still shrinking the common pig/zombie envelope below
        // the old five-block radius.
        // The dimensions already include minecraft:scale. Grow the remaining
        // allowance for limbs and pose changes with enlarged models too.
        let scale = f64::from(self.model_scale()).max(1.0);
        let horizontal = (width * 2.0).max(height * 1.5).max(3.5 * scale);
        let vertical = height * 3.0 + 0.5 * scale;
        Aabb::new(
            at.subtract(Vec3::new(horizontal, vertical, horizontal)),
            at.add_vector(Vec3::new(horizontal, vertical, horizontal)),
        )
    }

    /// `Minecraft.shouldEntityAppearGlowing`: a glowing mob, or a player a spectator
    /// highlights, draws behind walls.
    fn render_glowing(&self, game: &Game<'_>) -> bool {
        self.is_currently_glowing() || game.spectator_highlights(&self.kind.id)
    }
}

impl RenderEntityBounds for ArmorStand {
    fn render_id(&self) -> u32 {
        self.id
    }

    fn render_bounds(&self, alpha: f64) -> Aabb {
        let at = self.previous.lerp(self.position, alpha);
        // ArmorStandRenderer poses the limbs, then attaches hand items, head
        // items, armour and folded elytra. Those can extend well beyond the
        // 0.5 x 1.975 collision box (especially raised arms and head banners).
        // This axis-aligned envelope contains every vanilla pose while staying
        // independent of the stand's yaw and partial-tick rotation.
        let scale = if self.small { 0.5 } else { 1.0 } * f64::from(self.scale);
        let equipped = self.equipment.iter().any(Option::is_some);
        let horizontal = if equipped { 2.0 } else { 1.5 * scale };
        let lower = if equipped { -1.0 } else { -0.5 * scale };
        let upper = 3.5 * scale
            + if self.equipment[5].is_some() {
                1.5
            } else {
                0.0
            };
        Aabb::new(
            at.subtract(Vec3::new(horizontal, -lower, horizontal)),
            at.add_vector(Vec3::new(horizontal, upper, horizontal)),
        )
    }
}

impl RenderEntityBounds for ItemEntity {
    fn render_id(&self) -> u32 {
        self.id
    }

    fn render_bounds(&self, alpha: f64) -> Aabb {
        let at = self.previous.lerp(self.position, alpha);
        // DroppedItemRenderer bobs, spins, and fans out up to five item copies.
        // The draw path uses the resolved model's exact posed extents; this
        // fallback envelope also covers the largest vanilla ground item.
        Aabb::new(
            at.subtract(Vec3::new(0.75, 0.1, 0.75)),
            at.add_vector(Vec3::new(0.75, 1.0, 0.75)),
        )
    }
}

impl RenderEntityBounds for Boat {
    fn render_id(&self) -> u32 {
        self.id
    }

    fn render_bounds(&self, alpha: f64) -> Aabb {
        let at = self.previous.lerp(self.position, alpha);
        // The boat model turns with yaw and its animated paddles sweep outside
        // the sized collision box. Hurt and bubble-column rotations are covered
        // by this orientation-independent model envelope.
        Aabb::new(
            at.subtract(Vec3::new(1.75, 0.75, 1.75)),
            at.add_vector(Vec3::new(1.75, 1.5, 1.75)),
        )
    }
}

impl RenderEntityBounds for Minecart {
    fn render_id(&self) -> u32 {
        self.id
    }

    fn render_bounds(&self, alpha: f64) -> Aabb {
        let at = self.previous.lerp(self.position, alpha);
        let offset = self.custom_offset.map_or_else(
            || {
                if self.kind == super::minecarts::CartKind::Hopper {
                    1.0
                } else {
                    6.0
                }
            },
            f64::from,
        );
        let display_shift = 0.75 * (offset - 8.0) / 16.0;
        let display_low = at.y + 0.375 - 0.4 + display_shift;
        let display_high = at.y + 0.375 + 0.4 + display_shift + 0.9;
        Aabb::new(
            Vec3::new(at.x - 1.25, (at.y - 0.5).min(display_low), at.z - 1.25),
            Vec3::new(at.x + 1.25, (at.y + 1.0).max(display_high), at.z + 1.25),
        )
    }
}

fn aabb_from_extents(bounds: ([f64; 3], [f64; 3])) -> Aabb {
    Aabb::new(
        Vec3::new(bounds.0[0], bounds.0[1], bounds.0[2]),
        Vec3::new(bounds.1[0], bounds.1[1], bounds.1[2]),
    )
}

impl RenderEntityBounds for Painting {
    fn render_id(&self) -> u32 {
        self.id
    }

    fn render_bounds(&self, _alpha: f64) -> Aabb {
        aabb_from_extents(self.bounds())
    }
}

impl RenderEntityBounds for ItemFrame {
    fn render_id(&self) -> u32 {
        self.id
    }

    fn render_bounds(&self, _alpha: f64) -> Aabb {
        let (lo, hi) = self.bounds();
        let step = self.step().map(f64::from);
        let center: [f64; 3] = std::array::from_fn(|axis| (lo[axis] + hi[axis]) * 0.5);
        // Maps fill a full block, while the held item projects toward the
        // camera from the frame plane. Include both in the occlusion envelope.
        let half: [f64; 3] = std::array::from_fn(|axis| if step[axis] != 0.0 { 0.75 } else { 0.5 });
        aabb_from_extents((
            std::array::from_fn(|axis| center[axis] - half[axis]),
            std::array::from_fn(|axis| center[axis] + half[axis]),
        ))
    }
}

impl RenderEntityBounds for Cushion {
    fn render_id(&self) -> u32 {
        self.id
    }

    fn render_bounds(&self, _alpha: f64) -> Aabb {
        aabb_from_extents(self.bounds())
    }
}

impl RenderEntityBounds for GeneralRow {
    fn render_id(&self) -> u32 {
        self.id
    }

    fn render_bounds(&self, alpha: f64) -> Aabb {
        let at = self.previous.lerp(self.position, alpha);
        self.render_cull_bounds(at)
    }
}

/// Whether this projectile still lives its list's tick: an arrow's state was
/// not removed. A thrown projectile leaves its list through the batch's own
/// keep flags, not a field of its own.
fn shot_alive(shot: &Projectile) -> bool {
    shot.arrow.as_ref().is_none_or(|a| !a.removed)
}

fn item_contact_body(item: &ItemEntity) -> mod_api::SweptEntity {
    mod_api::SweptEntity::new(
        item.position,
        item.previous,
        item.velocity,
        false,
        false,
        item.fall_distance,
        false,
    )
}

/// The item's view of the shared inside walk: its box, its life, the batch's
/// blocks, and the part's contact, fired mid-walk over a lent level. An item
/// has no per-block vanilla arms of its own in the walk: its fire, lava and
/// cactus contacts are its own tick's (`ItemEntity::environment_tick`), kept
/// where they were.
pub(in crate::game) struct ItemInside<'a, 'g> {
    pub(in crate::game) game: &'a mut Game<'g>,
    pub(in crate::game) item: &'a mut ItemEntity,
}

impl horizon_client::block_contact::InsideWalk for ItemInside<'_, '_> {
    type Error = ();
    fn bounds_at(&self, at: Vec3) -> Aabb {
        let b = self.item.bounds();
        let d = at.subtract(self.item.position);
        Aabb::new(
            b.min_position().add_vector(d),
            b.max_position().add_vector(d),
        )
    }
    fn is_alive(&self) -> bool {
        self.item.health > 0
    }
    fn block(&self, at: horizon_core::position::BlockPos) -> horizon_world::registry::BlockStateId {
        self.game.world.block(at.x, at.y, at.z)
    }
    fn is_air(&self, state: horizon_world::registry::BlockStateId) -> bool {
        self.game.pack.assets.registry.state(state).is_none_or(|d| {
            matches!(
                d.name.as_str(),
                "minecraft:air" | "minecraft:cave_air" | "minecraft:void_air"
            )
        })
    }
    fn inside_shape(
        &mut self,
        state: horizon_world::registry::BlockStateId,
        at: horizon_core::position::BlockPos,
    ) -> horizon_client::block_contact::InsideShape {
        // `getEntityInsideCollisionShape` for the item: the whole block but
        // for powder snow falling fast, the filled cauldrons, tripwires and
        // end portals.
        match self.game.pack.assets.registry.state(state) {
            Some(definition) => horizon_client::block_contact::entity_inside_shape(
                &definition.name,
                &definition.properties,
                self.item.fall_distance,
                at,
            ),
            None => horizon_client::block_contact::InsideShape::Full,
        }
    }
    fn entity_inside(
        &mut self,
        at: horizon_core::position::BlockPos,
        state: horizon_world::registry::BlockStateId,
        _step: i32,
        precise: bool,
        effects: &mut mod_api::InsideEffects,
    ) -> std::result::Result<(), ()> {
        let item = &*self.item;
        self.game.fire_batch_inside(
            horizon_client::block_contact::Contact {
                entity: item.id as i32,
                kind: "minecraft:item",
                state,
                position: at,
            },
            precise,
            effects,
            || item_contact_body(item),
        );
        Ok(())
    }
}

/// The projectile's view of the shared inside walk, the item's shape of it.
pub(in crate::game) struct ProjectileInside<'a, 'g> {
    pub(in crate::game) game: &'a mut Game<'g>,
    pub(in crate::game) shot: &'a mut Projectile,
    fall_distance: f64,
    reset_at: Option<horizon_core::position::BlockPos>,
}

impl horizon_client::block_contact::InsideWalk for ProjectileInside<'_, '_> {
    type Error = ();
    fn bounds_at(&self, at: Vec3) -> Aabb {
        let b = self.shot.bounds();
        let d = at.subtract(self.shot.position);
        Aabb::new(
            b.min_position().add_vector(d),
            b.max_position().add_vector(d),
        )
    }
    fn is_alive(&self) -> bool {
        shot_alive(self.shot)
    }
    fn block(&self, at: horizon_core::position::BlockPos) -> horizon_world::registry::BlockStateId {
        self.game.world.block(at.x, at.y, at.z)
    }
    fn is_air(&self, state: horizon_world::registry::BlockStateId) -> bool {
        self.game.pack.assets.registry.state(state).is_none_or(|d| {
            matches!(
                d.name.as_str(),
                "minecraft:air" | "minecraft:cave_air" | "minecraft:void_air"
            )
        })
    }
    fn inside_shape(
        &mut self,
        state: horizon_world::registry::BlockStateId,
        at: horizon_core::position::BlockPos,
    ) -> horizon_client::block_contact::InsideShape {
        // `getEntityInsideCollisionShape` for the projectile: the whole
        // block but for powder snow falling fast, the filled cauldrons,
        // tripwires and end portals.
        match self.game.pack.assets.registry.state(state) {
            Some(definition) => horizon_client::block_contact::entity_inside_shape(
                &definition.name,
                &definition.properties,
                self.fall_distance,
                at,
            ),
            None => horizon_client::block_contact::InsideShape::Full,
        }
    }
    fn entity_inside(
        &mut self,
        at: horizon_core::position::BlockPos,
        state: horizon_world::registry::BlockStateId,
        _step: i32,
        precise: bool,
        effects: &mut mod_api::InsideEffects,
    ) -> std::result::Result<(), ()> {
        // Honey and inside bubble columns reset immediately in their own
        // entityInside call, before the part on that block and later contacts.
        if self.reset_at == Some(at) {
            self.fall_distance = 0.0;
        }
        let shot = &*self.shot;
        self.game.fire_batch_inside(
            horizon_client::block_contact::Contact {
                entity: shot.id as i32,
                kind: shot.entity_type(),
                state,
                position: at,
            },
            precise,
            effects,
            || {
                mod_api::SweptEntity::new(
                    shot.position,
                    shot.previous,
                    shot.velocity,
                    false,
                    false,
                    self.fall_distance,
                    false,
                )
            },
        );
        Ok(())
    }
}
#[cfg(test)]
mod render_bounds_tests {
    use super::*;

    #[test]
    fn armor_stand_bounds_include_raised_equipment_space() {
        let mut stand = ArmorStand::new(1, Vec3::new(4.0, 64.0, -2.0), 90.0);
        stand.show_arms = true;
        stand.pose[2] = [180.0, 0.0, 45.0];
        stand.equipment[0] = Some(horizon_client::items::ItemStack::new(
            "minecraft:iron_sword",
            1,
        ));
        stand.equipment[5] = Some(horizon_client::items::ItemStack::new("minecraft:banner", 1));
        let bounds = stand.render_bounds(0.5);
        assert!(bounds.min_position().x <= 2.0);
        assert!(bounds.max_position().x >= 6.0);
        assert!(bounds.min_position().y <= 63.0);
        assert!(bounds.max_position().y >= 69.0);
        assert!(bounds.min_position().z <= -4.0);
        assert!(bounds.max_position().z >= 0.0);
    }

    #[test]
    fn boat_bounds_cover_the_rotated_paddle_sweep() {
        let boat = Boat::new(2, "oak".into(), Vec3::new(0.0, 10.0, 0.0), 90.0);
        let bounds = boat.render_bounds(0.5);
        assert!(bounds.min_position().x <= -1.75);
        assert!(bounds.max_position().x >= 1.75);
        assert!(bounds.min_position().y <= 9.25);
        assert!(bounds.max_position().y >= 11.5);
        assert!(bounds.min_position().z <= -1.75);
        assert!(bounds.max_position().z >= 1.75);
    }

    #[test]
    fn item_frame_bounds_include_the_full_map_and_held_item_depth() {
        let frame = ItemFrame {
            attachment_lifetime: Default::default(),
            join: Default::default(),
            id: 3,
            pos: [0, 0, 0],
            facing: 5,
            glow: false,
            item: None,
            rotation: 0,
            drop_chance: 1.0,
            fixed: false,
            invisible: false,
            check_interval: 0,
            custom_name: None,
            random: horizon_core::random::EntityRandom::own(
                horizon_core::random::LegacyRandom::new(0),
            ),
            size_answer: None,
        };
        let bounds = frame.render_bounds(1.0);
        assert!(bounds.min_position().x <= -0.71875);
        assert!(bounds.max_position().x >= 0.78125);
        assert!(bounds.min_position().y <= 0.0);
        assert!(bounds.max_position().y >= 1.0);
        assert!(bounds.min_position().z <= 0.0);
        assert!(bounds.max_position().z >= 1.0);
    }

    #[test]
    fn minecart_bounds_follow_custom_display_offset() {
        let mut cart = Minecart::new(
            4,
            super::super::minecarts::CartKind::Chest,
            Vec3::new(0.0, 10.0, 0.0),
        );
        cart.custom_offset = Some(32);
        let bounds = cart.render_bounds(1.0);
        assert!(bounds.min_position().y <= 9.5);
        assert!(bounds.max_position().y >= 12.8);
    }
}

/// The fields every kind stores under the same names.
macro_rules! stored_motion {
    ($fall:ident $(, $stuck:ident)?) => {
        fn current_fall_distance(&self) -> f64 {
            self.$fall
        }
        $(
            fn stuck_multiplier(&self) -> Vec3 {
                self.$stuck
            }
            fn stuck_multiplier_mut(&mut self) -> Option<&mut Vec3> {
                Some(&mut self.$stuck)
            }
        )?
        fn id(&self) -> u32 {
            self.id
        }
        fn position(&self) -> Vec3 {
            self.position
        }
        fn position_mut(&mut self) -> &mut Vec3 {
            &mut self.position
        }
        fn previous_position(&self) -> Vec3 {
            self.previous
        }
        fn velocity(&self) -> Vec3 {
            self.velocity
        }
        fn velocity_mut(&mut self) -> &mut Vec3 {
            &mut self.velocity
        }
    };
}

/// One `ItemEntity.tick`, with the fluid push and the bubble column decided by
/// the `Entity` defaults every kind shares: fluids, move, column, settle,
/// fluids again. Returns false when the item should be removed. A server's tick
/// runs the halves itself, with the landing's `Block.fallOn` between them.
impl Game<'_> {
    /// Tick an item owned by the caller. The results are ordinary survival,
    /// explicit consumption by a block-contact handler, and the fall it landed
    /// with on a server (its block's `fallOn` is the caller's). `escape_speed`:
    /// the item is inside a block and moves without physics this tick, pushed
    /// out at this speed.
    /// The item's `Entity.checkInsideBlocks`, run at its batch with the part's
    /// contact fired mid-walk: the shared sweep over the item's move, the staged
    /// fire over a lent level (as `item_fall_on` lends one), and the flush of
    /// the queued writes into this item, its own tick. Nothing runs without a
    /// listening part: one `any_inside` test is the whole cost.
    pub(in crate::game) fn sweep_item_inside(&mut self, item: &mut ItemEntity) {
        if !horizon_client::block_contact::HOOKS
            .get()
            .is_some_and(|hooks| (hooks.any_inside)())
        {
            return;
        }
        let mut effects = mod_api::InsideEffects::default();
        let mut inside = ItemInside { game: self, item };
        let movement = horizon_world::entity_move::MovementRecord {
            from: inside.item.previous,
            to: inside.item.position,
            original: None,
        };
        let mut visited = crate::fast_hash::FxHashSet::default();
        let _ = horizon_client::block_contact::sweep_movements(
            &mut inside,
            &[movement],
            &mut visited,
            &mut effects,
        );
        let ItemInside { game, item } = inside;
        // `applyAndClear`: the writes apply in the collector's order, in this
        // item's tick, until it is destroyed.
        for planned in effects.take_planned() {
            if item.health <= 0 {
                break;
            }
            if let mod_api::PlannedInside::Write(write) = planned {
                game.apply_item_write(item, write);
            }
        }
    }

    /// A typed entity write an `entity_inside` part queued for an item, applied
    /// in its own tick. An item takes no effects and keeps no stuck multiplier
    /// (its tick's friction reads none): `StuckIn` scales the movement once,
    /// `AddEffect` is skipped, as vanilla's items keep no effect list.
    fn apply_item_write(&mut self, item: &mut ItemEntity, write: mod_api::EntityWrite) {
        let triple = |v: [f64; 3]| Vec3::new(v[0], v[1], v[2]);
        match write {
            mod_api::EntityWrite::Push(v) => {
                item.velocity = item.velocity.add_vector(triple(v));
            }
            mod_api::EntityWrite::SetMovement(v) => item.velocity = triple(v),
            mod_api::EntityWrite::StuckIn(v) => {
                item.velocity = Vec3::new(
                    item.velocity.x * v[0],
                    item.velocity.y * v[1],
                    item.velocity.z * v[2],
                );
            }
            mod_api::EntityWrite::Hurt { amount, .. } => {
                let _ = item.hurt(amount as i32);
            }
            mod_api::EntityWrite::ResetFallDistance => item.fall_distance = 0.0,
            mod_api::EntityWrite::SetFireTicks(ticks) => item.fire_ticks = ticks,
            mod_api::EntityWrite::AddEffect { .. } => {}
        }
    }

    /// The projectile's `Entity.checkInsideBlocks`, the same batch sweep the
    /// item's is: the shared walk over its move, the staged fire over a lent
    /// level, and the flush into this projectile's own tick.
    pub(in crate::game) fn sweep_projectile_inside(&mut self, shot: &mut Projectile) {
        let fall = shot.take_block_contact_fall_distances().unwrap_or(
            horizon_client::projectiles::ProjectileContactFall {
                before: shot.fall_distance,
                after_reset: 0.0,
                reset_at: None,
            },
        );
        if !horizon_client::block_contact::HOOKS
            .get()
            .is_some_and(|hooks| (hooks.any_inside)())
        {
            return;
        }
        let mut effects = mod_api::InsideEffects::default();
        let mut inside = ProjectileInside {
            game: self,
            shot,
            fall_distance: fall.before,
            reset_at: fall.reset_at,
        };
        let movement = horizon_world::entity_move::MovementRecord {
            from: inside.shot.previous,
            to: inside.shot.position,
            original: None,
        };
        let mut visited = crate::fast_hash::FxHashSet::default();
        let _ = horizon_client::block_contact::sweep_movements(
            &mut inside,
            &[movement],
            &mut visited,
            &mut effects,
        );
        let ProjectileInside { game, shot, .. } = inside;
        for planned in effects.take_planned() {
            if !shot_alive(shot) {
                break;
            }
            if let mod_api::PlannedInside::Write(write) = planned {
                game.apply_projectile_write(shot, write, fall.after_reset);
            }
        }
    }

    /// A typed entity write for a projectile, applied in its own tick. A
    /// projectile takes no effects, no damage table and keeps no stuck
    /// multiplier: `Hurt` and `AddEffect` are skipped, `StuckIn` scales the
    /// movement once, as vanilla's projectiles keep none of the three.
    fn apply_projectile_write(
        &mut self,
        shot: &mut Projectile,
        write: mod_api::EntityWrite,
        fall_distance_after_reset: f64,
    ) {
        let triple = |v: [f64; 3]| Vec3::new(v[0], v[1], v[2]);
        match write {
            mod_api::EntityWrite::Push(v) => {
                shot.velocity = shot.velocity.add_vector(triple(v));
            }
            mod_api::EntityWrite::SetMovement(v) => shot.velocity = triple(v),
            mod_api::EntityWrite::StuckIn(v) => {
                shot.velocity = Vec3::new(
                    shot.velocity.x * v[0],
                    shot.velocity.y * v[1],
                    shot.velocity.z * v[2],
                );
            }
            mod_api::EntityWrite::ResetFallDistance => {
                shot.fall_distance = fall_distance_after_reset
            }
            mod_api::EntityWrite::SetFireTicks(ticks) => shot.fire_ticks = ticks,
            mod_api::EntityWrite::Hurt { .. } | mod_api::EntityWrite::AddEffect { .. } => {}
        }
    }

    /// An `entity_inside` part's contact for a kind the batch ticks, fired
    /// mid-walk over a lent level, the whole callback staged: only an answering
    /// callback's writes join the walk, and a panic there is contained, leaving
    /// the batch's rows and the level as they were. The level is lent and given
    /// back per contact, as `item_fall_on` lends its own (arismoko/horizon#2194's carrier
    /// discipline).
    pub(in crate::game) fn fire_batch_inside(
        &mut self,
        contact: horizon_client::block_contact::Contact<'_>,
        precise: bool,
        effects: &mut mod_api::InsideEffects,
        swept: impl FnOnce() -> mod_api::SweptEntity,
    ) {
        let Some(dimension) = horizon_client::block_contact::current_level() else {
            return;
        };
        if !horizon_client::block_contact::HOOKS
            .get()
            .is_some_and(|hooks| (hooks.inside_listens)(contact.state))
        {
            return;
        }
        let mut staged = mod_api::InsideEffects::default();
        let mut writes = Vec::new();
        let mut lent = horizon_client::health::LentLevel::take(&mut self.world);
        let mut level = horizon_client::health::DamageLevel::lent(
            &self.world,
            self.pack.assets.registry,
            &mut lent,
            Some(world_items!(self)),
            Some(&self.pack.block_registries),
            &self.damage_hooks,
        );
        if let Some(hooks) = horizon_client::block_contact::HOOKS.get() {
            (hooks.inside_fire)(
                &mut level,
                dimension,
                contact,
                precise,
                &swept(),
                &mut staged,
                &mut writes,
            );
        }
        lent.give_back(&mut self.world);
        effects.absorb_step(staged);
        horizon_client::block_contact::inside_written(contact.state, contact.position, writes);
    }

    /// `Block.stepOn` before `checkInsideBlocks`. The batch has lifted the item's
    /// row, so use the moving body directly, just as the inside walk does.
    /// Returns true if the step destroyed the item.
    fn item_step_parts(&mut self, item: &mut ItemEntity, client: bool) -> bool {
        use horizon_client::block_contact::{Contact, in_client_level, step_parts};
        let position = horizon_client::entities::body_on_pos(
            &self.world,
            self.res.facts(),
            Some(self.world_movement()),
            item.position,
            item.support.supporting_block,
            0.2,
        );
        let state = self.world.block(position.x, position.y, position.z);
        let contact = Contact {
            entity: item.id as i32,
            kind: "minecraft:item",
            state,
            position,
        };
        let parts = || {
            step_parts(&self.loop_context, contact, || {
                (item_contact_body(item), item.stuck)
            })
        };
        let step = if client {
            in_client_level(self.dim.id(), parts)
        } else {
            parts()
        };
        let Some(step) = step else { return false };
        item.velocity = step.velocity;
        item.stuck = step.stuck;
        if step.damage > 0.0 {
            use horizon_client::health::{HurtSource, Hurting};
            let source = HurtSource {
                damage_type: "minecraft:generic",
                causing: 0,
                direct: 0,
                position: None,
            };
            let vanilla = self.saved_refuses_damage(item.id, source.damage_type, false);
            if crate::game::entity::damage_level_of!(self).invulnerability_check(
                Hurting::Entity(contact.entity, contact.kind, source),
                vanilla,
            ) || self.stack_can_be_hurt_by(&item.stack, source.damage_type) == Some(false)
            {
                return false;
            }
            // ItemEntity.hurtServer subtracts in float, then truncates. The
            // owning batch spills a destroyed stack before removing the row.
            item.health = (item.health as f32 - step.damage) as i32;
            item.needs_sync = true;
            self.item_damage_event(item.position, None);
            return item.health <= 0;
        }
        false
    }

    pub(super) fn tick_item_with_block_contacts(
        &mut self,
        item: &mut ItemEntity,
        escape_speed: Option<f32>,
        entity_boxes: &[Aabb],
        client: bool,
        splash: &mut impl FnMut(horizon_client::entities::ItemSplash),
    ) -> (
        bool,
        bool,
        super::ahead::Landed,
        Option<Vec3>,
        Vec<BlockPos>,
    ) {
        let no_physics = escape_speed.is_some();
        let (step, landed) = self
            .item_tables()
            .move_item(item, escape_speed, entity_boxes, splash);
        let landed = landed.filter(|_| !client);
        if !client && let Some((on, distance)) = step.landed() {
            self.item_fall_on(item.id, on, distance);
        }
        // A landing can consume the stack without loot before a step can damage it.
        if let Some(pos) = step.vertical_contact {
            let state = self.world.block(pos.x, pos.y, pos.z);
            let position = item.position;
            let mut discarded = false;
            if crate::game::api_values::block_state::block_listens(
                mod_api::HookId::ItemAfterVerticalCollision,
                state,
            ) {
                let mut stack = Some(item.stack.clone());
                self.native_item_after_vertical_collision(
                    crate::game::native_hooks::ItemAfterVerticalCollisionCall {
                        dimension: self.dim.id(),
                        client,
                        entity: item.id,
                        state,
                        block_pos: [pos.x, pos.y, pos.z],
                        item_pos: [position.x, position.y, position.z],
                        stack: &mut stack,
                        discard: &mut discarded,
                    },
                );
                match stack {
                    Some(stack) => item.stack = stack,
                    None => discarded = true,
                }
            }
            if discarded || item.stack.count == 0 {
                return (false, true, landed, step.original_movement(), Vec::new());
            }
        }
        if !no_physics
            && item.on_ground
            && item.health > 0
            && mod_api::__private::has_scoped_hook(mod_api::HookId::StepOn)
            && self.item_step_parts(item, client)
        {
            return (false, true, landed, step.original_movement(), Vec::new());
        }
        if !client {
            // `Entity.applyEffectsFromBlocks`' checkInsideBlocks, at the batch.
            self.sweep_item_inside(item);
        }
        let mut bubble_surfaces = Vec::new();
        let alive =
            self.item_tables()
                .settle_item(item, no_physics, step, splash, &mut bubble_surfaces);
        (
            alive,
            false,
            landed,
            step.original_movement(),
            bubble_surfaces,
        )
    }
}

/// The game's lists of entities, in the order systems walk them. Hands them to
/// `$then`, so one list drives the handles and every typed dispatch.
macro_rules! entity_lists {
    ($then:ident, $($args:tt)*) => {
        $crate::game::entity::$then! {
            ($($args)*)
            Mob(Mob) mobs: mobs,
            Item(ItemEntity) dropped: dropped,
            Boat(Boat) boats: boats,
            Cart(Minecart) carts: carts,
            ArmorStand(ArmorStand) armor_stands: armor_stands,
            Tnt(PrimedTnt) tnts: tnts,
            Falling(Box<FallingBlock>) falling: falling,
            Orb(ExperienceOrb) orbs: orbs,
            Projectile(Projectile) projectiles: creatures.projectiles,
            Rocket(Rocket) rockets: rockets,
            Trident(ThrownTrident) tridents: tridents,
            General(GeneralRow) general: resident_entities.general.rows,
        }
    };
}
pub(crate) use entity_lists;

macro_rules! direct_entity_edit {
    (Projectile) => {
        false
    };
    (Cart) => {
        false
    };
    (Falling) => {
        false
    };
    (Boat) => {
        false
    };
    ($kind:ident) => {
        true
    };
}
pub(crate) use direct_entity_edit;

macro_rules! define_entity_handles {
    (() $($kind:ident($ty:ty) $field:ident: $($list:ident).+,)*) => {
        /// Every list, borrowed apart from the rest of `Game`, for
        /// [`for_each_entity`] while the world is borrowed mutably.
        #[derive(Clone, Copy)]
        pub(super) struct EntityLists<'w> {
            $(pub(super) $field: &'w [$ty],)*
        }

        /// One entity, by list and index.
        #[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
        pub(super) enum EntityHandle {
            $($kind(usize),)*
        }

        /// Storage-order walk with stable IDs and verified index hints.
        /// The next ID is captured before the caller can remove the current entity.
        pub(super) struct EntityIdCursor {
            before: JoinSeq,
            nearby_tnt: Option<NearbyTnt>,
            $($field: (Option<(u32, JoinSeq)>, usize, usize),)*
        }

        /// Every list moved out of `Game`, for [`for_each_entity_mut`]: the
        /// world stays readable while the entities change.
        pub(super) struct TakenEntities {
            $(pub(super) $field: horizon_client::join_seq::JoinList<$ty, { $crate::game::entity::direct_entity_edit!($kind) }>,)*
        }


        impl super::resident_state::ResidentEntities {
            /// Fallback when the resident table cannot place an ID. Search only
            /// the supplied level's lists, in the shared walk's storage order.
            pub(super) fn walk_handle(lists: EntityLists<'_>, id: u32) -> Option<EntityHandle> {
                $(if let Some(i) = lists.$field.iter().position(|e| e.id() == id) {
                    return Some(EntityHandle::$kind(i));
                })*
                None
            }
        }

        impl EntityLists<'_> {
            /// Visits every entity once, in the order they joined, whatever the
            /// kind: a merge of the lists, each already in join order, by a
            /// cursor per list. Static dispatch and nothing allocated. Checked:
            /// a list out of join order, or an entity that never joined, stops
            /// the walk with the entity at fault.
            pub(super) fn walk_in_join_order(
                self,
                visit: impl FnMut(EntityHandle, JoinSeq),
            ) -> Result<(), JoinOrderError> {
                let lens = [$(self.$field.len()),*];
                merge_in_join_order(
                    lens,
                    |kind, i| {
                        let mut at = 0;
                        $(if kind == at {
                            return self.$field[i].join_seq();
                        } at += 1;)*
                        let _ = at;
                        unreachable!("kind {kind} is not a list")
                    },
                    |kind, i| {
                        let mut at = 0;
                        $(if kind == at {
                            return EntityHandle::$kind(i);
                        } at += 1;)*
                        let _ = at;
                        unreachable!("kind {kind} is not a list")
                    },
                    visit,
                )
            }
        }

        impl Game<'_> {
            /// Moves every list out; give it back with `restore_entities`.
            pub(super) fn take_entities(&mut self) -> TakenEntities {
                TakenEntities {
                    $($field: self$(.$list)+.lift(),)*
                }
            }
            pub(super) fn restore_entities(&mut self, taken: TakenEntities) {
                $({
                    let expected = self$(.$list)+.len() + taken.$field.len();
                    self$(.$list)+.restore(taken.$field, horizon_client::join_seq::RestoreOrder::SurvivorsFirst);
                    debug_assert_eq!(self$(.$list)+.len(), expected);
                })*
            }
            /// Every entity's handle: lengths read now, nothing allocated, and
            /// no borrow of `Game` held, so the caller can change it mid-walk.
            pub(super) fn entity_handles(&self) -> impl Iterator<Item = EntityHandle> + use<> {
                std::iter::empty()
                    $(.chain((0..self$(.$list)+.len()).map(EntityHandle::$kind)))*
            }

            pub(super) fn entity_id_cursor(&self) -> EntityIdCursor {
                EntityIdCursor {
                    before: JoinSeq::upcoming(),
                    nearby_tnt: None,
                    $($field: (self$(.$list)+.first().map(|e| (e.id(), e.join_seq())), 0, self$(.$list)+.len()),)*
                }
            }

            /// Verify a stable identity before returning any index-bearing handle.
            /// Removed next identities resume at the next surviving original join.
            /// The captured join ceiling excludes entities spawned by callbacks.
            /// Entities `passed` says by their position the caller would do
            /// nothing to are stepped over in one run over their list: the same
            /// as the caller skipping each. Projectiles are all returned.
            pub(super) fn next_entity_id(
                &self,
                cursor: &mut EntityIdCursor,
                passed: impl Fn(Vec3) -> bool,
            ) -> Option<(u32, EntityHandle)> {
                $({
                    let (next, hint, remaining) = &mut cursor.$field;
                    if *remaining > 0 {
                        if let Some((id, join)) = *next {
                            // The next one is where it was, or one place down once the
                            // caller has removed the one just visited (an item a blast
                            // destroys): asked before the list is searched.
                            let at = |i: usize| self$(.$list)+.get(i).is_some_and(|e| e.id() == id && e.join_seq() == join);
                            let index = if at(*hint) {
                                Some(*hint)
                            } else if *hint > 0 && at(*hint - 1) {
                                Some(*hint - 1)
                            } else {
                                self$(.$list)+.iter().position(|e| e.id() == id && e.join_seq() == join).or_else(|| {
                                    self$(.$list)+.iter().position(|e| e.join_seq() > join && e.join_seq() < cursor.before)
                                })
                            };
                            if let Some(mut i) = index {
                                if !matches!(EntityHandle::$kind(0), EntityHandle::Projectile(_)) {
                                    let nearby = if matches!(EntityHandle::$kind(0), EntityHandle::Tnt(_)) {
                                        cursor.nearby_tnt.as_mut().and_then(|near| {
                                            near.skip(&self.tnts, i, *remaining, &passed)
                                        })
                                    } else {
                                        None
                                    };
                                    let run = nearby.unwrap_or_else(|| {
                                        self$(.$list)+[i..]
                                            .iter()
                                            .take(*remaining)
                                            .take_while(|e| e.join_seq() < cursor.before && passed(Entity::position(*e)))
                                            .count()
                                    });
                                    i += run;
                                    *remaining -= run;
                                }
                                if *remaining > 0
                                    && let Some(e) = self$(.$list)+.get(i).filter(|e| e.join_seq() < cursor.before)
                                {
                                    *remaining -= 1;
                                    *hint = i + 1;
                                    *next = self$(.$list)+.get(i + 1).filter(|e| e.join_seq() < cursor.before).map(|e| (e.id(), e.join_seq()));
                                    return Some((e.id(), EntityHandle::$kind(i)));
                                }
                            }
                        }
                        *remaining = 0;
                    }
                })*
                None
            }

            /// Resolve one stable ID, checking its cheap index hint before searching.
            pub(super) fn refresh_entity_handle(&self, id: u32, hint: EntityHandle) -> Option<EntityHandle> {
                match hint {
                    $(EntityHandle::$kind(i) => {
                        if self$(.$list)+.get(i).is_some_and(|e| e.id() == id) { Some(hint) }
                        else { self$(.$list)+.iter().position(|e| e.id() == id).map(EntityHandle::$kind) }
                    })*
                }
            }

            /// Takes the entity out of its list (`Entity.discard` before it ever ticked).
            pub(super) fn discard_entity(&mut self, handle: EntityHandle) {
                match handle {
                    $(EntityHandle::$kind(i) => {
                        self$(.$list)+.remove(i);
                    })*
                }
            }

            /// [`Self::entity_handles`], last of each list first, so the
            /// caller can remove the entity it is on.
            pub(super) fn entity_handles_rev(&self) -> impl Iterator<Item = EntityHandle> + use<> {
                std::iter::empty()
                    $(.chain((0..self$(.$list)+.len()).rev().map(EntityHandle::$kind)))*
            }
        }
    };
}
pub(crate) use define_entity_handles;

/// Why [`EntityLists::walk_in_join_order`] stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum JoinOrderError {
    /// Never put in its list through the list's own `push`, so it has no
    /// join number.
    Unjoined(EntityHandle),
    /// Joined before an entity the walk had already visited: its list is out
    /// of join order.
    OutOfOrder(EntityHandle),
}

/// The merge behind the join-order walk, over `N` lists: `lens` are their
/// lengths, `seq(list, i)` the join number of entity `i` of a list, `handle`
/// names it. Each step takes the lowest next number among the `N` cursors
/// (a stack array; no allocation).
fn merge_in_join_order<const N: usize>(
    lens: [usize; N],
    seq: impl Fn(usize, usize) -> JoinSeq,
    handle: impl Fn(usize, usize) -> EntityHandle,
    mut visit: impl FnMut(EntityHandle, JoinSeq),
) -> Result<(), JoinOrderError> {
    let mut cursor = [0usize; N];
    let mut last = JoinSeq::UNJOINED;
    loop {
        let mut best: Option<(usize, JoinSeq)> = None;
        for list in 0..N {
            if cursor[list] < lens[list] {
                let s = seq(list, cursor[list]);
                if !s.is_joined() {
                    return Err(JoinOrderError::Unjoined(handle(list, cursor[list])));
                }
                if best.is_none_or(|(_, b)| s < b) {
                    best = Some((list, s));
                }
            }
        }
        let Some((list, s)) = best else {
            return Ok(());
        };
        let h = handle(list, cursor[list]);
        if s <= last {
            return Err(JoinOrderError::OutOfOrder(h));
        }
        last = s;
        cursor[list] += 1;
        visit(h, s);
    }
}

entity_lists!(define_entity_handles,);

/// Candidate indices in the original storage order, valid only until
/// something other than the blast's own push edits the list.
struct NearbyTnt {
    stamp: ListStamp,
    rows: std::vec::IntoIter<usize>,
}

impl NearbyTnt {
    fn skip(
        &mut self,
        list: &horizon_client::join_seq::JoinList<PrimedTnt>,
        from: usize,
        remaining: usize,
        passed: &impl Fn(Vec3) -> bool,
    ) -> Option<usize> {
        if self.stamp != list.stamp() {
            return None;
        }
        let end = from + remaining;
        let next = self
            .rows
            .find(|&i| i >= from && i < end && !passed(list[i].position));
        Some(next.unwrap_or(end) - from)
    }
}

impl EntityIdCursor {
    pub(super) fn narrow_tnt(
        &mut self,
        list: &horizon_client::join_seq::JoinList<PrimedTnt>,
        center: [f64; 3],
        diameter: f64,
    ) {
        if let Some(rows) = list.nearby_indices(center, diameter) {
            self.nearby_tnt = Some(NearbyTnt {
                stamp: list.stamp(),
                rows: rows.into_iter(),
            });
        }
    }

    pub(super) fn push_tnt(
        &mut self,
        list: &mut horizon_client::join_seq::JoinList<PrimedTnt>,
        index: usize,
        push: Vec3,
    ) {
        let before = list.stamp();
        list.update_stationary(index, |t| t.push_from_explosion(push));
        // The push changes velocity only. A callback could already have
        // moved or replaced a row, in which case keep the mismatch.
        if let Some(near) = &mut self.nearby_tnt
            && near.stamp == before
        {
            near.stamp = list.stamp();
        }
    }
}
horizon_client::impl_joined!(FallingBlock);

macro_rules! entity_access {
    (shared, $list:expr, $index:expr, $entity:ident, $body:expr) => {{
        let $entity = &$list[$index];
        $body
    }};
    (exclusive, $list:expr, $index:expr, $entity:ident, $body:expr) => {
        $list.update($index, |$entity| $body)
    };
}
pub(crate) use entity_access;

macro_rules! match_entity {
    (($borrow:ident, $entity:ident, $game:expr, $handle:expr, $body:expr)
     $($kind:ident($ty:ty) $field:ident: $($list:ident).+,)*) => {
        match $handle {
            $($crate::game::entity::EntityHandle::$kind(i) => {
                $crate::game::entity::entity_access!($borrow, $game$(.$list)+, i, $entity, $body)
            })*
        }
    };
}
pub(crate) use match_entity;

/// Runs `$body` with `$entity` bound to the handle's entity, as its own type:
/// one match, each arm compiled for its kind, so nothing goes through a vtable.
macro_rules! with_entity {
    ($game:expr, $handle:expr, $entity:ident => $body:expr) => {
        $crate::game::entity::entity_lists!(match_entity, shared, $entity, $game, $handle, $body)
    };
}
pub(super) use with_entity;

#[path = "entity/list_borrows.rs"]
mod list_borrows;
pub(super) use list_borrows::entity_lists_of;
pub(crate) use list_borrows::{borrow_level_list, borrow_lists};
/// Borrow the acting player's live body (disjoint from `mobs`, `dragon`, and `world`).
macro_rules! acting_player_body_of {
    ($game:ident) => {
        $game.player.as_ref().map(|p| {
            horizon_client::health::LivingBody::Player(horizon_client::health::PlayerBody {
                entity_id: p.entity_id,
                uuid: $game.lan_acting_uuid,
                health: p.health.health(),
                absorption: p.health.absorption(),
                attributes: Some(&p.attributes),
                effects: Some(&$game.potions.effects),
                main_hand: $game.inventory.get($game.selected).and_then(|s| s.as_ref()),
                off_hand: $game.offhand.as_ref(),
                attachments: Some(&$game.player_state.attachments),
            })
        })
    };
}
pub(super) use acting_player_body_of;
/// Borrow the live body of the placed guest with entity id `$id`, one whose turn is not
/// running (disjoint from `mobs`, `dragon`, and `world`).
macro_rules! guest_body_of {
    ($game:ident, $id:expr) => {
        $game.lan.as_ref().and_then(|lan| {
            let guest = lan
                .hub
                .guests
                .iter()
                .find(|guest| guest.placed && guest.entity_id == $id)?;
            let motion = guest.motion.as_ref()?;
            Some(horizon_client::health::LivingBody::Player(
                horizon_client::health::PlayerBody {
                    entity_id: guest.entity_id,
                    uuid: Some(guest.uuid),
                    health: motion.health.health(),
                    absorption: motion.health.absorption(),
                    attributes: Some(&motion.attributes),
                    effects: Some(&guest.effects),
                    main_hand: guest.inventory.get(guest.selected).and_then(Option::as_ref),
                    off_hand: guest.offhand.as_ref(),
                    attachments: Some(&guest.attachments),
                },
            ))
        })
    };
}
pub(super) use guest_body_of;
/// Borrow the live body of the player with entity id `$id` whose place a guest's turn took: the
/// host's or an outer guest's, who is not in the hub's records meanwhile.
macro_rules! outer_body_of {
    ($game:ident, $id:expr) => {
        $game.lan_outer_players.iter().find_map(|outer| {
            let player = outer.player.as_ref().filter(|p| p.entity_id == $id)?;
            // `enter_guest` swapped the rest of them into the record of the turn's guest.
            let record = $game.lan.as_ref()?.hub.guest(outer.conn)?;
            Some(horizon_client::health::LivingBody::Player(
                horizon_client::health::PlayerBody {
                    entity_id: player.entity_id,
                    uuid: outer.uuid,
                    health: player.health.health(),
                    absorption: player.health.absorption(),
                    attributes: Some(&player.attributes),
                    effects: Some(&record.effects),
                    main_hand: record
                        .inventory
                        .get(outer.selected)
                        .and_then(Option::as_ref),
                    off_hand: record.offhand.as_ref(),
                    attachments: Some(&outer.attachments),
                },
            ))
        })
    };
}
pub(super) use outer_body_of;
/// Borrow the live body of the player with entity id `$id`, unless they are the one acting: a
/// guest, or a player whose place a guest's turn took.
macro_rules! other_player_body_of {
    ($game:ident, $id:expr) => {
        crate::game::entity::guest_body_of!($game, $id)
            .or_else(|| crate::game::entity::outer_body_of!($game, $id))
    };
}
pub(super) use other_player_body_of;
/// Borrow the live body of the player with entity id `$id`: the acting one, else another.
/// None for 0 (no attacker) and for a mob's id.
macro_rules! player_body_of {
    ($game:ident, $id:expr) => {
        crate::game::entity::acting_player_body_of!($game)
            .filter(|body| $id != 0 && body.entity_id() == $id)
            .or_else(|| crate::game::entity::other_player_body_of!($game, $id))
    };
}
pub(super) use player_body_of;

/// The level `$game` ticks, lent to a hit's damage hooks with its block registry and merged
/// tag tables, so a mob or the player beside them can take the hit. With `$attack` (an
/// [`Attack`](horizon_client::health::Attack) the site took first), the level of that attack:
/// when a player made it, `HitHost::causing` answers with that player's live body.
macro_rules! damage_level_of {
    // The level of the hit inside `Game::with_attack`: the attack that scope lends.
    ($game:ident, scoped) => {
        crate::game::entity::damage_level_of!($game, $game.combat.attack())
    };
    // The acting player takes the hit, so their body is not free to lend: only another's is.
    ($game:ident, scoped on player) => {
        crate::game::entity::damage_level_of!($game, $game.combat.attack(), on player)
    };
    ($game:ident, $attack:expr) => {
        &mut crate::game::entity::damage_level_of!(@attack $game, $attack)
            .with_causing(crate::game::entity::player_body_of!($game, $attack.attacker))
    };
    ($game:ident, $attack:expr, on player) => {
        &mut crate::game::entity::damage_level_of!(@attack $game, $attack)
            .with_causing(crate::game::entity::other_player_body_of!($game, $attack.attacker))
    };
    (@attack $game:ident, $attack:expr) => {
        horizon_client::health::DamageLevel::of(
            &mut $game.world,
            $game.pack.assets.registry,
            Some(world_items!($game)),
            Some(&$game.pack.block_registries),
            &$game.damage_hooks,
        )
        .with_attributes(&$game.motion.attributes)
        .with_epoch($game.native_lifecycle.epoch())
        .with_entity_attachments(&$game.entity_attachments)
        .attacked_by($attack)
    };
    ($game:ident) => {
        &mut horizon_client::health::DamageLevel::of(
            &mut $game.world,
            $game.pack.assets.registry,
            Some(world_items!($game)),
            Some(&$game.pack.block_registries),
            &$game.damage_hooks,
        )
        .with_attributes(&$game.motion.attributes)
        .with_epoch($game.native_lifecycle.epoch())
        .with_entity_attachments(&$game.entity_attachments)
    };
}
pub(super) use damage_level_of;

macro_rules! walk_lists {
    (($lists:expr, $entity:ident, $body:block)
     $($kind:ident($ty:ty) $field:ident: $($list:ident).+,)*) => {
        $(for $entity in $lists.$field $body)*
    };
}
pub(crate) use walk_lists;

/// Runs `$body` for every entity, with `$entity` as a reference to its own
/// type: one loop per list, each compiled for its kind, so nothing allocates
/// or goes through a vtable and a check a kind answers with a constant folds
/// away. A kind added to `entity_lists!` joins every walk.
macro_rules! for_each_entity {
    ($lists:expr, $entity:ident => $body:block) => {
        $crate::game::entity::entity_lists!(walk_lists, $lists, $entity, $body)
    };
}
pub(super) use for_each_entity;

macro_rules! walk_lists_mut {
    (($lists:expr, $entity:ident, $body:block)
     $($kind:ident($ty:ty) $field:ident: $($list:ident).+,)*) => {
        $($lists.$field.for_each_mut(|$entity| $body);)*
    };
}
pub(crate) use walk_lists_mut;

/// [`for_each_entity`] over [`TakenEntities`], with the entity mutable.
macro_rules! for_each_entity_mut {
    ($lists:expr, $entity:ident => $body:block) => {
        $crate::game::entity::entity_lists!(walk_lists_mut, $lists, $entity, $body)
    };
}
pub(super) use for_each_entity_mut;

/// [`with_entity`], with the entity mutable.
macro_rules! with_entity_mut {
    ($game:expr, $handle:expr, $entity:ident => $body:expr) => {
        $crate::game::entity::entity_lists!(match_entity, exclusive, $entity, $game, $handle, $body)
    };
}
pub(super) use with_entity_mut;

macro_rules! save_lists {
    (($game:expr, $keys:expr, $out:expr)
     $($kind:ident($ty:ty) $field:ident: $($list:ident).+,)*) => {
        $(for i in 0..$game$(.$list)+.len() {
            if let Some((key, mut tag)) = <$ty as $crate::game::entity::Entity>::save_nbt($game, i, $keys) {
                if !<$ty as $crate::game::entity::Entity>::SERIALIZES_ATTACHMENTS {
                    $crate::game::persist::write_attachments(
                        &mut tag, $game$(.$list)+[i].id(), &$game.entity_attachments);
                }
                $out.entry(key).or_default().push((
                    $game$(.$list)+[i].id(),
                    $game$(.$list)+[i].join_seq(),
                    tag,
                ));
            }
        })*
    };
}
pub(crate) use save_lists;

/// Saves every entity of every list in `entity_lists!` into `$out` by chunk,
/// each with its id and join number (`$out` maps a chunk to `(id, JoinSeq, Tag)`),
/// each through its own `Entity::save_nbt`: one loop per list, static dispatch,
/// nothing allocated beyond the tags. A kind added to the lists cannot be left
/// out, since `save_nbt` has no default.
macro_rules! save_entities_of_every_kind {
    ($game:expr, $keys:expr, $out:expr) => {
        $crate::game::entity::entity_lists!(save_lists, $game, $keys, $out)
    };
}

/// A matched kind consumes only its own explicit token; failed kind probes never do.
macro_rules! load_with_transfer {
    ($game:expr, $state:expr, $ordinary:ident, $transfer:ident, $($arg:expr),+ $(,)?) => {{
        if let Some(state) = $state.take() {
            $game.$transfer($($arg),+, Some(state));
        } else {
            $game.$ordinary($($arg),+);
        }
    }};
}

// Kinds with a single ID whose loaders take just the tag, UUID and optional transfer.
macro_rules! fixed_entity_nbt {
    ($id:literal, $save:ident, $load:ident, $transfer:ident $(,)?) => {
        fn save_nbt(
            game: &mut Game<'_>,
            index: usize,
            keys: &HashSet<ChunkKey>,
        ) -> Option<(ChunkKey, Tag)> {
            game.$save(index, keys)
        }

        fn load_nbt(
            game: &mut Game<'_>,
            kind: &str,
            uuid: Option<[i32; 4]>,
            _player_uuid: Option<[i32; 4]>,
            tag: Tag,
            transferred: &mut Option<super::entity_initialization::TransferredEntityState>,
        ) -> Result<(), Tag> {
            if kind != $id {
                return Err(tag);
            }
            load_with_transfer!(game, transferred, $load, $transfer, tag, uuid);
            Ok(())
        }
    };
}

macro_rules! load_lists {
    (($game:expr, $kind:expr, $uuid:expr, $player:expr, $tag:expr, $transferred:expr)
     $($kind_name:ident($ty:ty) $field:ident: $($list:ident).+,)*) => {{
        let mut tag = $tag;
        $(match <$ty as $crate::game::entity::Entity>::load_nbt($game, $kind, $uuid, $player, tag, $transferred) {
            Ok(()) => return Ok(()),
            Err(back) => tag = back,
        })*
        Err(tag)
    }};
}
pub(crate) use load_lists;

/// Loads a saved entity as the first kind in `entity_lists!` that claims its
/// type id, through that kind's own `Entity::load_nbt`: one test per kind,
/// static dispatch, nothing allocated (the compound moves through). Evaluates
/// to `Err(tag)` when no kind claims it, and `return`s `Ok` from the caller
/// otherwise. A kind added to the lists cannot be left out, since `load_nbt`
/// has no default.
macro_rules! load_entity_of_any_kind {
    ($game:expr, $kind:expr, $uuid:expr, $player:expr, $tag:expr, $transferred:expr) => {
        $crate::game::entity::entity_lists!(
            load_lists,
            $game,
            $kind,
            $uuid,
            $player,
            $tag,
            $transferred
        )
    };
}

/// The type ids the minecart kind loads.
fn loads_as_cart(kind: &str) -> bool {
    super::minecarts::CartKind::from_id(kind).is_some()
}
/// The type id the primed TNT kind loads.
fn loads_as_tnt(kind: &str) -> bool {
    kind == "minecraft:tnt"
}

/// One live entity snapshot used for save conservation and terminal unheld-chunk inclusion.
pub(super) struct SaveEntityEntry {
    pub id: u32,
    pub kind: Cow<'static, str>,
    pub pos: [f64; 3],
    pub chunk: (i32, i32),
    pub saveable: bool,
}

/// Exact reconciliation of live entities in this game against the entity ids written by a save.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct EntitySaveAudit {
    /// Saveable entities this game was responsible for writing in this save.
    pub expected: usize,
    /// How many of `expected` were actually encoded into the save batch.
    pub written: usize,
    /// Saveable entities this game was responsible for that were NOT written (total or partial).
    pub missing: usize,
    /// Entities still in `crossing.held` for this dimension.
    pub held_parcels: usize,
    /// Entities still in `crossing.waiting` for this dimension.
    pub waiting_parcels: usize,
    /// Saveable entities whose chunk is not held in `world.chunks` (and not lent).
    pub unheld_chunk: usize,
    /// Saveable entities standing in chunks owned by another resident region.
    pub lent_chunk: usize,
    /// Live entities whose kind or flags are intentionally not saved to chunk files.
    pub non_saveable: usize,
    /// Bounded diagnostic sample (up to 8 entries) with reason, kind, id, position, and chunk.
    pub sample: Vec<String>,
}

impl EntitySaveAudit {
    pub(super) fn has_loss(&self, terminal: bool) -> bool {
        self.missing > 0 || (terminal && (self.held_parcels > 0 || self.waiting_parcels > 0))
    }
}

impl Game<'_> {
    /// The type ids the mob kind loads.
    fn loads_as_mob(&self, kind: &str) -> bool {
        self.res.mob_types().contains_key(kind)
    }
    /// The type ids the boat kind loads.
    fn loads_as_boat(&self, kind: &str) -> bool {
        super::boats::any_boat_wood(kind)
            .is_some_and(|(wood, chest)| self.boat_models.has(wood, chest))
    }
    /// Loads a saved entity as the first kind in `entity_lists!` that claims
    /// its type id: `Err` hands the compound back when none does.
    pub(super) fn load_listed(
        &mut self,
        kind: &str,
        uuid: Option<[i32; 4]>,
        player_uuid: Option<[i32; 4]>,
        tag: Tag,
    ) -> Result<(), Tag> {
        load_entity_of_any_kind!(self, kind, uuid, player_uuid, tag, &mut None)
    }
    /// Restore a live portal object with its explicitly captured runtime ownership.
    /// This dispatch covers only reconstructible portal kinds; ordinary disk loads
    /// continue through the canonical kind walk without transfer state.
    pub(super) fn load_listed_transferred(
        &mut self,
        kind: &str,
        uuid: Option<[i32; 4]>,
        player_uuid: Option<[i32; 4]>,
        tag: Tag,
        state: super::entity_initialization::TransferredEntityState,
    ) -> Result<(), Tag> {
        let mut state = Some(state);
        load_entity_of_any_kind!(self, kind, uuid, player_uuid, tag, &mut state)
            .or_else(|tag| {
                self.load_unlisted_transferred(
                    Self::chunk_of(horizon_client::entity_nbt::position(&tag).unwrap_or_default()),
                    kind,
                    uuid,
                    tag,
                    &mut state,
                )
            })
            .or_else(|tag| {
                let saved = tag.clone();
                self.load_other_transferred(tag, kind, state.take())
                    .map(|_| ())
                    .ok_or(saved)
            })
    }

    /// The ids of the entities that are not on the walk of `entity_lists!`.
    pub(super) fn entity_ids_off_walk(&self) -> impl Iterator<Item = u32> + '_ {
        self.cushions
            .iter()
            .map(|e| e.id)
            .chain(self.item_frames.iter().map(|e| e.id))
            .chain(self.paintings.iter().map(|e| e.id))
            .chain(self.others.iter().map(|e| e.id))
            .chain(self.breath_clouds.iter().map(|e| e.id))
            .chain(self.fangs.list.iter().map(|e| e.id))
            .chain(self.crystals.iter().map(|e| e.id))
            .chain(self.dragon.iter().map(|e| e.id))
            .chain(
                self.dragon
                    .iter()
                    .filter(|dragon| dragon.id != 0)
                    .flat_map(|dragon| {
                        (0..dragon.parts.len())
                            .filter_map(move |offset| dragon.id.checked_add(offset as u32 + 1))
                    }),
            )
            .chain(self.ominous_spawners.iter().map(|e| e.id))
            .chain(self.resident_entities.knots.iter().map(|e| e.id))
            // Cast hooks live with their players, not in the saveable lists.
            // Keep both their identities and attachment holders until they leave.
            .chain(self.fishing_hooks_here().map(|(hook, _)| hook.id()))
            .chain(self.natural_knot_id_iter())
    }
    /// The ids of every entity in the level that is not removed: one walk.
    pub(super) fn live_entity_ids(&self) -> HashSet<u32> {
        let mut alive: HashSet<u32> = self.entity_ids_off_walk().collect();
        for_each_entity!(entity_lists_of!(self), entity => {
            if !entity.is_removed() {
                alive.insert(entity.id());
            }
        });
        alive
    }
    /// Bounded diagnostics for a region with live entities but no entity records.
    #[allow(dead_code)]
    pub(super) fn empty_entity_save_details(&self) -> Vec<String> {
        let mut details = Vec::new();
        for_each_entity!(entity_lists_of!(self), entity => {
            if !entity.is_removed() && details.len() < 8 {
                let pos = entity.position();
                let key = ((pos.x.floor() as i32) >> 4, (pos.z.floor() as i32) >> 4);
                let kind = std::any::type_name_of_val(entity).rsplit("::").next().unwrap_or("?");
                let held = self.world.chunks.contains_key(&key);
                let lent = self.streaming.lent.as_ref().is_some_and(|set| set.contains(&key));
                details.push(format!("{kind} #{} held={held} lent={lent}", entity.id()));
            }
        });
        details
    }

    /// Live entity entry for save conservation and terminal limbo-chunk inclusion (B2/B3).
    pub(super) fn collect_save_entity_inventory(&self) -> Vec<SaveEntityEntry> {
        let mut out = Vec::new();
        let chunk_of_pos = |x: f64, z: f64| ((x.floor() as i32) >> 4, (z.floor() as i32) >> 4);
        let is_unsaved = |id: u32| self.persist.unsaved.contains(&id);

        for_each_entity!(entity_lists_of!(self), entity => {
            let id = entity.id();
            let pos = entity.position();
            let kind = entity.native_type();
            let saveable = entity.saves_in_chunk()
                && !is_unsaved(id)
                && crate::game::spawner::entity_type_saves(&kind);
            out.push(SaveEntityEntry {
                id,
                kind,
                pos: [pos.x, pos.y, pos.z],
                chunk: chunk_of_pos(pos.x, pos.z),
                saveable,
            });
        });

        // Off-walk entity lists (all lists encoded outside `entity_lists!` plus non-saveable kinds).
        for d in self.dragon.iter() {
            out.push(SaveEntityEntry {
                id: d.id,
                kind: Cow::Borrowed("minecraft:ender_dragon"),
                pos: [d.position.x, d.position.y, d.position.z],
                chunk: chunk_of_pos(d.position.x, d.position.z),
                saveable: !is_unsaved(d.id),
            });
        }
        for c in &self.crystals {
            out.push(SaveEntityEntry {
                id: c.id,
                kind: Cow::Borrowed("minecraft:end_crystal"),
                pos: [c.position.x, c.position.y, c.position.z],
                chunk: chunk_of_pos(c.position.x, c.position.z),
                saveable: !is_unsaved(c.id),
            });
        }
        for s in &self.ominous_spawners {
            out.push(SaveEntityEntry {
                id: s.id,
                kind: Cow::Borrowed("minecraft:ominous_item_spawner"),
                pos: s.position,
                chunk: chunk_of_pos(s.position[0], s.position[2]),
                saveable: !is_unsaved(s.id),
            });
        }
        for f in &self.item_frames {
            let (lo, hi) = f.bounds();
            let pos = [
                (lo[0] + hi[0]) / 2.0,
                (lo[1] + hi[1]) / 2.0,
                (lo[2] + hi[2]) / 2.0,
            ];
            out.push(SaveEntityEntry {
                id: f.id,
                kind: Cow::Borrowed(if f.glow {
                    "minecraft:glow_item_frame"
                } else {
                    "minecraft:item_frame"
                }),
                pos,
                chunk: chunk_of_pos(pos[0], pos[2]),
                saveable: !is_unsaved(f.id),
            });
        }
        for c in &self.cushions {
            out.push(SaveEntityEntry {
                id: c.id,
                kind: Cow::Borrowed("cushion"),
                pos: [c.position.x, c.position.y, c.position.z],
                chunk: chunk_of_pos(c.position.x, c.position.z),
                saveable: !is_unsaved(c.id),
            });
        }
        for p in &self.paintings {
            let (lo, hi) = p.bounds();
            let pos = [
                (lo[0] + hi[0]) / 2.0,
                (lo[1] + hi[1]) / 2.0,
                (lo[2] + hi[2]) / 2.0,
            ];
            out.push(SaveEntityEntry {
                id: p.id,
                kind: Cow::Borrowed("minecraft:painting"),
                pos,
                chunk: chunk_of_pos(pos[0], pos[2]),
                saveable: !is_unsaved(p.id),
            });
        }
        for f in &self.fangs.list {
            out.push(SaveEntityEntry {
                id: f.id,
                kind: Cow::Borrowed("minecraft:evoker_fangs"),
                pos: f.pos,
                chunk: chunk_of_pos(f.pos[0], f.pos[2]),
                saveable: !is_unsaved(f.id),
            });
        }
        for c in &self.breath_clouds {
            out.push(SaveEntityEntry {
                id: c.id,
                kind: Cow::Borrowed("minecraft:area_effect_cloud"),
                pos: c.at,
                chunk: chunk_of_pos(c.at[0], c.at[2]),
                saveable: c.potion.is_some() && !is_unsaved(c.id),
            });
        }
        for o in &self.others {
            let saveable = o.kind.as_str() != "minecraft:leash_knot"
                && crate::game::spawner::entity_type_saves(&o.kind)
                && !is_unsaved(o.id);
            out.push(SaveEntityEntry {
                id: o.id,
                kind: Cow::Owned(o.kind.clone()),
                pos: [o.position.x, o.position.y, o.position.z],
                chunk: chunk_of_pos(o.position.x, o.position.z),
                saveable,
            });
        }
        for k in &self.resident_entities.knots {
            let pos = [
                f64::from(k.fence[0]) + 0.5,
                f64::from(k.fence[1]) + 0.5,
                f64::from(k.fence[2]) + 0.5,
            ];
            out.push(SaveEntityEntry {
                id: k.id,
                kind: Cow::Borrowed("minecraft:leash_knot"),
                pos,
                chunk: chunk_of_pos(pos[0], pos[2]),
                saveable: false,
            });
        }
        for (hook, _) in self.fishing_hooks_here() {
            out.push(SaveEntityEntry {
                id: hook.id,
                kind: Cow::Borrowed("minecraft:fishing_bobber"),
                pos: [hook.position.x, hook.position.y, hook.position.z],
                chunk: chunk_of_pos(hook.position.x, hook.position.z),
                saveable: false,
            });
        }

        // Riders save inside their root vehicle's chunk (or not at all if the root is retained
        // off-level or marked unsaved).
        let pos_by_id: horizon_client::fast_hash::FxHashMap<u32, [f64; 3]> =
            out.iter().map(|e| (e.id, e.pos)).collect();
        for entry in &mut out {
            if !entry.saveable {
                continue;
            }
            let root = self.save_root(entry.id);
            if root != entry.id {
                if self.persist.unsaved.contains(&root)
                    || self.persist.off_level.contains_key(&root)
                {
                    entry.saveable = false;
                } else if let Some(&rp) = pos_by_id.get(&root) {
                    entry.chunk = chunk_of_pos(rp[0], rp[2]);
                }
            }
        }
        out
    }

    /// How many live entities this game alone is responsible for writing in a save (`terminal`:
    /// includes owned-but-unheld limbo chunks). Never counts lent chunks or resident regions.
    #[cfg(test)]
    pub(super) fn expected_saveable_entity_count(&self, terminal: bool) -> usize {
        self.collect_save_entity_inventory()
            .into_iter()
            .filter(|e| {
                e.saveable
                    && !self.chunk_owned_by_other_region(e.chunk)
                    && (terminal || self.world.chunks.contains_key(&e.chunk))
            })
            .count()
    }

    /// Reconciles the live entity inventory against the exact set of entity ids written to disk,
    /// detecting both total and partial losses and labelling every unexplained or notable gap.
    pub(super) fn reconcile_entity_save(
        &self,
        inventory: &[SaveEntityEntry],
        held_keys: &HashSet<(i32, i32)>,
        written_ids: &horizon_client::fast_hash::FxHashMap<u32, (i32, i32)>,
        terminal: bool,
    ) -> EntitySaveAudit {
        const SAMPLE_LIMIT: usize = 8;
        let mut audit = EntitySaveAudit {
            held_parcels: self.regions.crossing.held_entities_in_dim(self.dim),
            waiting_parcels: self.regions.crossing.waiting_entities_in_dim(self.dim),
            ..EntitySaveAudit::default()
        };
        let mut push_sample = |label: &str, e: &SaveEntityEntry| {
            if audit.sample.len() < SAMPLE_LIMIT {
                audit.sample.push(format!(
                    "{label}:{} #{} at ({:.1},{:.1},{:.1}) chunk=({},{})",
                    e.kind, e.id, e.pos[0], e.pos[1], e.pos[2], e.chunk.0, e.chunk.1
                ));
            }
        };
        for e in inventory {
            if !e.saveable {
                audit.non_saveable += 1;
                continue;
            }
            if self.chunk_owned_by_other_region(e.chunk) {
                audit.lent_chunk += 1;
                continue;
            }
            let held = held_keys.contains(&e.chunk);
            if !held {
                audit.unheld_chunk += 1;
                if !terminal {
                    continue;
                }
            }
            audit.expected += 1;
            if written_ids.contains_key(&e.id) {
                audit.written += 1;
            } else {
                audit.missing += 1;
                let reason = if held {
                    "missing-from-held-chunk"
                } else {
                    "unheld-chunk"
                };
                push_sample(reason, e);
            }
        }
        if terminal && (audit.held_parcels > 0 || audit.waiting_parcels > 0) {
            self.regions
                .crossing
                .parcel_samples_in_dim(self.dim, &mut audit.sample, SAMPLE_LIMIT);
        }
        audit
    }

    /// Saves every entity of every kind that lies in `keys` into `out`, by chunk.
    pub(super) fn save_every_entity(
        &mut self,
        keys: &HashSet<ChunkKey>,
        out: &mut HashMap<ChunkKey, Vec<(u32, JoinSeq, Tag)>>,
    ) {
        save_entities_of_every_kind!(self, keys, out);
    }
}

/// A non-finite yaw keeps its old value. Only NaN does so for pitch, so infinities clamp.
macro_rules! validated_rotation {
    ($entity:expr, $rotation:expr) => {{
        let [old_yaw, old_pitch] = $entity.rotation();
        let [yaw, pitch] = $rotation;
        let yaw = if yaw.is_finite() { yaw } else { old_yaw };
        let pitch = if pitch.is_nan() { old_pitch } else { pitch };
        [yaw, pitch.clamp(-90.0, 90.0)]
    }};
}

impl Entity for Mob {
    const SERIALIZES_ATTACHMENTS: bool = true;

    fn reset_fall_distance(&mut self) {
        self.fall_distance = 0.0;
    }

    fn set_on_ground(&mut self, on_ground: bool) {
        self.on_ground = on_ground;
    }
    /// `Entity.noPhysics`: written through the mod API; no mob tick rewrites it
    /// (a vex sets it only for the length of its own, custom travel). Its own
    /// field is the write's store, so `stored` is None for a mob.
    fn no_physics(&self, _stored: Option<bool>) -> bool {
        self.no_physics
    }
    /// `Entity.move(MoverType.PISTON, ...)` ends in `setPos`, which `Shulker`
    /// overrides to snap to the block centre.
    fn move_entity(&mut self, gate: &mut MoveGate, movement: Vec3) {
        if gate.skipped() {
            return;
        }
        let moved = self.position.add_vector(movement);
        if self.species() == Species::Shulker {
            crate::mobs::shulker::client_set_pos(self, moved.x, moved.y, moved.z);
        } else {
            self.position = moved;
        }
    }
    fn rotation(&self) -> [f32; 2] {
        [self.yaw, self.head_pitch]
    }
    fn set_rotation(&mut self, rotation: [f32; 2]) {
        let [yaw, pitch] = validated_rotation!(self, rotation);
        self.yaw = yaw;
        self.body_yaw = yaw;
        self.head_yaw = yaw;
        self.head_pitch = pitch;
        self.previous_yaw = self.yaw;
        self.previous_head_pitch = self.head_pitch;
    }
    fn native_type(&self) -> Cow<'static, str> {
        super::native_hooks::mob_kind(self).into()
    }
    fn save_nbt(
        game: &mut Game<'_>,
        index: usize,
        keys: &HashSet<ChunkKey>,
    ) -> Option<(ChunkKey, Tag)> {
        game.save_mob(index, keys)
    }
    fn load_nbt(
        game: &mut Game<'_>,
        kind: &str,
        _uuid: Option<[i32; 4]>,
        _player_uuid: Option<[i32; 4]>,
        tag: Tag,
        transferred: &mut Option<super::entity_initialization::TransferredEntityState>,
    ) -> Result<(), Tag> {
        if !game.loads_as_mob(kind) {
            return Err(tag);
        }
        load_with_transfer!(game, transferred, load_mob, load_mob_transferred, tag, None);
        Ok(())
    }
    stored_motion!(fall_distance, stuck_multiplier);
    fn portal_size(&self) -> Option<(f32, f32)> {
        Some((self.width(), self.height()))
    }
    fn portal_bounds(&self, position: Vec3) -> Option<Aabb> {
        Some(self.bounds_at(position))
    }
    fn sweeps_portals(&self) -> bool {
        true
    }
    fn can_use_portal(&self, game: &Game<'_>) -> bool {
        game.mob_portal_eligible(self)
    }
    /// `PersistentEntitySectionManager.Callback.onRemove`: discard stops
    /// section enumeration immediately, before the entity list is swept; and
    /// `EntitySelectorParser`'s `Entity::isAlive` drops a dying mob at once.
    fn selector_target(&self) -> Option<Target> {
        (!self.removed).then_some(Target::Mob(self.id))
    }
    fn bounds(&self) -> Aabb {
        Mob::bounds(self)
    }
    fn on_ground(&self) -> bool {
        self.on_ground
    }
    /// The type's default: the piston push reads [`Mob::max_up_step`], with
    /// the mob's attribute map.
    fn get_step_height(&self) -> f32 {
        self.kind.step_height as f32
    }
    fn is_alive(&self) -> bool {
        !self.removed && self.alive()
    }
    fn is_removed(&self) -> bool {
        self.removed
    }
    fn is_spectator(&self) -> bool {
        self.extra.spectator
    }
    fn is_living(&self) -> bool {
        true
    }
    /// `Bat.isIgnoringBlockTriggers`.
    fn is_ignoring_block_triggers(&self) -> bool {
        self.species() == Species::Bat
    }
    /// `Warden.ignoreExplosion`: while it digs or emerges.
    fn ignores_explosion(&self, blast: &Blast) -> bool {
        !self.alive()
            || blast.spared == Some(self.id)
            || (self.species() == Species::Warden
                && horizon_client::mobs::warden::digging_or_emerging(self))
    }
    fn explosion_knockback_resistance(
        &self,
        cx: &super::living_attributes::AttributeReads<'_>,
    ) -> f64 {
        super::living_attributes::explosion_knockback_resistance(cx, self)
    }
    /// `getEyeHeight` of the mob as it stands: a baby's, a slime's or a
    /// phantom's own scaled eye height, not the adult kind's. The blast's box
    /// is its real `bounds`, so it needs no override.
    fn explosion_eye_height(&self) -> f64 {
        self.eye_height()
    }
    /// `Entity.push` sets `needsSync`.
    fn push_from_explosion(&mut self, push: Vec3) {
        if let Some(summed) = finite_velocity_add(self.velocity, push) {
            self.velocity = summed;
            self.needs_sync = true;
        }
    }
    fn is_supported_by(&self, pos: BlockPos) -> bool {
        self.supporting == Some([pos.x, pos.y, pos.z])
    }
    fn thunder_hit(&self) -> ThunderHit {
        if self.alive() {
            ThunderHit::Mob
        } else {
            ThunderHit::Untouched
        }
    }
    /// The kind's own size, as the strike has always read it.
    fn thunder_bounds(&self) -> Aabb {
        let (p, w) = (self.position, self.kind.width / 2.0);
        Aabb::new(
            Vec3::new(p.x - w, p.y, p.z - w),
            Vec3::new(p.x + w, p.y + self.kind.height, p.z + w),
        )
    }
}

/// `Entity.setOnGroundWithMovement` also applies to an external shove, even
/// for flyers whose own tick uses setPos. This is independent of arrow embedding.
macro_rules! nonliving_ground {
    () => {
        fn on_ground(&self) -> bool {
            self.on_ground
        }
        fn set_on_ground(&mut self, on_ground: bool) {
            self.on_ground = on_ground;
        }
        fn set_piston_on_ground(&mut self, on_ground: bool) {
            self.on_ground = on_ground;
        }
        fn move_support(&self) -> Option<BlockPos> {
            self.support.supporting_block
        }
        fn refresh_move_support(
            &mut self,
            scene: &mut horizon_client::collisions::SceneCollisions,
            movement: Option<Vec3>,
        ) {
            horizon_client::entities::check_body_support(
                scene,
                self.position,
                Entity::bounds(self),
                self.on_ground,
                movement,
                None,
                &mut self.support,
            );
        }
    };
}

impl Entity for ItemEntity {
    nonliving_ground!();
    fn ticks_after_projectiles(&self) -> bool {
        true
    }
    fn portal_opens_tick(&self) -> bool {
        true
    }
    fn set_position(&mut self, position: Vec3) {
        ItemEntity::set_position(self, position);
    }

    fn reset_fall_distance(&mut self) {
        self.fall_distance = 0.0;
    }
    fn move_entity(&mut self, gate: &mut MoveGate, movement: Vec3) {
        if gate.skipped() {
            return;
        }
        ItemEntity::set_position(self, self.position.add_vector(movement));
    }

    fn rotation(&self) -> [f32; 2] {
        self.rotation
    }
    fn set_rotation(&mut self, rotation: [f32; 2]) {
        self.rotation = validated_rotation!(self, rotation);
    }
    fn fluid_eye_y(&self) -> f64 {
        ItemEntity::fluid_eye_y(self)
    }
    fn native_type(&self) -> Cow<'static, str> {
        "minecraft:item".into()
    }
    fixed_entity_nbt!(
        "minecraft:item",
        save_item,
        load_item,
        load_item_transferred
    );
    stored_motion!(fall_distance, stuck);
    fn portal_size(&self) -> Option<(f32, f32)> {
        let [w, h, _] = self.dims();
        Some((w, h))
    }
    fn selector_target(&self) -> Option<Target> {
        Some(Target::Item(self.id))
    }
    fn thunder_hit(&self) -> ThunderHit {
        ThunderHit::Item
    }
    fn ignores_explosion(&self, blast: &Blast) -> bool {
        blast.items_ignore
    }
    fn explosion_eye_height(&self) -> f64 {
        ItemEntity::EYE_HEIGHT
    }
    fn bounds(&self) -> Aabb {
        ItemEntity::bounds(self)
    }
    fn piston_slime_bounce(&mut self, movement: Direction) {
        ItemEntity::piston_slime_bounce(self, movement);
    }
}

impl Entity for ExperienceOrb {
    nonliving_ground!();
    fn set_position(&mut self, position: Vec3) {
        ExperienceOrb::set_position(self, position);
    }

    fn reset_fall_distance(&mut self) {
        self.fall_distance = 0.0;
    }
    fn move_entity(&mut self, gate: &mut MoveGate, movement: Vec3) {
        if gate.skipped() {
            return;
        }
        self.set_position(self.position.add_vector(movement));
    }

    fn rotation(&self) -> [f32; 2] {
        self.rotation
    }
    fn set_rotation(&mut self, rotation: [f32; 2]) {
        self.rotation = validated_rotation!(self, rotation);
    }
    fn ticks_after_projectiles(&self) -> bool {
        true
    }
    fn native_type(&self) -> Cow<'static, str> {
        "minecraft:experience_orb".into()
    }
    fixed_entity_nbt!(
        "minecraft:experience_orb",
        save_orb,
        load_orb,
        load_orb_transferred
    );
    stored_motion!(fall_distance);
    fn portal_size(&self) -> Option<(f32, f32)> {
        let [w, h, _] = self.dims();
        Some((w, h))
    }
    /// An older one ticks before the boats and stands (`ordered_tick.rs`).
    fn portal_opens_tick(&self) -> bool {
        true
    }
    fn selector_target(&self) -> Option<Target> {
        Some(Target::Orb(self.id))
    }
    fn thunder_hit(&self) -> ThunderHit {
        ThunderHit::Orb
    }
    fn explosion_eye_height(&self) -> f64 {
        f64::from(0.5f32 * 0.85f32)
    }
    fn bounds(&self) -> Aabb {
        ExperienceOrb::bounds(self)
    }
    fn piston_slime_bounce(&mut self, movement: Direction) {
        self.velocity = piston_push::bounce_velocity(movement, self.velocity);
        self.on_ground = false;
        self.support = Default::default();
    }
}

impl Entity for Boat {
    nonliving_ground!();
    fn reset_fall_distance(&mut self) {
        self.fall_distance = 0.0;
    }
    fn move_entity(&mut self, gate: &mut MoveGate, movement: Vec3) {
        if gate.skipped() {
            return;
        }
        let position = self.position_mut();
        *position = position.add_vector(movement);
    }

    fn rotation(&self) -> [f32; 2] {
        [self.yaw, self.pitch]
    }
    fn set_rotation(&mut self, rotation: [f32; 2]) {
        let [yaw, pitch] = validated_rotation!(self, rotation);
        self.yaw = yaw;
        self.previous_yaw = yaw;
        self.pitch = pitch;
        self.previous_pitch = self.pitch;
    }
    fn native_type(&self) -> Cow<'static, str> {
        self.entity_type().into()
    }
    fn save_nbt(
        game: &mut Game<'_>,
        index: usize,
        keys: &HashSet<ChunkKey>,
    ) -> Option<(ChunkKey, Tag)> {
        game.save_boat(index, keys)
    }
    fn load_nbt(
        game: &mut Game<'_>,
        kind: &str,
        uuid: Option<[i32; 4]>,
        _player_uuid: Option<[i32; 4]>,
        tag: Tag,
        transferred: &mut Option<super::entity_initialization::TransferredEntityState>,
    ) -> Result<(), Tag> {
        if !game.loads_as_boat(kind) {
            return Err(tag);
        }
        load_with_transfer!(
            game,
            transferred,
            load_boat,
            load_boat_transferred,
            tag,
            uuid,
            kind
        );
        Ok(())
    }
    stored_motion!(fall_distance, stuck);
    fn is_vehicle(&self) -> bool {
        true
    }
    /// `Boat.getEyeY`: the top of the 0.5625 box, or the `entity_size` answer's eye height.
    fn fluid_eye_y(&self) -> f64 {
        self.position.y + self.eye_height()
    }
    fn portal_size(&self) -> Option<(f32, f32)> {
        let [w, h, _] = self.dims();
        Some((w, h))
    }
    fn can_use_portal(&self, game: &Game<'_>) -> bool {
        game.vehicle_can_use_portal(self.id)
    }
    fn selector_target(&self) -> Option<Target> {
        Some(Target::Boat(self.id))
    }
    fn thunder_hit(&self) -> ThunderHit {
        ThunderHit::Vehicle
    }
    fn ignores_explosion(&self, blast: &Blast) -> bool {
        blast.vehicles_ignore
    }
    /// `EntityType.OAK_BOAT & co`: the full 0.5625.
    fn explosion_eye_height(&self) -> f64 {
        0.5625
    }
    fn bounds(&self) -> Aabb {
        Boat::bounds(self)
    }
}

impl Entity for Minecart {
    nonliving_ground!();
    fn reset_fall_distance(&mut self) {
        self.fall_distance = 0.0;
    }
    fn move_entity(&mut self, gate: &mut MoveGate, movement: Vec3) {
        if gate.skipped() {
            return;
        }
        let position = self.position_mut();
        *position = position.add_vector(movement);
    }

    fn rotation(&self) -> [f32; 2] {
        [self.yaw, self.pitch]
    }
    fn set_rotation(&mut self, rotation: [f32; 2]) {
        let [yaw, pitch] = validated_rotation!(self, rotation);
        self.yaw = yaw;
        self.pitch = pitch;
    }
    fn native_type(&self) -> Cow<'static, str> {
        self.kind.id().into()
    }
    fn save_nbt(
        game: &mut Game<'_>,
        index: usize,
        keys: &HashSet<ChunkKey>,
    ) -> Option<(ChunkKey, Tag)> {
        game.save_cart(index, keys)
    }
    fn load_nbt(
        game: &mut Game<'_>,
        kind: &str,
        uuid: Option<[i32; 4]>,
        _player_uuid: Option<[i32; 4]>,
        tag: Tag,
        transferred: &mut Option<super::entity_initialization::TransferredEntityState>,
    ) -> Result<(), Tag> {
        if !loads_as_cart(kind) {
            return Err(tag);
        }
        load_with_transfer!(
            game,
            transferred,
            load_cart,
            load_cart_transferred,
            tag,
            uuid,
            kind
        );
        Ok(())
    }
    stored_motion!(fall_distance, stuck);
    fn is_vehicle(&self) -> bool {
        true
    }
    fn portal_size(&self) -> Option<(f32, f32)> {
        let [w, h, _] = self.dims();
        Some((w, h))
    }
    /// `AbstractMinecart.applyEffectsFromBlocks`: without `minecart_improvements`
    /// only the blocks where the cart is.
    fn portal_on_the_way(&self, game: &Game<'_>) -> bool {
        game.minecart_improvements()
    }
    fn can_use_portal(&self, game: &Game<'_>) -> bool {
        game.vehicle_can_use_portal(self.id)
    }
    fn selector_target(&self) -> Option<Target> {
        Some(Target::Cart(self.id))
    }
    fn thunder_hit(&self) -> ThunderHit {
        ThunderHit::Vehicle
    }
    fn ignores_explosion(&self, blast: &Blast) -> bool {
        blast.vehicles_ignore
    }
    fn bounds(&self) -> Aabb {
        Minecart::bounds(self)
    }
    /// `tick_blocks` sweeps minecarts along with the players.
    fn sweeps_blocks_inside(&self) -> bool {
        false
    }
}

/// Width and height `EntityType.ARMOR_STAND` gives a stand.
fn armor_stand_size(stand: &ArmorStand) -> (f64, f64) {
    if stand.marker {
        (0.0, 0.0)
    } else if stand.small {
        (0.25, f64::from(0.9875f32))
    } else {
        (0.5, f64::from(1.975f32))
    }
}

impl Entity for ArmorStand {
    fn reset_fall_distance(&mut self) {
        self.enchantment_fall_distance = 0.0;
    }
    fn move_entity(&mut self, gate: &mut MoveGate, movement: Vec3) {
        if gate.skipped() {
            return;
        }
        let position = self.position_mut();
        *position = position.add_vector(movement);
    }

    fn set_on_ground(&mut self, on_ground: bool) {
        self.on_ground = on_ground;
    }
    fn rotation(&self) -> [f32; 2] {
        [self.yaw, self.pitch]
    }
    fn set_rotation(&mut self, rotation: [f32; 2]) {
        let [yaw, pitch] = validated_rotation!(self, rotation);
        self.yaw = yaw;
        self.previous_yaw = yaw;
        self.pitch = pitch;
        self.previous_pitch = self.pitch;
    }
    fn fluid_eye_y(&self) -> f64 {
        ArmorStand::fluid_eye_y(self)
    }
    fn native_type(&self) -> Cow<'static, str> {
        super::armor_stands::TYPE_ID.into()
    }
    fixed_entity_nbt!(
        "minecraft:armor_stand",
        save_armor_stand,
        load_armor_stand,
        load_armor_stand_transferred
    );
    stored_motion!(enchantment_fall_distance, stuck);
    fn selector_target(&self) -> Option<Target> {
        Some(Target::Stand(self.id))
    }
    /// `ArmorStand.ignoreExplosion`: a visible stand feels only a burst that
    /// affects block-like entities (`items_ignore` is that flag, negated).
    fn ignores_explosion(&self, blast: &Blast) -> bool {
        self.invisible || blast.items_ignore
    }
    /// `EntityType.ARMOR_STAND`'s size, halved when small; a marker has none.
    fn explosion_box(&self) -> Aabb {
        let (w, h) = armor_stand_size(self);
        let half = w / 2.0;
        let p = self.position;
        Aabb::new(
            Vec3::new(p.x - half, p.y, p.z - half),
            Vec3::new(p.x + half, p.y + h, p.z + half),
        )
    }
    fn explosion_eye_height(&self) -> f64 {
        if self.marker {
            0.0
        } else if self.small {
            f64::from(0.9875f32)
        } else {
            f64::from(1.7775f32)
        }
    }
    /// A burst of wind pushes a stand that a blast only breaks.
    fn pushed_by_wind(&self) -> bool {
        true
    }
    fn bounds(&self) -> Aabb {
        ArmorStand::bounds(self)
    }
    fn on_ground(&self) -> bool {
        self.on_ground
    }
    /// A living entity's own flag too: keeping the old support flag would run
    /// Frost Walker while the stand is moving over open water.
    fn set_piston_on_ground(&mut self, on_ground: bool) {
        self.on_ground = on_ground;
    }
    fn is_living(&self) -> bool {
        true
    }
    /// `ArmorStand.isIgnoringBlockTriggers`.
    fn is_ignoring_block_triggers(&self) -> bool {
        self.marker
    }
    /// A NoGravity stand is not swept for the blocks it stands in (plates,
    /// fire): measured beside the real server, it never presses a plate nor
    /// catches fire, and does again once `NoGravity` is cleared. A marker is
    /// not either: `ArmorStand.hasPhysics` is false for it too, so
    /// `noPhysics` keeps it out of `applyEffectsFromBlocks`.
    fn sweeps_blocks_inside(&self) -> bool {
        !self.marker && !self.no_gravity
    }
    fn pushed_by_explosion(&self) -> bool {
        false
    }
    /// `Entity.noPhysics`: `Marker` or `NoGravity` unless a mod wrote it,
    /// recomputed from them on load because `readAdditionalSaveData` does.
    /// Its own field is the write's store, so `stored` is None for a stand.
    fn no_physics(&self, _stored: Option<bool>) -> bool {
        self.no_physics.unwrap_or(self.marker || self.no_gravity)
    }
    /// `ArmorStand.getPistonPushReaction`: a marker is ignored.
    fn get_piston_push_reaction(&self) -> PushReaction {
        if self.marker {
            PushReaction::IgnoreEntity
        } else {
            PushReaction::PushPull
        }
    }
    /// `ArmorStand.getDefaultDimensions`: the box a portal sweep follows, and
    /// the size its exit is placed by. `ArmorStand.readAdditionalSaveData`
    /// makes a stand without `hasPhysics` (a marker or a `NoGravity` one)
    /// `noPhysics`, so `Entity.isAffectedByBlocks` never runs its sweep and it
    /// enters no portal; a marker's box is `MARKER_DIMENSIONS`, 0 by 0, too.
    fn portal_size(&self) -> Option<(f32, f32)> {
        if self.marker || self.no_gravity {
            return None;
        }
        let (width, height) = armor_stand_size(self);
        Some((width as f32, height as f32))
    }
    fn portal_opens_tick(&self) -> bool {
        true
    }
}

impl Entity for PrimedTnt {
    nonliving_ground!();
    fn reset_fall_distance(&mut self) {
        self.fall_distance = 0.0;
    }
    fn move_entity(&mut self, gate: &mut MoveGate, movement: Vec3) {
        if gate.skipped() {
            return;
        }
        let position = self.position_mut();
        *position = position.add_vector(movement);
    }

    fn rotation(&self) -> [f32; 2] {
        self.rotation
    }
    fn set_rotation(&mut self, rotation: [f32; 2]) {
        self.rotation = validated_rotation!(self, rotation);
    }
    fn ticks_after_projectiles(&self) -> bool {
        true
    }
    fn waits_for_spawn_packet(&self) -> bool {
        true
    }
    fn native_type(&self) -> Cow<'static, str> {
        "minecraft:tnt".into()
    }
    fn save_nbt(
        game: &mut Game<'_>,
        index: usize,
        keys: &HashSet<ChunkKey>,
    ) -> Option<(ChunkKey, Tag)> {
        game.save_tnt(index, keys)
    }
    fn load_nbt(
        game: &mut Game<'_>,
        kind: &str,
        uuid: Option<[i32; 4]>,
        _player_uuid: Option<[i32; 4]>,
        tag: Tag,
        transferred: &mut Option<super::entity_initialization::TransferredEntityState>,
    ) -> Result<(), Tag> {
        if !loads_as_tnt(kind) {
            return Err(tag);
        }
        load_with_transfer!(game, transferred, load_tnt, load_tnt_transferred, tag, uuid);
        Ok(())
    }
    stored_motion!(fall_distance, stuck);
    /// `EntityTypes.TNT`'s explicit `eyeHeight(0.15F)`. Nothing vanilla reads
    /// for TNT depends on it (only `isEyeInFluid` does), but it is the type's.
    fn fluid_eye_y(&self) -> f64 {
        self.position.y + f64::from(0.15_f32)
    }
    /// `PrimedTnt` is 0.98 across.
    fn portal_size(&self) -> Option<(f32, f32)> {
        let [w, h, _] = self.dims();
        Some((w, h))
    }
    fn can_use_portal(&self, game: &Game<'_>) -> bool {
        game.tnt_can_use_portal(self.id)
    }
    /// An older one ticks before the boats and stands (`ordered_tick.rs`).
    fn portal_opens_tick(&self) -> bool {
        true
    }
    fn selector_target(&self) -> Option<Target> {
        Some(Target::Tnt(self.id))
    }
    /// Pushed from its position, not its eyes.
    fn explosion_eye_height(&self) -> f64 {
        0.0
    }
    fn bounds(&self) -> Aabb {
        PrimedTnt::bounds(self)
    }
    fn piston_slime_bounce(&mut self, movement: Direction) {
        self.velocity = piston_push::bounce_velocity(movement, self.velocity);
        // Leave the ground so the next tick does not apply the on-ground
        // Y * -0.5 friction that cancels the launch.
        self.on_ground = false;
        self.support = Default::default();
    }
}

/// The listed row is boxed (`Game::falling`), so the row is the entity.
impl Entity for Box<FallingBlock> {
    nonliving_ground!();
    fn reset_fall_distance(&mut self) {
        self.fall_distance = 0.0;
    }
    fn move_entity(&mut self, gate: &mut MoveGate, movement: Vec3) {
        if gate.skipped() {
            return;
        }
        let position = self.position_mut();
        *position = position.add_vector(movement);
    }
    fn rotation(&self) -> [f32; 2] {
        self.rotation
    }
    fn set_rotation(&mut self, rotation: [f32; 2]) {
        self.rotation = validated_rotation!(self, rotation);
    }
    fn ticks_after_projectiles(&self) -> bool {
        true
    }
    fn waits_for_spawn_packet(&self) -> bool {
        true
    }
    fn native_type(&self) -> Cow<'static, str> {
        "minecraft:falling_block".into()
    }
    fixed_entity_nbt!(
        "minecraft:falling_block",
        save_falling,
        load_falling,
        load_falling_transferred
    );
    stored_motion!(fall_distance, stuck);
    fn selector_target(&self) -> Option<Target> {
        Some(Target::Falling(self.id))
    }
    fn bounds(&self) -> Aabb {
        FallingBlock::bounds(self)
    }
}

impl Entity for Projectile {
    nonliving_ground!();
    fn reset_fall_distance(&mut self) {
        // An explicit reset after flight supersedes what its contact sweep kept.
        let _ = self.take_block_contact_fall_distances();
        self.fall_distance = 0.0;
        if let Some(arrow) = self.arrow.as_deref_mut() {
            arrow.fall_distance = 0.0;
        }
    }
    fn portal_after_move(&self) -> bool {
        !matches!(
            self.kind,
            horizon_client::projectiles::ProjectileKind::LlamaSpit
                | horizon_client::projectiles::ProjectileKind::ShulkerBullet { .. }
        )
    }
    fn portal_again_after_move(&self) -> bool {
        matches!(
            self.kind,
            horizon_client::projectiles::ProjectileKind::ShulkerBullet { .. }
        )
    }
    fn rotation(&self) -> [f32; 2] {
        [self.yaw, self.pitch]
    }
    fn set_rotation(&mut self, rotation: [f32; 2]) {
        let [yaw, pitch] = validated_rotation!(self, rotation);
        self.yaw = yaw;
        self.pitch = pitch;
        self.previous_yaw = self.yaw;
        self.previous_pitch = self.pitch;
    }
    fn native_type(&self) -> Cow<'static, str> {
        self.entity_type().into()
    }
    fn saves_in_chunk(&self) -> bool {
        !self.is_removed() && horizon_client::entity_nbt::saved_with_chunk(self)
    }
    fn save_nbt(
        game: &mut Game<'_>,
        index: usize,
        keys: &HashSet<ChunkKey>,
    ) -> Option<(ChunkKey, Tag)> {
        game.save_projectile(index, keys)
    }
    fn load_nbt(
        game: &mut Game<'_>,
        kind: &str,
        uuid: Option<[i32; 4]>,
        player_uuid: Option<[i32; 4]>,
        tag: Tag,
        transferred: &mut Option<super::entity_initialization::TransferredEntityState>,
    ) -> Result<(), Tag> {
        match kind {
            "minecraft:arrow" | "minecraft:spectral_arrow" => {
                load_with_transfer!(
                    game,
                    transferred,
                    load_arrow,
                    load_arrow_transferred,
                    tag,
                    uuid,
                    player_uuid
                )
            }
            "minecraft:llama_spit" | "minecraft:shulker_bullet" => {
                load_with_transfer!(
                    game,
                    transferred,
                    load_spit_or_bullet,
                    load_spit_or_bullet_transferred,
                    tag,
                    uuid,
                    player_uuid
                )
            }
            "minecraft:fireball"
            | "minecraft:small_fireball"
            | "minecraft:dragon_fireball"
            | "minecraft:wind_charge"
            | "minecraft:breeze_wind_charge"
            | "minecraft:wither_skull" => load_with_transfer!(
                game,
                transferred,
                load_fireball,
                load_fireball_transferred,
                tag,
                uuid,
                player_uuid
            ),
            id if horizon_client::entity_nbt::throwable_kind(id).is_some() => {
                load_with_transfer!(
                    game,
                    transferred,
                    load_throwable,
                    load_throwable_transferred,
                    tag,
                    uuid,
                    player_uuid
                )
            }
            _ => return Err(tag),
        }
        Ok(())
    }
    stored_motion!(fall_distance, stuck_speed);
    /// Arrows and the thrown items and fireballs a chunk saves.
    fn portal_size(&self) -> Option<(f32, f32)> {
        (super::nether_portal::is_arrow(self) || super::nether_portal::is_portal_projectile(self))
            .then(|| super::nether_portal::projectile_box(self))
    }
    fn portal_from(&self) -> Option<Vec3> {
        Some(self.previous)
    }
    /// A llama's spit applies no block effects (`LlamaSpit.tick`): it flies past.
    fn portal_sweeps(&self) -> bool {
        (!super::nether_portal::is_arrow(self) || !self.stuck || self.previous != self.position)
            && !matches!(
                self.kind,
                horizon_client::projectiles::ProjectileKind::LlamaSpit
            )
    }
    fn selector_target(&self) -> Option<Target> {
        use horizon_client::projectiles::ProjectileKind as K;
        // The kinds /data can write (entity_nbt).
        let selectable = self.is_arrow()
            || horizon_client::entity_nbt::saved_with_chunk(self)
            || matches!(
                self.kind,
                K::LargeFireball { .. }
                    | K::SmallFireball
                    | K::DragonFireball
                    | K::WindCharge
                    | K::BreezeWindCharge
            );
        selectable.then_some(Target::Projectile(self.id))
    }
    /// `AbstractArrow.push` does nothing in the ground; a wind charge's motion
    /// stays 0.
    fn pushed_by_explosion(&self) -> bool {
        !self.stuck && !self.kind.ignores_blast()
    }
    fn explosion_eye_height(&self) -> f64 {
        self.eye_height()
    }
    fn push_from_explosion(&mut self, push: Vec3) {
        if let Some(summed) = finite_velocity_add(self.velocity, push) {
            self.velocity = summed;
            self.needs_sync = true;
        }
    }
    fn bounds(&self) -> Aabb {
        Projectile::bounds(self)
    }
    /// A shulker bullet's, set when it is made, unless a mod wrote one: the
    /// write has no field on this struct and lands in `stored`, so a cleared
    /// flag is what the movement code reads; an arrow's `AbstractArrow.noPhysics`.
    fn no_physics(&self, stored: Option<bool>) -> bool {
        stored.unwrap_or_else(|| {
            matches!(self.kind, ProjectileKind::ShulkerBullet { .. })
                || self.arrow.as_ref().is_some_and(|a| a.no_physics)
        })
    }
    fn move_entity(&mut self, gate: &mut MoveGate, movement: Vec3) {
        if gate.skipped() {
            return;
        }
        Projectile::move_by_piston(self, movement);
    }
    fn piston_release_bounds(&self) -> Option<Aabb> {
        Projectile::piston_release_bounds(self)
    }
    fn release_after_piston(&mut self, no_block_collision: bool) {
        Projectile::release_after_piston(self, no_block_collision);
    }
    fn piston_slime_bounce(&mut self, movement: Direction) {
        Projectile::piston_slime_bounce(self, movement);
    }
}

impl Entity for Rocket {
    nonliving_ground!();
    fn reset_fall_distance(&mut self) {
        self.fall_distance = 0.0;
    }
    fn move_entity(&mut self, gate: &mut MoveGate, movement: Vec3) {
        if gate.skipped() {
            return;
        }
        let position = self.position_mut();
        *position = position.add_vector(movement);
    }
    fn rotation(&self) -> [f32; 2] {
        self.rotation
    }
    fn set_rotation(&mut self, rotation: [f32; 2]) {
        self.rotation = validated_rotation!(self, rotation);
    }
    fn native_type(&self) -> Cow<'static, str> {
        "minecraft:firework_rocket".into()
    }
    fn save_nbt(
        game: &mut Game<'_>,
        index: usize,
        keys: &HashSet<ChunkKey>,
    ) -> Option<(ChunkKey, Tag)> {
        game.save_rocket(index, keys)
    }
    fn load_nbt(
        game: &mut Game<'_>,
        kind: &str,
        uuid: Option<[i32; 4]>,
        player_uuid: Option<[i32; 4]>,
        tag: Tag,
        transferred: &mut Option<super::entity_initialization::TransferredEntityState>,
    ) -> Result<(), Tag> {
        if !(kind == "minecraft:firework_rocket") {
            return Err(tag);
        }
        load_with_transfer!(
            game,
            transferred,
            load_rocket,
            load_rocket_transferred,
            tag,
            uuid,
            player_uuid
        );
        Ok(())
    }
    stored_motion!(fall_distance, stuck);
    /// A rocket that carries its owner stays.
    fn portal_size(&self) -> Option<(f32, f32)> {
        (self.attached_to.is_none() && !self.attached).then(|| {
            let [w, h, _] = self.dims();
            (w, h)
        })
    }
    fn portal_from(&self) -> Option<Vec3> {
        Some(self.previous)
    }
    fn portal_opens_tick(&self) -> bool {
        true
    }
    fn selector_target(&self) -> Option<Target> {
        Some(Target::Rocket(self.id))
    }
    /// 0.25 tall with no declared eye height, so the default
    /// `height * 0.85F` (in `f32`), widened to `f64` here.
    fn explosion_eye_height(&self) -> f64 {
        f64::from(0.25f32 * 0.85f32)
    }
    fn bounds(&self) -> Aabb {
        Rocket::bounds(self)
    }
    /// `FireworkRocketEntity.tick`: boosting a player skips the step.
    fn sweeps_blocks_inside(&self) -> bool {
        !self.attached
    }
}

impl Entity for ThrownTrident {
    nonliving_ground!();
    fn reset_fall_distance(&mut self) {
        self.fall_distance = 0.0;
    }
    fn portal_after_move(&self) -> bool {
        true
    }
    fn rotation(&self) -> [f32; 2] {
        [self.yaw, self.pitch]
    }
    fn set_rotation(&mut self, rotation: [f32; 2]) {
        let [yaw, pitch] = validated_rotation!(self, rotation);
        self.yaw = yaw;
        self.pitch = pitch;
    }
    fn native_type(&self) -> Cow<'static, str> {
        "minecraft:trident".into()
    }
    fixed_entity_nbt!(
        "minecraft:trident",
        save_trident,
        load_trident,
        load_trident_transferred
    );
    stored_motion!(fall_distance);
    fn portal_size(&self) -> Option<(f32, f32)> {
        let [w, h, _] = self.dims();
        Some((w, h))
    }
    fn portal_from(&self) -> Option<Vec3> {
        Some(self.previous)
    }
    /// Nor does one that flies back to its owner (`Entity.isAffectedByBlocks`:
    /// not with `noPhysics`).
    fn portal_sweeps(&self) -> bool {
        !self.no_physics && (!self.in_ground || self.previous != self.position)
    }
    fn selector_target(&self) -> Option<Target> {
        Some(Target::Trident(self.id))
    }
    /// Like any arrow (`AbstractArrow.push`) not pushed while in the ground.
    fn pushed_by_explosion(&self) -> bool {
        !self.in_ground
    }
    /// `EntityType.TRIDENT`: eyes at 0.13, or the `entity_size` answer's eye height.
    fn explosion_eye_height(&self) -> f64 {
        self.eye_height()
    }
    fn bounds(&self) -> Aabb {
        ThrownTrident::bounds(self)
    }
    /// `AbstractArrow.noPhysics`, set once a loyal trident turns back. Its own
    /// field is the write's store, so `stored` is None for a trident.
    fn no_physics(&self, _stored: Option<bool>) -> bool {
        self.no_physics
    }
    fn move_entity(&mut self, gate: &mut MoveGate, movement: Vec3) {
        if gate.skipped() {
            return;
        }
        ThrownTrident::move_by_piston(self, movement);
    }
    fn piston_release_bounds(&self) -> Option<Aabb> {
        ThrownTrident::piston_release_bounds(self)
    }
    fn release_after_piston(&mut self, no_block_collision: bool) {
        ThrownTrident::release_after_piston(self, no_block_collision);
    }
    fn piston_slime_bounce(&mut self, movement: Direction) {
        ThrownTrident::piston_slime_bounce(self, movement);
    }
    /// `GameLevel::tick_blocks` sweeps tridents itself.
    fn sweeps_blocks_inside(&self) -> bool {
        false
    }
}

impl EntityRules for Box<FallingBlock> {
    fn is_no_gravity(&self) -> bool {
        (**self).is_no_gravity()
    }
    fn get_default_gravity(&self) -> f64 {
        (**self).get_default_gravity()
    }
}

impl EntityRules for FallingBlock {
    fn is_no_gravity(&self) -> bool {
        self.no_gravity
    }
    /// `FallingBlockEntity.getDefaultGravity`.
    fn get_default_gravity(&self) -> f64 {
        0.04
    }
}

#[cfg(test)]
mod dropped_item_eye_height_tests {
    use super::Entity as _;
    use horizon_client::entities::ItemEntity;
    use horizon_client::items::ItemStack;
    use horizon_core::geometry::Vec3;

    /// `ServerExplosion` aims knockback `getEyeHeight` above the feet; for a
    /// dropped item that is vanilla's `float` `0.2125F` widened to `f64`,
    /// which differs bit-for-bit from the `f64` literal `0.2125`.
    #[test]
    fn a_dropped_item_explosion_eye_height_is_the_widened_float() {
        let item = ItemEntity::new(
            1,
            ItemStack::new("minecraft:stone", 1),
            Vec3::new(0.5, 64.0, 0.5),
            Vec3::ZERO,
            0.0,
        );
        let widened = f64::from(0.2125f32);
        assert_eq!(item.explosion_eye_height().to_bits(), widened.to_bits());
        assert_eq!(
            item.explosion_eye_height().to_bits(),
            ItemEntity::EYE_HEIGHT.to_bits()
        );
        assert_ne!(item.explosion_eye_height().to_bits(), 0.2125f64.to_bits());
    }
}

#[cfg(test)]
mod no_gravity_stand_tests {
    use super::Entity as _;
    use horizon_client::entities::ArmorStand;
    use horizon_core::geometry::Vec3;

    #[test]
    fn a_no_gravity_stand_is_not_swept_for_the_blocks_it_is_in() {
        let mut stand = ArmorStand::new(1, Vec3::new(0.5, 100.0, 0.5), 0.0);
        // A resting stand presses a plate (measured beside the real server)...
        assert!(stand.sweeps_blocks_inside() && stand.triggers_blocks());
        // ...a NoGravity one does not, nor does a marker.
        stand.no_gravity = true;
        assert!(!stand.sweeps_blocks_inside());
        stand.no_gravity = false;
        stand.marker = true;
        assert!(!stand.sweeps_blocks_inside());
        assert!(!stand.triggers_blocks());
    }
}

#[cfg(test)]
mod portal_bounds_tests {
    use super::Entity as _;
    use crate::mobs::{Anim, Brain, Flags, Mob, MobType, Part, Species, shulker::PEEK};
    use horizon_core::geometry::Vec3;
    use std::sync::Arc;

    /// A shulker's type, without the resource tables a `Game` fixture needs.
    fn shulker_kind() -> Arc<MobType> {
        Arc::new(MobType {
            shadow: None,
            id: "minecraft:shulker".into(),
            species: Species::Shulker,
            width: 1.0,
            height: 1.0,
            eye_height: 0.5,
            category: "creature".into(),
            max_health: 30.0,
            speed: 0.0,
            flying_speed: 0.0,
            attack_damage: 0.0,
            attack_knockback: 0.0,
            follow_range: 16.0,
            step_height: 0.5,
            armor: 0.0,
            armor_toughness: 0.0,
            knockback_resistance: 0.0,
            jump_strength: 0.42,
            spawn_reinforcements: 0.0,
            attributes: Arc::default(),
            item_stack_limits: Default::default(),
            attribute_bounds: Default::default(),
            gravity: 0.08,
            safe_fall_distance: 3.0,
            fall_damage_multiplier: 1.0,
            water_efficiency: 0.0,
            water_slowdown: 0.8,
            air_speed: 0.02,
            baby_scale: 0.5,
            always_baby: false,
            experience_multiplier: 1.0,
            head_rot_speed: 10.0,
            max_head_x_rot: 40.0,
            max_head_y_rot: 180.0,
            ambient_interval: 120,
            flags: Flags::default(),
            model: Arc::new(Part {
                name: "root".into(),
                pose: [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
                polygons: Vec::new(),
                children: Vec::new(),
            }),
            layers: Default::default(),
            texture: String::new(),
            brain: Brain::Passive,
            anim: Anim::Rabbit,
            sounds: [""; 3],
            sound_overrides: Default::default(),
            food: Arc::default(),
            tempt: Arc::default(),
            passenger_attachments: Vec::new(),
        })
    }

    /// F3+B and the portal sweep follow `Entity.getBoundingBox`: an open
    /// shulker's lid box, not the fixed 1x1x1 its width and height describe.
    #[test]
    fn an_open_lid_is_in_the_debug_and_portal_box() {
        for face in 0..6u8 {
            let mut m = Mob::new(1, shulker_kind(), Vec3::new(0.5, 4.0, 0.5), 0.0);
            m.extra.variant3 = face;
            m.anim.v[PEEK] = 1.0;
            let bounds = m.bounds();
            let portal = m.portal_bounds(m.position).unwrap();
            assert_eq!(portal.min_position(), bounds.min_position(), "face {face}");
            assert_eq!(portal.max_position(), bounds.max_position(), "face {face}");
        }
    }
}

#[cfg(test)]
mod load_claim_tests {
    /// `Mob` is first in `entity_lists!` and claims every id in `mob_types`;
    /// the old load tried every other kind first. Both agree only while no
    /// mob species shares an id with another kind, which this checks.
    #[test]
    fn no_mob_species_is_an_id_another_kind_loads() {
        let others = [
            "minecraft:item",
            "minecraft:experience_orb",
            "minecraft:arrow",
            "minecraft:spectral_arrow",
            "minecraft:llama_spit",
            "minecraft:shulker_bullet",
            "minecraft:fireball",
            "minecraft:small_fireball",
            "minecraft:wind_charge",
            "minecraft:breeze_wind_charge",
            "minecraft:falling_block",
            "minecraft:trident",
            "minecraft:firework_rocket",
            "minecraft:tnt",
            "minecraft:armor_stand",
            "minecraft:ominous_item_spawner",
            "minecraft:ender_dragon",
            "minecraft:end_crystal",
            "minecraft:item_frame",
            "minecraft:glow_item_frame",
            "minecraft:cushion",
            "minecraft:painting",
        ];
        for def in horizon_client::mobs::species::ALL {
            let id = format!("minecraft:{}", def.name);
            assert!(!others.contains(&id.as_str()), "{id}");
            assert!(
                horizon_client::entity_nbt::throwable_kind(&id).is_none(),
                "{id}"
            );
            assert!(super::super::boats::any_boat_wood(&id).is_none(), "{id}");
            assert!(
                super::super::minecarts::CartKind::from_id(&id).is_none(),
                "{id}"
            );
        }
    }
}

#[cfg(test)]
mod trident_selector_tests {
    use super::Entity as _;
    use crate::game::{commands::Target, trident::ThrownTrident};
    use horizon_core::geometry::Vec3;

    /// `@e`, `/kill` and `/data` reach a thrown trident like any other entity
    /// (`EntityTypeTest.forClass(Entity.class)`: every entity in the level).
    #[test]
    fn a_thrown_trident_is_a_selector_target() {
        let t = ThrownTrident::remote(9, Vec3::new(0.5, 100.0, 0.5), 0.0, 0.0);
        assert_eq!(t.selector_target(), Some(Target::Trident(9)));
    }
}

#[cfg(test)]
#[path = "entity/restore_tests.rs"]
mod restore_tests;

#[cfg(test)]
#[path = "entity/passing_walk_tests.rs"]
mod passing_walk_tests;

#[cfg(test)]
mod join_order_tests {
    use super::{EntityHandle, EntityLists, JoinOrderError};
    use crate::game::{boats::Boat, fireworks::Rocket, trident::ThrownTrident};
    use horizon_client::entities::ArmorStand;
    use horizon_client::join_seq::JoinList;
    use horizon_core::geometry::Vec3;

    fn at() -> Vec3 {
        Vec3::new(0.5, 100.0, 0.5)
    }

    #[derive(Default)]
    struct Lists {
        stands: JoinList<ArmorStand>,
        tridents: JoinList<ThrownTrident>,
        rockets: JoinList<Rocket>,
        boats: JoinList<Boat, false>,
    }

    impl Lists {
        fn view(&self) -> EntityLists<'_> {
            EntityLists {
                mobs: &[],
                dropped: &[],
                boats: &self.boats,
                carts: &[],
                armor_stands: &self.stands,
                tnts: &[],
                falling: &[],
                orbs: &[],
                projectiles: &[],
                rockets: &self.rockets,
                tridents: &self.tridents,
                general: &[],
            }
        }
        fn walk(&self) -> Result<Vec<EntityHandle>, JoinOrderError> {
            let mut seen = Vec::new();
            self.view().walk_in_join_order(|h, _| seen.push(h))?;
            Ok(seen)
        }
    }

    /// Joins five kinds' entities interleaved, the way a level gets them.
    fn mixed() -> (Lists, Vec<EntityHandle>) {
        let mut l = Lists::default();
        l.trident(1);
        l.rocket(2);
        l.stand(3);
        l.boat(4);
        l.trident(5);
        l.stand(6);
        l.rocket(7);
        let joined = vec![
            EntityHandle::Trident(0),
            EntityHandle::Rocket(0),
            EntityHandle::ArmorStand(0),
            EntityHandle::Boat(0),
            EntityHandle::Trident(1),
            EntityHandle::ArmorStand(1),
            EntityHandle::Rocket(1),
        ];
        (l, joined)
    }

    impl Lists {
        fn stand(&mut self, id: u32) {
            self.stands.push(ArmorStand::new(id, at(), 0.0));
        }
        fn trident(&mut self, id: u32) {
            self.tridents
                .push(ThrownTrident::remote(id, at(), 0.0, 0.0));
        }
        fn rocket(&mut self, id: u32) {
            self.rockets.push(Rocket::remote(id, at(), Vec3::ZERO));
        }
        fn boat(&mut self, id: u32) {
            self.boats.push(Boat::new(id, "oak".into(), at(), 0.0));
        }
    }

    #[test]
    fn walk_handle_tracks_removal_and_transfer_between_level_lists() {
        let find = |level: &Lists, id| {
            crate::game::resident_state::ResidentEntities::walk_handle(level.view(), id)
        };
        let mut source = Lists::default();
        let mut destination = Lists::default();
        source.boat(10);
        source.boat(11);
        source.rocket(12);
        assert_eq!(find(&source, 11), Some(EntityHandle::Boat(1)));
        assert_eq!(find(&source, 12), Some(EntityHandle::Rocket(0)));

        source.boats.remove(0);
        assert_eq!(find(&source, 10), None);
        assert_eq!(find(&source, 11), Some(EntityHandle::Boat(0)));

        destination.boat(13);
        destination.boats.push(source.boats.remove(0));
        assert_eq!(find(&source, 11), None);
        assert_eq!(find(&destination, 11), Some(EntityHandle::Boat(1)));
        assert_eq!(find(&destination, 12), None);
    }

    /// The walk visits entities in the order they joined, not list by list.
    #[test]
    fn mixed_kinds_are_visited_in_join_order() {
        let (lists, joined) = mixed();
        assert_eq!(lists.walk().unwrap(), joined);
        // Walked list by list they would come in another order.
        assert_ne!(joined[0], EntityHandle::ArmorStand(0));
    }

    /// An entity taken out and put back (a tick takes its list) keeps its place.
    #[test]
    fn an_entity_put_back_keeps_its_join_number() {
        let (mut lists, joined) = mixed();
        let taken = lists.tridents.lift();
        let before: Vec<_> = taken
            .iter()
            .map(horizon_client::join_seq::Joined::join_seq)
            .collect();
        let mut back = JoinList::default();
        for t in taken {
            back.push(t);
        }
        lists.tridents = back;
        let after: Vec<_> = lists
            .tridents
            .iter()
            .map(horizon_client::join_seq::Joined::join_seq)
            .collect();
        assert_eq!(before, after);
        assert_eq!(lists.walk().unwrap(), joined);
    }

    /// The walk is checked: a list out of join order, or an entity that never
    /// went through the list's `push`, is reported and not walked past.
    #[test]
    fn the_walk_reports_a_list_out_of_order_and_an_entity_that_never_joined() {
        let (mut lists, _) = mixed();
        lists.tridents.swap(0, 1);
        assert!(matches!(lists.walk(), Err(JoinOrderError::OutOfOrder(_))));
        let (mut lists, _) = mixed();
        lists.stands.push(ArmorStand::new(9, at(), 0.0));
        lists.stands[2].join = horizon_client::join_seq::JoinSeq::UNJOINED;
        assert_eq!(
            lists.walk(),
            Err(JoinOrderError::Unjoined(EntityHandle::ArmorStand(2)))
        );
    }
}

#[cfg(test)]
mod set_rotation_tests {
    use super::Entity as _;
    use horizon_client::entities::ExperienceOrb;

    /// `Entity.teleportSetPosition`: yaw as given, pitch clamped to -90..90, on
    /// every kind (the ones with no field of their own used to drop it).
    #[test]
    fn set_rotation_keeps_yaw_and_clamps_pitch_on_kinds_that_had_none() {
        let mut orb = ExperienceOrb {
            attachment_lifetime: Default::default(),
            fall_distance: 0.0,
            join: Default::default(),
            section_order: 0,
            no_gravity: false,
            id: 0,
            position: horizon_core::geometry::Vec3::ZERO,
            previous: horizon_core::geometry::Vec3::ZERO,
            velocity: horizon_core::geometry::Vec3::ZERO,
            value: 1,
            age: 0,
            on_ground: false,
            support: Default::default(),
            count: 1,
            ticks: 0,
            health: 5,
            air: 300,
            rotation: [0.0, 0.0],
            following: None,
            first_tick: false,
            fire_ticks: 0,
            size_answer: None,
        };
        orb.set_rotation([90.0, 10.0]);
        assert_eq!(orb.rotation(), [90.0, 10.0]);
        orb.set_rotation([0.0, 200.0]);
        assert_eq!(orb.rotation(), [0.0, 90.0]);
    }
}

#[cfg(test)]
mod scoped_edit_tests {
    use super::*;

    #[test]
    fn scoped_walk_skips_only_one_entity_and_keeps_later_kinds() {
        let mut lists = TakenEntities {
            mobs: Default::default(),
            dropped: Default::default(),
            boats: Default::default(),
            carts: Default::default(),
            armor_stands: Default::default(),
            tnts: Default::default(),
            falling: Default::default(),
            orbs: Default::default(),
            projectiles: Default::default(),
            rockets: Default::default(),
            tridents: Default::default(),
            general: Default::default(),
        };
        lists
            .boats
            .push(Boat::new(1, "oak".into(), Vec3::ZERO, 0.0));
        lists
            .boats
            .push(Boat::new(2, "oak".into(), Vec3::ZERO, 0.0));
        lists.carts.push(Minecart::new(
            3,
            super::super::minecarts::CartKind::Rideable,
            Vec3::ZERO,
        ));
        let mut visited = Vec::new();
        for_each_entity_mut!(lists, entity => {
            if entity.id() == 1 {
                return;
            }
            visited.push(entity.id());
            entity.velocity_mut().x = 4.0;
        });
        assert_eq!(visited, [2, 3]);
        assert_eq!(lists.boats[0].velocity.x, 0.0);
        assert_eq!(lists.boats[1].velocity.x, 4.0);
        assert_eq!(lists.carts[0].velocity.x, 4.0);
        let previous = entity_access!(exclusive, lists.boats, 1, boat, {
            let previous = boat.velocity.x;
            boat.velocity.x = 7.0;
            previous
        });
        assert_eq!(previous, 4.0);
        assert_eq!(lists.boats[1].velocity.x, 7.0);
    }
}

#[cfg(test)]
#[path = "entity/taken_pass_tests.rs"]
pub(in crate::game) mod taken_pass_tests;
