//! `AbstractArrow.tick` for arrows, tipped and spectral arrows: the flight with
//! its water inertia and bubbles, the base tick's fluids (currents, splash),
//! bubble columns and water along the path, sticking in blocks, falling out
//! when the block goes, and despawning. The tick stops at an entity it hits:
//! the game hurts the entity (`projectile_hit`), then `finish_entity_hit`
//! spends the arrow or turns it back and ends the tick.
use crate::entity_rules::EntityRules;
use crate::{
    blocks::BlockFacts,
    collisions::{PowderSnowSubject, SceneCollisions},
    mobs::Who,
    motion::{FluidResources, WATER},
    projectiles::{Hit, Projectile, ProjectileKind},
    world::World,
};
use horizon_core::geometry::trig::atan2_degrees;
use horizon_core::nbt::Tag;
use horizon_core::{
    geometry::{Aabb, Direction, Vec3, VoxelShape, sweep_intersected_blocks},
    position::BlockPos,
    random::RandomSource,
};
use horizon_world::{
    block_collision::BlockCollisionRegistry,
    entity_fluid::{
        CurrentTarget, EntityFluidInteraction, FluidInteractionWorld, FluidMembership,
        FluidSections, FluidTagId,
    },
    entity_fluid_tick::{self, EntityFluidTickWorld},
    fluid::{FluidHeightWorld, FluidKind, FluidState},
    fluid_flow::FluidFlowWorld,
    registry::{BlockRegistry, BlockStateId},
    water_splash::{self, SplashParticle, WaterSplashWorld},
};
use std::{collections::HashSet, fmt};

/// `EntityType.ARROW` (and tipped/spectral arrows): 0.5 x 0.5, eyes at 0.13.
pub const WIDTH: f32 = 0.5;
pub const HEIGHT: f32 = 0.5;
const EYE_HEIGHT: f32 = 0.13;

/// `AbstractArrow.Pickup`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Pickup {
    #[default]
    Disallowed,
    Allowed,
    CreativeOnly,
}
impl Pickup {
    /// The saved `pickup` byte (`LEGACY_CODEC`: the ordinal, out of range is
    /// DISALLOWED).
    pub fn from_byte(b: i64) -> Self {
        match b {
            1 => Self::Allowed,
            2 => Self::CreativeOnly,
            _ => Self::Disallowed,
        }
    }
    pub fn byte(self) -> i8 {
        self as i8
    }
}
/// `DataComponents.INTANGIBLE_PROJECTILE`.
pub const INTANGIBLE: &str = "minecraft:intangible_projectile";
/// `ProjectileWeaponItem.useAmmo`'s drawn stack: one of the ammo, marked
/// intangible when no ammo was used (creative, Infinity, multishot extras).
pub fn drawn_ammo(ammo: &crate::items::ItemStack, intangible: bool) -> crate::items::ItemStack {
    drawn_ammo_with_count(ammo, 1, intangible)
}
/// `useAmmo`'s split stack: `projectile.split(amount)` (or the zero
/// amount's intangible `copyWithCount(1)`), so the drawn projectile
/// carries the amount `ammo_use` settled on, not always one.
pub fn drawn_ammo_with_count(
    ammo: &crate::items::ItemStack,
    count: u32,
    intangible: bool,
) -> crate::items::ItemStack {
    let mut drawn = crate::items::ItemStack {
        count,
        ..ammo.clone()
    };
    if intangible {
        drawn.data_mut().set_other(
            INTANGIBLE,
            Some(horizon_core::nbt::Tag::Compound(Default::default())),
        );
    }
    drawn
}
/// What `AbstractArrow.playerTouch` does for a player touching the arrow.
#[derive(Clone, Debug, PartialEq)]
pub enum Touch {
    /// Not stuck yet, still shaking, or not the player's to take.
    Ignore,
    /// ALLOWED: taken if the inventory takes this stack whole.
    Give(crate::items::ItemStack),
    /// CREATIVE_ONLY in creative: taken without an item.
    Take,
}
/// What an arrow's tick asks the game to play or show.
#[derive(Clone, Debug, PartialEq)]
pub enum ArrowEvent {
    /// `level().addParticle` (the client's copy of the arrow adds them).
    Particle {
        kind: ArrowParticle,
        position: Vec3,
        velocity: Vec3,
    },
    /// `Level.broadcastEntityEvent(arrow, 0)`: a tipped arrow stuck for 600
    /// ticks. The clients burst its particles (`Arrow.handleEntityEvent`);
    /// the arrow itself is a plain one from now on.
    PotionPuff {
        id: u32,
        color: u32,
    },
    Sound {
        sound: ArrowSound,
        volume: f32,
        pitch: f32,
    },
    /// `Entity.sendBubbleColumnParticles` at this block: two SPLASH (speed 1)
    /// and two BUBBLE (spread 0, 0.01, 0, speed 0.2) particles at the top,
    /// placed by the level random (drawn by the consumer, nothing else draws
    /// it during an arrow's tick).
    BubbleColumnParticles {
        pos: BlockPos,
    },
    /// The block hit reacts (before the arrow sticks).
    Block {
        pos: BlockPos,
        reaction: BlockReaction,
        /// The arrow's owner (`Projectile.getOwner`), who owns a TNT it primes.
        owner: Option<Who>,
        /// On a server, the guest (by connection) a `Who::Player` owner means:
        /// the side that applies the reaction asks their `mayInteract`.
        guest: Option<u32>,
        /// The arrow's owner reference, which finds a player anywhere on the server.
        owner_uuid: Option<[i32; 4]>,
    },
    /// `AbstractArrow.hitBlockEnchantmentEffects`: the block the arrow stuck
    /// in, where it struck that block (clamped into it by the consumer, as
    /// `BlockPos.clampLocationWithin` does), and the weapon it was shot
    /// from, for the weapon's `minecraft:hit_block` enchantment effects.
    /// Server only: a client's arrows never run them.
    HitBlock {
        pos: BlockPos,
        location: Vec3,
        /// `AbstractArrow.getWeaponStack`: the bow or crossbow the arrow was
        /// shot from, or a trident's own stack.
        weapon: crate::items::ItemStack,
        /// The projectile's entity type id.
        projectile: &'static str,
        /// The arrow's owner (`Projectile.getOwner`).
        owner: Option<Who>,
        /// On a server, the guest (by connection) a `Who::Player` owner means.
        guest: Option<u32>,
    },
    /// The SPLASH and PROJECTILE_SHOOT game events.
    SplashEvent,
    ShootEvent,
    /// `spawnAtLocation(pickupItem, 0.1)`: a turned-back arrow too slow to fly
    /// on drops what picking it up gives.
    Drop,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArrowParticle {
    Bubble,
    Crit,
    Splash,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArrowSound {
    /// `entity.generic.splash` (an arrow's splash and high-speed splash).
    Splash,
    /// The arrow's `soundEvent` (`entity.arrow.hit`), for blocks and entities.
    HitGround,
    /// An arrow shot from a crossbow: `item.crossbow.hit`.
    CrossbowHit,
    /// `entity.generic.extinguish_fire`.
    Extinguish,
    /// A thrown trident's `getDefaultHitGroundSoundEvent` (`item.trident.hit_ground`).
    TridentHitGround,
    /// `ThrownTrident.onHitEntity`'s `item.trident.hit`.
    TridentHit,
}
/// What a burning arrow does to the block it hits (`onProjectileHit`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockReaction {
    /// `TntBlock.prime` (primed TNT, its sound and PRIME_FUSE), then
    /// `removeBlock(pos, false)`.
    PrimeTnt,
    /// `setBlock(pos, lit=true, 11)`: a campfire.
    Light(BlockStateId),
    /// The same for a candle, which asks no `Projectile.mayInteract`.
    LightCandle(BlockStateId),
    /// `runBefore(EXTINGUISH)` of the powder snow or cauldron that puts the projectile out:
    /// the snow melts, the cauldron loses a level.
    PutOut,
}
/// `onProjectileHit` of the blocks a burning projectile lights, before `Projectile.mayInteract`.
pub fn burning_reaction(
    registry: &BlockRegistry,
    facts: &BlockFacts,
    state: BlockStateId,
) -> Option<BlockReaction> {
    let block = registry.state(state)?;
    let flag = |key: &str| block.properties.get(key).is_some_and(|v| &**v == "true");
    let lit = || {
        let mut definition = block.clone();
        definition.properties.insert("lit".into(), "true".into());
        registry.id(&definition)
    };
    // CandleBlock.canBeLit and the campfire's: candle cakes have no `waterlogged`.
    let unlit = !flag("lit") && !flag("waterlogged");
    match block.name.as_str() {
        "minecraft:tnt" => Some(BlockReaction::PrimeTnt),
        "minecraft:campfire" | "minecraft:soul_campfire" if unlit => {
            lit().map(BlockReaction::Light)
        }
        _ if unlit && facts.get(state).has_class("AbstractCandleBlock") => {
            lit().map(BlockReaction::LightCandle)
        }
        _ => None,
    }
}
/// The arrow part of `AbstractArrow` and its `Entity` state.
#[derive(Clone)]
pub struct ArrowState {
    pub in_ground: bool,
    pub canceled_impact_inside: bool,
    pub in_ground_time: i32,
    /// Ticks stuck (`life`): gone at 1200.
    pub life: i32,
    pub shake: i32,
    /// The block it stuck in (`lastState`).
    pub last_state: Option<BlockStateId>,
    pub pickup: Pickup,
    /// Its entity type is `SpectralArrow` (the type is its own, not the pickup item's).
    pub spectral: bool,
    /// `SpectralArrow` saved duration; its constructor default is 200.
    pub spectral_duration: i32,
    /// `pickupItemStack`: what picking the arrow up gives.
    pub pickup_item: crate::items::ItemStack,
    /// `AbstractArrow.firedFromWeapon`: the crossbow or bow it was shot from.
    pub fired_from_weapon: Option<crate::items::ItemStack>,
    /// `AbstractArrow.soundEvent` is `item.crossbow.hit` (`CrossbowItem.createProjectile`)
    /// until the first block hit sets it back to `entity.arrow.hit`.
    pub crossbow_hit_sound: bool,
    pub no_physics: bool,
    /// `Arrow.ID_EFFECT_COLOR` as a client has it from its server (-1: none).
    pub effect_color: i32,
    /// `AbstractArrow.getPierceLevel`.
    pub pierce: u8,
    /// `piercingIgnoreEntityIds`: the entities a piercing arrow has gone
    /// through (cleared when it sticks in a block).
    pub pierced: Vec<Who>,
    /// `piercedAndKilledEntities`: what a piercing arrow has killed so far, as
    /// `KILLED_BY_ARROW` sees it. Made on its first piercing hit, emptied (not
    /// dropped) when it sticks in a block.
    pub pierced_and_killed: Option<Vec<crate::advancements::EntityView>>,
    /// `Entity.remainingFireTicks`.
    pub fire_ticks: i32,
    /// The server's shared fire flag, independent of the client-local fire timer.
    pub synced_fire: bool,
    pub fall_distance: f64,
    pub fluids: EntityFluidInteraction,
    pub was_touching_water: bool,
    pub was_eye_in_water: bool,
    pub first_tick: bool,
    pub has_been_shot: bool,
    /// `ThrownTrident.dealtDamage`: it has hit an entity (or sat in a block
    /// for over 4 ticks) and hits no more.
    pub dealt_damage: bool,
    pub removed: bool,
    pub events: Vec<ArrowEvent>,
    /// The speed (`deltaMovement.length()`) it hit a block at, before it stuck.
    pub hit_speed: f64,
    /// This tick's block hit: what `AbstractArrow.onHitBlock` changed after
    /// `super.onHitBlock` (`BlockState.onProjectileHit`) saw the arrow.
    pub before_block_hit: Option<Box<BeforeBlockHit>>,
    /// Spawn position when this fresh arrow joined the level before its first tick.
    pub spawn_pos: Option<Vec3>,
    /// Spawn velocity when this fresh arrow joined the level before its first tick.
    pub spawn_velocity: Option<Vec3>,
    /// Spawn rotation (pitch, yaw) when this fresh arrow joined the level before its first tick.
    pub spawn_rot: Option<(f32, f32)>,
}
/// An arrow as `BlockState.onProjectileHit` sees it: still at the point it
/// hit, with its flight's motion, crit, pierce level and sound, not yet in
/// the ground ([`ArrowState::before_block_hit`]). Nor has the rest of the
/// tick run: `Projectile.tick`'s `hasBeenShot` and `Entity.baseTick`'s fire
/// countdown and lava fall damping come after `stepMoveAndHit` in vanilla,
/// after the hit here too, but before the game reads the target block.
#[derive(Clone, Debug, PartialEq)]
pub struct BeforeBlockHit {
    position: Vec3,
    velocity: Vec3,
    critical: bool,
    in_ground: bool,
    shake: i32,
    crossbow_hit_sound: bool,
    pierce: u8,
    has_been_shot: bool,
    fire_ticks: i32,
    fall_distance: f64,
}
/// The arrow `p` as its block hit this tick found it, before
/// `AbstractArrow.onHitBlock` stuck it: what a target block's `target_hit`
/// reads. Any other projectile, or an arrow that hit no block, as it is.
pub fn before_block_hit(p: &Projectile) -> std::borrow::Cow<'_, Projectile> {
    let Some(b) = p.arrow.as_ref().and_then(|a| a.before_block_hit.as_deref()) else {
        return std::borrow::Cow::Borrowed(p);
    };
    let mut struck = p.clone();
    struck.position = b.position;
    struck.velocity = b.velocity;
    struck.set_critical(b.critical);
    if let Some(a) = struck.arrow.as_mut() {
        a.in_ground = b.in_ground;
        a.shake = b.shake;
        a.crossbow_hit_sound = b.crossbow_hit_sound;
        a.pierce = b.pierce;
        a.has_been_shot = b.has_been_shot;
        a.fire_ticks = b.fire_ticks;
        a.fall_distance = b.fall_distance;
        a.before_block_hit = None;
    }
    std::borrow::Cow::Owned(struck)
}
impl fmt::Debug for ArrowState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ArrowState")
            .field("in_ground", &self.in_ground)
            .field("life", &self.life)
            .field("fire_ticks", &self.fire_ticks)
            .field("synced_fire", &self.synced_fire)
            .finish_non_exhaustive()
    }
}
impl PartialEq for ArrowState {
    fn eq(&self, other: &Self) -> bool {
        self.in_ground == other.in_ground
            && self.life == other.life
            && self.last_state == other.last_state
            && self.fire_ticks == other.fire_ticks
            && self.synced_fire == other.synced_fire
    }
}
impl Default for ArrowState {
    fn default() -> Self {
        Self::new()
    }
}
const ARROW_HIT: &str = "minecraft:entity.arrow.hit";
const CROSSBOW_HIT: &str = "minecraft:item.crossbow.hit";

