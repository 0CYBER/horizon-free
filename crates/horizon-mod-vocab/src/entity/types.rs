// Types that lived in the API root before the domain split.
use crate::*;

/// Why an entity type's attribute declaration or addition was refused
/// ([`Registrar::declare_entity_attributes`](EntityAttributesRegistrar::declare_entity_attributes),
/// [`Registrar::modify_entity_attributes`](EntityAttributesRegistrar::modify_entity_attributes)).
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum EntityAttributeError {
    /// The entity type's id is invalid or empty, or, for a declared set, in a
    /// namespace the declaring mod does not own.
    InvalidId,
    /// The set names the same attribute twice.
    DuplicateAttribute,
    /// A base value is not finite.
    NotFinite,
    /// Another declaration already covers the entity type.
    Duplicate,
}

/// Why a mod's attribute type declaration was refused
/// ([`Registrar::declare_attribute`](AttributesRegistrar::declare_attribute)).
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum AttributeRegistrationError {
    /// Only both-side packages may change the attribute registry.
    WrongSide,
    /// The attribute's id is malformed, empty or in a namespace the
    /// declaring mod does not own (a vanilla attribute's included).
    InvalidId,
    /// Another declaration already covers the attribute.
    Duplicate,
    /// The default or a bound is not finite.
    NotFinite,
    /// `min > max`, or the default is not inside `[min, max]`
    /// (`RangedAttribute`'s own checks).
    InvalidBounds,
}

/// An effect requested once through [`Registrar::effect_key`](EffectsRegistrar::effect_key). The registry is fixed until restart.
// no wire: decoding validates the u32 slot with EffectKey::from_slot on the host; wasm carries the host-issued opaque token without consulting guest tables.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
// exhaustive: its field is private, so only registration creates a key
pub struct EffectKey(pub(crate) u32);

/// An entity type (`minecraft:zombie`) in the built-in entity-type registry, in
/// registration order. Returned by `EntityRef::kind`; Copy/Eq comparisons do not
/// allocate. Request `key.id(host)` for its namespaced name (an owned diagnostic
/// string). A key stays valid until the game exits.
// The derived scalar codec validates host slots; wasm carries the host-issued token.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, horizon_mod_api_macros::Wire)]
#[wire(via = u32)]
// exhaustive: incoming scalar slots are checked against the host's registry
pub struct EntityTypeKey(pub(crate) u32);

impl From<&EntityTypeKey> for u32 {
    fn from(key: &EntityTypeKey) -> Self {
        key.0
    }
}
impl TryFrom<u32> for EntityTypeKey {
    type Error = &'static str;
    fn try_from(slot: u32) -> Result<Self, Self::Error> {
        // A guest transports the host-issued identity; only the host can validate it.
        #[cfg(target_arch = "wasm32")]
        {
            Ok(Self(slot))
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            Self::from_slot(slot)
        }
    }
}

impl EntityTypeKey {
    /// Reads `EntityType.getCategory()` for this registered type on either side without
    /// spawning an entity: a mob type's declared category (vanilla's and mods' mob types),
    /// a mod's general entity type's declared category, `Monster` for the ender dragon,
    /// and `Misc` for every other registered type. Returns `None` with no backend.
    pub fn category(self, host: &dyn Host) -> Option<MobCategory> {
        crate::backend_of(host)?.entity_type_category(self)
    }
}

/// A playing sound's channel, for `play_sound_source` and
/// `play_streaming_source`: an id only, to tell sounds apart across the two
/// hooks. It gives no control over the channel.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct ChannelRef {
    /// The channel's id, unique among the live ones.
    pub id: u64,
}

/// A player on the server, as a server hook sees them.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct ServerPlayer {
    /// The player's UUID.
    pub uuid: u128,
    /// The player's name.
    pub name: String,
    /// The operator level, 0 to 4 (`ops.json`; single player's owner with
    /// cheats on is 4).
    pub permission: u8,
    /// `minecraft:overworld`, `minecraft:the_nether`, `minecraft:the_end`.
    pub dimension: String,
    /// The player's position in blocks.
    pub position: [f64; 3],
    /// 0 survival, 1 creative, 2 adventure, 3 spectator.
    pub game_mode: i32,
    /// Health points, 20 at full; 0 once dead.
    pub health: f32,
    /// Where they look, in degrees (`yRot`, `xRot`), as their last move told
    /// the server.
    pub yaw: f32,
    /// The player's pitch in degrees.
    pub pitch: f32,
    /// The network entity id the player has this session, the one hooks that only know entity ids
    /// (`living_incoming_damage`, `living_knockback`) give for the player; 0 when not known.
    /// API @API:server_player_entity_id@.
    pub entity_id: i32,
    /// The IP address the player connects from, without the port (behind
    /// a Velocity proxy, the address the proxy forwards; empty when not
    /// known).
    pub address: String,
}

/// A persistent entity UUID in the same bit order as the value from `EntityRef::uuid`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, horizon_mod_api_macros::Wire)]
// exhaustive: a UUID is exactly one public 128-bit value
pub struct EntityUuid(pub u128);

/// An entity of the open world, for the `Host` methods that read or change one
/// (`entity.position(host)`). It holds the world's epoch and the entity's id: ids
/// are shared by every server level and never reused while the server world is
/// open. An entity that changes dimension on its own (a lone mob, a general entity)
/// is rebuilt under a new id, as in vanilla, so its old handle goes stale; a vehicle a
/// player rides keeps its id, and its handle still resolves in the new level. Follow
/// the entity's UUID across a change of level.
/// On a client the epoch identifies one client level and changes when that level
/// is replaced. Server reads and writes reject a handle from an earlier epoch,
/// of an entity that is gone, or used on a client. `Host::entity` makes a server
/// handle from an event's entity id; `ClientHost::crosshair_target` supplies a
/// client handle for an entity hit.
#[derive(horizon_mod_api_macros::Wire)]
#[wire(internal_field_layouts)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
// exhaustive: its fields are private, so mods cannot build or destructure it
pub struct EntityRef {
    pub(crate) epoch: WorldEpoch,
    pub(crate) id: u32,
}

impl EntityRef {
    /// Create a handle for the game.
    // hidden: a game-side helper, not part of the mod surface
    #[doc(hidden)]
    pub fn new(epoch: WorldEpoch, id: u32) -> Self {
        Self { epoch, id }
    }
    /// The entity's id (the network id events carry).
    pub fn id(self) -> u32 {
        self.id
    }
    /// The open of the world the handle belongs to.
    pub fn epoch(self) -> WorldEpoch {
        self.epoch
    }
    /// Side: both.
    /// The entity's position interpolated between the start of the current tick
    /// and now by `partial` (`Entity.getPosition(float)`:
    /// `Mth.lerp(partial, xo, x)` per axis). Returns `None` if either position
    /// read returns `None`.
    pub fn position_at(self, host: &dyn crate::Host, partial: f32) -> Option<[f64; 3]> {
        let prev = self.previous_position(host)?;
        let curr = self.position(host)?;
        let t = f64::from(partial);
        Some([
            prev[0] + t * (curr[0] - prev[0]),
            prev[1] + t * (curr[1] - prev[1]),
            prev[2] + t * (curr[2] - prev[2]),
        ])
    }
}

/// Why `EntityRef::set_leash_distance` left the previous distances in place.
#[derive(Clone, Copy, Debug, PartialEq, Eq, horizon_mod_api_macros::Wire)]
#[non_exhaustive]
pub enum LeashDistanceError {
    /// The handle is stale or unavailable in this level.
    Stale,
    /// Only mobs and boats have lead distances.
    UnsupportedEntity,
    /// Either distance is negative or not finite.
    InvalidDistance,
    /// The lead would snap before it starts pulling.
    SnapBeforeElastic,
}

impl std::fmt::Display for LeashDistanceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Stale => "the handle names no entity in this server level",
            Self::UnsupportedEntity => "only mobs and boats accept lead distances",
            Self::InvalidDistance => "lead distances must be finite and nonnegative",
            Self::SnapBeforeElastic => "the snap distance must be at least the elastic distance",
        })
    }
}

impl std::error::Error for LeashDistanceError {}

impl NoBackend for LeashDistanceError {
    fn no_backend() -> Self {
        Self::Stale
    }
}

/// The resolved holder of a mob's or a boat's leash, or its absence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum LeashHolder {
    /// The entity is not leashed.
    Unleashed,
    /// A player, mob or boat holds the leash.
    Entity(EntityRef),
    /// A fence knot holds the leash at this block.
    Knot([i32; 3]),
}

/// A living entity of the open world: a mob, a player, an armor stand or the
/// dragon (vanilla's `LivingEntity`). `host.living(entity)` makes one from an
/// [`EntityRef`] of such an entity, and [`LivingRef::entity`] goes back, so the
/// entity's methods work on it too. Stale handles read as `None`, as an
/// `EntityRef`'s do.
#[derive(horizon_mod_api_macros::Wire)]
#[wire(internal_field_layouts)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
// exhaustive: its fields are private, so mods cannot build or destructure it
pub struct LivingRef(pub(crate) EntityRef);

impl LivingRef {
    /// Create a handle for the game.
    // hidden: a game-side helper, not part of the mod surface
    #[doc(hidden)]
    pub fn new(entity: EntityRef) -> Self {
        Self(entity)
    }
    /// The same entity as an [`EntityRef`].
    pub fn entity(self) -> EntityRef {
        self.0
    }
    /// The entity's id (the network id events carry).
    pub fn id(self) -> u32 {
        self.0.id()
    }
}

