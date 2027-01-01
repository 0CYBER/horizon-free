//! Stored movement state for the resident scene. This binds the validated air,
//! jump, collision, support, restitution and stored health bindings, and
//! powder snow's block-inside effects and freezing. Entity lifecycle, other
//! block-inside effects and audiovisual event consumers remain separate work.
mod player_init;
mod position_observer;
use crate::{
    Result, assets::Assets, collisions::SceneCollisions, living_attributes::attribute_error,
    world::World,
};
use horizon_core::{
    geometry::{Aabb, Direction, Vec3, VoxelShape, trig},
    position::BlockPos,
    random::RandomSource,
};
use horizon_protocol::adapter::ServerVersion;
use horizon_world::native_load_context::LoopContext;
use horizon_world::view_direction::MovementTrig;
use horizon_world::{
    attribute_map::ValueKind,
    attributes::{Modifier, Operation, entity::Catalog, live::LiveAttributes},
    block_collision::BlockCollisionRegistry,
    block_landing::BlockLandingRegistry,
    climbing::{self, ClimbingRegistry, ClimbingWorld},
    collision_context::{CollisionContext, CollisionEntity, CollisionItem},
    collision_exclusions,
    edge_backoff::{self, EdgeBackoffInput, EdgeBackoffWorld},
    entity_move::{self, CollisionFlags, EntityMoveWorld, MovementHistory, MoverType},
    ground_support::{GroundState, find_supporting_block},
    living_air::{self, LivingAirWorld},
    living_fall::ImpulseContext,
    living_motion::{self, LivingMotionWorld},
    move_gate::MoveGate,
    movement_emission::{
        self as emission, MovementDistances, MovementEmission, MovementEmissionWorld, MovementEvent,
    },
    movement_properties::{
        BoundMovementProperties, MovementBlockError, MovementBlockProvider, MovementProperties,
        MovementTags, NoFactorEdits, RegistryMovementWorld,
    },
    movement_restitution::{self, RestitutionInput, RestitutionWorld},
    movement_statistics::{self, MovementStat, MovementStatisticsWorld},
    movement_support::{self, MovementLocation},
    registry::{BlockStateId, BlockTableFile},
    world_movement::MovementRequest,
    worldgen::tags::TagDefinitions,
};
pub use position_observer::*;
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::Path,
    sync::Arc,
};
mod exclusions;
mod fall_resets;
mod restitution;

/// A living entity jumped (`LivingEvent.LivingJumpEvent`).
#[inline(never)]
pub fn native_living_jump(context: &LoopContext, entity: u32, kind: &str) {
    crate::native_client_hooks::living_jump(context, entity, kind);
}

/// A living entity jumped (`LivingEvent.LivingJumpEvent`), with its post-write jump velocity.
#[inline(never)]
pub fn native_living_jump_velocity(
    context: &LoopContext,
    entity: u32,
    kind: &str,
    velocity: [f64; 3],
) {
    crate::native_client_hooks::living_jump_velocity(context, entity, kind, velocity);
}

/// Notify both `living_jump` and `living_jump_velocity` after a living entity writes its jump velocity.
pub(crate) fn fire_living_jump(context: &LoopContext, entity: u32, kind: &str, velocity: Vec3) {
    native_living_jump(context, entity, kind);
    native_living_jump_velocity(context, entity, kind, [velocity.x, velocity.y, velocity.z]);
}

/// A ridden mount is about to travel (beyond NeoForge: there is no counterpart). Mods may change
/// its input and rotation. Fires on the rider's own client too, so a listener must be a pure
/// function of its inputs.
#[inline(never)]
pub fn native_ridden_travel(
    context: &LoopContext,
    mount: u32,
    kind: &str,
    rider: u32,
    previous_rotation: [f32; 2],
    input: &mut [f32; 3],
    rotation: &mut [f32; 2],
) {
    crate::native_client_hooks::ridden_travel(
        context,
        mount,
        kind,
        rider,
        previous_rotation,
        input,
        rotation,
    );
}

/// A living entity's jump power is about to be used (beyond NeoForge: there is no counterpart).
/// Mods may change it. Fires on replayed ticks too, so a listener must be a pure function of its inputs.
#[inline(never)]
pub fn native_living_jump_power(
    context: &LoopContext,
    entity: u32,
    kind: &str,
    living: &dyn mod_api::LivingEntityView,
    power: &mut f32,
) {
    crate::native_client_hooks::living_jump_power(context, entity, kind, living, power);
}

/// A living entity's movement speed is about to drive its travel (beyond NeoForge: there is no
/// counterpart). Mods may change it. Fires on replayed ticks too, so a listener must be a pure
/// function of its inputs.
#[inline(never)]
pub fn native_living_speed(
    context: &LoopContext,
    entity: u32,
    kind: &str,
    living: &dyn mod_api::LivingEntityView,
    speed: &mut f32,
) {
    crate::native_client_hooks::living_speed(context, entity, kind, living, speed);
}

/// A living entity's airborne acceleration is about to be used (beyond NeoForge: there is no
/// counterpart). Mods may change it. Fires on replayed ticks too, so a listener must be a pure
/// function of its inputs.
#[inline(never)]
pub fn native_living_flying_speed(
    context: &LoopContext,
    entity: u32,
    kind: &str,
    living: &dyn mod_api::LivingEntityView,
    speed: &mut f32,
) {
    crate::native_client_hooks::living_flying_speed(context, entity, kind, living, speed);
}

/// The player's swim admission for a fluid being tested by the movement loop.
#[inline(never)]
pub fn native_can_swim_in_fluid(
    context: &LoopContext,
    entity: u32,
    kind: &str,
    fluid: &str,
    fire_resistance: bool,
    can_swim: &mut bool,
) {
    if let Some(hook) = crate::native_client_hooks::can_swim_in_fluid() {
        hook(context, entity, kind, fluid, fire_resistance, can_swim);
    }
}

/// A fluid travel invocation: the game context and the generated borrowed event arguments.
#[doc(hidden)]
pub struct LivingFluidTravelCall<'a> {
    pub context: &'a LoopContext,
    pub values: mod_api::__private::LivingFluidTravelCall<'a>,
}

/// The player's existing water or lava travel is about to consume these values.
#[inline(never)]
pub fn native_living_fluid_travel(call: LivingFluidTravelCall<'_>) {
    if let Some(hook) = crate::native_client_hooks::living_fluid_travel() {
        hook(call);
    }
}

