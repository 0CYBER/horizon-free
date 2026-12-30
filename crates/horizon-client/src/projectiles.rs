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
    /// The destroying hurt was lava's (`Entity.lavaHurt` after `LAVA_IGNITE`),
    /// so the caller also plays its generic burn sound. Reset with
    /// [`Self::fire_destroyed`]'s tick.
    lava_destroyed: bool,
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
/// The world a projectile flies through: block ray clipping, water, and
/// the boxes of entities it could hit.
/// The speed multiplier `makeStuckInBlock` gives an entity in block `name`
/// (`WebBlock.entityInside`, `PowderSnowBlock.entityInside`), if any.
pub fn stuck_speed_of(name: &str) -> Option<Vec3> {
    match name {
        "minecraft:cobweb" => Some(Vec3::new(0.25, f64::from(0.05_f32), 0.25)),
        "minecraft:powder_snow" => Some(Vec3::new(f64::from(0.9_f32), 1.5, f64::from(0.9_f32))),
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
    /// [`put_out_by`](crate::block_contact::put_out_by) in this world.
    fn put_out_by(
        &self,
        _from: Vec3,
        _to: Vec3,
        _bounds: Aabb,
        _fall_distance: f64,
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
/// Direction steps by 3D data value: down, up, north, south, west, east.
pub const STEPS: [[i32; 3]; 6] = [
    [0, -1, 0],
    [0, 1, 0],
    [0, 0, -1],
    [0, 0, 1],
    [-1, 0, 0],
    [1, 0, 0],
];
fn axis_of(d: u8) -> u8 {
    match d {
        0 | 1 => 1,
        2 | 3 => 2,
        _ => 0,
    }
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
            lava_destroyed: false,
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
    /// `Entity.isOnFire`. `WitherSkull.isOnFire` and `ShulkerBullet.isOnFire`
    /// always return false.
    pub fn on_fire(&self) -> bool {
        !matches!(
            self.kind,
            ProjectileKind::WitherSkull { .. } | ProjectileKind::ShulkerBullet { .. }
        ) && (self.fire_ticks > 0 || self.synced_fire)
    }
    /// `Entity.igniteForTicks`: the longer fire wins.
    pub fn ignite_for_ticks(&mut self, ticks: i32) {
        if self.fire_ticks < ticks {
            self.fire_ticks = ticks;
        }
    }
    /// `Entity.clearFire`: it counts from below zero, which `on_fire` reads as out.
    pub fn clear_fire(&mut self) {
        self.fire_ticks = self.fire_ticks.min(0);
    }
    /// `Entity.igniteForSeconds`: an arrow keeps its fire in its
    /// `AbstractArrow` state, every other kind in its own.
    pub fn ignite_for_seconds(&mut self, seconds: f32) {
        match self.arrow.as_mut() {
            Some(a) => a.ignite_for_seconds(seconds),
            None => self.ignite_for_ticks((seconds * 20.0).floor() as i32),
        }
    }
    /// `Entity.baseTick` counts down active fire after block effects, for the
    /// kinds whose tick applies the blocks' effects before `Projectile.tick`
    /// (`ThrowableProjectile`, `AbstractHurtingProjectile`). `LlamaSpit` and
    /// `ShulkerBullet` run the base tick first instead ([`Self::fire_base_tick`]),
    /// and llama spit never applies block effects. The two item fireballs then
    /// renew their own flame in `AbstractHurtingProjectile.tick`.
    fn fire_tick(&mut self, w: &impl ProjectileWorld, from: Vec3, client_side: bool) {
        if !(self.is_throwable_projectile() || self.is_hurting_projectile()) {
            return;
        }
        let previous_fire_ticks = self.fire_ticks;
        if self.in_fire(w) {
            // BaseFireBlock.fireIgnite: a non-player counts up to zero before
            // it can catch fire again.
            if self.fire_ticks < 0 {
                self.fire_ticks += 1;
            }
            if self.fire_ticks >= 0 {
                self.ignite_for_ticks(160);
            }
        }
        self.touching_lava = w.in_lava(self.bounds());
        if self.touching_lava {
            // LavaFluid.entityInside's LAVA_IGNITE (`Entity.lavaIgnite`, 15 s).
            // Its lava hurt does nothing to these kinds (`Projectile.hurtServer`
            // only marks them hurt, a hurting projectile's refuses it outright).
            self.ignite_for_ticks(300);
        }
        // `isOnFire`, false for a skull.
        let can_burn = !client_side && !matches!(self.kind, ProjectileKind::WitherSkull { .. });
        let was_burning = can_burn && previous_fire_ticks > 0;
        if can_burn && self.fire_ticks > 0 {
            let fall = (self.block_contact_fall_distances).map_or(self.fall_distance, |f| f.before);
            self.put_out.1 = w.put_out_by(from, self.position, self.bounds(), fall);
        }
        if !self.put_out.1.is_empty() || w.in_water(self.bounds()) {
            self.clear_fire();
        }
        if was_burning && self.fire_ticks <= 0 {
            // Entity.playEntityOnFireExtinguishedSound.
            let random = self.entity_random();
            self.put_out.0 = Some(1.6 + (random.next_float() - random.next_float()) * 0.4);
        }
        let sync_fire = !client_side;
        let burning =
            self.fire_ticks > 0 && !matches!(self.kind, ProjectileKind::WitherSkull { .. });
        if sync_fire && !burning && self.fire_ticks <= previous_fire_ticks {
            // Entity.applyEffectsFromBlocks resets fire immunity when the entity
            // is not burning and no block ignited it. A skull always reports
            // isOnFire=false, even when its saved remainingFireTicks is positive.
            self.fire_ticks = 0;
        }
        if self.fire_ticks > 0 {
            self.fire_ticks -= 1;
        }
        if sync_fire {
            // Entity.setSharedFlagOnFire runs before the fireball's own ignition.
            self.synced_fire = self.fire_ticks > 0 || self.has_visual_fire;
        }
        if self.kind.is_item_fireball() {
            self.ignite_for_ticks(20);
        }
    }
    /// `Entity.baseTick`'s fire step for the kinds whose tick calls
    /// `Projectile.tick` before moving (`LlamaSpit`, `ShulkerBullet`): on-fire
    /// damage at every 20th remaining tick (held in lava), then the countdown,
    /// then the shared on-fire flag. Returns true when the damage destroyed
    /// the projectile: `ShulkerBullet.hurtServer` discards a bullet for any
    /// damage (an `Invulnerable` bullet included, its hurt reads no immunity),
    /// while llama spit's `Projectile.hurtServer` only marks it hurt. The lava
    /// hold reads `Entity.isInLava` (`!firstTick && isInFluid(LAVA)`): a
    /// projectile that has not ticked yet (`age` 0, as `tick_inner` has not
    /// raised it) is never in lava for the hold, so a first-tick bullet in
    /// lava burns up before it moves instead of after.
    fn fire_base_tick(&mut self, w: &impl ProjectileWorld, client_side: bool) -> bool {
        if client_side {
            // `Entity.baseTick` off a server level only clears the fire; the
            // synced flag rides the server's packets.
            self.clear_fire();
            return false;
        }
        let mut destroyed = false;
        if self.fire_ticks > 0 {
            if self.fire_ticks % 20 == 0
                && (self.age == 0 || !w.in_lava(self.bounds()))
                && matches!(self.kind, ProjectileKind::ShulkerBullet { .. })
            {
                destroyed = true;
            }
            self.fire_ticks -= 1;
        }
        self.synced_fire = self.fire_ticks > 0 || self.has_visual_fire;
        if destroyed {
            self.fire_destroyed = true;
        }
        destroyed
    }
    /// `Entity.applyEffectsFromBlocks` for a shulker bullet, after its move:
    /// a fire block or lava ignites it and its hurt (`inFire`, `lavaHurt`)
    /// destroys it, water extinguishes it, and otherwise its fire is reset —
    /// a bullet always reports `isOnFire` false, so the reset runs unless a
    /// block ignited it this tick. Returns true when a hurt destroyed it.
    fn fire_bullet_effects(&mut self, w: &impl ProjectileWorld, client_side: bool) -> bool {
        let previous_fire_ticks = self.fire_ticks;
        if self.in_fire(w) {
            // BaseFireBlock.fireIgnite, then its `runAfter` hurt.
            if self.fire_ticks < 0 {
                self.fire_ticks += 1;
            }
            if self.fire_ticks >= 0 {
                self.ignite_for_ticks(160);
            }
            if !client_side {
                self.fire_destroyed = true;
                return true;
            }
        }
        if w.in_lava(self.bounds()) {
            // LavaFluid's LAVA_IGNITE, then `lavaHurt` in its `runAfter`.
            self.ignite_for_ticks(300);
            if !client_side {
                self.fire_destroyed = true;
                self.lava_destroyed = true;
                return true;
            }
        }
        if w.in_water(self.bounds()) {
            self.clear_fire();
        }
        if !client_side && self.fire_ticks <= previous_fire_ticks {
            self.fire_ticks = 0;
        }
        false
    }
    /// Drain this tick's fire destruction: the caller plays the bullet's
    /// hurt sound and particles (`ShulkerBullet.hurtServer`).
    pub fn take_fire_destroyed(&mut self) -> bool {
        std::mem::take(&mut self.fire_destroyed)
    }
    /// Drain what put the fire out this tick: the extinguish sound's pitch, and the powder
    /// snow and cauldrons that did it.
    pub fn take_put_out(&mut self) -> (Option<f32>, Vec<BlockPos>) {
        std::mem::take(&mut self.put_out)
    }
    /// Drain whether this tick's destroying hurt was lava's: the caller then
    /// also plays `Entity.lavaHurt`'s generic burn sound.
    pub fn take_lava_destroyed(&mut self) -> bool {
        std::mem::take(&mut self.lava_destroyed)
    }
    /// `Entity.checkInsideBlocks`: the blocks under the box, deflated by 1e-7
    /// so a box sitting exactly on a block boundary is not inside it.
    fn in_fire(&self, w: &impl ProjectileWorld) -> bool {
        let b = self.bounds().deflate(Vec3::new(1.0e-7, 1.0e-7, 1.0e-7));
        let (lo, hi) = (b.min_position(), b.max_position());
        for x in (lo.x).floor() as i32..=(hi.x).floor() as i32 {
            for y in (lo.y).floor() as i32..=(hi.y).floor() as i32 {
                for z in (lo.z).floor() as i32..=(hi.z).floor() as i32 {
                    if w.ignites([x, y, z]) {
                        return true;
                    }
                }
            }
        }
        false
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
    /// The angles along the motion as `Projectile.shoot` sets them:
    /// `(float)(Mth.atan2(..) * Mth.RAD_TO_DEG)`, the table `Mth.atan2` and the
    /// float `180 / pi`, not the exact ones.
    fn update_rotation(&mut self) {
        use horizon_core::geometry::trig::atan2_degrees;
        let v = self.velocity;
        let sd = (v.x * v.x + v.z * v.z).sqrt();
        self.yaw = atan2_degrees(v.x, v.z);
        self.pitch = atan2_degrees(v.y, sd);
        // `Projectile.shoot` ends with `yRotO = getYRot(); xRotO = getXRot()`:
        // a freshly shot projectile interpolates from the rotation it was
        // aimed along, not from where it was created.
        self.previous_yaw = self.yaw;
        self.previous_pitch = self.pitch;
    }
    /// `ProjectileUtil.rotateTowardsMovement`: eases the rotation from the
    /// previous tick's towards the movement by `t`.
    fn rotate_towards_movement(&mut self, t: f32) {
        let v = self.velocity;
        if v.x * v.x + v.y * v.y + v.z * v.z == 0.0 {
            return;
        }
        let horizontal = (v.x * v.x + v.z * v.z).sqrt();
        let y_rot = horizon_core::geometry::trig::atan2_degrees(v.z, v.x) + 90.0;
        let x_rot = horizon_core::geometry::trig::atan2_degrees(horizontal, v.y) - 90.0;
        // Shift the old angles by whole turns so the lerp takes the shortest
        // way; the shifted old angles are what rendering interpolates from.
        while x_rot - self.previous_pitch < -180.0 {
            self.previous_pitch -= 360.0;
        }
        while x_rot - self.previous_pitch >= 180.0 {
            self.previous_pitch += 360.0;
        }
        while y_rot - self.previous_yaw < -180.0 {
            self.previous_yaw -= 360.0;
        }
        while y_rot - self.previous_yaw >= 180.0 {
            self.previous_yaw += 360.0;
        }
        self.pitch = self.previous_pitch + t * (x_rot - self.previous_pitch);
        self.yaw = self.previous_yaw + t * (y_rot - self.previous_yaw);
    }
    /// `AbstractHurtingProjectile`: fireballs, wither skulls, dragon fireballs
    /// and wind charges ease towards their motion with `rotateTowardsMovement`.
    fn is_hurting_projectile(&self) -> bool {
        self.is_fireball()
            || matches!(
                self.kind,
                ProjectileKind::WindCharge | ProjectileKind::BreezeWindCharge
            )
    }
    /// The kinds whose tick turns them with `Projectile.updateRotation`: a
    /// `ThrowableProjectile` (the thrown kinds and the experience bottle) and
    /// llama spit.
    fn turns_with_update_rotation(&self) -> bool {
        self.is_thrown() || self.kind == ProjectileKind::ExperienceBottle
    }
    /// `Projectile.updateRotation`: a fifth of the way (`lerpRotation`) from
    /// the rotation the tick started with toward the motion's direction.
    fn turn_towards_movement(&mut self) {
        use horizon_core::geometry::trig::atan2_degrees;
        let v = self.velocity;
        let x_rot = atan2_degrees(v.y, v.horizontal_distance());
        let y_rot = atan2_degrees(v.x, v.z);
        self.pitch = crate::arrows::lerp_rotation(self.previous_pitch, x_rot);
        self.yaw = crate::arrows::lerp_rotation(self.previous_yaw, y_rot);
    }
    /// `Entity.setOldPosAndRot`: where the renderer interpolates from.
    pub fn set_old_pos_and_rot(&mut self) {
        self.previous = self.position;
        self.previous_yaw = self.yaw;
        self.previous_pitch = self.pitch;
    }
    /// `Entity.noPhysics` on the arrow part, with the synced flag a client
    /// reads (`AbstractArrow`'s entity-data flags, bit 1): the tracker sends
    /// them again on the next tick. False for a projectile with no arrow part.
    pub fn set_no_physics(&mut self, no_physics: bool) -> bool {
        let Some(arrow) = self.arrow.as_mut() else {
            return false;
        };
        arrow.no_physics = no_physics;
        self.needs_sync = true;
        true
    }
    /// `Entity.move(PISTON)`: the position only; `release_after_piston` follows
    /// (`AbstractArrow.move`).
    pub fn move_by_piston(&mut self, movement: Vec3) {
        self.position = self.position.add_vector(movement);
        self.needs_sync = true;
    }
    pub fn piston_release_bounds(&self) -> Option<Aabb> {
        let arrow = self.arrow.as_ref()?;
        if !arrow.in_ground || arrow.no_physics {
            return None;
        }
        Some(Aabb::new(self.position, self.position).inflate(Vec3::new(0.06, 0.06, 0.06)))
    }
    pub fn release_after_piston(&mut self, no_block_collision: bool) {
        let Some(arrow) = self.arrow.as_mut() else {
            return;
        };
        if arrow.in_ground && !arrow.no_physics && no_block_collision {
            self.velocity = start_falling_velocity(self.velocity, &mut self.random.0);
            arrow.in_ground = false;
            arrow.life = 0;
            self.stuck = false;
            self.needs_sync = true;
        }
    }
    /// `PistonMovingBlockEntity.moveCollidedEntities` on a slime block: the
    /// velocity along the axis. The piston's move after it (`AbstractArrow.move`)
    /// is what takes a stuck arrow out, with `startFalling`'s random damping.
    pub fn piston_slime_bounce(&mut self, movement: Direction) {
        self.velocity = horizon_world::piston_push::bounce_velocity(movement, self.velocity);
        self.needs_sync = true;
    }
    /// `ShulkerBullet.<init>(level, owner, target, invalidStartAxis)`: a
    /// shulker's bullet at `at`, the centre of its owner's box
    /// (`owner.getBoundingBox().getCenter()`), toward `target`, first leaving
    /// along an axis other than the one it is attached on.
    pub fn shulker_bullet(
        w: &impl ProjectileWorld,
        at: Vec3,
        owner: Who,
        target: Who,
        attach_axis: u8,
        seed: u64,
    ) -> Self {
        let mut p = Self::new(
            ProjectileKind::ShulkerBullet {
                target: Some(target),
                dir: Some(1),
                steps: 0,
                delta: [0.0; 3],
                seed,
            },
            at,
            Some(owner),
        );
        p.select_next_move(w, Some(attach_axis));
        p
    }
    fn bullet_random(&mut self, bound: i32) -> i32 {
        let ProjectileKind::ShulkerBullet { seed, .. } = &mut self.kind else {
            return 0;
        };
        // xorshift64*: the bullet's own random stream.
        *seed ^= *seed >> 12;
        *seed ^= *seed << 25;
        *seed ^= *seed >> 27;
        let v = seed.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 33;
        (v % bound.max(1) as u64) as i32
    }
    fn block_pos(&self) -> [i32; 3] {
        [
            self.position.x.floor() as i32,
            self.position.y.floor() as i32,
            self.position.z.floor() as i32,
        ]
    }
    fn target_box(&self, w: &impl ProjectileWorld) -> Option<Aabb> {
        let ProjectileKind::ShulkerBullet {
            target: Some(target),
            ..
        } = self.kind
        else {
            return None;
        };
        w.targets()
            .iter()
            .find(|(who, _)| *who == target)
            .map(|(_, b)| *b)
    }
    /// `ShulkerBullet.selectNextMoveDirection`.
    fn select_next_move(&mut self, w: &impl ProjectileWorld, excluded: Option<u8>) {
        let (target, y_offset) = match self.target_box(w) {
            Some(b) => {
                let (lo, hi) = (b.min_position(), b.max_position());
                let half = (hi.y - lo.y) * 0.5;
                let c = [(lo.x + hi.x) / 2.0, lo.y + half, (lo.z + hi.z) / 2.0];
                (c.map(|v| v.floor() as i32), half)
            }
            None => {
                let p = self.block_pos();
                ([p[0], p[1] - 1, p[2]], 0.5)
            }
        };
        let mut goal = [
            f64::from(target[0]) + 0.5,
            f64::from(target[1]) + y_offset,
            f64::from(target[2]) + 0.5,
        ];
        let mut selection = None;
        let centre = [
            f64::from(target[0]) + 0.5,
            f64::from(target[1]) + 0.5,
            f64::from(target[2]) + 0.5,
        ];
        let d2 = (0..3)
            .map(|i| ([self.position.x, self.position.y, self.position.z][i] - centre[i]).powi(2))
            .sum::<f64>();
        if d2 >= 4.0 {
            let cur = self.block_pos();
            let mut options = Vec::new();
            let step = |d: u8| {
                let s = STEPS[d as usize];
                [cur[0] + s[0], cur[1] + s[1], cur[2] + s[2]]
            };
            for (axis, (lo, hi)) in [(0u8, (4u8, 5u8)), (1, (0, 1)), (2, (2, 3))] {
                if excluded == Some(axis) {
                    continue;
                }
                let i = axis as usize;
                if cur[i] < target[i] && w.empty(step(hi)) {
                    options.push(hi);
                } else if cur[i] > target[i] && w.empty(step(lo)) {
                    options.push(lo);
                }
            }
            let mut pick = self.bullet_random(6) as u8;
            if options.is_empty() {
                let mut i = 5;
                while !w.empty(step(pick)) && i > 0 {
                    pick = self.bullet_random(6) as u8;
                    i -= 1;
                }
            } else {
                pick = options[self.bullet_random(options.len() as i32) as usize];
            }
            let s = STEPS[pick as usize];
            goal = [
                self.position.x + f64::from(s[0]),
                self.position.y + f64::from(s[1]),
                self.position.z + f64::from(s[2]),
            ];
            selection = Some(pick);
        }
        let d = [
            goal[0] - self.position.x,
            goal[1] - self.position.y,
            goal[2] - self.position.z,
        ];
        let len = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
        let delta = if len == 0.0 {
            [0.0; 3]
        } else {
            d.map(|v| v / len * 0.15)
        };
        let steps_next = 10 + self.bullet_random(5) * 10;
        if let ProjectileKind::ShulkerBullet {
            dir,
            steps,
            delta: dl,
            ..
        } = &mut self.kind
        {
            *dir = selection;
            *dl = delta;
            *steps = steps_next;
        }
    }
    /// `ShulkerBullet.tick`.
    fn tick_bullet(&mut self, w: &impl ProjectileWorld, impact: bool) -> (bool, Hit) {
        let target = self.target_box(w);
        // `ShulkerBullet.tick` runs `Projectile.tick` first: before it steers,
        // and the hit search below already uses the answer.
        self.refresh_left_owner(w, self.position);
        let ProjectileKind::ShulkerBullet { delta, .. } = &mut self.kind else {
            return (false, Hit::None);
        };
        if target.is_some() {
            for d in delta.iter_mut() {
                *d = (*d * 1.025).clamp(-1.0, 1.0);
            }
            let dl = *delta;
            let v = self.velocity;
            self.velocity = Vec3::new(
                v.x + (dl[0] - v.x) * 0.2,
                v.y + (dl[1] - v.y) * 0.2,
                v.z + (dl[2] - v.z) * 0.2,
            );
        } else {
            // `Entity.applyGravity`: `getGravity` is 0 under NoGravity.
            self.velocity.y -= crate::entity_rules::EntityRules::get_gravity(self);
        }
        let from = self.position;
        let to = from.add_vector(self.velocity);
        let block = w.clip(from, to);
        let end = block.map_or(to, |b| b.0);
        let margin = self.hit_margin();
        let mut best: Option<(Who, Vec3, f64)> = None;
        for (who, b) in w.targets() {
            if !self.target_allowed(*who) {
                continue;
            }
            if let Some(at) = b.inflate(Vec3::new(margin, margin, margin)).clip(from, end) {
                let d = (at.x - from.x).powi(2) + (at.y - from.y).powi(2) + (at.z - from.z).powi(2);
                if best.is_none_or(|bb| d < bb.2) {
                    best = Some((*who, at, d));
                }
            }
        }
        if impact && let Some((who, at, _)) = best {
            self.position = at;
            return (false, Hit::Entity { who, at });
        }
        if impact && let Some((at, pos, face)) = block {
            self.position = at;
            return (false, Hit::Block { pos, at, face });
        }
        self.position = to;
        // `ProjectileUtil.rotateTowardsMovement(this, 0.5F)` ends every tick,
        // after the move and after a hit (`deflect` turns a deflected bullet).
        self.rotate_towards_movement(0.5);
        if let Some(b) = target {
            let (dir, steps) = match self.kind {
                ProjectileKind::ShulkerBullet { dir, steps, .. } => (dir, steps),
                _ => (None, 0),
            };
            if steps > 0 {
                let left = steps - 1;
                if let ProjectileKind::ShulkerBullet { steps, .. } = &mut self.kind {
                    *steps = left;
                }
                if left == 0 {
                    self.select_next_move(w, dir.map(axis_of));
                }
            }
            let dir = match self.kind {
                ProjectileKind::ShulkerBullet { dir, .. } => dir,
                _ => None,
            };
            if let Some(d) = dir {
                let p = self.block_pos();
                let s = STEPS[d as usize];
                let axis = axis_of(d);
                let (lo, hi) = (b.min_position(), b.max_position());
                let t = [
                    ((lo.x + hi.x) / 2.0).floor() as i32,
                    lo.y.floor() as i32,
                    ((lo.z + hi.z) / 2.0).floor() as i32,
                ];
                if w.can_stand_on([p[0] + s[0], p[1] + s[1], p[2] + s[2]], self.position.y)
                    || p[axis as usize] == t[axis as usize]
                {
                    self.select_next_move(w, Some(axis));
                }
            }
        }
        (self.position.y >= w.below_world_y(), Hit::None)
    }
    /// AbstractHurtingProjectile.applyInertia, on both server and client.
    pub fn apply_hurting_inertia(&mut self, water: bool) {
        // WitherSkull.getInertia: 0.73 for dangerous skulls.
        // Vanilla returns float inertia and widens it before scaling double motion.
        let inertia = f64::from(match self.kind {
            ProjectileKind::WitherSkull { dangerous: true } => 0.73_f32,
            // AbstractWindCharge.getInertia and getLiquidInertia.
            ProjectileKind::WindCharge | ProjectileKind::BreezeWindCharge => 1.0_f32,
            _ if water => 0.8_f32,
            _ => 0.95_f32,
        });
        let v = self.velocity;
        let len = (v.x * v.x + v.y * v.y + v.z * v.z).sqrt().max(1.0e-9);
        self.velocity = Vec3::new(
            (v.x + v.x / len * self.acceleration) * inertia,
            (v.y + v.y / len * self.acceleration) * inertia,
            (v.z + v.z / len * self.acceleration) * inertia,
        );
    }

    /// One tick: returns whether to keep the projectile and what it hit.
    pub fn tick(&mut self, w: &impl ProjectileWorld) -> (bool, Hit) {
        horizon_threads::work::set_chunk(
            horizon_core::jmath::floor_i32(self.position.x) >> 4,
            horizon_core::jmath::floor_i32(self.position.z) >> 4,
        );
        horizon_threads::work::set_entity(horizon_threads::work::entity_id(self.entity_type()));
        self.tick_with(w, true, false)
    }
    /// One tick of a server's projectile on its client: [`tick`](Self::tick),
    /// whose bubble columns push it on the client too, so a pearl held in a
    /// stasis chamber hovers between the server's updates instead of sinking
    /// and snapping back.
    pub fn tick_remote(&mut self, w: &impl ProjectileWorld) -> (bool, Hit) {
        self.tick_with(w, true, true)
    }
    /// The projectiles whose tick applies the effects of the blocks they moved
    /// through (`applyEffectsFromBlocks`), bubble columns among them:
    /// `ThrowableProjectile`, `AbstractHurtingProjectile` and `ShulkerBullet`.
    /// Arrows push themselves (`arrows::tick`); llama spit applies none.
    pub fn applies_block_effects(&self) -> bool {
        self.is_throwable_projectile()
            || self.is_hurting_projectile()
            || matches!(self.kind, ProjectileKind::ShulkerBullet { .. })
    }
    /// A `ThrowableProjectile`: the thrown kinds but llama spit, a plain
    /// `Projectile` with its own tick.
    fn is_throwable_projectile(&self) -> bool {
        (self.is_thrown() && self.kind != ProjectileKind::LlamaSpit)
            || self.kind == ProjectileKind::ExperienceBottle
    }
    /// `ThrowableProjectile.handleFirstTickBubbleColumn`: a thrown item that
    /// spawns inside a bubble column is pushed by every column block in its box
    /// on its first tick (`findBlocksIn`, the block positions of both corners),
    /// before it has moved through anything.
    fn first_tick_bubble_column(&mut self, w: &impl ProjectileWorld) {
        let b = self.bounds();
        let (lo, hi) = (b.min_position(), b.max_position());
        for x in lo.x.floor() as i32..=hi.x.floor() as i32 {
            for y in lo.y.floor() as i32..=hi.y.floor() as i32 {
                for z in lo.z.floor() as i32..=hi.z.floor() as i32 {
                    if let Some((drag, surface)) = w.bubble_column([x, y, z]) {
                        self.bubble_column_push(drag, surface, [x, y, z]);
                    }
                }
            }
        }
    }
    /// [`honey_slide`] for this projectile; true when it slid, and the caller
    /// resets its fall (an arrow keeps its own).
    pub fn honey_slide(&mut self, pos: [i32; 3]) -> bool {
        let width = self.kind.size();
        honey_slide(self.velocity, self.position, self.on_ground, width, pos)
            .map(|v| self.velocity = v)
            .is_some()
    }
    /// `Projectile.onAboveBubbleColumn` / `onInsideBubbleColumn`: unlike
    /// `Entity`'s, a projectile's pushes are not clamped. `ThrownEnderpearl`
    /// overrides both with `Entity`'s clamped handlers, which is what lets a
    /// pearl hover at the top of a stasis chamber.
    fn bubble_column_push(&mut self, drag: bool, surface: bool, at: [i32; 3]) {
        if surface {
            self.bubble_surfaces.push(at);
        } else {
            // Projectile.onInsideBubbleColumn's resetFallDistance.
            self.fall_distance = 0.0;
            if let Some(arrow) = self.arrow.as_mut() {
                arrow.fall_distance = 0.0;
            }
        }
        if self.kind == ProjectileKind::EnderPearl {
            crate::motion::BubbleColumn { drag, surface }.push(&mut self.velocity);
            return;
        }
        self.velocity.y += match (drag, surface) {
            (true, _) => -0.03,
            (false, true) => 0.1,
            (false, false) => 0.06,
        };
    }
    /// `applyEffectsFromBlocks`' bubble columns and honey blocks
    /// (`Entity.checkInsideBlocks`): the blocks the box swept through from
    /// `from`, each once. A bubble column pushes when the move was long or the
    /// final box (deflated by 1e-5F) is inside it; honey doesn't read that.
    pub fn bubble_columns_along(&mut self, w: &impl ProjectileWorld, from: Vec3) {
        self.bubble_columns_since(from, |p| w.bubble_column(p), |p| w.honey(p), true);
    }
    /// [`bubble_columns_along`](Self::bubble_columns_along) with the bubble
    /// columns read by `column` and the honey blocks by `honey`, for a move
    /// made by something else: a piston's push applies the block effects too
    /// (`moveEntityByPiston`'s `applyEffectsFromBlocks`). Without `columns`
    /// (an arrow in the ground: `AbstractArrow.onInsideBubbleColumn` returns)
    /// only the honey acts.
    pub fn bubble_columns_since(
        &mut self,
        from: Vec3,
        column: impl Fn([i32; 3]) -> Option<(bool, bool)>,
        honey: impl Fn([i32; 3]) -> bool,
        columns: bool,
    ) {
        let _ = self.sweep_bubbles_and_honey(from, column, honey, columns);
    }

    fn sweep_bubbles_and_honey(
        &mut self,
        from: Vec3,
        column: impl Fn([i32; 3]) -> Option<(bool, bool)>,
        honey: impl Fn([i32; 3]) -> bool,
        columns: bool,
    ) -> Option<BlockPos> {
        let to = self.position;
        let eps = f64::from(1.0e-5_f32);
        let deflated = self.bounds().deflate(Vec3::new(eps, eps, eps));
        let far = from.distance_squared(to) > 0.999_990_000_000_252_6f64 * 0.999_990_000_000_252_6;
        let mut reset_at = None;
        // Each block once, in the sweep's order.
        for p in swept_cells(from, to, deflated) {
            if honey([p.x, p.y, p.z]) {
                // HoneyBlock.doSlideMovement ends with resetFallDistance.
                if self.honey_slide([p.x, p.y, p.z]) {
                    reset_at.get_or_insert(p);
                    self.fall_distance = 0.0;
                    if let Some(arrow) = self.arrow.as_mut() {
                        arrow.fall_distance = 0.0;
                    }
                }
                continue;
            }
            if !columns {
                continue;
            }
            let Some((drag, surface)) = column([p.x, p.y, p.z]) else {
                continue;
            };
            let cell = Aabb::new(
                Vec3::new(f64::from(p.x), f64::from(p.y), f64::from(p.z)),
                Vec3::new(f64::from(p.x + 1), f64::from(p.y + 1), f64::from(p.z + 1)),
            );
            if far || deflated.intersects(cell) {
                if !surface {
                    reset_at.get_or_insert(p);
                }
                self.bubble_column_push(drag, surface, [p.x, p.y, p.z]);
            }
        }
        reset_at
    }
    /// One tick that meets nothing: what `tick` would have done had its hit been
    /// canceled (`ProjectileImpactEvent`). The projectile goes the whole way of its
    /// motion and flies on, with no hit to act on.
    pub fn tick_through(&mut self, w: &impl ProjectileWorld) -> (bool, Hit) {
        self.tick_with(w, false, false)
    }
    fn tick_with(
        &mut self,
        w: &impl ProjectileWorld,
        impact: bool,
        client_side: bool,
    ) -> (bool, Hit) {
        self.fire_destroyed = false;
        self.put_out = Default::default();
        self.lava_destroyed = false;
        self.block_contact_fall_distances = None;
        // LlamaSpit and ShulkerBullet call Projectile.tick before moving;
        // ThrowableProjectile and AbstractHurtingProjectile call it afterwards.
        let base_first = matches!(
            self.kind,
            ProjectileKind::LlamaSpit | ProjectileKind::ShulkerBullet { .. }
        );
        if base_first {
            self.tick_shoot_event();
            // `Projectile.tick`'s base tick, fire step included, before the
            // move: a bullet on-fire damage destroys (before it can move or
            // hit, as vanilla's discarded bullet still goes through the
            // motions but lands on nothing).
            if self.fire_base_tick(w, client_side) {
                return (false, Hit::None);
            }
        }
        self.bubble_surfaces.clear();
        // `ThrowableProjectile.tick` begins with `handleFirstTickBubbleColumn`,
        // before its gravity and inertia, so the push takes the tick's drag
        // with it. A server simulates it too, not only a client.
        if self.age == 0 && self.is_throwable_projectile() {
            self.first_tick_bubble_column(w);
        }
        let from = self.position;
        let was_in_water = self.touching_water;
        let mut result = self.tick_inner(w, impact, client_side);
        if self.applies_block_effects() {
            let before = self.fall_distance;
            let reset_at =
                self.sweep_bubbles_and_honey(from, |p| w.bubble_column(p), |p| w.honey(p), true);
            if !client_side {
                let after_reset = self.update_fall_distance(w, from, was_in_water, base_first);
                self.block_contact_fall_distances = Some(ProjectileContactFall {
                    before,
                    after_reset,
                    reset_at,
                });
            }
        }
        // The block sweep runs at the batch that ticks the projectile
        // (Game::sweep_projectile_inside), where the level host for a part's
        // contact is: this tick's world view is read-only.
        if matches!(self.kind, ProjectileKind::ShulkerBullet { .. }) {
            // `ShulkerBullet.tick` applies the blocks' effects after its move
            // and before its hit lands: a fire or lava hurt discards the
            // bullet, so the hit it computed never happens.
            if self.fire_bullet_effects(w, client_side) {
                result = (false, Hit::None);
            }
        } else if !base_first {
            self.fire_tick(w, from, client_side);
        }
        // LlamaSpit applies no block effects: its base tick already ran.
        self.stuck_tick(w, from);
        if !base_first {
            self.tick_shoot_event();
        }
        // `WindCharge.tick`: counted down after the tick.
        self.no_deflect_ticks = self.no_deflect_ticks.saturating_sub(1);
        result
    }
    /// `Entity.updateFallDistanceAndCheckFallDamage`, after the sweep's block effects.
    /// Returns the distance the same movement would add after a contact reset.
    fn update_fall_distance(
        &mut self,
        w: &impl ProjectileWorld,
        from: Vec3,
        was_in_water: bool,
        base_first: bool,
    ) -> f64 {
        if self.on_ground {
            self.fall_distance = 0.0;
            return 0.0;
        }
        let descent = (from.y - self.position.y).max(0.0);
        if descent > 0.0 {
            self.fall_distance += descent;
        }
        let mut after_reset = descent;
        if self.fall_distance != 0.0 || descent > 0.0 {
            let bounds_at_end = self.bounds();
            // Most projectiles' base tick follows the move. A shulker bullet's base tick
            // has already refreshed its fluid heights at the start of this movement.
            let (in_water, in_lava) = if base_first {
                let bounds_at_start = bounds_at_end.move_by(from.subtract(self.position));
                (w.in_water(bounds_at_start), w.in_lava(bounds_at_start))
            } else {
                (was_in_water, self.touching_lava)
            };
            if in_water || w.crossed_water(from, self.position, bounds_at_end) {
                self.fall_distance *= 0.0;
                after_reset *= 0.0;
            } else if in_lava {
                self.fall_distance *= 0.5;
                after_reset *= 0.5;
            }
        }
        after_reset
    }

    /// The fall state, available once for the game's `checkInsideBlocks` walk.
    pub fn take_block_contact_fall_distances(&mut self) -> Option<ProjectileContactFall> {
        self.block_contact_fall_distances.take()
    }
    /// `Projectile.deflect`, which `WindCharge` refuses while its
    /// `noDeflectTicks` last.
    pub fn deflectable(&self) -> bool {
        self.no_deflect_ticks == 0
    }
    /// `applyEffectsFromBlocks` after the tick's move, for its cobwebs and
    /// powder snow (`makeStuckInBlock`): the last such block its box (deflated
    /// by 1e-5, `checkInsideBlocks`) met between `from` and where it is now
    /// sets `stuck_speed`, which the next block's push (`Entity.move`) spends.
    fn stuck_tick(&mut self, w: &impl ProjectileWorld, from: Vec3) {
        let end = self.bounds();
        let start = end.move_by(from.subtract(self.position));
        let lo = Vec3::new(
            start.min_position().x.min(end.min_position().x) + 1.0e-5,
            start.min_position().y.min(end.min_position().y) + 1.0e-5,
            start.min_position().z.min(end.min_position().z) + 1.0e-5,
        );
        let hi = Vec3::new(
            start.max_position().x.max(end.max_position().x) - 1.0e-5,
            start.max_position().y.max(end.max_position().y) - 1.0e-5,
            start.max_position().z.max(end.max_position().z) - 1.0e-5,
        );
        for x in lo.x.floor() as i32..=hi.x.floor() as i32 {
            for y in lo.y.floor() as i32..=hi.y.floor() as i32 {
                for z in lo.z.floor() as i32..=hi.z.floor() as i32 {
                    if let Some(stuck) = w.stuck_speed([x, y, z]) {
                        self.stuck_speed = stuck;
                    }
                }
            }
        }
    }
    /// The first-tick notification branch of vanilla's base projectile tick.
    /// Arrows own this state in ArrowState and follow their separate tick path.
    fn tick_shoot_event(&mut self) {
        if self.arrow.is_none() && !self.has_been_shot {
            self.has_been_shot = true;
            self.shoot_event = Some(self.position);
        }
    }
    /// Drain the first-tick event for dispatch in the owner's game context.
    pub fn take_shoot_event(&mut self) -> Option<Vec3> {
        self.shoot_event.take()
    }
    /// `ProjectileUtil.computeMargin`: how far the boxes of the entities on
    /// its way grow, from nothing for its first two ticks up to 0.3 at its
    /// eighth (`tickCount`, which `age` counts, is raised before the tick).
    fn hit_margin(&self) -> f64 {
        f64::from(((self.age as i32 - 2) as f32 / 20.0).clamp(0.0, 0.3))
    }
    /// `Projectile.canHitEntity`: the shooter and the vehicle it rides are
    /// refused until the projectile has left them. `AbstractArrow.canHitEntity`
    /// adds one rule, `Player.canHarmPlayer` between a player shooter and a
    /// player target; a projectile that is not an arrow has no such filter, so
    /// it can hit an ally of its shooter.
    pub fn can_hit_entity(
        &self,
        who: Who,
        can_harm_player: impl FnOnce(Option<Who>, Who) -> bool,
    ) -> bool {
        if !self.left_owner && (Some(who) == self.owner || Some(who) == self.collision_owner()) {
            return false;
        }
        self.arrow.is_none() || can_harm_player(self.owner, who)
    }
    /// `Projectile.canHitEntity` alone, for a non-arrow projectile's search.
    fn target_allowed(&self, who: Who) -> bool {
        self.can_hit_entity(who, |_, _| true)
    }
    fn tick_inner(
        &mut self,
        w: &impl ProjectileWorld,
        impact: bool,
        client_side: bool,
    ) -> (bool, Hit) {
        // `AbstractHurtingProjectile.tick`: on the server a hurting
        // projectile in a chunk that is gone is discarded. (Its owner
        // clause never fires: `getOwner()` reads a removed owner as no
        // owner, so the chunk check alone decides, as in vanilla.)
        if self.is_hurting() && !client_side {
            let at = horizon_core::position::BlockPos::containing(self.position);
            if !w.has_chunk_at([at.x, at.y, at.z]) {
                return (false, Hit::None);
            }
        }
        // `Entity.setOldPosAndRot` (the previous position and rotation the
        // renderer interpolates from), kept across the `impact` flag's arrival
        // from #6279.
        self.set_old_pos_and_rot();
        self.age += 1;
        if matches!(self.kind, ProjectileKind::ShulkerBullet { .. }) {
            return self.tick_bullet(w, impact);
        }
        // ThrowableProjectile and AbstractHurtingProjectile.applyInertia read
        // `isInWater` before their move and `Projectile.tick`'s base tick;
        // LlamaSpit.tick runs that base tick first, at the spit's box here.
        let water = if self.kind == ProjectileKind::LlamaSpit {
            w.in_water(self.bounds())
        } else {
            self.touching_water
        };
        match self.kind {
            ProjectileKind::SmallFireball
            | ProjectileKind::LargeFireball { .. }
            | ProjectileKind::DragonFireball
            | ProjectileKind::WitherSkull { .. }
            | ProjectileKind::WindCharge
            | ProjectileKind::BreezeWindCharge => {
                self.apply_hurting_inertia(water);
            }
            // Arrows and tridents tick with `arrows::tick`.
            ProjectileKind::Arrow { .. } | ProjectileKind::Trident { .. } => {}
            // LlamaSpit.tick: gone in water; drag and gravity follow the move.
            ProjectileKind::LlamaSpit => {
                if water {
                    return (false, Hit::None);
                }
            }
            _ => {
                // ThrowableProjectile: gravity, then inertia. Its drag is a
                // float in vanilla (0.8F in water, `getAirDrag` 0.99F), so
                // widens to the double that scales the motion.
                self.velocity.y -= self.get_gravity();
                let inertia = f64::from(if water { 0.8_f32 } else { 0.99_f32 });
                self.velocity = Vec3::new(
                    self.velocity.x * inertia,
                    self.velocity.y * inertia,
                    self.velocity.z * inertia,
                );
            }
        }
        // ThrowableProjectile.tick and LlamaSpit.tick turn with this move's
        // motion, hit or not (a spit's drag and gravity come after).
        if self.turns_with_update_rotation() {
            self.turn_towards_movement();
        }
        // `LlamaSpit.tick` runs `Projectile.tick` before its hit search, which
        // already uses the answer.
        if self.kind == ProjectileKind::LlamaSpit {
            self.refresh_left_owner(w, self.position);
        }
        let from = self.position;
        let to = Vec3::new(
            from.x + self.velocity.x,
            from.y + self.velocity.y,
            from.z + self.velocity.z,
        );
        let block = w.clip(from, to);
        let end = block.map_or(to, |b| b.0);
        // ProjectileUtil.getEntityHitResult: boxes inflated by `computeMargin` along the path.
        let margin = self.hit_margin();
        let mut best: Option<(Who, Vec3, f64)> = None;
        for (who, b) in w.targets() {
            if !self.target_allowed(*who) {
                continue;
            }
            let inflated = b.inflate(Vec3::new(margin, margin, margin));
            if let Some(at) = inflated.clip(from, end) {
                let d = (at.x - from.x).powi(2) + (at.y - from.y).powi(2) + (at.z - from.z).powi(2);
                if best.is_none_or(|bb| d < bb.2) {
                    best = Some((*who, at, d));
                }
            }
        }
        if self.kind != ProjectileKind::LlamaSpit {
            // Projectile.tick's checkLeftOwner runs after the move, at the position it ends at (the
            // hit's location on a hit): the owner is left for the next tick's search once the widened
            // box there meets none of the owner's. A LlamaSpit already had its tick-start check
            // above, before its hit search.
            let end_at = if impact {
                match (&best, &block) {
                    (Some((_, at, _)), _) => *at,
                    (None, Some((at, _, _))) => *at,
                    (None, None) => to,
                }
            } else {
                to
            };
            self.refresh_left_owner(w, end_at);
        }
        // `AbstractHurtingProjectile.tick` turns the projectile
        // (`rotateTowardsMovement(0.2F)`) before it handles a hit, so a hit
        // that leaves it alive (a breeze's deflection, a dragon fireball's own
        // dragon) still has the turn.
        if impact && self.is_hurting_projectile() && (best.is_some() || block.is_some()) {
            self.rotate_towards_movement(0.2);
        }
        // DragonFireball.onHit does nothing for its own owner (`ownedBy`): the
        // selected hit is not replaced by what lies behind it, nothing happens,
        // and the fireball keeps its motion. AbstractHurtingProjectile.tick
        // still moves it to the hit's location, as for any hit that is not a
        // MISS, so it stops there this tick.
        if impact
            && self.kind == ProjectileKind::DragonFireball
            && let Some((who, at, _)) = best
            && self.owner == Some(who)
        {
            self.position = at;
            self.touching_water = w.in_water(self.bounds());
            // No age limit: `DragonFireball` lives until it hits or leaves the world.
            let alive = self.position.y >= w.below_world_y();
            return (alive, Hit::None);
        }
        // LlamaSpit never discards on an entity: `onHitEntity` only hurts, so
        // the spit flies on through what it hit (its block hit discards).
        let spit = self.kind == ProjectileKind::LlamaSpit;
        let spit_hit = best
            .filter(|_| impact && spit)
            .map_or(Hit::None, |(who, at, _)| Hit::Entity { who, at });
        if impact
            && !spit
            && let Some((who, at, _)) = best
        {
            self.position = at;
            return (false, Hit::Entity { who, at });
        }
        if impact
            && !(spit && best.is_some())
            && let Some((at, pos, face)) = block
        {
            // `LlamaSpit.onHitBlock` discards (server side) on any block
            // hit — a world-border hit included, since a spit does not
            // bounce on the border — after the block's own reaction.
            self.position = at;
            return (false, Hit::Block { pos, at, face });
        }
        if self.kind == ProjectileKind::LlamaSpit {
            // `LlamaSpit.tick` after `hitTargetOrDeflectSelf` (whose hurt
            // above still lands): `touchesNoAir` samples the bounding box
            // at the position the tick started from, before the move to
            // `to`, and discards when it touches nothing but non-air.
            let h = 0.125;
            let touches = [-h, h].iter().any(|dx| {
                [-h, h].iter().any(|dy| {
                    [-h, h].iter().any(|dz| {
                        !w.empty([
                            (from.x + dx).floor() as i32,
                            (from.y + dy + h).floor() as i32,
                            (from.z + dz).floor() as i32,
                        ])
                    })
                })
            });
            if touches {
                return (false, spit_hit);
            }
            self.position = to;
            // LlamaSpit.getAirDrag is 0.99F, widened before it scales motion.
            let drag = f64::from(0.99_f32);
            self.velocity = Vec3::new(
                self.velocity.x * drag,
                self.velocity.y * drag - self.get_gravity(),
                self.velocity.z * drag,
            );
            return (self.position.y >= w.below_world_y(), spit_hit);
        }
        self.position = to;
        // `AbstractHurtingProjectile.tick` (fireballs and wind charges) eases towards the motion
        // (`ProjectileUtil.rotateTowardsMovement`); the thrown kinds turned in `tick` above.
        if self.is_hurting_projectile() {
            self.rotate_towards_movement(0.2);
        } else if !self.turns_with_update_rotation() {
            self.update_rotation();
        }
        // Entity.baseTick's updateFluidInteraction, after the move: the fluids
        // it touches now, and their currents push it.
        self.touching_water = w.in_water(self.bounds());
        self.velocity = w.pushed_by_currents(self.bounds(), self.velocity);
        // No kind counts its age: a projectile that meets nothing lives as long
        // as its chunk does. `Entity.onBelowWorld` is the only removal here
        // (the hurting-projectile chunk discard ran at this tick's head).
        let alive = self.position.y >= w.below_world_y();
        (alive, Hit::None)
    }
    /// `IceBall.getDamage`: `ceil(clamp(speed * 1.3, 0, 2.1474836E9))`, the
    /// speed and the product in float as vanilla computes them.
    pub fn ice_ball_damage(&self) -> f32 {
        let v = self.velocity;
        let speed = (v.x * v.x + v.y * v.y + v.z * v.z).sqrt() as f32;
        (speed * 1.3).clamp(0.0, 2.147_483_6e9).ceil()
    }
    /// AbstractArrow.onHitEntity damage: ceil(speed * base) plus crit bonus.
    pub fn arrow_damage(&mut self) -> f32 {
        let ProjectileKind::Arrow { base_damage, .. } = self.kind else {
            return 0.0;
        };
        self.arrow_damage_with_base(base_damage)
    }
    /// Finish an arrow hit after enchantments transform its base damage, before
    /// speed scaling, rounding and the projectile's critical random draw.
    pub fn arrow_damage_with_base(&mut self, base_damage: f64) -> f32 {
        let ProjectileKind::Arrow { critical, .. } = self.kind else {
            return 0.0;
        };
        let v = self.velocity;
        let speed = (v.x * v.x + v.y * v.y + v.z * v.z).sqrt();
        let mut damage = (speed * base_damage).clamp(0.0, f64::from(i32::MAX)).ceil() as i32;
        if critical {
            let bonus = self.random.0.next_int_bound(damage / 2 + 2).unwrap_or(0);
            damage = damage.saturating_add(bonus);
        }
        damage as f32
    }
    /// the item a thrown potion, experience bottle, ender pearl or mod's
    /// type is drawn as with its model (`ThrownItemRenderer`):
    /// `ThrowableItemProjectile.getItem`, the carried stack when one was
    /// set. A pearl with none keeps its kind's sprite (`item_sprite`)
    /// instead, so it is `None` there; the bottle and a mod's type are
    /// drawn as their kind's own item until they carry another.
    pub fn drawn_item(&self) -> Option<crate::items::ItemStack> {
        match &self.kind {
            ProjectileKind::Potion(stack, _) => Some((**stack).clone()),
            ProjectileKind::ExperienceBottle => {
                Some(self.item.clone().unwrap_or_else(|| {
                    crate::items::ItemStack::new("minecraft:experience_bottle", 1)
                }))
            }
            ProjectileKind::EnderPearl => self.item.clone(),
            ProjectileKind::Thrown(t) => Some(
                self.item
                    .clone()
                    .unwrap_or_else(|| crate::items::ItemStack::new(t.item, 1)),
            ),
            _ => None,
        }
    }
    /// The item of a thrown kind drawn as its sprite while it carries no stack.
    pub fn kind_item(&self) -> Option<&'static str> {
        Some(match &self.kind {
            ProjectileKind::Snowball => "minecraft:snowball",
            ProjectileKind::IceBall => "minecraft:ice_ball",
            ProjectileKind::Egg => "minecraft:egg",
            ProjectileKind::EnderPearl => "minecraft:ender_pearl",
            ProjectileKind::SmallFireball | ProjectileKind::LargeFireball { .. } => {
                "minecraft:fire_charge"
            }
            _ => return None,
        })
    }
    /// The item sprite drawn for thrown projectiles (ThrownItemRenderer).
    pub fn item_sprite(&self) -> Option<&'static str> {
        Some(match &self.kind {
            ProjectileKind::Snowball => "item/snowball",
            ProjectileKind::IceBall => "item/ice_ball",
            ProjectileKind::Egg => "item/egg",
            ProjectileKind::EnderPearl => "item/ender_pearl",
            ProjectileKind::SmallFireball | ProjectileKind::LargeFireball { .. } => {
                "item/fire_charge"
            }
            ProjectileKind::Potion(stack, _) => potion_sprite(&stack.item),
            ProjectileKind::ExperienceBottle => "item/experience_bottle",
            ProjectileKind::LlamaSpit => "entity/llama/llama_spit",
            // Drawn as `WindChargeModel` and `ShulkerBulletModel` by the game,
            // a dragon fireball as `DragonFireballRenderer`'s billboard.
            ProjectileKind::DragonFireball
            | ProjectileKind::WindCharge
            | ProjectileKind::BreezeWindCharge
            | ProjectileKind::ShulkerBullet { .. } => return None,
            ProjectileKind::WitherSkull { dangerous: false } => "entity/wither/wither",
            ProjectileKind::WitherSkull { dangerous: true } => "entity/wither/wither_invulnerable",
            // Drawn as their models by the game.
            ProjectileKind::Arrow { .. }
            | ProjectileKind::Trident { .. }
            | ProjectileKind::Thrown(_) => {
                return None;
            }
        })
    }
    /// `ThrownItemRenderer`'s scale for the kind: 3 for a large fireball,
    /// 0.75 for a small one, 1 for the rest.
    pub fn sprite_scale(&self) -> f32 {
        match self.kind {
            ProjectileKind::LargeFireball { .. } => 3.0,
            ProjectileKind::SmallFireball => 0.75,
            _ => 1.0,
        }
    }
}

#[cfg(test)]
const UNTARGETED_BULLET: ProjectileKind = ProjectileKind::ShulkerBullet {
    target: None,
    dir: None,
    steps: 0,
    delta: [0.0; 3],
    seed: 0,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn egg_variant_honors_explicit_removal() {
        use crate::mobs::{Species, finalize::variant_index};
        let mut blue = crate::items::ItemStack::new("minecraft:blue_egg", 1);
        assert_eq!(
            egg_chicken_variant(&blue),
            variant_index(Species::Chicken, "cold")
        );
        let mut data = horizon_items::item_data::StackData::default();
        data.set_other(
            "!minecraft:chicken/variant",
            Some(horizon_core::nbt::Tag::Compound(Default::default())),
        );
        blue.extra = Some(std::sync::Arc::new(data));
        assert_eq!(
            egg_chicken_variant(&blue),
            variant_index(Species::Chicken, "temperate")
        );
    }

    /// `AbstractArrow`'s pickup constructor applies the ammo stack's
    /// `CAN_BREAK` component as the arrow's break predicate
    /// (`Projectile.applyImplicitComponent`); a stack without one, or
    /// with a value the predicate codec cannot read, leaves none. The
    /// drawn (intangible-marked) copy keeps the component, as vanilla
    /// applies components before removing `INTANGIBLE_PROJECTILE`.
    #[test]
    fn an_arrow_spawned_from_a_stack_takes_its_can_break_component() {
        use horizon_core::nbt::Tag;
        let ammo_with = |predicate: Tag| {
            let mut stack = crate::items::ItemStack::new("minecraft:arrow", 1);
            stack
                .data_mut()
                .set_other("minecraft:can_break", Some(predicate));
            stack
        };
        let arrow = |stack: &crate::items::ItemStack| {
            let mut p = Projectile::new(
                ProjectileKind::Arrow {
                    base_damage: 2.0,
                    critical: false,
                    effect: None,
                },
                Vec3::ZERO,
                None,
            );
            p.apply_can_break_from_stack(stack);
            p.can_break.clone()
        };
        let single = Tag::compound([("blocks", Tag::String("minecraft:chorus_flower".into()))]);
        assert_eq!(arrow(&ammo_with(single.clone())), Some(single.clone()));
        assert_eq!(
            arrow(&crate::arrows::drawn_ammo(&ammo_with(single.clone()), true)),
            Some(single)
        );
        let list = Tag::List(vec![Tag::compound([(
            "blocks",
            Tag::String("minecraft:stone".into()),
        )])]);
        assert_eq!(arrow(&ammo_with(list.clone())), Some(list));
        assert_eq!(
            arrow(&crate::items::ItemStack::new("minecraft:arrow", 1)),
            None
        );
        assert_eq!(arrow(&ammo_with(Tag::Int(3))), None);
        assert_eq!(arrow(&ammo_with(Tag::List(vec![]))), None);
    }

    struct Empty(Vec<(Who, Aabb)>);
    impl ProjectileWorld for Empty {
        fn clip(&self, _: Vec3, _: Vec3) -> Option<(Vec3, [i32; 3], [i32; 3])> {
            None
        }
        fn in_water(&self, _: Aabb) -> bool {
            false
        }
        fn targets(&self) -> &[(Who, Aabb)] {
            &self.0
        }
    }
    /// A world whose chunk is gone: the server discard reads it.
    struct Chunkless;
    impl ProjectileWorld for Chunkless {
        fn clip(&self, _: Vec3, _: Vec3) -> Option<(Vec3, [i32; 3], [i32; 3])> {
            None
        }
        fn in_water(&self, _: Aabb) -> bool {
            false
        }
        fn targets(&self) -> &[(Who, Aabb)] {
            &[]
        }
        fn has_chunk_at(&self, _: [i32; 3]) -> bool {
            false
        }
    }
    /// #21117: `AbstractHurtingProjectile.tick` discards a hurting
    /// projectile on the server when its chunk is gone; a client's copy
    /// and a non-hurting projectile tick on.
    #[test]
    fn a_hurting_projectile_in_a_gone_chunk_is_discarded_on_the_server_only() {
        let at = Vec3::new(0.5, 64.0, 0.5);
        let mut server = Projectile::new(ProjectileKind::SmallFireball, at, None);
        assert!(!server.tick(&Chunkless).0);
        let mut client = Projectile::new(ProjectileKind::SmallFireball, at, None);
        assert!(client.tick_remote(&Chunkless).0);
        let mut arrow = Projectile::new(
            ProjectileKind::Arrow {
                base_damage: 2.0,
                critical: false,
                effect: None,
            },
            at,
            None,
        );
        assert!(arrow.tick(&Chunkless).0);
    }
    /// Water filled with one kind of bubble column, as in a stasis chamber.
    struct Column {
        drag: bool,
        surface: bool,
    }
    impl ProjectileWorld for Column {
        fn clip(&self, _: Vec3, _: Vec3) -> Option<(Vec3, [i32; 3], [i32; 3])> {
            None
        }
        fn in_water(&self, _: Aabb) -> bool {
            true
        }
        fn targets(&self) -> &[(Who, Aabb)] {
            &[]
        }
        fn bubble_column(&self, _: [i32; 3]) -> Option<(bool, bool)> {
            Some((self.drag, self.surface))
        }
    }
    /// A column of honey blocks at x 5, z 10, y 200..=209.
    struct Honey;
    impl ProjectileWorld for Honey {
        fn clip(&self, _: Vec3, _: Vec3) -> Option<(Vec3, [i32; 3], [i32; 3])> {
            None
        }
        fn in_water(&self, _: Aabb) -> bool {
            false
        }
        fn targets(&self) -> &[(Who, Aabb)] {
            &[]
        }
        fn honey(&self, p: [i32; 3]) -> bool {
            p[0] == 5 && p[2] == 10 && (200..=209).contains(&p[1])
        }
    }
    /// `HoneyBlock.entityInside` from `applyEffectsFromBlocks`: a snowball
    /// falling beside honey, 0.6 east of its centre (outside the inset shape,
    /// inside the cell), slides at `getNewDeltaY(-0.05)`, its horizontal
    /// scaled by `-0.05 / getOldDeltaY`. The slide resets the saved fall before
    /// this tick's descent is added back. Slow or distant shots keep their motion.
    /// Expected values from the Java server's `projectile honey slide` group.
    #[test]
    fn a_snowball_beside_honey_slides_down_it() {
        let snowball = |x: f64, velocity: Vec3| {
            let mut p = Projectile::new(ProjectileKind::Snowball, Vec3::new(x, 209.0, 10.5), None);
            p.velocity = velocity;
            p.fall_distance = 5.0;
            p.tick_through(&Honey);
            (p.velocity, p.fall_distance)
        };
        assert_eq!(
            snowball(6.1, Vec3::new(0.0, -0.5, 0.0)),
            (
                Vec3::new(0.0, -0.12740000247955321, 0.0),
                0.5247000050544841
            )
        );
        assert_eq!(
            snowball(6.1, Vec3::new(0.1, -0.6, 0.05)).0,
            Vec3::new(
                0.008896020724866017,
                -0.12740000247955321,
                0.004448010362433009
            )
        );
        let air = f64::from(0.99_f32);
        assert_eq!(
            snowball(6.1, Vec3::ZERO).0,
            Vec3::new(0.0, -0.03 * air, 0.0)
        );
        // Its box (0.25 wide) no longer reaches the honey's cell.
        assert_eq!(
            snowball(6.2, Vec3::new(0.0, -0.5, 0.0)).0,
            Vec3::new(0.0, (-0.5 - 0.03) * air, 0.0)
        );
    }
    /// `HoneyBlock.isSlidingDown` slides only when `dx + 1.0E-7 > overlap` or
    /// `dz + 1.0E-7 > overlap`, so at exact equality nothing slides, and a
    /// hair further out it does.
    #[test]
    fn honey_slides_only_strictly_past_the_overlap() {
        let overlap = 0.4375 + f64::from(0.25_f32 / 2.0);
        let falling = Vec3::new(0.0, -0.5, 0.0);
        // Honey at x -1 (centre -0.5): beside it x is near 0.0625, fine
        // enough in f64 to land `dx + 1.0E-7` exactly on the overlap.
        let honey = [-1, 209, 10];
        let at = |x| honey_slide(falling, Vec3::new(x, 209.0, 10.5), false, 0.25, honey);
        let edge = (0..4096)
            .map(|step| f64::from_bits((overlap - 0.5 - 1.0e-7).to_bits() - 2048 + step))
            .find(|&x| (-0.5 - x).abs() + 1.0e-7 == overlap)
            .expect("an x at exact equality");
        assert_eq!(at(edge), None);
        assert!(at(edge + 1.0e-9).is_some());
    }
    /// A pearl resting in the water of a column, past its first tick.
    fn resting_pearl() -> Projectile {
        let mut p = Projectile::new(ProjectileKind::EnderPearl, Vec3::new(0.5, 100.2, 0.5), None);
        p.age = 5;
        p.touching_water = true;
        p
    }
    #[test]
    fn a_pearl_in_a_bubble_column_is_pushed_after_it_moves() {
        // ThrowableProjectile.tick: gravity 0.03, the water drag 0.8F, the
        // move, then applyEffectsFromBlocks' BubbleColumnBlock.entityInside:
        // ThrownEnderpearl.onInsideBubbleColumn adds 0.06 (-0.03 dragging
        // down) and onAboveBubbleColumn 0.1 at the surface, once a tick.
        let drag = f64::from(0.8_f32);
        for (column, push) in [
            (
                Column {
                    drag: false,
                    surface: false,
                },
                0.06,
            ),
            (
                Column {
                    drag: false,
                    surface: true,
                },
                0.1,
            ),
            (
                Column {
                    drag: true,
                    surface: false,
                },
                -0.03,
            ),
            (
                Column {
                    drag: true,
                    surface: true,
                },
                -0.03,
            ),
        ] {
            let mut p = resting_pearl();
            p.tick_remote(&column);
            assert_eq!(p.position.y, 100.2 + -0.03 * drag, "the move comes first");
            assert_eq!(
                p.velocity.y,
                -0.03 * drag + push,
                "drag {} surface {}",
                column.drag,
                column.surface
            );
        }
    }
    #[test]
    fn a_new_pearl_takes_its_first_bubble_column_push_before_gravity() {
        // ThrowableProjectile.handleFirstTickBubbleColumn on the first tick,
        // before gravity, then the air drag 0.99F (not yet touching water),
        // then the push after the move.
        let mut p = Projectile::new(ProjectileKind::EnderPearl, Vec3::new(0.5, 100.2, 0.5), None);
        p.tick_remote(&Column {
            drag: false,
            surface: false,
        });
        let air = f64::from(0.99_f32);
        assert_eq!(p.velocity.y, (0.06 - 0.03) * air + 0.06);
    }
    /// `ThrowableProjectile.handleFirstTickBubbleColumn` on a server: the tick
    /// a snowball is shot in pushes it by the column it spawned in, before its
    /// gravity and the air drag, and only on that first tick. The client path
    /// (`tick_remote`) had it and the host's did not, so a throwable in a bubble
    /// column rose for a guest and sank for the host. Every tick then ends with
    /// `applyEffectsFromBlocks`, whose columns push it again after the move.
    #[test]
    fn a_throwable_spawned_in_a_bubble_column_is_pushed_on_its_first_tick() {
        let air = f64::from(0.99_f32);
        for (column, push) in [
            (
                Column {
                    drag: false,
                    surface: false,
                },
                0.06,
            ),
            (
                Column {
                    drag: false,
                    surface: true,
                },
                0.1,
            ),
            (
                Column {
                    drag: true,
                    surface: false,
                },
                -0.03,
            ),
        ] {
            let mut p = Projectile::new(ProjectileKind::Snowball, Vec3::new(0.5, 100.5, 0.5), None);
            p.tick(&column);
            assert_eq!(
                p.velocity.y,
                (push - 0.03) * air + push,
                "drag {} surface {}",
                column.drag,
                column.surface
            );
            p.velocity = Vec3::ZERO;
            p.tick(&column);
            // The box is in the column's water after the first move, so the
            // drag is `getWaterDrag`'s 0.8F; the first tick's own scan is not
            // run again, only the push of the blocks the move went through.
            assert_eq!(
                p.velocity.y,
                -0.03 * f64::from(0.8_f32) + push,
                "drag {} surface {}",
                column.drag,
                column.surface
            );
        }
        // A kind that is no `ThrowableProjectile` has no first-tick scan: a
        // hurting projectile is pushed only by the blocks its move went through
        // (`AbstractHurtingProjectile.tick`'s `applyEffectsFromBlocks`): its
        // 1-block box spans two column blocks.
        let mut p = Projectile::new(
            ProjectileKind::LargeFireball { power: 1 },
            Vec3::new(0.5, 100.5, 0.5),
            None,
        );
        p.tick(&Column {
            drag: false,
            surface: false,
        });
        assert_eq!(p.velocity.y, 0.12);
    }
    /// `ThrownEnderpearl` overrides the bubble column handlers with `Entity`'s
    /// clamped ones (`handleOnInsideBubbleColumn`: at least -0.3 dragging down,
    /// at most 0.7 rising; `handleOnAboveBubbleColumn`: at least -0.9), where
    /// any other projectile's push is unclamped. A pearl thrown hard into a
    /// column is caught; a snowball keeps its speed.
    #[test]
    fn a_fast_pearl_in_a_bubble_column_is_clamped_like_an_entity() {
        let water = f64::from(0.8_f32);
        let tick = |kind, velocity: f64, drag, surface| {
            let mut p = Projectile::new(kind, Vec3::new(0.5, 100.2, 0.5), None);
            p.age = 5;
            p.touching_water = true;
            p.velocity = Vec3::new(0.0, velocity, 0.0);
            p.tick_remote(&Column { drag, surface });
            p.velocity.y
        };
        assert_eq!(tick(ProjectileKind::EnderPearl, -1.5, true, false), -0.3);
        assert_eq!(tick(ProjectileKind::EnderPearl, -1.5, true, true), -0.9);
        assert_eq!(tick(ProjectileKind::EnderPearl, 2.0, false, false), 0.7);
        // The snowball's move sweeps its box through three column blocks
        // (y 98..=100 falling, 100..=102 rising), each pushing it once.
        assert_eq!(
            tick(ProjectileKind::Snowball, -1.5, true, false),
            -1.53 * water - 0.03 - 0.03 - 0.03
        );
        assert_eq!(
            tick(ProjectileKind::Snowball, 2.0, false, false),
            1.97 * water + 0.06 + 0.06 + 0.06
        );
    }
    #[test]
    fn a_pearl_outside_any_bubble_column_only_falls() {
        let mut p = resting_pearl();
        p.tick_remote(&Empty(vec![]));
        assert_eq!(p.velocity.y, -0.03 * f64::from(0.8_f32));
    }
    #[test]
    fn piston_move_releases_a_stuck_arrow_with_start_falling_velocity() {
        let mut p = Projectile::new(
            ProjectileKind::Arrow {
                base_damage: 2.0,
                critical: false,
                effect: None,
            },
            Vec3::new(0.5, 100.0, 0.5),
            None,
        );
        p.velocity = Vec3::new(1.0, -2.0, 3.0);
        p.stuck = true;
        p.arrow.as_mut().unwrap().in_ground = true;
        let mut random = p.random.0.clone();
        let expected = start_falling_velocity(p.velocity, &mut random);

        p.move_by_piston(Vec3::new(0.5, 0.0, 0.0));
        assert!(p.piston_release_bounds().is_some());
        p.release_after_piston(false);
        assert!(p.arrow.as_ref().unwrap().in_ground);
        assert_eq!(p.velocity, Vec3::new(1.0, -2.0, 3.0));

        p.release_after_piston(true);
        let arrow = p.arrow.as_ref().unwrap();
        assert!(!arrow.in_ground);
        assert_eq!(p.velocity, expected);
        assert!(!p.stuck);
        assert!(p.needs_sync);
        assert!(p.piston_release_bounds().is_none());
    }

    #[test]
    fn first_tick_shoot_event_uses_base_tick_position_and_saved_flag() {
        let w = Empty(vec![]);
        for kind in [ProjectileKind::Snowball, ProjectileKind::LlamaSpit] {
            let start = Vec3::new(0.0, 100.0, 0.0);
            let mut p = Projectile::new(kind.clone(), start, None);
            p.velocity = Vec3::new(1.0, 0.0, 0.0);
            p.tick(&w);
            let expected = if kind == ProjectileKind::LlamaSpit {
                start
            } else {
                p.position
            };
            assert!(p.has_been_shot);
            assert_eq!(p.take_shoot_event(), Some(expected));
            assert_eq!(p.take_shoot_event(), None);
            p.tick(&w);
            assert_eq!(p.take_shoot_event(), None);
            let mut saved = Projectile::new(kind, start, None);
            saved.has_been_shot = true;
            saved.tick(&w);
            assert_eq!(saved.take_shoot_event(), None);
        }
    }

    #[test]
    fn ice_ball_damage_is_its_speed_times_1_3_rounded_up() {
        // IceBall.getDamage: Mth.ceil(clamp(length * 1.3F, 0, Integer.MAX_VALUE)).
        for (velocity, expected) in [
            (Vec3::new(0.0, 0.0, 0.0), 0.0),
            (Vec3::new(0.5, 0.0, 0.0), 1.0),
            (Vec3::new(1.0, 0.0, 0.0), 2.0),
            (Vec3::new(0.0, 0.0, 2.0), 3.0),
        ] {
            let mut ball = Projectile::new(ProjectileKind::IceBall, Vec3::ZERO, None);
            ball.velocity = velocity;
            assert_eq!(ball.ice_ball_damage(), expected, "velocity {velocity:?}");
        }
    }

    #[test]
    fn snowball_falls_with_throwable_gravity_and_drag() {
        let mut p = Projectile::new(ProjectileKind::Snowball, Vec3::new(0.0, 100.0, 0.0), None);
        p.velocity = Vec3::new(1.0, 0.0, 0.0);
        let w = Empty(vec![]);
        p.tick(&w);
        // ThrowableProjectile: gravity before inertia, then move.
        // `getAirDrag` is 0.99F, widened to double: 0.9900000095367432.
        assert_eq!(p.velocity.y.to_bits(), 0xbf9e_69ad_47ae_147b);
        assert_eq!(p.position.x.to_bits(), 0x3fef_ae14_8000_0000);
    }
    /// One fire block in the cell (0, 99, 0), open air around it: a throwable
    /// inside that cell is set alight, and one that has left it burns down.
    struct Fire {
        targets: Vec<(Who, Aabb)>,
        water: bool,
        lava: bool,
    }
    impl ProjectileWorld for Fire {
        fn clip(&self, _: Vec3, _: Vec3) -> Option<(Vec3, [i32; 3], [i32; 3])> {
            None
        }
        fn in_water(&self, _: Aabb) -> bool {
            self.water
        }
        fn in_lava(&self, _: Aabb) -> bool {
            self.lava
        }
        fn targets(&self) -> &[(Who, Aabb)] {
            &self.targets
        }
        fn ignites(&self, p: [i32; 3]) -> bool {
            p == [0, 99, 0]
        }
    }
    /// `ThrowableProjectile.tick` calls `applyEffectsFromBlocks`, so a snowball
    /// thrown through a fire block burns for `BaseFireBlock.fireIgnite`'s 160
    /// ticks and is drawn with the flame (`Entity.displayFireAnimation`). The
    /// port had no fire at all on a thrown projectile: `fire_ticks` stayed 0
    /// however long it sat in the flames (#7456).
    #[test]
    fn a_snowball_in_a_fire_block_burns_and_the_fire_counts_down() {
        let mut p = Projectile::new(ProjectileKind::Snowball, Vec3::new(0.5, 99.5, 0.5), None);
        // Falling slowly: it stays inside (0, 99, 0) for this tick.
        p.velocity = Vec3::ZERO;
        let w = Fire {
            targets: vec![],
            water: false,
            lava: false,
        };
        assert!(!p.on_fire());
        p.tick(&w);
        // Ignited for 160, then `Entity.baseTick`'s countdown for this tick.
        assert_eq!(p.fire_ticks, 159);
        assert!(p.on_fire());
        // Out of the flames, the rest of the 160 ticks burn down.
        let air = Empty(vec![]);
        p.position = Vec3::new(0.5, 120.0, 0.5);
        p.tick(&air);
        assert_eq!(p.fire_ticks, 158);
        for _ in 0..158 {
            p.tick(&air);
        }
        assert_eq!(p.fire_ticks, 0, "the fire runs out");
        assert!(!p.on_fire());
        // Water puts it out at once: `Entity.baseTick`'s `isInWaterRainOrBubble`.
        let mut wet = Projectile::new(ProjectileKind::Snowball, Vec3::new(0.5, 99.5, 0.5), None);
        wet.velocity = Vec3::ZERO;
        wet.tick(&w);
        assert_eq!(wet.fire_ticks, 159);
        wet.tick(&Fire {
            targets: vec![],
            water: true,
            lava: false,
        });
        assert_eq!(wet.fire_ticks, 0, "water puts the snowball out");
    }
    /// `AbstractHurtingProjectile.tick` renews the fire after the base
    /// countdown, without shortening a longer fire.
    #[test]
    fn a_fireball_renews_its_fire_after_the_base_countdown() {
        let mut p = Projectile::new(
            ProjectileKind::SmallFireball,
            Vec3::new(0.5, 99.5, 0.5),
            None,
        );
        let air = Empty(vec![]);
        p.tick(&air);
        assert_eq!(p.fire_ticks, 20);
        assert!(
            !p.synced_fire,
            "the first renewal comes after the shared fire bit"
        );
        p.tick(&air);
        assert_eq!(p.fire_ticks, 20);
        assert!(p.synced_fire);
        p.tick(&Fire {
            targets: vec![],
            water: false,
            lava: false,
        });
        assert_eq!(p.fire_ticks, 159);
        p.tick(&air);
        assert_eq!(p.fire_ticks, 158);
    }

    #[test]
    fn visual_fire_stays_on_when_a_pearls_fire_ticks_expire() {
        let mut server = Projectile::new(ProjectileKind::EnderPearl, Vec3::ZERO, None);
        server.fire_ticks = 1;
        server.has_visual_fire = true;
        let air = Empty(vec![]);
        server.tick(&air);
        assert_eq!(server.fire_ticks, 0);
        assert!(server.synced_fire);

        let mut client = Projectile::new(ProjectileKind::EnderPearl, Vec3::ZERO, None);
        client.synced_fire = server.synced_fire;
        client.tick_remote(&air);
        assert!(client.on_fire());
    }

    #[test]
    fn restored_wind_charge_fire_counts_down_and_syncs_visual_fire() {
        for kind in [ProjectileKind::WindCharge, ProjectileKind::BreezeWindCharge] {
            let mut p = Projectile::new(kind, Vec3::ZERO, None);
            p.fire_ticks = 20;
            p.has_visual_fire = true;
            p.tick(&Empty(vec![]));
            assert_eq!(p.fire_ticks, 19, "{:?}", p.kind);
            assert!(p.synced_fire, "{:?}", p.kind);
        }
    }

    /// `ShulkerBullet.tick` runs `Entity.baseTick` first: at 300 remaining
    /// ticks the on-fire damage (`300 % 20 == 0`) reaches `hurtServer`, which
    /// discards a bullet for any damage, before it moves. A bullet always
    /// reports `isOnFire` false, fire or not.
    #[test]
    fn a_burning_shulker_bullet_burns_up_on_the_on_fire_tick() {
        let mut p = Projectile::new(UNTARGETED_BULLET, Vec3::new(0.5, 120.0, 0.5), None);
        p.fire_ticks = 300;
        assert!(!p.on_fire(), "ShulkerBullet.isOnFire is always false");
        let (keep, hit) = p.tick(&Empty(vec![]));
        assert!(!keep, "the on-fire hurt discards the bullet");
        assert_eq!(hit, Hit::None);
        assert!(p.take_fire_destroyed());
        assert!(!p.take_fire_destroyed(), "the hurt event drains once");
    }
    /// Off a damage tick the bullet survives its first burning tick only:
    /// the base tick counts 99 down and sets the shared flag, then
    /// `applyEffectsFromBlocks` resets the fire (a bullet is never
    /// `isOnFire`, and no block ignited it), so the next tick's flag is off.
    #[test]
    fn a_shulker_bullet_off_the_damage_ticks_loses_its_fire() {
        let mut p = Projectile::new(UNTARGETED_BULLET, Vec3::new(0.5, 120.0, 0.5), None);
        p.fire_ticks = 99;
        let w = Empty(vec![]);
        let (keep, _) = p.tick(&w);
        assert!(keep);
        assert!(!p.take_fire_destroyed());
        assert_eq!(p.fire_ticks, 0, "applyEffectsFromBlocks resets it");
        assert!(p.synced_fire, "the base tick already set the shared flag");
        assert!(!p.on_fire());
        let (keep, _) = p.tick(&w);
        assert!(keep);
        assert!(!p.synced_fire);
    }
    /// A bullet that moves into a fire block or lava is ignited by
    /// `applyEffectsFromBlocks` and hurt by the same step, which discards it
    /// before its hit lands; in water it is simply extinguished.
    #[test]
    fn a_shulker_bullet_in_fire_or_lava_burns_up_but_water_puts_it_out() {
        let bullet = |at: Vec3| Projectile::new(UNTARGETED_BULLET, at, None);
        let mut in_fire = bullet(Vec3::new(0.5, 99.5, 0.5));
        let (keep, hit) = in_fire.tick(&Fire {
            targets: vec![],
            water: false,
            lava: false,
        });
        assert!(!keep);
        assert_eq!(hit, Hit::None);
        assert!(in_fire.take_fire_destroyed());
        assert!(!in_fire.take_lava_destroyed());
        assert_eq!(in_fire.fire_ticks, 160, "BaseFireBlock.fireIgnite");

        let mut in_lava = bullet(Vec3::new(0.5, 120.0, 0.5));
        let (keep, hit) = in_lava.tick(&Fire {
            targets: vec![],
            water: false,
            lava: true,
        });
        assert!(!keep);
        assert_eq!(hit, Hit::None);
        assert!(in_lava.take_fire_destroyed());
        assert!(in_lava.take_lava_destroyed(), "lavaHurt took it");
        assert_eq!(in_lava.fire_ticks, 300, "Entity.lavaIgnite");

        let mut in_water = bullet(Vec3::new(0.5, 120.0, 0.5));
        in_water.fire_ticks = 99;
        let (keep, _) = in_water.tick(&Fire {
            targets: vec![],
            water: true,
            lava: false,
        });
        assert!(keep);
        assert!(!in_water.take_fire_destroyed());
        assert_eq!(in_water.fire_ticks, 0, "water extinguishes it");
    }
    /// `Entity.isInLava` is `!firstTick && isInFluid(LAVA)`: on its first
    /// tick (`age` still 0 in the base step) a bullet in lava is not held
    /// from the on-fire damage, so `Fire:300` burns it up before it moves;
    /// from its second tick the hold applies, it moves, and lava's own hurt
    /// destroys it after the move.
    #[test]
    fn a_shulker_bullet_in_lava_on_its_first_tick_burns_up_before_moving() {
        let bullet = |age: u32| {
            let mut p = Projectile::new(UNTARGETED_BULLET, Vec3::new(0.5, 120.0, 0.5), None);
            p.velocity = Vec3::new(0.3, 0.0, 0.0);
            p.fire_ticks = 300;
            p.age = age;
            p
        };
        let lava = Fire {
            targets: vec![],
            water: false,
            lava: true,
        };

        let mut first = bullet(0);
        let (keep, hit) = first.tick(&lava);
        assert!(!keep);
        assert_eq!(hit, Hit::None);
        assert_eq!(
            first.position,
            Vec3::new(0.5, 120.0, 0.5),
            "destroyed before the move"
        );
        assert_eq!(first.fire_ticks, 299);
        assert!(first.take_fire_destroyed());
        assert!(
            !first.take_lava_destroyed(),
            "the on-fire hurt, not lavaHurt"
        );

        let mut second = bullet(1);
        let (keep, hit) = second.tick(&lava);
        assert!(!keep);
        assert_eq!(hit, Hit::None);
        assert!(
            second.position.x > 0.5,
            "moved before lavaHurt: {}",
            second.position.x
        );
        assert_eq!(
            second.fire_ticks, 300,
            "lava ignites after the held countdown"
        );
        assert!(second.take_fire_destroyed());
        assert!(second.take_lava_destroyed());
    }
    /// `LlamaSpit.tick` also runs the base tick first, but never applies
    /// block effects: its fire counts down and syncs, and a fire block
    /// cannot ignite it.
    #[test]
    fn a_llama_spit_counts_down_and_syncs_without_igniting() {
        let mut burning =
            Projectile::new(ProjectileKind::LlamaSpit, Vec3::new(0.5, 120.0, 0.5), None);
        burning.fire_ticks = 100;
        burning.tick(&Empty(vec![]));
        assert_eq!(burning.fire_ticks, 99);
        assert!(burning.synced_fire);
        assert!(burning.on_fire());

        let mut in_fire =
            Projectile::new(ProjectileKind::LlamaSpit, Vec3::new(0.5, 99.5, 0.5), None);
        in_fire.tick(&Fire {
            targets: vec![],
            water: false,
            lava: false,
        });
        assert_eq!(
            in_fire.fire_ticks, 0,
            "no applyEffectsFromBlocks, no ignite"
        );
        assert!(!in_fire.on_fire());
    }
    /// `LavaFluid.entityInside` ignites a throwable for 300 ticks (its lava
    /// hurt does nothing to one), counted down by the same tick's base tick.
    #[test]
    fn a_snowball_in_lava_burns_for_300_ticks() {
        let mut p = Projectile::new(ProjectileKind::Snowball, Vec3::new(0.5, 120.0, 0.5), None);
        p.velocity = Vec3::ZERO;
        let (keep, _) = p.tick(&Fire {
            targets: vec![],
            water: false,
            lava: true,
        });
        assert!(keep);
        assert!(!p.take_fire_destroyed());
        assert_eq!(p.fire_ticks, 299);
        assert!(p.on_fire());
        assert!(p.synced_fire);
    }

    #[test]
    fn throwables_in_water_leave_bubbles_behind_them() {
        let mut p = Projectile::new(ProjectileKind::Snowball, Vec3::new(0.5, 60.0, 0.5), None);
        p.velocity = Vec3::new(1.0, 0.5, -2.0);
        assert_eq!(p.water_bubbles(), None);
        p.touching_water = true;
        let (at, speed) = p.water_bubbles().expect("a snowball in water");
        let expected_at = [0.25, 60.0 - 0.47 * 0.25, 1.0];
        let expected_speed = [1.0, 0.47, -2.0];
        for i in 0..3 {
            assert!((at[i] - expected_at[i]).abs() < 1e-12, "{at:?}");
            assert!((speed[i] - expected_speed[i]).abs() < 1e-12, "{speed:?}");
        }
        let mut bottle = Projectile::new(
            ProjectileKind::ExperienceBottle,
            Vec3::new(0.5, 60.0, 0.5),
            None,
        );
        bottle.touching_water = true;
        let (_, speed) = bottle.water_bubbles().expect("a bottle in water");
        assert!((speed[1] + 0.07).abs() < 1e-12, "{speed:?}");
        for kind in [
            ProjectileKind::Arrow {
                base_damage: 2.0,
                critical: false,
                effect: None,
            },
            ProjectileKind::LlamaSpit,
        ] {
            let mut other = Projectile::new(kind, Vec3::new(0.5, 60.0, 0.5), None);
            other.touching_water = true;
            assert_eq!(other.water_bubbles(), None);
        }
    }
    /// `AbstractHurtingProjectile.applyInertia`: four bubbles on the motion
    /// the projectile already has, with no gravity taken off first.
    #[test]
    fn hurting_projectiles_in_water_bubble_along_their_motion() {
        let expected_at = [0.25, 59.875, 1.0];
        let expected_speed = [1.0, 0.5, -2.0];
        for kind in [
            ProjectileKind::SmallFireball,
            ProjectileKind::LargeFireball { power: 1 },
            ProjectileKind::WitherSkull { dangerous: true },
            ProjectileKind::WindCharge,
            ProjectileKind::BreezeWindCharge,
        ] {
            let label = format!("{kind:?}");
            let mut p = Projectile::new(kind, Vec3::new(0.5, 60.0, 0.5), None);
            p.velocity = Vec3::new(1.0, 0.5, -2.0);
            assert_eq!(p.water_bubbles(), None, "{label} in air leaves no trail");
            p.touching_water = true;
            let (at, speed) = p.water_bubbles().expect("bubbles in water");
            for i in 0..3 {
                assert!((at[i] - expected_at[i]).abs() < 1e-12, "{label} {at:?}");
                assert!(
                    (speed[i] - expected_speed[i]).abs() < 1e-12,
                    "{label} {speed:?}"
                );
            }
        }
    }
    // Controls added for the DragonFireball owner-hit adapter
    // (`DragonFireball.onHit` ignores its own owner, `ownedBy`): a fireball
    // that has left its owner and flies through the owner's box, with another
    // mob and a wall at x = 1 behind it.
    fn dragon_fireball_through(owner: Who) -> (Projectile, (bool, Hit)) {
        let mut p = Projectile::new(
            ProjectileKind::DragonFireball,
            Vec3::new(0.0, 100.5, 0.5),
            Some(owner),
        );
        p.velocity = Vec3::new(0.5, 0.0, 0.0);
        p.left_owner = true;
        let boxed = |x: f64| Aabb::new(Vec3::new(x, 100.0, 0.0), Vec3::new(x + 0.2, 101.0, 1.0));
        let w = Wall(vec![(Who::Mob(7), boxed(0.4)), (Who::Mob(8), boxed(0.8))]);
        let result = p.tick(&w);
        (p, result)
    }

    /// `Projectile.isOutsideOwnerCollisionRange` in the non-arrow paths
    /// (`tick_inner`, `tick_bullet`): the owner is left only once the box
    /// swept by this tick's motion, grown by 1, clears the owner's box —
    /// a position already outside it (the old point test) is not enough.
    /// The anchors differ by kind, as in vanilla: a throwable checks after
    /// its move (end box swept onward by the motion, reaching x≈7.6 here,
    /// so the x=8 box is clear and the x=4 one is not), while a shulker
    /// bullet checks before steering (start box swept to x≈4.6, inside
    /// the same two outcomes at these boxes).
    #[test]
    fn a_thrown_or_bullet_projectile_leaves_its_owner_by_the_swept_box() {
        let owner = Who::Mob(7);
        let near = Aabb::new(Vec3::new(4.0, 59.0, 0.0), Vec3::new(4.6, 61.0, 1.0));
        let clear = Aabb::new(Vec3::new(8.0, 59.0, 0.0), Vec3::new(8.6, 61.0, 1.0));
        let shot = |kind: ProjectileKind| {
            let mut p = Projectile::new(kind, Vec3::new(0.5, 60.0, 0.5), Some(owner));
            p.velocity = Vec3::new(3.0, 0.0, 0.0);
            p
        };
        for kind in [
            ProjectileKind::Snowball,
            ProjectileKind::ShulkerBullet {
                target: None,
                dir: None,
                steps: 0,
                delta: [0.0; 3],
                seed: 0,
            },
        ] {
            let mut p = shot(kind.clone());
            p.tick(&Empty(vec![(owner, near)]));
            assert!(!p.left_owner, "{kind:?}: the sweep reaches the owner box");
            let mut p = shot(kind.clone());
            p.tick(&Empty(vec![(owner, clear)]));
            assert!(p.left_owner, "{kind:?}: the sweep clears the owner box");
        }
    }

    #[test]
    fn control_a_dragon_fireball_stops_at_its_owner_and_flies_on() {
        let (p, (keep, hit)) = dragon_fireball_through(Who::Mob(7));
        assert!(keep, "no discard");
        assert_eq!(hit, Hit::None, "no impact");
        // AbstractHurtingProjectile.tick: the position is the owner hit's
        // location (the owner's box, at x = 0.4, less the margin), not the free
        // step of (0.5 + 0.1) × 0.95F; the motion is kept for the next tick.
        assert!(
            p.position.x > 0.0 && p.position.x <= 0.4,
            "{:?}",
            p.position
        );
        assert_eq!((p.position.y, p.position.z), (100.5, 0.5));
        assert!(p.velocity.x > 0.5, "{:?}", p.velocity);
    }

    #[test]
    fn control_a_dragon_fireball_hits_an_entity_that_is_not_its_owner() {
        let (_, (keep, hit)) = dragon_fireball_through(Who::Mob(9));
        assert!(!keep);
        assert!(
            matches!(
                hit,
                Hit::Entity {
                    who: Who::Mob(7),
                    ..
                }
            ),
            "{hit:?}"
        );
    }

    #[test]
    fn control_other_kinds_still_hit_their_owner_once_they_left_it() {
        let mut p = Projectile::new(
            ProjectileKind::LargeFireball { power: 1 },
            Vec3::new(0.0, 100.5, 0.5),
            Some(Who::Mob(7)),
        );
        p.velocity = Vec3::new(0.5, 0.0, 0.0);
        p.left_owner = true;
        let boxed = Aabb::new(Vec3::new(0.4, 100.0, 0.0), Vec3::new(0.6, 101.0, 1.0));
        let (keep, hit) = p.tick(&Wall(vec![(Who::Mob(7), boxed)]));
        assert!(!keep);
        assert!(matches!(
            hit,
            Hit::Entity {
                who: Who::Mob(7),
                ..
            }
        ));
    }

    /// Projectile.checkLeftOwner after the move (AbstractHurtingProjectile.tick's super.tick):
    /// a charge thrown from inside its owner's box at a fast gliding pace (its own shot plus the
    /// known movement it inherits) leaves the owner in one tick once the box it ends at, widened
    /// along its motion and inflated by one block, no longer meets the owner's; a slow one still
    /// has the owner in range. The owner is not hit on the first tick either way.
    #[test]
    fn a_wind_charge_leaves_its_owner_once_its_widened_box_clears_the_owner() {
        let owner = Aabb::new(Vec3::new(-0.3, 100.0, -0.3), Vec3::new(0.3, 100.6, 0.3));
        for (velocity_y, left) in [(-3.0, true), (-0.5, false)] {
            let mut charge = Projectile::new(
                ProjectileKind::WindCharge,
                Vec3::new(0.0, 100.4, 0.0),
                Some(Who::Player),
            );
            charge.velocity = Vec3::new(0.0, velocity_y, 0.0);
            let (keep, hit) = charge.tick(&Wall(vec![(Who::Player, owner)]));
            assert!(keep, "the charge flies on");
            assert_eq!(hit, Hit::None, "the owner is not hit on its first tick");
            assert_eq!(charge.left_owner, left, "velocity {velocity_y}");
        }
    }

    /// A wall of blocks across x = 1.
    struct Wall(Vec<(Who, Aabb)>);
    impl ProjectileWorld for Wall {
        fn clip(&self, from: Vec3, to: Vec3) -> Option<(Vec3, [i32; 3], [i32; 3])> {
            (from.x < 1.0 && to.x >= 1.0)
                .then(|| (Vec3::new(1.0, from.y, from.z), [1, 100, 0], [-1, 0, 0]))
        }
        fn empty(&self, p: [i32; 3]) -> bool {
            p[0] < 1
        }
        fn in_water(&self, _: Aabb) -> bool {
            false
        }
        fn targets(&self) -> &[(Who, Aabb)] {
            &self.0
        }
    }
    /// Open air inside a border from x, z = -4.5 to 5.5 (`/worldborder set
    /// 10` centred on 0.5, 0.5).
    const BORDER: [f64; 4] = [-4.5, -4.5, 5.5, 5.5];
    /// `WorldBorder.clampVec3ToBound`'s far-edge inset, the float 1.0E-5F as
    /// the class file holds it.
    const INSET: f64 = 9.999999747378752E-6;
    struct Bordered(Vec<(Who, Aabb)>);
    impl ProjectileWorld for Bordered {
        fn clip(&self, from: Vec3, to: Vec3) -> Option<(Vec3, [i32; 3], [i32; 3])> {
            clip_including_border(None, from, to, BORDER)
        }
        fn in_water(&self, _: Aabb) -> bool {
            false
        }
        fn targets(&self) -> &[(Who, Aabb)] {
            &self.0
        }
    }
    #[test]
    fn a_pearl_thrown_at_the_world_border_stops_on_it() {
        let mut p = Projectile::new(
            ProjectileKind::EnderPearl,
            Vec3::new(3.5, 100.0, 0.5),
            Some(Who::Player),
        );
        (p.left_owner, p.velocity) = (true, Vec3::new(3.0, 0.0, 0.0));
        let (keep, hit) = p.tick(&Bordered(vec![]));
        // It would end at x = 3.5 + 3 * 0.99F = 6.47, past maxX 5.5: the hit
        // is on the border, 1.0E-5F inside it, facing east (+x), at the
        // height it reached (100 - 0.03 * 0.99F).
        let at = Vec3::new(5.5 - INSET, 100.0 - 0.03 * f64::from(0.99_f32), 0.5);
        assert!(!keep, "ThrownEnderpearl.onHit discards the pearl");
        let Hit::Block {
            pos,
            at: hit_at,
            face,
        } = hit
        else {
            panic!("no border hit: {hit:?}");
        };
        assert!((hit_at.x - at.x).abs() < 1e-12, "{hit_at:?}");
        assert!((hit_at.y - at.y).abs() < 1e-9, "{hit_at:?}");
        assert_eq!(hit_at.z, 0.5);
        assert_eq!((pos, face), ([5, 99, 0], [1, 0, 0]));
        assert_eq!(p.position, hit_at, "the pearl stays where it hit");
        // It teleports its owner to where it started that tick (oldPosition),
        // inside the border.
        assert_eq!(p.previous, Vec3::new(3.5, 100.0, 0.5));
    }
    #[test]
    fn a_llama_spit_discards_on_a_border_hit_in_open_air() {
        // `LlamaSpit.onHitBlock` discards on any block hit (server side),
        // border included: a spit does not bounce on the border
        // (`shouldBounceOnWorldBorder` is false), so the border fall-
        // through to `onHit` discards it where it stopped, even though
        // its start-of-tick box touches only air.
        let mut p = Projectile::new(ProjectileKind::LlamaSpit, Vec3::new(3.5, 100.0, 0.5), None);
        (p.left_owner, p.velocity) = (true, Vec3::new(3.0, 0.0, 0.0));
        let (keep, hit) = p.tick(&Bordered(vec![]));
        assert!(!keep, "the border hit discards the spit: {hit:?}");
        assert_eq!(p.position.x, 5.5 - INSET);
        assert!(matches!(hit, Hit::Block { .. }), "{hit:?}");
        // A wall with air beyond it discards the same way, at the wall.
        let mut p = Projectile::new(ProjectileKind::LlamaSpit, Vec3::new(0.0, 100.0, 0.0), None);
        (p.left_owner, p.velocity) = (true, Vec3::new(3.0, 0.0, 0.0));
        let (keep, hit) = p.tick(&Wall(vec![]));
        assert!(!keep, "the wall hit discards the spit: {hit:?}");
        assert_eq!(p.position.x, 1.0);
        assert!(matches!(hit, Hit::Block { .. }), "{hit:?}");
    }
    #[test]
    fn the_border_clamps_each_axis_and_faces_the_travel() {
        // Out across the near edge of z: minZ is kept as is, facing north.
        let from = Vec3::new(0.5, 70.0, -4.0);
        let hit = clip_including_border(None, from, Vec3::new(0.7, 70.0, -6.0), BORDER);
        assert_eq!(
            hit,
            Some((Vec3::new(0.7, 70.0, -4.5), [0, 70, -5], [0, 0, -1]))
        );
        // Ending on maxX itself is outside (isWithinBounds: x < maxX).
        let hit = clip_including_border(None, from, Vec3::new(5.5, 70.0, -4.0), BORDER)
            .expect("a border hit");
        assert_eq!(hit.0.x, 5.5 - INSET);
        assert_eq!(hit.2, [1, 0, 0]);
    }
    #[test]
    fn the_border_leaves_inner_hits_and_rays_from_outside_alone() {
        let inside = Vec3::new(0.5, 70.0, 0.5);
        // A miss that stays inside.
        assert_eq!(
            clip_including_border(None, inside, Vec3::new(5.0, 70.0, 5.0), BORDER),
            None
        );
        // A block struck before the border.
        let block = Some((Vec3::new(2.0, 70.0, 0.5), [2, 70, 0], [-1, 0, 0]));
        assert_eq!(
            clip_including_border(block, inside, Vec3::new(9.0, 70.0, 0.5), BORDER),
            block
        );
        // A ray that starts outside the border is not stopped by it.
        let outside = Vec3::new(7.0, 70.0, 0.5);
        assert_eq!(
            clip_including_border(None, outside, Vec3::new(9.0, 70.0, 0.5), BORDER),
            None
        );
    }
    fn thrown(kind: ProjectileKind) -> Projectile {
        let mut p = Projectile::new(kind, Vec3::new(0.0, 100.0, 0.0), Some(Who::Player));
        (p.left_owner, p.velocity) = (true, Vec3::new(1.5, 0.0, 0.0));
        p
    }
    #[test]
    fn a_tick_through_a_wall_flies_the_whole_way_and_hits_nothing() {
        for kind in [
            ProjectileKind::Snowball,
            ProjectileKind::SmallFireball,
            ProjectileKind::LlamaSpit,
        ] {
            let wall = Wall(Vec::new());
            let mut hit = thrown(kind.clone());
            let (keep, hits) = hit.tick(&wall);
            assert!(
                !keep
                    && matches!(
                        hits,
                        Hit::Block {
                            pos: [1, 100, 0],
                            ..
                        }
                    )
            );
            assert_eq!(hit.position.x, 1.0);
            // The same tick, canceled: on, as in open air.
            let mut through = thrown(kind.clone());
            let mut open = thrown(kind);
            let (kept, none) = through.tick_through(&wall);
            assert_eq!(none, Hit::None);
            let _ = open.tick(&Empty(Vec::new()));
            assert_eq!(
                (through.position, through.velocity),
                (open.position, open.velocity)
            );
            assert!(kept);
        }
    }
    #[test]
    fn a_tick_through_an_entity_does_not_hit_it() {
        let pig = Aabb::new(Vec3::new(1.0, 99.5, -0.5), Vec3::new(2.0, 100.5, 0.5));
        let world = Empty(vec![(Who::Mob(7), pig)]);
        let mut hit = thrown(ProjectileKind::EnderPearl);
        assert!(matches!(
            hit.tick(&world),
            (
                false,
                Hit::Entity {
                    who: Who::Mob(7),
                    ..
                }
            )
        ));
        let mut through = thrown(ProjectileKind::EnderPearl);
        let (keep, none) = through.tick_through(&world);
        assert!(keep && none == Hit::None);
        // Gravity and drag of the tick, then the whole of its motion.
        assert!((through.position.x - 1.5 * f64::from(0.99_f32)).abs() < 1e-9);
    }
    #[test]
    fn a_snowball_with_no_gravity_stays_where_it_was_summoned() {
        // Entity.getGravity is 0 with NoGravity: at rest, it never moves.
        let start = Vec3::new(0.5, 100.0, 0.5);
        let mut p = Projectile::new(ProjectileKind::Snowball, start, None);
        p.no_gravity = true;
        let w = Empty(vec![]);
        for _ in 0..20 {
            p.tick(&w);
        }
        assert_eq!((p.position, p.velocity), (start, Vec3::ZERO));
    }
    #[test]
    fn a_mod_thrown_type_flies_tick_for_tick_as_a_snowball() {
        static BOLT: ThrownType = ThrownType {
            id: "ruby:bolt",
            item: "ruby:gem",
            damage: 2.0,
            slot: 0,
        };
        let start = Vec3::new(0.0, 100.0, 0.0);
        let mut snowball = Projectile::new(ProjectileKind::Snowball, start, None);
        let mut bolt = Projectile::new(ProjectileKind::Thrown(&BOLT), start, None);
        for p in [&mut snowball, &mut bolt] {
            p.velocity = Vec3::new(0.3, 0.4, -0.2);
        }
        let air = Empty(Vec::new());
        for _ in 0..40 {
            assert_eq!(snowball.tick(&air), bolt.tick(&air));
            assert_eq!(
                (snowball.position, snowball.velocity, snowball.bounds()),
                (bolt.position, bolt.velocity, bolt.bounds())
            );
        }
        assert_eq!(bolt.kind.id(), "ruby:bolt");
        assert_eq!(bolt.drawn_item().unwrap().item.as_ref(), "ruby:gem");
        // thrown at a mob, it hits it and is gone, as a snowball is.
        let mut bolt = Projectile::new(ProjectileKind::Thrown(&BOLT), start, Some(Who::Player));
        (bolt.left_owner, bolt.velocity) = (true, Vec3::new(1.5, 0.0, 0.0));
        let pig = Aabb::new(Vec3::new(1.0, 99.5, -0.5), Vec3::new(2.0, 100.5, 0.5));
        let (keep, hit) = bolt.tick(&Empty(vec![(Who::Mob(7), pig)]));
        assert!(!keep);
        assert!(matches!(
            hit,
            Hit::Entity {
                who: Who::Mob(7),
                ..
            }
        ));
    }

    /// the registry is set once per process: every test registers the same.
    #[test]
    fn mod_thrown_types_are_found_by_id_and_item_once_registered() {
        register_test_types();
        assert!(!register_thrown_types([(
            "ruby:late".into(),
            "ruby:x".into(),
            1.0
        )]));
        let bolt = thrown_type("ruby:bolt").unwrap();
        assert_eq!((bolt.item, bolt.damage), ("ruby:gem", 2.0));
        assert_eq!(thrown_by_item("ruby:gem"), Some(bolt));
        assert!(
            thrown_type("ruby:late").is_none() && thrown_by_item("minecraft:snowball").is_none()
        );
        // its template's tracking settings, not the builder defaults, as a
        // living type's are (arismoko/horizon#4031): a wolf's range of 10 chunks, a cat's and
        // a parrot's of 8, not 5; the vanilla types' own stay as they are.
        let settings = crate::lan::tracking::settings;
        assert_eq!(settings("ruby:bolt"), settings("minecraft:snowball"));
        for (vanilla, range, kind) in [
            ("minecraft:wolf", 10, "ruby:hound"),
            ("minecraft:cat", 8, "ruby:tabby"),
            ("minecraft:parrot", 8, "ruby:macaw"),
        ] {
            assert_eq!(settings(vanilla), (range, 3, true), "{vanilla}");
            assert_eq!(settings(kind), (range, 3, true), "{kind}");
        }
        assert_eq!(settings("ruby:late"), (5, 3, true));
    }

    /// `ShulkerBullet.tick` with no target: `applyGravity` (0.04, none under
    /// NoGravity), then the move, no drag. 20 ticks from y 110 fall 8.4.
    #[test]
    fn a_shulker_bullet_without_a_target_falls_unless_no_gravity() {
        let bullet = || Projectile::new(UNTARGETED_BULLET, Vec3::new(0.5, 110.0, 0.5), None);
        let w = Empty(vec![]);
        let mut falling = bullet();
        let mut held = bullet();
        held.no_gravity = true;
        for _ in 0..20 {
            falling.tick(&w);
            held.tick(&w);
        }
        assert!(
            (falling.position.y - 101.6).abs() < 1e-6,
            "{}",
            falling.position.y
        );
        assert_eq!(held.position, Vec3::new(0.5, 110.0, 0.5));
    }
    /// `ShulkerBullet.tick`: a bullet turns off its axis before the block
    /// ahead when it could stand on it (`loadedAndEntityCanStandOn`, asked
    /// at the bullet's own height), and flies on toward one it could not.
    #[test]
    fn a_shulker_bullet_turns_before_a_block_it_could_stand_on() {
        struct Ahead(Vec<(Who, Aabb)>, bool);
        impl ProjectileWorld for Ahead {
            fn clip(&self, _: Vec3, _: Vec3) -> Option<(Vec3, [i32; 3], [i32; 3])> {
                None
            }
            fn in_water(&self, _: Aabb) -> bool {
                false
            }
            fn targets(&self) -> &[(Who, Aabb)] {
                &self.0
            }
            fn can_stand_on(&self, p: [i32; 3], entity_y: f64) -> bool {
                self.1 && p == [1, 64, 0] && (64.0..65.0).contains(&entity_y)
            }
        }
        // East and above: with the X axis ruled out, up is the only way on.
        let target = Aabb::new(Vec3::new(20.0, 70.0, 0.0), Vec3::new(21.0, 71.0, 1.0));
        for standable in [false, true] {
            let mut p = Projectile::new(
                ProjectileKind::ShulkerBullet {
                    target: Some(Who::Mob(2)),
                    dir: Some(5),
                    steps: 30,
                    delta: [0.15, 0.0, 0.0],
                    seed: 1,
                },
                Vec3::new(0.5, 64.5, 0.5),
                None,
            );
            p.tick(&Ahead(vec![(Who::Mob(2), target)], standable));
            let ProjectileKind::ShulkerBullet { dir, .. } = p.kind else {
                unreachable!()
            };
            assert_eq!(dir, Some(if standable { 1 } else { 5 }), "{standable}");
        }
    }
    #[test]
    fn llama_spit_moves_first_then_drags_and_falls() {
        let mut p = Projectile::new(ProjectileKind::LlamaSpit, Vec3::new(0.0, 100.0, 0.0), None);
        p.velocity = Vec3::new(1.0, 0.0, 0.0);
        let w = Empty(vec![]);
        let (keep, _) = p.tick(&w);
        assert!(keep);
        assert!((p.position.x - 1.0).abs() < 1e-9);
        assert_eq!(p.velocity.x.to_bits(), 0x3fef_ae14_8000_0000);
        assert!((p.velocity.y + 0.06).abs() < 1e-9);
    }
    /// Vanilla's projectile classes count no age: a fireball summoned with
    /// `acceleration_power:0`, a `NoGravity` thrown item and a llama spit that
    /// meet nothing live as long as their chunk does (#20710). `Entity.onBelowWorld`
    /// is still a removal.
    #[test]
    fn a_projectile_that_meets_nothing_has_no_lifetime() {
        let w = Empty(vec![]);
        for kind in [
            ProjectileKind::LargeFireball { power: 0 },
            ProjectileKind::DragonFireball,
            ProjectileKind::WitherSkull { dangerous: false },
            ProjectileKind::WindCharge,
            ProjectileKind::EnderPearl,
            ProjectileKind::Snowball,
            ProjectileKind::LlamaSpit,
        ] {
            let label = format!("{kind:?}");
            let mut p = Projectile::new(kind, Vec3::new(0.5, 100.0, 0.5), None);
            // Nothing brings it down and nothing is on its way: the motionless
            // projectile of `/summon ... {NoGravity:1b,acceleration_power:0d}`.
            p.no_gravity = true;
            p.acceleration = 0.0;
            for _ in 0..6001 {
                let age = p.age;
                assert!(p.tick(&w).0, "{label} discarded at age {age}");
            }
            assert_eq!(p.age, 6001, "{label}");
        }
        let mut below =
            Projectile::new(ProjectileKind::Snowball, Vec3::new(0.5, -129.0, 0.5), None);
        assert!(!below.tick(&w).0, "onBelowWorld still discards");
    }
    /// The DragonFireball owner-hit early return: a fireball whose ray meets
    /// its own dragon does nothing and stays there (#20710). This is the one
    /// branch whose age bound (1200) the change removed, so it gets its own
    /// stay-alive: vanilla's `DragonFireball` never counts its age either.
    /// After the early return the fireball sits on its dragon's inflated box,
    /// where a ray has no entry to hit, so every tick re-pins one arrival: the
    /// `control_a_dragon_fireball_stops_at_its_owner_and_flies_on` control above
    /// already shows what one arrival does (stop, no hit, motion kept).
    #[test]
    fn a_dragon_fireball_parked_on_its_owner_has_no_lifetime() {
        let boxed = |x: f64| Aabb::new(Vec3::new(x, 100.0, 0.0), Vec3::new(x + 0.2, 101.0, 1.0));
        let mut p = Projectile::new(
            ProjectileKind::DragonFireball,
            Vec3::new(0.0, 100.5, 0.5),
            Some(Who::Mob(7)),
        );
        p.left_owner = true;
        // No wall behind: the fireball eases its motion every tick, and a wall
        // would take a legitimate block impact sooner or later. `Empty` clips
        // nothing, so the ray only ever meets its own dragon's box.
        let w = Empty(vec![(Who::Mob(7), boxed(0.4))]);
        for _ in 0..1201 {
            p.position = Vec3::new(0.0, 100.5, 0.5);
            p.velocity = Vec3::new(0.5, 0.0, 0.0);
            let age = p.age;
            assert!(
                p.tick(&w).0,
                "the fireball arriving at its owner discarded at age {age}"
            );
        }
        assert_eq!(p.age, 1201);
    }
    #[test]
    fn arrow_damage_is_speed_times_base() {
        let mut p = Projectile::new(
            ProjectileKind::Arrow {
                base_damage: 2.0,
                critical: false,
                effect: None,
            },
            Vec3::new(0.0, 100.0, 0.0),
            None,
        );
        p.velocity = Vec3::new(3.0, 0.0, 0.0);
        // ceil(3 * 2) = 6 for a non-critical arrow.
        assert_eq!(p.arrow_damage(), 6.0);
    }
    #[test]
    fn a_dragon_fireball_turns_towards_its_flight_a_fifth_per_tick() {
        let mut p = Projectile::new(
            ProjectileKind::DragonFireball,
            Vec3::new(8.5, 231.0, 8.5),
            None,
        );
        p.velocity = Vec3::new(0.1, 0.25, -0.3);
        p.yaw = 0.0;
        p.pitch = 0.0;
        for _ in 0..3 {
            p.tick(&Wall(vec![]));
        }
        assert!((p.yaw - 8.996_265).abs() < 4e-6, "yaw {}", p.yaw);
        assert!((p.pitch + 18.704_494).abs() < 4e-6, "pitch {}", p.pitch);
    }
    #[test]
    fn a_fireball_turns_the_short_way_across_the_wrap_boundary() {
        let mut p = Projectile::new(
            ProjectileKind::DragonFireball,
            Vec3::new(8.5, 231.0, 8.5),
            None,
        );
        // Movement along -z aims at yaw 0 and pitch 0.
        p.velocity = Vec3::new(0.0, 0.0, -1.0);
        p.previous_yaw = 350.0;
        p.previous_pitch = 350.0;
        p.rotate_towards_movement(0.2);
        assert!((p.yaw + 8.0).abs() < 1e-3, "yaw {}", p.yaw);
        assert!((p.pitch + 8.0).abs() < 1e-3, "pitch {}", p.pitch);
        assert!((p.previous_yaw + 10.0).abs() < 1e-3);
        assert!((p.previous_pitch + 10.0).abs() < 1e-3);
    }
    #[test]
    fn fireball_accelerates_along_its_direction() {
        let mut p = Projectile::fireball(
            ProjectileKind::SmallFireball,
            Vec3::new(0.0, 100.0, 0.0),
            None,
            [1.0, 0.0, 0.0],
        );
        let w = Empty(vec![]);
        p.tick(&w);
        // Fresh Java 26.3: (0.1 + 0.1) * (double) 0.95f.
        assert_eq!(p.velocity.x, 0.189_999_997_615_814_2);
    }

    /// `AbstractHurtingProjectile(type, x, y, z, direction, level)` leaves the
    /// rotation `snapTo` kept, (0, 0); the mob's constructor then
    /// `setRot(mob.getYRot(), mob.getXRot())`. The first tick eases a fifth of
    /// the way from there (`rotateTowardsMovement(0.2F)`) towards the motion,
    /// which along +x is yRot atan2(0, x) + 90 = 90 and xRot atan2(x, 0) - 90 = 0.
    #[test]
    fn a_mobs_fireball_starts_with_its_shooters_angles() {
        let at = Vec3::new(0.0, 100.0, 0.0);
        let plain = Projectile::fireball(ProjectileKind::SmallFireball, at, None, [1.0, 0.0, -1.0]);
        assert_eq!((plain.yaw, plain.pitch), (0.0, 0.0));
        // setRot takes both % 360; setXRot clamps the pitch to +-90.
        let shot = |yaw, pitch| {
            Projectile::fireball(ProjectileKind::SmallFireball, at, None, [1.0, 0.0, 0.0])
                .shot_by(yaw, pitch)
        };
        let p = shot(-400.0, 30.0);
        assert_eq!((p.yaw, p.pitch), (-40.0, 30.0));
        let p = shot(10.0, 450.0);
        assert_eq!((p.yaw, p.pitch), (10.0, 90.0));
        let mut p = shot(360.0, 30.0);
        p.tick(&Empty(vec![]));
        // 0 + 0.2 * (90 - 0), and 30 + 0.2 * (x - 30) where x is
        // (float)(pi / 2 * 57.2957763671875) - 90 = -7.6e-6 (the bytecode
        // multiplies by the folded RAD_TO_DEG), in floats.
        assert_eq!((p.yaw, p.pitch), (18.0, 23.999_998));
    }

    /// `Fireball.setItem` with `Fireball.defineSynchedData`'s default and
    /// `getItem`: a fireball is drawn as a fire charge until it is given
    /// another item, and it keeps a single one of it. A kind that is no
    /// `Fireball` (a wither skull, a snowball) has no item to set.
    #[test]
    fn a_fireball_holds_one_of_the_item_it_is_given() {
        let held = |p: &Projectile| {
            p.item
                .as_ref()
                .map(|i| (&*i.item, i.count))
                .map(|(i, n)| (i.to_string(), n))
        };
        for kind in [
            ProjectileKind::LargeFireball { power: 1 },
            ProjectileKind::SmallFireball,
        ] {
            let mut p = Projectile::new(kind, Vec3::new(0.0, 100.0, 0.0), None);
            assert_eq!(
                held(&p),
                Some(("minecraft:fire_charge".to_owned(), 1)),
                "the default"
            );
            p.set_item(crate::items::ItemStack::new("minecraft:diamond", 5));
            assert_eq!(
                held(&p),
                Some(("minecraft:diamond".to_owned(), 1)),
                "copyWithCount(1)"
            );
            // `setItem` refuses an empty stack, either way of being empty, and
            // puts the default fire charge back.
            for empty in [
                crate::items::ItemStack::new("minecraft:air", 1),
                crate::items::ItemStack::new("minecraft:diamond", 0),
            ] {
                p.set_item(empty);
                assert_eq!(held(&p), Some(("minecraft:fire_charge".to_owned(), 1)));
            }
        }
        for kind in [
            ProjectileKind::WitherSkull { dangerous: false },
            ProjectileKind::Snowball,
        ] {
            let mut p = Projectile::new(kind, Vec3::new(0.0, 100.0, 0.0), None);
            assert_eq!(p.item, None);
            p.set_item(crate::items::ItemStack::new("minecraft:diamond", 1));
            assert_eq!(p.item, None, "no Fireball, no item");
        }
    }
    /// `ThrownItemRenderer`'s scale per entity type, which the item model a
    /// fireball is drawn as is scaled by: 3 for a fireball, 0.75 for a small
    /// one, 1 for the other kinds and their own renderers.
    #[test]
    fn a_fireball_draws_at_thrice_or_three_quarters() {
        let scale = |kind: ProjectileKind| {
            Projectile::new(kind, Vec3::new(0.0, 100.0, 0.0), None).sprite_scale()
        };
        assert_eq!(scale(ProjectileKind::LargeFireball { power: 1 }), 3.0);
        assert_eq!(scale(ProjectileKind::SmallFireball), 0.75);
        assert_eq!(scale(ProjectileKind::Snowball), 1.0);
    }
    #[test]
    fn fireball_inertia_preserves_custom_acceleration() {
        let mut p = Projectile::fireball(
            ProjectileKind::SmallFireball,
            Vec3::new(0.0, 100.0, 0.0),
            None,
            [1.0, 0.0, 0.0],
        );
        // A redirected projectile can carry a different acceleration power.
        p.acceleration = 0.2;
        p.tick(&Empty(vec![]));
        assert_eq!(p.velocity.x, 0.284_999_996_423_721_37);
        assert_eq!(p.position.x, 0.284_999_996_423_721_37);
    }

    #[test]
    fn hurting_inertia_widens_water_and_dangerous_skull_floats() {
        for (kind, water, expected) in [
            (ProjectileKind::SmallFireball, true, 0.160_000_002_384_185_8),
            (
                ProjectileKind::WitherSkull { dangerous: true },
                false,
                0.146_000_003_814_697_27,
            ),
        ] {
            let mut p = Projectile::new(kind, Vec3::ZERO, None);
            p.velocity = Vec3::new(0.1, 0.0, 0.0);
            p.acceleration = 0.1;
            p.apply_hurting_inertia(water);
            assert_eq!(p.velocity, Vec3::new(expected, 0.0, 0.0));
        }
    }

    #[test]
    fn a_wind_charge_holds_its_speed_until_a_deflection_gives_it_power() {
        let mut p = Projectile::new(ProjectileKind::WindCharge, Vec3::ZERO, None);
        p.velocity = Vec3::new(0.0, 1.5, 0.0);
        p.apply_hurting_inertia(false);
        assert_eq!(p.velocity, Vec3::new(0.0, 1.5, 0.0));
        // Inertia 1 in water too, and the power adds along the movement.
        p.acceleration = 0.1;
        p.apply_hurting_inertia(true);
        assert!((p.velocity.y - 1.6).abs() < 1e-12, "{p:?}");
    }

    #[test]
    fn ender_pearl_hits_a_wind_charge_box() {
        // Through the charge's box itself: a pearl on its first tick has no
        // margin (`ProjectileUtil.computeMargin`) to reach one it passes near.
        let mut pearl = Projectile::new(
            ProjectileKind::EnderPearl,
            Vec3::new(0.0, 1.1, 0.0),
            Some(Who::Player),
        );
        pearl.left_owner = true;
        pearl.velocity = Vec3::new(2.0, 0.0, 0.0);
        let wind = Projectile::new(
            ProjectileKind::WindCharge,
            Vec3::new(0.6, 1.0, 0.0),
            Some(Who::Player),
        );
        let w = Empty(vec![(Who::Mob(1), wind.aabb())]);
        let (keep, hit) = pearl.tick(&w);
        assert!(!keep, "ThrownEnderpearl.onHit discards the pearl");
        assert!(
            matches!(
                hit,
                Hit::Entity {
                    who: Who::Mob(1),
                    ..
                }
            ),
            "pearl collides with a pickable wind charge"
        );
    }
}

#[cfg(test)]
mod trail_tests {
    use super::*;
    use crate::particles::ParticleType;
    fn arrow(critical: bool) -> Projectile {
        let mut p = Projectile::new(
            ProjectileKind::Arrow {
                base_damage: 2.0,
                critical,
                effect: None,
            },
            Vec3::new(1.0, 2.0, 3.0),
            None,
        );
        p.velocity = Vec3::new(4.0, 2.0, -1.0);
        p
    }
    #[test]
    fn critical_arrow_emits_four_native_streak_samples() {
        let trail = arrow(true).arrow_trail(false);
        assert_eq!(trail.len(), 4);
        for (i, (ty, pos, speed)) in trail.iter().enumerate() {
            assert_eq!(*ty, ParticleType::Crit);
            assert_eq!(
                *pos,
                [1.0 + i as f64, 2.0 + i as f64 * 0.5, 3.0 - i as f64 * 0.25]
            );
            assert_eq!(*speed, [-4.0, -1.8, 1.0]);
        }
    }
    #[test]
    fn submerged_arrow_emits_four_bubbles_after_water_inertia() {
        let trail = arrow(false).arrow_trail(true);
        assert_eq!(trail.len(), 4);
        let drag = f64::from(0.6f32);
        for (ty, pos, speed) in trail {
            assert_eq!(ty, ParticleType::Bubble);
            assert_eq!(speed, [4.0 * drag, 2.0 * drag, -drag]);
            assert_eq!(pos, [1.0 - drag, 2.0 - drag * 0.5, 3.0 + drag * 0.25]);
        }
    }
    #[test]
    fn ordinary_and_stuck_arrows_do_not_emit_critical_trails() {
        assert!(arrow(false).arrow_trail(false).is_empty());
        let mut p = arrow(true);
        p.stuck = true;
        assert!(p.arrow_trail(true).is_empty());
    }
    /// `AbstractArrow.isCritArrow` on a mob's trident: the flag a summoned
    /// critical trident carries, cleared by `onHitBlock`'s `setCritArrow(false)`.
    #[test]
    fn a_mob_trident_carries_the_critical_flag() {
        let mut p = Projectile::new(
            ProjectileKind::Trident { critical: false },
            Vec3::ZERO,
            None,
        );
        assert!(!p.critical());
        p.set_critical(true);
        assert!(p.critical());
        p.set_critical(false);
        assert!(!p.critical());
    }
}
#[cfg(test)]
mod deflect_tests {
    use super::*;
    use horizon_core::random::LegacyRandom;

    struct Empty(Vec<(Who, Aabb)>);
    impl ProjectileWorld for Empty {
        fn clip(&self, _: Vec3, _: Vec3) -> Option<(Vec3, [i32; 3], [i32; 3])> {
            None
        }
        fn in_water(&self, _: Aabb) -> bool {
            false
        }
        fn targets(&self) -> &[(Who, Aabb)] {
            &self.0
        }
    }

    fn none() -> OwnerFields {
        (None, None, None)
    }

    /// `WindCharge.deflect` refuses while `noDeflectTicks` > 0, which counts
    /// down after each of its ticks: five ticks old, it deflects.
    #[test]
    fn a_wind_charge_refuses_a_deflection_for_its_first_five_ticks() {
        let w = Empty(vec![]);
        let mut p = Projectile::new(
            ProjectileKind::WindCharge,
            Vec3::new(0.0, 100.0, 0.0),
            Some(Who::Mob(3)),
        );
        p.velocity = Vec3::new(0.0, 1.0, 0.0);
        assert_eq!(p.no_deflect_ticks, 5);
        for left in (1..=5).rev() {
            let (velocity, random) = (p.velocity, p.random.0.clone());
            assert!(!p.deflect(Turn::Reverse, [1.0; 3], none(), true));
            assert_eq!((p.velocity, p.owner), (velocity, Some(Who::Mob(3))));
            assert_eq!(p.random.0.clone().next_float(), random.clone().next_float());
            assert_eq!(p.no_deflect_ticks, left);
            p.tick(&w);
            p.velocity = velocity;
        }
        assert_eq!(p.no_deflect_ticks, 0);
        assert!(p.deflect(Turn::Reverse, [1.0; 3], none(), true));
        assert_eq!(p.owner, None);
        assert_eq!(p.acceleration, 0.1);
        // A breeze's wind charge, and any other kind, has no such window.
        let breeze = Projectile::new(ProjectileKind::BreezeWindCharge, Vec3::ZERO, None);
        assert_eq!(breeze.no_deflect_ticks, 0);
    }

    /// Two projectiles made at one spot do not share a random stream.
    #[test]
    fn projectiles_at_one_spot_get_independent_randoms() {
        let at = Vec3::new(1.0, 64.0, 2.0);
        let mut a = Projectile::new(ProjectileKind::Snowball, at, None);
        let mut b = Projectile::new(ProjectileKind::Snowball, at, None);
        let (fa, fb): (Vec<f32>, Vec<f32>) = (0..6)
            .map(|_| (a.random.0.next_float(), b.random.0.next_float()))
            .unzip();
        assert_ne!(fa, fb);
        let arrow = ProjectileKind::Arrow {
            base_damage: 2.0,
            critical: false,
            effect: None,
        };
        let mut a = Projectile::new(arrow.clone(), at, None);
        let mut b = Projectile::new(arrow, at, None);
        assert_ne!(
            a.entity_random().next_float(),
            b.entity_random().next_float()
        );
        assert_ne!(
            unique_random(at).next_float(),
            unique_random(at).next_float()
        );
    }

    /// `REVERSE` takes exactly one float from the projectile's `Entity.random`.
    #[test]
    fn reverse_draws_one_float_from_the_projectiles_own_random() {
        let mut ball = Projectile::fireball(
            ProjectileKind::LargeFireball { power: 1 },
            Vec3::ZERO,
            None,
            [1.0, 0.0, 0.0],
        );
        ball.random = OwnRandom(horizon_core::random::EntityRandom::own(LegacyRandom::new(
            42,
        )));
        let mut expect = LegacyRandom::new(42);
        let draw = expect.next_float();
        let yaw = ball.yaw;
        assert!(ball.deflect(Turn::Reverse, [1.0; 3], none(), false));
        assert_eq!(ball.yaw, yaw + (170.0 + draw * 20.0));
        assert_eq!(ball.previous_yaw, yaw + (170.0 + draw * 20.0));
        assert_eq!(
            ball.random.0.clone().next_float(),
            expect.clone().next_float()
        );
        let draw = expect.next_float();
        let yaw = ball.yaw;
        assert!(ball.deflect(Turn::Reverse, [1.0; 3], none(), false));
        assert_eq!(ball.yaw, yaw + (170.0 + draw * 20.0));
        assert_eq!(ball.random.0.clone().next_float(), expect.next_float());
    }
}
#[cfg(test)]
mod pearl_owner_tests {
    use super::*;

    /// `ThrownEnderpearl.isAllowedToTeleportOwner` in the pearl's own
    /// dimension: only a living, awake owner takes the pearl. Vanilla's
    /// `onHit` discards the pearl (and skips the 5 damage) otherwise.
    #[test]
    fn a_dead_or_sleeping_owner_cannot_take_its_pearl() {
        assert!(owner_can_take_pearl(true, false), "alive and awake");
        assert!(!owner_can_take_pearl(false, false), "a dead owner");
        assert!(!owner_can_take_pearl(true, true), "a sleeping owner");
        assert!(!owner_can_take_pearl(false, true), "dead in bed");
    }
}
#[cfg(test)]
mod render_light_tests {
    use super::*;
    use crate::items::ItemStack;

    fn shot(kind: ProjectileKind) -> Projectile {
        Projectile::new(kind, Vec3::new(0.5, 64.0, 0.5), None)
    }

    /// `EntityRenderer.getBlockLightLevel` and the two overrides: a shulker
    /// bullet and a fireball are 15 wherever they fly, anything on fire is 15
    /// by the base class, and an ordinary arrow keeps the level's light.
    #[test]
    fn only_the_full_bright_projectiles_override_the_block_light() {
        let bullet = shot(UNTARGETED_BULLET);
        assert_eq!(bullet.block_light_override(), Some(15));
        assert_eq!(
            shot(ProjectileKind::SmallFireball).block_light_override(),
            Some(15)
        );
        assert_eq!(
            shot(ProjectileKind::WitherSkull { dangerous: false }).block_light_override(),
            Some(15)
        );
        let mut arrow = shot(ProjectileKind::Arrow {
            base_damage: 2.0,
            critical: false,
            effect: None,
        });
        assert_eq!(arrow.block_light_override(), None);
        // `Entity.isOnFire` on any projectile is 15, whatever its kind.
        arrow.ignite_for_ticks(100);
        assert_eq!(arrow.block_light_override(), Some(15));
        let mut snowball = shot(ProjectileKind::Snowball);
        assert_eq!(snowball.block_light_override(), None);
        snowball.ignite_for_ticks(1);
        assert_eq!(snowball.block_light_override(), Some(15));
    }

    /// `Entity.getLightProbePosition` is the eye position, so an arrow lying
    /// in the top eighth of a block is lit by the block above it.
    #[test]
    fn a_projectile_is_lit_from_the_block_its_eye_is_in() {
        let mut arrow = shot(ProjectileKind::Arrow {
            base_damage: 2.0,
            critical: false,
            effect: None,
        });
        arrow.position = Vec3::new(0.5, 64.9, 0.5);
        assert_eq!(arrow.light_probe_y(1.0).floor(), 65.0);
        assert_eq!(arrow.position.y.floor(), 64.0);
        // A wind charge's entity type declares no eye height, so it keeps its feet.
        let mut wind = shot(ProjectileKind::WindCharge);
        wind.position = Vec3::new(0.5, 64.9, 0.5);
        assert_eq!(wind.light_probe_y(1.0), 64.9);
        // A snowball's box is a quarter block: the eye is 0.2125 up.
        let mut ball = shot(ProjectileKind::Snowball);
        ball.position = Vec3::new(0.5, 64.8, 0.5);
        assert!((ball.light_probe_y(1.0) - 64.8 - 0.85 * 0.25).abs() < 1e-6);
    }

    /// `getEyePosition(partialTick)` reads `getPosition(partialTick)`: an arrow
    /// falling from 64 to 65 is probed at 64.63 for the first half of the frame
    /// (the cell at 64) and only reaches the cell at 65 when the frame ends.
    /// Horizon read the tick's own position, so the light popped a frame early.
    #[test]
    fn a_projectile_probe_follows_the_frame() {
        let mut arrow = shot(ProjectileKind::Arrow {
            base_damage: 2.0,
            critical: false,
            effect: None,
        });
        arrow.previous = Vec3::new(0.5, 64.0, 0.5);
        arrow.position = Vec3::new(0.5, 65.0, 0.5);
        assert!((arrow.light_probe_y(0.0) - 64.13).abs() < 1e-6);
        assert_eq!(arrow.light_probe_y(0.0).floor(), 64.0);
        assert_eq!(arrow.light_probe_y(0.5).floor(), 64.0);
        assert!((arrow.light_probe_y(0.5) - 64.63).abs() < 1e-6);
        assert_eq!(arrow.light_probe_y(1.0).floor(), 65.0);
        // The old probe, this tick's position, was 65.0 for every frame.
        assert_eq!((arrow.position.y + arrow.kind.eye_height()).floor(), 65.0);
    }

    #[test]
    fn projectile_entity_type_parity() {
        let arrow = shot(ProjectileKind::Arrow {
            base_damage: 2.0,
            critical: false,
            effect: None,
        });
        assert_eq!(arrow.entity_type(), "minecraft:arrow");
        let spectral = shot(ProjectileKind::Arrow {
            base_damage: 2.0,
            critical: false,
            effect: Some(("minecraft:glowing", 200)),
        });
        assert_eq!(spectral.entity_type(), "minecraft:spectral_arrow");
        assert_eq!(
            shot(ProjectileKind::SmallFireball).entity_type(),
            "minecraft:small_fireball"
        );
    }
    /// `ThrownEgg.onHit`: the hatchlings take the variant of the item's
    /// `CHICKEN_VARIANT` component (egg temperate, blue cold, brown warm).
    #[test]
    fn thrown_egg_carries_its_chickens_variant() {
        let variant = |item: &str| {
            let mut egg = Projectile::new(ProjectileKind::Egg, Vec3::ZERO, None);
            egg.set_thrown_stack(&ItemStack::new(item, 1));
            egg.egg_variant
        };
        assert_eq!(variant("minecraft:egg"), Some(0));
        assert_eq!(variant("minecraft:brown_egg"), Some(1));
        assert_eq!(variant("minecraft:blue_egg"), Some(2));
        let mut snowball = Projectile::new(ProjectileKind::Snowball, Vec3::ZERO, None);
        snowball.set_thrown_stack(&ItemStack::new("minecraft:blue_egg", 1));
        assert_eq!(snowball.egg_variant, None);
    }
    /// `Snowball`/`ThrownEgg.handleEntityEvent(3)` break into crumbs of
    /// `getItem()`, the stack `ThrowableItemProjectile.setItem` kept when it
    /// was thrown (one of it), not their kind's plain item.
    #[test]
    fn thrown_snowball_and_egg_keep_the_stack_they_were_thrown_as() {
        let thrown = |kind: ProjectileKind, item: &str| {
            let mut p = Projectile::new(kind, Vec3::ZERO, None);
            p.set_thrown_stack(&ItemStack::new(item, 16));
            p.thrown_stack().map(|s| (s.item.to_string(), s.count))
        };
        assert_eq!(
            thrown(ProjectileKind::Egg, "minecraft:brown_egg"),
            Some(("minecraft:brown_egg".into(), 1))
        );
        assert_eq!(
            thrown(ProjectileKind::Snowball, "minecraft:stick"),
            Some(("minecraft:stick".into(), 1))
        );
        assert_eq!(
            thrown(ProjectileKind::EnderPearl, "minecraft:diamond"),
            Some(("minecraft:diamond".into(), 1))
        );
        // Until it is given one, `getItem` is the kind's default item.
        let pearl = Projectile::new(ProjectileKind::EnderPearl, Vec3::ZERO, None);
        assert_eq!(
            pearl.thrown_stack().map(|s| (s.item.to_string(), s.count)),
            Some(("minecraft:ender_pearl".into(), 1))
        );
    }

    /// `ThrownItemRenderer.extractRenderState` draws `getItem()`: a pearl
    /// carrying a replaced stack is drawn as that stack (and a server
    /// syncs it, it not being the default), while a plain pearl keeps its
    /// kind's sprite.
    #[test]
    fn a_thrown_pearl_draws_and_syncs_the_stack_it_carries() {
        let plain = Projectile::new(ProjectileKind::EnderPearl, Vec3::ZERO, None);
        assert_eq!(plain.drawn_item(), None);
        assert_eq!(plain.item_sprite(), Some("item/ender_pearl"));
        assert!(!plain.thrown_stack_differs_from_default());

        let mut pearl = Projectile::new(ProjectileKind::EnderPearl, Vec3::ZERO, None);
        pearl.set_thrown_stack(&ItemStack::new("minecraft:diamond", 16));
        assert_eq!(
            pearl.drawn_item().map(|s| (s.item.to_string(), s.count)),
            Some(("minecraft:diamond".into(), 1))
        );
        assert!(pearl.thrown_stack_differs_from_default());

        // Carried but plain: the client's default, so nothing is synced.
        let mut plain_carried = Projectile::new(ProjectileKind::EnderPearl, Vec3::ZERO, None);
        plain_carried.set_thrown_stack(&ItemStack::new("minecraft:ender_pearl", 1));
        assert!(!plain_carried.thrown_stack_differs_from_default());
    }

    /// The same `getItem` drawing and sync for the other throwable kinds
    /// that keep no sprite fallback here: an experience bottle and a mod's
    /// thrown type fly as their kind's item until they carry another.
    #[test]
    fn a_thrown_bottle_and_mod_type_draw_the_stack_they_carry() {
        static BOLT: ThrownType = ThrownType {
            id: "ruby:bolt",
            item: "ruby:gem",
            damage: 2.0,
            slot: 0,
        };
        let drawn = |kind: ProjectileKind, carried: Option<&str>| {
            let mut p = Projectile::new(kind, Vec3::ZERO, None);
            if let Some(item) = carried {
                p.set_thrown_stack(&ItemStack::new(item, 1));
            }
            (
                p.drawn_item().map(|s| s.item.to_string()),
                p.thrown_stack_differs_from_default(),
            )
        };
        assert_eq!(
            drawn(ProjectileKind::ExperienceBottle, None),
            (Some("minecraft:experience_bottle".into()), false)
        );
        assert_eq!(
            drawn(ProjectileKind::ExperienceBottle, Some("minecraft:diamond")),
            (Some("minecraft:diamond".into()), true)
        );
        assert_eq!(
            drawn(ProjectileKind::Thrown(&BOLT), None),
            (Some("ruby:gem".into()), false)
        );
        assert_eq!(
            drawn(ProjectileKind::Thrown(&BOLT), Some("ruby:gem")),
            (Some("ruby:gem".into()), false)
        );
        assert_eq!(
            drawn(ProjectileKind::Thrown(&BOLT), Some("minecraft:diamond")),
            (Some("minecraft:diamond".into()), true)
        );
    }
}

#[cfg(test)]
mod arrow_color_tests {
    use super::*;
    use crate::items::ItemStack;
    use horizon_core::nbt::Tag;

    /// `Arrow.updateColor`: `ID_EFFECT_COLOR` is -1 only while the pickup
    /// item's contents are `PotionContents.EMPTY`, and otherwise
    /// `PotionContents.getColor` — so a tipped arrow whose contents have a
    /// `custom_color` or only custom effects, with no potion id at all, still
    /// syncs a colour.
    #[test]
    fn a_tipped_arrows_synced_colour_is_its_whole_contents() {
        let color = |stack: &ItemStack| {
            let kind = ProjectileKind::Arrow {
                base_damage: 2.0,
                critical: false,
                effect: None,
            };
            let mut p = Projectile::new(kind, Vec3::new(0.5, 64.0, 0.5), None);
            let mut arrow = crate::arrows::ArrowState::new();
            arrow.set_item(stack);
            p.arrow = Some(Box::new(arrow));
            p.arrow_effect_color()
        };
        let tipped = || ItemStack::new("minecraft:tipped_arrow", 1);
        assert_eq!(color(&tipped()), -1, "PotionContents.EMPTY has no colour");
        // `PotionContents.getColor`: an explicit `custom_color` wins, as given.
        let mut custom_color = tipped();
        custom_color
            .data_mut()
            .potion_extra
            .push(("custom_color".into(), Tag::Int(0x8012_3456u32 as i32)));
        assert_eq!(color(&custom_color), 0x8012_3456u32 as i32);
        // Else the mix of the visible effects: poison's own colour (0x87A363).
        let mut custom_effect = tipped();
        custom_effect.data_mut().potion_extra.push((
            "custom_effects".into(),
            Tag::List(vec![Tag::compound([
                ("id", Tag::String("minecraft:poison".into())),
                ("duration", Tag::Int(900)),
            ])]),
        ));
        assert_eq!(color(&custom_effect), 0xFF87_A363u32 as i32);
        // `updateColor` reads the pickup stack, whatever arrow item it is.
        let mut plain = ItemStack::new("minecraft:arrow", 1);
        plain
            .data_mut()
            .potion_extra
            .push(("custom_color".into(), Tag::Int(0x8012_3456u32 as i32)));
        assert_eq!(color(&plain), 0x8012_3456u32 as i32);
    }
}

#[cfg(test)]
mod can_hit_entity_tests {
    use super::*;

    /// A world with one target and no block: the tick's hit search alone.
    struct OneTarget {
        targets: Vec<(Who, Aabb)>,
    }
    impl ProjectileWorld for OneTarget {
        fn clip(&self, _: Vec3, _: Vec3) -> Option<(Vec3, [i32; 3], [i32; 3])> {
            None
        }
        fn in_water(&self, _: Aabb) -> bool {
            false
        }
        fn targets(&self) -> &[(Who, Aabb)] {
            &self.targets
        }
    }
    fn at(x: f64) -> Aabb {
        Aabb::new(Vec3::new(x, 100.0, 0.0), Vec3::new(x + 0.2, 101.0, 1.0))
    }
    fn projectile(kind: ProjectileKind, owner: Option<Who>) -> Projectile {
        let mut p = Projectile::new(kind, Vec3::new(0.0, 100.5, 0.5), owner);
        p.velocity = Vec3::new(1.0, 0.0, 0.0);
        p.age = 5;
        p
    }
    fn arrow(owner: Option<Who>) -> Projectile {
        projectile(
            ProjectileKind::Arrow {
                base_damage: 2.0,
                critical: false,
                effect: None,
            },
            owner,
        )
    }
    #[test]
    fn the_shooter_is_refused_until_the_projectile_has_left() {
        let mut p = projectile(ProjectileKind::Snowball, Some(Who::Player));
        assert!(
            !p.can_hit_entity(Who::Player, |_, _| true),
            "the shooter is not hit"
        );
        p.left_owner = true;
        assert!(
            p.can_hit_entity(Who::Player, |_, _| true),
            "the shooter is hit once the projectile has left"
        );
    }
    #[test]
    fn an_arrow_refuses_a_player_its_owner_cannot_harm() {
        // A guest shooter (`Who::Mob(5)`) against the host player: the owner
        // skip does not apply, so only the arrow's player rule decides.
        let p = arrow(Some(Who::Mob(5)));
        assert!(
            !p.can_hit_entity(Who::Player, |_, _| false),
            "friendly fire off: a player target is refused"
        );
        assert!(
            p.can_hit_entity(Who::Player, |_, _| true),
            "friendly fire on: the player is a target"
        );
        // The rule only applies between players; it never refuses a mob.
        assert!(
            p.can_hit_entity(Who::Mob(7), |_, who| who != Who::Player),
            "a mob target is not refused"
        );
    }
    #[test]
    fn a_non_arrow_projectile_hits_an_ally_of_its_shooter() {
        // `Projectile.canHitEntity` has no team rule: a snowball flies into a
        // teammate of the player who threw it.
        let world = OneTarget {
            targets: vec![(Who::Mob(7), at(0.4))],
        };
        let mut p = projectile(ProjectileKind::Snowball, Some(Who::Player));
        assert!(
            matches!(
                p.tick(&world).1,
                Hit::Entity {
                    who: Who::Mob(7),
                    ..
                }
            ),
            "the ally is hit"
        );
    }
}
crate::impl_joined!(Projectile);
horizon_mod_runtime::impl_attachment_lifetime!(Projectile);

#[cfg(test)]
mod enchanted_arrow_order_tests {
    use super::*;
    #[test]
    fn enchanted_base_is_scaled_before_rounding_and_critical_draw() {
        let mut arrow = Projectile::new(
            ProjectileKind::Arrow {
                base_damage: 2.0,
                critical: false,
                effect: None,
            },
            Vec3::ZERO,
            None,
        );
        arrow.velocity = Vec3::new(3.0, 0.0, 0.0);
        // Power I adds 1 to base damage, not to the scaled hit.
        assert_eq!(arrow.arrow_damage_with_base(3.0), 9.0);
        if let ProjectileKind::Arrow { critical, .. } = &mut arrow.kind {
            *critical = true;
        }
        arrow.random.0 =
            horizon_core::random::EntityRandom::own(horizon_core::random::LegacyRandom::new(42));
        // java.util.Random(42): nextInt(6) = 2.
        assert_eq!(arrow.arrow_damage_with_base(3.0), 11.0);
        assert_eq!(arrow.random.0.next_int(), 234785527);
    }

    /// `Projectile::tick` records the projectile's chunk (including negative coordinates) and
    /// entity type in the CPU sampler context, and `clear_work` clears them afterward.
    #[cfg(target_os = "linux")]
    #[test]
    fn tick_records_projectile_chunk_for_negative_coordinates() {
        use std::cell::Cell;

        struct SpyWorld {
            seen: Cell<Option<horizon_threads::sampler::Context>>,
        }
        impl ProjectileWorld for SpyWorld {
            fn clip(&self, _: Vec3, _: Vec3) -> Option<(Vec3, [i32; 3], [i32; 3])> {
                self.seen.set(Some(horizon_threads::sampler::context()));
                None
            }
            fn in_water(&self, _: Aabb) -> bool {
                false
            }
            fn targets(&self) -> &[(Who, Aabb)] {
                &[]
            }
        }

        let world = SpyWorld {
            seen: Cell::new(None),
        };
        let mut p = Projectile::new(
            ProjectileKind::Snowball,
            Vec3::new(-17.25, 64.0, -0.5),
            None,
        );
        p.velocity = Vec3::new(0.1, 0.0, 0.0);
        p.tick(&world);

        let ctx = world.seen.get().expect("clip was called during tick");
        assert_eq!(ctx.chunk, (-2, -1));
        assert_eq!(
            horizon_threads::work::name(horizon_threads::work::Space::Entity, ctx.entity_type),
            Some("minecraft:snowball")
        );

        horizon_threads::work::clear_work();
        let cleared = horizon_threads::sampler::context();
        assert_eq!(cleared.chunk, (0, 0));
        assert_eq!(cleared.entity_type, 0);
    }
}