impl From<LivingRef> for EntityRef {
    fn from(living: LivingRef) -> Self {
        living.0
    }
}

/// How an attribute modifier changes its attribute
/// (`AttributeModifier.Operation`). The value is the base plus every
/// `AddValue`, then grows by that sum times each `AddMultipliedBase`, then is
/// multiplied by one plus each `AddMultipliedTotal`.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, horizon_mod_api_macros::Wire)]
pub enum AttributeOperation {
    /// `add_value`: adds the amount.
    AddValue,
    /// `add_multiplied_base`: adds the amount times the base.
    AddMultipliedBase,
    /// `add_multiplied_total`: multiplies by one plus the amount.
    AddMultipliedTotal,
}

/// An attribute modifier (vanilla's `AttributeModifier`): its id, which is
/// unique on one attribute of one entity, the amount and the operation.
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq, horizon_mod_api_macros::Wire)]
pub struct AttributeModifier {
    /// The modifier's id (`mymod:sprint_boost`).
    pub id: Identifier,
    /// The amount the operation applies.
    pub amount: f64,
    /// How it applies.
    pub operation: AttributeOperation,
}

impl AttributeModifier {
    /// A modifier with id `id`.
    pub fn new(id: Identifier, amount: f64, operation: AttributeOperation) -> Self {
        Self {
            id,
            amount,
            operation,
        }
    }
}

/// Whether an attribute modifier is saved with its entity
/// (`AttributeInstance.addPermanentModifier`) or lasts until the entity
/// unloads (`addTransientModifier`), as the modifiers of worn items and
/// effects do.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, horizon_mod_api_macros::Wire)]
pub enum ModifierLifetime {
    /// Not saved: gone when the entity is saved and loaded again.
    Transient,
    /// Saved with the entity.
    Permanent,
}

/// A living entity's active effect (vanilla's `MobEffectInstance`), as
/// [`LivingRef`] reads its effects and as `add_effect` gives one: the
/// effect's id, an [`Identifier`] namespaced as the registry has it
/// (`minecraft:speed`, a content mod's `mod:custom`),
/// the ticks left (-1 is infinite), the amplifier from 0, and the flags a
/// beacon-style effect carries: `ambient` (an ambient one gives no
/// particles), `visible` (whether its particles show) and `show_icon`
/// (whether the HUD and inventory list it).
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct ActiveEffect {
    /// The effect's load-owned registry key; `id.id(host)` reads its canonical name.
    pub id: EffectKey,
    /// The ticks left; -1 is infinite.
    pub duration: i32,
    /// The amplifier, from 0.
    pub amplifier: i32,
    /// `MobEffectInstance.isAmbient`: an ambient effect shows no particles.
    pub ambient: bool,
    /// `MobEffectInstance.isVisible`: whether its particles show.
    pub visible: bool,
    /// `MobEffectInstance.showIcon`: whether the HUD and the inventory list
    /// it. Vanilla keeps it apart from `visible`.
    pub show_icon: bool,
}

impl ActiveEffect {
    /// Construct an effect with its duration, amplifier and visual flags, as
    /// vanilla's six-argument `MobEffectInstance` constructor takes them.
    pub fn new(
        id: EffectKey,
        duration: i32,
        amplifier: i32,
        ambient: bool,
        visible: bool,
        show_icon: bool,
    ) -> Self {
        Self {
            id,
            duration,
            amplifier,
            ambient,
            visible,
            show_icon,
        }
    }
}

/// The answer to `mob_effect_applicable`: whether an effect can land on an
/// entity. An unanswered hook defers to the vanilla tag check; `Allow` and
/// `Deny` override it, as NeoForge's `MobEffectEvent.Applicable.Result`
/// does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum EffectApplicable {
    /// The effect lands, whatever the tags say.
    Allow,
    /// The effect is refused, whatever the tags say.
    Deny,
}

/// A vanilla `Mob`, narrowed from an entity with `host.mob(entity)`.
#[derive(horizon_mod_api_macros::Wire)]
#[wire(internal_field_layouts)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
// exhaustive: its fields are private, so mods cannot build or destructure it
pub struct MobRef(pub(crate) EntityRef);

impl MobRef {
    /// Create a handle for the game.
    // hidden: a game-side helper, not part of the mod surface
    #[doc(hidden)]
    pub fn new(entity: EntityRef) -> Self {
        Self(entity)
    }
    /// The same entity as an entity handle.
    pub fn entity(self) -> EntityRef {
        self.0
    }
    /// The same entity as a living handle.
    pub fn living(self) -> LivingRef {
        LivingRef::new(self.0)
    }
}

/// A mob the game has made but not yet added to a level (`finalize_spawn`'s and
/// `mob_spawn_position_check`'s mob), lent to one hook call. It is not an [`EntityRef`]: the
/// mob is in no level yet, so no entity lookup finds it. Reads take `&dyn Host`
/// (`mob.kind(host)`); where a hook hands out an [`UnspawnedMobEdits`] with it, that makes the
/// edits. Every read and edit after the hook returns, or with another lend's handle,
/// is refused with [`UnspawnedMobError::Expired`], so a copy kept past the call changes nothing.
#[derive(horizon_mod_api_macros::Wire)]
#[wire(internal_field_layouts)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
// exhaustive: its fields are private, so mods cannot build or destructure it
pub struct UnspawnedMobRef {
    pub(crate) epoch: WorldEpoch,
    pub(crate) lend: u64,
}

impl UnspawnedMobRef {
    /// Create a handle for the game.
    // hidden: a game-side helper, not part of the mod surface
    #[doc(hidden)]
    pub fn new(epoch: WorldEpoch, lend: u64) -> Self {
        Self { epoch, lend }
    }
    /// The open of the world the handle belongs to.
    // hidden: a game-side helper, not part of the mod surface
    #[doc(hidden)]
    pub fn epoch(self) -> WorldEpoch {
        self.epoch
    }
    /// Which of that world's lends it names.
    // hidden: a game-side helper, not part of the mod surface
    #[doc(hidden)]
    pub fn lend(self) -> u64 {
        self.lend
    }
}

/// The player, or mobs of the given species: the class filter of a
/// [`GoalSpec::NearestTarget`] and of a [`GoalSpec::AvoidEntity`]. The
/// species ids are namespaced (`minecraft:zombie`); a bare id reads as
/// `minecraft:`'s, like the effects' ids.
#[derive(Clone, Debug)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum MobFilter {
    /// The nearest player.
    Player,
    /// Mobs of these species (`Vec` of namespaced ids).
    Species(Vec<String>),
}