/// The player's crouch edge backoff asks whether it is staying on the ground surface
/// (`Player.isStayingOnGroundSurface`; beyond NeoForge: there is no counterpart). Mods may change it.
/// Fires on replayed ticks too, so a listener must be a pure function of its inputs.
#[inline(never)]
pub fn native_player_stays_on_ground_surface(
    context: &LoopContext,
    entity: u32,
    staying: &mut bool,
) {
    crate::native_client_hooks::player_stays_on_ground_surface(context, entity, staying);
}

pub fn powder_snow_walkable(context: &LoopContext, id: u32, pos: BlockPos, can_walk: &mut bool) {
    if let Some(epoch) = context.prediction_epoch {
        native_powder_snow_walkable(
            context,
            mod_api::EntityRef::new(mod_api::WorldEpoch::new(epoch), id),
            pos,
            can_walk,
        );
    }
}

/// Whether `entity` can walk on the powder snow block at `pos`
/// (`PowderSnowBlock.canEntityWalkOnPowderSnow`; beyond NeoForge: there is no
/// counterpart). Mods may change `can_walk`. Fires on replayed ticks too, so a
/// listener must be a pure function of its inputs.
#[inline(never)]
pub fn native_powder_snow_walkable(
    context: &LoopContext,
    entity: mod_api::EntityRef,
    pos: BlockPos,
    can_walk: &mut bool,
) {
    crate::native_client_hooks::powder_snow_walkable(context, entity, pos, can_walk);
}

/// The current a fluid block pushes with (`FlowingFluid.getFlow`) is about to push an entity
/// (beyond NeoForge: there is no counterpart). Mods may change it. Fires on replayed ticks too, so a
/// listener must be a pure function of its inputs.
#[inline(never)]
pub fn native_fluid_flow(context: &LoopContext, fluid: &str, pos: BlockPos, flow: &mut [f64; 3]) {
    crate::native_client_hooks::fluid_flow(context, fluid, pos, flow);
}

/// `FlowingFluid.getFlow` as it pushes an entity: the vanilla vector, then `fluid_flow`.
pub(crate) fn pushing_flow<W: horizon_world::fluid_flow::FluidFlowWorld>(
    context: &LoopContext,
    world: &mut W,
    state: horizon_world::fluid::FluidState,
    pos: BlockPos,
) -> std::result::Result<Vec3, W::Error> {
    let flow = horizon_world::fluid_flow::flow_at(world, state, pos)?;
    let mut edited = [flow.x, flow.y, flow.z];
    native_fluid_flow(context, state.kind().name(), pos, &mut edited);
    Ok(Vec3::new(edited[0], edited[1], edited[2]))
}

mod auto_jump;
pub(crate) mod environment;
use environment::fly_into_wall_damage;
pub mod closest_space;
mod fluids;
pub mod ladder;
pub mod surface;
pub use fluids::{
    BubbleColumn, FluidClip, FluidRayProvider, FluidResources, FluidTags, LAVA, PlayerFluids,
    RiddenBoat, WATER, bubble_column_at, bubble_column_at_fluids, bubble_column_push,
    bubble_column_push_over, bubble_column_surfaces, clip_world_with_fluids,
};
pub(crate) use surface::ModBlockFactors;
pub use surface::{
    block_friction, native_block_jump_factor, native_block_speed_factor, native_friction,
    native_is_ladder,
};

mod displacement;
mod inside_effects;
mod inside_walk;
mod player;
mod resources;
mod stationary;
mod travel;
mod world_traits;

pub struct MotionResources {
    pub attributes: Arc<Catalog>,
    pub blocks: BoundMovementProperties,
    pub climbable: BTreeSet<String>,
    /// The bound BlockTags.CAUSES_SUFFOCATION predicate input.
    pub causes_suffocation: BTreeSet<String>,
    /// `BlockTags.SOUL_SPEED_BLOCKS`: what Soul Speed's effects look for.
    pub soul_speed_blocks: BTreeSet<String>,
    /// `LivingEntity.onClimbable` tags plus open trapdoors above a ladder.
    pub climbing: ClimbingRegistry,
    pub fall_reset: BTreeSet<String>,
    /// `BlockTags.INSIDE_STEP_SOUND_BLOCKS`.
    pub inside_step_sound: BTreeSet<String>,
    /// `BlockTags.COMBINATION_STEP_SOUND_BLOCKS`.
    pub combination_step_sound: BTreeSet<String>,
    /// `BlockTags.CRYSTAL_SOUND_BLOCKS`: blocks that chime under footsteps.
    pub crystal_sound: BTreeSet<String>,
    pub landing: BlockLandingRegistry,
    pub health: crate::health::HealthResources,
    pub fluids: FluidResources,
}

/// What the `location_changed` enchantment effects (Soul Speed) need to know
/// between ticks.
#[derive(Clone, Debug, Default)]
pub struct LocationEffects {
    /// `MovementAffectedByPredicate`: the block under the player
    /// (`getBlockPosBelowThatAffectsMyMovement`) is in `#minecraft:soul_speed_blocks`.
    pub on_soul_speed_block: bool,
    /// `LivingEntity.lastPos`: the block the player was in last tick.
    pub block: Option<BlockPos>,
    /// A landing ran `onChangedBlock` (`LivingEntity.checkFallDamage`).
    pub landed: bool,
    /// The Soul Speed level of the boots seen last tick (0: none).
    pub boots_level: u32,
    /// The Soul Speed level whose attribute modifiers are on the player (0: none).
    pub applied_level: u32,
}