impl ArrowState {
    /// `AbstractArrow.addAdditionalSaveData`'s `SoundEvent`: the crossbow's
    /// until the first block hit, else the loaded one (a trident's own) or
    /// `entity.arrow.hit`.
    pub fn saved_sound_event(&self, loaded: Option<&Tag>) -> Tag {
        let loaded = match loaded {
            Some(Tag::String(s)) => s.to_string_lossy(),
            _ => ARROW_HIT.into(),
        };
        let sound = match (self.crossbow_hit_sound, loaded.as_ref()) {
            (true, _) => CROSSBOW_HIT,
            (false, CROSSBOW_HIT) => ARROW_HIT,
            (false, other) => other,
        };
        Tag::String(sound.into())
    }
    /// `AbstractArrow.readAdditionalSaveData`'s `weapon` and `SoundEvent`.
    pub fn load_weapon_and_sound(
        &mut self,
        tag: &Tag,
        item: impl FnOnce(&Tag) -> Option<crate::items::ItemStack>,
    ) {
        self.fired_from_weapon = tag.get("weapon").and_then(item);
        let saved = tag.get("SoundEvent");
        self.crossbow_hit_sound =
            matches!(saved, Some(Tag::String(s)) if s.to_string_lossy() == CROSSBOW_HIT);
    }
    pub fn new() -> Self {
        Self {
            in_ground: false,
            canceled_impact_inside: false,
            in_ground_time: 0,
            life: 0,
            shake: 0,
            last_state: None,
            pickup: Pickup::Disallowed,
            spectral: false,
            spectral_duration: 200,
            pickup_item: crate::items::ItemStack::new("minecraft:arrow", 1),
            fired_from_weapon: None,
            crossbow_hit_sound: false,
            no_physics: false,
            effect_color: -1,
            pierce: 0,
            pierced: Vec::new(),
            pierced_and_killed: None,
            fire_ticks: 0,
            synced_fire: false,
            fall_distance: 0.0,
            fluids: EntityFluidInteraction::default(),
            was_touching_water: false,
            was_eye_in_water: false,
            first_tick: true,
            has_been_shot: false,
            dealt_damage: false,
            removed: false,
            events: Vec::new(),
            hit_speed: 0.0,
            before_block_hit: None,
            spawn_pos: None,
            spawn_velocity: None,
            spawn_rot: None,
        }
    }
    /// `Arrow.getColor` of the server's own arrow: the colour of the potion on
    /// its pickup item, None for a plain arrow (`PotionContents.EMPTY`).
    pub fn potion_color(&self) -> Option<u32> {
        (!crate::brewing::contents_empty(&self.pickup_item))
            .then(|| crate::brewing::contents_color(&self.pickup_item))
    }
    /// Its entity type is `SpectralArrow`: the type it loaded with, or the
    /// item it was fired as (a bow's spectral ammo).
    pub fn is_spectral_type(&self) -> bool {
        self.spectral || &*self.pickup_item.item == "minecraft:spectral_arrow"
    }
    /// `SpectralArrow.readAdditionalSaveData`: the glow `Duration` of the
    /// compound being loaded, 200 when it has none. `getIntOr` is
    /// `NumericTag.intValue`, so a float or double one floors.
    pub fn read_spectral_duration(&mut self, tag: &Tag) {
        self.spectral_duration = tag
            .get("Duration")
            .and_then(crate::nbt_path::int_value)
            .unwrap_or(200);
    }
    /// The `AbstractArrow` constructor's `pickupItemStack`: the drawn ammo
    /// (one item). Ammo drawn without being used up (`INTANGIBLE_PROJECTILE`)
    /// makes the arrow CREATIVE_ONLY; vanilla takes the component off the
    /// stack it was given, not its copy, so the item keeps it.
    pub fn set_item(&mut self, item: &crate::items::ItemStack) {
        self.pickup_item = item.clone();
        if item.data().and_then(|d| d.other(INTANGIBLE)).is_some() {
            self.pickup = Pickup::CreativeOnly;
        }
    }
    /// `AbstractArrow.setOwner`: a player's arrows may be picked up.
    pub fn set_owner(&mut self, owner: Option<Who>) {
        if owner == Some(Who::Player) && self.pickup == Pickup::Disallowed {
            self.pickup = Pickup::Allowed;
        }
    }
    /// `AbstractArrow.playerTouch` and `tryPickup` (`creative`:
    /// `Player.hasInfiniteMaterials`). Like vanilla it does not look at
    /// removal: players only touch arrows still in the world.
    pub fn player_touch(&self, creative: bool) -> Touch {
        if !(self.in_ground || self.no_physics) || self.shake > 0 {
            return Touch::Ignore;
        }
        match self.pickup {
            Pickup::Disallowed => Touch::Ignore,
            Pickup::Allowed => Touch::Give(self.pickup_item.clone()),
            Pickup::CreativeOnly if creative => Touch::Take,
            Pickup::CreativeOnly => Touch::Ignore,
        }
    }
    /// `Entity.isOnFire` (arrows are not fire immune).
    pub fn on_fire(&self) -> bool {
        self.fire_ticks > 0 || self.synced_fire
    }
    /// `Entity.clearFire`.
    pub fn clear_fire(&mut self) {
        self.fire_ticks = self.fire_ticks.min(0);
    }
    /// `Entity.igniteForTicks` (an arrow never freezes).
    pub fn ignite_for_ticks(&mut self, ticks: i32) {
        if self.fire_ticks < ticks {
            self.fire_ticks = ticks;
        }
    }
    /// `Entity.igniteForSeconds`: Flame's `projectile_spawned` ignite.
    pub fn ignite_for_seconds(&mut self, seconds: f32) {
        self.ignite_for_ticks((seconds * 20.0).floor() as i32);
    }
}
/// The blocks, fluids and weather an arrow flies through.
pub struct ArrowScene<'a> {
    pub world: &'a World,
    pub registry: &'a horizon_world::registry::BlockRegistry,
    pub facts: &'a BlockFacts,
    pub collision: &'a BlockCollisionRegistry,
    pub fluids: &'a FluidResources,
    /// The loop context of the side that ticks the arrow, for the movement hooks.
    pub loop_context: &'a horizon_world::native_load_context::LoopContext,
    /// `Level.isRainingAt`.
    pub raining: &'a dyn Fn(BlockPos) -> bool,
    /// The `mob_griefing` and `tnt_explodes` game rules.
    pub mob_griefing: bool,
    pub tnt_explodes: bool,
    /// The mod hooks a mob-owned arrow asks (`MobWorld::mob_hooks`).
    pub mob_hooks: Option<&'a dyn crate::mobs::MobHooks>,
    pub owners: &'a dyn OwnerLookup,
    /// `AbstractArrow.canHitEntity`'s `Player.canHarmPlayer` rule.
    pub can_harm_player: &'a dyn CanHarmPlayer,
    /// The world border's [minX, minZ, maxX, maxZ], which stops the arrow's
    /// ray (`clipIncludingBorder`); None: no border.
    pub border: Option<[f64; 4]>,
    /// Whether an arrow that moved here from the given place leaves the level
    /// through a portal on its way; None: the level has none.
    pub portals: Option<&'a dyn Fn(&Projectile, Vec3) -> bool>,
}
/// `EntityReference.getEntity` for an owner the arrow only knows by UUID.
pub trait OwnerLookup {
    /// A loaded entity other than a player has this UUID.
    fn non_player_entity(&self, uuid: [i32; 4]) -> bool;
    /// `Projectile.mayInteract` at `pos` of a player's shot; true for any other.
    fn player_shot_may_interact(&self, _shot: &Projectile, _pos: BlockPos) -> bool {
        true
    }
}
impl OwnerLookup for () {
    fn non_player_entity(&self, _: [i32; 4]) -> bool {
        false
    }
}
/// `AbstractArrow.canHitEntity`'s `Player.canHarmPlayer`: whether an arrow
/// whose owner and target are both players may strike `who`. Every other
/// owner/target pair is allowed. `()` allows everyone, as a world with no
/// teams does.
pub trait CanHarmPlayer {
    fn can_harm_player(&self, owner: Option<Who>, who: Who) -> bool;
}
impl CanHarmPlayer for () {
    fn can_harm_player(&self, _: Option<Who>, _: Who) -> bool {
        true
    }
}
impl ArrowScene<'_> {
    pub fn block(&self, p: BlockPos) -> BlockStateId {
        self.world.block(p.x, p.y, p.z)
    }
    fn is_air(&self, state: BlockStateId) -> bool {
        self.facts.is_air(state)
    }
    /// The check that opens `AbstractArrow.tick`: `at` lies inside one of the
    /// collision boxes of the block it is in.
    pub fn inside_collision(&self, at: Vec3) -> bool {
        let p = BlockPos::containing(at);
        let state = self.block(p);
        let origin = Vec3::new(f64::from(p.x), f64::from(p.y), f64::from(p.z));
        !self.is_air(state)
            && self
                .collision_shape(state, p)
                .is_some_and(|s| s.boxes().iter().any(|b| b.move_by(origin).contains(at)))
    }
    /// `BlockState.getCollisionShape(level, pos)` (an empty collision context).
    fn collision_shape(&self, state: BlockStateId, p: BlockPos) -> Option<VoxelShape> {
        let mut scene = SceneCollisions {
            world: self.world,
            binding: self.collision,
            subject: None,
        };
        self.collision
            .collision_shape(&mut scene, state, [p.x, p.y, p.z])
            .ok()
    }
    /// [`Self::collision_shape`]'s boxes, copied out.
    fn collision_boxes(&self, state: BlockStateId, p: BlockPos) -> Vec<Aabb> {
        self.collision_shape(state, p)
            .map(|s| s.boxes().to_vec())
            .unwrap_or_default()
    }
    fn property(&self, state: BlockStateId, name: &str) -> Option<&str> {
        self.registry
            .state(state)?
            .properties
            .get(name)
            .map(String::as_str)
    }
    /// `ClipContext.Block.COLLIDER` with `Fluid.NONE`: the first block hit.
    fn clip(
        &self,
        from: Vec3,
        to: Vec3,
        ignored: Option<BlockPos>,
        fall_distance: f64,
    ) -> Option<(Vec3, BlockPos, [i32; 3])> {
        // CollisionContext.of(arrow): scaffolding is open from below, and powder
        // snow stops an arrow that fell far.
        let subject = Some(PowderSnowSubject::falling(fall_distance));
        let mut scene = SceneCollisions {
            world: self.world,
            binding: self.collision,
            subject,
        };
        let context = SceneCollisions::subject_context(subject, from.y);
        let hit = horizon_core::geometry::traverse_blocks(from, to, 1024, |p: BlockPos| {
            if Some(p) == ignored {
                return None;
            }
            let state = self.block(p);
            if self.is_air(state) {
                return None;
            }
            let shape = self
                .collision
                .collision_shape_with_context(&mut scene, state, p, &context)
                .ok()?;
            shape.clip(from, to, p)
        });
        let hit = hit.ok().flatten()?;
        Some((hit.location, hit.block, hit.direction.normal()))
    }
    /// The arrow's clip with the world border (`CollisionGetter.clipIncludingBorder`
    /// over [`Self::clip`]): the block hit, or the stop on the border, and
    /// whether it is the border's (`BlockHitResult.isWorldBorderHit`).
    fn clip_including_border(
        &self,
        from: Vec3,
        to: Vec3,
        ignored: Option<BlockPos>,
        fall_distance: f64,
    ) -> (Option<(Vec3, BlockPos, [i32; 3])>, bool) {
        let hit = self.clip(from, to, ignored, fall_distance);
        let end = hit.map_or(to, |h| h.0);
        match self
            .border
            .and_then(|bounds| crate::projectiles::border_stop(from, end, bounds))
        {
            Some(stop) => (Some((stop.at, stop.block, stop.face.normal())), true),
            None => (hit, false),
        }
    }
    /// `CollisionGetter.noCollision(null, box)` over blocks: no block within
    /// the box and the one-block ring around it (a fence or a wall reaches
    /// above its cell) has a collision box that meets `b`. The answer does not
    /// depend on the order the blocks are asked in, so the blocks the box
    /// itself reaches go first: a stuck arrow or trident asks this every tick
    /// (`shouldFall`), and the block it is stuck in, which answers it, is one
    /// of those few instead of the last of the 27.
    pub fn no_block_collision(&self, b: Aabb) -> bool {
        let (lo, hi) = (b.min_position(), b.max_position());
        let inner = [lo.x, lo.y, lo.z].map(|v| v.floor() as i32);
        let inner_hi = [hi.x, hi.y, hi.z].map(|v| v.floor() as i32);
        let meets = |x: i32, y: i32, z: i32| {
            let p = BlockPos::new(x, y, z);
            let state = self.block(p);
            if self.is_air(state) {
                return false;
            }
            let origin = Vec3::new(f64::from(x), f64::from(y), f64::from(z));
            self.collision_shape(state, p)
                .is_some_and(|s| s.boxes().iter().any(|c| c.move_by(origin).intersects(b)))
        };
        let within = |v: i32, axis: usize| (inner[axis]..=inner_hi[axis]).contains(&v);
        for x in inner[0]..=inner_hi[0] {
            for y in inner[1]..=inner_hi[1] {
                for z in inner[2]..=inner_hi[2] {
                    if meets(x, y, z) {
                        return false;
                    }
                }
            }
        }
        for x in (inner[0] - 1)..=(inner_hi[0] + 1) {
            for y in (inner[1] - 1)..=(inner_hi[1] + 1) {
                for z in (inner[2] - 1)..=(inner_hi[2] + 1) {
                    if within(x, 0) && within(y, 1) && within(z, 2) {
                        continue;
                    }
                    if meets(x, y, z) {
                        return false;
                    }
                }
            }
        }
        true
    }
}
/// `AbstractArrow.tick`'s block phase for a thrown trident: the zero-width
/// `level().clip(new ClipContext(position(), position().add(movement),
/// ClipContext.Block.COLLIDER, ClipContext.Fluid.NONE, this))`, then
/// `AbstractArrow.onHitBlock`'s `position().subtract(signum * 0.05)`. Returns
/// the position to stop at (pull-back included), the block that was hit and
/// the normal of the face it was hit on.
pub fn clip_block_stop(
    world: &World,
    facts: &BlockFacts,
    collision: &BlockCollisionRegistry,
    from: Vec3,
    movement: Vec3,
) -> Option<(Vec3, BlockPos, [i32; 3])> {
    let (location, block, normal) = clip_block_hit(world, facts, collision, from, movement, 0.0)?;
    Some((back_off(location, movement), block, normal))
}
/// The clip of `clip_block_stop` before the back-off: the hit location (what a
/// `BlockHitResult` carries), the block and the normal of the face, for a
/// projectile that has fallen `fall_distance`.
pub fn clip_block_hit(
    world: &World,
    facts: &BlockFacts,
    collision: &BlockCollisionRegistry,
    from: Vec3,
    movement: Vec3,
    fall_distance: f64,
) -> Option<(Vec3, BlockPos, [i32; 3])> {
    let to = Vec3::new(
        from.x + movement.x,
        from.y + movement.y,
        from.z + movement.z,
    );
    // CollisionContext.of(projectile): scaffolding is open from below, and powder
    // snow stops a projectile that fell far.
    let subject = Some(PowderSnowSubject::falling(fall_distance));
    let mut scene = SceneCollisions {
        world,
        binding: collision,
        subject,
    };
    let context = SceneCollisions::subject_context(subject, from.y);
    let hit = horizon_core::geometry::traverse_blocks(from, to, 1024, |p: BlockPos| {
        let state = world.block(p.x, p.y, p.z);
        if facts.is_air(state) {
            return None;
        }
        let shape = collision
            .collision_shape_with_context(&mut scene, state, p, &context)
            .ok()?;
        shape.clip(from, to, p)
    })
    .ok()
    .flatten()?;
    Some((hit.location, hit.block, hit.direction.normal()))
}
/// `AbstractArrow.onHitBlock`'s back-off: vanilla scales `(double) 0.05f` by
/// `Math.signum` per axis, whose value at zero is zero (not Rust's -1.0).
pub fn back_off(location: Vec3, movement: Vec3) -> Vec3 {
    fn signum(v: f64) -> f64 {
        if v > 0.0 {
            1.0
        } else if v < 0.0 {
            -1.0
        } else {
            0.0
        }
    }
    let offset = f64::from(0.05f32);
    Vec3::new(
        location.x - signum(movement.x) * offset,
        location.y - signum(movement.y) * offset,
        location.z - signum(movement.z) * offset,
    )
}
fn bounds(at: Vec3) -> Aabb {
    // EntityDimensions.makeBoundingBox: half the float width.
    let w = f64::from(WIDTH / 2.0);
    Aabb::new(
        Vec3::new(at.x - w, at.y, at.z - w),
        Vec3::new(at.x + w, at.y + f64::from(HEIGHT), at.z + w),
    )
}
/// The bounding box of an arrow, or a thrown trident, at `at`.
pub fn arrow_bounds(at: Vec3) -> Aabb {
    bounds(at)
}
/// `Projectile.lerpRotation`.
pub fn lerp_rotation(mut old: f32, new: f32) -> f32 {
    while new - old < -180.0 {
        old -= 360.0;
    }
    while new - old >= 180.0 {
        old += 360.0;
    }
    old + 0.2 * (new - old)
}
fn signum(v: f64) -> f64 {
    if v > 0.0 {
        1.0
    } else if v < 0.0 {
        -1.0
    } else {
        v
    }
}
/// Whether this arrow's next [`tick`] reads the boxes it is handed. A stuck arrow with physics (in the ground,
/// not a returning trident) ends its tick in the ground branch before any box is asked, also on the tick its
/// block goes and it starts to fall: a caller may hand it none and skip gathering them.
pub fn reads_targets(p: &Projectile) -> bool {
    p.arrow
        .as_ref()
        .is_none_or(|st| !(st.in_ground && !st.no_physics))
}
/// One arrow tick: whether to keep it and what it hit. An arrow that hit an
/// entity stops there and is not kept: the game hands it to
/// `finish_entity_hit` once it has hurt the entity. With no tree handed in
/// (`tick`), the owner's own box alone keeps it from having left them.
pub fn tick(p: &mut Projectile, scene: &ArrowScene, targets: &[(Who, Aabb)]) -> (bool, Hit) {
    horizon_threads::work::set_chunk(
        horizon_core::jmath::floor_i32(p.position.x) >> 4,
        horizon_core::jmath::floor_i32(p.position.z) >> 4,
    );
    horizon_threads::work::set_entity(horizon_threads::work::entity_id(p.entity_type()));
    let (who, boxes) = legacy_owner_tree(p, targets);
    tick_with(p, scene, targets, &who, &boxes, true, false)
}
/// `tick` with the owner's root-vehicle tree (`Projectile.checkLeftOwner`
/// sweeps every box in it; `canHitEntity` refuses all of it until the arrow
/// has left): `owner_who` skipped, `owner_boxes` swept.
pub fn tick_tree(
    p: &mut Projectile,
    scene: &ArrowScene,
    targets: &[(Who, Aabb)],
    owner_who: &[Who],
    owner_boxes: &[Aabb],
) -> (bool, Hit) {
    horizon_threads::work::set_chunk(
        horizon_core::jmath::floor_i32(p.position.x) >> 4,
        horizon_core::jmath::floor_i32(p.position.z) >> 4,
    );
    horizon_threads::work::set_entity(horizon_threads::work::entity_id(p.entity_type()));
    tick_with(p, scene, targets, owner_who, owner_boxes, true, false)
}
/// One arrow tick whose hit is canceled (`ProjectileImpactEvent`): the arrow
/// flies through its full movement: not stuck, nothing hurt, no hit.
pub fn tick_through(
    p: &mut Projectile,
    scene: &ArrowScene,
    targets: &[(Who, Aabb)],
) -> (bool, Hit) {
    let (who, boxes) = legacy_owner_tree(p, targets);
    tick_with(p, scene, targets, &who, &boxes, false, false)
}
/// `tick_through` with the owner's root-vehicle tree.
pub fn tick_through_tree(
    p: &mut Projectile,
    scene: &ArrowScene,
    targets: &[(Who, Aabb)],
    owner_who: &[Who],
    owner_boxes: &[Aabb],
) -> (bool, Hit) {
    tick_with(p, scene, targets, owner_who, owner_boxes, false, false)
}
/// The tree a caller with no vehicle graph can hand in: the collision owner
/// (the owner, or the vehicle it rode when shot) and its box among the
/// targets.
fn legacy_owner_tree(p: &Projectile, targets: &[(Who, Aabb)]) -> (Vec<Who>, Vec<Aabb>) {
    let mut who = Vec::new();
    if let Some(owner) = p.owner {
        who.push(owner);
    }
    let collision = p.collision_owner();
    if let Some(owner) = collision
        && !who.contains(&owner)
    {
        who.push(owner);
    }
    let boxes = targets
        .iter()
        .filter(|(w, _)| Some(*w) == collision)
        .map(|(_, b)| *b)
        .collect();
    (who, boxes)
}
/// Simulate a remote arrow without server-only despawn or block reactions.
/// Entity hits remain authoritative on the server.
pub fn tick_client(p: &mut Projectile, scene: &ArrowScene) -> (bool, Hit) {
    let out = tick_with(p, scene, &[], &[], &[], true, true);
    // `Entity.playSound` passes no player to `Level.playSound`, and
    // `ClientLevel.playSeededSound` plays only for its own player: the server's
    // sound packets carry the hit and splash. The sounds' draws still happened.
    if let Some(a) = p.arrow.as_mut() {
        a.events.retain(|e| !matches!(e, ArrowEvent::Sound { .. }));
    }
    out
}
fn tick_with(
    p: &mut Projectile,
    scene: &ArrowScene,
    targets: &[(Who, Aabb)],
    owner_who: &[Who],
    owner_boxes: &[Aabb],
    impact: bool,
    client: bool,
) -> (bool, Hit) {
    let Some(mut st) = p.arrow.take() else {
        return (false, Hit::None);
    };
    // Entity.setOldPosAndRot: the renderer interpolates from here, in flight
    // and stuck alike; ServerLevel.tickNonPassenger counts the tick.
    p.set_old_pos_and_rot();
    p.age += 1;
    st.before_block_hit = None;
    let hit = Ticker {
        p,
        st: &mut st,
        scene,
        client,
        owner_who,
        owner_boxes,
        left_level: false,
    }
    .tick(targets, impact);
    p.stuck = st.in_ground;
    let keep = !st.removed && !matches!(hit, Hit::Entity { .. });
    p.arrow = Some(st);
    (keep, hit)
}
/// What became of the entity an arrow hit (`AbstractArrow.onHitEntity`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntityHit {
    /// `hurtOrSimulate` succeeded: the arrow is spent, with its hit sound.
    Hurt,
    /// It failed (a raised shield, invulnerability): the arrow turns back.
    Refused,
    /// The entity turned it first (`Entity.deflection`: breezes).
    Deflected,
    /// The target teleported away from it (`EnderMan.hurtServer` returns true,
    /// `onHitEntity` returns before the hit sound and the discard): the arrow
    /// flies on and falls to the ground.
    Dodged,
}
/// `ProjectileDeflection.REVERSE` with power `0.2`: each axis of the movement
/// is multiplied by `-0.2 * 0.5` (`-0.1`), and the yaw turns `170 + nextFloat * 20`
/// degrees. No hit sound. One left almost still (`lengthSqr < 1e-7`) drops its
/// pickup when that is ALLOWED, then is discarded.
pub fn deflect_reverse(
    velocity: &mut Vec3,
    yaw: &mut f32,
    st: &mut ArrowState,
    random: &mut impl RandomSource,
) {
    let power = 0.2;
    let rotation = 170.0 + random.next_float() * 20.0;
    let v = *velocity;
    let k = -power * 0.5;
    *velocity = Vec3::new(v.x * k, v.y * k, v.z * k);
    *yaw += rotation;
    if velocity.length_squared() < 1.0e-7 {
        if st.pickup == Pickup::Allowed {
            st.events.push(ArrowEvent::Drop);
        }
        st.removed = true;
    }
}
/// The rest of the tick of an arrow that hit an entity: whether to keep it.
pub fn finish_entity_hit(p: &mut Projectile, scene: &ArrowScene, outcome: EntityHit) -> bool {
    let Some(mut st) = p.arrow.take() else {
        return false;
    };
    let trident = matches!(p.kind, ProjectileKind::Trident { .. });
    let mut ticker = Ticker {
        p,
        st: &mut st,
        scene,
        client: false,
        owner_who: &[],
        owner_boxes: &[],
        left_level: false,
    };
    match outcome {
        EntityHit::Hurt | EntityHit::Refused if trident => ticker.trident_bounce(),
        EntityHit::Hurt => {
            ticker.hit_sound();
            // A piercing arrow flies on (`getPierceLevel() <= 0` discards).
            if (ticker.st.pierce as i8) <= 0 {
                ticker.st.removed = true;
            }
        }
        EntityHit::Refused => ticker.turn_back(),
        EntityHit::Dodged => {}
        EntityHit::Deflected => {
            // The deflection comes before `onHitEntity` adds the entity to
            // `piercingIgnoreEntityIds`.
            if (ticker.st.pierce as i8) > 0 {
                ticker.st.pierced.pop();
            }
        }
    }
    ticker.finish();
    p.stuck = st.in_ground;
    let keep = !st.removed;
    p.arrow = Some(st);
    keep
}
struct Ticker<'p, 's, 'a> {
    p: &'p mut Projectile,
    st: &'s mut ArrowState,
    scene: &'s ArrowScene<'a>,
    client: bool,
    /// The owner's root-vehicle tree: refused as a hit until `left_owner`,
    /// and its boxes swept for `checkLeftOwner`.
    owner_who: &'s [Who],
    owner_boxes: &'s [Aabb],
    /// It went through a portal this tick: the rest of its tick is the other level's.
    left_level: bool,
}
impl Ticker<'_, '_, '_> {
    fn position(&self) -> Vec3 {
        self.p.position
    }
    fn block_position(&self) -> BlockPos {
        BlockPos::containing(self.p.position)
    }
    /// `Entity.isInRain`: at the block position or the top of the box.
    fn in_rain(&self) -> bool {
        self.scene.in_rain(self.p.position)
    }
    /// Whether this is a `ThrownTrident` (`AbstractArrow` with its own water
    /// inertia, sounds and hit).
    fn trident(&self) -> bool {
        matches!(self.p.kind, ProjectileKind::Trident { .. })
    }
    fn tick(&mut self, targets: &[(Who, Aabb)], impact: bool) -> Hit {
        // ThrownTrident.tick.
        if self.trident() && self.st.in_ground_time > 4 {
            self.st.dealt_damage = true;
        }
        let physics = !self.st.no_physics;
        let movement = self.p.velocity;
        let block_pos = self.block_position();
        let state = self.scene.block(block_pos);
        if !self.scene.is_air(state) && physics {
            let inside = self.scene.inside_collision(self.position());
            if inside && !self.st.canceled_impact_inside {
                self.p.velocity = Vec3::ZERO;
                // `setInGround(true)`: `onSyncedDataUpdated` starts the shake.
                if !self.st.in_ground && !self.st.first_tick && self.st.shake <= 0 {
                    self.st.shake = 7;
                }
                self.st.in_ground = true;
            }
            self.st.canceled_impact_inside &= inside;
        } else {
            self.st.canceled_impact_inside = false;
        }
        if self.st.shake > 0 {
            self.st.shake -= 1;
        }
        if self.st.was_touching_water || self.in_rain() {
            self.st.clear_fire();
        }
        if self.st.in_ground && physics {
            if !self.client {
                if self.st.last_state != Some(state) && self.should_fall() {
                    self.start_falling();
                } else {
                    // AbstractArrow.tickDespawn.
                    self.st.life += 1;
                    if self.st.life >= 1200 {
                        self.st.removed = true;
                    }
                }
            }
            self.st.in_ground_time += 1;
            if !self.st.removed {
                let at = self.position();
                let _ = self.apply_effects_from_blocks(at, at);
            }
            if !self.client {
                // `AbstractArrow.tick`'s stuck branch sets the shared fire
                // flag from the remaining ticks (no base tick, no countdown).
                self.st.synced_fire = self.st.fire_ticks > 0 || self.p.has_visual_fire;
            }
            // Arrow.tick on the server: a tipped arrow stuck for 600 ticks sends
            // entity event 0 (the clients' burst of particles in its colour,
            // `handleEntityEvent`) and turns into a plain arrow. The flight
            // and ground particles are the clients' own (`Level.isClientSide`).
            if !self.client
                && self.st.in_ground_time >= 600
                && let Some(color) = self.st.potion_color()
            {
                self.st.events.push(ArrowEvent::PotionPuff {
                    id: self.p.id,
                    color,
                });
                self.st.pickup_item = crate::items::ItemStack::new("minecraft:arrow", 1);
                if let ProjectileKind::Arrow { effect, .. } = &mut self.p.kind {
                    *effect = None;
                }
            }
            return Hit::None;
        }
        self.st.in_ground_time = 0;
        let original = self.position();
        if self.st.was_touching_water {
            // getWaterInertia (0.99 for a trident), then the bubbles behind it.
            let inertia = if self.trident() { 0.99f32 } else { 0.6f32 };
            self.p.velocity = self.p.velocity.scale(f64::from(inertia));
            let v = self.p.velocity;
            for _ in 0..4 {
                self.st.events.push(ArrowEvent::Particle {
                    kind: ArrowParticle::Bubble,
                    position: Vec3::new(
                        original.x - v.x * 0.25,
                        original.y - v.y * 0.25,
                        original.z - v.z * 0.25,
                    ),
                    velocity: v,
                });
            }
        }
        if self.p.critical() {
            for i in 0..4 {
                let f = f64::from(i) / 4.0;
                self.st.events.push(ArrowEvent::Particle {
                    kind: ArrowParticle::Crit,
                    position: Vec3::new(
                        original.x + movement.x * f,
                        original.y + movement.y * f,
                        original.z + movement.z * f,
                    ),
                    velocity: Vec3::new(-movement.x, -movement.y + 0.2, -movement.z),
                });
            }
        }
        // Convert the Mth.atan2 result to degrees with one folded float constant.
        let y_rot = if physics {
            atan2_degrees(movement.x, movement.z)
        } else {
            atan2_degrees(-movement.x, -movement.z)
        };
        let x_rot = atan2_degrees(movement.y, movement.horizontal_distance());
        self.p.pitch = lerp_rotation(self.p.pitch, x_rot);
        self.p.yaw = lerp_rotation(self.p.yaw, y_rot);
        self.check_left_owner();
        let mut hit = Hit::None;
        let end = Vec3::new(
            original.x + movement.x,
            original.y + movement.y,
            original.z + movement.z,
        );
        if physics && impact {
            hit = self.step_move_and_hit(original, end, targets, impact);
            if self.left_level || matches!(hit, Hit::Entity { .. }) {
                return hit;
            }
        } else {
            self.p.position = end;
            let _ = self.apply_effects_from_blocks(original, end);
            if physics {
                self.st.canceled_impact_inside = true;
            }
        }
        self.finish();
        hit
    }
    /// The end of a tick in flight: drag and gravity, then `Projectile.tick`
    /// and `Entity.baseTick`'s fluid and fire phases.
    fn finish(&mut self) {
        let physics = !self.st.no_physics;
        if !self.st.was_touching_water {
            self.p.velocity = self.p.velocity.scale(f64::from(0.99f32));
        }
        if physics && !self.st.in_ground {
            // Entity.applyGravity: AbstractArrow.getDefaultGravity, none with NoGravity.
            let gravity = self.p.get_gravity();
            if !self.trident()
                && let Some(delta) = crate::entity_rules::gravity_override(
                    self.scene.loop_context,
                    self.p.id,
                    || {
                        // While ticking, the arrow state is here, outside the projectile.
                        if self.st.is_spectral_type() {
                            "minecraft:spectral_arrow"
                        } else {
                            self.p.entity_type()
                        }
                    },
                    self.p.position,
                    gravity,
                )
            {
                self.p.velocity = self.p.velocity.add_vector(delta);
            } else {
                self.add_velocity(-gravity);
            }
        }
        // Projectile.tick, then Entity.baseTick's fluid and fire phases.
        if !self.st.has_been_shot {
            if !self.client {
                self.st.events.push(ArrowEvent::ShootEvent);
            }
            self.st.has_been_shot = true;
        }
        let mut fluids = std::mem::take(&mut self.st.fluids);
        let _ = entity_fluid_tick::update(&mut fluids, self, 1_000_000);
        self.st.was_touching_water = fluids.is_in_fluid(&Tags, WATER);
        // `Entity.isUnderWater` reads the trackers this update just filled.
        self.st.was_eye_in_water = fluids.is_eye_in_fluid(&Tags, WATER);
        self.st.fluids = fluids;
        if self.client {
            self.st.clear_fire();
        } else {
            // `Entity.baseTick`'s fire step: the countdown, then the shared
            // flag (`setSharedFlagOnFire` also reads a visual fire).
            if self.st.fire_ticks > 0 {
                self.st.fire_ticks -= 1;
            }
            self.st.synced_fire = self.st.fire_ticks > 0 || self.p.has_visual_fire;
        }
        if self.position().y < self.scene.world.below_world_y() {
            self.st.removed = true;
        }
        self.st.first_tick = false;
    }
    /// `getDeltaMovement().add(0, y, 0)`: the zeros added to x and z also
    /// turn a negative zero positive.
    fn add_velocity(&mut self, y: f64) {
        let v = self.p.velocity;
        self.p.velocity = Vec3::new(v.x + 0.0, v.y + y, v.z + 0.0);
    }
    /// `Projectile.checkLeftOwner`
    /// (`isOutsideOwnerCollisionRange`): out of the owner's root-vehicle
    /// tree once the arrow's box, swept by its motion and grown by 1, touches
    /// none of its boxes; true at once with no owner (an empty tree).
    fn check_left_owner(&mut self) {
        if self.p.left_owner {
            return;
        }
        let swept = bounds(self.p.position)
            .expand_towards(self.p.velocity)
            .inflate(Vec3::new(1.0, 1.0, 1.0));
        self.p.left_owner = !self.owner_boxes.iter().any(|b| swept.intersects(*b));
    }
    /// `AbstractArrow.shouldFall`.
    fn should_fall(&self) -> bool {
        let at = self.position();
        self.st.in_ground
            && self
                .scene
                .no_block_collision(Aabb::new(at, at).inflate(Vec3::new(0.06, 0.06, 0.06)))
    }
    /// `AbstractArrow.startFalling`.
    fn start_falling(&mut self) {
        self.st.in_ground = false;
        let v = self.p.velocity;
        let x = f64::from(self.p.entity_random().next_float() * 0.2);
        let y = f64::from(self.p.entity_random().next_float() * 0.2);
        let z = f64::from(self.p.entity_random().next_float() * 0.2);
        self.p.velocity = Vec3::new(v.x * x, v.y * y, v.z * z);
        self.st.life = 0;
    }
    /// `AbstractArrow.stepMoveAndHit`: the nearest entity on the way, else the
    /// block. A piercing arrow that hits an entity here goes on from it next
    /// tick (`finish_entity_hit`); vanilla's loop goes on within the same tick.
    fn step_move_and_hit(
        &mut self,
        from: Vec3,
        to: Vec3,
        targets: &[(Who, Aabb)],
        impact: bool,
    ) -> Hit {
        let ignored = self
            .st
            .canceled_impact_inside
            .then(|| self.block_position());
        let (block, border_hit) =
            self.scene
                .clip_including_border(from, to, ignored, self.st.fall_distance);
        let end = block.map_or(to, |b| b.0);
        // findHitEntities: ProjectileUtil.computeMargin and the search box.
        let margin = f64::from(((self.p.age as i32 - 2) as f32 / 20.0).clamp(0.0, 0.3));
        let area = bounds(from)
            .expand_towards(self.p.velocity)
            .inflate(Vec3::new(1.0, 1.0, 1.0));
        let mut best: Option<(Who, Vec3, f64)> = None;
        // ThrownTrident.findHitEntity: none once it has dealt damage.
        let targets = if self.st.dealt_damage { &[] } else { targets };
        let scene = self.scene;
        for (who, b) in targets {
            if !b.intersects(area)
                || (!self.p.left_owner && self.owner_who.contains(who))
                || !self.p.can_hit_entity(*who, |owner, target| {
                    scene.can_harm_player.can_harm_player(owner, target)
                })
            {
                continue;
            }
            // canHitEntity: not an entity a piercing arrow has gone through.
            if self.st.pierced.contains(who) {
                continue;
            }
            if let Some(at) = self.entity_hit(b, from, end, margin) {
                // Sorted by the distance to the entity's position (the
                // stable sort keeps the first of equals).
                let c = b.center();
                let d = from.distance_squared(Vec3::new(c.x, b.min_position().y, c.z));
                if best.is_none_or(|bb| d < bb.2) {
                    best = Some((*who, at, d));
                }
            }
        }
        let next = best.map_or(end, |b| b.1);
        self.p.position = next;
        let put_out_by = self.apply_effects_from_blocks(from, next);
        // The portal it met comes before what it hit, and before this tick's drag and gravity.
        self.left_level =
            !self.st.removed && scene.portals.is_some_and(|leaves| leaves(self.p, from));
        if self.left_level {
            return Hit::None;
        }
        if let Some((who, at, _)) = best {
            // A canceled impact ends the search, the arrow where it would have hit.
            if !impact {
                return Hit::None;
            }
            // AbstractArrow.onHitEntity: past pierce level + 1 entities the
            // arrow is discarded before it hurts the next one.
            if (self.st.pierce as i8) > 0 {
                self.st.pierced_and_killed.get_or_insert_default();
                if self.st.pierced.len() > usize::from(self.st.pierce) {
                    self.st.removed = true;
                    return Hit::None;
                }
                self.st.pierced.push(who);
            }
            return Hit::Entity { who, at };
        }
        let Some((at, pos, face)) = block else {
            return Hit::None;
        };
        if self.st.removed {
            return Hit::None;
        }
        if border_hit {
            self.border_bounce();
            return Hit::None;
        }
        let state = self.scene.block(pos);
        // `hitTargetOrDeflectSelf` finds no block where the fire melted the snow.
        if self.scene.is_air(state) || put_out_by.contains(&pos) && self.melts(pos) {
            return Hit::None;
        }
        if !impact {
            return Hit::None;
        }
        self.on_hit_block(pos, state, at);
        Hit::Block {
            pos: [pos.x, pos.y, pos.z],
            at,
            face,
        }
    }
    /// `ProjectileUtil.getManyEntityHitResult` for one entity box: where the
    /// path enters it, else where it enters the box grown by `margin`, if a
    /// line from there towards the centre (stopped by blocks) reaches the box.
    fn entity_hit(&self, b: &Aabb, from: Vec3, to: Vec3, margin: f64) -> Option<Vec3> {
        if let Some(at) = b.clip(from, to) {
            return Some(at);
        }
        if margin <= 0.0 {
            return None;
        }
        let outside = b
            .inflate(Vec3::new(margin, margin, margin))
            .clip(from, to)?;
        let centre = b.center();
        let towards = self
            .scene
            .clip(outside, centre, None, self.st.fall_distance)
            .map_or(centre, |h| h.0);
        b.clip(outside, towards).map(|_| outside)
    }
    /// `playSound(soundEvent, 1, 1.2 / (random * 0.2 + 0.9))`.
    fn hit_sound(&mut self) {
        let pitch = 1.2 / (self.p.entity_random().next_float() * 0.2 + 0.9);
        // CrossbowItem.createProjectile: its arrows hit with the crossbow's sound.
        let crossbow = self.st.crossbow_hit_sound;
        let sound = if self.trident() {
            ArrowSound::TridentHitGround
        } else if crossbow {
            ArrowSound::CrossbowHit
        } else {
            ArrowSound::HitGround
        };
        self.st.events.push(ArrowEvent::Sound {
            sound,
            volume: 1.0,
            pitch,
        });
    }
    /// `ThrownTrident.onHitEntity` after the hurt, whether it landed or not:
    /// the hit sound, then `deflect(REVERSE, ..., (0.02, 0.2, 0.02))`. The
    /// trident keeps flying (it has dealt its damage) and falls.
    fn trident_bounce(&mut self) {
        self.st.dealt_damage = true;
        self.st.events.push(ArrowEvent::Sound {
            sound: ArrowSound::TridentHit,
            volume: 1.0,
            pitch: 1.0,
        });
        // ProjectileDeflection.REVERSE.
        let rotation = 170.0 + self.p.entity_random().next_float() * 20.0;
        let v = self.p.velocity;
        self.p.velocity = Vec3::new(v.x * (-0.02 * 0.5), v.y * (-0.2 * 0.5), v.z * (-0.02 * 0.5));
        self.p.yaw += rotation;
    }
    /// The world border's branch of `Projectile.hitTargetOrDeflectSelf`
    /// (`AbstractArrow.shouldBounceOnWorldBorder`): `deflect(REVERSE, 0.2)`
    /// and no `onHit`, so the arrow neither sticks nor sounds. `deflect` turns
    /// nothing on a client, which only stops the arrow on the border.
    fn border_bounce(&mut self) {
        if self.client {
            return;
        }
        // `this.owner` hands the deflection the same owner back, a vehicle too.
        let owner = (self.p.owner, self.p.owner_uuid, self.p.guest);
        let vehicle = self.p.owner_vehicle;
        self.p
            .deflect(crate::projectiles::Turn::Reverse, [0.2; 3], owner, false);
        self.p.owner_vehicle = vehicle;
    }
    /// `onHitEntity` when the entity took no damage: `deflect(REVERSE, 0.2)`,
    /// a half turn give or take ten degrees at a tenth of the speed; one
    /// left almost still drops its pickup (ALLOWED) and is discarded.
    fn turn_back(&mut self) {
        deflect_reverse(
            &mut self.p.velocity,
            &mut self.p.yaw,
            self.st,
            &mut self.p.random.0,
        );
    }
    /// `AbstractArrow.onHitBlock`: back off the face by 0.05 along each axis
    /// it moved on, stop, and stick.
    fn on_hit_block(&mut self, pos: BlockPos, state: BlockStateId, location: Vec3) {
        self.st.last_state = Some(state);
        // BlockState.onProjectileHit still sees the deltaMovement it hit at.
        self.st.hit_speed = self.p.velocity.length();
        // Projectile.onHitBlock: BlockState.onProjectileHit, before the arrow sticks below.
        if !self.client {
            self.st.before_block_hit = Some(Box::new(BeforeBlockHit {
                position: self.p.position,
                velocity: self.p.velocity,
                critical: self.p.critical(),
                in_ground: self.st.in_ground,
                shake: self.st.shake,
                crossbow_hit_sound: self.st.crossbow_hit_sound,
                pierce: self.st.pierce,
                has_been_shot: self.st.has_been_shot,
                fire_ticks: self.st.fire_ticks,
                fall_distance: self.st.fall_distance,
            }));
        }
        if !self.client
            && self.st.on_fire()
            && let Some(reaction) = self.block_reaction(state)
        {
            self.st.events.push(ArrowEvent::Block {
                pos,
                reaction,
                owner: self.p.owner,
                guest: self.p.guest,
                owner_uuid: self.p.owner_uuid,
            });
        }
        // `AbstractArrow.onHitBlock` runs the weapon's hit-block enchantment
        // effects after the block reaction, before the arrow backs off.
        if !self.client {
            let weapon = match self.p.kind {
                ProjectileKind::Trident { .. } => Some(self.st.pickup_item.clone()),
                _ => self.st.fired_from_weapon.clone(),
            };
            if let Some(weapon) = weapon {
                self.st.events.push(ArrowEvent::HitBlock {
                    pos,
                    location,
                    weapon,
                    projectile: self.p.kind.id(),
                    owner: self.p.owner,
                    guest: self.p.guest,
                });
            }
        }
        let v = self.p.velocity;
        let offset = f64::from(0.05f32);
        self.p.position = Vec3::new(
            self.p.position.x - signum(v.x) * offset,
            self.p.position.y - signum(v.y) * offset,
            self.p.position.z - signum(v.z) * offset,
        );
        self.p.velocity = Vec3::ZERO;
        self.hit_sound();
        self.st.in_ground = true;
        self.st.shake = 7;
        // setSoundEvent(SoundEvents.ARROW_HIT): later hits and the save.
        self.st.crossbow_hit_sound = false;
        self.p.set_critical(false);
        self.st.pierce = 0;
        self.st.pierced.clear();
        if let Some(killed) = &mut self.st.pierced_and_killed {
            killed.clear();
        }
    }
    /// `Projectile.mayInteract`: a mob's arrows need `mob_griefing`, or a
    /// mod's yes for the owner (NeoForge's `canEntityGrief(level, owner)`).
    /// A player's (`ServerPlayer.mayInteract`: spawn protection and the world
    /// border) is asked where the event lands, which knows the player. `guest` says it is one:
    /// `owner` is their entity while the arrow ticks.
    fn may_interact(&self) -> bool {
        match self.p.owner {
            _ if self.p.guest.is_some() => true,
            Some(Who::Mob(owner)) => match self.scene.mob_hooks {
                Some(hooks) => hooks.can_grief(owner, self.scene.mob_griefing),
                None => self.scene.mob_griefing,
            },
            None => {
                !self
                    .p
                    .owner_uuid
                    .is_some_and(|u| self.scene.owners.non_player_entity(u))
                    || self.scene.mob_griefing
            }
            Some(Who::Player) => true,
        }
    }
    /// Whether the block that put the arrow out is powder snow, which that melts
    /// (`PowderSnowBlock.entityInside`).
    fn melts(&self, pos: BlockPos) -> bool {
        let scene = self.scene;
        &*scene.facts.get(scene.block(pos)).name == "minecraft:powder_snow"
            && scene.mob_griefing
            && scene.owners.player_shot_may_interact(self.p, pos)
    }
    /// `onProjectileHit` of the blocks a burning projectile lights.
    fn block_reaction(&self, state: BlockStateId) -> Option<BlockReaction> {
        burning_reaction(self.scene.registry, self.scene.facts, state).filter(|reaction| {
            match reaction {
                BlockReaction::PrimeTnt => self.may_interact() && self.scene.tnt_explodes,
                BlockReaction::Light(_) | BlockReaction::PutOut => self.may_interact(),
                BlockReaction::LightCandle(_) => true,
            }
        })
    }
    /// `Entity.applyEffectsFromBlocks`: the sweep keeps the arrow's
    /// bubble-column pushes and applies the fire effects; the part's contact
    /// fires at the batch that ticks it (Game::sweep_projectile_inside), on
    /// the shared walk, as items' and the other projectiles' do — this own
    /// walk no longer records it for the drain. Returns the blocks that put it
    /// out and that it may change.
    fn apply_effects_from_blocks(&mut self, from: Vec3, to: Vec3) -> Vec<BlockPos> {
        if self.st.removed || self.st.no_physics {
            return Vec::new();
        }
        let scene = self.scene;
        let (fire_ticks, extinguished, visited_fluids, mut put_out_by) = scene.apply_block_effects(
            from,
            to,
            self.st.fall_distance,
            self.st.fire_ticks,
            |state, p, precise| {
                let name = &*scene.facts.get(state).name;
                if name == "minecraft:bubble_column" && precise {
                    self.bubble_column(state, p);
                }
                // HoneyBlock.entityInside: the slide resets the fall.
                if name == "minecraft:honey_block" && self.p.honey_slide([p.x, p.y, p.z]) {
                    self.st.fall_distance = 0.0;
                }
                // Entity.makeStuckInBlock forgets the fall.
                if crate::projectiles::stuck_speed_of(name).is_some() {
                    self.st.fall_distance = 0.0;
                }
                self.st.fall_distance
            },
        );
        self.st.fire_ticks = fire_ticks;
        // `mayInteract` runs mods' griefing hooks: asked only with a block to report.
        if self.client || !put_out_by.is_empty() && !self.may_interact() {
            put_out_by.clear();
        }
        for &pos in &put_out_by {
            self.st.events.push(ArrowEvent::Block {
                pos,
                reaction: BlockReaction::PutOut,
                owner: self.p.owner,
                guest: self.p.guest,
                owner_uuid: self.p.owner_uuid,
            });
        }
        // `Entity.applyEffectsFromBlocks`' fall part (26.4): the swept
        // fluids are visited, the movement's dy is added to `fallDistance`
        // when downward, scaled by the fluids multiplier, and
        // `checkFallDamage` runs. Only a locally authoritative instance
        // accumulates; an arrow's `onGround` is not its stuck state, and
        // its `fallOn` does nothing, so that check only resets.
        for kind in visited_fluids {
            self.st.fluids.visited_fluid_during_movement(kind);
        }
        if !self.client {
            let dy = to.y - from.y;
            if dy < 0.0 {
                self.st.fall_distance -= dy;
            }
            self.st.fall_distance *= f64::from(self.st.fluids.fall_distance_multiplier());
            if self.p.on_ground {
                self.st.fall_distance = 0.0;
            }
            self.p.fall_distance = self.st.fall_distance;
        }
        if extinguished {
            // Entity.playEntityOnFireExtinguishedSound: keep the entity RNG order.
            let pitch = 1.6
                + (self.p.entity_random().next_float() - self.p.entity_random().next_float()) * 0.4;
            self.st.events.push(ArrowEvent::Sound {
                sound: ArrowSound::Extinguish,
                volume: 0.7,
                pitch,
            });
        }
        put_out_by
    }
    /// `BubbleColumnBlock.entityInside` with `Projectile`'s pushes.
    fn bubble_column(&mut self, state: BlockStateId, p: BlockPos) {
        let drag = self.scene.property(state, "drag") == Some("true");
        let above = self.scene.block(BlockPos::new(p.x, p.y + 1, p.z));
        // The state above's collision shape, queried at this position.
        let nothing_above = self.scene.collision_boxes(above, p).is_empty()
            && self.scene.fluids.fluid(above).kind() == FluidKind::Empty;
        if self.st.in_ground {
            return;
        }
        if nothing_above {
            self.add_velocity(if drag { -0.03 } else { 0.1 });
            self.st
                .events
                .push(ArrowEvent::BubbleColumnParticles { pos: p });
        } else {
            self.add_velocity(if drag { -0.03 } else { 0.06 });
            self.st.fall_distance = 0.0;
        }
    }
}
impl ArrowScene<'_> {
    /// `Entity.isInRain`: at the feet or the top of the arrow-sized box.
    pub fn in_rain(&self, at: Vec3) -> bool {
        let p = BlockPos::containing(at);
        (self.raining)(p)
            || (self.raining)(BlockPos::new(
                p.x,
                bounds(at).max_position().y.floor() as i32,
                p.z,
            ))
    }
    /// The water membership used by `AbstractArrow.tick` on the next tick.
    /// Only query the fluid; callers keep their own movement and splash logic.
    pub fn in_water(&self, at: Vec3) -> bool {
        self.in_fluid(at, FluidKind::Water)
    }
    /// The lava membership from the tick's fluid scan.
    pub fn in_lava(&self, at: Vec3) -> bool {
        self.in_fluid(at, FluidKind::Lava)
    }
    fn in_fluid(&self, at: Vec3, kind: FluidKind) -> bool {
        let b = bounds(at).deflate(Vec3::new(0.001, 0.001, 0.001));
        let lo = b.min_position();
        let hi = b.max_position();
        let low = BlockPos::containing(lo);
        let high = BlockPos::new(
            hi.x.ceil() as i32 - 1,
            hi.y.ceil() as i32 - 1,
            hi.z.ceil() as i32 - 1,
        );
        for x in (low.x - 1) >> 4..=(high.x + 1) >> 4 {
            for z in (low.z - 1) >> 4..=(high.z + 1) >> 4 {
                if self.world.visible_chunk(x, z).is_none() {
                    return false;
                }
            }
        }
        for x in low.x..=high.x {
            for y in low.y..=high.y {
                for z in low.z..=high.z {
                    let fluid = self.fluids.fluid(self.block(BlockPos::new(x, y, z)));
                    let mut scene = self;
                    if fluid.kind().same_family(kind)
                        && let Ok(height) = fluid.height_at(&mut scene, [x, y, z])
                        && f64::from(y) + f64::from(height) >= lo.y
                        && f64::from(y) + f64::from(height) > at.y
                    {
                        return true;
                    }
                }
            }
        }
        false
    }
    /// `Entity.applyEffectsFromBlocks` for arrows and player-thrown tridents.
    /// The caller handles `isAffectedByBlocks`, initial water/rain clearing and
    /// `baseTick`. `visit` preserves arrow contact hooks and bubble pushes, and
    /// returns the fall distance a block leaves, which the next block's shape reads.
    /// Returns the fire timer, whether to play the extinguishing sound, the
    /// fluids collided with during the sweep (`visitedFluidDuringMovement`,
    /// for the caller's fall-distance update), and the powder snow and
    /// cauldrons that put it out.
    pub fn apply_block_effects(
        &self,
        from: Vec3,
        to: Vec3,
        mut fall_distance: f64,
        mut fire_ticks: i32,
        mut visit: impl FnMut(BlockStateId, BlockPos, bool) -> f64,
    ) -> (i32, bool, Vec<FluidKind>, Vec<BlockPos>) {
        let previous_fire = fire_ticks;
        let mut visited = HashSet::new();
        let mut visited_fluids = Vec::new();
        let mut put_out_by = Vec::new();
        let mut effects = Collector::default();
        let used = self.check_inside_blocks(
            from,
            to,
            &mut fall_distance,
            &mut visited,
            &mut visited_fluids,
            &mut effects,
            16,
            &mut visit,
        );
        if 16 - used <= 0 {
            self.check_inside_blocks(
                to,
                to,
                &mut fall_distance,
                &mut visited,
                &mut visited_fluids,
                &mut effects,
                1,
                &mut visit,
            );
        }
        for (effect, before) in effects.finish() {
            match effect {
                Effect::ClearFreeze => {}
                Effect::FireIgnite => {
                    // BaseFireBlock.fireIgnite for a non-player entity.
                    if fire_ticks < 0 {
                        fire_ticks += 1;
                    }
                    if fire_ticks >= 0 {
                        fire_ticks = fire_ticks.max(160);
                    }
                }
                Effect::LavaIgnite => fire_ticks = fire_ticks.max(300),
                Effect::Extinguish => {
                    if fire_ticks > 0 {
                        put_out_by.extend(before);
                    }
                    fire_ticks = fire_ticks.min(0);
                }
            }
        }
        if self.in_rain(to) {
            fire_ticks = fire_ticks.min(0);
        }
        let extinguished = previous_fire > 0 && fire_ticks <= 0;
        let ignited = fire_ticks > previous_fire;
        if fire_ticks <= 0 && !ignited {
            // -getFireImmuneTicks(): zero for AbstractArrow.
            fire_ticks = 0;
        }
        (fire_ticks, extinguished, visited_fluids, put_out_by)
    }
    /// `Entity.checkInsideBlocks(from, to, ...)`: returns the iterations used.
    fn check_inside_blocks(
        &self,
        from: Vec3,
        to: Vec3,
        fall_distance: &mut f64,
        visited: &mut HashSet<BlockPos>,
        visited_fluids: &mut Vec<FluidKind>,
        effects: &mut Collector,
        max_iterations: i32,
        visit: &mut impl FnMut(BlockStateId, BlockPos, bool) -> f64,
    ) -> i32 {
        let deflated = bounds(to).deflate(Vec3::new(
            f64::from(1.0e-5f32),
            f64::from(1.0e-5f32),
            f64::from(1.0e-5f32),
        ));
        let far = from.distance_squared(to) > 0.999_990_000_000_252_6f64 * 0.999_990_000_000_252_6;
        let mut hits = Vec::new();
        let mut iterations = 0;
        let _ = sweep_intersected_blocks(from, to, deflated, 1_000_000, |p, iteration| {
            if iteration >= max_iterations {
                return false;
            }
            iterations = iteration;
            hits.push((p, iteration));
            true
        });
        for (p, step) in hits {
            let state = self.block(p);
            if self.is_air(state) {
                continue;
            }
            // `getEntityInsideCollisionShape`: the whole block for most
            // blocks; powder snow falling fast, the filled cauldrons,
            // tripwires and end portals sweep their own boxes.
            let inside_block = match self.registry.state(state) {
                Some(definition) => {
                    match crate::block_contact::entity_inside_shape(
                        &definition.name,
                        &definition.properties,
                        *fall_distance,
                        p,
                    ) {
                        crate::block_contact::InsideShape::Full => true,
                        crate::block_contact::InsideShape::Empty => false,
                        crate::block_contact::InsideShape::Boxes(boxes) => {
                            bounds(from).collided_along_vector(to.subtract(from), &boxes)
                        }
                    }
                }
                None => true,
            };
            let fluid = self.fluids.fluid(state);
            let inside_fluid = self.collided_with_fluid(fluid, p, from, to);
            if !(inside_block || inside_fluid) || !visited.insert(p) {
                continue;
            }
            effects.advance(step);
            let name = &*self.facts.get(state).name;
            let precise = far
                || deflated.intersects(Aabb::new(
                    Vec3::new(f64::from(p.x), f64::from(p.y), f64::from(p.z)),
                    Vec3::new(f64::from(p.x + 1), f64::from(p.y + 1), f64::from(p.z + 1)),
                ));
            *fall_distance = visit(state, p, precise);
            if matches!(name, "minecraft:fire" | "minecraft:soul_fire") {
                // BaseFireBlock.entityInside (its inFire hurt does nothing to arrows).
                effects.apply(Effect::ClearFreeze);
                effects.apply(Effect::FireIgnite);
            }
            if inside_block
                && matches!(
                    name,
                    "minecraft:powder_snow"
                        | "minecraft:water_cauldron"
                        | "minecraft:powder_snow_cauldron"
                )
            {
                effects.before_extinguish.push(p);
                effects.apply(Effect::Extinguish);
            }
            if inside_fluid {
                visited_fluids.push(fluid.kind());
                effects.advance(step);
                match fluid.kind() {
                    // WaterFluid.entityInside.
                    FluidKind::Water | FluidKind::FlowingWater => effects.apply(Effect::Extinguish),
                    // LavaFluid.entityInside (lavaHurt does nothing to arrows).
                    FluidKind::Lava | FluidKind::FlowingLava => {
                        effects.apply(Effect::ClearFreeze);
                        effects.apply(Effect::LavaIgnite);
                    }
                    // A mod's fluid does nothing to an entity inside it.
                    FluidKind::Empty | FluidKind::Mod(_) | FluidKind::ModFlowing(_) => {}
                }
            }
        }
        iterations + 1
    }
    /// `Entity.collidedWithFluid`: the fluid's box swept from `from` to `to`.
    fn collided_with_fluid(&self, fluid: FluidState, p: BlockPos, from: Vec3, to: Vec3) -> bool {
        if fluid.kind() == FluidKind::Empty {
            return false;
        }
        let mut scene = self;
        let Ok(height) = fluid.height_at(&mut scene, [p.x, p.y, p.z]) else {
            return false;
        };
        let b = Aabb::new(
            Vec3::new(f64::from(p.x), f64::from(p.y), f64::from(p.z)),
            Vec3::new(
                f64::from(p.x) + 1.0,
                f64::from(p.y) + f64::from(height),
                f64::from(p.z) + 1.0,
            ),
        );
        bounds(from).collided_along_vector(to.subtract(from), &[b])
    }
}
impl FluidHeightWorld for &ArrowScene<'_> {
    type Error = Error;
    fn fluid(&mut self, p: [i32; 3]) -> Result<FluidState, Error> {
        Ok(self
            .fluids
            .fluid(self.block(BlockPos::new(p[0], p[1], p[2]))))
    }
    fn sturdy_down(&mut self, p: [i32; 3]) -> Result<bool, Error> {
        let state = self.block(BlockPos::new(p[0], p[1], p[2]));
        Ok(self.fluids.sturdy(state, Direction::Down))
    }
}
/// `InsideBlockEffectType`s an arrow meets, in their apply order (FREEZE
/// needs powder snow, which an arrow's collision context passes through).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Effect {
    ClearFreeze,
    FireIgnite,
    LavaIgnite,
    Extinguish,
}
const EFFECT_ORDER: [Effect; 4] = [
    Effect::ClearFreeze,
    Effect::FireIgnite,
    Effect::LavaIgnite,
    Effect::Extinguish,
];
/// `InsideBlockEffectApplier.StepBasedCollector`: each step's effects once,
/// in type order, steps in the order they were reached.
struct Collector {
    last_step: i32,
    step: [bool; 4],
    /// The step's `runBefore(EXTINGUISH)` blocks.
    before_extinguish: Vec<BlockPos>,
    effects: Vec<(Effect, Vec<BlockPos>)>,
}
impl Default for Collector {
    fn default() -> Self {
        Self {
            last_step: -1,
            step: [false; 4],
            before_extinguish: Vec::new(),
            effects: Vec::new(),
        }
    }
}
impl Collector {
    fn advance(&mut self, step: i32) {
        if self.last_step != step {
            self.last_step = step;
            self.flush();
        }
    }
    fn apply(&mut self, effect: Effect) {
        self.step[effect as usize] = true;
    }
    fn flush(&mut self) {
        for effect in EFFECT_ORDER {
            if std::mem::take(&mut self.step[effect as usize]) {
                let before = match effect {
                    Effect::Extinguish => std::mem::take(&mut self.before_extinguish),
                    _ => Vec::new(),
                };
                self.effects.push((effect, before));
            }
        }
    }
    fn finish(mut self) -> Vec<(Effect, Vec<BlockPos>)> {
        self.flush();
        self.effects
    }
}
struct Tags;
impl FluidMembership for Tags {
    fn fluid_in_tag(&self, kind: FluidKind, tag: FluidTagId) -> bool {
        if tag == WATER {
            matches!(kind, FluidKind::Water | FluidKind::FlowingWater)
        } else {
            matches!(kind, FluidKind::Lava | FluidKind::FlowingLava)
        }
    }
}
type Error = Box<dyn std::error::Error>;
impl FluidMembership for Ticker<'_, '_, '_> {
    fn fluid_in_tag(&self, kind: FluidKind, tag: FluidTagId) -> bool {
        Tags.fluid_in_tag(kind, tag)
    }
}
impl CurrentTarget for Ticker<'_, '_, '_> {
    type Error = Error;
    fn is_player_class(&self) -> bool {
        false
    }
    fn velocity(&mut self) -> Result<Vec3, Error> {
        Ok(self.p.velocity)
    }
    fn add_delta_movement(&mut self, delta: Vec3) -> Result<(), Error> {
        let v = self.p.velocity;
        let sum = Vec3::new(v.x + delta.x, v.y + delta.y, v.z + delta.z);
        if delta.is_finite() && sum.is_finite() {
            self.p.velocity = sum;
        }
        Ok(())
    }
}
impl FluidInteractionWorld for Ticker<'_, '_, '_> {
    type Error = Error;
    type Chunk = ();
    fn interaction_box(&mut self) -> Result<Option<Aabb>, Error> {
        Ok(Some(
            bounds(self.p.position).deflate(Vec3::new(0.001, 0.001, 0.001)),
        ))
    }
    fn loaded_chunk(&mut self, x: i32, z: i32) -> Result<Option<()>, Error> {
        Ok(self.scene.world.visible_chunk(x, z).map(|_| ()))
    }
    fn chunk_sections(&mut self, _: ()) -> Result<FluidSections<'_>, Error> {
        let layout = self.scene.world.layout();
        Ok(FluidSections {
            minimum_section_y: layout.min_y() >> 4,
            has_fluid: crate::chunk::every_section(layout),
        })
    }
    fn bounding_box_min_y(&self) -> f64 {
        self.p.position.y
    }
    fn block_x(&self) -> i32 {
        self.p.position.x.floor() as i32
    }
    fn eye_y(&mut self) -> Result<f64, Error> {
        Ok(self.p.position.y + f64::from(EYE_HEIGHT))
    }
    fn block_z(&self) -> i32 {
        self.p.position.z.floor() as i32
    }
    fn fluid_state(&mut self, p: BlockPos) -> Result<FluidState, Error> {
        Ok(self.scene.fluids.fluid(self.scene.block(p)))
    }
    fn fluid_height(&mut self, f: FluidState, p: BlockPos) -> Result<f32, Error> {
        f.height_at(self, [p.x, p.y, p.z])
    }
    fn camera_height(&mut self, f: FluidState, p: BlockPos) -> Result<f32, Error> {
        f.camera_height_at(self, [p.x, p.y, p.z])
    }
    fn flow(&mut self, f: FluidState, p: BlockPos) -> Result<Vec3, Error> {
        crate::motion::pushing_flow(self.scene.loop_context, self, f, p)
    }
    fn flow_scale(&mut self, fluid: FluidKind) -> Result<f64, Error> {
        Ok(match fluid {
            FluidKind::Water | FluidKind::FlowingWater => 0.014,
            FluidKind::Lava | FluidKind::FlowingLava => 0.0023333333333333335,
            fluid => fluid.mod_flow_scale(),
        })
    }
}
impl EntityFluidTickWorld for Ticker<'_, '_, '_> {
    /// `AbstractArrow.isPushedByFluid`: not when stuck.
    fn is_pushed_by_fluid(&mut self) -> Result<bool, Error> {
        Ok(!self.st.in_ground)
    }
    fn first_tick(&self) -> bool {
        self.st.first_tick
    }
    fn water_splash(&mut self, fluid_pos: Option<BlockPos>) -> Result<(), Error> {
        water_splash::water_splash(self, 1_000_000, fluid_pos).map_err(|e| e.to_string())?;
        Ok(())
    }
}
impl FluidHeightWorld for Ticker<'_, '_, '_> {
    type Error = Error;
    fn fluid(&mut self, p: [i32; 3]) -> Result<FluidState, Error> {
        Ok(self
            .scene
            .fluids
            .fluid(self.scene.block(BlockPos::new(p[0], p[1], p[2]))))
    }
    fn sturdy_down(&mut self, p: [i32; 3]) -> Result<bool, Error> {
        let state = self.scene.block(BlockPos::new(p[0], p[1], p[2]));
        Ok(self.scene.fluids.sturdy(state, Direction::Down))
    }
}
impl FluidFlowWorld for Ticker<'_, '_, '_> {
    type Error = Error;
    type Block = BlockStateId;
    fn fluid(&mut self, p: BlockPos) -> Result<FluidState, Error> {
        Ok(self.scene.fluids.fluid(self.scene.block(p)))
    }
    fn block(&mut self, p: BlockPos) -> Result<BlockStateId, Error> {
        Ok(self.scene.block(p))
    }
    fn blocks_fluid_flow(&self, s: BlockStateId) -> bool {
        self.scene.fluids.blocks_flow(s)
    }
    fn is_ice_class(&self, s: BlockStateId) -> bool {
        self.scene.fluids.ice(s)
    }
    fn is_face_sturdy(
        &mut self,
        s: BlockStateId,
        _: BlockPos,
        d: Direction,
    ) -> Result<bool, Error> {
        Ok(self.scene.fluids.sturdy(s, d))
    }
}
/// `Entity.doWaterSplashEffect` with the arrow's own random.
impl WaterSplashWorld for Ticker<'_, '_, '_> {
    type Error = Error;
    type Entity = ();
    type Sound = ();
    fn this_entity(&self) {}
    fn controlling_passenger(&mut self) -> Result<Option<()>, Error> {
        Ok(None)
    }
    fn velocity(&mut self, _: ()) -> Result<Vec3, Error> {
        Ok(self.p.velocity)
    }
    fn splash_sound(&mut self, _: bool) -> Result<(), Error> {
        Ok(())
    }
    fn random_float(&mut self) -> Result<f32, Error> {
        Ok(self.p.entity_random().next_float())
    }
    fn random_double(&mut self) -> Result<f64, Error> {
        Ok(self.p.entity_random().next_double())
    }
    fn play_sound(&mut self, _: (), volume: f32, pitch: f32) -> Result<(), Error> {
        self.st.events.push(ArrowEvent::Sound {
            sound: ArrowSound::Splash,
            volume,
            pitch,
        });
        Ok(())
    }
    fn position(&self) -> Vec3 {
        self.p.position
    }
    fn width(&self) -> f32 {
        WIDTH
    }
    fn particle(
        &mut self,
        kind: SplashParticle,
        position: Vec3,
        velocity: Vec3,
    ) -> Result<(), Error> {
        self.st.events.push(ArrowEvent::Particle {
            kind: match kind {
                SplashParticle::Bubble => ArrowParticle::Bubble,
                SplashParticle::Splash => ArrowParticle::Splash,
            },
            position,
            velocity,
        });
        Ok(())
    }
    fn splash_event(&mut self) -> Result<(), Error> {
        if !self.client {
            self.st.events.push(ArrowEvent::SplashEvent);
        }
        Ok(())
    }
    /// `Entity.doWaterSplashEffect` (26.4): the fluid height at the water
    /// tracker's position, or at the arrow's block position without one.
    fn splash_y(&mut self, fluid_pos: Option<BlockPos>) -> Result<f32, Error> {
        let pos = fluid_pos.unwrap_or_else(|| self.block_position());
        let state = self.scene.fluids.fluid(self.scene.block(pos));
        let height = state.height_at(self, [pos.x, pos.y, pos.z])?;
        Ok(((pos.y as f32) as f64).floor() as i32 as f32 + height)
    }
}

#[cfg(test)]
#[path = "arrows_client_tests.rs"]
mod client_tests;