/// A vanilla AI goal, as a mob's `add_goal` and `add_target_goal` give one:
/// only the kinds Horizon's own species code runs, with the vanilla
/// constructor's parameters (`MeleeAttackGoal(speed, followUnseen)`). Goals
/// with behavior of their own (a `MoveToBlockGoal` subclass's block test)
/// stay out: they take code, not parameters.
#[derive(Clone, Debug)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum GoalSpec {
    /// `FloatGoal`: swim up in water or lava. Vanilla parameters: none.
    Float,
    /// `ClimbOnTopOfPowderSnowGoal`: jump onto powder snow. Parameters: none.
    ClimbOnTopOfPowderSnow,
    /// `PanicGoal(speed)`, or `TurtlePanicGoal(speed)` with `water_range`
    /// set: always head for water this far away, not only when on fire.
    Panic {
        /// Movement speed multiplier while the goal runs; 1.0 is the mob's normal speed.
        speed: f64,
        /// Search distance for water in blocks, as `TurtlePanicGoal`'s.
        water_range: Option<i32>,
    },
    /// `RandomStrollGoal(speed, interval)`; `water_avoiding` set to its
    /// probability makes `WaterAvoidingRandomStrollGoal`, `swim`
    /// `RandomSwimmingGoal`, `flying` `WaterAvoidingRandomFlyingGoal`.
    Stroll {
        /// Movement speed multiplier while the goal runs; 1.0 is the mob's normal speed.
        speed: f64,
        /// Ticks between tries; the goal starts with chance 1 in `interval` each tick.
        interval: i32,
        /// Probability, 0 to 1, of preferring a spot away from water.
        water_avoiding: Option<f32>,
        /// Swim around in water instead of walking.
        swim: bool,
        /// Pick flying destinations.
        flying: bool,
    },
    /// `LookAtPlayerGoal(range, probability, onlyHorizontal)`: the nearest
    /// player, the nearest mob with `mobs`, or only mobs of `only`'s
    /// species.
    LookAtPlayer {
        /// Distance in blocks the goal looks for something to watch.
        range: f32,
        /// Chance, 0 to 1, each tick that the goal starts.
        probability: f32,
        /// Turn the head only sideways, never up or down.
        only_horizontal: bool,
        /// Also watch the nearest mob, not only the nearest player.
        mobs: bool,
        /// A mob type id (`minecraft:cow`) that restricts the mobs watched to that species.
        only: Option<String>,
    },
    /// `RandomLookAroundGoal`. Vanilla parameters: none.
    RandomLookAround,
    /// `MeleeAttackGoal(speed, followUnseen)`.
    MeleeAttack {
        /// Movement speed multiplier while the goal runs; 1.0 is the mob's normal speed.
        speed: f64,
        /// Keep chasing a target the mob can no longer see.
        follow_unseen: bool,
    },
    /// `LeapAtTargetGoal(leapMotion)`.
    LeapAtTarget {
        /// The upward speed of the leap, in blocks per tick.
        yd: f32,
    },
    /// `AvoidEntityGoal(what, maxDist, walk, sprint)`: sprint away from
    /// `what` once it is closer than `max_dist`.
    AvoidEntity {
        /// Which entities the mob avoids.
        what: MobFilter,
        /// Distance in blocks within which the mob flees.
        max_dist: f32,
        /// Speed multiplier while fleeing at a distance.
        walk: f64,
        /// Speed multiplier while fleeing close by.
        sprint: f64,
    },
    /// `TemptGoal(speed, items, canScare)`: `items` are item ids
    /// (`minecraft:wheat`; a bare id reads as `minecraft:`'s).
    Tempt {
        /// Movement speed multiplier while the goal runs; 1.0 is the mob's normal speed.
        speed: f64,
        /// Item ids that tempt the mob.
        items: Vec<String>,
        /// Whether a moving player holding the item scares the mob off.
        can_scare: bool,
    },
    /// `BreedGoal(speed)`. An animal keeps it; other mobs refuse it.
    Breed {
        /// Movement speed multiplier while the goal runs; 1.0 is the mob's normal speed.
        speed: f64,
    },
    /// `FollowParentGoal(speed)`. An animal keeps it; other mobs refuse it.
    FollowParent {
        /// Movement speed multiplier while the goal runs; 1.0 is the mob's normal speed.
        speed: f64,
    },
    /// `FollowMobGoal(speed, stopDistance, areaSize)`.
    FollowMob {
        /// Movement speed multiplier while the goal runs; 1.0 is the mob's normal speed.
        speed: f64,
        /// Distance in blocks at which the mob stops following.
        stop: f32,
        /// Radius in blocks searched for a mob to follow.
        area: f32,
    },
    /// `RestrictSunGoal`. Vanilla parameters: none.
    RestrictSun,
    /// `FleeSunGoal(speed)`.
    FleeSun {
        /// Movement speed multiplier while the goal runs; 1.0 is the mob's normal speed.
        speed: f64,
    },
    /// `EatBlockGoal`. Vanilla parameters: none.
    EatBlock,
    /// `BreathAirGoal`. Vanilla parameters: none.
    BreathAir,
    /// `TryFindWaterGoal`. Vanilla parameters: none.
    TryFindWater,
    /// `NearestAttackableTargetGoal` (the target selector): hunt `prey`,
    /// checking every `interval` ticks, `must_see` (`mustSee`) and
    /// `must_reach` (`mustReach`).
    NearestTarget {
        /// Which entities the mob hunts.
        prey: MobFilter,
        /// Only pick a target the mob can see.
        must_see: bool,
        /// Only pick a target the mob can path to.
        must_reach: bool,
        /// Ticks between tries; the goal starts with chance 1 in `interval` each tick.
        interval: i32,
    },
    /// `HurtByTargetGoal`, `alert` as its `setAlert()`.
    HurtByTarget {
        /// Also alert nearby mobs of the same kind, as `setAlert()`.
        alert: bool,
    },
    /// A `MeleeAttackGoal` whose blow lands at a tick of an attack
    /// animation, not after a cooldown: the constructor a mod's
    /// `AnimationAttackGoal(mob, speed, followUnseen, attackDelay,
    /// attackTick)` has. A target within `reach_sqr` starts a counter at 1;
    /// it counts up each tick and goes back to 0 on reaching `delay`; the
    /// blow is dealt on the tick the counter equals `hit_tick`, while the
    /// target is in reach (a `hit_tick` of `delay` or more never hits). The
    /// goal gives up after 60 ticks without the target in reach. Its kind id
    /// is `melee_attack`, like [`GoalSpec::MeleeAttack`]'s.
    #[wire(since = 4)]
    MeleeAttackTimed {
        /// Movement speed multiplier while the goal runs; 1.0 is the mob's normal speed.
        speed: f64,
        /// Keep chasing a target the mob can no longer see.
        follow_unseen: bool,
        /// `attackDelay`: ticks of one swing; at least 1.
        delay: i32,
        /// `attackTick`: the tick of the swing that deals the blow; at least 1.
        hit_tick: i32,
        /// `getMeleeAttackRangeSqr`: the squared distance between the mob's
        /// and the target's positions that counts as in reach.
        reach_sqr: f64,
    },
}

impl GoalSpec {
    /// The goal's kind id: the same snake_case spelling `goals` and
    /// `target_goals` read and `remove_goal` and `remove_target_goal` take
    /// (`melee_attack`). A species variant of a vanilla goal (a bee's
    /// `BeeHurtByOtherGoal`) keeps its own vanilla name instead.
    pub fn id(&self) -> &'static str {
        match self {
            Self::Float => "float",
            Self::ClimbOnTopOfPowderSnow => "climb_on_top_of_powder_snow",
            Self::Panic { .. } => "panic",
            Self::Stroll { .. } => "stroll",
            Self::LookAtPlayer { .. } => "look_at_player",
            Self::RandomLookAround => "random_look_around",
            Self::MeleeAttack { .. } => "melee_attack",
            Self::LeapAtTarget { .. } => "leap_at_target",
            Self::AvoidEntity { .. } => "avoid_entity",
            Self::Tempt { .. } => "tempt",
            Self::Breed { .. } => "breed",
            Self::FollowParent { .. } => "follow_parent",
            Self::FollowMob { .. } => "follow_mob",
            Self::RestrictSun => "restrict_sun",
            Self::FleeSun { .. } => "flee_sun",
            Self::EatBlock => "eat_block",
            Self::BreathAir => "breath_air",
            Self::TryFindWater => "try_find_water",
            Self::NearestTarget { .. } => "nearest_target",
            Self::HurtByTarget { .. } => "hurt_by_target",
            Self::MeleeAttackTimed { .. } => "melee_attack",
        }
    }
}

/// One goal of a mob's selector, as `goals` and `target_goals` read it.
#[derive(horizon_mod_api_macros::Wire)]
#[wire(internal_field_layouts)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// exhaustive: the game builds it with a literal; mods only read it
pub struct MobGoalEntry {
    /// The goal's priority: a lower number preempts a higher one.
    pub priority: i32,
    /// The goal's kind id (see [`GoalSpec::id`]).
    pub id: &'static str,
    /// Whether the goal is running now.
    pub running: bool,
}

/// The ender dragon of the open world, narrowed with `host.dragon(entity)`.
/// It is also a [`MobRef`] and a [`LivingRef`].
#[derive(horizon_mod_api_macros::Wire)]
#[wire(internal_field_layouts)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
// exhaustive: its fields are private, so mods cannot build or destructure it
pub struct DragonRef(pub(crate) EntityRef);

impl DragonRef {
    /// Create a handle for the game.
    // hidden: a game-side helper, not part of the mod surface
    #[doc(hidden)]
    pub fn new(entity: EntityRef) -> Self {
        Self(entity)
    }
    /// The same entity as an [`EntityRef`].
    pub fn entity(self) -> EntityRef {
        self.0
    }
    /// The same entity as a mob handle.
    pub fn mob(self) -> MobRef {
        MobRef::new(self.0)
    }
}

/// An ender dragon phase (`EnderDragonPhase`), in vanilla's order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum DragonPhase {
    /// Circling the end island (`DragonPhaseHoldingPattern`).
    HoldingPattern,
    /// Flying at a player and shooting fireballs.
    StrafePlayer,
    /// Flying toward the fountain to land.
    LandingApproach,
    /// Descending onto the fountain.
    Landing,
    /// Lifting off the fountain.
    Takeoff,
    /// Perched, breathing fire.
    SittingFlaming,
    /// Perched, looking for a target.
    SittingScanning,
    /// Perched, about to breathe.
    SittingAttacking,
    /// Charging a player in melee.
    ChargingPlayer,
    /// Dying, flying to the fountain.
    Dying,
    /// Hovering in place.
    Hover,
}

/// A stage of the ender dragon respawn sequence (`DragonRespawnStage`), in vanilla's order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum DragonRespawnStage {
    /// The four portal crystals start the sequence (`START`).
    Start,
    /// Charging above the podium before rebuilding the pillars (`PREPARING_TO_SUMMON_PILLARS`).
    PreparingToSummonPillars,
    /// Rebuilding each obsidian pillar and its crystal (`SUMMONING_PILLARS`).
    SummoningPillars,
    /// Final countdown before the new dragon spawns (`SUMMONING_DRAGON`).
    SummoningDragon,
    /// The respawn finishes and the new dragon flies (`END`).
    End,
}

/// Snapshot of the End's dragon fight (`EnderDragonFight`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct DragonFightState {
    /// Whether the current fight has been won (`EnderDragonFight.dragonKilled`).
    pub dragon_killed: bool,
    /// Whether a dragon of this fight was ever killed (`EnderDragonFight.hasPreviouslyKilledDragon`).
    pub previously_killed: bool,
    /// The respawn stage running now, or `None` when no respawn is in progress.
    pub respawn_stage: Option<DragonRespawnStage>,
    /// The crystals left on the obsidian pillars from the last scan (`EnderDragonFight.getCrystalsAlive`).
    pub alive_crystals: i32,
}