/// Ordered requests and phase records for world/audio/network consumers. Landing
/// hurt dispatch updates stored health synchronously before these are drained.
#[derive(Clone, Copy, Debug)]
pub enum MotionEvent {
    Waypoint {
        receiver: bool,
        enabled: bool,
    },
    Health(crate::health::HealthEvent),
    /// `LivingEntity.makeSound`'s hurt or death sound: the others hear it, not this player.
    HurtSound(&'static str),
    /// `Entity.lavaHurt`'s broadcast GENERIC_BURN after a landed lava hit.
    LavaBurn {
        pitch: f32,
    },
    Fall(crate::landing::FallEvent),
    Recorded {
        mover: MoverType,
        movement: Vec3,
    },
    Landing {
        dy: f64,
        grounded: bool,
        state: BlockStateId,
        position: BlockPos,
    },
    /// `Entity.walkingStepSound` on this block: `Player.playStepSound`
    /// mutes it (`playMuffledStepSound`) under a swim sound in water or
    /// under a combination block's own step.
    Emission {
        position: BlockPos,
        state: BlockStateId,
        muffled: bool,
    },
    /// `Entity.playAmethystStepSound`: `block.amethyst_block.chime`.
    Chime {
        volume: f32,
        pitch: f32,
    },
    /// `Entity.waterSwimSound`: `entity.player.swim`.
    Swim {
        volume: f32,
        pitch: f32,
    },
    Bounce {
        position: BlockPos,
        state: BlockStateId,
        fall_distance: f64,
    },
    /// `PowderSnowBlock.entityInside`'s server particle: one snowflake at
    /// `position` with `velocity` (`RandomizationType.ALTERNATIVE`).
    Snowflake {
        position: Vec3,
        velocity: Vec3,
    },
    /// `ServerPlayer.onInsideBlock`: the enter_block criterion trigger.
    EnterBlock {
        state: BlockStateId,
    },
    /// `NetherPortalBlock.entityInside`: the player's box swept through a
    /// nether portal block.
    InsidePortal {
        pos: BlockPos,
    },
    /// `LayeredCauldronBlock.handleEntityOnFireInside`: a burning player in
    /// a water or powder snow cauldron; the server lowers its fill level.
    CauldronExtinguish {
        pos: BlockPos,
    },
    /// `PowderSnowBlock.entityInside` (runBefore EXTINGUISH): a burning
    /// player in powder snow destroys the block, without drops.
    PowderSnowMelt {
        pos: BlockPos,
    },
    /// `WitherRoseBlock.entityInside`: the player's box swept through a
    /// wither rose; the server adds its Wither unless peaceful.
    InsideWitherRose,
    /// An `entity_inside` part's `EntityWrite::AddEffect`: the server adds the
    /// effect (`LivingEntity.addEffect`) on every difficulty, creative players
    /// included (a spectator never sweeps blocks: `isAffectedByBlocks`).
    InsideEffect {
        id: &'static str,
        duration: i32,
        amplifier: u8,
    },
    /// `ServerPlayer.checkFallDamage` after a mace smash: block particles
    /// from the landing block, more the further the fall.
    SmashLanding {
        state: BlockStateId,
        position: BlockPos,
        fall_distance: f64,
    },
    /// `Entity.doWaterSplashEffect`: the player's splash (or high-speed
    /// splash) sound at its position...
    Splash {
        high_speed: bool,
        volume: f32,
        pitch: f32,
    },
    /// ...its BUBBLE (else SPLASH) particles...
    SplashParticle {
        bubble: bool,
        position: Vec3,
        velocity: Vec3,
    },
    /// ...and the SPLASH game event.
    SplashEvent,
    /// `Entity.sendBubbleColumnParticles`: a SPLASH (or BUBBLE) particle
    /// over the top of a bubble column the player rides.
    BubbleColumnParticle {
        bubble: bool,
        position: Vec3,
    },
    /// `HoneyBlock.maybeDoSlideEffects` for a player sliding down the side of
    /// the honey block at `pos`: its slide sound, and the server's entity
    /// event 53 (the five block particles at the player).
    HoneySlide {
        pos: BlockPos,
        sound: bool,
        particles: bool,
    },
    /// Entity event 67 (`LivingEntity.makeDrownParticles`): the bubbles
    /// around a drowning player (8, or the count a mod set).
    Drown(i32),
}
/// `DedicatedServer.isUnderSpawnProtection`'s square for one body: the
/// world spawn and its radius. The game only sets it in the spawn's own
/// dimension (see `Game::acting_spawn_protection`), so a body carrying one
/// is under spawn protection exactly inside it: a square in x/z, any y
/// (`MinecraftServer.isUnderSpawnProtection`'s chebyshev distance).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpawnProtection {
    pub spawn: [i32; 3],
    pub radius: i32,
}

#[derive(Clone)]
pub struct PlayerMotion {
    /// Entity-owned random stream, independent of the level. Like mobs, a new
    /// body seeds it from its initial identity/position without drawing from the
    /// level. It lives with this body (including guest turns), not player NBT.
    pub random: horizon_core::random::EntityRandom,
    pub swimming: bool,
    /// `Entity.isPassenger()`: this body rides a vehicle. `Entity.updateSwimming`
    /// needs it false, so the server's copy of a guest who boards a boat while
    /// swimming is not left in the swimming box in the seat (#4427).
    pub is_passenger: bool,
    pub fire_ticks: i32,
    pub silent: bool,
    pub glowing: bool,
    pub no_gravity: bool,
    pub air: i32,
    pub respiration: i32,

