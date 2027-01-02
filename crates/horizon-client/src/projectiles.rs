//! Projectiles fired by mobs and thrown by the player: arrows
//! (`AbstractArrow`, gravity 0.05), throwables (`ThrowableProjectile`:
//! snowballs, eggs, ender pearls, gravity 0.03) and fireballs
//! (`AbstractHurtingProjectile`: no gravity, 0.1 acceleration, 0.95 inertia).
//! The game applies the effects of a hit.
#[cfg(test)]
#[path = "projectile_rotation_tests.rs"]
mod projectile_rotation_tests;
use crate::entity_rules::EntityRules;
use crate::mobs::Who;
use horizon_core::{
    geometry::{Aabb, Direction, Vec3},
    position::BlockPos,
    random::RandomSource,
};

mod deflection;
mod fire;
mod shulker_bullet;
mod tick;
mod world;
pub use shulker_bullet::STEPS;
pub use world::{
    ProjectileWorld, border_bounce, border_stop, clip_including_border, honey_slide,
    stuck_speed_of, swept_cells,
};

/// A new projectile entity's own random: vanilla seeds every entity's random
/// unpredictably, and a projectile's spread (and an arrow's base damage) come
/// from it, never from the shooter's random.
pub fn own_random(_shooter: &crate::mobs::Mob) -> horizon_core::random::EntityRandom {
    horizon_core::random::EntityRandom::own(crate::random_source::entity())
}

/// A projectile's `Entity.random`. Two projectiles are equal whatever their
/// randoms, as with `ArrowState`: the state is not part of what they are.
#[derive(Clone, Debug)]
pub struct OwnRandom(pub horizon_core::random::EntityRandom);

impl PartialEq for OwnRandom {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

/// `RandomSource.create()` for a new entity's random: `seedUniquifier ^
/// nanoTime`, shared with the other entity constructors. Draws nothing from
/// any level random.
pub fn unique_random(_position: Vec3) -> horizon_core::random::EntityRandom {
    horizon_core::random::EntityRandom::own(crate::random_source::entity())
}

/// `ProjectileDeflection`: how a projectile's movement turns.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Turn {
    /// `REVERSE`: one float from the projectile's random, then backwards at `-power / 2`.
    Reverse,
    /// `AIM_DEFLECT` along the deflecting entity's look, or `MOMENTUM_DEFLECT`
    /// along its normalized known speed. None (no deflecting entity) changes
    /// nothing.
    Direction(Option<Vec3>),
}

impl Turn {
    /// The new movement, and the degrees `REVERSE` adds to the yaw. None when
    /// the turn changes nothing. Only `REVERSE` draws from `random`.
    pub fn apply(
        self,
        velocity: Vec3,
        power: [f64; 3],
        random: &mut impl RandomSource,
    ) -> Option<(Vec3, f32)> {
        match self {
            Turn::Reverse => {
                let rotation = 170.0 + random.next_float() * 20.0;
                let v = velocity;
                Some((
                    Vec3::new(
                        v.x * (-power[0] * 0.5),
                        v.y * (-power[1] * 0.5),
                        v.z * (-power[2] * 0.5),
                    ),
                    rotation,
                ))
            }
            Turn::Direction(dir) => dir.map(|d| {
                (
                    Vec3::new(d.x * power[0], d.y * power[1], d.z * power[2]),
                    0.0,
                )
            }),
        }
    }
}

/// A new owner as a projectile stores it: who, UUID and the guest's connection.
pub type OwnerFields = (Option<Who>, Option<[i32; 4]>, Option<u32>);

/// `AbstractArrow.startFalling`'s per-axis random velocity damping.
pub fn start_falling_velocity(
    velocity: Vec3,
    random: &mut horizon_core::random::EntityRandom,
) -> Vec3 {
    let x = f64::from(random.next_float() * 0.2);
    let y = f64::from(random.next_float() * 0.2);
    let z = f64::from(random.next_float() * 0.2);
    Vec3::new(velocity.x * x, velocity.y * y, velocity.z * z)
}

/// a content mod's thrown item projectile, a copy of `Snowball` that deals
/// `damage` and flies as its `item`.
#[derive(Debug, PartialEq)]
pub struct ThrownType {
    /// `<mod id>:<path>`.
    pub id: &'static str,
    pub item: &'static str,
    pub damage: f32,
    /// its index in [`thrown_types`]: the slot a per-type table keeps it under.
    pub slot: usize,
}
/// the thrown types content mods declare, in registry order.
static THROWN_TYPES: std::sync::OnceLock<Vec<ThrownType>> = std::sync::OnceLock::new();
/// registers the content mods' thrown types, `(id, item, damage)`, a list
/// set once per process (false when it already was).
pub fn register_thrown_types(types: impl IntoIterator<Item = (String, String, f32)>) -> bool {
    if THROWN_TYPES.get().is_some() {
        return false;
    }
    let leak = |s: String| -> &'static str { Box::leak(s.into_boxed_str()) };
    let types = types
        .into_iter()
        .enumerate()
        .map(|(slot, (id, item, damage))| ThrownType {
            id: leak(id),
            item: leak(item),
            damage,
            slot,
        });
    THROWN_TYPES.set(types.collect()).is_ok()
}
/// the content mods' thrown types, in registry order.
pub fn thrown_types() -> &'static [ThrownType] {
    THROWN_TYPES.get().map_or(&[], Vec::as_slice)
}
/// the lib's tests' mod types, `ruby:bolt` thrown from `ruby:gem` and the
/// tameable `ruby:hound`, `ruby:tabby` and `ruby:macaw` (a wolf, a cat and a
/// parrot): the registries are set once per process, so every test registers
/// the same.
#[cfg(test)]
pub(crate) fn register_test_types() {
    let _ = register_thrown_types([("ruby:bolt".into(), "ruby:gem".into(), 2.0)]);
    let _ = crate::lan::tracking::register_templates([
        ("ruby:bolt".into(), "minecraft:snowball".into()),
        ("ruby:hound".into(), "minecraft:wolf".into()),
        ("ruby:macaw".into(), "minecraft:parrot".into()),
        ("ruby:tabby".into(), "minecraft:cat".into()),
    ]);
}
/// the mod type with entity type `id`; out of line, as vanilla's never are.
#[cold]
#[inline(never)]
pub fn thrown_type(id: &str) -> Option<&'static ThrownType> {
    thrown_types().iter().find(|t| t.id == id)
}
/// the mod type `item` throws (the first in registry order).
#[cold]
#[inline(never)]
pub fn thrown_by_item(item: &str) -> Option<&'static ThrownType> {
    thrown_types().iter().find(|t| t.item == item)
}