impl DragonFightState {
    /// Construct a snapshot for the game.
    // hidden: a game-side helper, not part of the mod surface
    #[doc(hidden)]
    pub fn new(
        dragon_killed: bool,
        previously_killed: bool,
        respawn_stage: Option<DragonRespawnStage>,
        alive_crystals: i32,
    ) -> Self {
        Self {
            dragon_killed,
            previously_killed,
            respawn_stage,
            alive_crystals,
        }
    }
}

impl DragonPhase {
    const ALL: [Self; 11] = [
        Self::HoldingPattern,
        Self::StrafePlayer,
        Self::LandingApproach,
        Self::Landing,
        Self::Takeoff,
        Self::SittingFlaming,
        Self::SittingScanning,
        Self::SittingAttacking,
        Self::ChargingPlayer,
        Self::Dying,
        Self::Hover,
    ];
    /// The phase's vanilla id, as the `DragonPhase` tag and the synced data
    /// carry it.
    pub fn id(self) -> i32 {
        self as i32
    }
    /// The phase with a vanilla id (`EnderDragonPhase.getById`).
    pub fn from_id(id: i32) -> Option<Self> {
        usize::try_from(id)
            .ok()
            .and_then(|i| Self::ALL.get(i))
            .copied()
    }
}

/// A dropped item entity of the open world, narrowed with `host.item_entity`.
#[derive(horizon_mod_api_macros::Wire)]
#[wire(internal_field_layouts)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
// exhaustive: its fields are private, so mods cannot build or destructure it
pub struct ItemEntityRef(pub(crate) EntityRef);

impl ItemEntityRef {
    /// Create a handle for the game.
    // hidden: a game-side helper, not part of the mod surface
    #[doc(hidden)]
    pub fn new(entity: EntityRef) -> Self {
        Self(entity)
    }
    /// The same entity as an [`EntityRef`].
    pub fn entity(self) -> EntityRef {
        self.0
    }
}

/// A display entity of the open world (`block_display`, `item_display` or
/// `text_display`), narrowed with `host.display`.
#[derive(horizon_mod_api_macros::Wire)]
#[wire(internal_field_layouts)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
// exhaustive: its fields are private, so mods cannot build or destructure it
pub struct DisplayRef(pub(crate) EntityRef);

impl DisplayRef {
    /// Create a handle for the game.
    // hidden: a game-side helper, not part of the mod surface
    #[doc(hidden)]
    pub fn new(entity: EntityRef) -> Self {
        Self(entity)
    }
    /// The same entity as an [`EntityRef`].
    pub fn entity(self) -> EntityRef {
        self.0
    }
}

/// A projectile of the open world (vanilla's `Projectile`), narrowed with
/// `host.projectile`: arrows, tridents (a player's too), firework rockets,
/// thrown items, fireballs, wind charges, skulls, shulker bullets and mods'
/// thrown types.
#[derive(horizon_mod_api_macros::Wire)]
#[wire(internal_field_layouts)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
// exhaustive: its fields are private, so mods cannot build or destructure it
pub struct ProjectileRef(pub(crate) EntityRef);

impl ProjectileRef {
    /// Create a handle for the game.
    // hidden: a game-side helper, not part of the mod surface
    #[doc(hidden)]
    pub fn new(entity: EntityRef) -> Self {
        Self(entity)
    }
    /// The same entity as an [`EntityRef`].
    pub fn entity(self) -> EntityRef {
        self.0
    }
}

/// A cast fishing hook of the open world (vanilla's `FishingHook`), narrowed
/// from an entity with `host.fishing_hook(entity)`. It does not narrow to a
/// [`ProjectileRef`]: a hook's owner is always the player who cast it.
#[derive(horizon_mod_api_macros::Wire)]
#[wire(internal_field_layouts)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
// exhaustive: its fields are private, so mods cannot build or destructure it
pub struct FishingHookRef(pub(crate) EntityRef);

impl FishingHookRef {
    /// Create a handle for the game.
    // hidden: a game-side helper, not part of the mod surface
    #[doc(hidden)]
    pub fn new(entity: EntityRef) -> Self {
        Self(entity)
    }
    /// The same entity as an [`EntityRef`].
    pub fn entity(self) -> EntityRef {
        self.0
    }
}

/// A villager or wandering trader (vanilla's `AbstractVillager`, a `Merchant`),
/// narrowed from an entity with `host.merchant(entity)`, or on a client with
/// `host.client_merchant(entity)` for what the server syncs of it. If a villager's saved
/// profession is unresolved, offers read empty and merchant mutations are
/// refused until its profession is available again; saved offers are retained.
#[derive(horizon_mod_api_macros::Wire)]
#[wire(internal_field_layouts)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
// exhaustive: its fields are private, so mods cannot build or destructure it
pub struct MerchantRef(pub(crate) EntityRef);

impl MerchantRef {
    /// Create a handle for the game.
    // hidden: a game-side helper, not part of the mod surface
    #[doc(hidden)]
    pub fn new(entity: EntityRef) -> Self {
        Self(entity)
    }
    /// The same entity as an [`EntityRef`].
    pub fn entity(self) -> EntityRef {
        self.0
    }
}

/// Which `Display` subclass an entity is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum DisplayKind {
    /// Block.
    Block,
    /// Item.
    Item,
    /// Text.
    Text,
}

impl DisplayKind {
    /// The entity type id: `minecraft:block_display`, `minecraft:item_display` or `minecraft:text_display`.
    pub fn entity_type(self) -> &'static str {
        match self {
            Self::Block => "minecraft:block_display",
            Self::Item => "minecraft:item_display",
            Self::Text => "minecraft:text_display",
        }
    }
    /// The kind of an entity type id, or None for another entity type.
    pub fn from_entity_type(id: &str) -> Option<Self> {
        [Self::Block, Self::Item, Self::Text]
            .into_iter()
            .find(|kind| kind.entity_type() == id)
    }
}

/// `Display.BillboardConstraints`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum Billboard {
    /// Fixed.
    Fixed,
    /// Vertical.
    Vertical,
    /// Horizontal.
    Horizontal,
    /// Center.
    Center,
}

impl Billboard {
    /// Every constraint, in ordinal order.
    pub const ALL: [Self; 4] = [Self::Fixed, Self::Vertical, Self::Horizontal, Self::Center];
    /// `getSerializedName`: `fixed`, `vertical`, `horizontal` or `center`.
    pub fn name(self) -> &'static str {
        match self {
            Self::Fixed => "fixed",
            Self::Vertical => "vertical",
            Self::Horizontal => "horizontal",
            Self::Center => "center",
        }
    }
    /// The constraint with that name, or None for one vanilla doesn't have.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|b| b.name() == name)
    }
}

/// `Display.TextDisplay.Align`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum TextAlignment {
    /// Center.
    Center,
    /// Left.
    Left,
    /// Right.
    Right,
}

impl TextAlignment {
    /// `getSerializedName`: `center`, `left` or `right`.
    pub fn name(self) -> &'static str {
        match self {
            Self::Center => "center",
            Self::Left => "left",
            Self::Right => "right",
        }
    }
}

/// A display's `Transformation`: a translation, a left rotation, a scale and a
/// right rotation. Quaternions are `[x, y, z, w]`.
#[derive(Clone, Copy, Debug, PartialEq)]
// exhaustive: the game builds it with a literal; mods only read it
#[derive(horizon_mod_api_macros::Wire)]
pub struct Transformation {
    /// The offset in blocks.
    pub translation: [f32; 3],
    /// The rotation applied after the scale, as a quaternion (x, y, z, w).
    pub left_rotation: [f32; 4],
    /// The scale on each axis.
    pub scale: [f32; 3],
    /// The rotation applied before the scale, as a quaternion (x, y, z, w).
    pub right_rotation: [f32; 4],
}

impl Transformation {
    /// `Transformation.IDENTITY`.
    pub const IDENTITY: Self = Self {
        translation: [0.0; 3],
        left_rotation: [0.0, 0.0, 0.0, 1.0],
        scale: [1.0; 3],
        right_rotation: [0.0, 0.0, 0.0, 1.0],
    };
}

/// `ProjectileDeflection`: how `ProjectileRef::deflect` turns a projectile.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum Deflection {
    /// `REVERSE`: backwards at `-power / 2` of the speed, turned about 180
    /// degrees by a random amount.
    Reverse,
    /// `AIM_DEFLECT`: along the deflecting entity's look.
    AimDeflect,
    /// `MOMENTUM_DEFLECT`: along the deflecting entity's movement.
    MomentumDeflect,
}

/// Why a projectile's pierce level is unavailable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum PierceLevelError {
    /// The host is not a logical server.
    WrongSide,
    /// The projectile handle is stale or unavailable.
    Stale,
    /// The projectile has no arrow state.
    NotArrow,
}

impl NoBackend for PierceLevelError {
    fn no_backend() -> Self {
        Self::Stale
    }
}

/// Why a player's collision exclusions were not set (`EntityRef::set_collision_exclusions`,
/// `ClientHost::set_collision_exclusions`). The boxes the player had stay.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum CollisionExclusionsError {
    /// The handle is stale, or a client has no player of its own.
    Stale,
    /// The entity is not a player: only players keep collision exclusions.
    NotAPlayer,
    /// More than 64 boxes.
    TooMany,
    /// A coordinate that is NaN or infinite.
    NotFinite,
    /// A box whose minimum is above its maximum on an axis.
    Inverted,
}

impl NoBackend for CollisionExclusionsError {
    fn no_backend() -> Self {
        Self::Stale
    }
}