    pub position: Vec3,
    pub velocity: Vec3,
    pub ground: GroundState,
    pub collision: CollisionFlags,
    pub history: MovementHistory,
    pub fall_distance: f64,
    /// The block fallOn currently running, consumed by its damage call.
    pub(crate) block_landing: Option<(BlockStateId, BlockPos, f64)>,
    pub stuck_multiplier: Vec3,
    /// `Entity.pistonDeltas` and `pistonDeltasGameTime`: how far a moving
    /// block has pushed this entity this tick (0.51 at most on any axis).
    pub piston: horizon_world::piston_movement::PistonMovement,
    /// The local player's movement math follows the protocol chosen at join.
    pub movement_trig: MovementTrig,
    pub yaw: f32,
    pub head_yaw: f32,
    pub jumping: bool,
    pub no_jump_delay: i32,
    pub jump_trigger_time: i32,
    /// Abilities.mayfly / flying (creative flight).
    pub may_fly: bool,
    /// `Player.isMobilityRestricted`: blindness, which keeps a sprint from
    /// starting and stops one (`LocalPlayer.isSprintingPossible`).
    pub mobility_restricted: bool,
    /// Abilities.invulnerable (creative): only damage bypassing invulnerability hurts.
    pub invulnerable: bool,
    /// Spectator mode: no physics, always flying (`Player.tick`).
    pub spectator: bool,
    pub flying: bool,
    /// Client-side `Abilities.flyingSpeed`, adjusted by the spectator scroll wheel.
    pub flying_speed: f32,
    /// The jump key last tick (LocalPlayer.aiStep's wasJumping).
    pub was_jumping: bool,
    /// `LocalPlayer.autoJumpEnabled` (the Auto-Jump option) and
    /// `autoJumpTime`; `was_auto_jump` is this tick's `wasAutoJump`.
    pub auto_jump_enabled: bool,
    pub auto_jump_time: i32,
    pub was_auto_jump: bool,
    /// `input.getMoveVector()` this tick (before `modifyInput`).
    pub move_vector: [f32; 2],
    /// `LocalPlayer.xxa` / `zza`: the move vector after `modifyInput`.
    pub applied_input: [f32; 2],
    /// A usable glider (elytra) is worn; the game sets it each tick.
    pub glider: bool,
    /// The view pitch (xRot), for gliding.
    pub pitch: f32,
    /// Gliding (shared flag 7) and LivingEntity.fallFlyTicks.
    pub fall_flying: bool,
    /// Asleep in a bed (`LivingEntity.isSleeping`): the sleeping pose.
    pub sleeping: bool,
    pub fall_fly_ticks: i32,
    /// The server saw the glide end last tick (`updateFallFlying`'s `canGlide`
    /// failed): the cleared flag reaches the client at its next tick.
    pub glide_ending: bool,
    /// The server owns the glide flag (`Player.setSharedFlag(7, ...)` comes
    /// only from its `DATA_SHARED_FLAGS_ID`): the client of a server never
    /// ends a glide itself, as `LocalPlayer` does not —
    /// `LivingEntity.updateFallFlying` clears the flag on the server only, and
    /// the client applies the synced data when `SetEntityData` is handled.
    pub server_owns_glide: bool,
    /// Glider durability to take this tick (updateFallFlying).
    pub glider_wear: u32,
    /// Soul Speed's `location_changed` bookkeeping.
    pub location_effects: LocationEffects,
    /// `LivingEntity.autoSpinAttackTicks` and `autoSpinAttackDmg`: Riptide's
    /// spin. The damage stays until the game has dealt the hit.
    pub auto_spin_attack_ticks: i32,
    pub auto_spin_attack_dmg: f32,
    /// The stack supplied to Player.startAutoSpinAttack, including its components.
    pub auto_spin_attack_item: Option<crate::items::ItemStack>,
    /// The living entities the game put near a spinning player (id, box).
    pub spin_targets: Vec<(u32, Aabb)>,
    /// The entity the spin touched this tick (`doAutoAttackOnTouch`).
    pub spin_hit: Option<u32>,
    pub sprinting: bool,
    pub sprint_input: crate::sprint::SprintState,
    pub shift_key_down: bool,
    pub local_crouching: bool,
    pub pose: crate::pose::Pose,
    /// When set by a server mod (`EntityRef::set_pose` with `hold = true`),
    /// `update_player_pose` keeps `pose` instead of replacing it with the desired pose.
    pub held_pose: bool,
    pub dimensions: crate::pose::Dimensions,
    /// What `entity_size` answered for this body's pose and vanilla size (see
    /// `game/modding/entity_sizes.rs`); `refresh_dimensions` keeps it while it holds.
    pub size_answer: Option<crate::pose::SizeAnswer>,
    /// The `minecraft:scale` the dimensions were last built with
    /// (`Entity.refreshDimensions`), for the poses the body takes before it
    /// next refreshes.
    pub scale: f32,
    pub speed: f32,
    /// `LocalPlayer.itemUseSpeedMultiplier` while using an item (not riding).
    pub item_use_speed: Option<f32>,
    /// `LocalPlayer.isSlowDueToUsingItem`: an item in use whose `use_effects`
    /// do not allow sprinting.
    pub item_use_slows_sprint: bool,
    /// The ground the last tick on it pushed off from holds less than a normal block does (ice,
    /// slime): momentum carries far on it.
    pub slippery: bool,
    /// `LocalPlayer.moveTowardsClosestSpace`'s new x and z speeds this tick,
    /// worked out by the caller (which knows the blocks); applied before the
    /// move.
    pub nudge: [Option<f64>; 2],
    /// The server's replay of a client: the next tick meets the shulker boxes' lids as they were
    /// after this server tick, the second whether they push the player before it. Taken by the
    /// caller, which has them.
    pub lids: Option<(u64, bool)>,
    pub last_climbable: Option<BlockPos>,
    /// Result of the latest `LivingEntity.onClimbable` query.
    pub on_climbable: bool,
    /// `Entity.moveDist`, `flyDist` and `nextStep`: footsteps come once per
    /// metre walked, not once per move.
    pub steps: MovementDistances,
    /// `Entity.crystalSoundIntensity` and `lastCrystalSoundPlayTick`: the
    /// amethyst chime grows with steps taken close together.
    pub crystal_sound_intensity: f32,
    pub last_crystal_sound_play_tick: i32,
    pub needs_sync: bool,
    pub sync_position: bool,
    /// Moved by a command or an ender pearl (`ServerPlayer.teleport`): a server
    /// sends the position packet even when the player lands where they stood.
    /// The server takes it at the end of a guest's turn.
    pub teleported: bool,
    /// The position packet's `Relative.DELTA_*` flags of the teleport that
    /// set `teleported` (`TeleportCommand.performTeleport`): a relative axis
    /// keeps its motion, an absolute one is a zero change. Read with
    /// `teleported` at the end of a guest's turn.
    pub teleported_delta: [bool; 3],
    pub events: Vec<MotionEvent>,
    /// A hit reached `Player.removeEntitiesOnShoulder` (hurtServer offset
    /// 48) inside this body's own tick (a motion hazard or starvation),
    /// where no Game funnel respawns the parrots: the game drains this at
    /// its shoulder step the same tick, refused and zeroed hits included.
    pub shoulder_removal_pending: bool,
    /// A hit reached `LivingEntity.stopSleeping` while this body slept: the
    /// game takes it and gets the player up (`Game::wake_hurt_sleeper`).
    pub wake_pending: bool,
    pub attributes: LiveAttributes<Box<dyn horizon_world::attributes::live::Identities>>,
    pub impulse: ImpulseContext,
    /// `ServerPlayer.spawnExtraParticlesOnFall`: a mace smash on a grounded
    /// target makes the next landing throw up the block below.
    pub spawn_extra_particles_on_fall: bool,
    pub health: crate::health::PlayerHealth,
    /// Status effects and armor protection seen by movement and damage.
    pub status: crate::effects::StatusFlags,
    /// Water and lava around the player (`Entity.fluidInteraction`).
    pub fluids: PlayerFluids,
    /// `Entity.isInPowderSnow` / `wasInPowderSnow`.
    pub in_powder_snow: bool,
    pub was_in_powder_snow: bool,
    /// Last powder snow contact, retained for the next tick's lift after movement.
    pub powder_snow_contact: Option<BlockPos>,
    /// `Entity.DATA_TICKS_FROZEN`.
    pub ticks_frozen: i32,
    /// Leather boots on the feet (`PowderSnowBlock.canEntityWalkOnPowderSnow`).
    pub leather_boots: bool,
    /// An armor piece in `#freeze_immune_wearables` (`LivingEntity.canFreeze`).
    pub freeze_immune: bool,
    /// `LivingEntity.canBreatheUnderwater`: `minecraft:player` in the world's
    /// `#can_breathe_under_water`, which only a data pack puts it in.
    pub breathes_under_water: bool,
    /// A worn enchantment's `damage_immunity` to `#burn_from_stepping` (frost walker).
    pub burn_from_stepping_immune: bool,
    /// `Entity.oldPosition`: where this tick started.
    pub old_position: Vec3,
    /// The server's copy of a player another client moves (a LAN guest), while
    /// it travels on the server: `isLocalInstanceAuthoritative` is false, so
    /// its moves check no fall damage.
    pub server_copy: bool,
    /// A speculative anticheat replay, whose native callbacks must not escape.
    pub(crate) replaying: bool,
    /// The span of `events` a wall hit on the server's copy pushed (sound and
    /// damage): `server_travel` keeps them while it drops the simulated moves.
    pub wall_hit_events: Option<std::ops::Range<usize>>,
    /// A client's copy of its own player (`Level.isClientSide`): only the
    /// server hurts it (`Entity.hurt` does nothing on a client) and ticks its
    /// food (`ServerPlayer.tick`). Its hurt animation comes from the server.
    pub client_side: bool,
    /// The player's entity id (a guest's, set as its turn starts).
    pub entity_id: i32,
    /// The player's client has loaded the world since its last respawn or
    /// level change (`ServerGamePacketListenerImpl.hasClientLoaded`); a guest's
    /// turn takes it from its connection.
    pub client_loaded: bool,
    /// `Entity.applyEffectsFromBlocks` runs after travel (always in the game;
    /// differential fixtures turn it off where their reference does).
    pub block_effects: bool,
    /// The last hurts taken (`hurt_blocking`), newest last, for tests and
    /// the control socket's `hurtlog`.
    pub hurt_log: Vec<crate::health::HurtRecord>,
    /// The last melee attacks made on mobs, newest last.
    pub attack_log: Vec<crate::health::AttackRecord>,
    /// The level's world border, whose walls stop the player's movement
    /// from inside (the game keeps it current; None: no border).
    pub border: Option<horizon_core::geometry::border::BorderGeometry>,
    /// This body's spawn-protection square, set by the game for the acting
    /// player's turn or tick as it sets `border` (`None` for an operator,
    /// the integrated server's own player and client prediction, none of
    /// which vanilla's dedicated server ever holds back). Landing reads it
    /// (`FarmlandBlock.fallOn`, `TurtleEggBlock.canDestroyEgg`).
    pub spawn_protection: Option<SpawnProtection>,
    /// A mod's boxes in which the level's blocks don't stop this player (arismoko/horizon#3717).
    pub collision_exclusions: horizon_world::collision_exclusions::CollisionExclusions,
    /// Where its moves' collisions looked for blocks while something keeps them (the anticheat's
    /// recorder, whose window has the blocks a replay read): a move's swept box, and an edge
    /// back-off's probes as one box.
    pub collision_reads: Option<Vec<Aabb>>,
    /// The box this body stood in when its block sweep found nothing but air around it, with what that was
    /// worked out from (`block_contact::QuietBox`).
    pub inside_quiet: Option<Box<crate::block_contact::QuietBox>>,
}