#[derive(Clone, Debug, PartialEq)]
pub enum ProjectileKind {
    /// Arrow with its base damage, critical flag and tipped/stray/bogged effect.
    Arrow {
        base_damage: f64,
        critical: bool,
        effect: Option<(&'static str, i32)>,
    },
    /// `ThrownTrident` of a mob (a drowned's): flies and sticks with
    /// `AbstractArrow`'s tick; the trident itself is the arrow state's
    /// `pickup_item`.
    Trident {
        /// `AbstractArrow.isCritArrow`, as a summoned trident's `crit` NBT.
        critical: bool,
    },
    Snowball,
    /// `IceBall`: a `ThrowableBallProjectile` that damages by its speed.
    IceBall,
    Egg,
    EnderPearl,
    SmallFireball,
    LargeFireball {
        power: i32,
    },
    /// `DragonFireball`: an `AbstractHurtingProjectile` that bursts into
    /// dragon's breath, does not burn and trails dragon breath.
    DragonFireball,
    LlamaSpit,
    /// A player's `WindCharge` and a breeze's `BreezeWindCharge`: straight
    /// flight that bursts on whatever it meets.
    WindCharge,
    BreezeWindCharge,
    /// `ShulkerBullet`: homing on `target` in axis-aligned steps; one with
    /// no target (a summoned one) falls like any projectile.
    ShulkerBullet {
        target: Option<Who>,
        /// The current step direction (3D data value), if any.
        dir: Option<u8>,
        steps: i32,
        delta: [f64; 3],
        seed: u64,
    },
    /// `WitherSkull`: blue (dangerous) skulls keep their speed better.
    WitherSkull {
        dangerous: bool,
    },
    /// `ThrownSplashPotion` or `ThrownLingeringPotion`: the potion item it
    /// flies as (`ThrowableItemProjectile.getItem`). What it splashes is that
    /// stack's `potion_contents`, so a witch's potion and a summoned one are
    /// the same thing; its entity type is the stack's item.
    ///
    /// The `bool` is whether its entity type is `ThrownLingeringPotion`: the
    /// type is the entity's own and `/summon` can pair either with any `Item`,
    /// so it is kept next to the stack (a thrown potion's follows its item).
    Potion(Box<crate::items::ItemStack>, bool),
    /// `ThrownExperienceBottle`: its own entity type, gravity 0.07.
    ExperienceBottle,
    /// a content mod's type.
    Thrown(&'static ThrownType),
}
impl ProjectileKind {
    /// A thrown potion flying as `stack`: a lingering item makes the lingering
    /// entity type, any other the splash one.
    pub fn potion(stack: crate::items::ItemStack) -> Self {
        let lingering = &*stack.item == "minecraft:lingering_potion";
        Self::Potion(Box::new(stack), lingering)
    }
    /// Wind charges take no push from an explosion (vanilla leaves their motion at 0).
    pub fn ignores_blast(&self) -> bool {
        matches!(self, Self::WindCharge | Self::BreezeWindCharge)
    }
    /// Whether the kind is a `Fireball` proper (`LargeFireball`,
    /// `SmallFireball`): the projectiles that carry an `Item`
    /// (`Fireball.DATA_ITEM_STACK`) and are drawn as it. A `DragonFireball`
    /// and a `WitherSkull` extend the hurting projectile only.
    pub fn is_item_fireball(&self) -> bool {
        matches!(self, Self::SmallFireball | Self::LargeFireball { .. })
    }
    /// Whether the game draws the kind as `ThrownItemRenderer`'s item billboard,
    /// with its quad (`thrown_item_quad` of the game's projectile drawing) raised
    /// 0.125 blocks: a snowball, an egg, an ender pearl and an ice ball. Llama spit
    /// shares this quad but `LlamaSpitRenderer` is a model, with its own offset, and
    /// a fireball's item is drawn as the item model that carries the lift itself.
    pub fn is_item_billboard(&self) -> bool {
        matches!(
            self,
            Self::Snowball | Self::Egg | Self::EnderPearl | Self::IceBall
        )
    }
    /// `EntityType.Builder.eyeHeight`: 0.13 for arrows and tridents, 0 for
    /// wind charges, else the default 0.85 of the box height.
    pub fn eye_height(&self) -> f64 {
        match self {
            Self::Arrow { .. } | Self::Trident { .. } => f64::from(0.13_f32),
            Self::WindCharge | Self::BreezeWindCharge => 0.0,
            _ => f64::from(self.size() as f32 * 0.85_f32),
        }
    }
    /// The width and height of its entity type's `sized(...)`.
    pub fn size(&self) -> f64 {
        match self {
            Self::Arrow { .. } | Self::Trident { .. } => 0.5,
            Self::Snowball
            | Self::IceBall
            | Self::Egg
            | Self::EnderPearl
            | Self::LlamaSpit
            | Self::Potion(..)
            | Self::ExperienceBottle
            | Self::Thrown(_) => 0.25,
            Self::SmallFireball
            | Self::WindCharge
            | Self::BreezeWindCharge
            | Self::ShulkerBullet { .. }
            | Self::WitherSkull { .. } => 0.3125,
            Self::LargeFireball { .. } | Self::DragonFireball => 1.0,
        }
    }
    /// Its entity type.
    pub fn id(&self) -> &'static str {
        match self {
            Self::Arrow { .. } => "minecraft:arrow",
            Self::Trident { .. } => "minecraft:trident",
            Self::Snowball => "minecraft:snowball",
            Self::IceBall => "minecraft:ice_ball",
            Self::Egg => "minecraft:egg",
            Self::EnderPearl => "minecraft:ender_pearl",
            Self::SmallFireball => "minecraft:small_fireball",
            Self::LargeFireball { .. } => "minecraft:fireball",
            Self::DragonFireball => "minecraft:dragon_fireball",
            Self::LlamaSpit => "minecraft:llama_spit",
            Self::WindCharge => "minecraft:wind_charge",
            Self::BreezeWindCharge => "minecraft:breeze_wind_charge",
            Self::ShulkerBullet { .. } => "minecraft:shulker_bullet",
            Self::WitherSkull { .. } => "minecraft:wither_skull",
            // `ThrownSplashPotion`/`ThrownLingeringPotion`: the item names it.
            Self::Potion(_, true) => "minecraft:lingering_potion",
            Self::Potion(_, false) => "minecraft:splash_potion",
            Self::ExperienceBottle => "minecraft:experience_bottle",
            Self::Thrown(t) => t.id,
        }
    }
}
/// `ThrownItemRenderer`'s sprite for a thrown potion.
fn potion_sprite(item: &str) -> &'static str {
    if item == "minecraft:lingering_potion" {
        "item/lingering_potion"
    } else {
        "item/splash_potion"
    }
}
/// Fall distance across the flight step and the later native contact walk.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ProjectileContactFall {
    pub before: f64,
    pub after_reset: f64,
    /// First cell that immediately reset the fall during the movement.
    pub reset_at: Option<BlockPos>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Projectile {
    /// Entity-owned registration metadata; content clones are detached.
    pub attachment_lifetime: horizon_mod_runtime::attachments::AttachmentLifetime,
    /// When it joined its list ([`crate::join_seq`]); set by the list, not by the spawn site.
    pub join: crate::join_seq::JoinSeq,
    /// The entity id a server tracks it by (0 until it is tracked).
    pub id: u32,
    pub kind: ProjectileKind,
    pub owner: Option<Who>,
    /// A non-living vehicle owner, for collision exclusion only, never hit credit.
    pub owner_vehicle: Option<u32>,
    /// `Projectile.owner`'s UUID, kept while the owner is away (a guest who
    /// left, a mob not loaded): what its save writes as `Owner`.
    pub owner_uuid: Option<[i32; 4]>,
    /// `ShulkerBullet`'s `Target` UUID (its `EntityReference`), kept until
    /// the bullet ticks: the game layer resolves it at the top of a ticking
    /// bullet's tick, and a lookup that answers nothing drops it for good
    /// (vanilla latches `finalTarget` null), while a save before that first
    /// tick still writes it as `Target` even with the target away. `None` on
    /// every other kind.
    pub target_uuid: Option<[i32; 4]>,
    /// On a server, the guest (by connection) who shot it: `Who::Player`
    /// then means them, not the host.
    pub guest: Option<u32>,
    pub position: Vec3,
    pub previous: Vec3,
    pub velocity: Vec3,
    pub yaw: f32,
    pub pitch: f32,
    /// `Entity.yRotO`/`xRotO`: the rotation the last tick ended with, which
    /// the renderer interpolates from (`setOldPosAndRot`).
    pub previous_yaw: f32,
    pub previous_pitch: f32,
    pub age: u32,
    pub stuck: bool,
    /// `Entity.stuckSpeedMultiplier`: set by a cobweb or powder snow its box
    /// passed through on a block's push (`makeStuckInBlock`); the next push
    /// (`Entity.move`) then stops it dead. Zero: not stuck.
    pub stuck_speed: Vec3,
    /// Whether the projectile has left its owner's box (Projectile.leftOwner).
    pub left_owner: bool,
    /// Non-arrow Projectile.hasBeenShot, independent of entity age.
    pub has_been_shot: bool,
    /// `Projectile.canBreak`: the decoded adventure-mode break predicate
    /// (`AdventureModePredicate`), independent of any item stack the
    /// projectile carries; saved as the top-level `can_break` key. None
    /// until a spawn-from-item application or a load sets it.
    pub can_break: Option<horizon_core::nbt::Tag>,
    shoot_event: Option<Vec3>,
    /// This tick's fire hurt destroyed the projectile (`ShulkerBullet.hurtServer`
    /// discards a bullet for any damage, the on-fire tick included): the caller
    /// plays its hurt sound and particles. Reset at every tick's start.
    fire_destroyed: bool,
    /// What put the fire out this tick: the extinguish sound's pitch and the
    /// powder snow and cauldrons that did it, for the caller to act on.
    put_out: (Option<f32>, Vec<BlockPos>),
    /// This tick's move stopped on the world border (`BlockHitResult.isWorldBorderHit`).
    hit_border: bool,
    /// The destroying hurt was lava's (`Entity.lavaHurt` after `LAVA_IGNITE`),
    /// so the caller also plays its generic burn sound. Reset with
    /// [`Self::fire_destroyed`]'s tick.
    lava_destroyed: bool,
    /// `AbstractHurtingProjectile.killIfTooHigh` removed this projectile before
    /// normal impact hooks could observe a synthetic block hit.
    height_removed: bool,
    /// The shooter's bow enchantments (Power, Punch, Flame, Piercing).
    pub bonus: crate::mobs::gear::ArrowBonus,
    /// Arrows' `AbstractArrow` state (ticked by `arrows::tick`).
    pub arrow: Option<Box<crate::arrows::ArrowState>>,
    /// `AbstractHurtingProjectile.accelerationPower`.
    pub acceleration: f64,
    /// `Entity.needsSync`: a server tells its clients about the change this
    /// tick instead of at the next update interval.
    pub needs_sync: bool,
    /// `WindCharge.noDeflectTicks`: a player's wind charge turns for nothing
    /// (`deflect` refuses) until it has ticked 5 times. Not saved, so a
    /// loaded one starts again at 5.
    pub no_deflect_ticks: u8,
    /// `ThrownEnderpearl.ticketTimer`: ticks until the next `ENDER_PEARL`
    /// ticket refresh. `registerAndUpdateEnderPearlTicket` sets it to the
    /// ticket timeout minus one (39); a new or loaded pearl starts at 0, so
    /// its first surviving tick refreshes. Not saved.
    pub ender_pearl_ticket_timer: i64,
    /// `Projectile.lastDeflectedBy`: the mob that last turned this
    /// projectile (`Entity.deflection`). A second hit on that same mob
    /// neither deflects again nor runs `onHit`. Not saved.
    pub last_deflected_by: Option<u32>,
    /// The bubble column tops this tick's `onAboveBubbleColumn` pushes came
    /// from, for their particles (`sendBubbleColumnParticles`); the caller
    /// drains them.
    pub bubble_surfaces: Vec<[i32; 3]>,
    /// `Entity.wasTouchingWater`: what the last tick's
    /// `updateFluidInteraction` found around the box after the move, read by
    /// the next tick's inertia (false until the first tick has moved it).
    pub touching_water: bool,
    touching_lava: bool,
    /// `Entity.noGravity` (`NoGravity` in its save): `getGravity` is 0.
    pub no_gravity: bool,
    /// `Entity.onGround` (`OnGround` in its save). A projectile moves by
    /// `setPos`, never `Entity.move`, so it keeps what it was loaded with.
    pub on_ground: bool,
    pub support: horizon_world::ground_support::GroundState,
    /// `Entity.remainingFireTicks`: a thrown projectile that flew through a
    /// fire block burns for 160 ticks, with the flame drawn over it.
    pub fire_ticks: i32,
    /// `Entity.random` of a projectile.
    pub random: OwnRandom,
    pub air_supply: i32,
    pub has_visual_fire: bool,
    /// `Entity.fallDistance` (`fall_distance` in its save), updated when the
    /// authoritative projectile applies block effects after moving.
    pub fall_distance: f64,
    /// The game runs native block contacts after the flight step.
    block_contact_fall_distances: Option<ProjectileContactFall>,
    /// `Entity.DATA_SHARED_FLAGS_ID`'s fire bit, set by the server's base tick.
    pub synced_fire: bool,
    /// `Fireball.DATA_ITEM_STACK`: the item a fireball is drawn as, a fire
    /// charge until [`Projectile::set_item`] gives it another. For a thrown
    /// item (`ThrowableItemProjectile.DATA_ITEM_STACK`) the stack it was
    /// thrown or loaded as, None for its kind's own item. None for the other
    /// kinds (a wither skull, a wind charge).
    pub item: Option<crate::items::ItemStack>,
    /// `ThrownEgg`'s item `CHICKEN_VARIANT` component, as the chicken variant
    /// index its hatchlings get; None when no item was recorded.
    pub egg_variant: Option<u8>,
    /// The UUID its own random made (`Mth.createInsecureUUID`), for the server
    /// to keep unless a save gives one: an arrow's at construction, another
    /// kind's when it is shot (`shoot_own`), which is the same stream since
    /// nothing else draws from it between.
    pub uuid: Option<[i32; 4]>,
    /// What `entity_size` answered for its standing pose and vanilla size (`EntityEvent.Size`):
    /// `dims` and `bounds` use it while it holds.
    pub size_answer: Option<crate::pose::SizeAnswer>,
}
/// A new projectile's own random (`Entity.random`) and the UUID its first two
/// draws make (`Mth.createInsecureUUID`).
pub fn new_own_random() -> (horizon_core::random::EntityRandom, [i32; 4]) {
    let mut random = horizon_core::random::EntityRandom::own(crate::random_source::entity());
    let uuid = crate::save::insecure_uuid(&mut random);
    (random, uuid)
}
/// `AdventureModePredicate.CODEC`'s admitted saved/component form: one
/// block predicate compound, or a nonempty list of them. Anything else
/// (a scalar, an empty list) decodes to no predicate.
pub fn can_break_predicate(tag: &horizon_core::nbt::Tag) -> Option<horizon_core::nbt::Tag> {
    use horizon_core::nbt::Tag;
    match tag {
        Tag::Compound(_) => Some(tag.clone()),
        Tag::List(list)
            if !list.is_empty() && list.iter().all(|p| matches!(p, Tag::Compound(_))) =>
        {
            Some(tag.clone())
        }
        _ => None,
    }
}
/// `ThrownEnderpearl.isAllowedToTeleportOwner(owner, level)` for an owner in
/// the pearl's own dimension: vanilla reaches
/// `LivingEntity.isAlive() && !LivingEntity.isSleeping()` (bytecode 26-45) and
/// returns false otherwise, so a pearl whose owner died or went to bed is
/// discarded where it lands: no teleport, no 5 damage, no endermite roll.
pub fn owner_can_take_pearl(alive: bool, sleeping: bool) -> bool {
    alive && !sleeping
}
/// What a projectile struck this tick.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Hit {
    None,
    Block {
        pos: [i32; 3],
        at: Vec3,
        face: [i32; 3],
    },
    Entity {
        who: Who,
        at: Vec3,
    },
}