/// Why a client's hotbar selection was not made (`ClientHost::select_hotbar_slot`). The
/// selection the player had stays.
#[derive(Clone, Copy, Debug, PartialEq, Eq, horizon_mod_api_macros::Wire)]
// exhaustive: the three refusals are the contract; a new reason is a breaking change
pub enum HotbarSlotError {
    /// The client shows no world, or has no player of its own.
    NoWorld,
    /// A slot above 8: vanilla's range is 0 to 8, and the server ignores others.
    OutOfRange {
        /// The slot the caller asked for.
        slot: u8,
    },
    /// The number keys do nothing for the local player, as for a spectator (its keys open
    /// the spectator menu instead).
    Refused,
}

impl NoBackend for HotbarSlotError {
    fn no_backend() -> Self {
        Self::NoWorld
    }
}

/// A vanilla `AbstractMinecart`, narrowed from an entity with `host.minecart(entity)`.
#[derive(horizon_mod_api_macros::Wire)]
#[wire(internal_field_layouts)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
// exhaustive: its fields are private, so mods cannot build or destructure it
pub struct MinecartRef(pub(crate) EntityRef);

impl MinecartRef {
    /// Create a handle for the game.
    // hidden: a game-side helper, not part of the mod surface
    #[doc(hidden)]
    pub fn new(entity: EntityRef) -> Self {
        Self(entity)
    }
    /// The same entity as an [`EntityRef`].
    pub fn entity(self) -> EntityRef {
        self.0
    }
}

/// Which minecart an entity is: one per vanilla `AbstractMinecart` subclass.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum MinecartKind {
    /// `Minecart`.
    Rideable,
    /// `MinecartChest`.
    Chest,
    /// `MinecartFurnace`.
    Furnace,
    /// `MinecartTNT`.
    Tnt,
    /// `MinecartHopper`.
    Hopper,
    /// `MinecartCommandBlock`.
    CommandBlock,
    /// `MinecartSpawner`.
    Spawner,
}

/// `ChatVisiblity`: which chat a client shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum ChatVisibility {
    /// All chat.
    Full,
    /// Only system messages and commands.
    System,
    /// No chat.
    Hidden,
}

/// `HumanoidArm`: a player's main hand.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum MainHand {
    /// The left hand.
    Left,
    /// The right hand.
    Right,
}

/// A player's client options, as `ServerboundClientInformationPacket` carries them
/// (vanilla's `ClientInformation`). Raw ids map as vanilla's `ByIdMap` does: chat
/// visibility and particle status wrap (`floorMod(id, 3)`), the main hand reads an
/// unknown id as left.
#[derive(Clone, Debug, PartialEq, Eq)]
// exhaustive: the game builds it with a literal; mods only read it
#[derive(horizon_mod_api_macros::Wire)]
pub struct ClientInfo {
    /// The client's language code, such as `en_us`.
    pub language: String,
    /// The client's view distance in chunks.
    pub view_distance: i8,
    /// Which chat the client shows.
    pub chat_visibility: ChatVisibility,
    /// Whether the client shows chat colours.
    pub chat_colors: bool,
    /// Skin layer bits (`PlayerModelPart`).
    pub model_customisation: u8,
    /// The player's main hand.
    pub main_hand: MainHand,
    /// Whether the client asked for filtered text.
    pub text_filtering: bool,
    /// Whether the player shows in the server list sample.
    pub allows_listing: bool,
    /// How many particles the client draws.
    pub particle_status: ParticleStatus,
}

/// Why a mod removes an entity (`Entity.RemovalReason`): the two reasons
/// that destroy it. The unloading and dimension-change reasons belong to the
/// game, and a listener reads any of them in [`LeaveReason`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum RemovalReason {
    /// `KILLED`: a mob's effects that act on removal run.
    Killed,
    /// `DISCARDED`, as `Entity.discard`.
    Discarded,
}

/// Why an entity left a level, as vanilla's `Entity.RemovalReason`: the
/// `entity_leave_level` hook carries it. `KILLED` and `DISCARDED` destroy the
/// entity; the others keep it, in a chunk, with a leaving player, or in the
/// level it moved to. [`should_destroy`](Self::should_destroy) and
/// [`should_save`](Self::should_save) are vanilla's `shouldDestroy` and
/// `shouldSave`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum LeaveReason {
    /// `KILLED`: the entity died (a mob's death, or `Entity.remove` with
    /// `RemovalReason.KILLED`).
    Killed,
    /// `DISCARDED`: something else removed it (`Entity.discard`): picked up,
    /// merged, despawned, burnt, destroyed or taken.
    Discarded,
    /// `UNLOADED_TO_CHUNK`: its chunk unloaded, and it was saved with it.
    UnloadedToChunk,
    /// `UNLOADED_WITH_PLAYER`: it went with a player who left the level.
    UnloadedWithPlayer,
    /// `CHANGED_DIMENSION`: it moved to another level (a portal, or a
    /// dimension-changing teleport), and is there now.
    ChangedDimension,
}

impl LeaveReason {
    /// Vanilla's `RemovalReason.shouldDestroy`: `KILLED` and `DISCARDED` end
    /// the entity for good; the others keep it elsewhere.
    pub fn should_destroy(self) -> bool {
        matches!(self, Self::Killed | Self::Discarded)
    }

    /// Vanilla's `RemovalReason.shouldSave`: only `UNLOADED_TO_CHUNK` writes
    /// the entity to its chunk's storage.
    pub fn should_save(self) -> bool {
        matches!(self, Self::UnloadedToChunk)
    }
}

/// An online player in one open server world, keyed by UUID.
/// This is the player's identity, not a particular body: handles for the same
/// player stay equal across respawn. Respawning does not invalidate a handle.
/// A nested guest turn cannot re-enter a player active in an outer turn;
/// operations requiring that player's swapped state report them unavailable.
#[derive(horizon_mod_api_macros::Wire)]
#[wire(internal_field_layouts)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
// exhaustive: its fields are private, so mods cannot build or destructure it
pub struct PlayerRef {
    pub(crate) entity: EntityRef,
    pub(crate) uuid: u128,
}

impl PlayerRef {
    /// The same player as an entity handle.
    pub fn entity(self) -> EntityRef {
        self.entity
    }
    /// The player's UUID.
    pub fn uuid(self) -> u128 {
        self.uuid
    }
    /// Side: server.
    /// Entity boxes intersected by the player's view ray, nearest first, up to
    /// `distance` blocks from their eyes. Block outlines stop the ray, and fluids
    /// are ignored. The player is excluded. Candidates follow
    /// [`LevelRef::ray_trace_entities`]; callers can filter the returned hits for
    /// their own targeting rules.
    ///
    /// Returns an empty list when the ray finds no entity, or `None` when the
    /// player or ray is unavailable (including unloaded columns) or `distance`
    /// is outside `(0, 128]`. This uses the server's latest player pose.
    pub fn gaze_hits(self, host: &dyn Host, distance: f64) -> Option<Vec<EntityRayHit>> {
        if !distance.is_finite() || distance <= 0.0 || distance > 128.0 {
            return None;
        }
        let player = self.entity();
        let level = player.level(host)?;
        let from = player.eye_position(host)?;
        let end = player.pick(host, distance)?;
        let mut hits = level.ray_trace_entities(host, from, end.location, 0.0, Some(player))?;
        if !end.miss {
            let block_distance = from
                .into_iter()
                .zip(end.location)
                .map(|(start, end)| (end - start).powi(2))
                .sum::<f64>()
                .sqrt();
            hits.retain(|hit| hit.distance < block_distance);
        }
        Some(hits)
    }
    /// Runs every mod's `anvil_update` listeners for this player at `pos` with `inputs`'s
    /// inputs, baseline result and starting costs, in the same priority and dependency order
    /// as the vanilla anvil menu (`CommonHooks.onAnvilUpdate`).
    ///
    /// Returns `Some(edits)` with the listeners' resulting `output`, `xp_cost` and
    /// `material_cost` when no listener cancelled, or `None` when a listener cancelled,
    /// when called re-entrantly from inside an `anvil_update` listener, when the player
    /// handle is stale or unavailable, or when an input stack is refused at the game
    /// boundary.
    ///
    /// Side: both. On the server (`HostSide::Server`), runs in this player's turn so
    /// `host.players().acting_player()` is this player (real, local or fake). On the
    /// client (`HostSide::Client`), accepts only the logged-in local player.
    pub fn anvil_update(
        self,
        host: HostSide<'_>,
        pos: [i32; 3],
        inputs: &AnvilUpdateInputs,
    ) -> Option<AnvilUpdateEdits> {
        match host {
            HostSide::Server(host) => {
                crate::backend::backend_mut_of(host)?.anvil_update_server(self, pos, inputs)
            }
            HostSide::Client(host) => {
                crate::backend::client_backend_mut_of(host)?.anvil_update_client(self, pos, inputs)
            }
        }
    }
}

impl From<PlayerRef> for EntityRef {
    fn from(player: PlayerRef) -> Self {
        player.entity
    }
}

/// The original player lent to `player_clone`. Every read expires when the hook returns;
/// this is deliberately not a live player or entity handle.
// exhaustive: its field is private, so mods cannot build or destructure it
#[derive(horizon_mod_api_macros::Wire)]
#[wire(internal_field_layouts)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct OriginalPlayerRef {
    pub(crate) token: u64,
}