#[cfg(test)]
thread_local! {
    /// The block sweeps of this thread left out for a body that stood still in air.
    pub(crate) static QUIET_SKIPPED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    /// A test sets this to sweep a standstill every tick, the reference the quiet box is compared with.
    pub(crate) static QUIET_OFF: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Which `Entity.applyEffectsFromBlocks` a sweep of the moves stands for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum BlockPass {
    /// The window's own player, which moves itself.
    Client,
    /// A server's player: the damage and the freezing its client's moves cause.
    ServerDamage,
    /// A server's player, before its landing is checked: only the fall reset
    /// of `makeStuckInBlock`.
    ServerStuck,
}

pub struct MotionWorld<'p, 'w, 'r> {
    /// Entity boxes selected by the host for this player's collision queries.
    pub entities: &'w [Aabb],
    pub player: &'p mut PlayerMotion,
    pub scene: &'w mut World,
    pub assets: &'r Assets,
    pub collision_binding: &'w BlockCollisionRegistry,
    pub resources: &'w MotionResources,
    /// The owning world's frozen damage registry and reloadable tags.
    pub health: &'w crate::health::HealthResources,
    /// Authoritative merged tags, absent on client prediction.
    pub tag_items: Option<&'w crate::items::Items>,
    /// What the motion value hooks are given: the side that owns this player's
    /// tick builds it (server, or the client for its own prediction and replay).
    pub loop_context: &'w LoopContext,
    /// The native damage hooks the hits of this player's tick run (the game's).
    pub damage_hooks: &'w crate::health::DamageHooks,
    /// The cached block parser table, when available to level hooks.
    pub block_registries: Option<&'w crate::command::args::Registries>,
}
enum TickInput {
    Living([f32; 3]),
    PreparedLocal { direction: [f32; 2], jumping: bool },
}
#[cfg(test)]
thread_local! {
    /// A test sets this to make the server's two block passes sweep the cells each, the reference the
    /// shared pass is compared with.
    static SHARE_OFF: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

impl MotionWorld<'_, '_, '_> {
    fn context(&self) -> CollisionContext<'static> {
        CollisionContext::for_entity(
            CollisionEntity {
                identity: self.entity_identity(),
                kind: horizon_world::collision_context::EntityContextKind::Player,
                y: self.player.position.y,
                descending: self.player.shift_key_down,
                main_hand: Some(CollisionItem::EMPTY),
            },
            false,
        )
    }
    fn player_powder_snow_subject<'a>(
        player: &PlayerMotion,
        loop_context: &'a LoopContext,
    ) -> crate::collisions::PowderSnowSubject<'a> {
        player.powder_snow_subject().with_walkable(
            loop_context,
            player.entity_id as u32,
            powder_snow_walkable,
        )
    }
    fn collisions(&self) -> SceneCollisions<'_, '_> {
        SceneCollisions {
            world: self.scene,
            binding: self.collision_binding,
            subject: Some(Self::player_powder_snow_subject(
                self.player,
                self.loop_context,
            )),
        }
    }
    fn movement_collisions(
        &self,
    ) -> crate::collisions::EntityCollisions<'_, SceneCollisions<'_, '_>> {
        let at = [self.player.position.x, self.player.position.z];
        crate::collisions::EntityCollisions {
            blocks: self.collisions(),
            entities: self.entities,
            border: self.player.border.as_ref().map(|b| (b, at)),
        }
    }
    fn block(&self, p: BlockPos) -> BlockStateId {
        self.scene.block(p.x, p.y, p.z)
    }
    fn support(&mut self, offset: f32) -> Result<BlockPos> {
        let position = self.player.position;
        let support = self.player.ground.supporting_block;
        Ok(movement_support::support_position(
            &mut RegistryMovementWorld {
                properties: &self.resources.blocks,
                world: self,
                edits: &NoFactorEdits,
            },
            position,
            support,
            offset,
        )?)
    }
    fn location(&self) -> MovementLocation {
        MovementLocation {
            position: self.player.position,
            block_position: BlockPos::containing(self.player.position),
            supporting_block: self.player.ground.supporting_block,
        }
    }
    /// `Player.onClimbable` (never while flying) over `LivingEntity.onClimbable`
    /// at the player's feet: the climbable tag or an open trapdoor above a
    /// matching ladder. It remembers the block.
    pub fn climbable(&mut self) -> Result<bool> {
        if self.player.flying {
            self.player.on_climbable = false;
            return Ok(false);
        }
        let resources = self.resources;
        let found: Result<bool> =
            climbing::on_climbable(self, &resources.climbing).map_err(|e| e.to_string().into());
        let climbable = found?;
        self.player.on_climbable = climbable;
        Ok(climbable)
    }
    pub fn travel_in_air(&mut self, gate: &mut MoveGate, input: Vec3) -> Result<()> {
        living_air::travel_in_air(self, gate, input)
    }
    /// Dry, standing movement phases of LivingEntity.aiStep, including powder
    /// snow's block-inside effects and server freezing (thawing, the frost
    /// modifier, freeze damage). Equipment, interpolation, effects and other
    /// world/entity effects remain unbound. Inputs are the native
    /// float xxa/yya/zza fields, before LivingEntity.applyInput damping.
    pub fn movement_tick(&mut self, input: [f32; 3]) -> Result<()> {
        self.dry_tick(TickInput::Living(input))
    }
    /// Dry Player.aiStep movement with a prepared local input vector. The
    /// caller applies LocalPlayer input preparation once. Empty inventory,
    /// equipment and nearby-entity sets are the current scene domain.
    pub fn player_movement_tick(&mut self, direction: [f32; 2], jumping: bool) -> Result<()> {
        self.fluid_base_tick()?;
        self.player_movement_tick_with_fluids(direction, jumping)
    }
    fn player_movement_tick_with_fluids(
        &mut self,
        direction: [f32; 2],
        jumping: bool,
    ) -> Result<()> {
        // Entity.baseTick
        self.player.was_in_powder_snow = self.player.in_powder_snow;
        self.player.in_powder_snow = false;
        self.player.old_position = self.player.position;
        self.player
            .peaceful_regeneration(self.loop_context, self.scene.health_rules)?;
        // LocalPlayer.aiStep: double-tap jump toggles creative flight.
        let (was_jumping, toggled, jumped) = self.player.creative_flight_toggle(jumping, true);
        if jumped {
            self.jump_from_ground()?;
        }
        // The server clears the glide flag from the position the client sent
        // last tick, and the client applies it a tick later, before aiStep: a
        // landing glide lasts one more tick on the ground, with no ground
        // friction, so a jump then keeps the speed (the elytra hop).
        // A client of a server takes the flag from the server itself: vanilla's
        // LocalPlayer never ends a glide of its own, and keeping the local
        // prediction there would clear the flag before the server's
        // SetEntityData does (#7616).
        let ending = std::mem::take(&mut self.player.glide_ending);
        if ending && !self.player.server_owns_glide {
            self.player.fall_flying = false;
        }
        // Player.tryToStartFallFlying (canGlide: airborne, not flying, a glider;
        // never from inside a liquid).
        let can_glide = self.player.glider
            && !self.player.ground.on_ground
            && !self.player.flying
            && self.player.status.levitation.is_none()
            && !self.player.fluids.was_touching_water
            && !self.player.is_in_lava();
        // LocalPlayer.aiStep: `!onClimbable()` before tryToStartFallFlying.
        if jumping
            && !toggled
            && !was_jumping
            && !self.climbable()?
            && !self.player.fall_flying
            && can_glide
        {
            self.player.fall_flying = true;
        }
        // LivingEntity.updateFallFlying (fallFlyTicks is counted after the move).
        if self.player.fall_flying {
            // Entity.checkFallDistanceAccumulation: a glide that isn't diving
            // (falling slower than 0.5 a tick) keeps the fall distance at 1, so
            // landing from it hurts no more than a one-block drop.
            if self.player.velocity.y > -0.5 && self.player.fall_distance > 1.0 {
                self.player.fall_distance = 1.0;
            }
            // canGlide alone: water and lava don't end a glide, levitation does.
            let still = self.player.glider
                && !self.player.ground.on_ground
                && !self.player.flying
                && self.player.status.levitation.is_none();
            if !still {
                // The server clears the flag; a client of one waits for its
                // synced data (the SetEntityData handler sets fall_flying).
                if !self.player.server_owns_glide {
                    self.player.glide_ending = true;
                }
            } else if (self.player.fall_fly_ticks + 1) % 10 == 0
                && ((self.player.fall_fly_ticks + 1) / 10) % 2 == 0
            {
                self.player.glider_wear += 1;
            }
        }
        // LocalPlayer.goDownInWater, before LivingEntity.aiStep's velocity cleanup.
        if self.player.shift_key_down && !self.player.flying && self.touching_swimmable_fluid() {
            self.player.velocity.y += f64::from(-0.04f32);
        }
        if self.player.flying {
            // Vertical flight: jump up, shift down, three times the flying speed.
            let ya = i32::from(jumping) - i32::from(self.player.shift_key_down);
            if ya != 0 {
                self.player.velocity.y += f64::from(ya as f32 * self.player.flying_speed * 3.0);
            }
        }
        // LocalPlayer.aiStep: a player inside a block is nudged out of it.
        let [x, z] = std::mem::take(&mut self.player.nudge);
        if let Some(x) = x {
            self.player.velocity.x = x;
        }
        if let Some(z) = z {
            self.player.velocity.z = z;
        }
        self.dry_tick(TickInput::PreparedLocal {
            direction,
            jumping: jumping && !self.player.flying,
        })?;
        // LivingEntity.tick counts fallFlyTicks after aiStep.
        if self.player.fall_flying {
            self.player.fall_fly_ticks += 1;
        } else {
            self.player.fall_fly_ticks = 0;
        }
        if self.player.spectator {
            self.player.ground.on_ground = false;
        }
        if self.player.flying {
            // `Player.aiStep`: `abilities.flying && !isPassenger()` resets
            // the fall distance; a flying passenger keeps accumulating it.
            if !self.player.is_passenger {
                self.player.fall_distance = 0.0;
            }
            if self.player.ground.on_ground && !self.player.spectator {
                self.player.flying = false;
            }
        }
        self.player.head_yaw = self.player.yaw;
        // Player.aiStep refreshes speed after movement, not before travel.
        self.player.speed = self.player.attribute("minecraft:movement_speed")? as f32;
        Ok(())
    }
    /// Resident simulation phases in native order. Enclosing entity/world tick
    /// services are still incomplete; this composes clocks, movement and hunger.
    pub fn simulation_tick(&mut self, direction: [f32; 2], jumping: bool) -> Result<()> {
        self.player.health.advance_clock();
        self.fluid_base_tick()?;
        self.simulation_tick_with_fluids(direction, jumping)
    }
    fn simulation_tick_with_fluids(&mut self, direction: [f32; 2], jumping: bool) -> Result<()> {
        self.tick_environment_damage()?;
        let previous = self.player.position;
        self.player_movement_tick_with_fluids(direction, jumping)?;
        self.apply_fire_contact()?;
        self.player.refresh_attributes()?;
        self.update_player_pose()?;
        // The resident scene accepts the resolved local movement directly.
        // Vanilla dispatches this separately from travel, on packet acceptance.
        self.check_movement_statistics(previous.vector_to(self.player.position))?;
        let rules = self.scene.health_rules;
        self.player.food_tick(
            self.loop_context,
            &mut crate::health::DamageLevel::of(
                self.scene,
                &self.assets.registry,
                self.tag_items,
                self.block_registries,
                self.damage_hooks,
            ),
            self.health,
            rules,
        )
    }
    pub fn controlled_simulation_tick(&mut self, keys: crate::sprint::Keys) -> Result<()> {
        self.controlled_simulation_tick_with_sprint_window(keys, 7)
    }
    /// Local simulation with the configured double-tap sprint window.
    #[horizon_mod_api_macros::replaceable]
    pub fn controlled_simulation_tick_with_sprint_window(
        &mut self,
        keys: crate::sprint::Keys,
        sprint_window: i32,
    ) -> Result<()> {
        self.local_tick(keys, false, |world, keys, in_water| {
            let conditions = world.swim_sprint_conditions(in_water);
            world
                .player
                .run_sprint_tick(keys, conditions, sprint_window)
        })
    }
    /// Local controller override that retains the analog shape, with the same gameplay multipliers.
    pub fn controlled_simulation_tick_with_linear_stick(
        &mut self,
        keys: crate::sprint::Keys,
        sprint_window: i32,
    ) -> Result<()> {
        self.local_tick(keys, true, |world, keys, in_water| {
            let conditions = world.swim_sprint_conditions(in_water);
            world
                .player
                .run_sprint_tick(keys, conditions, sprint_window)
        })
    }
    /// A client's push by its own shulker box ([`Self::lid_push`]) played again: no hook hears it.
    pub fn replayed_lid_push(&mut self, movement: Vec3) -> Result<()> {
        self.player.replaying = true;
        let result = entity_move::move_entity(self, MoverType::ShulkerBox, movement);
        self.player.replaying = false;
        result
    }
    /// A client's tick played again by the server's movement prediction: the
    /// client's own keys, and the sprinting it said it had (its
    /// ServerboundPlayerCommandPacket comes before the tick's move).
    pub fn replayed_tick(&mut self, keys: crate::sprint::Keys, sprinting: bool) -> Result<()> {
        self.player.replaying = true;
        // `MobEffectInstance.tickClient`: the client's effects count down, and the server's
        // copy the replay wears says nothing of it until they change.
        for effect in &mut self.player.status.active_effects {
            if effect.duration > 0 {
                effect.duration -= 1;
            }
        }
        let result = match self.try_fast_stationary_replayed_tick(keys, sprinting) {
            Ok(true) => Ok(()),
            Ok(false) => self.local_tick(keys, false, |world, keys, in_water| {
                if world.player.sprinting != sprinting {
                    return world.player.set_sprinting(sprinting);
                }
                // LocalPlayer.aiStep with the sprint key held: a client that may start a sprint
                // does, and one that must stop it (against a wall) stops it again in the same
                // tick. It says nothing of either, but the stop takes the movement speed's sprint
                // modifier, which the server's attributes may have left it with after its sprint
                // ended (ClientPacketListener.handleUpdateAttributes takes them as sent).
                if !sprinting && keys.sprint && world.player.has_sprint_modifier() {
                    let conditions = world.swim_sprint_conditions(in_water);
                    if conditions.can_start(keys.direction()[1] > 1.0e-5) {
                        world.player.set_sprint_modifier(false)?;
                    }
                }
                Ok(())
            }),
            Err(err) => Err(err),
        };
        self.player.replaying = false;
        result
    }
}