/// Where `CollisionGetter.clipIncludingBorder` stops a ray on the world
/// border: a hit whose `BlockHitResult.isWorldBorderHit` is true.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BorderStop {
    /// `WorldBorder.clampVec3ToBound` of the clip's end.
    pub at: Vec3,
    /// `BlockPos.containing(at)`.
    pub block: BlockPos,
    /// `Direction.getApproximateNearest` of the travel.
    pub face: Direction,
}

impl crate::entity_rules::EntityRules for Projectile {
    fn is_no_gravity(&self) -> bool {
        self.no_gravity
    }
    /// Each projectile class's `getDefaultGravity`.
    fn get_default_gravity(&self) -> f64 {
        match &self.kind {
            ProjectileKind::Arrow { .. } | ProjectileKind::Trident { .. } => 0.05,
            ProjectileKind::SmallFireball
            | ProjectileKind::LargeFireball { .. }
            | ProjectileKind::DragonFireball
            | ProjectileKind::WitherSkull { .. } => 0.0,
            ProjectileKind::LlamaSpit => 0.06,
            // `ThrownExperienceBottle.getDefaultGravity` is 0.07.
            ProjectileKind::ExperienceBottle => 0.07,
            ProjectileKind::Potion { .. } => 0.05,
            ProjectileKind::ShulkerBullet { .. } => 0.04,
            _ => 0.03,
        }
    }
}
/// `AbstractHurtingProjectile.applyInertia` / `ThrowableProjectile.applyInertia`:
/// four bubble particles at `position - movement * 0.25`, moving with `movement`.
pub fn water_bubble_at(position: [f64; 3], movement: [f64; 3]) -> ([f64; 3], [f64; 3]) {
    (
        [
            position[0] - movement[0] * 0.25,
            position[1] - movement[1] * 0.25,
            position[2] - movement[2] * 0.25,
        ],
        movement,
    )
}
/// The chicken variant a thrown egg stack carries: its explicit
/// `minecraft:chicken/variant` component, else its item's default (egg
/// temperate, blue egg cold, brown egg warm). An explicit removal
/// (`!minecraft:chicken/variant`) leaves the hatchling its temperate default.
pub fn egg_chicken_variant(stack: &crate::items::ItemStack) -> u8 {
    let named = stack
        .extra
        .as_ref()
        .and_then(|d| d.other("minecraft:chicken/variant"))
        .and_then(|t| match t {
            horizon_core::nbt::Tag::String(s) => s.to_string().ok(),
            _ => None,
        });
    // A removed component resolves to absent, not to the item default.
    let removed = stack
        .extra
        .as_ref()
        .is_some_and(|d| d.other("!minecraft:chicken/variant").is_some());
    let name = named.as_deref().unwrap_or(if removed {
        "temperate"
    } else {
        match &*stack.item {
            "minecraft:blue_egg" => "cold",
            "minecraft:brown_egg" => "warm",
            _ => "temperate",
        }
    });
    crate::mobs::finalize::variant_index(crate::mobs::Species::Chicken, name)
}
/// A stack's `minecraft:can_break` component as a projectile predicate
/// (`Projectile.applyImplicitComponents`): the component's own tag, when it
/// is one a predicate codec would read.
pub fn can_break_from_stack(stack: &crate::items::ItemStack) -> Option<horizon_core::nbt::Tag> {
    stack
        .data()
        .and_then(|d| d.other("minecraft:can_break"))
        .and_then(can_break_predicate)
}
impl Projectile {
    /// Vanilla `[width, height, eye_height]` from `self.kind`.
    pub fn vanilla_dims(&self) -> [f32; 3] {
        let size = self.kind.size() as f32;
        [size, size, self.kind.eye_height() as f32]
    }
    /// Effective `[width, height, eye_height]`, applying a holding `entity_size` answer.
    pub fn dims(&self) -> [f32; 3] {
        let vanilla = self.vanilla_dims();
        self.size_answer
            .and_then(|answer| answer.holds(mod_api::Pose::Standing, vanilla))
            .unwrap_or(vanilla)
    }
    pub fn width(&self) -> f32 {
        self.dims()[0]
    }
    pub fn height(&self) -> f32 {
        self.dims()[1]
    }
    pub fn eye_height(&self) -> f64 {
        let vanilla = self.vanilla_dims();
        self.size_answer
            .and_then(|answer| answer.holds(mod_api::Pose::Standing, vanilla))
            .map_or_else(|| self.kind.eye_height(), |[_, _, e]| f64::from(e))
    }
    /// `Entity.getBoundingBox`: its type's square box standing on its position,
    /// a wind charge's 0.15 lower (`AbstractWindCharge.makeBoundingBox`), or the
    /// `entity_size` answer while it holds.
    pub fn bounds(&self) -> Aabb {
        self.bounds_at(self.position)
    }
    /// This projectile's box standing at p (makeBoundingBox).
    fn bounds_at(&self, p: Vec3) -> Aabb {
        let [w, h, _] = self.dims();
        let (half, height) = (f64::from(w) / 2.0, f64::from(h));
        let bottom = match self.kind {
            ProjectileKind::WindCharge | ProjectileKind::BreezeWindCharge => {
                p.y - f64::from(0.15_f32)
            }
            _ => p.y,
        };
        Aabb::new(
            Vec3::new(p.x - half, bottom, p.z - half),
            Vec3::new(p.x + half, bottom + height, p.z + half),
        )
    }
    /// Projectile.checkLeftOwner: the owner is left once this projectile's box at the given
    /// position, widened along its motion and inflated by one block, meets no box of its owner
    /// (here the target box of the owner or of its vehicle). Vanilla runs it in Projectile.tick
    /// after the move, so it governs the next tick's search; a shulker bullet's and a llama's spit's
    /// runs before theirs.
    fn refresh_left_owner(&mut self, w: &impl ProjectileWorld, at: Vec3) {
        if self.left_owner {
            return;
        }
        let Some(owner) = self.collision_owner() else {
            self.left_owner = true;
            return;
        };
        let owner_box = w
            .targets()
            .iter()
            .find(|(who, _)| *who == owner)
            .map(|(_, b)| *b);
        let expanded = self
            .bounds_at(at)
            .expand_towards(self.velocity)
            .inflate(Vec3::new(1.0, 1.0, 1.0));
        self.left_owner = owner_box.is_none_or(|b| !expanded.intersects(b));
    }
    /// The collision target of the owner, independent of living damage credit.
    pub fn collision_owner(&self) -> Option<Who> {
        self.owner_vehicle.map(Who::Mob).or(self.owner)
    }
    pub fn new(kind: ProjectileKind, position: Vec3, owner: Option<Who>) -> Self {
        let kind_is_arrow = matches!(
            kind,
            ProjectileKind::Arrow { .. } | ProjectileKind::Trident { .. }
        );
        // `Fireball.defineSynchedData`: DATA_ITEM_STACK starts as a fire charge.
        let item = kind
            .is_item_fireball()
            .then(|| crate::items::ItemStack::new("minecraft:fire_charge", 1));
        // `AbstractWindCharge`'s constructors set it to 0.
        let acceleration = if matches!(
            kind,
            ProjectileKind::WindCharge | ProjectileKind::BreezeWindCharge
        ) {
            0.0
        } else {
            0.1
        };
        let no_deflect_ticks = if matches!(kind, ProjectileKind::WindCharge) {
            5
        } else {
            0
        };
        // An arrow keeps its own random (`Entity.random`) for its later draws.
        let (random, uuid) = new_own_random();
        Self {
            attachment_lifetime: Default::default(),
            join: Default::default(),
            id: 0,
            egg_variant: None,
            kind,
            owner,
            owner_vehicle: None,
            owner_uuid: None,
            target_uuid: None,
            guest: None,
            position,
            previous: position,
            velocity: Vec3::ZERO,
            yaw: 0.0,
            pitch: 0.0,
            previous_yaw: 0.0,
            previous_pitch: 0.0,
            age: 0,
            stuck: false,
            stuck_speed: Vec3::ZERO,
            left_owner: false,
            has_been_shot: false,
            can_break: None,
            shoot_event: None,
            fire_destroyed: false,
            put_out: (None, Vec::new()),
            hit_border: false,
            lava_destroyed: false,
            height_removed: false,
            bonus: Default::default(),
            acceleration,
            needs_sync: false,
            no_deflect_ticks,
            ender_pearl_ticket_timer: 0,
            last_deflected_by: None,
            bubble_surfaces: Vec::new(),
            touching_water: false,
            touching_lava: false,
            no_gravity: false,
            on_ground: false,
            support: Default::default(),
            fire_ticks: 0,
            // Entity.random: seeded unpredictably, the position stands in.
            random: OwnRandom(random),
            air_supply: 300,
            has_visual_fire: false,
            fall_distance: 0.0,
            block_contact_fall_distances: None,
            synced_fire: false,
            item,
            arrow: kind_is_arrow.then(|| Box::new(crate::arrows::ArrowState::new())),
            uuid: Some(uuid),
            size_answer: None,
        }
    }
    /// Entity box (`EntityType.sized` cube of `kind.size()`), as `bounds`.
    pub fn aabb(&self) -> Aabb {
        self.bounds()
    }
    /// `Entity.random`.
    pub fn entity_random(&mut self) -> &mut horizon_core::random::EntityRandom {
        &mut self.random.0
    }
    /// `Projectile.deflect(deflection, by, newOwner, byAttack, power)` on the
    /// server, for every caller: gameplay and a mod's handle. A wind charge
    /// in its first five ticks refuses with no change and no draw
    /// (`WindCharge.deflect`). Otherwise the turn (its draw from this
    /// projectile's random), then the new owner, then `onDeflection`: a
    /// hurting projectile's acceleration power is 0.1 by an attack, else
    /// halved. A turn also sets `needsSync`, and the rotation `REVERSE` adds
    /// goes to `yRotO` too. Returns whether it deflected.
    pub fn deflect(
        &mut self,
        turn: Turn,
        power: [f64; 3],
        owner: OwnerFields,
        by_attack: bool,
    ) -> bool {
        if self.no_deflect_ticks > 0 {
            return false;
        }
        let velocity = self.velocity;
        let turned = turn.apply(velocity, power, self.entity_random());
        if let Some((velocity, rotation)) = turned {
            self.velocity = velocity;
            self.yaw += rotation;
            self.previous_yaw += rotation;
            self.needs_sync = true;
        }
        // `ShulkerBullet.tick` turns the bullet (`rotateTowardsMovement(0.5F)`)
        // after `hitTargetOrDeflectSelf`, so a deflection in its tick is
        // followed by the turn, from the reversed motion.
        if !by_attack && matches!(self.kind, ProjectileKind::ShulkerBullet { .. }) {
            self.rotate_towards_movement(0.5);
        }
        (self.owner, self.owner_uuid, self.guest) = owner;
        self.owner_vehicle = None;
        self.on_deflection(by_attack);
        true
    }
    /// The entity random from now on (`Entity.random`): a probe's fixture
    /// seeds it.
    pub fn with_entity_random(mut self, random: horizon_core::random::EntityRandom) -> Self {
        self.random.0 = random;
        self
    }
    /// The shooter's bow enchantments; Piercing sets its pierce level. Flame's
    /// `projectile_spawned` ignite runs once the arrow is in the level
    /// (`Projectile.applyOnProjectileSpawned`).
    pub fn set_bonus(&mut self, bonus: crate::mobs::gear::ArrowBonus) {
        if let Some(a) = self.arrow.as_mut() {
            a.pierce = bonus.pierce.min(127) as u8;
        }
        self.bonus = bonus;
    }
    /// `AbstractArrow.isCritArrow`.
    pub fn critical(&self) -> bool {
        matches!(
            self.kind,
            ProjectileKind::Arrow { critical: true, .. }
                | ProjectileKind::Trident { critical: true }
        )
    }
    pub fn set_critical(&mut self, value: bool) {
        match &mut self.kind {
            ProjectileKind::Arrow { critical, .. } | ProjectileKind::Trident { critical } => {
                *critical = value;
            }
            _ => {}
        }
    }
    /// `AbstractArrow.tick`: critical streaks and submerged bubble trails.
    pub fn arrow_trail(
        &self,
        water: bool,
    ) -> Vec<(crate::particles::ParticleType, [f64; 3], [f64; 3])> {
        use crate::particles::ParticleType;
        let mut trail = Vec::new();
        if self.stuck || !self.is_arrow() {
            return trail;
        }
        let (p, v) = (self.position, self.velocity);
        if water {
            let drag = f64::from(0.6f32);
            let speed = [v.x * drag, v.y * drag, v.z * drag];
            let at = [
                p.x - speed[0] * 0.25,
                p.y - speed[1] * 0.25,
                p.z - speed[2] * 0.25,
            ];
            for _ in 0..4 {
                trail.push((ParticleType::Bubble, at, speed));
            }
        }
        if matches!(self.kind, ProjectileKind::Arrow { critical: true, .. }) {
            for i in 0..4 {
                let t = i as f64 / 4.0;
                trail.push((
                    ParticleType::Crit,
                    [p.x + v.x * t, p.y + v.y * t, p.z + v.z * t],
                    [-v.x, -v.y + 0.2, -v.z],
                ));
            }
        }
        trail
    }
    pub fn is_arrow(&self) -> bool {
        matches!(self.kind, ProjectileKind::Arrow { .. })
    }
    /// A `ThrowableProjectile`: snowballs, eggs, ender pearls, potions, a
    /// content mod's thrown item and a llama's spit. They are the projectiles
    /// that apply the effects of the blocks they fly through
    /// (`ThrowableProjectile.tick` calls `applyEffectsFromBlocks`), which an
    /// `AbstractHurtingProjectile` — a fireball, a wind charge, a skull — does
    /// not.
    pub fn is_thrown(&self) -> bool {
        matches!(
            self.kind,
            ProjectileKind::Snowball
                | ProjectileKind::IceBall
                | ProjectileKind::Egg
                | ProjectileKind::EnderPearl
                | ProjectileKind::LlamaSpit
                | ProjectileKind::Potion(..)
                | ProjectileKind::Thrown(_)
        )
    }
    /// Whether it is a `SpectralArrow` (its own entity type): a spectral
    /// arrow's pickup item, or the glowing effect a dispenser shoots with.
    pub fn is_spectral_arrow(&self) -> bool {
        let ProjectileKind::Arrow { effect, .. } = &self.kind else {
            return false;
        };
        effect.is_some_and(|(id, _)| id == "minecraft:glowing")
            || self
                .arrow
                .as_ref()
                .is_some_and(|a| a.spectral || &*a.pickup_item.item == "minecraft:spectral_arrow")
    }
    /// Its entity type id (`minecraft:spectral_arrow` for a spectral arrow,
    /// else its kind's id).
    pub fn entity_type(&self) -> &'static str {
        if self.is_spectral_arrow() {
            "minecraft:spectral_arrow"
        } else {
            self.kind.id()
        }
    }
    /// `Arrow.ID_EFFECT_COLOR` (`updateColor`): `PotionContents.getColor` of
    /// the contents the arrow carries, from its pickup item, else the effect a
    /// stray, bogged or parched adds; -1 while they are
    /// `PotionContents.EMPTY` (a colour and a custom effect alone make them
    /// nonempty, with no potion id at all).
    pub fn arrow_effect_color(&self) -> i32 {
        let ProjectileKind::Arrow { effect, .. } = &self.kind else {
            return -1;
        };
        if self.is_spectral_arrow() {
            return -1;
        }
        // `PotionContents.getColor` already carries the alpha a
        // `custom_color` was given, as vanilla syncs it. Any arrow item's
        // contents count, as `updateColor` reads the pickup stack.
        let contents = self.arrow.as_ref().and_then(|a| a.potion_color());
        // One added effect is one custom effect: its own colour, opaque.
        let added = || crate::brewing::effect(effect.as_ref()?.0);
        contents
            .or_else(|| added().map(|e| e.shown_color() | 0xFF00_0000))
            .map_or(-1, |color| color as i32)
    }
    pub fn is_fireball(&self) -> bool {
        matches!(
            self.kind,
            ProjectileKind::SmallFireball
                | ProjectileKind::LargeFireball { .. }
                | ProjectileKind::DragonFireball
                | ProjectileKind::WitherSkull { .. }
        )
    }
    /// `EntityRenderer.getBlockLightLevel` for a projectile: the renderer's
    /// own override wins (`ShulkerBulletRenderer` returns 15, as the fireball
    /// renderers do), and the base class draws anything `isOnFire` at 15
    /// whatever the level says. `None` keeps the level's block light; the sky
    /// light is never overridden.
    pub fn block_light_override(&self) -> Option<u8> {
        (self.is_fireball()
            || self.on_fire()
            || matches!(self.kind, ProjectileKind::ShulkerBullet { .. }))
        .then_some(15)
    }
    /// `EntityRenderer.getPackedLightCoords` lights an entity from the block
    /// its `getLightProbePosition` is in, which is `getEyePosition`: the eye
    /// height of its box over `getPosition(partialTick)`, so the frame's
    /// position rather than this tick's, and not the cell its feet rest in.
    pub fn light_probe_y(&self, partial: f64) -> f64 {
        self.previous.y + (self.position.y - self.previous.y) * partial + self.kind.eye_height()
    }
    pub fn water_bubbles(&self) -> Option<([f64; 3], [f64; 3])> {
        if !self.touching_water {
            return None;
        }
        // ThrowableProjectile.tick applies gravity, then applyInertia reads
        // that movement. AbstractHurtingProjectile.applyInertia reads the
        // movement it already has: fireballs, wither skulls and wind charges
        // have no gravity step before the bubbles.
        let hurting = self.is_hurting();
        let throwable = matches!(
            self.kind,
            ProjectileKind::Snowball
                | ProjectileKind::IceBall
                | ProjectileKind::Egg
                | ProjectileKind::EnderPearl
                | ProjectileKind::Potion(..)
                | ProjectileKind::ExperienceBottle
                | ProjectileKind::Thrown(_)
        );
        let movement = if hurting {
            [self.velocity.x, self.velocity.y, self.velocity.z]
        } else if throwable {
            [
                self.velocity.x,
                self.velocity.y - self.get_gravity(),
                self.velocity.z,
            ]
        } else {
            return None;
        };
        let at = [self.position.x, self.position.y, self.position.z];
        Some(water_bubble_at(at, movement))
    }
    /// `Projectile.getMovementToShoot`: also used by a firework rocket,
    /// whose spread follows the motion and lifetime on its own stream.
    pub fn movement_to_shoot(
        random: &mut horizon_core::random::EntityRandom,
        dir: [f64; 3],
        speed: f32,
        uncertainty: f32,
    ) -> Vec3 {
        let dir = Vec3::new(dir[0], dir[1], dir[2]).normalize();
        let spread = 0.017_227_5 * f64::from(uncertainty);
        Vec3::new(
            (dir.x + random.triangle(0.0, spread)) * f64::from(speed),
            (dir.y + random.triangle(0.0, spread)) * f64::from(speed),
            (dir.z + random.triangle(0.0, spread)) * f64::from(speed),
        )
    }
    /// Projectile.shoot: normalized direction plus triangular noise, times speed.
    pub fn shoot(
        &mut self,
        random: &mut horizon_core::random::EntityRandom,
        dir: [f64; 3],
        speed: f32,
        uncertainty: f32,
    ) {
        self.velocity = Self::movement_to_shoot(random, dir, speed, uncertainty);
        self.needs_sync = true;
        self.update_rotation();
    }
    /// The UUID a loaded or summoned projectile keeps (`Entity.load`): the
    /// tag's, else the one its own random made. The constructor makes that
    /// random either way, so a kind that makes it at the shot makes it here.
    pub fn own_uuid(&mut self, tag_uuid: Option<[i32; 4]>) -> [i32; 4] {
        let own = self.uuid.take().unwrap_or_else(|| new_own_random().1);
        tag_uuid.unwrap_or(own)
    }
    /// `Projectile.shoot` from the projectile's own random, after its UUID's
    /// draws: an arrow's, or for another kind one made now.
    pub fn shoot_own(&mut self, dir: [f64; 3], speed: f32, uncertainty: f32) {
        let mut random = self.random.0.clone();
        self.shoot(&mut random, dir, speed, uncertainty);
        self.random.0 = random;
    }
    /// Projectile.shootFromRotation for player throws, from the projectile's
    /// own random (`shoot_own`).
    pub fn shoot_from_rotation(
        &mut self,
        pitch: f32,
        yaw: f32,
        offset: f32,
        speed: f32,
        uncertainty: f32,
        source_velocity: Vec3,
        source_on_ground: bool,
    ) {
        use horizon_core::geometry::trig::{DEG_TO_RAD, cos, sin};
        let (p, y, o) = (
            f64::from(pitch * DEG_TO_RAD),
            f64::from(yaw * DEG_TO_RAD),
            f64::from((pitch + offset) * DEG_TO_RAD),
        );
        let dir = [
            f64::from(-sin(y) * cos(p)),
            f64::from(-sin(o)),
            f64::from(cos(y) * cos(p)),
        ];
        self.shoot_own(dir, speed, uncertainty);
        self.velocity = Vec3::new(
            self.velocity.x + source_velocity.x,
            self.velocity.y
                + if source_on_ground {
                    0.0
                } else {
                    source_velocity.y
                },
            self.velocity.z + source_velocity.z,
        );
    }
    /// `AbstractHurtingProjectile(type, x, y, z, direction, level)`: movement
    /// along the direction at the acceleration power. `snapTo` keeps the new
    /// entity's rotation (0, 0); `rotateTowardsMovement` turns it from there.
    pub fn fireball(
        kind: ProjectileKind,
        position: Vec3,
        owner: Option<Who>,
        dir: [f64; 3],
    ) -> Self {
        let mut p = Self::new(kind, position, owner);
        let len = (dir[0] * dir[0] + dir[1] * dir[1] + dir[2] * dir[2])
            .sqrt()
            .max(1.0e-9);
        p.velocity = Vec3::new(dir[0] / len * 0.1, dir[1] / len * 0.1, dir[2] / len * 0.1);
        p
    }
    /// `AbstractHurtingProjectile(type, mob, direction, level)` ends with
    /// `setRot(mob.getYRot(), mob.getXRot())`: a mob's fireball starts with
    /// its shooter's angles (`setRot` takes both % 360, `setXRot` clamps the
    /// pitch to +-90), not its motion's. `yRotO`/`xRotO` stay as `snapTo` left
    /// them.
    pub fn shot_by(mut self, yaw: f32, pitch: f32) -> Self {
        self.yaw = yaw % 360.0;
        self.pitch = (pitch % 360.0).clamp(-90.0, 90.0);
        self
    }
    /// `AbstractArrow(type, mob, level, pickupItemStack, ...)`: the stack the
    /// arrow (or a mob's trident) was shot as, with the implicit components it
    /// carries applied (`Projectile.canBreak` from `minecraft:can_break`).
    /// Only an arrow-family projectile applies them, as vanilla's
    /// `AbstractArrow` constructor does; a throwable or hurting projectile
    /// dispensed from the same stack (`set_thrown_stack`) never does.
    pub fn set_arrow_item(&mut self, item: &crate::items::ItemStack) {
        if let Some(a) = self.arrow.as_mut() {
            a.set_item(item);
            self.can_break = can_break_from_stack(item);
        }
    }
    /// `Snowball(level, owner, stack)` / `ThrownEgg(level, owner, stack)` /
    /// `ThrownEnderpearl(level, owner, stack)` /
    /// `ThrownExperienceBottle(level, owner, stack)`: the stack it is thrown
    /// or dispensed as (`ThrowableItemProjectile.setItem`), which its break
    /// crumbs and its drawing read back, and for an egg the variant its
    /// hatchlings get. The other kinds keep no stack here.
    pub fn set_thrown_stack(&mut self, stack: &crate::items::ItemStack) {
        match self.kind {
            ProjectileKind::Egg => {
                self.egg_variant = Some(egg_chicken_variant(stack));
                self.set_thrown_item(stack);
            }
            ProjectileKind::Snowball
            | ProjectileKind::IceBall
            | ProjectileKind::EnderPearl
            | ProjectileKind::ExperienceBottle
            | ProjectileKind::Thrown(_) => self.set_thrown_item(stack),
            _ => {}
        }
    }
    /// `ThrowableItemProjectile.getDefaultItem`: the item a thrown kind
    /// flies as until it is given one. A mod's type flies as its own item;
    /// the vanilla kinds' entity ids are their items' ids (`minecraft:egg`
    /// the item egg, `minecraft:ender_pearl` the item ender pearl, and so
    /// on). None for the kinds that are no `ThrowableItemProjectile` (a
    /// thrown potion keeps its stack in its kind instead).
    pub fn thrown_default_item(&self) -> Option<&'static str> {
        match &self.kind {
            ProjectileKind::Snowball
            | ProjectileKind::IceBall
            | ProjectileKind::Egg
            | ProjectileKind::EnderPearl
            | ProjectileKind::ExperienceBottle => Some(self.kind.id()),
            ProjectileKind::Thrown(t) => Some(t.item),
            _ => None,
        }
    }
    /// `Entity.position` while it hurts what it hit, which `DamageSource.getSourcePosition`
    /// answers: where it hit. `LlamaSpit.tick` hits before it moves, `ShulkerBullet.tick`
    /// after its whole step.
    pub fn hit_source_position(&self) -> [f64; 3] {
        let at = match self.kind {
            ProjectileKind::LlamaSpit => self.previous,
            ProjectileKind::ShulkerBullet { .. } => self.previous.add_vector(self.velocity),
            _ => self.position,
        };
        [at.x, at.y, at.z]
    }
    /// Whether the carried stack is not the kind's default item (or carries
    /// components, or is not one of it): a server syncs it as
    /// `ThrowableItemProjectile.DATA_ITEM_STACK`, a plain one being the
    /// client's default already.
    pub fn thrown_stack_differs_from_default(&self) -> bool {
        let Some(default) = self.thrown_default_item() else {
            return false;
        };
        self.item
            .as_ref()
            .is_some_and(|i| &*i.item != default || i.count != 1 || i.extra.is_some())
    }
    /// `ThrowableItemProjectile.getItem`: the stack it was thrown, loaded
    /// or synced as, and its kind's own item (`getDefaultItem`) until it
    /// was given one. None for the kinds that are no
    /// `ThrowableItemProjectile` (a thrown potion keeps its stack in its
    /// kind instead).
    pub fn thrown_stack(&self) -> Option<crate::items::ItemStack> {
        let default = self.thrown_default_item()?;
        Some(
            self.item
                .clone()
                .unwrap_or_else(|| crate::items::ItemStack::new(default, 1)),
        )
    }
    /// `Entity.applyComponentsFromItemStack`'s `Projectile` slice
    /// (`applyImplicitComponentIfPresent(CAN_BREAK)`): an arrow-family
    /// projectile made from an item stack takes the stack's `can_break`
    /// component as its break predicate. `AbstractArrow`'s pickup
    /// constructor calls it on the ammo stack; the throwable and fireball
    /// constructors do not, so only arrow-family spawns call this.
    pub fn apply_can_break_from_stack(&mut self, stack: &crate::items::ItemStack) {
        self.can_break = can_break_from_stack(stack);
    }
    /// `ThrowableItemProjectile.setItem`: one of the stack, which the save
    /// writes back as `Item`.
    pub fn set_thrown_item(&mut self, stack: &crate::items::ItemStack) {
        let mut stack = stack.clone();
        stack.count = 1;
        self.item = Some(stack);
    }
    /// `Fireball.setItem`: the item a fireball is drawn as. An empty stack
    /// puts the default fire charge back, anything else is kept as a single
    /// one (`copyWithCount(1)`); a kind that is no `Fireball` has no item.
    pub fn set_item(&mut self, stack: crate::items::ItemStack) {
        if !self.kind.is_item_fireball() {
            return;
        }
        let mut stack = if stack.count == 0 || &*stack.item == "minecraft:air" {
            crate::items::ItemStack::new("minecraft:fire_charge", 1)
        } else {
            stack
        };
        stack.count = 1;
        self.item = Some(stack);
    }
    /// The item of the projectile's one slot: `AbstractArrow.getSlot(0)`, the stack picking it up
    /// gives, and `Fireball.getSlot(0)`, the item it is drawn as. None for the other projectiles,
    /// which have no slot.
    pub fn slot_item(&self) -> Option<&crate::items::ItemStack> {
        if self.kind.is_item_fireball() {
            return self.item.as_ref();
        }
        self.arrow.as_deref().map(|a| &a.pickup_item)
    }
    /// Sets [`Self::slot_item`]; false when it has no slot. `Fireball.setItem`, and
    /// `AbstractArrow.setPickupItemStack`: an empty stack puts the entity type's own item back
    /// (`getDefaultPickupItem`), and the arrow keeps its type, whatever it holds. `effect` is the
    /// tipped arrow's lasting effect from its item.
    pub fn set_slot_item(
        &mut self,
        stack: Option<crate::items::ItemStack>,
        effect: impl FnOnce(&crate::items::ItemStack) -> Option<(&'static str, i32)>,
    ) -> bool {
        if self.slot_item().is_none() {
            return false;
        }
        if self.kind.is_item_fireball() {
            self.set_item(
                stack.unwrap_or_else(|| crate::items::ItemStack::new("minecraft:air", 0)),
            );
            return true;
        }
        let spectral = self.is_spectral_arrow();
        let stack = stack.unwrap_or_else(|| crate::items::ItemStack::new(self.entity_type(), 1));
        if let ProjectileKind::Arrow { effect: held, .. } = &mut self.kind {
            *held = effect(&stack);
        }
        if let Some(a) = self.arrow.as_mut() {
            a.spectral = spectral;
            a.pickup_item = stack;
        }
        true
    }
}

crate::impl_joined!(Projectile);
horizon_mod_runtime::impl_attachment_lifetime!(Projectile);

#[cfg(test)]
const UNTARGETED_BULLET: ProjectileKind = ProjectileKind::ShulkerBullet {
    target: None,
    dir: None,
    steps: 0,
    delta: [0.0; 3],
    seed: 0,
};

#[cfg(test)]
mod arrow_color_tests;
#[cfg(test)]
mod can_hit_entity_tests;
#[cfg(test)]
mod deflect_tests;
#[cfg(test)]
mod enchanted_arrow_order_tests;
#[cfg(test)]
mod pearl_owner_tests;
#[cfg(test)]
mod render_light_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod trail_tests;