impl OriginalPlayerRef {
    /// Read the original's attachment, including nonpersistent and non-copy-on-death data.
    /// A missing value answers its default without changing the replacement player.
    pub fn attachment<T: Clone + Send + Sync + 'static>(
        self,
        host: &mut dyn crate::Host,
        key: &crate::AttachmentType<T>,
    ) -> Result<T, crate::AttachmentError> {
        key.get(host, crate::Holder::OriginalPlayer(self.token))
    }
}

/// A player's food data.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct PlayerFood {
    /// The food level, 0 to 20.
    pub level: i32,
    /// The saturation, up to the food level.
    pub saturation: f32,
    /// The exhaustion; the game takes a saturation or food point at 4. On a client this
    /// is the value a Horizon server sent on `horizon:exhaustion_sync` in 0.05 steps, or 0
    /// before that value arrives, when no loaded mod asked for it, and on a vanilla server.
    pub exhaustion: f32,
}

/// A player's game profile (authlib's `GameProfile`): the UUID, the name and the signed
/// properties the server received at login, such as `textures` (the skin).
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct GameProfile {
    /// The player's UUID.
    pub uuid: u128,
    /// The player's name.
    pub name: String,
    /// The profile's properties in login order; empty for an offline-mode player.
    pub properties: Vec<ProfileProperty>,
}

impl GameProfile {
    /// A profile from its UUID, name and properties.
    pub fn new(uuid: u128, name: String, properties: Vec<ProfileProperty>) -> Self {
        Self {
            uuid,
            name,
            properties,
        }
    }
}

/// One property of a [`GameProfile`] (authlib's `Property`).
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct ProfileProperty {
    /// The property's name, such as `textures`.
    pub name: String,
    /// Its value, as the session server sent it (base64 for `textures`).
    pub value: String,
    /// The session server's signature, when the value is signed.
    pub signature: Option<String>,
}

impl ProfileProperty {
    /// A property from its name, value and optional signature.
    pub fn new(name: String, value: String, signature: Option<String>) -> Self {
        Self {
            name,
            value,
            signature,
        }
    }
}

/// How a [`Profiles`] lookup stands: the game resolves profiles in the background, so a
/// lookup's first call answers [`Pending`](Self::Pending) and a later one its answer.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum ProfileResolution {
    /// The lookup is still running, or waiting for the resolver's per-minute budget; ask again
    /// on a later tick.
    Pending,
    /// The services' answer: the profile, or `None` when there is no such account or the lookup
    /// failed (for example, a rate-limited lookup). `None` does not prove the account is missing.
    Done(Option<GameProfile>),
}

/// Why [`PlayerRef::open_mod_menu`] opened nothing.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum OpenMenuError {
    /// The menu type is not a content mod's (`data/<id>/horizon/menu/`).
    NotModMenu,
    /// The player is stale, not connected (a fake player), or their client lacks Horizon's
    /// menu types (a vanilla client); also a host without a game.
    PlayerUnavailable,
    /// The extra data is past the 32 KiB a menu may carry.
    TooLarge,
    /// The title could not cross to the game.
    Title(crate::text::TextFormError),
    /// The menu type declares `player_equipment`, which is only supported on a
    /// block's menu.
    #[wire(since = 3)]
    PlayerEquipmentWithoutBlock,
}

impl From<crate::text::TextFormError> for OpenMenuError {
    fn from(error: crate::text::TextFormError) -> Self {
        Self::Title(error)
    }
}

impl NoBackend for OpenMenuError {
    fn no_backend() -> Self {
        Self::PlayerUnavailable
    }
}

/// Why [`PlayerRef::open_station`] opened nothing.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum OpenStationError {
    /// The menu type is not a workstation the game opens without a block: the crafting
    /// table's, the loom's, the grindstone's, the cartography table's, the stonecutter's,
    /// the smithing table's or the anvil's.
    NotStation,
    /// The player is stale, not connected (a fake player), or not in the world; also a host
    /// without a game.
    PlayerUnavailable,
    /// More `inputs` than the station has input slots.
    TooManyInputs,
    /// The player's station is asking the mods already, while it opens or takes a click: a
    /// listener there (`prepare_item_craft`, `anvil_update`...) can't open another in its place.
    Busy,
    /// One of the inputs was refused at the game's item conversion boundary.
    Stack(StackWriteError),
}

impl From<StackWriteError> for OpenStationError {
    fn from(error: StackWriteError) -> Self {
        Self::Stack(error)
    }
}

impl NoBackend for OpenStationError {
    fn no_backend() -> Self {
        Self::PlayerUnavailable
    }
}

/// Why [`PlayerRef::respawn`] respawned nobody. Nothing changed when one comes back; the checks
/// run in the order the variants are listed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum RespawnRefusal {
    /// The call was made on a client; the respawn is the server's.
    Client,
    /// A player's state is swapped in (the call came from inside a player's hook, such as a
    /// command or a packet handler); call it from `server_tick`.
    InPlayerHook,
    /// The handle no longer identifies a player on this server: it is stale, or they left.
    Stale,
    /// The player has no connection of their own to press Respawn on: a fake player, or the
    /// world's own player in a single-player world.
    NoConnection,
    /// The player has health above 0 and has not won the game: the case the Respawn button
    /// ignores. A player who has won the game (the End poem is showing) is respawned even
    /// alive, as the button does.
    Alive,
}

impl NoBackend for RespawnRefusal {
    fn no_backend() -> Self {
        Self::Stale
    }
}

/// Why `menu_set_items` replaced nothing. Nothing is sent when one comes back.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum MenuItemsRefusal {
    /// The call was made on a client; menus are the server's.
    Client,
    /// No player of that UUID is online and placed.
    NoPlayer,
    /// The window is not the player's open `open_menu` menu: another window, a menu the game
    /// opened (a chest, a trade), or none open.
    NotOpen,
    /// One of the stacks was refused at the game's item conversion boundary: an item the world
    /// lacks, a count or damage the item does not allow.
    Stack(StackWriteError),
}

impl From<StackWriteError> for MenuItemsRefusal {
    fn from(error: StackWriteError) -> Self {
        Self::Stack(error)
    }
}

impl NoBackend for MenuItemsRefusal {
    fn no_backend() -> Self {
        Self::NoPlayer
    }
}

/// A player's experience (`Player.experienceLevel`, `experienceProgress`,
/// `totalExperience`).
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct PlayerExperience {
    /// The experience level.
    pub level: i32,
    /// Progress toward the next level, from 0 to 1.
    pub progress: f32,
    /// The total experience points.
    pub total: i32,
}

/// A change requested by an effect tick, applied after its hooks return.
// hidden: a game-side type, not part of the mod surface
#[doc(hidden)]
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum EffectTickChange {
    Heal(f32),
    Hurt(String, f32),
    AddExhaustion(f32),
    Eat(i32, f32),
    #[wire(since = 3)]
    SetDeltaMovement([f64; 3]),
    #[wire(since = 3)]
    StopNavigation,
    #[wire(since = 3)]
    SetTarget(Option<LivingRef>),
}

impl ApplyEffectTickEvent<'_> {
    /// Whether the holder currently has `effect` active during this tick.
    pub fn has_effect(&self, effect: EffectKey) -> bool {
        crate::content::registry_keys::active_tick_has_effect(effect)
    }

    /// Queue `LivingEntity.heal` on the holder.
    pub fn heal(&mut self, amount: f32) {
        self.changes.push(EffectTickChange::Heal(amount));
    }

    /// Queue damage of a registered damage type on the holder: a vanilla
    /// one (`minecraft:magic`, `minecraft:wither`) or a datapack's
    /// (`demo:heat`). It reaches the holder's hurt hooks with that type; an
    /// unregistered type hurts nothing.
    pub fn hurt(&mut self, damage_type: &str, amount: f32) {
        self.changes
            .push(EffectTickChange::Hurt(damage_type.to_owned(), amount));
    }

    /// Queue food exhaustion; a non-player holder ignores it.
    pub fn add_exhaustion(&mut self, amount: f32) {
        self.changes.push(EffectTickChange::AddExhaustion(amount));
    }

    /// Queue `FoodData.eat`; a non-player holder ignores it.
    pub fn eat(&mut self, nutrition: i32, saturation_modifier: f32) {
        self.changes
            .push(EffectTickChange::Eat(nutrition, saturation_modifier));
    }

    /// Queue `Entity.setDeltaMovement` on a mob holder: replace its velocity
    /// in blocks per tick, before the mob's own movement this tick. A velocity
    /// with a `NaN` or infinite component changes nothing. A player holder
    /// ignores it: its client moves it.
    pub fn set_delta_movement(&mut self, velocity: [f64; 3]) {
        self.changes
            .push(EffectTickChange::SetDeltaMovement(velocity));
    }

    /// Queue `getNavigation().stop()` on a mob holder; a player holder
    /// ignores it. The mob's goals still run this tick and may start a new
    /// path.
    pub fn stop_navigation(&mut self) {
        self.changes.push(EffectTickChange::StopNavigation);
    }

    /// Queue `Mob.setTarget` on a mob holder; `None` clears the target. It
    /// follows [`GoalContext::set_target`](crate::GoalContext::set_target)'s
    /// rules: a target the mob can't take, or a mob whose brain owns its
    /// target, changes nothing. A player holder ignores it. The mob's target
    /// goals still run this tick and may choose a new target.
    pub fn set_target(&mut self, target: Option<LivingRef>) {
        self.changes.push(EffectTickChange::SetTarget(target));
    }
}