/// Blocks whose Java class hierarchy includes `TrapDoorBlock` (`LivingEntity.onClimbable`).
pub fn trapdoor_blocks(facts: &crate::blocks::BlockFacts) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for state in &facts.states {
        if state.has_class("TrapDoorBlock") && !out.contains(state.name.as_ref()) {
            out.insert(state.name.as_ref().to_owned());
        }
    }
    out
}

pub fn movement_trig(version: ServerVersion) -> MovementTrig {
    match version {
        ServerVersion::Current | ServerVersion::V26_4 => MovementTrig::Rounded,
        ServerVersion::V1_21_11
        | ServerVersion::V26_1
        | ServerVersion::V26_2
        | ServerVersion::V26_3 => MovementTrig::Truncated,
        _ => MovementTrig::TruncatedFloat,
    }
}

/// `LocalPlayer.isHorizontalCollisionMinor` for the input `[xxa, zza]`.
fn horizontal_collision_minor((sin, cos): (f32, f32), input: [f32; 2], movement: Vec3) -> bool {
    let (sin, cos) = (f64::from(sin), f64::from(cos));
    let (xxa, zza) = (f64::from(input[0]), f64::from(input[1]));
    let global_x = xxa * cos - zza * sin;
    let global_z = zza * cos + xxa * sin;
    let a_len = global_x * global_x + global_z * global_z;
    let m_len = movement.x * movement.x + movement.z * movement.z;
    if a_len < f64::from(1.0e-5_f32) || m_len < f64::from(1.0e-5_f32) {
        return false;
    }
    let dot = global_x * movement.x + global_z * movement.z;
    horizon_core::jmath::acos(dot / (a_len * m_len).sqrt()) < f64::from(0.13962634_f32)
}

/// `LivingEntity.updateFallFlyingMovement`: pure glide velocity shared by
/// player travel and authoritative Mob travel. No collision, state or RNG work.
pub(crate) fn fall_flying_movement(
    rotation: MovementTrig,
    v: Vec3,
    pitch: f32,
    yaw: f32,
    gravity: f64,
) -> Vec3 {
    // getLookAngle and the lean use Mth's sine table and float degrees,
    // the lift Math.cos of the widened lean.
    let look = rotation.view_vector(pitch, yaw);
    let lean = pitch * trig::DEG_TO_RAD;
    let look_h = (look.x * look.x + look.z * look.z).sqrt();
    let move_h = (v.x * v.x + v.z * v.z).sqrt();
    let lift = horizon_core::jmath::cos(f64::from(lean)).powi(2);
    let mut m = Vec3::new(v.x, v.y + gravity * (-1.0 + lift * 0.75), v.z);
    if m.y < 0.0 && look_h > 0.0 {
        let convert = m.y * -0.1 * lift;
        m = Vec3::new(
            m.x + look.x * convert / look_h,
            m.y + convert,
            m.z + look.z * convert / look_h,
        );
    }
    if lean < 0.0 && look_h > 0.0 {
        let convert = move_h * f64::from(-rotation.sin_cos(pitch).0) * 0.04;
        m = Vec3::new(
            m.x - look.x * convert / look_h,
            m.y + convert * 3.2,
            m.z - look.z * convert / look_h,
        );
    }
    if look_h > 0.0 {
        m = Vec3::new(
            m.x + (look.x / look_h * move_h - m.x) * 0.1,
            m.y,
            m.z + (look.z / look_h * move_h - m.z) * 0.1,
        );
    }
    // multiply(0.99F, 0.98F, 0.99F): the float factors widened.
    Vec3::new(
        m.x * f64::from(0.99_f32),
        m.y * f64::from(0.98_f32),
        m.z * f64::from(0.99_f32),
    )
}