#[cfg(test)]
mod apply_effect_tick_tests {
    use super::*;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    };

    #[test]
    fn apply_effect_tick_routes_only_to_declaring_mod_and_exposes_has_effect() {
        struct World;
        impl crate::Host for World {}
        crate::impl_host_areas!(World);

        #[derive(Default)]
        struct Observations {
            calls: AtomicUsize,
            saw_present: AtomicBool,
            saw_absent: AtomicBool,
        }
        struct Listener {
            observed: Arc<Observations>,
            present: EffectKey,
            absent: EffectKey,
        }
        impl crate::Hooks for Listener {
            fn subscribed(&self) -> &'static [Option<crate::HookId>] {
                &[Some(crate::HookId::ApplyEffectTick)]
            }
            fn apply_effect_tick(&self, _: &dyn crate::Host, event: &mut ApplyEffectTickEvent<'_>) {
                self.observed.calls.fetch_add(1, Ordering::SeqCst);
                self.observed
                    .saw_present
                    .store(event.has_effect(self.present), Ordering::SeqCst);
                self.observed
                    .saw_absent
                    .store(event.has_effect(self.absent), Ordering::SeqCst);
            }
        }

        let present = EffectKey(1);
        let absent = EffectKey(2);
        let owner = Arc::new(Observations {
            saw_absent: AtomicBool::new(true),
            ..Observations::default()
        });
        let other = Arc::new(Observations::default());
        let listener = |observed| {
            Box::new(Listener {
                observed,
                present,
                absent,
            })
        };
        let mods = Arc::from([
            crate::ModEntry::new("owner_mod", listener(owner.clone())),
            crate::ModEntry::new("other_mod", listener(other.clone())),
        ]);
        let holder = crate::LivingRef::new(crate::EntityRef::new(crate::WorldEpoch::new(1), 42));
        let mut changes = Vec::new();
        let mut keep = true;
        crate::content::registry_keys::set_effect_owner(present, "owner_mod");
        let _active = crate::content::registry_keys::scope_active_tick_effects(&[present]);
        crate::testing::with_dispatch(mods, || {
            crate::dispatch_apply_effect_tick(
                &World,
                crate::__private::ApplyEffectTickCall {
                    effect: present,
                    dimension: "minecraft:overworld",
                    entity: Some(42),
                    amplifier: 0,
                    holder,
                    health: 20.0,
                    max_health: 20.0,
                    food: None,
                    changes: &mut changes,
                    keep: &mut keep,
                },
            );
        });
        assert_eq!(owner.calls.load(Ordering::SeqCst), 1);
        assert_eq!(other.calls.load(Ordering::SeqCst), 0);
        assert!(owner.saw_present.load(Ordering::SeqCst));
        assert!(!owner.saw_absent.load(Ordering::SeqCst));
    }
}

/// A sidebar a server mod shows one player (`player_set_sidebar`): a title and
/// up to 15 lines, top first.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct Sidebar {
    /// The objective's display name over the lines.
    pub title: Text,
    /// The lines, top first; past 15 are not shown, as vanilla's sidebar shows 15.
    pub lines: Vec<SidebarLine>,
}
impl Sidebar {
    /// A sidebar with this title and lines.
    pub fn new(title: Text, lines: Vec<SidebarLine>) -> Self {
        Self { title, lines }
    }
}

/// One sidebar line: its text on the left and, where a score's number would be,
/// an optional text on the right (`NumberFormat` `fixed`; none shows nothing, `blank`).
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct SidebarLine {
    /// The line's text.
    pub text: Text,
    /// The text in the score's place on the right.
    pub value: Option<Text>,
}
impl SidebarLine {
    /// A line with this text and right-hand value.
    pub fn new(text: Text, value: Option<Text>) -> Self {
        Self { text, value }
    }
}

/// What one viewer is sent in place of an entity's data (`player_send_entity_data`). Each field
/// left `None` (and `remove_custom_name` left false) is not sent, so the viewer keeps what it has.
/// Each field is replaced on its own and the server keeps no per-viewer override: a later change
/// the server sends for one field (flags, say) shows its real value again while the other fields
/// replaced here stay as sent.
#[derive(Clone, Debug, Default, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct EntityViewData {
    /// A custom name to show (`Entity.DATA_CUSTOM_NAME`).
    pub custom_name: Option<Text>,
    /// Shows no custom name at all; with `custom_name` set it refuses as `Conflict`.
    pub remove_custom_name: bool,
    /// Whether the name shows at any distance (`Entity.DATA_CUSTOM_NAME_VISIBLE`).
    pub custom_name_visible: Option<bool>,
    /// The shared flags byte (`Entity.DATA_SHARED_FLAGS_ID`): bit 0 on fire, 1 crouching,
    /// 3 sprinting, 4 swimming, 5 invisible, 6 glowing, 7 gliding. The whole byte replaces the
    /// one the viewer has, so a mod that changes one bit sends the others it wants kept.
    pub flags: Option<u8>,
    /// The pose the viewer draws (`Entity.DATA_POSE`).
    pub pose: Option<Pose>,
}
impl EntityViewData {
    /// Data that changes nothing yet.
    pub fn new() -> Self {
        Self::default()
    }
}

/// Why `player_send_entity_data` sent nothing.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum EntityViewError {
    /// The call was made on a client; this is the server's.
    Client,
    /// The viewer handle no longer identifies a player in the server's list.
    Stale,
    /// The viewer has no connection to send to (a fake player).
    NoConnection,
    /// The entity handle no longer names an entity in the world.
    StaleEntity,
    /// No field of the data is set.
    Empty,
    /// `custom_name` is set together with `remove_custom_name`.
    Conflict,
    /// The custom name is a text the boundary refuses (nested too deep, malformed...).
    Text(TextFormError),
    /// The custom name would not encode within the network limits (a string over 65,535 bytes of
    /// modified UTF-8, or more than the client's network NBT quota); the client would drop the
    /// connection, so nothing is sent.
    TooLarge,
}
impl crate::NoBackend for EntityViewError {
    fn no_backend() -> Self {
        Self::Stale
    }
}

/// A player's server-side abilities (`Abilities`).
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct PlayerAbilities {
    /// Takes no damage.
    pub invulnerable: bool,
    /// Is flying now.
    pub flying: bool,
    /// May start flying.
    pub may_fly: bool,
    /// Breaks blocks at once and uses no items (creative).
    pub instabuild: bool,
    /// May break and place blocks.
    pub may_build: bool,
    /// The flying speed.
    pub fly_speed: f32,
    /// Walking speed (`Abilities.walkingSpeed`, vanilla's 0.1).
    pub walk_speed: f32,
}

/// What a fake player does in `PlayerRef::perform_action`: a player's own action, run through
/// the game's path for it, as a client's packet is. Its answer is an [`ActionOutcome`], or an
/// [`ActionRefused`] when none of it ran.
#[derive(Clone, Copy, Debug, PartialEq)]
// exhaustive: mods build one; the game runs every kind, so a new kind must be handled there
#[derive(horizon_mod_api_macros::Wire)]
pub enum PlayerAction {
    /// Use the item in `hand` on the block at `pos`, clicked at `hit`
    /// (`ServerPlayerGameMode.useItemOn`): the block's use, then the item's `useOn`, which
    /// places a block item.
    UseOn {
        /// The hand whose item is used.
        hand: Hand,
        /// The block clicked (`BlockHitResult.getBlockPos`).
        pos: [i32; 3],
        /// Where on it.
        hit: BlockHit,
    },
    /// Use the item in `hand` in the air (`ServerPlayerGameMode.useItem`).
    UseItem {
        /// The hand whose item is used.
        hand: Hand,
    },
    /// Interact with `target` using one hand (`Player.interactOn`), without falling back to
    /// using the item in the air when the entity passes the click.
    InteractOn {
        /// The hand whose item is used.
        hand: Hand,
        /// The entity clicked, in the fake's level.
        target: EntityRef,
        /// The hit relative to the entity's origin, as in an entity interaction packet.
        location: [f64; 3],
    },
    /// Attack `target` with the main hand (`ServerGamePacketListenerImpl.handleInteract`'s
    /// ATTACK, then `Player.attack`): a player, a mob or another entity, or a fireball, a wind
    /// charge or a shulker bullet turned back. Mobs don't take the fake as the player to answer.
    Attack {
        /// What is hit, in the fake's level.
        target: EntityRef,
    },
    /// Break the block at `pos` at once (`ServerPlayerGameMode.destroyBlock`), with the game
    /// mode's and the held tool's rules, the tool's wear and the drops, and no digging time:
    /// a mod that digs over time counts the progress itself. Outside creative, a block no
    /// digging breaks (destroy time -1, such as bedrock) stays.
    BreakBlock {
        /// The block broken.
        pos: [i32; 3],
    },
}

/// Which parts of level simulation treat a connectionless player as present.
/// All are off on a new fake. These choices never give it a connection, a
/// player-data save, a place in the online roster or a vote on sleeping.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, horizon_mod_api_macros::Wire)]
#[non_exhaustive]
pub struct FakePlayerPresence {
    /// Load and tick chunks around the fake at the server's view and simulation distances.
    pub chunk_tickets: bool,
    /// Count the fake in natural spawn ranges, attempts and mob caps.
    pub natural_spawning: bool,
    /// Count the fake when mobs measure their distance to the nearest player for despawning.
    pub despawn_protection: bool,
    /// Activate nearby monster spawner blocks and spawner minecarts.
    pub spawners: bool,
}