/// The block factors an entity reads for a kind that keeps no motion world of its own (mobs,
/// boats, minecarts): the block at `position`, else the one below it, through the same port the
/// player's move uses, with the `block_jump_factor` and `block_speed_factor` parts applied.
struct WorldBlocks<'a>(&'a World);
impl MovementBlockProvider for WorldBlocks<'_> {
    type Error = ();
    fn movement_block_state(&mut self, p: BlockPos) -> std::result::Result<BlockStateId, ()> {
        Ok(self.0.block(p.x, p.y, p.z))
    }
}

fn block_factor_at(
    world: &World,
    properties: &BoundMovementProperties,
    context: &LoopContext,
    position: Vec3,
    supporting_block: Option<BlockPos>,
    read: impl FnOnce(
        &mut RegistryMovementWorld<'_, WorldBlocks<'_>>,
        movement_support::MovementLocation,
    ) -> std::result::Result<f32, MovementBlockError<()>>,
) -> f32 {
    let location = movement_support::MovementLocation {
        position,
        block_position: BlockPos::new(
            position.x.floor() as i32,
            position.y.floor() as i32,
            position.z.floor() as i32,
        ),
        supporting_block,
    };
    let mut view = WorldBlocks(world);
    read(
        &mut RegistryMovementWorld {
            properties,
            world: &mut view,
            edits: &ModBlockFactors(context),
        },
        location,
    )
    .unwrap_or(1.0)
}

/// `Entity.getBlockSpeedFactor` for a kind that keeps no motion world of its own.
pub fn block_speed_factor_at(
    world: &World,
    properties: &BoundMovementProperties,
    context: &LoopContext,
    position: Vec3,
    supporting_block: Option<BlockPos>,
) -> f32 {
    block_factor_at(
        world,
        properties,
        context,
        position,
        supporting_block,
        |blocks, location| movement_support::block_speed_factor(blocks, location),
    )
}

/// `Entity.getBlockJumpFactor` for a kind that keeps no motion world of its own.
pub fn block_jump_factor_at(
    world: &World,
    properties: &BoundMovementProperties,
    context: &LoopContext,
    position: Vec3,
    supporting_block: Option<BlockPos>,
) -> f32 {
    block_factor_at(
        world,
        properties,
        context,
        position,
        supporting_block,
        |blocks, location| movement_support::block_jump_factor(blocks, location),
    )
}
/// `Entity.getOnPosLegacy` with the world's bound fence and wall tags.
pub fn legacy_block_support_at(
    world: &World,
    properties: &BoundMovementProperties,
    position: Vec3,
    supporting_block: Option<BlockPos>,
) -> BlockPos {
    block_support_at(
        world,
        properties,
        position,
        supporting_block,
        movement_support::LEGACY_SUPPORT_OFFSET,
    )
}

/// `Entity.getOnPos(float)` with the movement table bound to this level.
pub fn block_support_at(
    world: &World,
    properties: &BoundMovementProperties,
    position: Vec3,
    supporting_block: Option<BlockPos>,
    offset: f32,
) -> BlockPos {
    movement_support::support_position(
        &mut RegistryMovementWorld {
            properties,
            edits: &NoFactorEdits,
            world: &mut WorldBlocks(world),
        },
        position,
        supporting_block,
        offset,
    )
    .unwrap_or_else(|_| {
        BlockPos::new(
            position.x.floor() as i32,
            (position.y - f64::from(offset)).floor() as i32,
            position.z.floor() as i32,
        )
    })
}

/// The player's `Entity.checkInsideBlocks` moments on the shared walk: the
/// per-block effects keep their existing code, the powder snow queues the
/// collector's FREEZE and EXTINGUISH where the hand-written group flush was, and
/// the part's contact fires mid-walk with its writes staged.
struct PlayerInside<'a, 'p, 'w, 'r> {
    m: &'a mut MotionWorld<'p, 'w, 'r>,
    pass: BlockPass,
    /// The sweep step that first reached powder snow: its blocks are the melt
    /// group, the ones a burning player melts (`PowderSnowBlock.entityInside`
    /// destroys them while the entity is on fire, per contact).
    melt_step: Option<i32>,
}

impl PlayerInside<'_, '_, '_, '_> {
    /// The client's own player moves itself: the passes a server walks for it
    /// apply the damage and the freezing only.
    fn damage_only(&self) -> bool {
        self.pass != BlockPass::Client
    }
}

thread_local! {
    /// The empty movement history `server_travel` runs its copy of the body on, kept between
    /// ticks so its records do not allocate afresh each time.
    static SERVER_TRAVEL_HISTORY: std::cell::Cell<MovementHistory> =
        const { std::cell::Cell::new(MovementHistory::new()) };
}

#[cfg(test)]
mod tests;