/// Temporary state for [`PlayerRef::perform_action_scoped`]. The existing fake acts in
/// survival with a fresh standing body, holding only `stack` in its main hand; its persistent
/// body, items, look, secondary-use state and action timers are restored afterwards.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct PlayerActionSetup {
    /// The main-hand stack, or `None` for an empty hand.
    pub stack: Option<ItemStack>,
    /// Eye position in world coordinates, using the standing eye height (1.62).
    pub eye: [f64; 3],
    /// Vanilla yaw in degrees.
    pub yaw: f32,
    /// Vanilla pitch in degrees.
    pub pitch: f32,
    /// Secondary use, as when holding sneak; this does not change the standing eye height.
    pub secondary_use: bool,
}

impl PlayerActionSetup {
    /// A scoped survival setup with the supplied main-hand stack and viewpoint.
    pub fn new(
        stack: Option<ItemStack>,
        eye: [f64; 3],
        yaw: f32,
        pitch: f32,
        secondary_use: bool,
    ) -> Self {
        Self {
            stack,
            eye,
            yaw,
            pitch,
            secondary_use,
        }
    }
}

/// Tooltip color semantics for an attribute change.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
// exhaustive: vanilla's `Attribute.Sentiment` has these three values, and the game matches them all
#[derive(horizon_mod_api_macros::Wire)]
pub enum Sentiment {
    /// Increasing values are beneficial.
    #[default]
    Positive,
    /// Increasing values are harmful.
    Negative,
    /// Changes are neutral.
    Neutral,
}

/// Why an entity physically moves (`Entity.move`'s `MoverType`, the
/// `entity_move` hook of arismoko/horizon#2308/#2414): itself, the player behind a position
/// packet, a piston, a shulker box lid, a shulker mob's opening lid. Boats
/// and minecarts pass `SelfMovement`, as vanilla's own kinds do; `Player` is
/// the server packet sites only.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum MoveCause {
    /// `MoverType.SELF`: the body's own tick, travel or packet follow-up.
    SelfMovement,
    /// `MoverType.PLAYER`: the server applying a player's position or vehicle
    /// packet.
    Player,
    /// `MoverType.PISTON`: a moving piston block pushes the body.
    Piston,
    /// `MoverType.SHULKER_BOX`: a shulker box's opening lid pushes it away.
    ShulkerBox,
    /// `MoverType.SHULKER`: a shulker mob's opening lid pushes it away.
    Shulker,
}

impl MoveCause {
    /// Every cause, in ordinal order.
    pub const ALL: [Self; 5] = [
        Self::SelfMovement,
        Self::Player,
        Self::Piston,
        Self::ShulkerBox,
        Self::Shulker,
    ];
}

/// Which check refused a player's move, for the `player_move_check` hook (Paper's
/// `PlayerFailMoveEvent.FailReason`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum MoveFail {
    /// `moved too quickly!`: the move covers more ground than the packet limit allows
    /// (`ServerGamePacketListenerImpl.handleMovePlayer`, 100 squared blocks a packet, 300 while
    /// gliding).
    TooQuickly,
    /// `moved wrongly!`: the blocks stopped the move short of where the client claims to be.
    Wrongly,
    /// The move would put the player's box into a block it did not already touch
    /// (`isEntityCollidingWithAnythingNew`): the client is sent back to where it was.
    ClippedIntoBlock,
}

/// How a declared attribute's modifier lines read on item tooltips: NeoForge's
/// `RangedAttribute`, `PercentageAttribute` and `BooleanAttribute`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
// exhaustive: NeoForge's three display kinds, and the tooltip matches them all
#[derive(horizon_mod_api_macros::Wire)]
pub enum AttributeDisplay {
    /// Added values as numbers, multiplied ones as percentages: vanilla's.
    #[default]
    Ranged,
    /// Added values as percentages too: `+0.05` reads `+5%`.
    Percentage,
    /// On or off: an added value above zero reads enabled, any other disabled.
    Boolean,
}

/// How a declared attribute's tooltip lines read beyond their colour (NeoForge's
/// `IAttributeExtension`). The default reads as vanilla's attributes do.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
// exhaustive: mods build it with `..Default::default()`, and the game reads every field
#[derive(horizon_mod_api_macros::Wire)]
pub struct AttributeTooltip {
    /// How its modifier amounts read.
    pub display: AttributeDisplay,
    /// The namespaced id of the attribute's base modifier (`getBaseId`): a modifier with this
    /// id reads as the green total of the player's base value and its amount, as
    /// `minecraft:base_attack_damage` does for attack damage. Without a player (recipe search)
    /// it reads as a plain line.
    pub base_modifier: Option<String>,
}
#[cfg(test)]
#[path = "entity_type_key_tests.rs"]
mod entity_type_key_tests;

/// Why a move-control wish was refused. The previous wish stays unchanged.
#[derive(Clone, Copy, Debug, PartialEq, Eq, horizon_mod_api_macros::Wire)]
#[non_exhaustive]
pub enum WantedPositionError {
    /// The host has no game backend (for example, a mod test double).
    Unavailable,
    /// A coordinate is NaN or infinite.
    NonFinitePosition,
    /// The speed is NaN or infinite. Finite negative speeds are accepted.
    NonFiniteSpeed,
}
impl NoBackend for WantedPositionError {
    fn no_backend() -> Self {
        Self::Unavailable
    }
}

/// One objective on the server's saved scoreboard. A new objective with the same name is a
/// different handle, even if a command removed and recreated it between two calls.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, horizon_mod_api_macros::Wire)]
#[wire(internal_field_layouts)]
// exhaustive: the game alone constructs this handle
pub struct ObjectiveRef {
    pub(crate) epoch: WorldEpoch,
    pub(crate) instance: u64,
}

/// A scoreboard team by name, as `team` and `add_team` return it. A handle resolves again on each call:
/// it reads as `None` or `false` once the team is removed, and for a handle of an earlier open.
#[derive(horizon_mod_api_macros::Wire)]
#[wire(internal_field_layouts)]
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
// exhaustive: its fields are private, so mods cannot build or destructure it
pub struct TeamRef {
    pub(crate) epoch: WorldEpoch,
    pub(crate) name: String,
}

/// The sixteen chat colours a team can take (`ChatFormatting` colours, `PlayerTeam.setColor`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, horizon_mod_api_macros::Wire)]
#[non_exhaustive]
pub enum TeamColor {
    /// `black`.
    Black,
    /// `dark_blue`.
    DarkBlue,
    /// `dark_green`.
    DarkGreen,
    /// `dark_aqua`.
    DarkAqua,
    /// `dark_red`.
    DarkRed,
    /// `dark_purple`.
    DarkPurple,
    /// `gold`.
    Gold,
    /// `gray`.
    Gray,
    /// `dark_gray`.
    DarkGray,
    /// `blue`.
    Blue,
    /// `green`.
    Green,
    /// `aqua`.
    Aqua,
    /// `red`.
    Red,
    /// `light_purple`.
    LightPurple,
    /// `yellow`.
    Yellow,
    /// `white`.
    White,
}

/// Who sees a team member's name tag (`Team.Visibility`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, horizon_mod_api_macros::Wire)]
#[non_exhaustive]
pub enum TeamNameTagVisibility {
    /// `always`.
    Always,
    /// `never`.
    Never,
    /// `hideForOtherTeams`.
    HideForOtherTeams,
    /// `hideForOwnTeam`.
    HideForOwnTeam,
}

/// A team's entity collision rule (`Team.CollisionRule`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, horizon_mod_api_macros::Wire)]
#[non_exhaustive]
pub enum TeamCollisionRule {
    /// `always`.
    Always,
    /// `never`.
    Never,
    /// `pushOtherTeams`.
    PushOtherTeams,
    /// `pushOwnTeam`.
    PushOwnTeam,
}

/// The colour a team has now, read with `TeamRef::color`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, horizon_mod_api_macros::Wire)]
#[non_exhaustive]
pub enum TeamColorSetting {
    /// The team has no colour.
    Uncolored,
    /// The team has this colour.
    Color(TeamColor),
}

/// Who or what a team holds: the scoreboard keeps a player by name and any other entity by UUID.
#[derive(Clone, Debug, PartialEq, Eq, Hash, horizon_mod_api_macros::Wire)]
#[non_exhaustive]
pub enum ScoreHolder {
    /// A player, by their name.
    Player(PlayerRef),
    /// An entity, by its UUID (a player's name for a player).
    Entity(EntityRef),
    /// A name as written: what `/team join <team> <name>` takes, an offline player's included.
    Name(String),
}

/// Why a team call was refused. Nothing changes then.
#[derive(Clone, Copy, Debug, PartialEq, Eq, horizon_mod_api_macros::Wire)]
#[non_exhaustive]
pub enum TeamError {
    /// The host has no game backend (for example, a mod test double).
    Unavailable,
    /// The team handle is stale: the team is gone, or the handle is of an earlier open.
    Stale,
    /// A team of that name exists.
    NameTaken,
    /// The holder is not a player or entity the scoreboard can key, or is not there.
    UnknownHolder,
}
impl NoBackend for TeamError {
    fn no_backend() -> Self {
        Self::Unavailable
    }
}
